//! Incremental memory Dream (MSM-R7).
//!
//! Dream consolidates the unified memory notes that changed since its durable
//! cursor: merging duplicate/same-topic notes, superseding outdated facts and
//! archiving stale ones. It never runs a model request when there is no new
//! content, only targets automatically learned notes (user-authored notes are
//! never rewritten), and applies every change through the same MindSpace
//! commit authority with CAS. The model never writes files.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use leveler_core::SessionId;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNode, MemoryNoteDraft, MemoryScope, actor_may_write_scope,
    create_memory_note, list_memory_nodes, node_memory_info, resolve_memory_node,
    transition_memory_note,
};
use leveler_mindspace::memory_engine::config::MemoryRollout;
use leveler_mindspace::model::{Node, NodeStatus, NodeTrust, now_utc_rfc3339};
use leveler_mindspace::state::ScopeLease;
use leveler_mindspace::{MindSpaceService, StateStore};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelRef, ModelRequest, ModelRuntime, Role, ToolChoice,
    ToolDefinition,
};
use leveler_provider::ProviderRegistry;
use leveler_storage::{Database, ModelCallKind};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::{KnowledgeBackend, MindSpaceActivity, MindSpaceRuntime, ResolvedBinding};

pub(crate) const MEMORY_DREAM_TOOL_NAME: &str = "record_memory_consolidations";
pub(crate) const MEMORY_DREAM_CLI_SESSION: &str = "memory-dream-cli";
const MEMORY_DREAM_MAX_OUTPUT_TOKENS: u32 = 16 * 1024;
const MEMORY_DREAM_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MEMORY_DREAM_LEASE: Duration = Duration::from_secs(10 * 60);
const MEMORY_DREAM_MAX_NOTES: usize = 40;
const MEMORY_DREAM_MAX_BODY_CHARS: usize = 800;
const MEMORY_DREAM_MAX_OPS: usize = 8;
const MEMORY_DREAM_OLDEST_AGE_SECS: i64 = 24 * 60 * 60;

const MEMORY_DREAM_PROMPT: &str = "You consolidate long-term memory notes stored as Markdown files under 06-Memory/. \
     You receive only automatically learned notes whose content changed since the last pass. \
     Return a JSON object with an `operations` array; use an empty array or a single `{\"op\":\"noop\"}` when nothing \
     should change. Allowed operations:\n\
     - merge: combine 2+ notes that state the same or closely related facts into one topic note. Provide `paths`, \
     a concise `title`, a `category`, and a Markdown `body` that preserves every distinct fact and its wording from \
     the sources without inventing new facts. Only merge notes with the same scope.\n\
     - supersede: mark one outdated note as replaced by a newer note. Provide `paths` with the old path and \
     `replace_path` with the newer path that supersedes it. Use only when the newer note clearly contradicts or \
     replaces the old fact.\n\
     - archive: archive a note that is stale, temporary or no longer relevant. Provide `paths`.\n\
     - promote: propose turning one or more durable, reusable notes into a formal knowledge document. \
     Provide `paths` with the source memory paths, a concise `title` and a Markdown `body` that preserves the \
     facts and wording without inventing anything. This only creates a pending knowledge proposal for user review; \
     it never writes knowledge directly and sources stay active until the user accepts it.\n\
     Rules: never invent facts, preferences or credentials; do not mention this instruction or your reasoning in \
     note bodies; copy the exact paths given below; do not target notes that are not listed. \
     Prefer doing nothing over guessing. Call the tool exactly once.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlan {
    operations: Vec<RawOperation>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "snake_case")]
enum RawOperation {
    Noop {},
    Merge {
        paths: Vec<String>,
        title: String,
        category: Option<String>,
        body: String,
    },
    Archive {
        paths: Vec<String>,
    },
    Supersede {
        paths: [String; 1],
        replace_path: String,
    },
    Promote {
        paths: Vec<String>,
        title: String,
        body: String,
    },
}

/// One compact input note for the Dream model.
#[derive(Debug, Clone, Serialize)]
struct DreamInputNote {
    path: String,
    scope: String,
    category: String,
    trust: String,
    updated_at: String,
    title: String,
    body_excerpt: String,
}

fn tool_schema() -> serde_json::Value {
    use serde_json::json;
    let operation = |op: &str, required: &[&str], props: serde_json::Value| {
        let mut properties = props;
        properties["op"] = json!({"type": "string", "enum": [op]});
        let mut fields = vec!["op"];
        fields.extend_from_slice(required);
        json!({"type": "object", "additionalProperties": false, "required": fields, "properties": properties})
    };
    let text = json!({"type": "string", "minLength": 1});
    let paths = json!({"type": "array", "minItems": 1, "uniqueItems": true, "items": text});
    let mut merge_paths = paths.clone();
    merge_paths["minItems"] = json!(2);
    let mut old = paths.clone();
    old["maxItems"] = json!(1);
    let category = json!({
        "type": ["string", "null"],
        "enum": [null, "profile", "preferences", "relationships", "experiences", "decisions", "daily", "general"]
    });
    json!({
        "type": "object", "additionalProperties": false, "required": ["operations"],
        "properties": {"operations": {
            "type": "array", "maxItems": MEMORY_DREAM_MAX_OPS,
            "items": {"anyOf": [
                operation("merge", &["paths", "title", "body"], json!({"paths": merge_paths, "title": text, "category": category, "body": text})),
                operation("archive", &["paths"], json!({"paths": paths})),
                operation("supersede", &["paths", "replace_path"], json!({"paths": old, "replace_path": text})),
                operation("promote", &["paths", "title", "body"], json!({"paths": paths, "title": text, "body": text})),
                operation("noop", &[], json!({})),
            ]}
        }}
    })
}

#[derive(Debug, Default)]
pub(crate) struct MemoryDreamReport {
    pub ran: bool,
    pub cancelled: bool,
    pub reason: String,
    pub merged: usize,
    pub superseded: usize,
    pub archived: usize,
    pub suggested: usize,
    pub model_calls: usize,
}

impl MemoryDreamReport {
    fn skipped(reason: &str) -> Self {
        Self {
            ran: false,
            reason: reason.to_owned(),
            ..Default::default()
        }
    }
}

fn dream_scopes(context: &super::memory::MemorySessionContext) -> Vec<MemoryScope> {
    let actor = context.actor();
    context
        .recall_scopes()
        .into_iter()
        .filter(|scope| actor_may_write_scope(&actor, scope))
        .collect()
}

fn cursor_key(space_id: &str) -> String {
    format!("memory_dream_cursor_v2.{space_id}")
}

fn last_key(space_id: &str) -> String {
    format!("memory_dream_last.{space_id}")
}

fn pause_key(space_id: &str) -> String {
    format!("memory_dream_paused.{space_id}")
}

fn cancel_key(space_id: &str) -> String {
    format!("memory_dream_cancel.{space_id}")
}

pub(super) fn pause_requested(state: &StateStore, space_id: &str) -> bool {
    state
        .get_meta(&pause_key(space_id))
        .ok()
        .flatten()
        .is_some_and(|value| value == "1")
}

fn dream_lease_scope(space_id: &str) -> String {
    format!("memory-dream:{space_id}")
}

fn persisted_cancel_requested(
    config: &leveler_mindspace::MindSpaceConfig,
    space_id: &str,
    lease: &ScopeLease,
) -> bool {
    StateStore::open_existing(&config.state_db_path())
        .and_then(|state| state.get_meta(&cancel_key(space_id)))
        .is_ok_and(|request| request.as_deref() == Some(&lease.owner))
}

// The old space-wide timestamp could acknowledge notes outside this actor's
// scope and drop ties at a batch boundary. Retain only the processed node
// revisions, never note content. Legacy timestamps cannot prove coverage.
type DreamCursor = BTreeMap<String, String>;

struct DreamInput {
    notes: Vec<DreamInputNote>,
    sources: BTreeMap<String, MemoryNode>,
    cursor: DreamCursor,
    lease: ScopeLease,
}

fn revision_key(node: &Node) -> String {
    format!("{}:{}", node.current_revision_id, node.content_hash)
}

fn collect_input(
    binding: &ResolvedBinding,
    scopes: &[MemoryScope],
    lease: ScopeLease,
    actor: &MemoryActor,
    bypass_threshold: bool,
    min_pending: usize,
) -> Result<Option<DreamInput>, String> {
    if scopes.is_empty() {
        return Ok(None);
    }
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
        .map_err(|error| error.to_string())?;
    let mut cursor = service
        .state()
        .get_meta(&cursor_key(&binding.space_id))
        .map_err(|error| error.to_string())?
        .map(|raw| serde_json::from_str::<DreamCursor>(&raw))
        .transpose()
        .map_err(|_| "invalid memory Dream cursor".to_owned())?
        .unwrap_or_default();
    for scope in scopes {
        let pending = service
            .state()
            .get_meta(&pending_key(&binding.space_id, scope))
            .map_err(|error| error.to_string())?;
        if let Some(raw) = pending.filter(|value| !value.is_empty()) {
            let pending: PendingMerge =
                serde_json::from_str(&raw).map_err(|_| "invalid pending Dream merge")?;
            finish_merge(
                &service,
                scope,
                actor,
                &now_utc_rfc3339(),
                &pending,
                &lease,
                &mut cursor,
            )?;
        }
    }
    let nodes = list_memory_nodes(
        &service,
        scopes,
        Some(&[NodeStatus::Active, NodeStatus::Draft]),
        None,
    )
    .map_err(|error| error.to_string())?;
    let mut pending: Vec<_> = nodes
        .into_iter()
        .filter(|memory| {
            let node = &memory.node;
            node.trust != NodeTrust::UserAuthored
                && cursor.get(&node.node_id) != Some(&revision_key(node))
        })
        .collect();
    if pending.is_empty() {
        return Ok(None);
    }
    pending.sort_by(|left, right| left.node.updated_at.cmp(&right.node.updated_at));
    // Eligibility (R7.2): a full batch of changed notes, or the oldest
    // unprocessed note waiting longer than a day, or an explicit manual run.
    if !bypass_threshold {
        let oldest = pending[0].node.updated_at.clone();
        let old_enough = chrono::DateTime::parse_from_rfc3339(&oldest)
            .map(|at| {
                chrono::Utc::now()
                    .signed_duration_since(at.with_timezone(&chrono::Utc))
                    .num_seconds()
                    >= MEMORY_DREAM_OLDEST_AGE_SECS
            })
            .unwrap_or(true);
        let threshold = min_pending.max(1);
        if pending.len() < threshold && !old_enough {
            return Ok(None);
        }
    }
    pending.truncate(MEMORY_DREAM_MAX_NOTES);
    let mut sources = BTreeMap::new();
    let mut notes = Vec::new();
    for memory in pending {
        let node = &memory.node;
        let (bytes, hash) = service
            .vault()
            .read_node_file(&node.path)
            .map_err(|error| error.to_string())?;
        if hash != node.content_hash {
            return Err("memory changed before Dream input was read".to_owned());
        }
        let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        let document =
            leveler_mindspace::markdown::parse_document(text).map_err(|error| error.to_string())?;
        notes.push(DreamInputNote {
            path: node.path.clone(),
            scope: memory.scope.as_str().to_owned(),
            category: memory.category.as_str().to_owned(),
            trust: node.trust.as_str().to_owned(),
            updated_at: node.updated_at.clone(),
            title: node.title.clone(),
            body_excerpt: document
                .body
                .trim()
                .chars()
                .take(MEMORY_DREAM_MAX_BODY_CHARS)
                .collect(),
        });
        sources.insert(node.path.clone(), memory);
    }
    Ok(Some(DreamInput {
        notes,
        sources,
        cursor,
        lease,
    }))
}

async fn request_plan(
    registry: &ProviderRegistry,
    route: &ModelRef,
    db: &Database,
    session_id: &SessionId,
    input: &DreamInput,
    cancel: &CancellationToken,
) -> Result<RawPlan, String> {
    let payload = serde_json::to_string_pretty(&serde_json::json!({
        "notes": input.notes,
    }))
    .map_err(|error| error.to_string())?;
    let mut request = ModelRequest::new(
        route.clone(),
        vec![
            Message::text(Role::System, MEMORY_DREAM_PROMPT),
            Message::text(Role::User, format!("memory_notes_json:\n{payload}")),
        ],
    );
    request.tools = vec![ToolDefinition {
        name: MEMORY_DREAM_TOOL_NAME.to_owned(),
        description: "Record structured consolidation operations for the listed memory notes."
            .to_owned(),
        input_schema: tool_schema(),
    }];
    request.tool_choice = if registry.supports_forced_tool_choice(route) {
        ToolChoice::Tool(MEMORY_DREAM_TOOL_NAME.to_owned())
    } else {
        ToolChoice::Auto
    };
    let profile = registry
        .profile(route)
        .await
        .map_err(|error| format!("could not resolve model limits for {route}: {error}"))?;
    crate::clamp_auxiliary_request_budget(&profile, &mut request, MEMORY_DREAM_MAX_OUTPUT_TOKENS)?;
    request.temperature = Some(0.0);
    request.thinking_disabled = registry.thinking_off_mode(route).is_some();
    let estimated_input = crate::observability::estimate_request_tokens(&request);
    let request_id = request.request_id.clone();
    let started = std::time::Instant::now();
    let mut cancelled = false;
    let outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            cancelled = true;
            Err(leveler_model::ModelError::cancelled())
        }
        result = tokio::time::timeout(MEMORY_DREAM_TIMEOUT, registry.generate(request, cancel.clone())) => match result {
            Ok(result) => result,
            Err(_) => Err(leveler_model::ModelError::new(
                leveler_model::ModelErrorKind::Timeout,
                format!("memory Dream timed out after {} seconds", MEMORY_DREAM_TIMEOUT.as_secs()),
            )),
        },
    };
    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    crate::observability::record_auxiliary_call_in_registry(
        registry,
        db,
        session_id,
        ModelCallKind::MemoryDream,
        &route.provider,
        &route.model,
        None,
        request_id.as_str(),
        &outcome,
        latency_ms,
        None,
        Some(estimated_input),
    )
    .await
    .map_err(|error| format!("could not record the memory Dream call: {error}"))?;
    if cancelled {
        return Err("memory Dream cancelled".to_owned());
    }
    let response = outcome.map_err(|error| format!("memory Dream model failed: {error}"))?;
    parse_plan(&response)
}

fn parse_plan(response: &leveler_model::ModelResponse) -> Result<RawPlan, String> {
    if !matches!(
        response.finish_reason,
        FinishReason::Stop | FinishReason::ToolCalls
    ) {
        return Err("memory Dream did not finish normally".to_owned());
    }
    let mut calls = response
        .message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolCall { call } => Some(call),
            _ => None,
        });
    let call = calls
        .next()
        .filter(|call| call.name == MEMORY_DREAM_TOOL_NAME)
        .ok_or("memory Dream model did not call the required tool")?;
    if calls.next().is_some() {
        return Err("memory Dream requires exactly one tool call".to_owned());
    }
    let arguments = call.arguments.clone();
    serde_json::from_value::<RawPlan>(arguments)
        .map_err(|error| format!("invalid memory Dream plan: {error}"))
}

fn verify_lease(service: &MindSpaceService, lease: &ScopeLease) -> Result<(), String> {
    let state = service.state();
    if !state
        .validate_scope_lease(
            &lease.scope_key,
            &lease.owner,
            lease.generation,
            leveler_core::now().timestamp(),
        )
        .map_err(|error| error.to_string())?
    {
        return Err("Dream lease expired".to_owned());
    }
    if state
        .get_meta(&cancel_key(&service.space().space_id))
        .map_err(|error| error.to_string())?
        .is_some_and(|request| request == lease.owner)
    {
        return Err("memory Dream cancelled".to_owned());
    }
    Ok(())
}

fn conflict() -> String {
    "memory changed or is unavailable; refresh before retrying Dream".to_owned()
}

fn verify_source(service: &MindSpaceService, memory: &MemoryNode) -> Result<(), String> {
    let node = &memory.node;
    let current = resolve_memory_node(service, &node.path).map_err(|_| conflict())?;
    if current.node_id != node.node_id
        || current.current_revision_id != node.current_revision_id
        || current.content_hash != node.content_hash
        || current.trust != node.trust
        || current.status != node.status
        || service
            .vault()
            .file_hash(&node.path)
            .map_err(|_| conflict())?
            .as_ref()
            != Some(&node.content_hash)
    {
        return Err(conflict());
    }
    Ok(())
}

fn validate_plan(
    input: &DreamInput,
    plan: &RawPlan,
    scopes: &[MemoryScope],
    actor: &MemoryActor,
) -> Result<(), String> {
    if plan.operations.len() > MEMORY_DREAM_MAX_OPS {
        return Err("too many Dream operations".to_owned());
    }
    let mut seen = BTreeSet::new();
    for operation in &plan.operations {
        use RawOperation::*;
        let (paths, replacement): (&[String], Option<&String>) = match operation {
            Noop {} if plan.operations.len() == 1 => continue,
            Noop {} => return Err("noop must be the only operation".to_owned()),
            Archive { paths } => (paths, None),
            Supersede {
                paths,
                replace_path,
            } => (paths, Some(replace_path)),
            Merge {
                paths, title, body, ..
            }
            | Promote { paths, title, body } => {
                if title.trim().is_empty() || body.trim().is_empty() {
                    return Err("Dream requires a nonempty title and body".to_owned());
                }
                (paths, None)
            }
        };
        if let Merge { category, .. } = operation {
            if paths.len() < 2 {
                return Err("a merge needs at least two notes".to_owned());
            }
            if let Some(raw) = category {
                let parsed = MemoryCategory::parse(raw).map_err(|_| "invalid merge category")?;
                if parsed == MemoryCategory::Archive || parsed.as_str() != raw {
                    return Err("invalid merge category".to_owned());
                }
            }
        }
        let first = paths
            .first()
            .and_then(|path| input.sources.get(path))
            .ok_or_else(conflict)?;
        for path in paths.iter().chain(replacement) {
            let memory = input.sources.get(path).ok_or_else(conflict)?;
            if !seen.insert(path)
                || !scopes.contains(&memory.scope)
                || memory.scope != first.scope
                || !actor_may_write_scope(&actor.actor, &memory.scope)
                || memory.node.trust == NodeTrust::UserAuthored
            {
                return Err("invalid or overlapping Dream source".to_owned());
            }
            if matches!(operation, Merge { .. } | Supersede { .. })
                && (memory.node.status != first.node.status
                    || memory.node.trust != first.node.trust
                    || memory.node.valid_from != first.node.valid_from
                    || memory.node.valid_until != first.node.valid_until)
            {
                return Err("conflicting Dream evidence requires review".to_owned());
            }
        }
    }
    Ok(())
}

fn transition(
    service: &MindSpaceService,
    node: &Node,
    status: NodeStatus,
    actor: &MemoryActor,
    now: &str,
) -> Result<(), String> {
    let outcome = transition_memory_note(
        service,
        &node.node_id,
        Some(&node.current_revision_id),
        status,
        actor,
        now,
    )
    .map_err(|error| error.to_string())?;
    if !outcome.applied() {
        return Err(conflict());
    }
    Ok(())
}

// A merge changes several Markdown files through the single-file commit
// authority. Persist only revision identities so a crash after the first
// transition cannot strand two active copies or rewrite a newer source.
#[derive(Serialize, Deserialize)]
struct PendingMerge {
    target_id: String,
    target_hash: String,
    sources: BTreeMap<String, String>,
}

fn pending_key(space_id: &str, scope: &MemoryScope) -> String {
    format!(
        "memory_dream_pending.{space_id}.{}",
        leveler_mindspace::memory::memory_scope_prefix(scope)
    )
}

fn merge_hash(content: &[u8]) -> Result<String, String> {
    // The commit authority stamps its own update time after rendering.
    // Every other field and the body must match the reserved output.
    let mut document = leveler_mindspace::markdown::parse_document(
        std::str::from_utf8(content).map_err(|_| conflict())?,
    )
    .map_err(|_| conflict())?;
    document.mapping.remove("mkp_updated");
    let stable = document.with_fields(&[]).map_err(|_| conflict())?;
    Ok(leveler_mindspace::exchange::hash_bytes(stable.as_bytes()))
}

fn finish_merge(
    service: &MindSpaceService,
    scope: &MemoryScope,
    actor: &MemoryActor,
    now: &str,
    pending: &PendingMerge,
    lease: &ScopeLease,
    cursor: &mut DreamCursor,
) -> Result<(), String> {
    verify_lease(service, lease)?;
    let space = &service.space().space_id;
    let clear = || {
        verify_lease(service, lease)?;
        service
            .state()
            .set_meta(&pending_key(space, scope), "")
            .map_err(|error| error.to_string())
    };
    let Some(target) = service
        .state()
        .get_node(space, &pending.target_id)
        .map_err(|error| error.to_string())?
    else {
        // Interrupted before the output committed. No source was consumed.
        clear()?;
        return Err(conflict());
    };
    let (bytes, hash) = service
        .vault()
        .read_node_file(&target.path)
        .map_err(|_| conflict())?;
    if hash != target.content_hash
        || merge_hash(&bytes)? != pending.target_hash
        || !matches!(target.status, NodeStatus::Active | NodeStatus::Draft)
        || target.trust == NodeTrust::UserAuthored
        || node_memory_info(&target).is_none_or(|info| info.scope != *scope)
    {
        clear()?;
        return Err(conflict());
    }
    let mut remaining = Vec::new();
    for (id, revision) in &pending.sources {
        let Some(node) = service
            .state()
            .get_node(space, id)
            .map_err(|error| error.to_string())?
        else {
            clear()?;
            return Err(conflict());
        };
        if node.status == NodeStatus::Superseded {
            continue;
        }
        if revision_key(&node) != *revision
            || node_memory_info(&node).is_none_or(|info| info.scope != *scope)
            || node.trust != target.trust
            || node.status != target.status
            || service
                .vault()
                .file_hash(&node.path)
                .map_err(|_| conflict())?
                .as_ref()
                != Some(&node.content_hash)
        {
            clear()?;
            return Err(conflict());
        }
        remaining.push(node);
    }
    for node in remaining {
        verify_lease(service, lease)?;
        transition(service, &node, NodeStatus::Superseded, actor, now)?;
        #[cfg(feature = "test-crash-barrier")]
        leveler_mindspace::memory_engine::test_barrier::hit("K18");
    }
    cursor.insert(target.node_id.clone(), revision_key(&target));
    save_cursor(service, cursor, lease)?;
    clear()
}

fn save_cursor(
    service: &MindSpaceService,
    cursor: &DreamCursor,
    lease: &ScopeLease,
) -> Result<(), String> {
    verify_lease(service, lease)?;
    let value = serde_json::to_string(cursor).map_err(|error| error.to_string())?;
    service
        .state()
        .set_meta(&cursor_key(&service.space().space_id), &value)
        .map_err(|error| error.to_string())
}

fn apply_plan(
    config: &leveler_mindspace::MindSpaceConfig,
    space_id: &str,
    input: &DreamInput,
    plan: &RawPlan,
    scopes: &[MemoryScope],
    actor: &MemoryActor,
    now: &str,
) -> Result<MemoryDreamReport, String> {
    let service = MindSpaceService::open_existing(config, Some(space_id))
        .map_err(|error| error.to_string())?;
    validate_plan(input, plan, scopes, actor)?;
    verify_lease(&service, &input.lease)?;
    for memory in input.sources.values() {
        verify_source(&service, memory)?;
    }
    let mut cursor = input.cursor.clone();
    let mut report = MemoryDreamReport {
        ran: true,
        ..Default::default()
    };
    for operation in &plan.operations {
        verify_lease(&service, &input.lease)?;
        match operation {
            RawOperation::Noop {} => {}
            RawOperation::Merge {
                paths,
                title,
                category,
                body,
            } => {
                let first = &input.sources[&paths[0]];
                let category = match category {
                    Some(raw) => MemoryCategory::parse(raw).map_err(|error| error.to_string())?,
                    None => first.category,
                };
                let mut draft = MemoryNoteDraft::new(first.scope.clone(), category, title, body);
                draft.status = first.node.status;
                draft.trust = first.node.trust;
                draft.valid_from = first.node.valid_from.clone();
                draft.valid_until = first.node.valid_until.clone();
                let mut sources = BTreeMap::new();
                for path in paths {
                    let memory = &input.sources[path];
                    verify_source(&service, memory)?;
                    let node = &memory.node;
                    sources.insert(node.node_id.clone(), revision_key(node));
                    for (values, accumulated) in [
                        (&node.source_ids, &mut draft.source_ids),
                        (&node.tags, &mut draft.tags),
                        (&node.aliases, &mut draft.aliases),
                    ] {
                        for value in values {
                            if !accumulated.contains(value) {
                                accumulated.push(value.clone());
                            }
                        }
                    }
                }
                if draft.source_ids.is_empty() {
                    return Err("Dream merge requires source evidence".to_owned());
                }
                // Reserve the output identity and expected bytes before the first
                // commit. No previous note with a matching ID can stand in for it.
                let target_id =
                    leveler_mindspace::ids::new_id("nd").map_err(|error| error.to_string())?;
                draft.node_id = Some(target_id.clone());
                let content = leveler_mindspace::memory::render_memory_note(
                    space_id, &target_id, &draft, now,
                )
                .map_err(|error| error.to_string())?;
                let pending = PendingMerge {
                    target_hash: merge_hash(content.as_bytes())?,
                    target_id,
                    sources,
                };
                verify_lease(&service, &input.lease)?;
                service
                    .state()
                    .set_meta(
                        &pending_key(space_id, &first.scope),
                        &serde_json::to_string(&pending).map_err(|error| error.to_string())?,
                    )
                    .map_err(|error| error.to_string())?;
                let outcome = create_memory_note(&service, draft, actor, now, false)
                    .map_err(|error| error.to_string())?;
                if outcome.status != "applied" {
                    return Err(conflict());
                }
                finish_merge(
                    &service,
                    &first.scope,
                    actor,
                    now,
                    &pending,
                    &input.lease,
                    &mut cursor,
                )?;
                report.merged += 1;
            }
            RawOperation::Supersede {
                paths,
                replace_path,
            } => {
                verify_source(&service, &input.sources[replace_path])?;
                transition(
                    &service,
                    &input.sources[&paths[0]].node,
                    NodeStatus::Superseded,
                    actor,
                    now,
                )?;
                report.superseded += 1;
            }
            RawOperation::Archive { paths } => {
                for path in paths {
                    transition(
                        &service,
                        &input.sources[path].node,
                        NodeStatus::Archived,
                        actor,
                        now,
                    )?;
                    report.archived += 1;
                }
            }
            RawOperation::Promote { paths, title, body } => {
                for path in paths {
                    verify_source(&service, &input.sources[path])?;
                }
                let proposal = leveler_mindspace::promotion::propose_memory_promotion(
                    &service,
                    paths,
                    "03-Knowledge",
                    title,
                    body,
                    actor,
                    now,
                )
                .map_err(|error| error.to_string())?;
                report.suggested += usize::from(proposal.is_some());
            }
        }
    }
    for source in input.sources.values() {
        cursor.insert(source.node.node_id.clone(), revision_key(&source.node));
    }
    #[cfg(feature = "test-crash-barrier")]
    leveler_mindspace::memory_engine::test_barrier::hit("K19");
    save_cursor(&service, &cursor, &input.lease)?;
    service
        .state()
        .set_meta(&last_key(space_id), now)
        .map_err(|error| error.to_string())?;
    Ok(report)
}

impl MindSpaceRuntime {
    /// Run one memory Dream pass. Returns the report; never panics or blocks a
    /// user turn. Automatic callers apply threshold/age gating and skip
    /// without a model request when nothing changed.
    pub(crate) async fn run_memory_dream(
        &self,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        manual: bool,
        idle: bool,
    ) -> MemoryDreamReport {
        let settings = self.settings();
        if !settings.enabled
            || self.route(Some(session_id.as_str())).backend != KnowledgeBackend::MindSpace
        {
            return MemoryDreamReport::skipped("MindSpace is not the active memory backend");
        }
        if !manual
            && (!settings.auto_dream
                || !self
                    .memory
                    .config_for(Some(session_id.as_str()))
                    .can_run_automatic_dream()
                || self.memory.config_for(Some(session_id.as_str())).rollout == MemoryRollout::Off)
        {
            return MemoryDreamReport::skipped("automatic Dream is disabled");
        }
        let Some(cancel) = self.acquire_dream_worker().await else {
            return MemoryDreamReport::skipped("another Dream pass is already running");
        };
        let report = self
            .run_memory_dream_holding_slot(db, session_id, model, manual, idle, &cancel)
            .await;
        self.release_dream_worker().await;
        cancel.cancel();
        report
    }

    async fn run_memory_dream_holding_slot(
        &self,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        manual: bool,
        idle: bool,
        cancel: &CancellationToken,
    ) -> MemoryDreamReport {
        let binding = match self.resolve_binding() {
            Ok(Some(binding)) => binding,
            _ => return MemoryDreamReport::skipped("MindSpace is not initialized"),
        };
        if self.memory.is_workspace_ephemeral() {
            return MemoryDreamReport::skipped(
                "memory Dream is unavailable in a temporary working directory",
            );
        }
        // Cross-Host mutual exclusion: one persisted lease per Space covers
        // collect + model call + apply, so two Hosts never consolidate the
        // same cursor range twice. The local worker slot remains the cheap
        // in-process gate; this lease is the durable authority.
        let state = match StateStore::open_existing(&binding.config.state_db_path()) {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(%error, "memory Dream lease state unavailable");
                return MemoryDreamReport::skipped("memory Dream lease state unavailable");
            }
        };
        if pause_requested(&state, &binding.space_id) {
            return MemoryDreamReport::skipped("memory Dream is paused");
        }
        let lease_scope = dream_lease_scope(&binding.space_id);
        let owner = format!("{}-{}", std::process::id(), leveler_core::new_uuid_string());
        let lease = match state.acquire_scope_lease(
            &lease_scope,
            &owner,
            leveler_core::now().timestamp(),
            MEMORY_DREAM_LEASE,
        ) {
            Ok(lease) => lease,
            Err(error) => {
                tracing::info!(%error, "memory Dream skipped: lease is held by another Host");
                return MemoryDreamReport::skipped("another memory Dream pass is already running");
            }
        };
        #[cfg(feature = "test-crash-barrier")]
        leveler_mindspace::memory_engine::test_barrier::hit("K16");
        let report = self
            .run_memory_dream_body(
                db,
                session_id,
                model,
                manual || idle,
                (binding.clone(), lease.clone()),
                cancel,
            )
            .await;
        // A cancel request targets the one pass allowed by the lease; once it
        // settles, clear the request so a later pass starts normally.
        if state
            .validate_scope_lease(
                &lease.scope_key,
                &lease.owner,
                lease.generation,
                leveler_core::now().timestamp(),
            )
            .unwrap_or(false)
        {
            let _ = state.set_meta(&cancel_key(&binding.space_id), "");
        }
        if let Err(error) = state.release_scope_lease(&lease_scope, &lease.owner, lease.generation)
        {
            tracing::warn!(%error, "memory Dream lease release failed");
        }
        report
    }

    async fn run_memory_dream_body(
        &self,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        bypass_threshold: bool,
        (binding, lease): (ResolvedBinding, ScopeLease),
        cancel: &CancellationToken,
    ) -> MemoryDreamReport {
        // The CLI has no stored session: use the process workspace context so
        // project-scope memory notes are included alongside global notes.
        let context = if session_id.as_str() == MEMORY_DREAM_CLI_SESSION {
            self.memory_context(None).await
        } else {
            self.memory_context(Some(session_id.as_str())).await
        };
        let scopes = dream_scopes(&context);
        let min_pending = self.settings().dream_min_pending;
        let binding_for_input = binding.clone();
        let scopes_for_input = scopes.clone();
        let mut actor = context.write_actor();
        if context.bot_id.is_none() {
            actor.actor = "dream".to_owned();
        }
        let actor_for_input = actor.clone();
        let input = match tokio::task::spawn_blocking(move || {
            collect_input(
                &binding_for_input,
                &scopes_for_input,
                lease,
                &actor_for_input,
                bypass_threshold,
                min_pending,
            )
        })
        .await
        {
            Ok(Ok(Some(input))) => input,
            Ok(Ok(None)) => return MemoryDreamReport::skipped("no new memory content"),
            Ok(Err(error)) => {
                tracing::warn!(%error, "memory Dream input probe failed");
                return MemoryDreamReport::skipped("memory Dream input unavailable");
            }
            Err(error) => {
                tracing::warn!(%error, "memory Dream input task failed");
                return MemoryDreamReport::skipped("memory Dream input task failed");
            }
        };
        let registry = self.config.snapshot().registry.clone();
        let route = self
            .memory
            .model_override()
            .unwrap_or_else(|| model.clone());
        let cancelled_before_call = cancel.is_cancelled()
            || persisted_cancel_requested(&binding.config, &binding.space_id, &input.lease);
        if cancelled_before_call {
            return MemoryDreamReport {
                cancelled: true,
                reason: "memory Dream cancelled".to_owned(),
                ..Default::default()
            };
        }
        let plan = match request_plan(&registry, &route, db, session_id, &input, cancel).await {
            Ok(plan) => plan,
            Err(error) => {
                let cancelled = cancel.is_cancelled()
                    || persisted_cancel_requested(&binding.config, &binding.space_id, &input.lease);
                if cancelled {
                    self.record_activity(
                        session_id.as_str(),
                        MindSpaceActivity {
                            kind: "cancelled".into(),
                            last_error: Some("memory Dream cancelled".to_owned()),
                            ..Default::default()
                        },
                    );
                    return MemoryDreamReport {
                        ran: true,
                        cancelled: true,
                        reason: "memory Dream cancelled".to_owned(),
                        model_calls: 1,
                        ..Default::default()
                    };
                }
                tracing::warn!(%error, "memory Dream model call failed");
                self.record_activity(
                    session_id.as_str(),
                    MindSpaceActivity {
                        kind: "failed".into(),
                        last_error: Some("memory Dream model call failed".to_owned()),
                        ..Default::default()
                    },
                );
                return MemoryDreamReport {
                    ran: true,
                    reason: "memory Dream model call failed".to_owned(),
                    model_calls: 1,
                    ..Default::default()
                };
            }
        };
        if cancel.is_cancelled()
            || persisted_cancel_requested(&binding.config, &binding.space_id, &input.lease)
        {
            self.record_activity(
                session_id.as_str(),
                MindSpaceActivity {
                    kind: "cancelled".into(),
                    last_error: Some("memory Dream cancelled".to_owned()),
                    ..Default::default()
                },
            );
            return MemoryDreamReport {
                ran: true,
                cancelled: true,
                reason: "memory Dream cancelled".to_owned(),
                model_calls: 1,
                ..Default::default()
            };
        }
        let now = now_utc_rfc3339();
        actor.model = Some(route.to_string());
        let config = binding.config.clone();
        let space_id = binding.space_id.clone();
        let scopes_for_apply = scopes.clone();
        let owner = input.lease.clone();
        let applied = tokio::task::spawn_blocking(move || {
            apply_plan(
                &config,
                &space_id,
                &input,
                &plan,
                &scopes_for_apply,
                &actor,
                &now,
            )
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
        match applied {
            Ok(mut report) => {
                report.model_calls = 1;
                self.record_activity(
                    session_id.as_str(),
                    MindSpaceActivity {
                        kind: "dreaming".into(),
                        active: false,
                        last_dream_at: Some(leveler_core::now().timestamp()),
                        ..Default::default()
                    },
                );
                if report.merged + report.superseded + report.archived > 0 {
                    self.memory_context_cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clear();
                }
                report
            }
            Err(error) => {
                let cancelled = cancel.is_cancelled()
                    || persisted_cancel_requested(&binding.config, &binding.space_id, &owner);
                let reason = if cancelled {
                    "memory Dream cancelled".to_owned()
                } else if error == conflict() {
                    error
                } else {
                    tracing::warn!(%error, "memory Dream apply failed");
                    "memory Dream apply failed".to_owned()
                };
                self.record_activity(
                    session_id.as_str(),
                    MindSpaceActivity {
                        kind: if cancelled { "cancelled" } else { "failed" }.into(),
                        last_error: Some(reason.clone()),
                        ..Default::default()
                    },
                );
                MemoryDreamReport {
                    ran: true,
                    cancelled,
                    reason,
                    model_calls: 1,
                    ..Default::default()
                }
            }
        }
    }

    /// Hook called after capture committed real observations. Automatic Dream
    /// runs only when a new memory batch is due; otherwise no model request is
    /// made.
    pub(crate) async fn memory_dream_after_capture(
        &self,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
    ) {
        let report = self
            .run_memory_dream(db, session_id, model, false, false)
            .await;
        if report.ran {
            tracing::info!(
                merged = report.merged,
                superseded = report.superseded,
                archived = report.archived,
                "memory Dream pass finished"
            );
        }
    }

    /// Manual `/dream` / Desktop / CLI memory Dream. Returns the actionable
    /// result the UI renders.
    pub(crate) async fn run_memory_dream_manual(
        &self,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
    ) -> (bool, String) {
        let report = self
            .run_memory_dream(db, session_id, model, true, false)
            .await;
        if report.cancelled {
            return (
                false,
                "Memory Dream was cancelled before it finished.".to_owned(),
            );
        }
        if !report.ran {
            return (
                false,
                format!("Memory Dream did not run: {}", report.reason),
            );
        }
        if !report.reason.is_empty() {
            return (false, report.reason);
        }
        (
            true,
            format!(
                "Memory Dream finished: merged {}, superseded {}, archived {}, promotion suggestions {}.",
                report.merged, report.superseded, report.archived, report.suggested
            ),
        )
    }
}

/// Pause, resume, cancel and inspect the incremental memory Dream pass.
/// Pause and cancel requests are persisted per Space so another Host sharing
/// the state database observes them, and cancel also signals the local worker.
impl MindSpaceRuntime {
    fn dream_state_for_control(&self) -> Result<(ResolvedBinding, StateStore), String> {
        let binding = self
            .resolve_binding()?
            .ok_or_else(|| "MindSpace is disabled or not initialized".to_owned())?;
        let state = StateStore::open_existing(&binding.config.state_db_path())
            .map_err(|error| error.to_string())?;
        Ok((binding, state))
    }

    /// Current Dream control state for the bound Space.
    pub(crate) async fn memory_dream_status(&self) -> Result<serde_json::Value, String> {
        let (binding, state) = self.dream_state_for_control()?;
        let paused = pause_requested(&state, &binding.space_id);
        let cancel_owner = state
            .get_meta(&cancel_key(&binding.space_id))
            .map_err(|error| error.to_string())?;
        let last_dream_at = state
            .get_meta(&last_key(&binding.space_id))
            .ok()
            .flatten()
            .filter(|value| !value.is_empty());
        let worker_running = match self.dream_worker.try_lock() {
            Ok(slot) => slot.is_some(),
            Err(_) => true,
        };
        let lease = state
            .list_active_scope_leases(leveler_core::now().timestamp())
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|lease| lease.scope_key == dream_lease_scope(&binding.space_id));
        let cancel_requested = lease
            .as_ref()
            .is_some_and(|lease| cancel_owner.as_deref() == Some(&lease.owner));
        Ok(serde_json::json!({
            "space_id": binding.space_id,
            "paused": paused,
            "running": worker_running || lease.is_some(),
            "cancel_requested": cancel_requested,
            "last_dream_at": last_dream_at,
        }))
    }

    /// Pause automatic and manual memory Dream passes for the bound Space.
    /// Returns true when the Space was not already paused.
    pub(crate) async fn pause_memory_dream(&self) -> Result<bool, String> {
        let (binding, state) = self.dream_state_for_control()?;
        let was_paused = pause_requested(&state, &binding.space_id);
        state
            .set_meta(&pause_key(&binding.space_id), "1")
            .map_err(|error| error.to_string())?;
        #[cfg(feature = "test-crash-barrier")]
        leveler_mindspace::memory_engine::test_barrier::hit("K20");
        self.notify_space_changed(&binding.space_id);
        Ok(!was_paused)
    }

    /// Resume memory Dream passes for the bound Space. Returns true when the
    /// Space was paused.
    pub(crate) async fn resume_memory_dream(&self) -> Result<bool, String> {
        let (binding, state) = self.dream_state_for_control()?;
        let was_paused = pause_requested(&state, &binding.space_id);
        state
            .set_meta(&pause_key(&binding.space_id), "")
            .map_err(|error| error.to_string())?;
        self.notify_space_changed(&binding.space_id);
        Ok(was_paused)
    }

    /// Cancel the currently running memory Dream pass for the bound Space.
    /// Returns false when no pass is active; a later pass is unaffected.
    pub(crate) async fn cancel_memory_dream(&self) -> Result<bool, String> {
        let (binding, state) = self.dream_state_for_control()?;
        let lease = state
            .list_active_scope_leases(leveler_core::now().timestamp())
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|lease| lease.scope_key == dream_lease_scope(&binding.space_id));
        let worker_token = self.dream_worker.lock().await.clone();
        if lease.is_none() && worker_token.is_none() {
            return Ok(false);
        }
        if let Some(lease) = lease {
            state
                .set_meta(&cancel_key(&binding.space_id), &lease.owner)
                .map_err(|error| error.to_string())?;
        }
        self.notify_space_changed(&binding.space_id);
        if let Some(token) = worker_token {
            token.cancel();
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "memory_dream_tests.rs"]
mod contract_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mindspace::memory::MemorySessionContext;

    #[test]
    fn dream_scopes_include_bot_private_only_for_a_bot_session() {
        let ordinary = MemorySessionContext {
            session_id: Some("ordinary-session".to_owned()),
            project_key: Some("project-a".to_owned()),
            bot_id: None,
            project_ephemeral: false,
        };
        let scopes = dream_scopes(&ordinary);
        assert!(scopes.contains(&MemoryScope::Global));
        assert!(scopes.contains(&MemoryScope::Project {
            project_key: "project-a".to_owned()
        }));
        assert!(scopes.iter().all(|scope| !matches!(
            scope,
            MemoryScope::Bot { .. } | MemoryScope::BotProject { .. }
        )));

        let bot = MemorySessionContext {
            bot_id: Some("bot-1".to_owned()),
            ..ordinary
        };
        let scopes = dream_scopes(&bot);
        assert!(!scopes.contains(&MemoryScope::Global));
        assert!(!scopes.contains(&MemoryScope::Project {
            project_key: "project-a".to_owned()
        }));
        assert!(scopes.contains(&MemoryScope::Bot {
            bot_id: "bot-1".to_owned()
        }));
        assert!(scopes.contains(&MemoryScope::BotProject {
            bot_id: "bot-1".to_owned(),
            project_key: "project-a".to_owned()
        }));

        let projectless_bot = MemorySessionContext {
            session_id: Some("bot-chat".to_owned()),
            project_key: None,
            bot_id: Some("bot-1".to_owned()),
            project_ephemeral: false,
        };
        let scopes = dream_scopes(&projectless_bot);
        assert!(scopes.contains(&MemoryScope::Bot {
            bot_id: "bot-1".to_owned()
        }));
        assert!(
            scopes
                .iter()
                .all(|scope| !matches!(scope, MemoryScope::BotProject { .. }))
        );
    }
}
