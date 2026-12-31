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
use leveler_memory::{CaptureStore, MemoryScope as LegacyMemoryScope, ObservationRelation};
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

impl MindSpaceRuntime {
    /// Bounded active memory candidates supplied to the existing Capture
    /// extraction call so the model can decide semantic relation
    /// (duplicate/supersedes/conflict/new) without any extra model request.
    pub(crate) async fn capture_memory_candidates(
        &self,
        session_scope: Option<&str>,
        max_bytes: usize,
    ) -> Option<String> {
        let binding = self.resolve_binding().ok().flatten()?;
        let context = self.memory_context(session_scope).await;
        let actor = context.actor();
        let scopes: Vec<MemoryScope> = context
            .recall_scopes()
            .into_iter()
            .filter(|scope| actor_may_write_scope(&actor, scope))
            .collect();
        if scopes.is_empty() {
            return None;
        }
        tokio::task::spawn_blocking(move || build_capture_candidates(&binding, &scopes, max_bytes))
            .await
            .ok()
            .flatten()
    }
}

fn build_capture_candidates(
    binding: &ResolvedBinding,
    scopes: &[MemoryScope],
    max_bytes: usize,
) -> Option<String> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).ok()?;
    let mut nodes = list_memory_nodes(&service, scopes, Some(&[NodeStatus::Active]), None).ok()?;
    nodes.sort_by(|left, right| {
        right
            .node
            .updated_at
            .cmp(&left.node.updated_at)
            .then_with(|| left.node.path.cmp(&right.node.path))
    });
    let mut body = String::new();
    for memory in nodes {
        let Some(info) = node_memory_info(&memory.node) else {
            continue;
        };
        let excerpt = read_memory_excerpt(&service, &memory.node);
        let line = format!(
            "- {} — [{}] {}\n",
            memory.node.path,
            memory_scope_label(&info.scope),
            excerpt.statement
        );
        if !body.is_empty() && body.len() + line.len() > max_bytes {
            body.push_str("- … (more active notes omitted)\n");
            break;
        }
        body.push_str(&line);
    }
    (!body.is_empty()).then_some(body)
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
    let (scope, mut state_status, mut trust) = capture_target(observation, context);
    let actor = MemoryActor {
        principal: "usr_local".to_owned(),
        actor: context.actor(),
        session_id: Some(observation.session_id.clone()),
        model: Some(observation.extraction_model.clone()),
    };
    // Semantic equivalence/conflict is a model judgment made inside the
    // existing extraction call with candidate notes supplied as context. The
    // host only validates the referenced path/scope/lifecycle and applies a
    // structured action; it never infers meaning from text similarity or
    // keyword rules. An unvalidated relation falls back to creating a new
    // note instead of silently dropping user content.
    let mut supersedes_id: Option<String> = None;
    match observation.relation {
        ObservationRelation::Duplicate => {
            if let Some(reference) = observation.existing_path.as_deref()
                && validated_relation_target(service, &scope, &actor, reference).is_some()
            {
                return Ok(false);
            }
        }
        ObservationRelation::Supersedes => {
            if let Some(reference) = observation.existing_path.as_deref()
                && let Some(target) = validated_relation_target(service, &scope, &actor, reference)
            {
                supersedes_id = Some(target.node_id);
            }
        }
        ObservationRelation::Conflict => {
            // Keep the conflicting claim as a pending candidate: it is
            // preserved for review without becoming an active truth beside
            // the existing fact.
            state_status = NodeStatus::Draft;
            trust = NodeTrust::Claimed;
        }
        ObservationRelation::New => {}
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
    draft.supersedes = supersedes_id;
    draft.source_ids = vec![observation.source_id.clone()];
    draft.tags = observation.keywords.clone();
    draft.aliases = observation.aliases.clone();
    let outcome = create_memory_note(service, draft, &actor, now, false)
        .map_err(|error| error.to_string())?;
    Ok(outcome.status == "applied")
}

/// Validate a model-proposed existing-note reference: it must resolve to a
/// memory note in the same target scope, writable by the capture actor, and
/// still Active or Draft. Anything else is ignored by the caller.
fn validated_relation_target(
    service: &MindSpaceService,
    scope: &MemoryScope,
    actor: &MemoryActor,
    reference: &str,
) -> Option<Node> {
    let node = resolve_memory_node(service, reference).ok()?;
    let info = node_memory_info(&node)?;
    if &info.scope != scope || !actor_may_write_scope(&actor.actor, &info.scope) {
        return None;
    }
    if !matches!(node.status, NodeStatus::Active | NodeStatus::Draft) {
        return None;
    }
    Some(node)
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
