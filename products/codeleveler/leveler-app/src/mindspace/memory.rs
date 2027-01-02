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
use leveler_mindspace::MindSpaceService;
use leveler_mindspace::StateStore;
use leveler_mindspace::forget::{ForgetOutcome, ForgetReason};
use leveler_mindspace::ids::deterministic_id;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryNoteOutcome, MemoryScope,
    actor_may_write_scope, classify_memory_path, create_memory_note, forget_memory_note,
    list_memory_nodes, node_memory_info, resolve_memory_node, transition_memory_note,
};
use leveler_mindspace::memory_engine::config::MemoryRollout;
use leveler_mindspace::memory_engine::{
    CaptureStore, MemoryScope as LegacyMemoryScope, ObservationRelation,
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
    pub status: String,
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
        self.session_memory_context(session_id).await.0
    }

    // A best-effort read can return a partial context. A manual edit needs
    // proof that both the session and its identity were actually resolved.
    async fn session_memory_context(&self, session_id: &str) -> (MemorySessionContext, bool) {
        let mut context = MemorySessionContext {
            session_id: Some(session_id.to_owned()),
            ..Default::default()
        };
        let Ok(db) = Database::connect(&self.database_path).await else {
            return (context, false);
        };
        let id = SessionId::new(session_id.to_owned());
        let repo = SessionRepository::new(&db);
        let record = repo.get(&id).await;
        let mut verified = matches!(record, Ok(Some(_)));
        if let Ok(Some(record)) = record
            && let Some(repository) = record.repository
        {
            let path = PathBuf::from(repository);
            if is_ephemeral_cwd(&path) {
                context.project_ephemeral = true;
            } else {
                context.project_key = Some(workspace_dir_name(&path));
            }
        }
        match repo.identity(&id).await {
            Ok(None) => {}
            Ok(Some(identity)) if identity.kind == "bot" => {
                verified &= !identity.id.is_empty();
                context.bot_id = Some(identity.id);
            }
            _ => verified = false,
        }
        (context, verified)
    }

    pub(crate) async fn manual_correction_target(
        &self,
        session: Option<&str>,
        reference: &str,
    ) -> Result<(MemoryActor, String), String> {
        // CLI and the Space management window operate directly for the owner.
        // A chat channel must retain its own identity and project boundary.
        let session_id = match session {
            None | Some(leveler_client_protocol::mindspace::WORKSPACE_CHANNEL) => {
                return Ok((MemoryActor::user(), reference.to_owned()));
            }
            Some(id) => id,
        };
        let (context, verified) = self.session_memory_context(session_id).await;
        if !verified {
            return Err("Cannot verify the session identity for this correction.".to_owned());
        }
        let service = self.open_memory_service()?;
        let node = resolve_memory_node(&service, reference).map_err(|error| error.to_string())?;
        if !node_memory_info(&node).is_some_and(|info| {
            context.recall_scopes().contains(&info.scope)
                && actor_may_write_scope(&context.actor(), &info.scope)
        }) {
            return Err("This session cannot correct that memory note.".to_owned());
        }
        let actor = match &context.bot_id {
            Some(_) => context.write_actor(),
            None => MemoryActor::user(),
        };
        // Bind ID references to the scope-bearing path checked above.
        Ok((actor, node.path))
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
    pub(crate) async fn core_memory_block(
        &self,
        session_scope: Option<&str>,
    ) -> Option<crate::memory::PromptIndexes> {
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
        if entry.0 != block.signature || entry.1.as_ref() != block.body {
            *entry = (block.signature, Arc::from(block.body));
        }
        Some(crate::memory::PromptIndexes {
            stable: entry.1.clone(),
            pending: None,
            complete: block.complete,
        })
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

/// Byte budget for the structured active-memory candidate list supplied to
/// the existing Capture extraction call. Chosen from the S2.1 measurement
/// (docs/dev/msm-gsa-final-execution-v3/s2-candidate-retrieval.md): with the
/// relevance-ranked list, 1,600 / 2,400 / 3,200 bytes tie within noise at
/// S/M/L/XL synthetic scales (avg recall 78.6% / 78.6% / 76.8%, recency-only
/// baseline 0-14%); 2,400 keeps the best 1,000-note recall (88.5%) while
/// bounding the per-capture cost (~600 tokens max).
pub(crate) const CAPTURE_CANDIDATE_MAX_BYTES: usize = 2_400;
/// Maximum notes considered per capture extraction.
const CAPTURE_CANDIDATE_MAX_NOTES: usize = 16;
/// Authorized ranked hits requested from the index.
const CAPTURE_CANDIDATE_RANKED_LIMIT: usize = 24;
/// Maximum fact lines rendered for one candidate note.
const CAPTURE_CANDIDATE_MAX_FACTS_PER_NOTE: usize = 12;
/// Maximum characters of one fact line rendered to the model.
const CAPTURE_CANDIDATE_FACT_CHARS: usize = 200;

/// One host-generated candidate reference. The model copies `reference`
/// instead of constructing a trusted file identity; the host resolves it to
/// the path, revision hash and (optional) fact-line hash it generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaptureCandidateRef {
    /// `cand-N` targets the whole note; `cand-N.M` targets one fact line.
    pub reference: String,
    pub path: String,
    pub node_id: String,
    pub node_hash: String,
    // Host-only, never inferred from the model's reference or statement.
    pub user_write_at: Option<String>,
    pub fact_hash: Option<String>,
    pub fact_text: Option<String>,
}

/// Rendered candidate block plus the lookup table that resolves model refs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CaptureCandidateSet {
    pub rendered: String,
    pub refs: Vec<CaptureCandidateRef>,
}

impl MindSpaceRuntime {
    /// Relevance-ranked, bounded active memory candidates supplied to the
    /// existing Capture extraction call so the model can decide semantic
    /// relation (duplicate/supersedes/conflict/new) without any extra request.
    /// Ranking is generic lexical retrieval plus recency backfill; semantic
    /// judgment stays with the model.
    pub(crate) async fn capture_memory_candidates(
        &self,
        session_scope: Option<&str>,
        query: &str,
        max_bytes: usize,
    ) -> Option<CaptureCandidateSet> {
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
        let query = query.to_owned();
        tokio::task::spawn_blocking(move || {
            build_capture_candidates(&binding, &scopes, &query, max_bytes)
        })
        .await
        .ok()
        .flatten()
    }
}

/// Normalize one fact line for hashing: collapse whitespace runs, trim.
fn normalize_fact_line(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Deterministic content hash of a normalized fact line.
pub(crate) fn fact_line_hash(line: &str) -> String {
    leveler_mindspace::exchange::hash_bytes(normalize_fact_line(line).as_bytes())
}

/// A fact line is any non-empty body line that is neither a Markdown heading
/// nor a table separator row.
fn is_fact_line(line: &str) -> bool {
    if line.is_empty() || line.starts_with('#') {
        return false;
    }
    let separator =
        line.contains('-') && line.chars().all(|ch| matches!(ch, '|' | '-' | ':' | ' '));
    !separator
}

/// Fact lines (non-empty, non-heading, non-separator body lines) of a memory
/// note with their normalized hashes. The host reads the file once per
/// selected candidate.
fn memory_fact_lines(service: &MindSpaceService, node: &Node) -> Vec<(String, String)> {
    let Ok((bytes, hash)) = service.vault().read_node_file(&node.path) else {
        return Vec::new();
    };
    if hash != node.content_hash {
        return Vec::new();
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Vec::new();
    };
    let Ok(document) = leveler_mindspace::markdown::parse_document(&text) else {
        return Vec::new();
    };
    document
        .body
        .lines()
        .map(str::trim)
        .filter(|line| is_fact_line(line))
        .map(|line| (line.to_owned(), fact_line_hash(line)))
        .collect()
}

fn truncate_fact_chars(line: &str, max_chars: usize) -> String {
    let mut out: String = line.chars().take(max_chars).collect();
    if line.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn build_capture_candidates(
    binding: &ResolvedBinding,
    scopes: &[MemoryScope],
    query: &str,
    max_bytes: usize,
) -> Option<CaptureCandidateSet> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).ok()?;
    if scopes.is_empty() {
        return None;
    }
    let in_scope =
        |path: &str| classify_memory_path(path).is_some_and(|info| scopes.contains(&info.scope));
    let accept = |node: &Node| node.status == NodeStatus::Active && in_scope(&node.path);
    let mut ordered = service
        .retrieve_candidates(query, CAPTURE_CANDIDATE_RANKED_LIMIT, &accept)
        .ok()?;
    ordered.truncate(CAPTURE_CANDIDATE_MAX_NOTES);
    // Backfill only from accessible current notes. A path already admitted via
    // retrieval must not count against the remaining recency slots.
    if ordered.len() < CAPTURE_CANDIDATE_MAX_NOTES {
        let recent = service
            .recent_active_nodes(CAPTURE_CANDIDATE_MAX_NOTES - ordered.len(), |path| {
                in_scope(path) && !ordered.iter().any(|node| node.path == path)
            })
            .ok()?;
        ordered.extend(recent);
    }

    let total_notes = ordered.len();
    let mut rendered = String::new();
    let mut refs = Vec::new();
    let mut note_number = 0usize;
    for node in ordered {
        let Some(info) = node_memory_info(&node) else {
            continue;
        };
        let next_number = note_number + 1;
        let header = format!(
            "- [cand-{next_number}] {} node_id={}\n",
            memory_scope_label(&info.scope),
            node.node_id
        );
        if rendered.len() + header.len() > max_bytes {
            break;
        }
        let mut facts = memory_fact_lines(&service, &node);
        if facts.is_empty() {
            continue;
        }
        // Either the row cap or the remaining byte budget can hide a fact.
        // Include the longest label when estimating the cost of each row.
        let remaining = max_bytes - rendered.len() - header.len();
        let may_clip = facts.len() > CAPTURE_CANDIDATE_MAX_FACTS_PER_NOTE
            || facts
                .iter()
                .map(|(line, _)| line.len() + "    - [cand-16.12] \n".len())
                .sum::<usize>()
                > remaining;
        if may_clip
            && let Some(index) = leveler_mindspace::service::best_matching_line(
                query,
                facts.iter().map(|(line, _)| line.as_str()),
                CAPTURE_CANDIDATE_FACT_CHARS,
            )
        {
            facts[..=index].rotate_right(1);
        }
        let mut block = header;
        let mut fact_entries: Vec<(String, String, String)> = Vec::new();
        for (row, (line, hash)) in facts.iter().enumerate() {
            if row >= CAPTURE_CANDIDATE_MAX_FACTS_PER_NOTE {
                break;
            }
            let reference = format!("cand-{next_number}.{}", row + 1);
            let entry = format!(
                "    - [{reference}] {}\n",
                truncate_fact_chars(line, CAPTURE_CANDIDATE_FACT_CHARS)
            );
            if rendered.len() + block.len() + entry.len() > max_bytes {
                break;
            }
            block.push_str(&entry);
            fact_entries.push((reference, line.clone(), hash.clone()));
        }
        if fact_entries.is_empty() {
            continue;
        }
        rendered.push_str(&block);
        let user_write_at =
            (node.trust == NodeTrust::UserAuthored).then(|| node.updated_at.clone());
        refs.push(CaptureCandidateRef {
            reference: format!("cand-{next_number}"),
            path: node.path.clone(),
            node_id: node.node_id.clone(),
            node_hash: node.content_hash.clone(),
            user_write_at: user_write_at.clone(),
            fact_hash: None,
            fact_text: None,
        });
        for (reference, line, hash) in fact_entries {
            refs.push(CaptureCandidateRef {
                reference,
                path: node.path.clone(),
                node_id: node.node_id.clone(),
                node_hash: node.content_hash.clone(),
                user_write_at: user_write_at.clone(),
                fact_hash: Some(hash),
                fact_text: Some(line),
            });
        }
        note_number = next_number;
    }
    if refs.is_empty() {
        return None;
    }
    if note_number < total_notes {
        let marker = "- … (more active notes omitted)\n";
        if rendered.len() + marker.len() <= max_bytes {
            rendered.push_str(marker);
        }
    }
    Some(CaptureCandidateSet { rendered, refs })
}

/// Resolve the model's copied candidate references against the host-generated
/// candidate table. Only a reference that exists in the table (or a legacy
/// exact path match) becomes a canonical target; an unknown reference leaves
/// the relation unresolved so the host keeps the observation pending instead
/// of applying it to the wrong note or creating a contradicting active fact.
pub(crate) fn resolve_capture_candidates(
    outcome: leveler_mindspace::memory_engine::CaptureOutcomeDraft,
    candidates: Option<&CaptureCandidateSet>,
    through: Option<&str>,
) -> leveler_mindspace::memory_engine::CaptureOutcomeDraft {
    let leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(observations) = outcome
    else {
        return outcome;
    };
    let settled = through.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
    let resolved: Vec<_> = observations
        .into_iter()
        .filter_map(|mut observation| {
            if matches!(observation.relation, ObservationRelation::New) {
                return Some(observation);
            }
            let chosen = match observation.existing_ref.as_deref() {
                Some(reference) => candidates.and_then(|set| {
                    set.refs
                        .iter()
                        .find(|candidate| candidate.reference == reference)
                }),
                None => observation.existing_path.as_deref().and_then(|path| {
                    candidates.and_then(|set| {
                        set.refs.iter().find(|candidate| {
                            candidate.path == path && candidate.fact_hash.is_none()
                        })
                    })
                }),
            };
            if let Some(candidate) = chosen {
                // A delayed extractor can see a user write that happened after
                // its source turn. The content hash alone cannot detect that
                // ordering. Never supersede the later write with old evidence.
                if observation.relation == ObservationRelation::Supersedes
                    && let Some(at) = &candidate.user_write_at
                {
                    match (chrono::DateTime::parse_from_rfc3339(at), settled) {
                        (Ok(updated), Some(end)) if updated > end => return None,
                        (Ok(_), Some(_)) => {}
                        _ => observation.relation = ObservationRelation::Unresolved,
                    }
                }
                observation.existing_path = Some(candidate.path.clone());
                observation.existing_node_hash = Some(candidate.node_hash.clone());
                observation.existing_fact_hash = candidate.fact_hash.clone();
            } else {
                // A ref the host never offered is not a target.
                observation.existing_path = None;
                observation.existing_node_hash = None;
                observation.existing_fact_hash = None;
            }
            Some(observation)
        })
        .collect();
    if resolved.is_empty() {
        leveler_mindspace::memory_engine::CaptureOutcomeDraft::Noop
    } else {
        leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(resolved)
    }
}

struct CoreMemoryBlock {
    signature: String,
    body: String,
    complete: HashMap<String, String>,
}

/// Build the bounded core memory block plus its byte-stability signature.
fn build_core_memory(binding: &ResolvedBinding, scopes: &[MemoryScope]) -> Option<CoreMemoryBlock> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).ok()?;
    let nodes = list_memory_nodes(&service, scopes, Some(&[NodeStatus::Active]), None).ok()?;
    // The stable prefix carries only user-authored core memory. Automatically
    // captured facts (evidence_backed/claimed) are served by the trailing
    // recall brief so a capture never invalidates the provider prefix cache.
    let now = now_utc_rfc3339();
    let nodes: Vec<_> = nodes
        .into_iter()
        .filter(|memory| memory.node.trust == NodeTrust::UserAuthored)
        .filter(|memory| leveler_mindspace::service::node_within_validity(&memory.node, &now))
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
    let mut complete = HashMap::new();
    let mut body = String::from(
        "## Long-term memory\n\n\
         Active notes from MindSpace memory (`06-Memory/`). They are historical context, not \
         the current instruction: follow the user's current message, project rules and \
         permissions when they disagree. Use the note ID for `memory_correct`, \
         `memory_remember` (`supersedes`) or `memory_forget`.\n",
    );
    for memory in ordered {
        let Some(info) = node_memory_info(&memory.node) else {
            continue;
        };
        let Some(excerpt) = read_memory_excerpt(&service, &memory.node) else {
            continue;
        };
        let scope_label = memory_scope_label(&info.scope);
        // A Markdown filename may still contain an earlier fact after a correction.
        // A stable node ID is sufficient for all three memory mutation tools.
        let line = format!(
            "- [{scope_label}/{}] {} — `{}`\n",
            info.category.as_str(),
            excerpt.title,
            memory.node.node_id
        );
        let statement = excerpt.statement;
        let statement_line = if statement.is_empty() || statement == excerpt.title {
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
        if excerpt.complete {
            complete.insert(memory.node.node_id, memory.node.content_hash);
        }
    }
    if signature.is_empty() {
        return None;
    }
    Some(CoreMemoryBlock {
        signature,
        body,
        complete,
    })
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
    complete: bool,
}

fn read_memory_excerpt(service: &MindSpaceService, node: &Node) -> Option<MemoryExcerpt> {
    let title = node.title.clone();
    let (bytes, hash) = service.vault().read_node_file(&node.path).ok()?;
    if hash != node.content_hash {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let document = leveler_mindspace::markdown::parse_document(text).ok()?;
    let body = document.body.trim();
    let statement: String = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or("")
        .chars()
        .take(CORE_MEMORY_EXCERPT_CHARS)
        .collect();
    // Only exact renderings of the entire document qualify. A title match,
    // a clipped excerpt or a second fact must not suppress query-time recall.
    let complete = body == statement || body == format!("# {title}\n\n{statement}");
    Some(MemoryExcerpt {
        title,
        statement,
        complete,
    })
}

/// Structured outcome of materializing committed capture staging files into
/// Vault Markdown memory notes (V05 / V10 / V11 — M01, M04, M13, M14).
#[derive(Debug, Clone, Default)]
pub(crate) struct MaterializeReport {
    pub committed: usize,
    pub settled_non_writes: usize,
    pub cleaned_staging_files: usize,
    pub deferred: Vec<String>,
    pub failed: Vec<String>,
}

impl MaterializeReport {
    pub(crate) fn has_errors(&self) -> bool {
        !self.failed.is_empty()
    }
}

/// Materialize committed capture observations into Vault memory notes.
///
/// - Enforces fail-closed session identity verification (V10 / M13 / M14):
///   an unverified session NEVER falls back to `MemoryScope::Global`.
/// - Immediately removes staging `_inbox/*.md` files once their disposition is
///   terminal (`Committed`, `Duplicate`, `Suppressed`), keeping Vault Markdown
///   as the sole long-term plaintext authority (V05 / V06 / M01).
/// - Surfaces every parse or Vault write failure explicitly in
///   [`MaterializeReport::failed`] so callers never fake success (V11 / M04).
impl MindSpaceRuntime {
    pub(crate) async fn materialize_capture_files(
        &self,
        binding: &ResolvedBinding,
        files: &[PathBuf],
    ) -> Result<MaterializeReport, String> {
        if !self.enabled() {
            return Err("MindSpace is disabled; refusing capture materialization".to_owned());
        }
        let space_id = binding.space_id.clone();
        let root = binding.capture_root.clone();
        let absolute: Vec<PathBuf> = files.iter().map(|relative| root.join(relative)).collect();
        let (parsed, parse_failures) = tokio::task::spawn_blocking(move || {
            let mut parsed = Vec::new();
            let mut parse_failures = Vec::new();
            for path in absolute {
                if !path.exists() {
                    continue;
                }
                match super::observation::parse_capture_observation(&path, &space_id) {
                    Ok(observation) => parsed.push((path, observation)),
                    Err(error) => {
                        tracing::warn!(%error, path = %path.display(), "capture observation parse failed");
                        parse_failures.push(format!("{}: {error}", path.display()));
                    }
                }
            }
            (parsed, parse_failures)
        })
        .await
        .map_err(|error| format!("capture materialize parse task failed: {error}"))?;

        let mut report = MaterializeReport {
            failed: parse_failures,
            ..Default::default()
        };
        if parsed.is_empty() {
            return Ok(report);
        }

        // V10 (M13 / M14): Preserve `verified: bool` from `session_memory_context`.
        // NEVER silently degrade an unverified or missing session to Global scope!
        let mut contexts: HashMap<String, (MemorySessionContext, bool)> = HashMap::new();
        for (_, observation) in &parsed {
            if !contexts.contains_key(&observation.session_id) {
                let resolved = self.session_memory_context(&observation.session_id).await;
                contexts.insert(observation.session_id.clone(), resolved);
            }
        }
        let now = now_utc_rfc3339();
        let space_id = binding.space_id.clone();
        let config = binding.config.clone();
        let batch_report = tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing(&config, Some(&space_id))
                .map_err(|error| error.to_string())?;
            let mut local = MaterializeReport::default();
            for (staging_path, observation) in parsed {
                let (context, verified) = contexts
                    .get(&observation.session_id)
                    .cloned()
                    .unwrap_or_else(|| (MemorySessionContext::default(), false));
                if !verified {
                    tracing::warn!(
                        session_id = %observation.session_id,
                        observation = %observation.observation_id,
                        "refusing capture materialization for unverified session identity (no Global scope fallback)"
                    );
                    local.deferred.push(format!(
                        "{}: unverified session identity {}",
                        observation.observation_id, observation.session_id
                    ));
                    continue;
                }
                match materialize_one_observation(&service, &observation, &context, &now) {
                    Ok(true) => {
                        local.committed += 1;
                        if std::fs::remove_file(&staging_path).is_ok() {
                            local.cleaned_staging_files += 1;
                        }
                    }
                    Ok(false) => {
                        local.settled_non_writes += 1;
                        if std::fs::remove_file(&staging_path).is_ok() {
                            local.cleaned_staging_files += 1;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            observation = %observation.observation_id,
                            "capture observation was not materialized into memory"
                        );
                        local.failed.push(format!(
                            "{}: {error}",
                            observation.observation_id
                        ));
                    }
                }
            }
            Ok::<_, String>(local)
        })
        .await
        .map_err(|error| format!("capture materialize task failed: {error}"))??;

        report.committed += batch_report.committed;
        report.settled_non_writes += batch_report.settled_non_writes;
        report.cleaned_staging_files += batch_report.cleaned_staging_files;
        report.deferred.extend(batch_report.deferred);
        report.failed.extend(batch_report.failed);

        if report.committed > 0 || report.settled_non_writes > 0 {
            self.memory_context_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        }
        Ok(report)
    }

    /// Scan the bound capture inbox and materialize every observation whose
    /// deterministic memory note is not yet present (restart recovery).
    pub(crate) async fn recover_capture_materialization(&self) {
        if !self.enabled() {
            return;
        }
        let Ok(Some(binding)) = self.resolve_binding() else {
            return;
        };
        self.recover_capture_materialization_for(&binding).await;
    }

    /// Sweep any staging files in `observations/_inbox/` that now match a
    /// recorded forget tombstone or suppression fingerprint (V12 / M02).
    pub(crate) fn sweep_suppressed_inbox_staging(
        binding: &ResolvedBinding,
        service: &MindSpaceService,
    ) -> usize {
        let inbox = binding.capture_root.join("observations/_inbox");
        let Ok(entries) = std::fs::read_dir(&inbox) else {
            return 0;
        };
        let space_id = &binding.space_id;
        let state = service.state();
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|ext| ext == "md") {
                continue;
            }
            if let Ok(obs) = super::observation::parse_capture_observation(&path, space_id) {
                let suppressed = state
                    .is_fingerprint_suppressed(space_id, "source_id", &obs.source_id)
                    .unwrap_or(false)
                    || state
                        .is_fingerprint_suppressed(
                            space_id,
                            "content_hash",
                            &obs.source_content_hash,
                        )
                        .unwrap_or(false)
                    || leveler_mindspace::forget::is_text_suppressed(
                        state,
                        space_id,
                        &obs.statement,
                    )
                    .unwrap_or(false)
                    || obs
                        .body
                        .as_deref()
                        .and_then(|b| {
                            leveler_mindspace::forget::is_text_suppressed(state, space_id, b).ok()
                        })
                        .unwrap_or(false);
                if suppressed && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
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
    let (mut scope, mut state_status, mut trust) = capture_target(observation, context);
    let actor = MemoryActor {
        principal: "usr_local".to_owned(),
        actor: context.actor(),
        session_id: Some(observation.session_id.clone()),
        model: Some(observation.extraction_model.clone()),
    };
    // Semantic equivalence/conflict is a model judgment made inside the
    // existing extraction call with candidate notes supplied as context. The
    // host only validates the referenced path/scope/lifecycle/version/fact
    // line and applies a structured action; it never infers meaning from text
    // similarity or keyword rules. A relation whose target cannot be verified
    // (invalid reference, stale revision, ambiguous note, changed/deleted fact)
    // is kept as a pending Draft candidate instead of creating a contradicting
    // active fact or silently dropping the observation.
    let mut supersedes_id: Option<String> = None;
    let mut force_pending = false;
    let inferred = observation
        .basis
        .as_deref()
        .is_some_and(|basis| basis.eq_ignore_ascii_case("inferred"));
    let ensure_target_scope = |node: &Node, scope: &mut MemoryScope| {
        if let Some(info) = node_memory_info(node) {
            *scope = info.scope;
        }
    };
    match observation.relation {
        ObservationRelation::Duplicate => {
            match relation_target_for(service, &scope, &actor, observation) {
                RelationTarget::Valid { .. } => return Ok(false),
                RelationTarget::Stale | RelationTarget::Invalid => force_pending = true,
            }
        }
        ObservationRelation::Supersedes => {
            match relation_target_for(service, &scope, &actor, observation) {
                RelationTarget::Valid { node, .. }
                    if inferred
                        && matches!(
                            node.trust,
                            NodeTrust::UserAuthored | NodeTrust::EvidenceBacked
                        ) =>
                {
                    // An inferred or third-party claim cannot replace a
                    // confirmed fact. Keep it as a pending candidate in the
                    // target's scope for review instead of overwriting.
                    ensure_target_scope(&node, &mut scope);
                    force_pending = true;
                }
                RelationTarget::Valid {
                    node,
                    fact: Some(line),
                } => {
                    // Fact-level supersede: replace only the referenced fact
                    // line in place; other facts in the note stay active.
                    ensure_target_scope(&node, &mut scope);
                    let new_fact = observation
                        .statement
                        .replace(['\n', '\r'], " ")
                        .trim()
                        .to_owned();
                    match leveler_mindspace::memory::update_memory_fact(
                        service, &node.path, &line, &new_fact, &actor, now,
                    ) {
                        Ok(outcome) if outcome.applied() => return Ok(true),
                        Ok(_) | Err(_) => force_pending = true,
                    }
                }
                RelationTarget::Valid { node, fact: None } => {
                    // Whole-note supersede is only safe when the note holds a
                    // single fact; a multi-fact topic note must be targeted by
                    // a fact reference so unrelated facts are not superseded.
                    ensure_target_scope(&node, &mut scope);
                    if memory_fact_lines(service, &node).len() == 1 {
                        // The replacement inherits the targeted note's scope so
                        // an observation classified as project-level cannot
                        // supersede a global note into a different scope.
                        supersedes_id = Some(node.node_id);
                    } else {
                        force_pending = true;
                    }
                }
                RelationTarget::Stale | RelationTarget::Invalid => force_pending = true,
            }
        }
        ObservationRelation::Conflict => {
            // Keep the conflicting claim as a pending candidate: it is
            // preserved for review without becoming an active truth beside
            // the existing fact. Place it beside the disputed note's scope so
            // it cannot cross a scope boundary into another identity's view.
            if let RelationTarget::Valid { node, .. } =
                relation_target_for(service, &scope, &actor, observation)
            {
                ensure_target_scope(&node, &mut scope);
            }
            state_status = NodeStatus::Draft;
            trust = NodeTrust::Claimed;
        }
        ObservationRelation::Unresolved => {
            // A relation value the host cannot interpret never becomes active.
            force_pending = true;
        }
        ObservationRelation::New => {}
    }
    if force_pending {
        state_status = NodeStatus::Draft;
        trust = NodeTrust::Claimed;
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

#[derive(Debug)]
enum RelationTarget {
    /// Target resolved and still matches the candidate snapshot revision and
    /// (when fact-level) one unique fact line.
    Valid {
        node: Box<Node>,
        fact: Option<String>,
    },
    /// Target existed in the snapshot but the note revision or fact line has
    /// changed or disappeared since (external edit, concurrent update).
    Stale,
    /// No resolvable in-scope target, or the reference is ambiguous.
    Invalid,
}

/// Resolve and validate a model-proposed relation target against the host
/// candidate snapshot: same scope, writable by the actor, still Active/Draft,
/// unchanged revision hash (when recorded) and, for fact-level references, one
/// unique current fact line with the recorded normalized hash.
fn relation_target_for(
    service: &MindSpaceService,
    scope: &MemoryScope,
    actor: &MemoryActor,
    observation: &super::observation::ParsedCaptureObservation,
) -> RelationTarget {
    let Some(reference) = observation.existing_path.as_deref() else {
        return RelationTarget::Invalid;
    };
    let Ok(node) = resolve_memory_node(service, reference) else {
        return RelationTarget::Invalid;
    };
    let Some(info) = node_memory_info(&node) else {
        return RelationTarget::Invalid;
    };
    // The target may live in any candidate scope the actor may write (the
    // candidate list was already filtered to writable recall scopes); the
    // relation itself replaces whatever note the model referenced, not only
    // one in the observation's default scope. `scope` is kept for signature
    // symmetry and authorization context.
    let _ = scope;
    if !actor_may_write_scope(&actor.actor, &info.scope) {
        return RelationTarget::Invalid;
    }
    if !matches!(node.status, NodeStatus::Active | NodeStatus::Draft) {
        return RelationTarget::Stale;
    }
    if let Some(expected) = observation.existing_node_hash.as_deref()
        && node.content_hash != expected
    {
        return RelationTarget::Stale;
    }
    let fact = match observation.existing_fact_hash.as_deref() {
        Some(hash) => {
            let matches: Vec<String> = memory_fact_lines(service, &node)
                .into_iter()
                .filter(|(_, line_hash)| line_hash == hash)
                .map(|(line, _)| line)
                .collect();
            match matches.len() {
                0 => return RelationTarget::Stale,
                1 => Some(matches.into_iter().next().unwrap_or_default()),
                _ => return RelationTarget::Invalid,
            }
        }
        None => None,
    };
    RelationTarget::Valid {
        node: Box::new(node),
        fact,
    }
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
    pub capture_layout: leveler_mindspace::memory_engine::CaptureScopeLayout,
}

/// Capture bridge accessors for the memory capture worker.
impl MindSpaceRuntime {
    /// Resolve the bound Space's capture queue layout (`None` when MindSpace
    /// is disabled or not initialized).
    pub(crate) fn capture_layout(
        &self,
    ) -> Result<Option<leveler_mindspace::memory_engine::CaptureScopeLayout>, String> {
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
    ) -> Result<MaterializeReport, String> {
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
            capture_enabled: !session_paused
                && settings.enabled
                && settings.auto_capture
                && memory_config.can_capture()
                && !ephemeral,
            automatic_dream_enabled: !session_paused
                && settings.enabled
                && settings.auto_dream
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

    /// Read one memory note for the preview pane in the current workspace scope.
    #[allow(dead_code)]
    pub(crate) async fn read_memory_file(
        &self,
        path: &str,
    ) -> (
        UiMemoryFileContent,
        Option<crate::memory::MemoryReadFailure>,
    ) {
        self.read_memory_file_for_session(None, path, false).await
    }

    /// Unified managed memory read with consistent capability-state reporting
    /// (S01 / D03) and shared scope + lifecycle authorization (S02 / D07).
    ///
    /// Knowing a Markdown path or node ID NEVER grants access outside the
    /// caller's verified `recall_scopes()` unless `allow_owner_all_scopes` is
    /// explicitly requested by a trusted local owner-management entrypoint.
    pub(crate) async fn read_memory_file_for_session(
        &self,
        session: Option<&str>,
        path: &str,
        allow_owner_all_scopes: bool,
    ) -> (
        UiMemoryFileContent,
        Option<crate::memory::MemoryReadFailure>,
    ) {
        use crate::memory::MemoryReadFailure;
        enum ReadNodeError {
            PermissionDenied,
            ReadFailed(String),
        }

        let mut content = UiMemoryFileContent {
            path: path.to_owned(),
            ..Default::default()
        };
        // S01 (D03): Both `[memory].rollout = "off"` and `[mindspace].enabled = false`
        // consistently return `MemoryReadFailure::Disabled`.
        if !self.enabled() || self.memory.config().rollout == MemoryRollout::Off {
            content.error = Some("memory is disabled by configuration".to_owned());
            return (content, Some(MemoryReadFailure::Disabled));
        }
        let Some(path_info) = classify_memory_path(path) else {
            content.error = Some(format!("{path} is not a memory note"));
            return (content, Some(MemoryReadFailure::InvalidPath));
        };
        content.scope = scope_bucket(&path_info.scope, None);

        // S02 (D07): Resolve caller identity & allowed scopes before storage lookup.
        let allowed_scopes: Option<Vec<MemoryScope>> = if allow_owner_all_scopes {
            None
        } else if let Some(sid) =
            session.filter(|s| *s != leveler_client_protocol::mindspace::WORKSPACE_CHANNEL)
        {
            let (ctx, verified) = self.session_memory_context(sid).await;
            if !verified {
                content.error = Some("cannot verify session identity for memory access".to_owned());
                return (content, Some(MemoryReadFailure::PermissionDenied));
            }
            Some(ctx.recall_scopes())
        } else {
            let ctx = self.memory_context(None).await;
            Some(ctx.recall_scopes())
        };

        if let Some(ref scopes) = allowed_scopes
            && !scopes.contains(&path_info.scope)
        {
            content.error = Some(format!(
                "memory note {path} is outside the authorized scope for this context"
            ));
            return (content, Some(MemoryReadFailure::PermissionDenied));
        }

        // S01 (D03): Typed binding resolution cleanly separates Disabled,
        // NotInitialized, and Unavailable without error string matching.
        let binding = match self.resolve_binding_typed() {
            super::BindingResolution::Ready(binding) => binding,
            super::BindingResolution::Disabled => {
                content.error = Some("memory is disabled by configuration".to_owned());
                return (content, Some(MemoryReadFailure::Disabled));
            }
            super::BindingResolution::NotInitialized(reason) => {
                content.error = Some(reason);
                return (content, Some(MemoryReadFailure::NotInitialized));
            }
            super::BindingResolution::Unavailable(reason) => {
                content.error = Some(reason);
                return (content, Some(MemoryReadFailure::Unavailable));
            }
        };

        let path_owned = path.to_owned();
        let read = tokio::task::spawn_blocking(
            move || -> Result<Option<(Vec<u8>, u64, bool)>, ReadNodeError> {
                let service =
                    MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                        .map_err(|error| ReadNodeError::ReadFailed(error.to_string()))?;
                let Some(node) = service
                    .state()
                    .get_node_by_path(&binding.space_id, &path_owned)
                    .map_err(|error| ReadNodeError::ReadFailed(error.to_string()))?
                else {
                    return Ok(None);
                };
                if matches!(node.status, NodeStatus::Deleted) {
                    return Ok(None);
                }
                if let Some(ref scopes) = allowed_scopes {
                    let authorized =
                        node_memory_info(&node).is_some_and(|info| scopes.contains(&info.scope));
                    if !authorized {
                        return Err(ReadNodeError::PermissionDenied);
                    }
                }
                let absolute = service
                    .vault()
                    .absolute_for_node_path(&node.path)
                    .map_err(|error| ReadNodeError::ReadFailed(error.to_string()))?;
                let metadata = std::fs::symlink_metadata(&absolute).map_err(|error| {
                    ReadNodeError::ReadFailed(format!("{path_owned} is unreadable: {error}"))
                })?;
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(ReadNodeError::ReadFailed(format!(
                        "{path_owned} is not a regular file"
                    )));
                }
                let bounded = metadata.len().min(MEMORY_PREVIEW_BYTES_MAX) as usize;
                let bytes = leveler_mindspace::memory_engine::path_safety::read_regular_nofollow(
                    &absolute,
                    MEMORY_PREVIEW_BYTES_MAX,
                )
                .map_err(|error| match error {
                    leveler_mindspace::memory_engine::path_safety::PathSafetyError::TooLarge {
                        limit_bytes,
                        ..
                    } => ReadNodeError::ReadFailed(format!(
                        "{path_owned} exceeds {limit_bytes} bytes"
                    )),
                    other => ReadNodeError::ReadFailed(other.to_string()),
                })?;
                let total = metadata.len();
                let truncated =
                    total > bounded as u64 || bytes.len() as u64 > MEMORY_PREVIEW_BYTES_MAX;
                Ok(Some((bytes, total, truncated)))
            },
        )
        .await;
        match read {
            Ok(Ok(None)) => {
                content.error = Some(format!("{path} is not indexed in MindSpace"));
                return (content, Some(MemoryReadFailure::NotFound));
            }
            Ok(Ok(Some((bytes, total, truncated)))) => {
                content.total_bytes = total;
                content.truncated = truncated;
                content.content_hash = leveler_mindspace::memory_engine::content_hash(&bytes);
                content.content = String::from_utf8_lossy(&bytes).into_owned();
            }
            Ok(Err(ReadNodeError::PermissionDenied)) => {
                content.error = Some(format!(
                    "memory note {path} is outside the authorized scope for this context"
                ));
                return (content, Some(MemoryReadFailure::PermissionDenied));
            }
            Ok(Err(ReadNodeError::ReadFailed(error))) => {
                content.error = Some(error);
                return (content, Some(MemoryReadFailure::ReadFailed));
            }
            Err(error) => {
                content.error = Some(format!("memory read task failed: {error}"));
                return (content, Some(MemoryReadFailure::ReadFailed));
            }
        }
        (content, None)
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
            dream: None,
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
        replacement: Option<&str>,
    ) -> Result<String, String> {
        let service = self.open_memory_service()?;
        let actor = context.write_actor();
        let now = now_utc_rfc3339();
        let reference = reference.to_owned();
        let fact = fact.to_owned();
        let replacement = replacement.map(str::to_owned);
        let outcome = tokio::task::spawn_blocking(move || {
            leveler_mindspace::memory::forget_memory_fact_with_replacement(
                &service,
                &reference,
                &fact,
                replacement.as_deref(),
                &actor,
                &now,
            )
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
        actor: MemoryActor,
        reference: &str,
        old_fact: &str,
        new_fact: &str,
    ) -> Result<leveler_mindspace::memory::MemoryNoteOutcome, String> {
        let service = self.open_memory_service()?;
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
        budget: leveler_mindspace::memory_engine::recall::RecallBudget,
    ) -> Result<Vec<leveler_mindspace::memory_engine::recall::RecallHit>, String> {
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
                hits.push(leveler_mindspace::memory_engine::recall::RecallHit {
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
    /// MindSpace knowledge (ACL-filtered by the service). With
    /// `include_history`, superseded/archived/expired memory notes are also
    /// returned with their lifecycle status so an explicit question about a
    /// former fact can see legitimate history; forgotten notes never return.
    pub(crate) async fn search_memory(
        &self,
        context: &MemorySessionContext,
        query: &str,
        limit: usize,
        include_history: bool,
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
            let statuses: Vec<NodeStatus> = if include_history {
                vec![
                    NodeStatus::Active,
                    NodeStatus::Superseded,
                    NodeStatus::Archived,
                    NodeStatus::Expired,
                ]
            } else {
                vec![NodeStatus::Active]
            };
            let accept = |node: &Node| match node_memory_info(node) {
                Some(info) => statuses.contains(&node.status) && scopes.contains(&info.scope),
                None => node.status == NodeStatus::Active,
            };
            let mut result = service
                .recall_statuses_with_drift(
                    &query,
                    limit,
                    1200,
                    12000,
                    &statuses,
                    &accept,
                    leveler_mindspace::service::RecallPlan::All,
                )
                .map_err(|error| error.to_string())?
                .0;
            if result.items.is_empty() && include_history {
                let terms = crate::mindspace::recall::recall_fallback_terms(&query);
                if !terms.is_empty() {
                    let (fallback, _) = service
                        .recall_statuses_with_drift(
                            &terms.join(" "),
                            limit,
                            1200,
                            12000,
                            &statuses,
                            &accept,
                            leveler_mindspace::service::RecallPlan::Any,
                        )
                        .map_err(|error| error.to_string())?;
                    result = fallback;
                }
            }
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
                        status: item.status,
                        excerpt: item.excerpt,
                    }
                })
                .collect::<Vec<_>>();
            Ok(hits)
        })
        .await
        .map_err(|error| format!("memory search task failed: {error}"))?
    }

    /// Whether any accessible/known Space historical memory note exists.
    pub(crate) async fn has_historical_memory(&self, context: &MemorySessionContext) -> bool {
        let _ = context;
        let Ok(Some(binding)) = self.resolve_binding() else {
            return false;
        };
        tokio::task::spawn_blocking(move || {
            let Ok(service) =
                MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
            else {
                return false;
            };
            service
                .state()
                .has_memory_history(&binding.space_id)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false)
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
        let state_dir = self
            .database_path
            .parent()
            .ok_or("memory Dream state directory is unavailable")?;
        crate::Application::prepare_session_state_dir(state_dir)
            .map_err(|_| "could not initialize the memory Dream state directory")?;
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
mod retrieval_benchmark;

#[cfg(test)]
mod relation_target_tests {
    use super::*;
    use crate::mindspace::observation::ParsedCaptureObservation;

    fn observation(
        reference: &str,
        node_hash: Option<&str>,
        fact_hash: Option<&str>,
    ) -> ParsedCaptureObservation {
        ParsedCaptureObservation {
            job_id: "job".into(),
            session_id: "s".into(),
            from_turn: 1,
            through_turn: 1,
            ordinal: 0,
            observation_count: 1,
            extraction_model: "m".into(),
            prompt_version: "v".into(),
            created_at: 0,
            observation_kind: leveler_mindspace::model::ObservationKind::User,
            category: None,
            basis: None,
            topic_hint: None,
            keywords: Vec::new(),
            aliases: Vec::new(),
            statement: "new fact".into(),
            body: None,
            relation: ObservationRelation::Supersedes,
            existing_path: Some(reference.into()),
            existing_node_hash: node_hash.map(str::to_owned),
            existing_fact_hash: fact_hash.map(str::to_owned),
            source_id: "src".into(),
            observation_id: "obs".into(),
            source_content_hash: "hash".into(),
        }
    }

    #[test]
    fn stale_revision_and_missing_fact_line_never_apply_a_relation() {
        let root = tempfile::tempdir().unwrap();
        let config = leveler_mindspace::MindSpaceConfig::for_paths(
            root.path().join("vault"),
            root.path().join("state"),
        );
        let space = leveler_mindspace::init_space(
            &config,
            "Relation test",
            leveler_mindspace::SpaceKind::Personal,
        )
        .unwrap();
        let service =
            leveler_mindspace::MindSpaceService::open_existing(&config, Some(&space.space_id))
                .unwrap();
        let actor = MemoryActor::user();
        let outcome = create_memory_note(
            &service,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Preferences,
                "关系目标",
                "- 用户住在长沙。\n- 用户偏好中文回答。",
            ),
            &actor,
            "2026-12-31T00:00:00Z",
            false,
        )
        .unwrap();
        let path = outcome.path.clone();
        let node = resolve_memory_node(&service, &path).unwrap();
        let scope = node_memory_info(&node).unwrap().scope;
        let fact_hash = fact_line_hash("- 用户住在长沙。");

        // Fresh revision + matching fact hash resolves to that one fact line.
        let valid = relation_target_for(
            &service,
            &scope,
            &actor,
            &observation(&path, Some(&node.content_hash), Some(&fact_hash)),
        );
        assert!(
            matches!(valid, RelationTarget::Valid { fact: Some(ref line), .. } if line == "- 用户住在长沙。"),
            "{valid:?}"
        );

        // A changed revision hash is stale: the target may have been edited.
        let stale = relation_target_for(
            &service,
            &scope,
            &actor,
            &observation(&path, Some("edited-revision-hash"), Some(&fact_hash)),
        );
        assert!(matches!(stale, RelationTarget::Stale), "{stale:?}");

        // A fact line that no longer exists is stale as well.
        let missing = relation_target_for(
            &service,
            &scope,
            &actor,
            &observation(
                &path,
                Some(&node.content_hash),
                Some(&fact_line_hash("- 已删除事实。")),
            ),
        );
        assert!(matches!(missing, RelationTarget::Stale), "{missing:?}");

        // Duplicate identical fact lines make the hash ambiguous: never guess.
        let duplicate = create_memory_note(
            &service,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Preferences,
                "重复行",
                "- 相同事实。\n- 其他事实。\n- 相同事实。",
            ),
            &actor,
            "2026-12-31T00:00:00Z",
            false,
        )
        .unwrap();
        let dup_node = resolve_memory_node(&service, &duplicate.path).unwrap();
        let ambiguous = relation_target_for(
            &service,
            &scope,
            &actor,
            &observation(
                &duplicate.path,
                Some(&dup_node.content_hash),
                Some(&fact_line_hash("- 相同事实。")),
            ),
        );
        assert!(
            matches!(ambiguous, RelationTarget::Invalid),
            "{ambiguous:?}"
        );

        // An unresolved or out-of-scope reference is invalid (pending draft).
        let invalid = relation_target_for(
            &service,
            &scope,
            &actor,
            &observation(
                "06-Memory/Projects/other/Preferences/missing.md",
                None,
                None,
            ),
        );
        assert!(matches!(invalid, RelationTarget::Invalid), "{invalid:?}");
    }

    #[test]
    fn candidate_resolution_marks_unknown_refs_unresolved() {
        let set = CaptureCandidateSet {
            rendered: "- [cand-1] global 06-Memory/Preferences/a.md\n    - [cand-1.1] 事实一\n"
                .into(),
            refs: vec![
                CaptureCandidateRef {
                    reference: "cand-1".into(),
                    path: "06-Memory/Preferences/a.md".into(),
                    node_id: "nd_1".into(),
                    node_hash: "hash-1".into(),
                    user_write_at: Some("2026-12-28T00:01:00Z".into()),
                    fact_hash: None,
                    fact_text: None,
                },
                CaptureCandidateRef {
                    reference: "cand-1.1".into(),
                    path: "06-Memory/Preferences/a.md".into(),
                    node_id: "nd_1".into(),
                    node_hash: "hash-1".into(),
                    user_write_at: Some("2026-12-28T00:01:00Z".into()),
                    fact_hash: Some("fact-hash".into()),
                    fact_text: Some("事实一".into()),
                },
            ],
        };
        let draft = |reference: &str| leveler_mindspace::memory_engine::ObservationDraft {
            observation_type: leveler_mindspace::memory_engine::ObservationType::User,
            category: leveler_mindspace::memory_engine::ObservationCategory::Preferences,
            basis: leveler_mindspace::memory_engine::ObservationBasis::Stated,
            topic_hint: None,
            statement: "新事实".into(),
            keywords: Vec::new(),
            aliases: Vec::new(),
            extraction_model: "m".into(),
            prompt_version: "v".into(),
            created_at: 0,
            body: None,
            relation: ObservationRelation::Supersedes,
            existing_path: None,
            existing_ref: Some(reference.into()),
            existing_node_hash: None,
            existing_fact_hash: None,
        };
        let outcome = leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(vec![
            draft("cand-1.1"),
            draft("cand-99"),
        ]);
        // The target was already corrected when extraction of an older turn began.
        // Both node and fact references must respect the same write boundary.
        let mut unrelated = draft("cand-1");
        unrelated.relation = ObservationRelation::New;
        unrelated.existing_ref = None;
        let stale = leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(vec![
            draft("cand-1.1"),
            unrelated,
            draft("cand-1"),
        ]);
        let resolved = resolve_capture_candidates(stale, Some(&set), Some("2026-12-28T00:00:25Z"));
        let leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(kept) = resolved
        else {
            panic!("independent observation was lost");
        };
        assert_eq!(
            kept.len(),
            1,
            "late capture must not overwrite a newer user write"
        );
        assert_eq!(kept[0].relation, ObservationRelation::New);
        let one = || {
            leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(vec![draft(
                "cand-1.1",
            )])
        };
        assert!(matches!(
            resolve_capture_candidates(one(), Some(&set), Some("2026-12-28T00:00:59Z")),
            leveler_mindspace::memory_engine::CaptureOutcomeDraft::Noop
        ));
        let leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(unverified) =
            resolve_capture_candidates(one(), Some(&set), None)
        else {
            panic!("unverified target was lost")
        };
        assert_eq!(unverified[0].relation, ObservationRelation::Unresolved);
        let resolved =
            resolve_capture_candidates(outcome, Some(&set), Some("2026-12-28T00:02:00Z"));
        let leveler_mindspace::memory_engine::CaptureOutcomeDraft::Observations(items) = resolved
        else {
            panic!("observations expected");
        };
        assert_eq!(
            items[0].existing_path.as_deref(),
            Some("06-Memory/Preferences/a.md")
        );
        assert_eq!(items[0].existing_node_hash.as_deref(), Some("hash-1"));
        assert_eq!(items[0].existing_fact_hash.as_deref(), Some("fact-hash"));
        assert!(
            items[1].existing_path.is_none(),
            "unknown ref must not resolve"
        );
        assert!(items[1].existing_node_hash.is_none());
        assert!(items[1].existing_fact_hash.is_none());
    }
}

#[cfg(test)]
mod relation_host_matrix_tests {
    use super::*;
    use crate::mindspace::observation::ParsedCaptureObservation;
    use leveler_mindspace::model::ObservationKind;

    fn obs(
        statement: &str,
        ordinal: usize,
        relation: ObservationRelation,
        path: Option<&str>,
        node_hash: Option<&str>,
    ) -> ParsedCaptureObservation {
        ParsedCaptureObservation {
            job_id: "job".into(),
            session_id: "s".into(),
            from_turn: 1,
            through_turn: (ordinal as u32) + 1,
            ordinal,
            observation_count: ordinal + 1,
            extraction_model: "m".into(),
            prompt_version: "v".into(),
            created_at: 0,
            observation_kind: ObservationKind::User,
            category: None,
            basis: None,
            topic_hint: None,
            keywords: Vec::new(),
            aliases: Vec::new(),
            statement: statement.into(),
            body: None,
            relation,
            existing_path: path.map(str::to_owned),
            existing_node_hash: node_hash.map(str::to_owned),
            existing_fact_hash: None,
            source_id: deterministic_id(
                "src",
                "matrix-test-source",
                format!("s-{ordinal}").as_bytes(),
            )
            .expect("source id"),
            observation_id: deterministic_id(
                "obs",
                "matrix-test-obs",
                format!("o-{ordinal}").as_bytes(),
            )
            .expect("observation id"),
            source_content_hash: format!("{:064x}", ordinal + 1),
        }
    }

    fn active_statements(
        config: &leveler_mindspace::MindSpaceConfig,
        space_id: &str,
    ) -> Vec<(String, String)> {
        let service = MindSpaceService::open_existing(config, Some(space_id)).unwrap();
        list_memory_nodes(&service, &[], None, None)
            .unwrap()
            .into_iter()
            .map(|memory| {
                (
                    memory.node.status.as_str().to_owned(),
                    memory.node.title.clone(),
                )
            })
            .collect()
    }

    /// 100 labeled pairs evaluated against the Host application contract:
    /// the model supplies the semantic relation label; the Host must apply it
    /// without any similarity heuristic, never merge distinct facts and never
    /// activate an unverified relation.
    #[test]
    fn hundred_labeled_pairs_host_relation_contract() {
        // (label, left statement, right statement)
        let mut pairs: Vec<(&str, String, String)> = Vec::new();
        let distinct: [(&str, &str, &str); 20] = [
            (
                "negation-zh",
                "用户喜欢使用 Rust。",
                "用户不喜欢使用 Rust。",
            ),
            (
                "negation-en",
                "User likes Rust.",
                "User does not like Rust.",
            ),
            (
                "residence-now-past",
                "用户目前住在长沙。",
                "用户以前住在长沙。",
            ),
            (
                "db-version",
                "项目使用 PostgreSQL 16。",
                "项目使用 PostgreSQL 17。",
            ),
            ("budget-1", "预算为 1000 元。", "预算为 10000 元。"),
            ("meeting-day", "周一上午九点开会。", "周二上午九点开会。"),
            ("owner-change", "张三负责开发。", "李四负责开发。"),
            (
                "scope-change",
                "我希望使用英文回答。",
                "这个项目希望使用英文回答。",
            ),
            ("unit-change", "距离是 5 公里。", "距离是 5 英里。"),
            ("time-change", "会议在上午举行。", "会议在下午举行。"),
            (
                "person-relation",
                "Alice reports to Bob.",
                "Alice reports to Carol.",
            ),
            (
                "language-same-fact",
                "用户偏好中文回答。",
                "The user prefers replies in Chinese.",
            ),
            (
                "condition",
                "仅在本地环境启用缓存。",
                "在生产环境启用缓存。",
            ),
            ("threshold", "只有当测试失败时才重试。", "始终重试。"),
            (
                "project-vs-user",
                "项目要求使用 Rust。",
                "用户个人偏好使用 Rust。",
            ),
            ("model-preference", "用户偏好模型 A。", "用户偏好模型 B。"),
            ("location-work", "办公室在上海。", "办公室在北京。"),
            (
                "date-deadline",
                "交付日期是 12 月 1 日。",
                "交付日期是 12 月 2 日。",
            ),
            (
                "negated-permission",
                "允许自动执行测试。",
                "不允许自动执行测试。",
            ),
            (
                "different-subject",
                "客户希望使用英文。",
                "团队希望使用英文。",
            ),
        ];
        for (label, a, b) in distinct {
            pairs.push((label, a.to_owned(), b.to_owned()));
        }
        let duplicate: [(&str, &str, &str); 20] = [
            ("punct-zh", "用户偏好中文回答。", "用户偏好中文回答"),
            (
                "space-en",
                "User prefers dark mode.",
                "  User prefers dark mode  ",
            ),
            ("case-en", "User prefers Rust.", "user prefers rust."),
            (
                "case-zh-dup",
                "项目使用 SQLite 存储。",
                "项目使用 SQLite 存储。",
            ),
            ("punct-en", "Budget is 1000 yuan.", "Budget is 1000 yuan!"),
            (
                "cross-language-1",
                "用户住在长沙。",
                "The user lives in Changsha.",
            ),
            (
                "cross-language-2",
                "用户偏好英文回答。",
                "User prefers English replies.",
            ),
            (
                "rewording-1",
                "用户是后端工程师。",
                "用户是一名后端工程师。",
            ),
            ("rewording-2", "部署在 macOS 上。", "运行环境是 macOS。"),
            ("rewording-3", "项目采用 Rust。", "本项目用 Rust 编写。"),
            ("rewording-4", "用户使用深色模式。", "用户更喜欢暗色主题。"),
            ("rewording-5", "每天上午九点开会。", "例会时间是每天 9:00。"),
            ("rewording-6", "预算上限为一万元。", "预算不超过 10000 元。"),
            ("rewording-7", "负责人是张三。", "张三负责这个项目。"),
            ("rewording-8", "用户不喜欢咖啡。", "用户讨厌咖啡。"),
            ("rewording-9", "默认回复用英文。", "默认情况下用英文回复。"),
            (
                "rewording-10",
                "项目禁止自动提交。",
                "自动提交在项目中不被允许。",
            ),
            (
                "punctuation-fullwidth",
                "用户偏好中文回答。",
                "用户偏好中文回答！",
            ),
            (
                "whitespace-run",
                "Project  uses   SQLite.",
                "Project uses SQLite.",
            ),
            ("same-truth-rephrased", "用户住在上海。", "用户的家在上海。"),
        ];
        for (label, a, b) in duplicate {
            pairs.push((label, a.to_owned(), b.to_owned()));
        }
        let supersede: [(&str, &str, &str); 15] = [
            ("city-move", "用户住在长沙。", "用户搬到上海了。"),
            ("budget-update", "预算为 1000 元。", "预算调整为 10000 元。"),
            (
                "version-upgrade",
                "项目使用 PostgreSQL 16。",
                "项目升级到 PostgreSQL 17。",
            ),
            (
                "meeting-moved",
                "周一上午九点开会。",
                "会议改到周二上午九点。",
            ),
            ("owner-change", "张三负责开发。", "现在由李四负责开发。"),
            ("language-pref", "我希望使用中文回答。", "我改用英文回答。"),
            ("dark-to-light", "用户使用深色模式。", "用户改用浅色模式。"),
            ("city-past", "用户以前住在长沙。", "用户现在住在长沙。"),
            ("budget-unit", "预算为 1000 元。", "预算改为 1000 美元。"),
            ("team-lead", "团队负责人是张三。", "团队负责人换成李四。"),
            ("deploy-env", "部署在 macOS 上。", "部署迁移到 Linux。"),
            ("db-name", "项目使用 SQLite。", "项目改用 PostgreSQL。"),
            ("reply-language", "默认用中文回复。", "默认改成英文回复。"),
            (
                "deadline",
                "交付日期是 12 月 1 日。",
                "交付日期推迟到 12 月 15 日。",
            ),
            ("permission", "允许自动执行测试。", "现在禁止自动执行测试。"),
        ];
        for (label, a, b) in supersede {
            pairs.push((label, a.to_owned(), b.to_owned()));
        }
        let conflict: [(&str, &str, &str); 15] = [
            ("city-conflict", "用户住在长沙。", "用户住在上海。"),
            ("budget-conflict", "预算为 1000 元。", "预算为 5000 元。"),
            (
                "db-conflict",
                "项目使用 PostgreSQL 16。",
                "项目使用 MySQL 8。",
            ),
            (
                "meeting-conflict",
                "周一上午九点开会。",
                "周三下午三点开会。",
            ),
            ("owner-conflict", "张三负责开发。", "王五负责开发。"),
            (
                "language-conflict",
                "用户希望使用中文回答。",
                "用户希望使用英文回答。",
            ),
            ("theme-conflict", "用户使用深色模式。", "用户使用浅色模式。"),
            (
                "deploy-conflict",
                "部署在 macOS 上。",
                "部署在 Windows 上。",
            ),
            ("lead-conflict", "团队负责人是张三。", "团队负责人是赵六。"),
            (
                "deadline-conflict",
                "交付日期是 12 月 1 日。",
                "交付日期是 11 月 20 日。",
            ),
            (
                "permission-conflict",
                "允许自动执行测试。",
                "完全禁止自动执行测试。",
            ),
            ("location-work-conflict", "办公室在上海。", "办公室在深圳。"),
            ("plan-conflict", "项目采用月度迭代。", "项目采用每周迭代。"),
            (
                "cost-conflict",
                "每月云成本上限为 1000 元。",
                "每月云成本上限为 8000 元。",
            ),
            ("call-conflict", "周三下午开评审会。", "周四上午开评审会。"),
        ];
        for (label, a, b) in conflict {
            pairs.push((label, a.to_owned(), b.to_owned()));
        }
        let unresolved: [(&str, &str, &str); 15] = [
            ("unknown-ref", "用户住在长沙。", "用户住在上海。"),
            ("wrong-path", "预算为 1000 元。", "预算为 2000 元。"),
            ("cross-scope", "部署在 macOS 上。", "部署在 Linux 上。"),
            ("missing-note", "团队负责人是张三。", "团队负责人是李四。"),
            ("stale-hash", "用户使用深色模式。", "用户使用浅色模式。"),
            (
                "deleted-target",
                "交付日期是 12 月 1 日。",
                "交付日期是 12 月 9 日。",
            ),
            ("renamed-note", "项目使用 SQLite。", "项目使用 PostgreSQL。"),
            ("edited-note", "默认用中文回复。", "默认用英文回复。"),
            ("foreign-bot", "用户希望中文回答。", "用户希望英文回答。"),
            (
                "project-leak",
                "项目预算为 1000 元。",
                "项目预算为 2000 元。",
            ),
            ("bad-hash", "会议在周一。", "会议在周二。"),
            ("bad-fact", "用户喜欢茶。", "用户喜欢咖啡。"),
            ("out-of-vault", "/etc/passwd", "用户喜欢咖啡。"),
            ("traversal", "../../outside.md", "用户喜欢咖啡。"),
            ("empty-ref", "用户使用 Rust。", "用户使用 Go。"),
        ];
        for (label, a, b) in unresolved {
            pairs.push((label, a.to_owned(), b.to_owned()));
        }
        // The remaining 15: unknown/missing relation values must stay pending.
        let unknown_relation: [(&str, &str, &str); 15] = [
            ("unknown-value-update", "用户住在长沙。", "用户住在上海。"),
            ("unknown-value-merge", "用户使用 Rust。", "用户使用 Go。"),
            (
                "unknown-value-link",
                "项目使用 SQLite。",
                "项目使用 PostgreSQL。",
            ),
            (
                "unknown-value-replace",
                "预算为 1000 元。",
                "预算为 2000 元。",
            ),
            (
                "unknown-value-contradict",
                "部署在 macOS 上。",
                "部署在 Linux 上。",
            ),
            (
                "unknown-value-override",
                "默认用中文回答。",
                "默认用英文回答。",
            ),
            ("unknown-value-edit", "会议在周一。", "会议在周二。"),
            ("unknown-value-fix", "负责人是张三。", "负责人是李四。"),
            ("unknown-value-delete", "允许测试。", "禁止测试。"),
            ("unknown-value-move", "办公室在上海。", "办公室在北京。"),
            ("unknown-value-rename", "用户喜欢茶。", "用户喜欢咖啡。"),
            ("unknown-value-keep", "项目按月迭代。", "项目按周迭代。"),
            (
                "unknown-value-clear",
                "用户偏好深色模式。",
                "用户偏好浅色模式。",
            ),
            (
                "unknown-value-switch",
                "回复语言是中文。",
                "回复语言是英文。",
            ),
            (
                "unknown-value-compare",
                "交付日期是 12 月 1 日。",
                "交付日期是 12 月 8 日。",
            ),
        ];
        for (label, a, b) in unknown_relation {
            pairs.push((label, a.to_owned(), b.to_owned()));
        }
        assert_eq!(pairs.len(), 100, "matrix must contain 100 labeled pairs");

        let now = "2026-12-31T00:00:00Z";
        for (index, (label, left, right)) in pairs.into_iter().enumerate() {
            let root = tempfile::tempdir().unwrap();
            let config = leveler_mindspace::MindSpaceConfig::for_paths(
                root.path().join("vault"),
                root.path().join("state"),
            );
            let space = leveler_mindspace::init_space(
                &config,
                "Matrix",
                leveler_mindspace::SpaceKind::Personal,
            )
            .unwrap();
            let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
            let context = MemorySessionContext::default();
            let first = obs(&left, index * 2, ObservationRelation::New, None, None);
            materialize_one_observation(&service, &first, &context, now)
                .unwrap_or_else(|error| panic!("{label}: left materialize failed: {error}"));
            // Find the created node by its title (the statement).
            let created = list_memory_nodes(&service, &[], Some(&[NodeStatus::Active]), None)
                .unwrap()
                .into_iter()
                .find(|memory| memory.node.title == left.trim())
                .map(|memory| memory.node)
                .unwrap_or_else(|| panic!("{label}: left note missing"));
            let created_path = created.path.clone();
            let created_hash = created.content_hash.clone();
            let second_relation = match label {
                l if l.starts_with("unknown-value") => {
                    ObservationRelation::parse("update").unwrap()
                }
                l if unresolved.iter().any(|(n, _, _)| *n == l) => {
                    let target = match l {
                        "unknown-ref" | "empty-ref" => None,
                        "stale-hash" | "edited-note" => {
                            Some((created_path.clone(), "stale-hash".to_owned()))
                        }
                        "cross-scope" | "foreign-bot" | "project-leak" => {
                            Some((created_path.clone(), format!("{created_hash}-scope")))
                        }
                        "out-of-vault" => Some(("/etc/passwd".to_owned(), created_hash.clone())),
                        "traversal" => Some(("../../outside.md".to_owned(), created_hash.clone())),
                        _ => Some((
                            "06-Memory/Projects/other/Preferences/missing.md".to_owned(),
                            created_hash.clone(),
                        )),
                    };
                    let (path, hash) = target
                        .map(|(p, h)| (Some(p), Some(h)))
                        .unwrap_or((None, None));
                    materialize_one_observation(
                        &service,
                        &obs(
                            &right,
                            index * 2 + 1,
                            ObservationRelation::Supersedes,
                            path.as_deref(),
                            hash.as_deref(),
                        ),
                        &context,
                        now,
                    )
                    .unwrap_or_else(|error| {
                        panic!("{label}: unresolved materialize failed: {error}")
                    });
                    let all = active_statements(&config, &space.space_id);
                    let left_status = all
                        .iter()
                        .find(|(_, title)| title == left.trim())
                        .map(|(status, _)| status.as_str())
                        .unwrap_or("");
                    assert_eq!(
                        left_status, "active",
                        "{label}: existing fact must stay active: {all:?}"
                    );
                    let right_status = all
                        .iter()
                        .find(|(_, title)| title == right.trim())
                        .map(|(status, _)| status.as_str())
                        .expect("observation preserved");
                    assert_eq!(
                        right_status, "draft",
                        "{label}: unverified relation must stay pending: {all:?}"
                    );
                    continue;
                }
                l if duplicate.iter().any(|(n, _, _)| *n == l) => ObservationRelation::Duplicate,
                l if supersede.iter().any(|(n, _, _)| *n == l) => ObservationRelation::Supersedes,
                l if conflict.iter().any(|(n, _, _)| *n == l) => ObservationRelation::Conflict,
                _ => ObservationRelation::New,
            };
            let (path, hash) = match second_relation {
                ObservationRelation::Duplicate | ObservationRelation::Supersedes => {
                    (Some(created_path.as_str()), Some(created_hash.as_str()))
                }
                _ => (None, None),
            };
            materialize_one_observation(
                &service,
                &obs(&right, index * 2 + 1, second_relation, path, hash),
                &context,
                now,
            )
            .unwrap_or_else(|error| panic!("{label}: right materialize failed: {error}"));
            let nodes = list_memory_nodes(&service, &[], None, None).unwrap();
            let status_of = |text: &str| {
                nodes
                    .iter()
                    .find(|memory| memory.node.title == text.trim())
                    .map(|memory| memory.node.status)
            };
            let left_status = status_of(&left).unwrap_or_else(|| panic!("{label}: left missing"));
            let right_status = status_of(&right);
            if label.starts_with("unknown-value") {
                assert_eq!(left_status, NodeStatus::Active, "{label}");
                assert_eq!(
                    right_status,
                    Some(NodeStatus::Draft),
                    "{label}: unknown relation pending"
                );
            } else if duplicate.iter().any(|(n, _, _)| *n == label) {
                assert_eq!(
                    left_status,
                    NodeStatus::Active,
                    "{label}: duplicate skipped"
                );
                assert_eq!(
                    nodes.len(),
                    1,
                    "{label}: duplicate must not create a note: {nodes:?}"
                );
            } else if supersede.iter().any(|(n, _, _)| *n == label) {
                assert_eq!(left_status, NodeStatus::Superseded, "{label}");
                assert_eq!(right_status, Some(NodeStatus::Active), "{label}");
            } else if conflict.iter().any(|(n, _, _)| *n == label) {
                assert_eq!(left_status, NodeStatus::Active, "{label}");
                assert_eq!(right_status, Some(NodeStatus::Draft), "{label}");
            } else {
                assert_eq!(
                    left_status,
                    NodeStatus::Active,
                    "{label}: distinct fact kept"
                );
                assert_eq!(
                    right_status,
                    Some(NodeStatus::Active),
                    "{label}: distinct fact kept"
                );
            }
        }
    }
}
