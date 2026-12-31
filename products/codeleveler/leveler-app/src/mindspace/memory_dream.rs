//! Incremental memory Dream (MSM-R7).
//!
//! Dream consolidates the unified memory notes that changed since its durable
//! cursor: merging duplicate/same-topic notes, superseding outdated facts and
//! archiving stale ones. It never runs a model request when there is no new
//! content, only targets automatically learned notes (user-authored notes are
//! never rewritten), and applies every change through the same MindSpace
//! commit authority with CAS. The model never writes files.

use std::collections::BTreeSet;
use std::time::Duration;

use leveler_core::SessionId;
use leveler_memory::config::MemoryRollout;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, actor_may_write_scope,
    create_memory_note, list_memory_nodes, node_memory_info, resolve_memory_node,
    transition_memory_note,
};
use leveler_mindspace::model::{NodeStatus, NodeTrust, now_utc_rfc3339};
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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOperation {
    op: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    replace_path: Option<String>,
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
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["operations"],
        "properties": {
            "operations": {
                "type": "array",
                "maxItems": MEMORY_DREAM_MAX_OPS,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["op"],
                    "properties": {
                        "op": { "type": "string", "enum": ["merge", "supersede", "archive", "promote", "noop"] },
                        "paths": { "type": "array", "items": { "type": "string" } },
                        "title": { "type": ["string", "null"] },
                        "category": {
                            "type": ["string", "null"],
                            "enum": [null, "profile", "preferences", "relationships", "experiences", "decisions", "daily", "general"]
                        },
                        "body": { "type": ["string", "null"] },
                        "replace_path": { "type": ["string", "null"] }
                    }
                }
            }
        }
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
    let mut scopes = vec![MemoryScope::Global];
    if let Some(scope) = context.project_scope() {
        scopes.push(scope);
    }
    // Bot-private scopes are only visible to a Dream pass started from that
    // Bot's own session (which carries the Bot actor and authority). The
    // shared ordinary/CLI Dream pass never rewrites Bot-private notes.
    if let Some(scope) = context.bot_scope() {
        scopes.push(scope);
    }
    if let Some(scope) = context.bot_project_scope() {
        scopes.push(scope);
    }
    scopes
}

fn cursor_key(space_id: &str) -> String {
    format!("memory_dream_cursor.{space_id}")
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

fn cancel_requested(state: &StateStore, space_id: &str) -> bool {
    state
        .get_meta(&cancel_key(space_id))
        .ok()
        .flatten()
        .is_some_and(|value| !value.is_empty())
}

fn dream_lease_scope(space_id: &str) -> String {
    format!("memory-dream:{space_id}")
}

fn persisted_cancel_requested(config: &leveler_mindspace::MindSpaceConfig, space_id: &str) -> bool {
    StateStore::open_existing(&config.state_db_path())
        .map(|state| cancel_requested(&state, space_id))
        .unwrap_or(false)
}

struct DreamInput {
    notes: Vec<DreamInputNote>,
    paths_in_scope: BTreeSet<String>,
    cursor_after: String,
}

fn collect_input(
    binding: &ResolvedBinding,
    scopes: &[MemoryScope],
    session_scope: Option<&str>,
    bypass_threshold: bool,
    min_pending: usize,
) -> Result<Option<DreamInput>, String> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
        .map_err(|error| error.to_string())?;
    let space_id = binding.space_id.clone();
    let state = service.state();
    let cursor = state
        .get_meta(&cursor_key(&space_id))
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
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
            memory.node.trust != NodeTrust::UserAuthored
                && memory.node.updated_at.as_str() > cursor.as_str()
        })
        .collect();
    if pending.is_empty() {
        return Ok(None);
    }
    // Eligibility (R7.2): a full batch of changed notes, or the oldest
    // unprocessed note waiting longer than a day, or an explicit manual run.
    if !bypass_threshold {
        pending.sort_by(|left, right| left.node.updated_at.cmp(&right.node.updated_at));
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
    pending.sort_by(|left, right| left.node.updated_at.cmp(&right.node.updated_at));
    pending.truncate(MEMORY_DREAM_MAX_NOTES);
    let cursor_after = pending
        .last()
        .map(|memory| memory.node.updated_at.clone())
        .unwrap_or_default();
    let _ = session_scope;
    let mut paths_in_scope = BTreeSet::new();
    let mut notes = Vec::new();
    for memory in pending {
        let Some(info) = node_memory_info(&memory.node) else {
            continue;
        };
        paths_in_scope.insert(memory.node.path.clone());
        let body_excerpt = service
            .vault()
            .read_node_file(&memory.node.path)
            .ok()
            .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
            .and_then(|text| leveler_mindspace::markdown::parse_document(&text).ok())
            .map(|document| {
                document
                    .body
                    .trim()
                    .chars()
                    .take(MEMORY_DREAM_MAX_BODY_CHARS)
                    .collect::<String>()
            })
            .unwrap_or_default();
        notes.push(DreamInputNote {
            path: memory.node.path.clone(),
            scope: info.scope.as_str().to_owned(),
            category: info.category.as_str().to_owned(),
            trust: memory.node.trust.as_str().to_owned(),
            updated_at: memory.node.updated_at.clone(),
            title: memory.node.title.clone(),
            body_excerpt,
        });
    }
    if notes.is_empty() {
        return Ok(None);
    }
    Ok(Some(DreamInput {
        notes,
        paths_in_scope,
        cursor_after,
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
    if response.finish_reason == FinishReason::Length {
        return Err("memory Dream output was truncated".to_owned());
    }
    let arguments = response
        .message
        .content
        .iter()
        .find_map(|part| match part {
            ContentPart::ToolCall { call } if call.name == MEMORY_DREAM_TOOL_NAME => {
                Some(call.arguments.clone())
            }
            _ => None,
        })
        .ok_or_else(|| "memory Dream model did not call the required tool".to_owned())?;
    serde_json::from_value::<RawPlan>(arguments)
        .map_err(|error| format!("invalid memory Dream plan: {error}"))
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
    let state = service.state();
    let mut report = MemoryDreamReport {
        ran: true,
        reason: String::new(),
        ..Default::default()
    };
    let verified = |reference: &str| -> Result<
        (leveler_mindspace::model::Node, MemoryScope, MemoryCategory),
        String,
    > {
        let node = resolve_memory_node(&service, reference).map_err(|error| error.to_string())?;
        let info =
            node_memory_info(&node).ok_or_else(|| format!("{reference} is not a memory note"))?;
        if !scopes.contains(&info.scope)
            || !input.paths_in_scope.contains(&node.path)
            || !matches!(node.status, NodeStatus::Active | NodeStatus::Draft)
            || node.trust == NodeTrust::UserAuthored
        {
            return Err(format!(
                "{reference} is not eligible for Dream consolidation"
            ));
        }
        if !actor_may_write_scope(&actor.actor, &info.scope) {
            return Err(format!(
                "Dream may not write memory scope {}",
                info.scope.as_str()
            ));
        }
        Ok((node, info.scope, info.category))
    };
    for operation in plan.operations.iter().take(MEMORY_DREAM_MAX_OPS) {
        match operation.op.as_str() {
            "noop" => {}
            "merge" => {
                let mut sources = Vec::new();
                let mut seen = BTreeSet::new();
                for reference in &operation.paths {
                    if !seen.insert(reference.clone()) {
                        continue;
                    }
                    if let Ok(source) = verified(reference) {
                        sources.push(source);
                    }
                }
                if sources.len() < 2 {
                    continue;
                }
                let scope = sources[0].1.clone();
                if sources
                    .iter()
                    .any(|(_, other_scope, _)| other_scope != &scope)
                {
                    continue;
                }
                let category = operation
                    .category
                    .as_deref()
                    .and_then(|value| MemoryCategory::parse(value).ok())
                    .unwrap_or(sources[0].2);
                let Some(title) = operation
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                else {
                    continue;
                };
                let Some(body) = operation
                    .body
                    .as_deref()
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                else {
                    continue;
                };
                let mut source_ids: Vec<String> = Vec::new();
                let mut tags: Vec<String> = Vec::new();
                let mut aliases: Vec<String> = Vec::new();
                let mut all_draft = true;
                for (node, _, _) in &sources {
                    if node.status != NodeStatus::Draft {
                        all_draft = false;
                    }
                    for id in &node.source_ids {
                        if !source_ids.contains(id) {
                            source_ids.push(id.clone());
                        }
                    }
                    for tag in &node.tags {
                        if !tags.contains(tag) {
                            tags.push(tag.clone());
                        }
                    }
                    for alias in &node.aliases {
                        if !aliases.contains(alias) {
                            aliases.push(alias.clone());
                        }
                    }
                }
                // When none of the sources carried a source id,
                // `create_memory_note` records a fresh writer source.
                let mut draft = MemoryNoteDraft::new(scope.clone(), category, title, body);
                draft.status = if all_draft {
                    NodeStatus::Draft
                } else {
                    NodeStatus::Active
                };
                draft.trust = if all_draft {
                    NodeTrust::Claimed
                } else {
                    NodeTrust::EvidenceBacked
                };
                draft.source_ids = source_ids;
                draft.tags = tags;
                draft.aliases = aliases;
                match create_memory_note(&service, draft, actor, now, false) {
                    Ok(outcome) if outcome.applied() => {
                        for (node, _, _) in &sources {
                            let _ = transition_memory_note(
                                &service,
                                &node.node_id,
                                None,
                                NodeStatus::Superseded,
                                actor,
                                now,
                            );
                        }
                        report.merged += 1;
                    }
                    Ok(other) => {
                        tracing::warn!(status = %other.status, "memory Dream merge did not apply");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "memory Dream merge failed");
                    }
                }
            }
            "supersede" => {
                let Some(old_ref) = operation.paths.first() else {
                    continue;
                };
                let Some(new_ref) = operation.replace_path.as_deref() else {
                    continue;
                };
                let Ok((old, old_scope, _)) = verified(old_ref) else {
                    continue;
                };
                let Ok(new_node) = resolve_memory_node(&service, new_ref) else {
                    continue;
                };
                let Some(new_info) = node_memory_info(&new_node) else {
                    continue;
                };
                if new_node.node_id == old.node_id
                    || new_info.scope != old_scope
                    || !scopes.contains(&new_info.scope)
                    || !matches!(new_node.status, NodeStatus::Active | NodeStatus::Draft)
                {
                    continue;
                }
                if let Ok(outcome) = transition_memory_note(
                    &service,
                    &old.node_id,
                    None,
                    NodeStatus::Superseded,
                    actor,
                    now,
                ) && outcome.status == "applied"
                {
                    report.superseded += 1;
                }
            }
            "archive" => {
                for reference in &operation.paths {
                    let Ok((node, _, _)) = verified(reference) else {
                        continue;
                    };
                    if let Ok(outcome) = transition_memory_note(
                        &service,
                        &node.node_id,
                        None,
                        NodeStatus::Archived,
                        actor,
                        now,
                    ) && outcome.status == "applied"
                    {
                        report.archived += 1;
                    }
                }
            }
            "promote" => {
                let mut references = Vec::new();
                let mut seen_paths = BTreeSet::new();
                for reference in &operation.paths {
                    if !seen_paths.insert(reference.clone()) {
                        continue;
                    }
                    if let Ok((node, _, _)) = verified(reference) {
                        references.push(node.path);
                    }
                }
                if references.is_empty() {
                    continue;
                }
                let Some(title) = operation
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                else {
                    continue;
                };
                let Some(body) = operation
                    .body
                    .as_deref()
                    .map(str::trim)
                    .filter(|body| !body.is_empty())
                else {
                    continue;
                };
                match leveler_mindspace::promotion::propose_memory_promotion(
                    &service,
                    &references,
                    "03-Knowledge",
                    title,
                    body,
                    actor,
                    now,
                ) {
                    Ok(Some(_proposal)) => {
                        report.suggested += 1;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "memory Dream promotion suggestion skipped");
                    }
                }
            }
            other => {
                tracing::warn!(op = other, "unknown memory Dream operation skipped");
            }
        }
    }
    // Mark the processed range done even when every operation was skipped:
    // otherwise the same notes would be sent to the model again on every pass.
    state
        .set_meta(&cursor_key(space_id), &input.cursor_after)
        .map_err(|error| error.to_string())?;
    let _ = state.set_meta(&last_key(space_id), now);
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
        let report = self
            .run_memory_dream_body(db, session_id, model, manual, idle, binding.clone(), cancel)
            .await;
        // A cancel request targets the one pass allowed by the lease; once it
        // settles, clear the request so a later pass starts normally.
        let _ = state.set_meta(&cancel_key(&binding.space_id), "");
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
        manual: bool,
        idle: bool,
        binding: ResolvedBinding,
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
        let session_for_input = session_id.as_str().to_owned();
        let input = match tokio::task::spawn_blocking(move || {
            collect_input(
                &binding_for_input,
                &scopes_for_input,
                Some(&session_for_input),
                manual || idle,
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
        let cancelled_before_call =
            cancel.is_cancelled() || persisted_cancel_requested(&binding.config, &binding.space_id);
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
                    || persisted_cancel_requested(&binding.config, &binding.space_id);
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
                        last_error: Some(error),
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
        if cancel.is_cancelled() || persisted_cancel_requested(&binding.config, &binding.space_id) {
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
        let actor = MemoryActor {
            principal: "usr_local".to_owned(),
            actor: "dream".to_owned(),
            session_id: Some(session_id.as_str().to_owned()),
            model: Some(route.to_string()),
        };
        let config = binding.config.clone();
        let space_id = binding.space_id.clone();
        let scopes_for_apply = scopes.clone();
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
        .await;
        match applied {
            Ok(Ok(mut report)) => {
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
            Ok(Err(error)) => {
                tracing::warn!(%error, "memory Dream apply failed");
                MemoryDreamReport {
                    ran: true,
                    reason: format!("memory Dream apply failed: {error}"),
                    model_calls: 1,
                    ..Default::default()
                }
            }
            Err(error) => {
                tracing::warn!(%error, "memory Dream apply task failed");
                MemoryDreamReport {
                    ran: true,
                    reason: format!("memory Dream apply task failed: {error}"),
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
        let cancel_requested = cancel_requested(&state, &binding.space_id);
        let last_dream_at = state
            .get_meta(&last_key(&binding.space_id))
            .ok()
            .flatten()
            .filter(|value| !value.is_empty());
        let worker_running = match self.dream_worker.try_lock() {
            Ok(slot) => slot.is_some(),
            Err(_) => true,
        };
        let lease_running = state
            .list_active_scope_leases(leveler_core::now().timestamp())
            .map(|leases| {
                leases
                    .iter()
                    .any(|lease| lease.scope_key == dream_lease_scope(&binding.space_id))
            })
            .unwrap_or(false);
        Ok(serde_json::json!({
            "space_id": binding.space_id,
            "paused": paused,
            "running": worker_running || lease_running,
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
        let lease_running = state
            .list_active_scope_leases(leveler_core::now().timestamp())
            .map(|leases| {
                leases
                    .iter()
                    .any(|lease| lease.scope_key == dream_lease_scope(&binding.space_id))
            })
            .unwrap_or(false);
        let worker_token = self.dream_worker.lock().await.clone();
        if !lease_running && worker_token.is_none() {
            return Ok(false);
        }
        state
            .set_meta(
                &cancel_key(&binding.space_id),
                &leveler_core::now().timestamp().to_string(),
            )
            .map_err(|error| error.to_string())?;
        self.notify_space_changed(&binding.space_id);
        if let Some(token) = worker_token {
            token.cancel();
        }
        Ok(true)
    }
}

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
