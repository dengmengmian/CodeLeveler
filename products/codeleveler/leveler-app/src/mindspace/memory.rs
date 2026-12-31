//! Unified memory (MSM): MindSpace Vault Markdown is the only long-term
//! memory authority. This module owns session scope resolution, explicit
//! remembers, lifecycle transitions, forgets, unified recall context and the
//! UI projection used by the runtime's memory pages.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use leveler_client_protocol::{
    UiMemoryActionResult, UiMemoryActivity, UiMemoryFile, UiMemoryFileContent, UiMemoryScope,
    UiMemorySession, UiMemoryStatus,
};
use leveler_core::SessionId;
use leveler_memory::config::MemoryRollout;
use leveler_memory::{CaptureStore, MemoryScope as LegacyMemoryScope};
use leveler_mindspace::MindSpaceService;
use leveler_mindspace::StateStore;
use leveler_mindspace::forget::{ForgetOutcome, ForgetReason};
use leveler_mindspace::ids::deterministic_id;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryNoteOutcome, MemoryScope,
    actor_may_write_scope, classify_memory_path, create_memory_note, forget_memory_note,
    list_memory_nodes, node_memory_info, resolve_memory_node, transition_memory_note,
};
use leveler_mindspace::model::{
    EvidenceLevel, Node, NodeStatus, NodeTrust, Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_storage::{Database, SessionRepository};

use super::{KnowledgeBackend, MindSpaceRuntime, ResolvedBinding};
use crate::memory::workspace::{is_ephemeral_cwd, workspace_dir_name};

/// Preview cap for one memory note read by the UI/CLI (matches the old page).
const MEMORY_PREVIEW_BYTES_MAX: u64 = 1024 * 1024;
/// Bounded core memory block placed in the stable session prefix.
const CORE_MEMORY_MAX_BYTES: usize = 2400;
const CORE_MEMORY_EXCERPT_CHARS: usize = 160;

/// Resolved identity and project context for one memory operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MemorySessionContext {
    pub session_id: Option<String>,
    /// Stable project key (`slug-hash8`) of the session's fixed project, or
    /// `None` for a projectless session / ephemeral workspace.
    pub project_key: Option<String>,
    /// Persistent Bot id when the session belongs to a Bot.
    pub bot_id: Option<String>,
    /// The session's repository is a temporary working directory.
    pub project_ephemeral: bool,
}

impl MemorySessionContext {
    pub(crate) fn actor(&self) -> String {
        match &self.bot_id {
            Some(id) => format!("bot:{id}"),
            None => "agent".to_owned(),
        }
    }

    pub(crate) fn write_actor(&self) -> MemoryActor {
        MemoryActor {
            principal: "usr_local".to_owned(),
            actor: self.actor(),
            session_id: self.session_id.clone(),
            model: None,
        }
    }

    pub(crate) fn project_scope(&self) -> Option<MemoryScope> {
        self.project_key
            .as_ref()
            .map(|project_key| MemoryScope::Project {
                project_key: project_key.clone(),
            })
    }

    pub(crate) fn bot_scope(&self) -> Option<MemoryScope> {
        self.bot_id.as_ref().map(|bot_id| MemoryScope::Bot {
            bot_id: bot_id.clone(),
        })
    }

    pub(crate) fn bot_project_scope(&self) -> Option<MemoryScope> {
        match (&self.bot_id, &self.project_key) {
            (Some(bot_id), Some(project_key)) => Some(MemoryScope::BotProject {
                bot_id: bot_id.clone(),
                project_key: project_key.clone(),
            }),
            _ => None,
        }
    }

    /// Every memory scope this identity may read in recall and listing.
    pub(crate) fn recall_scopes(&self) -> Vec<MemoryScope> {
        let mut scopes = vec![MemoryScope::Global];
        if let Some(scope) = self.project_scope() {
            scopes.push(scope);
        }
        if let Some(scope) = self.bot_scope() {
            scopes.push(scope);
        }
        if let Some(scope) = self.bot_project_scope() {
            scopes.push(scope);
        }
        scopes
    }

    /// Parse the model-facing scope argument for this identity.
    pub(crate) fn scope_for_arg(&self, arg: &str) -> Result<MemoryScope, String> {
        match arg {
            "global" => Ok(MemoryScope::Global),
            "project" | "workspace" => self.project_scope().ok_or_else(|| {
                "This session has no project context, so project memory is unavailable; \
                 use global scope (or a Bot scope in a Bot session)."
                    .to_owned()
            }),
            "bot" => self.bot_scope().ok_or_else(|| {
                "Only a Bot session can use Bot memory; this is an ordinary Agent session."
                    .to_owned()
            }),
            "bot_project" => self.bot_project_scope().ok_or_else(|| {
                "Bot × Project memory requires a Bot session with a project context.".to_owned()
            }),
            other => Err(format!(
                "unknown memory scope `{other}`; use global, project, bot or bot_project"
            )),
        }
    }

    /// Default scope for an explicit user command (`/remember`, CLI, UI).
    pub(crate) fn default_write_scope(&self) -> MemoryScope {
        match &self.bot_id {
            Some(bot_id) => MemoryScope::Bot {
                bot_id: bot_id.clone(),
            },
            None => MemoryScope::Global,
        }
    }
}

/// One memory note projected for CLI/UI listing.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MemoryListEntry {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub scope: MemoryScope,
    pub category: MemoryCategory,
    pub state: NodeStatus,
    pub trust: NodeTrust,
    pub updated_at: String,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub sources: Vec<String>,
}

/// One unified recall hit (memory or knowledge) projected for clients.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MemorySearchHit {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub scope: String,
    pub category: Option<String>,
    pub excerpt: String,
}

impl MindSpaceRuntime {
    /// Resolve the memory identity/project context for a session (or the
    /// process workspace when no session is named).
    pub(crate) async fn memory_context(&self, session: Option<&str>) -> MemorySessionContext {
        let Some(session_id) = session else {
            let ephemeral = is_ephemeral_cwd(&self.workspace);
            return MemorySessionContext {
                session_id: None,
                project_key: (!ephemeral).then(|| workspace_dir_name(&self.workspace)),
                bot_id: None,
                project_ephemeral: ephemeral,
            };
        };
        let mut context = MemorySessionContext {
            session_id: Some(session_id.to_owned()),
            ..Default::default()
        };
        let Ok(db) = Database::connect(&self.database_path).await else {
            return context;
        };
        let id = SessionId::new(session_id.to_owned());
        let repo = SessionRepository::new(&db);
        if let Ok(Some(record)) = repo.get(&id).await
            && let Some(repository) = record.repository
        {
            let path = PathBuf::from(repository);
            if is_ephemeral_cwd(&path) {
                context.project_ephemeral = true;
            } else {
                context.project_key = Some(workspace_dir_name(&path));
            }
        }
        if let Ok(Some(identity)) = repo.identity(&id).await
            && identity.kind == "bot"
        {
            context.bot_id = Some(identity.id);
        }
        context
    }

    /// Open the bound Space for memory operations.
    pub(crate) fn open_memory_service(&self) -> Result<MindSpaceService, String> {
        let binding = self
            .resolve_binding()?
            .ok_or_else(|| "MindSpace is disabled or not initialized".to_owned())?;
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
            .map_err(|error| error.to_string())
    }

    fn memory_route_ready(&self, session: Option<&str>) -> bool {
        self.enabled() && self.route(session).backend == KnowledgeBackend::MindSpace
    }

    /// Create one active memory note from an explicit remember request.
    ///
    /// The note is saved immediately in Vault Markdown (no knowledge-approval
    /// round) and is recallable in the next turn/session.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn remember_memory(
        &self,
        context: &MemorySessionContext,
        scope_arg: &str,
        category_arg: Option<&str>,
        content: &str,
        supersedes: Option<&str>,
        explicit: bool,
    ) -> Result<MemoryNoteOutcome, String> {
        let content = content.trim();
        if content.is_empty() {
            return Err("the note is empty".to_owned());
        }
        let scope = if scope_arg == "default" {
            context.default_write_scope()
        } else {
            context.scope_for_arg(scope_arg)?
        };
        let category = match category_arg {
            Some(value) => MemoryCategory::parse(value).map_err(|error| error.to_string())?,
            None => MemoryCategory::Preferences,
        };
        let session_id = context.session_id.as_deref().unwrap_or("__memory__");
        let ready = self
            .ensure_for_write(session_id, !explicit)
            .await
            .map_err(|error| error.to_string())?;
        if !ready {
            return Err(
                "Memory is disabled, or MindSpace is not initialized; nothing was saved."
                    .to_owned(),
            );
        }
        let title = remember_title(content);
        let content = content.to_owned();
        let actor = context.write_actor();
        let supersedes = supersedes.map(str::to_owned);
        let now = now_utc_rfc3339();
        let service = self.open_memory_service()?;
        let outcome = tokio::task::spawn_blocking(move || {
            let supersedes_id = match supersedes.as_deref() {
                Some(reference) => Some(resolve_memory_node(&service, reference)?.node_id),
                None => None,
            };
            let mut draft = MemoryNoteDraft::new(scope, category, &title, &content);
            draft.trust = NodeTrust::UserAuthored;
            draft.status = NodeStatus::Active;
            draft.node_id = None;
            draft.supersedes = supersedes_id;
            create_memory_note(&service, draft, &actor, &now, explicit)
        })
        .await
        .map_err(|error| format!("memory remember task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        if outcome.status == "conflict" {
            return Err(outcome
                .reason
                .unwrap_or_else(|| "memory write conflicted with current content".to_owned()));
        }
        Ok(outcome)
    }

    /// Move a memory note through its lifecycle (confirm candidate, reject,
    /// archive, supersede, expire, restore).
    pub(crate) async fn transition_memory(
        &self,
        context: &MemorySessionContext,
        reference: &str,
        status: NodeStatus,
    ) -> Result<MemoryNoteOutcome, String> {
        let service = self.open_memory_service()?;
        let actor = context.write_actor();
        let now = now_utc_rfc3339();
        let reference = reference.to_owned();
        let outcome = tokio::task::spawn_blocking(move || {
            let node = resolve_memory_node(&service, &reference)?;
            if !actor_may_write_scope(
                &actor.actor,
                &node_memory_info(&node)
                    .map(|info| info.scope)
                    .unwrap_or(MemoryScope::Global),
            ) {
                return Err(leveler_mindspace::MindSpaceError::Forbidden(
                    "this identity may not change this memory note".to_owned(),
                ));
            }
            transition_memory_note(&service, &node.node_id, None, status, &actor, &now)
        })
        .await
        .map_err(|error| format!("memory transition task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        if outcome.status == "conflict" {
            return Err(outcome
                .reason
                .unwrap_or_else(|| "memory note changed concurrently".to_owned()));
        }
        Ok(outcome)
    }

    /// Forget one memory note through the tombstone authority.
    pub(crate) async fn forget_memory(
        &self,
        context: &MemorySessionContext,
        reference: &str,
        expected_hash: Option<&str>,
    ) -> Result<(String, ForgetOutcome), String> {
        let service = self.open_memory_service()?;
        let actor = context.write_actor();
        let reference = reference.trim().to_owned();
        let expected_hash = expected_hash.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let node = resolve_memory_node(&service, &reference)?.node_id;
            let outcome = forget_memory_note(
                &service,
                &reference,
                expected_hash.as_deref(),
                &actor,
                ForgetReason::UserRequest,
            )?;
            Ok::<_, leveler_mindspace::MindSpaceError>((node, outcome))
        })
        .await
        .map_err(|error| format!("memory forget task failed: {error}"))?
        .map_err(|error| error.to_string())
    }

    /// List memory notes visible to this identity.
    pub(crate) async fn memory_list(
        &self,
        context: &MemorySessionContext,
        states: Option<&[NodeStatus]>,
    ) -> Result<Vec<MemoryListEntry>, String> {
        let scopes = context.recall_scopes();
        let states = states.map(<[NodeStatus]>::to_vec);
        let service = self.open_memory_service()?;
        let entries = tokio::task::spawn_blocking(move || {
            let nodes = list_memory_nodes(&service, &scopes, states.as_deref(), None)?;
            Ok::<_, leveler_mindspace::MindSpaceError>(
                nodes
                    .into_iter()
                    .map(|memory| MemoryListEntry {
                        node_id: memory.node.node_id,
                        path: memory.node.path,
                        title: memory.node.title,
                        scope: memory.scope,
                        category: memory.category,
                        state: memory.node.status,
                        trust: memory.node.trust,
                        updated_at: memory.node.updated_at,
                        valid_from: memory.node.valid_from,
                        valid_until: memory.node.valid_until,
                        sources: memory.node.source_ids,
                    })
                    .collect(),
            )
        })
        .await
        .map_err(|error| format!("memory list task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        Ok(entries)
    }

    /// Stable core-memory block for the session prefix: a small bounded list
    /// of active memory notes relevant to this identity/project. Byte-stable
    /// while memory is unchanged (no timestamps or randomized ordering).
    pub(crate) async fn core_memory_block(&self, session_scope: Option<&str>) -> Option<Arc<str>> {
        if !self.memory_route_ready(session_scope) {
            return None;
        }
        let context = self.memory_context(session_scope).await;
        let scopes = context.recall_scopes();
        let binding = self.resolve_binding().ok().flatten()?;
        let session = session_scope.unwrap_or("__process__").to_owned();
        let block = tokio::task::spawn_blocking(move || build_core_memory(&binding, &scopes))
            .await
            .ok()??;
        let cache_key = session;
        let mut cache = self
            .memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= 256 && !cache.contains_key(&cache_key) {
            cache.clear();
        }
        let entry = cache
            .entry(cache_key)
            .or_insert_with(|| (String::new(), Arc::from("")));
        if entry.0 == block.0 {
            return Some(entry.1.clone());
        }
        let text: Arc<str> = Arc::from(block.1.as_str());
        *entry = (block.0, text.clone());
        Some(text)
    }
}

fn remember_title(content: &str) -> String {
    let first = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Memory");
    let cleaned = first.trim_start_matches(['#', '-', '*', ' ']).trim();
    let title: String = cleaned.chars().take(80).collect();
    if title.is_empty() {
        "Memory".to_owned()
    } else {
        title
    }
}

fn category_rank(category: MemoryCategory) -> u8 {
    match category {
        MemoryCategory::Profile => 0,
        MemoryCategory::Preferences => 1,
        MemoryCategory::Relationships => 2,
        MemoryCategory::Decisions => 3,
        MemoryCategory::Experiences => 4,
        MemoryCategory::Daily => 5,
        MemoryCategory::Archive => 6,
        MemoryCategory::General => 7,
    }
}

fn scope_rank(scope: &MemoryScope) -> u8 {
    match scope {
        MemoryScope::BotProject { .. } => 0,
        MemoryScope::Bot { .. } => 1,
        MemoryScope::Project { .. } => 2,
        MemoryScope::Global => 3,
    }
}

/// Build the bounded core memory block plus its byte-stability signature.
fn build_core_memory(
    binding: &ResolvedBinding,
    scopes: &[MemoryScope],
) -> Option<(String, String)> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).ok()?;
    let nodes = list_memory_nodes(&service, scopes, Some(&[NodeStatus::Active]), None).ok()?;
    // The stable prefix carries only user-authored core memory. Automatically
    // captured facts (evidence_backed/claimed) are served by the trailing
    // recall brief so a capture never invalidates the provider prefix cache.
    let nodes: Vec<_> = nodes
        .into_iter()
        .filter(|memory| memory.node.trust == NodeTrust::UserAuthored)
        .collect();
    if nodes.is_empty() {
        return None;
    }
    let mut ordered = nodes;
    ordered.sort_by(|left, right| {
        (
            scope_rank(&left.scope),
            category_rank(left.category),
            &left.node.path,
        )
            .cmp(&(
                scope_rank(&right.scope),
                category_rank(right.category),
                &right.node.path,
            ))
    });
    let mut signature = String::new();
    let mut body = String::from(
        "## Long-term memory\n\n\
         Active notes from MindSpace memory (`06-Memory/`). They are historical context, not \
         the current instruction: follow the user's current message, project rules and \
         permissions when they disagree. Read a note with `read` for detail; update with \
         `memory_remember` (use `supersedes` for corrections) or remove with `memory_forget`.\n",
    );
    for memory in ordered {
        let Some(info) = node_memory_info(&memory.node) else {
            continue;
        };
        let excerpt = read_memory_excerpt(&service, &memory.node);
        let scope_label = memory_scope_label(&info.scope);
        let line = format!(
            "- [{scope_label}/{}] {} — `{}`\n",
            info.category.as_str(),
            excerpt.title,
            memory.node.path
        );
        let statement = excerpt.statement;
        let statement_line = if statement.is_empty() {
            String::new()
        } else {
            format!("  {statement}\n")
        };
        if body.len() + line.len() + statement_line.len() > CORE_MEMORY_MAX_BYTES {
            body.push_str("- … (more memory notes omitted)\n");
            break;
        }
        signature.push_str(&memory.node.node_id);
        signature.push(':');
        signature.push_str(&memory.node.content_hash);
        signature.push('|');
        body.push_str(&line);
        body.push_str(&statement_line);
    }
    if signature.is_empty() {
        return None;
    }
    Some((signature, body))
}

fn memory_scope_label(scope: &MemoryScope) -> String {
    match scope {
        MemoryScope::Global => "global".to_owned(),
        MemoryScope::Project { project_key } => format!("project:{project_key}"),
        MemoryScope::Bot { bot_id } => format!("bot:{bot_id}"),
        MemoryScope::BotProject {
            bot_id,
            project_key,
        } => format!("bot:{bot_id}/project:{project_key}"),
    }
}

struct MemoryExcerpt {
    title: String,
    statement: String,
}

fn read_memory_excerpt(service: &MindSpaceService, node: &Node) -> MemoryExcerpt {
    let title = node.title.clone();
    let statement = service
        .vault()
        .read_node_file(&node.path)
        .ok()
        .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
        .and_then(|text| leveler_mindspace::markdown::parse_document(&text).ok())
        .map(|document| {
            document
                .body
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with('#'))
                .unwrap_or("")
                .to_owned()
        })
        .unwrap_or_default();
    let statement: String = statement.chars().take(CORE_MEMORY_EXCERPT_CHARS).collect();
    MemoryExcerpt { title, statement }
}

/// Materialize committed capture observations into Vault memory notes.
///
/// `files` are scope-relative paths returned by `CaptureStore::commit` (or
/// `None` to scan the whole inbox for recovery). Existing deterministic node
/// ids make this idempotent: a crash between capture commit and note creation
/// is repaired by re-running the same observation file.
impl MindSpaceRuntime {
    pub(crate) async fn materialize_capture_files(
        &self,
        binding: &ResolvedBinding,
        files: &[PathBuf],
    ) -> Result<usize, String> {
        let space_id = binding.space_id.clone();
        let root = binding.capture_root.clone();
        let absolute: Vec<PathBuf> = files.iter().map(|relative| root.join(relative)).collect();
        let parsed = tokio::task::spawn_blocking(move || {
            let mut parsed = Vec::new();
            for path in absolute {
                match super::observation::parse_capture_observation(&path, &space_id) {
                    Ok(observation) => parsed.push(observation),
                    Err(error) => {
                        tracing::warn!(%error, path = %path.display(), "capture observation parse failed");
                    }
                }
            }
            parsed
        })
        .await
        .map_err(|error| format!("capture materialize parse task failed: {error}"))?;
        if parsed.is_empty() {
            return Ok(0);
        }
        let mut contexts: HashMap<String, MemorySessionContext> = HashMap::new();
        for observation in &parsed {
            if !contexts.contains_key(&observation.session_id) {
                let context = self.memory_context(Some(&observation.session_id)).await;
                contexts.insert(observation.session_id.clone(), context);
            }
        }
        let now = now_utc_rfc3339();
        let space_id = binding.space_id.clone();
        let config = binding.config.clone();
        let created = tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing(&config, Some(&space_id))
                .map_err(|error| error.to_string())?;
            let mut created = 0usize;
            for observation in parsed {
                let context = contexts
                    .get(&observation.session_id)
                    .cloned()
                    .unwrap_or_default();
                match materialize_one_observation(&service, &observation, &context, &now) {
                    Ok(true) => created += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            observation = %observation.observation_id,
                            "capture observation was not materialized into memory"
                        );
                    }
                }
            }
            Ok::<_, String>(created)
        })
        .await
        .map_err(|error| format!("capture materialize task failed: {error}"))??;
        self.memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(created)
    }

    /// Scan the bound capture inbox and materialize every observation whose
    /// deterministic memory note is not yet present (restart recovery).
    pub(crate) async fn recover_capture_materialization(&self) {
        let Ok(Some(binding)) = self.resolve_binding() else {
            return;
        };
        self.recover_capture_materialization_for(&binding).await;
    }

    async fn recover_capture_materialization_for(&self, binding: &ResolvedBinding) {
        let capture_root = binding.capture_root.clone();
        let inbox = capture_root.join("observations/_inbox");
        let files = tokio::task::spawn_blocking(move || {
            let mut files = Vec::new();
            let Ok(entries) = std::fs::read_dir(&inbox) else {
                return files;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "md")
                    && let Ok(relative) = path.strip_prefix(&capture_root)
                {
                    files.push(relative.to_path_buf());
                }
            }
            files.sort();
            files
        })
        .await
        .unwrap_or_default();
        if files.is_empty() {
            return;
        }
        if let Err(error) = self.materialize_capture_files(binding, &files).await {
            tracing::warn!(%error, "capture materialization recovery failed");
        }
    }
}

fn materialize_one_observation(
    service: &MindSpaceService,
    observation: &super::observation::ParsedCaptureObservation,
    context: &MemorySessionContext,
    now: &str,
) -> Result<bool, String> {
    let space_id = service.space().space_id.clone();
    let state = service.state();
    if state
        .is_fingerprint_suppressed(&space_id, "source_id", &observation.source_id)
        .map_err(|error| error.to_string())?
        || state
            .is_fingerprint_suppressed(&space_id, "content_hash", &observation.source_content_hash)
            .map_err(|error| error.to_string())?
    {
        return Ok(false);
    }
    if leveler_mindspace::forget::is_text_suppressed(state, &space_id, &observation.statement)
        .map_err(|error| error.to_string())?
        || observation
            .body
            .as_deref()
            .map(|body| {
                leveler_mindspace::forget::is_text_suppressed(state, &space_id, body)
                    .map_err(|error| error.to_string())
            })
            .transpose()?
            .unwrap_or(false)
    {
        return Ok(false);
    }
    // Secret-shaped observation text is refused, never stored.
    if leveler_mindspace::secret::ensure_no_secret(&observation.statement).is_err() {
        return Ok(false);
    }
    if let Some(body) = observation.body.as_deref()
        && leveler_mindspace::secret::ensure_no_secret(body).is_err()
    {
        return Ok(false);
    }
    let (scope, state_status, trust) = capture_target(observation, context);
    // Cross-role / continuation deduplication: the same fact repeated by a
    // parent, subagent, worker, group member or resumed turn must not become a
    // second active note in the same scope. Similarity is normalized-text
    // based (not raw string equality), so punctuation/whitespace/CJK variants
    // collapse while distinct facts stay separate.
    if capture_duplicate_exists(service, &scope, &observation.statement)
        .map_err(|error| error.to_string())?
    {
        return Ok(false);
    }
    let seed = format!(
        "{}\0{}\0{}\0{}\0{}",
        space_id,
        observation.job_id,
        observation.from_turn,
        observation.through_turn,
        observation.ordinal
    );
    let node_id = deterministic_id("nd", "msm-capture-node-v1", seed.as_bytes())
        .map_err(|error| error.to_string())?;
    if state
        .get_node(&space_id, &node_id)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Ok(false);
    }
    // Source provenance row (deterministic id from the capture parser).
    if state
        .get_source(&space_id, &observation.source_id)
        .map_err(|error| error.to_string())?
        .is_none()
    {
        let captured_at =
            chrono::DateTime::<chrono::Utc>::from_timestamp(observation.created_at, 0)
                .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                .unwrap_or_else(|| now.to_owned());
        let source = Source {
            schema_version: 1,
            source_id: observation.source_id.clone(),
            space_id: space_id.clone(),
            kind: SourceKind::AgentSessionTurn,
            locator: serde_json::json!({
                "kind": "memory_capture",
                "job_id": observation.job_id,
                "session_id": observation.session_id,
                "from_turn": observation.from_turn,
                "through_turn": observation.through_turn,
                "ordinal": observation.ordinal,
                "observation_count": observation.observation_count,
                "extraction_model": observation.extraction_model,
                "prompt_version": observation.prompt_version,
                "observation_id": observation.observation_id,
            }),
            content_hash: Some(observation.source_content_hash.clone()),
            artifact_ref: None,
            captured_at,
            evidence_level: EvidenceLevel::Observed,
            verification_note: None,
            status: SourceStatus::Active,
        };
        state
            .insert_source(&source)
            .map_err(|error| error.to_string())?;
    }
    let category = capture_category(observation);
    let title: String = observation
        .statement
        .chars()
        .take(80)
        .collect::<String>()
        .trim()
        .to_owned();
    let title = if title.is_empty() {
        "Memory".to_owned()
    } else {
        title
    };
    let body = match observation.body.as_deref() {
        Some(extra) if !extra.trim().is_empty() => {
            format!("{}\n\n{}", observation.statement.trim(), extra.trim())
        }
        _ => observation.statement.trim().to_owned(),
    };
    let mut draft = MemoryNoteDraft::new(scope, category, &title, &body);
    draft.status = state_status;
    draft.trust = trust;
    draft.node_id = Some(node_id);
    draft.source_ids = vec![observation.source_id.clone()];
    draft.tags = observation.keywords.clone();
    draft.aliases = observation.aliases.clone();
    let actor = MemoryActor {
        principal: "usr_local".to_owned(),
        actor: context.actor(),
        session_id: Some(observation.session_id.clone()),
        model: Some(observation.extraction_model.clone()),
    };
    let outcome = create_memory_note(service, draft, &actor, now, false)
        .map_err(|error| error.to_string())?;
    Ok(outcome.status == "applied")
}

fn normalized_fact_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|character| character.is_alphanumeric())
        .map(|character| character.to_lowercase().next().unwrap_or(character))
        .collect()
}

/// Semantic tokens that must stay equal before two non-identical statements
/// can be treated as the same fact. Text similarity alone can rank near
/// duplicates, but numeric changes (1000 vs 10000), negation, time shifts and
/// threshold changes are different facts that must both be preserved.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FactSemanticSignature {
    numbers: Vec<String>,
    negations: usize,
    temporal: Vec<(&'static str, usize)>,
    qualifiers: Vec<(&'static str, usize)>,
    units: Vec<(&'static str, usize)>,
}

fn count_marker(haystack: &str, marker: &str) -> usize {
    // ASCII markers are matched on word boundaries so `now` does not match
    // inside `know`; CJK markers use substring matching.
    let ascii_word = marker.is_ascii();
    let mut count = 0;
    let mut offset = 0;
    while let Some(index) = haystack[offset..].find(marker) {
        let start = offset + index;
        let end = start + marker.len();
        if ascii_word {
            let before_ok = haystack[..start]
                .chars()
                .next_back()
                .is_none_or(|character| !character.is_ascii_alphanumeric());
            let after_ok = haystack[end..]
                .chars()
                .next()
                .is_none_or(|character| !character.is_ascii_alphanumeric());
            if before_ok && after_ok {
                count += 1;
            }
        } else {
            count += 1;
        }
        offset = end;
    }
    count
}

fn fact_semantic_signature(text: &str) -> FactSemanticSignature {
    let lower = text.to_lowercase();
    let mut numbers = Vec::new();
    let mut current = String::new();
    for character in lower.chars() {
        if character.is_ascii_digit() {
            current.push(character);
        } else if !current.is_empty() {
            numbers.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        numbers.push(current);
    }
    let negations = lower
        .chars()
        .filter(|character| {
            matches!(
                character,
                '不' | '没' | '無' | '无' | '非' | '未' | '别' | '勿' | '莫'
            )
        })
        .count()
        + lower
            .split(|character: char| !character.is_ascii_alphanumeric() && character != '\'')
            .filter(|token| {
                matches!(
                    *token,
                    "not"
                        | "no"
                        | "never"
                        | "none"
                        | "without"
                        | "cannot"
                        | "cant"
                        | "dont"
                        | "doesnt"
                        | "didnt"
                        | "wont"
                        | "isnt"
                        | "arent"
                        | "disallow"
                        | "forbid"
                        | "prohibit"
                        | "deny"
                        | "disable"
                        | "disabled"
                )
            })
            .count();
    const TEMPORAL: &[&str] = &[
        "目前",
        "现在",
        "现今",
        "当前",
        "以前",
        "过去",
        "曾经",
        "之前",
        "之后",
        "以后",
        "未来",
        "将来",
        "今天",
        "明天",
        "昨天",
        "今年",
        "去年",
        "明年",
        "最近",
        "周一",
        "周二",
        "周三",
        "周四",
        "周五",
        "周六",
        "周日",
        "周天",
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
        "星期日",
        "星期天",
        "上午",
        "下午",
        "晚上",
        "早上",
        "currently",
        "now",
        "previously",
        "formerly",
        "yesterday",
        "tomorrow",
        "today",
        "ago",
        "used to",
    ];
    let temporal = TEMPORAL
        .iter()
        .map(|marker| (*marker, count_marker(&lower, marker)))
        .filter(|(_, count)| *count > 0)
        .collect();
    const QUALIFIERS: &[&str] = &[
        "至少",
        "最多",
        "以上",
        "以下",
        "超过",
        "低于",
        "不少于",
        "不超过",
        "at least",
        "at most",
        "more than",
        "less than",
        "up to",
        "no more than",
        "minimum",
        "maximum",
        "before",
        "after",
    ];
    let qualifiers = QUALIFIERS
        .iter()
        .map(|marker| (*marker, count_marker(&lower, marker)))
        .filter(|(_, count)| *count > 0)
        .collect();
    const UNITS: &[&str] = &[
        "元",
        "块",
        "美元",
        "人民币",
        "小时",
        "分钟",
        "天",
        "周",
        "个月",
        "年",
        "gb",
        "mb",
        "tb",
        "kb",
        "km",
        "kg",
        "ms",
        "sec",
        "min",
    ];
    let units = UNITS
        .iter()
        .map(|marker| (*marker, count_marker(&lower, marker)))
        .filter(|(_, count)| *count > 0)
        .collect();
    FactSemanticSignature {
        numbers,
        negations,
        temporal,
        qualifiers,
        units,
    }
}

/// Similarity of two fact statements in `[0, 1]`. Uses character-bigram
/// Jaccard so CJK and mixed-language text compare consistently, with a short
/// exact-prefix allowance for one-character facts.
#[cfg(test)]
fn fact_similarity(left: &str, right: &str) -> f32 {
    fact_similarity_chars(&normalized_fact_chars(left), &normalized_fact_chars(right))
        .unwrap_or(0.0)
}

fn fact_similarity_chars(left_chars: &[char], right_chars: &[char]) -> Option<f32> {
    if left_chars.is_empty() || right_chars.is_empty() {
        return None;
    }
    if left_chars == right_chars {
        return Some(1.0);
    }
    if left_chars.len() < 2 || right_chars.len() < 2 {
        return None;
    }
    let left_bigrams: std::collections::BTreeSet<(char, char)> = left_chars
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .collect();
    let right_bigrams: std::collections::BTreeSet<(char, char)> = right_chars
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .collect();
    let intersection = left_bigrams.intersection(&right_bigrams).count();
    let union = left_bigrams.union(&right_bigrams).count();
    if union == 0 {
        None
    } else {
        Some(intersection as f32 / union as f32)
    }
}

/// Whether two statements state the same fact.
///
/// Exact normalized equality (punctuation, whitespace and case only) is the
/// merge case. Anything else must keep an equal semantic signature (numeric
/// values, negation, time markers, qualifiers, units), equal normalized
/// length, and a near-identical bigram set. Ambiguity stays preserved rather
/// than silently dropped.
fn facts_equivalent(left: &str, right: &str) -> bool {
    let left_chars = normalized_fact_chars(left);
    let right_chars = normalized_fact_chars(right);
    if left_chars.is_empty() || right_chars.is_empty() {
        return false;
    }
    if left_chars == right_chars {
        return true;
    }
    if left_chars.len() != right_chars.len() {
        return false;
    }
    if fact_semantic_signature(left) != fact_semantic_signature(right) {
        return false;
    }
    fact_similarity_chars(&left_chars, &right_chars).is_some_and(|score| score >= 0.97)
}

/// Whether an active/draft note in `scope` already states the same fact.
fn capture_duplicate_exists(
    service: &MindSpaceService,
    scope: &MemoryScope,
    statement: &str,
) -> leveler_mindspace::MindSpaceResult<bool> {
    if statement.trim().is_empty() {
        return Ok(false);
    }
    let nodes = list_memory_nodes(
        service,
        std::slice::from_ref(scope),
        Some(&[NodeStatus::Active, NodeStatus::Draft]),
        None,
    )?;
    for memory in nodes {
        let Ok((bytes, _)) = service.vault().read_node_file(&memory.node.path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(document) = leveler_mindspace::markdown::parse_document(&text) else {
            continue;
        };
        for line in document.body.lines() {
            let fact = line.trim().trim_start_matches(['-', '*', '+']).trim();
            if fact.is_empty() || fact.starts_with('#') {
                continue;
            }
            if facts_equivalent(fact, statement) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn capture_category(observation: &super::observation::ParsedCaptureObservation) -> MemoryCategory {
    if let Some(category) = observation.category.as_deref()
        && let Ok(parsed) = MemoryCategory::parse(category)
    {
        return parsed;
    }
    match observation.observation_kind {
        leveler_mindspace::model::ObservationKind::User
        | leveler_mindspace::model::ObservationKind::Feedback => MemoryCategory::Preferences,
        leveler_mindspace::model::ObservationKind::Project => MemoryCategory::Decisions,
        leveler_mindspace::model::ObservationKind::Reference => MemoryCategory::General,
    }
}

fn capture_target(
    observation: &super::observation::ParsedCaptureObservation,
    context: &MemorySessionContext,
) -> (MemoryScope, NodeStatus, NodeTrust) {
    let basis_inferred = observation
        .basis
        .as_deref()
        .is_some_and(|basis| basis.eq_ignore_ascii_case("inferred"));
    let is_reference = matches!(
        observation.observation_kind,
        leveler_mindspace::model::ObservationKind::Reference
    );
    let category_basis = basis_inferred || is_reference;
    let status = if category_basis {
        NodeStatus::Draft
    } else {
        NodeStatus::Active
    };
    let trust = if category_basis {
        NodeTrust::Claimed
    } else {
        NodeTrust::EvidenceBacked
    };
    // Bot sessions write only their own scopes (MSM D6); an ordinary Agent
    // writes user facts to global and project facts to the fixed project.
    if context.bot_id.is_some() {
        if let Some(scope) = context.bot_project_scope() {
            return (scope, status, trust);
        }
        if let Some(scope) = context.bot_scope() {
            return (scope, status, trust);
        }
    }
    let project_fact = matches!(
        observation.observation_kind,
        leveler_mindspace::model::ObservationKind::Project
    );
    if project_fact && let Some(scope) = context.project_scope() {
        return (scope, status, trust);
    }
    (MemoryScope::Global, status, trust)
}

/// A fixed binding snapshot for one capture worker pass: the extraction job,
/// its outcome files and the materialized memory notes stay in the Space that
/// was bound when the worker started, even if the user switches Space while
/// extraction is in flight.
#[derive(Clone)]
pub(crate) struct CaptureSpace {
    pub config: leveler_mindspace::MindSpaceConfig,
    pub space_id: String,
    pub capture_root: PathBuf,
    pub capture_layout: leveler_memory::CaptureScopeLayout,
}

/// Capture bridge accessors for the memory capture worker.
impl MindSpaceRuntime {
    /// Resolve the bound Space's capture queue layout (`None` when MindSpace
    /// is disabled or not initialized).
    pub(crate) fn capture_layout(
        &self,
    ) -> Result<Option<leveler_memory::CaptureScopeLayout>, String> {
        Ok(self
            .resolve_binding()?
            .map(|binding| binding.capture_layout))
    }

    /// Snapshot the bound Space for a capture worker pass.
    pub(crate) fn capture_space(&self) -> Result<Option<CaptureSpace>, String> {
        Ok(self.resolve_binding()?.map(|binding| CaptureSpace {
            config: binding.config,
            space_id: binding.space_id,
            capture_root: binding.capture_root,
            capture_layout: binding.capture_layout,
        }))
    }

    /// Materialize committed capture observation files into the Space the
    /// worker snapshotted when it started.
    pub(crate) async fn materialize_capture_files_for_space(
        &self,
        space: &CaptureSpace,
        files: &[PathBuf],
    ) -> Result<usize, String> {
        let binding = ResolvedBinding {
            config: space.config.clone(),
            space_id: space.space_id.clone(),
            capture_root: space.capture_root.clone(),
            capture_layout: space.capture_layout.clone(),
        };
        self.materialize_capture_files(&binding, files).await
    }
}

/// Unified UI projection over MindSpace memory notes.
impl MindSpaceRuntime {
    pub(crate) async fn ui_memory_status(&self, session: Option<&SessionId>) -> UiMemoryStatus {
        let memory_config = self.memory.config_for(session.map(SessionId::as_str));
        let configured = self.memory.config();
        let settings = self.settings();
        let ephemeral = self.memory.is_workspace_ephemeral();
        let config_path = self.config.config_file().display().to_string();
        let activity = session
            .map(|session| self.memory.activity(session.as_str()))
            .unwrap_or_default();
        let ui_activity = UiMemoryActivity {
            kind: activity.kind.as_str().to_owned(),
            active: activity.active,
            last_error: activity.last_error.clone(),
            last_captured_range: activity.last_captured_range,
            last_dream_at: activity.last_dream_at,
        };
        let unopened = |scope: &str| UiMemoryScope {
            scope: scope.to_owned(),
            root: String::new(),
            ..Default::default()
        };
        let rollout_off = configured.rollout == MemoryRollout::Off || !settings.enabled;
        if rollout_off {
            return UiMemoryStatus {
                rollout: configured.rollout.as_str().to_owned(),
                enabled: false,
                config_path,
                capture_enabled: false,
                automatic_dream_enabled: false,
                manual_dream_enabled: false,
                batch_dream_enabled: false,
                workspace_ephemeral: ephemeral,
                global: unopened("global"),
                workspace: unopened("workspace"),
                session: session.map(|session| UiMemorySession {
                    session_id: session.as_str().to_owned(),
                    ..Default::default()
                }),
                activity: ui_activity,
            };
        }
        let context = self.memory_context(session.map(SessionId::as_str)).await;
        let binding = self.resolve_binding().ok().flatten();
        let Some(binding) = binding else {
            let message = self
                .route(session.map(SessionId::as_str))
                .reason
                .unwrap_or_else(|| "MindSpace is not initialized".to_owned());
            let mut scope = unopened("global");
            scope.error = Some(message.clone());
            let mut workspace = unopened("workspace");
            workspace.error = Some(message);
            return UiMemoryStatus {
                rollout: configured.rollout.as_str().to_owned(),
                enabled: false,
                config_path,
                capture_enabled: false,
                automatic_dream_enabled: false,
                manual_dream_enabled: false,
                batch_dream_enabled: false,
                workspace_ephemeral: ephemeral,
                global: scope,
                workspace,
                session: session.map(|session| UiMemorySession {
                    session_id: session.as_str().to_owned(),
                    ..Default::default()
                }),
                activity: ui_activity,
            };
        };
        let session_id = session.map(|session| session.as_str().to_owned());
        let context_scopes = context.recall_scopes();
        let project_key = context.project_key.clone();
        let bot_id = context.bot_id.clone();
        let routed = tokio::task::spawn_blocking(move || {
            project_memory_status(
                &binding,
                &context_scopes,
                project_key.as_deref(),
                bot_id.as_deref(),
                session_id.as_deref(),
            )
        })
        .await
        .unwrap_or_else(|error| Err(format!("memory status task failed: {error}")));
        let (global, workspace, session_projection) = match routed {
            Ok(value) => value,
            Err(error) => {
                let mut global = unopened("global");
                global.error = Some(error.clone());
                let mut workspace = unopened("workspace");
                workspace.error = Some(error);
                (global, workspace, None)
            }
        };
        // A per-session pause hides the operational switches while the user
        // can still inspect the notes in the pane.
        let session_paused = session.is_some() && memory_config.rollout == MemoryRollout::Off;
        UiMemoryStatus {
            rollout: configured.rollout.as_str().to_owned(),
            enabled: !session_paused,
            config_path,
            capture_enabled: !session_paused && memory_config.can_capture() && !ephemeral,
            automatic_dream_enabled: !session_paused
                && memory_config.can_run_automatic_dream()
                && !ephemeral,
            manual_dream_enabled: !session_paused
                && memory_config.can_run_manual_dream()
                && !ephemeral,
            batch_dream_enabled: false,
            workspace_ephemeral: ephemeral,
            global,
            workspace,
            session: session_projection,
            activity: ui_activity,
        }
    }

    /// Read one memory note for the preview pane. `path` is the Vault
    /// Markdown path shown by the memory list (`06-Memory/...`).
    pub(crate) async fn read_memory_file(&self, path: &str) -> UiMemoryFileContent {
        let mut content = UiMemoryFileContent {
            path: path.to_owned(),
            ..Default::default()
        };
        if self.memory.config().rollout == MemoryRollout::Off {
            content.error = Some("memory is off for this configuration".to_owned());
            return content;
        }
        if classify_memory_path(path).is_none() {
            content.error = Some(format!("{path} is not a memory note"));
            return content;
        }
        content.scope = classify_memory_path(path)
            .map(|info| scope_bucket(&info.scope, None))
            .unwrap_or_else(|| "global".to_owned());
        let Ok(binding) = self.resolve_binding() else {
            content.error = Some("MindSpace binding is unavailable".to_owned());
            return content;
        };
        let Some(binding) = binding else {
            content.error = Some("MindSpace is disabled or not initialized".to_owned());
            return content;
        };
        let path_owned = path.to_owned();
        let read = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, String), String> {
            let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                .map_err(|error| error.to_string())?;
            let node = service
                .state()
                .get_node_by_path(&binding.space_id, &path_owned)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("{path_owned} is not indexed in MindSpace"))?;
            let absolute = service
                .vault()
                .absolute_for_node_path(&node.path)
                .map_err(|error| error.to_string())?;
            let metadata = std::fs::symlink_metadata(&absolute)
                .map_err(|error| format!("{path_owned} is unreadable: {error}"))?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(format!("{path_owned} is not a regular file"));
            }
            let bounded = metadata.len().min(MEMORY_PREVIEW_BYTES_MAX) as usize;
            let bytes = leveler_memory::path_safety::read_regular_nofollow(
                &absolute,
                MEMORY_PREVIEW_BYTES_MAX,
            )
            .map_err(|error| match error {
                leveler_memory::path_safety::PathSafetyError::TooLarge { limit_bytes, .. } => {
                    format!("{path_owned} exceeds {limit_bytes} bytes")
                }
                other => other.to_string(),
            })?;
            let total = metadata.len();
            let truncated = total > bounded as u64 || bytes.len() as u64 > MEMORY_PREVIEW_BYTES_MAX;
            Ok((bytes, format!("{total}:{truncated}")))
        })
        .await;
        match read {
            Ok(Ok((bytes, meta))) => {
                content.total_bytes = meta
                    .split(':')
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(bytes.len() as u64);
                content.truncated = meta.ends_with(":true");
                content.content_hash = leveler_memory::content_hash(&bytes);
                content.content = String::from_utf8_lossy(&bytes).into_owned();
            }
            Ok(Err(error)) => content.error = Some(error),
            Err(error) => content.error = Some(format!("memory read task failed: {error}")),
        }
        content
    }

    /// Forget the previewed memory note, bound to the hash the user saw.
    pub(crate) async fn forget_memory_file(
        &self,
        path: &str,
        content_hash: &str,
    ) -> UiMemoryActionResult {
        let mut result = UiMemoryActionResult {
            action: "forget".to_owned(),
            ok: false,
            message: String::new(),
        };
        if content_hash.len() != 64 || !content_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            result.message =
                "forget requires the SHA-256-style 64-hex BLAKE3 of the previewed note".to_owned();
            return result;
        }
        if classify_memory_path(path).is_none() {
            result.message = format!("{path} is not a memory note");
            return result;
        }
        let Ok(service) = self.open_memory_service() else {
            result.message = "MindSpace is disabled or not initialized".to_owned();
            return result;
        };
        let path = path.to_owned();
        let hash = content_hash.to_owned();
        let forgotten = tokio::task::spawn_blocking(move || {
            let node = resolve_memory_node(&service, &path).map_err(|error| error.to_string())?;
            if node.content_hash != hash {
                return Err(
                    "the note changed since it was previewed; refresh and try again".to_owned(),
                );
            }
            let outcome = forget_memory_note(
                &service,
                &path,
                Some(&hash),
                &MemoryActor::user(),
                ForgetReason::UserRequest,
            )
            .map_err(|error| error.to_string())?;
            Ok::<_, String>(outcome)
        })
        .await;
        match forgotten {
            Ok(Ok(outcome)) => {
                result.ok = true;
                result.message = if outcome.already_forgotten {
                    "This memory note had already been forgotten.".to_owned()
                } else {
                    "Forgot the selected memory note.".to_owned()
                };
                self.memory_context_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
            }
            Ok(Err(error)) => result.message = format!("forget refused: {error}"),
            Err(error) => result.message = format!("forget task failed: {error}"),
        }
        result
    }
}

fn scope_bucket(scope: &MemoryScope, project_key: Option<&str>) -> String {
    match scope {
        MemoryScope::Global => "global".to_owned(),
        MemoryScope::Project { .. } | MemoryScope::Bot { .. } | MemoryScope::BotProject { .. } => {
            let _ = project_key;
            "workspace".to_owned()
        }
    }
}

fn file_kind(state: NodeStatus) -> &'static str {
    match state {
        NodeStatus::Active | NodeStatus::Draft => "topic",
        NodeStatus::Archived
        | NodeStatus::Superseded
        | NodeStatus::Expired
        | NodeStatus::Rejected
        | NodeStatus::Deleted => "archive",
    }
}

#[allow(clippy::too_many_arguments)]
fn project_memory_status(
    binding: &ResolvedBinding,
    scopes: &[MemoryScope],
    _project_key: Option<&str>,
    _bot_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<(UiMemoryScope, UiMemoryScope, Option<UiMemorySession>), String> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
        .map_err(|error| error.to_string())?;
    let space_id = binding.space_id.clone();
    let all = list_memory_nodes(&service, &[], None, None).map_err(|error| error.to_string())?;
    let vault_root = binding.config.vault_path.to_string_lossy().into_owned();
    let tombstone_count = service
        .state()
        .count_suppressed_fingerprints(&space_id)
        .unwrap_or(0) as u64;
    let mut global = UiMemoryScope {
        scope: "global".to_owned(),
        root: vault_root.clone(),
        tombstone_count,
        ..Default::default()
    };
    let mut workspace = UiMemoryScope {
        scope: "workspace".to_owned(),
        root: vault_root,
        tombstone_count,
        ..Default::default()
    };
    for memory in all {
        if memory.node.status == NodeStatus::Deleted {
            continue;
        }
        let bucket = if memory.scope == MemoryScope::Global {
            &mut global
        } else if scopes.contains(&memory.scope) {
            &mut workspace
        } else {
            // Notes of other projects/Bots stay out of this session's view.
            continue;
        };
        let absolute = binding.config.vault_path.join(&memory.node.path);
        let metadata = std::fs::metadata(&absolute).ok();
        let modified_at = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64);
        bucket.files.push(UiMemoryFile {
            scope: bucket.scope.clone(),
            path: memory.node.path.clone(),
            kind: file_kind(memory.node.status).to_owned(),
            bytes: metadata
                .as_ref()
                .map(|metadata| metadata.len())
                .unwrap_or(0),
            modified_at,
            deletable: true,
        });
        match memory.node.status {
            NodeStatus::Draft => bucket.pending_observations += 1,
            NodeStatus::Archived
            | NodeStatus::Superseded
            | NodeStatus::Expired
            | NodeStatus::Rejected => bucket.archive_count += 1,
            _ => {}
        }
    }
    global
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    workspace
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));

    let mut session_projection = None;
    if let Some(session_id) = session_id {
        let mut projection = UiMemorySession {
            session_id: session_id.to_owned(),
            ..Default::default()
        };
        if let Ok(store) = CaptureStore::open_with_layout(
            binding.capture_layout.clone(),
            LegacyMemoryScope::Workspace,
        ) {
            if let Ok(cursors) = store.cursors(session_id) {
                projection.requested = cursors.requested;
                projection.captured = cursors.captured;
                projection.indexed = cursors.indexed;
            }
            if let Ok(work) = store.work_state(session_id, u32::MAX) {
                projection.pending = work.pending;
                projection.active = work.running;
                projection.failed = work.failed;
                workspace.pending_capture_jobs = work.pending as u64;
                workspace.running_capture_jobs = work.running as u64;
                workspace.failed_capture_jobs = work.failed as u64;
            }
        }
        session_projection = Some(projection);
    }
    Ok((global, workspace, session_projection))
}

impl MindSpaceRuntime {
    /// Forget every automatically learned note visible to this identity while
    /// leaving user-authored notes untouched.
    pub(crate) async fn forget_auto_learned(
        &self,
        context: &MemorySessionContext,
    ) -> Result<usize, String> {
        let service = self.open_memory_service()?;
        let scopes = context.recall_scopes();
        let actor = context.write_actor();
        let forgotten = tokio::task::spawn_blocking(move || {
            let nodes = list_memory_nodes(
                &service,
                &scopes,
                Some(&[NodeStatus::Active, NodeStatus::Draft]),
                None,
            )?;
            let mut count = 0usize;
            for memory in nodes {
                if memory.node.trust == NodeTrust::UserAuthored {
                    continue;
                }
                let outcome = forget_memory_note(
                    &service,
                    &memory.node.node_id,
                    None,
                    &actor,
                    ForgetReason::UserRequest,
                )?;
                if !outcome.already_forgotten {
                    count += 1;
                }
            }
            Ok::<_, leveler_mindspace::MindSpaceError>(count)
        })
        .await
        .map_err(|error| format!("forget auto-learned task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        self.memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(forgotten)
    }
}

/// Remove one fact line inside a memory topic note (or forget the note when
/// it only held that fact). Keeps the rest of the note, its history and its
/// forget-suppression fingerprint.
impl MindSpaceRuntime {
    pub(crate) async fn forget_memory_fact(
        &self,
        context: &MemorySessionContext,
        reference: &str,
        fact: &str,
    ) -> Result<String, String> {
        let service = self.open_memory_service()?;
        let actor = context.write_actor();
        let now = now_utc_rfc3339();
        let reference = reference.to_owned();
        let fact = fact.to_owned();
        let outcome = tokio::task::spawn_blocking(move || {
            leveler_mindspace::memory::forget_memory_fact(&service, &reference, &fact, &actor, &now)
        })
        .await
        .map_err(|error| format!("memory forget task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        self.memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        if outcome.status == "conflict" {
            return Err(outcome
                .reason
                .unwrap_or_else(|| "memory note changed concurrently".to_owned()));
        }
        Ok(outcome
            .reason
            .unwrap_or_else(|| "Forgot the selected fact.".to_owned()))
    }
}

/// Replace one fact line inside a memory topic note, keeping the note
/// identity, frontmatter, other facts and history.
impl MindSpaceRuntime {
    pub(crate) async fn update_memory_fact(
        &self,
        context: &MemorySessionContext,
        reference: &str,
        old_fact: &str,
        new_fact: &str,
    ) -> Result<leveler_mindspace::memory::MemoryNoteOutcome, String> {
        let service = self.open_memory_service()?;
        let actor = match &context.bot_id {
            Some(_) => context.write_actor(),
            None => MemoryActor::user(),
        };
        let now = now_utc_rfc3339();
        let reference = reference.to_owned();
        let old_fact = old_fact.to_owned();
        let new_fact = new_fact.to_owned();
        let outcome = tokio::task::spawn_blocking(move || {
            leveler_mindspace::memory::update_memory_fact(
                &service, &reference, &old_fact, &new_fact, &actor, &now,
            )
        })
        .await
        .map_err(|error| format!("memory fact update task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        self.memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        if outcome.status == "conflict" {
            return Err(outcome
                .reason
                .unwrap_or_else(|| "memory note changed concurrently".to_owned()));
        }
        Ok(outcome)
    }
}

/// Promote one or more memory notes into a formal knowledge note. The source
/// memory notes become archived and the knowledge note records `derived_from`
/// provenance in Markdown.
impl MindSpaceRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn promote_memory(
        &self,
        context: &MemorySessionContext,
        references: &[String],
        directory: &str,
        title: &str,
        body: &str,
    ) -> Result<leveler_mindspace::promotion::KnowledgePromotionOutcome, String> {
        let service = self.open_memory_service()?;
        let actor = match &context.bot_id {
            Some(_) => context.write_actor(),
            None => MemoryActor::user(),
        };
        let now = now_utc_rfc3339();
        let references = references.to_vec();
        let directory = directory.to_owned();
        let title = title.to_owned();
        let body = body.to_owned();
        let session_id = context.session_id.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            leveler_mindspace::promotion::promote_memory_notes(
                &service,
                &references,
                &directory,
                &title,
                &body,
                &actor,
                session_id.as_deref(),
                &now,
            )
        })
        .await
        .map_err(|error| format!("memory promotion task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        self.memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(outcome)
    }
}

/// Reviewer read-only recall over unified memory + knowledge notes.
impl MindSpaceRuntime {
    pub(crate) async fn review_memory_recall(
        &self,
        session_scope: Option<&str>,
        query: &str,
        budget: leveler_memory::recall::RecallBudget,
    ) -> Result<Vec<leveler_memory::recall::RecallHit>, String> {
        let context = self.memory_context(session_scope).await;
        let scopes = context.recall_scopes();
        let binding = self
            .resolve_binding()?
            .ok_or_else(|| "MindSpace is disabled or not initialized".to_owned())?;
        let query = query.to_owned();
        tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                .map_err(|error| error.to_string())?;
            let result = service
                .recall_filtered(
                    &query,
                    budget.max_topics,
                    budget.max_excerpt_bytes,
                    budget.max_total_bytes,
                    &|node| match node_memory_info(node) {
                        Some(info) => {
                            node.status == NodeStatus::Active && scopes.contains(&info.scope)
                        }
                        None => true,
                    },
                )
                .map_err(|error| error.to_string())?;
            let mut hits = Vec::new();
            for item in result.items {
                let is_memory = classify_memory_path(&item.path).is_some();
                let scope = if is_memory
                    && classify_memory_path(&item.path)
                        .is_some_and(|info| info.scope == MemoryScope::Global)
                {
                    LegacyMemoryScope::Global
                } else {
                    LegacyMemoryScope::Workspace
                };
                let absolute_path = binding.config.vault_path.join(&item.path);
                let modified = std::fs::metadata(&absolute_path)
                    .ok()
                    .and_then(|metadata| metadata.modified().ok());
                hits.push(leveler_memory::recall::RecallHit {
                    scope,
                    relative_path: item.path.clone(),
                    absolute_path,
                    title: item.title,
                    description: String::new(),
                    modified,
                    excerpt: item.excerpt,
                    truncated: result.truncated,
                    matched_lines: 1,
                });
            }
            Ok(hits)
        })
        .await
        .map_err(|error| format!("memory recall task failed: {error}"))?
    }
}

/// Explicit update/search/reindex helpers for clients (CLI/TUI/Desktop).
impl MindSpaceRuntime {
    pub(crate) async fn update_memory_body(
        &self,
        context: &MemorySessionContext,
        reference: &str,
        content: &str,
        actor: &MemoryActor,
    ) -> Result<MemoryNoteOutcome, String> {
        let service = self.open_memory_service()?;
        let now = now_utc_rfc3339();
        let reference = reference.to_owned();
        let content = content.to_owned();
        let actor = actor.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            leveler_mindspace::memory::update_memory_note_body(
                &service, &reference, &content, &actor, &now, true,
            )
        })
        .await
        .map_err(|error| format!("memory update task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        self.memory_context_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        if outcome.status == "conflict" {
            return Err(outcome
                .reason
                .unwrap_or_else(|| "memory note changed concurrently".to_owned()));
        }
        let _ = context;
        Ok(outcome)
    }

    /// Unified bounded search over this identity's active memory scopes plus
    /// MindSpace knowledge (ACL-filtered by the service).
    pub(crate) async fn search_memory(
        &self,
        context: &MemorySessionContext,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemorySearchHit>, String> {
        let scopes = context.recall_scopes();
        let binding = self
            .resolve_binding()?
            .ok_or_else(|| "MindSpace is disabled or not initialized".to_owned())?;
        let query = query.trim().to_owned();
        if query.is_empty() {
            return Err("search query must not be empty".to_owned());
        }
        let limit = limit.clamp(1, 50);
        tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                .map_err(|error| error.to_string())?;
            let result =
                service
                    .recall_filtered(&query, limit, 1200, 12000, &|node| match node_memory_info(
                        node,
                    ) {
                        Some(info) => {
                            node.status == NodeStatus::Active && scopes.contains(&info.scope)
                        }
                        None => true,
                    })
                    .map_err(|error| error.to_string())?;
            let hits = result
                .items
                .into_iter()
                .map(|item| {
                    let memory = classify_memory_path(&item.path);
                    MemorySearchHit {
                        node_id: item.node_id,
                        path: item.path,
                        title: item.title,
                        scope: memory
                            .as_ref()
                            .map(|info| info.scope.as_str().to_owned())
                            .unwrap_or_else(|| "knowledge".to_owned()),
                        category: memory
                            .as_ref()
                            .map(|info| info.category.as_str().to_owned()),
                        excerpt: item.excerpt,
                    }
                })
                .collect::<Vec<_>>();
            Ok(hits)
        })
        .await
        .map_err(|error| format!("memory search task failed: {error}"))?
    }

    /// Rebuild the derived MindSpace search index from state + Vault.
    pub(crate) async fn reindex_memory(&self) -> Result<String, String> {
        let binding = self
            .resolve_binding()?
            .ok_or_else(|| "MindSpace is disabled or not initialized".to_owned())?;
        tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                .map_err(|error| error.to_string())?;
            let report = service.rebuild_index().map_err(|error| error.to_string())?;
            Ok(format!(
                "Rebuilt MindSpace index: {} nodes, {} relations (skipped {}).",
                report.indexed_nodes,
                report.relations,
                report.skipped_nodes.len()
            ))
        })
        .await
        .map_err(|error| format!("memory reindex task failed: {error}"))?
    }

    /// Manual memory Dream for CLI clients (`leveler memory dream`).
    pub(crate) async fn dream_memory_cli(&self) -> Result<(bool, String), String> {
        // A paused Space refuses Dream before touching the session database,
        // so the control works even before any session exists.
        if let Ok(Some(binding)) = self.resolve_binding()
            && let Ok(state) = StateStore::open_existing(&binding.config.state_db_path())
            && super::memory_dream::pause_requested(&state, &binding.space_id)
        {
            return Ok((
                false,
                "Memory Dream did not run: memory Dream is paused".to_owned(),
            ));
        }
        let db = Database::connect(&self.database_path)
            .await
            .map_err(|error| error.to_string())?;
        let snapshot = self.config.snapshot();
        let model = if let Some(default) = snapshot.loaded.default_model.as_deref()
            && let Some(model) = leveler_model::ModelRef::parse(default)
        {
            model
        } else {
            snapshot
                .loaded
                .models
                .first()
                .map(|entry| {
                    leveler_model::ModelRef::new(
                        entry.profile.provider.as_str(),
                        entry.profile.id.as_str(),
                    )
                })
                .ok_or_else(|| "no configured model is available for memory Dream".to_owned())?
        };
        let session = SessionId::new(super::memory_dream::MEMORY_DREAM_CLI_SESSION);
        Ok(self.run_memory_dream_manual(&db, &session, &model).await)
    }
}

#[cfg(test)]
mod tests {
    use super::facts_equivalent;

    /// Labeled dedup pairs. Every pair is checked against the expected merge
    /// decision: `true` only for formatting-only duplicates; semantic changes
    /// (negation, numbers, dates, units, version, place, subject, person,
    /// temporal shift, scope) must stay preserved rather than silently merged.
    #[test]
    fn semantic_dedup_matrix_covers_at_least_one_hundred_labeled_pairs() {
        let merge: &[(&str, &str)] = &[
            ("The user prefers dark mode.", "the user prefers dark mode"),
            ("The user prefers dark mode.", "The user prefers dark mode!"),
            (
                "The user prefers dark mode.",
                "  The user prefers  dark mode  ",
            ),
            ("主要使用 Rust。", "主要使用Rust"),
            ("默认中文回复。", "默认中文回复"),
            ("用户喜欢咖啡。", "用户喜欢 咖啡"),
            ("预算为 1000 元。", "预算为1000元"),
            ("项目使用 PostgreSQL 16。", "项目使用PostgreSQL 16"),
            ("周一上午九点开会。", "周一上午九点开会"),
            ("User uses macOS.", "user uses macOS"),
            ("Prefers English replies.", "Prefers English replies!"),
            ("默认回复语言为中文。", "默认回复语言为 中文"),
            ("客户在长沙办公。", "客户在长沙办公"),
            ("使用 pnpm 管理依赖。", "使用pnpm管理依赖"),
            ("允许自动执行测试。", "允许自动执行测试"),
            ("Prefer direct answers.", "prefer direct answers."),
            ("张三负责开发。", "张三负责开发"),
            ("每次提交前运行测试。", "每次提交前运行测试！"),
            ("PostgreSQL 16 用于生产。", "PostgreSQL 16 用于生产"),
            ("使用 Rust 编写后端。", "使用Rust编写后端。"),
        ];

        let negation: &[(&str, &str)] = &[
            ("我喜欢使用 Rust。", "我不喜欢使用 Rust。"),
            ("允许自动执行测试。", "不允许自动执行测试。"),
            ("User prefers dark mode.", "User does not prefer dark mode."),
            (
                "The project allows auto-merge.",
                "The project disallows auto-merge.",
            ),
            ("默认启用自动格式化。", "默认禁用自动格式化。"),
            ("可以提交到 main。", "不要提交到 main。"),
            ("回复中允许使用表格。", "回复中不允许使用表格。"),
            ("经常运行完整测试。", "不经常运行完整测试。"),
            ("Never push to main.", "Push to main."),
            ("每周都有代码评审。", "每周没有代码评审。"),
            ("支持离线模式。", "不支持离线模式。"),
            (
                "The build runs automatically.",
                "The build never runs automatically.",
            ),
            ("禁止自动合并。", "自动合并。"),
            (
                "Use tabs for indentation.",
                "Do not use tabs for indentation.",
            ),
            ("用户接受匿名统计。", "用户拒绝匿名统计。"),
            ("默认开启提示音。", "默认关闭提示音。"),
            ("He can edit the repo.", "He cannot edit the repo."),
            ("生产环境允许写操作。", "生产环境无写操作。"),
            (
                "Automatic deployment is enabled.",
                "Automatic deployment is disabled.",
            ),
            ("先运行测试再提交。", "先运行测试别提交。"),
        ];

        let numbers: &[(&str, &str)] = &[
            ("预算为 1000 元。", "预算为 10000 元。"),
            ("超时时间为 30 秒。", "超时时间为 60 秒。"),
            ("Retry limit is 3.", "Retry limit is 5."),
            ("团队有 12 人。", "团队有 21 人。"),
            ("最多重试 2 次。", "最多重试 4 次。"),
            ("端口是 8080。", "端口是 8081。"),
            ("窗口大小设为 1024。", "窗口大小设为 2048。"),
            ("每批处理 100 条。", "每批处理 1000 条。"),
            ("默认超时 5 分钟。", "默认超时 15 分钟。"),
            ("Max output is 4096 tokens.", "Max output is 8192 tokens."),
            ("版本号为 0.1.4。", "版本号为 0.1.5。"),
            ("每次最多读取 10 个文件。", "每次最多读取 20 个文件。"),
            ("延迟上限 200ms。", "延迟上限 250ms。"),
            ("用户 ID 是 1042。", "用户 ID 是 1402。"),
            ("数组长度为 16。", "数组长度为 64。"),
        ];

        let temporal: &[(&str, &str)] = &[
            ("我目前住在长沙。", "我以前住在长沙。"),
            ("周一上午九点开会。", "周二上午九点开会。"),
            ("会议在周一。", "会议在周三。"),
            ("明天发布新版本。", "昨天发布新版本。"),
            ("现在使用 PostgreSQL。", "以前使用 PostgreSQL。"),
            ("今年预算已确认。", "明年预算已确认。"),
            (
                "Currently based in Shanghai.",
                "Previously based in Shanghai.",
            ),
            ("The meeting is on Friday.", "The meeting is on Monday."),
            (
                "Currently the default is English.",
                "Formerly the default was English.",
            ),
            ("今天上线新接口。", "明天上线新接口。"),
            ("截止日期是星期四。", "截止日期是星期五。"),
            ("We ship this week.", "We shipped last week."),
            ("用户今年搬到北京。", "用户去年搬到北京。"),
            ("The report is due tomorrow.", "The report was due today."),
            ("现在是上午九点。", "现在是下午九点。"),
        ];

        let entities: &[(&str, &str)] = &[
            ("项目使用 PostgreSQL 16。", "项目使用 PostgreSQL 17。"),
            ("张三负责开发。", "李四负责开发。"),
            ("我希望使用英文回答。", "这个项目希望使用英文回答。"),
            ("用户住在长沙。", "用户住在成都。"),
            ("默认模型是 GPT。", "默认模型是 Claude。"),
            ("使用 pnpm 而不是 npm。", "使用 yarn 而不是 npm。"),
            ("The API lives in api/v1.", "The API lives in api/v2."),
            ("部署在 us-east-1。", "部署在 eu-west-1。"),
            ("负责人是王五。", "负责人是赵六。"),
            ("数据库名是 main。", "数据库名是 dev。"),
            ("用户偏好蓝色主题。", "用户偏好绿色主题。"),
            ("生产中运行 uv。", "生产中运行 pip。"),
            (
                "The service listens on localhost.",
                "The service listens on 10.0.0.5.",
            ),
            ("团队使用 GitHub。", "团队使用 GitLab。"),
            ("目标文件是 Cargo.toml。", "目标文件是 package.json。"),
            (
                "Alice owns the billing service.",
                "Bob owns the billing service.",
            ),
            ("默认工作目录是 /tmp。", "默认工作目录是 /var。"),
            ("用户是后端工程师。", "用户是前端工程师。"),
            ("测试框架使用 pytest。", "测试框架使用 unittest。"),
            ("座位在 3 楼。", "座位在 5 楼。"),
        ];

        let units_and_qualifiers: &[(&str, &str)] = &[
            ("预算是 1000 元。", "预算是 1000 块。"),
            ("至少重试 3 次。", "最多重试 3 次。"),
            ("最多等待 30 秒。", "至少等待 30 秒。"),
            ("延迟不超过 100ms。", "延迟不少于 100ms。"),
            ("文件不超过 5MB。", "文件至少 5MB。"),
            (
                "At least 2 reviewers are required.",
                "At most 2 reviewers are required.",
            ),
            ("等待 5 分钟。", "等待 5 小时。"),
            ("文件大小 100 MB。", "文件大小 100 GB。"),
            ("距离 10 km。", "距离 10 m。"),
            ("支撑至少 20 个用户。", "支撑超过 20 个用户。"),
        ];

        let updates: &[(&str, &str)] = &[
            ("用户默认使用中文回复。", "用户默认使用英文回复。"),
            ("前端使用 React。", "前端使用 Vue。"),
            ("部署目标改为 K8s。", "部署目标改为 ECS。"),
            ("用户现在希望更简洁的回答。", "用户现在希望更详细的回答。"),
            ("默认分支是 main。", "默认分支是 develop。"),
            ("项目改用 Rust 重写。", "项目改用 Go 重写。"),
            ("存储从本地盘迁到 S3。", "存储从本地盘迁到 NAS。"),
            ("首选编辑器是 Neovim。", "首选编辑器是 VSCode。"),
            ("认证方式改为 OAuth。", "认证方式改为 SSO。"),
            ("接口返回格式改成 JSON。", "接口返回格式改成 XML。"),
        ];

        let pending: &[(&str, &str)] = &[
            ("用户喜欢蓝色。", "用户喜欢蓝色和绿色。"),
            ("默认回复简洁。", "默认回复简洁但带示例代码。"),
            (
                "项目使用 monorepo。",
                "项目使用 monorepo 加 Git submodule。",
            ),
            ("用户接受每周汇报。", "用户接受每周汇报（周一上午）。"),
            ("团队使用 Rust。", "团队可能会使用 Rust。"),
            ("预算按季度审批。", "预算按季度审批，特殊情况按月。"),
            ("测试只在 CI 运行。", "测试只在 CI 的 PR 分支运行。"),
            (
                "用户偏好 Markdown 输出。",
                "用户偏好 Markdown 输出，少用表格。",
            ),
            ("部署在单节点。", "部署在单节点，未来可能多节点。"),
            ("接口暂不支持分页。", "接口暂不支持分页，后续再评估。"),
        ];

        let total = merge.len()
            + negation.len()
            + numbers.len()
            + temporal.len()
            + entities.len()
            + units_and_qualifiers.len()
            + updates.len()
            + pending.len();
        assert!(
            total >= 100,
            "the matrix must contain at least 100 labeled pairs, got {total}"
        );

        for (left, right) in merge {
            assert!(
                facts_equivalent(left, right),
                "formatting-only duplicate must merge: {left:?} / {right:?}"
            );
        }
        for (class, pairs) in [
            ("negation", negation),
            ("numbers", numbers),
            ("temporal", temporal),
            ("entities", entities),
            ("units_and_qualifiers", units_and_qualifiers),
            ("updates", updates),
            ("pending", pending),
        ] {
            for (left, right) in pairs {
                assert!(
                    !facts_equivalent(left, right),
                    "{class} pair must be preserved, not merged: {left:?} / {right:?}"
                );
            }
        }
    }

    #[test]
    fn numeric_and_negation_changes_do_not_reach_the_similarity_threshold() {
        // Regression for the original 0.85 bigram Jaccard false merge:
        // "预算为1000元" and "预算为10000元" had identical bigram sets.
        let before = super::fact_similarity("预算为 1000 元。", "预算为 10000 元。");
        assert!(before >= 0.8, "old similarity was high: {before}");
        assert!(!facts_equivalent("预算为 1000 元。", "预算为 10000 元。"));

        let negated = super::fact_similarity(
            "我喜欢使用Rust进行后端开发。",
            "我不喜欢使用Rust进行后端开发。",
        );
        assert!(negated >= 0.8, "old similarity was high: {negated}");
        assert!(!facts_equivalent(
            "我喜欢使用Rust进行后端开发。",
            "我不喜欢使用Rust进行后端开发。"
        ));
    }
}
