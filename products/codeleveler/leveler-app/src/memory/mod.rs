//! Cross-session memory runtime for the composition root.
//!
//! This module owns the process-side lifecycle of memory: it resolves the
//! store from the global home, builds the turn-stable prompt index, routes
//! ordinary file tools through the access policy, and runs the automatic
//! Capture and Dream workers. The durable semantics (ranges, claims, leases,
//! consolidation, maintenance) stay in `leveler-memory`; this layer only
//! decides when a session asks it to act.
//!
//! Memory is active by default; `[memory].rollout = "off"` opts out. The
//! automatic pipeline creates nothing and opens no database while the rollout
//! is `off`, so an opted-out installation pays no cost and creates no store.
//! The one exception is a user's explicit `/remember`: it writes the requested
//! note so it survives a later re-enable.

pub(crate) mod capture;
mod status;
pub(crate) mod tools;
mod transcript;
mod ui;
pub use ui::MemoryReadFailure;
pub mod workspace;

/// The one explanation every surface gives when automatic workspace memory is
/// asked for in a temporary working directory.
///
/// The storage layer deliberately gives such a workspace no scope: temporary
/// directories never accumulate durable memory. Capture, retention and Dream
/// all target the workspace scope, so refusing them here is the authority; a
/// command surface only relays this fact.
pub(crate) const WORKSPACE_EPHEMERAL_MESSAGE: &str = "Workspace memory is unavailable for a temporary working directory; nothing is captured or consolidated here.";

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use leveler_mindspace::memory_engine::MemoryStorage;
use leveler_mindspace::memory_engine::config::{MemoryConfig, MemoryRollout};
use leveler_tools::MemoryAccessResource;

use crate::config_manager::ConfigManager;

pub use crate::mindspace::memory::{MemoryListEntry, MemorySearchHit};
pub use crate::mindspace::memory_migrate::{
    LegacyMigrationPreview, LegacyMigrationResult, LegacyMigrationRollback,
};
pub use status::{MemoryActivity, MemoryActivityKind};

/// Per-process memory owner.
///
/// Cheap to clone: every clone shares the same access policy, worker slots,
/// activity and index cache, so a background worker and the foreground turn
/// observe one memory state.
#[derive(Clone)]
pub struct MemoryRuntime {
    /// Memory store root (`<LevelerHome>/memory`). Legacy/compatibility only:
    /// the active long-term memory authority is the bound MindSpace Vault.
    root: PathBuf,
    /// The workspace this process serves, or the no-workspace namespace.
    workspace: PathBuf,
    home_root: PathBuf,
    database_path: PathBuf,
    /// The composition root's MindSpace runtime (or a lazily constructed one
    /// for standalone consumers such as the CLI).
    mindspace: Arc<std::sync::OnceLock<crate::mindspace::MindSpaceRuntime>>,
    storage: MemoryStorage,
    config: Arc<ConfigManager>,
    /// Sessions whose capture worker is currently running.
    capture_workers: Arc<Mutex<HashMap<String, tokio_util::sync::CancellationToken>>>,
    /// Content-free activity for the UI, keyed by session scope.
    activity: Arc<Mutex<HashMap<String, MemoryActivity>>>,
    /// Last manifest text handed to each session's prompt, so a turn that
    /// changes nothing sends byte-identical context.
    index_cache: Arc<Mutex<HashMap<String, Arc<str>>>>,
    /// Sessions the memory page paused. The configured rollout stays the
    /// authority for whether memory may run at all; this only suppresses it
    /// for one session and never promotes an `off` configuration.
    paused_sessions: Arc<Mutex<HashSet<String>>>,
    /// When this process started. A turn that finished earlier has no capture
    /// decision from this process, so it is not backfilled.
    process_started: leveler_core::Timestamp,
    /// Per-session capture trigger state: when the latest settled turn was
    /// enqueued (quiet-window boundary) and a generation counter so a running
    /// worker sees new activity without polling the database.
    capture_trigger: Arc<Mutex<HashMap<String, CaptureTriggerState>>>,
    /// Consecutive automatic captures that produced no observation, per
    /// session. Empty batches stretch the quiet/max-delay boundary (bounded)
    /// so low-value conversation does not degrade into one model request per
    /// turn when messages arrive slower than the quiet window.
    capture_backoff: Arc<Mutex<HashMap<String, u32>>>,
    /// Per-session explicit flush wake/result handshake: `/flush` asks a
    /// worker that is only waiting for its automatic boundary to drain now and
    /// returns that worker's real outcome instead of reporting busy.
    capture_flush: Arc<Mutex<HashMap<String, CaptureFlushSlot>>>,
}

/// Trigger bookkeeping for one session's automatic capture queue.
#[derive(Debug, Clone)]
pub(crate) struct CaptureTriggerState {
    /// Incremented on every settled eligible turn.
    pub(crate) generation: u64,
    /// Monotonic instant of the latest settled eligible turn.
    pub(crate) last_activity: tokio::time::Instant,
}

/// Explicit `/flush` handshake with a running capture worker.
pub(crate) struct CaptureFlushSlot {
    pub(crate) requested: bool,
    pub(crate) outcome: Option<crate::memory::capture::FlushOutcome>,
    pub(crate) notify: Arc<tokio::sync::Notify>,
}

impl MemoryRuntime {
    /// Build the runtime for one application workspace.
    ///
    /// No I/O happens here: the layout is resolved, directories are created
    /// only when a memory capability is first used.
    pub fn new(layout: &leveler_project::Layout, config: Arc<ConfigManager>) -> Self {
        let home = layout.home();
        let workspace = layout
            .primary_workspace()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.no_workspace_state_dir());
        let root = home.memory_dir();
        let home_root = home.root().to_path_buf();
        let database_path = layout.database_path();
        let storage = crate::memory::workspace::for_workspace(&workspace, &root);
        Self {
            root,
            workspace,
            home_root,
            database_path,
            mindspace: Arc::new(std::sync::OnceLock::new()),
            storage,
            config,
            capture_workers: Arc::new(Mutex::new(HashMap::new())),
            activity: Arc::new(Mutex::new(HashMap::new())),
            index_cache: Arc::new(Mutex::new(HashMap::new())),
            paused_sessions: Arc::new(Mutex::new(HashSet::new())),
            process_started: leveler_core::now(),
            capture_trigger: Arc::new(Mutex::new(HashMap::new())),
            capture_backoff: Arc::new(Mutex::new(HashMap::new())),
            capture_flush: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Attach the composition root's MindSpace runtime (shared worker slots
    /// and binding state) to this memory facade.
    pub(crate) fn attach_mindspace(&self, mindspace: crate::mindspace::MindSpaceRuntime) {
        let _ = self.mindspace.set(mindspace);
    }

    /// A clone that does not share the MindSpace attachment, used to build a
    /// MindSpace runtime that holds this memory facade without an Arc cycle.
    pub(crate) fn detached_clone(&self) -> Self {
        let mut clone = self.clone();
        clone.mindspace = Arc::new(std::sync::OnceLock::new());
        clone
    }

    pub(crate) fn mindspace_runtime(&self) -> crate::mindspace::MindSpaceRuntime {
        self.mindspace
            .get_or_init(|| {
                crate::mindspace::MindSpaceRuntime::from_parts(
                    self.home_root.clone(),
                    self.workspace.clone(),
                    self.database_path.clone(),
                    self.config.clone(),
                    self.detached_clone(),
                )
            })
            .clone()
    }

    /// Quiet/max-delay multiplier for this session's next automatic capture:
    /// 1 after a productive capture, doubling up to 8 across consecutive
    /// empty captures. Explicit `/flush` and recovery bypass this wait.
    pub(crate) fn capture_backoff_factor(&self, session_scope: &str) -> u32 {
        let empty = self
            .capture_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_scope)
            .copied()
            .unwrap_or(0);
        (1u32 << (2 * empty.min(crate::memory::capture::CAPTURE_BACKOFF_MAX_STEPS)))
            .min(crate::memory::capture::CAPTURE_BACKOFF_MAX_FACTOR)
    }

    /// Record whether one automatic capture produced observations. Productive
    /// learning resets the adaptive window; an empty result narrows future
    /// automatic attempts without dropping any queued turn.
    pub(crate) fn note_capture_learning_outcome(&self, session_scope: &str, produced: bool) {
        let mut backoff = self
            .capture_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if produced {
            backoff.remove(session_scope);
        } else {
            let step = backoff.entry(session_scope.to_owned()).or_insert(0);
            *step = (*step + 1).min(crate::memory::capture::CAPTURE_BACKOFF_MAX_STEPS);
        }
    }

    /// Record that a settled eligible turn entered this session's capture
    /// queue. A running capture worker resets its quiet boundary and may keep
    /// accumulating turns until the batch boundary.
    pub(crate) fn note_capture_activity(&self, session_scope: &str) {
        let mut state = self
            .capture_trigger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.len() >= 256 && !state.contains_key(session_scope) {
            state.clear();
        }
        let entry = state
            .entry(session_scope.to_owned())
            .or_insert_with(|| CaptureTriggerState {
                generation: 0,
                last_activity: tokio::time::Instant::now(),
            });
        entry.generation = entry.generation.wrapping_add(1);
        entry.last_activity = tokio::time::Instant::now();
    }

    /// Ask a running capture worker to skip its automatic boundary wait and
    /// drain now. Returns the notification fired when the worker reports its
    /// outcome.
    pub(crate) fn request_capture_flush(&self, session_scope: &str) -> Arc<tokio::sync::Notify> {
        let mut state = self
            .capture_flush
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = state
            .entry(session_scope.to_owned())
            .or_insert_with(|| CaptureFlushSlot {
                requested: false,
                outcome: None,
                notify: Arc::new(tokio::sync::Notify::new()),
            });
        slot.requested = true;
        slot.outcome = None;
        slot.notify.clone()
    }

    /// Whether an explicit flush is waiting for the running worker.
    pub(crate) fn capture_flush_requested(&self, session_scope: &str) -> bool {
        self.capture_flush
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_scope)
            .is_some_and(|slot| slot.requested)
    }

    /// Clear a flush request when this caller took the worker slot directly.
    pub(crate) fn clear_capture_flush_request(&self, session_scope: &str) {
        if let Some(slot) = self
            .capture_flush
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_scope)
        {
            slot.requested = false;
            slot.outcome = None;
        }
    }

    /// Publish the running worker's outcome to the waiting `/flush`.
    pub(crate) fn complete_capture_flush(
        &self,
        session_scope: &str,
        outcome: crate::memory::capture::FlushOutcome,
    ) {
        if let Some(slot) = self
            .capture_flush
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_scope)
            && slot.requested
        {
            slot.requested = false;
            slot.outcome = Some(outcome);
            slot.notify.notify_waiters();
        }
    }

    /// Take a published flush outcome, if any.
    pub(crate) fn take_capture_flush_outcome(
        &self,
        session_scope: &str,
    ) -> Option<crate::memory::capture::FlushOutcome> {
        self.capture_flush
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_scope)
            .and_then(|slot| slot.outcome.take())
    }

    /// Whether a capture worker currently owns the session's slot.
    pub(crate) fn capture_worker_running(&self, session_scope: &str) -> bool {
        self.capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_scope)
    }

    /// Latest capture trigger state for a session. A session with no recorded
    /// activity in this process (for example recovery after restart) is
    /// already past any quiet boundary.
    pub(crate) fn capture_trigger_state(&self, session_scope: &str) -> CaptureTriggerState {
        let state = self
            .capture_trigger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .get(session_scope)
            .cloned()
            .unwrap_or(CaptureTriggerState {
                generation: 0,
                last_activity: tokio::time::Instant::now()
                    - crate::memory::capture::CAPTURE_COALESCE_WINDOW,
            })
    }

    /// The memory configuration of the current generation.
    pub fn config(&self) -> MemoryConfig {
        self.config.snapshot().loaded.memory
    }

    /// The configuration this session's turns obey after the page toggle.
    ///
    /// A pause only narrows the rollout to `off`; it never widens what the
    /// configuration permits. `None` is the process-level view used by
    /// surfaces that are not acting for one session.
    pub fn config_for(&self, session_scope: Option<&str>) -> MemoryConfig {
        let mut config = self.config();
        if let Some(scope) = session_scope
            && self
                .paused_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(scope)
        {
            config.rollout = MemoryRollout::Off;
        }
        config
    }

    /// Pause or resume memory for one session.
    ///
    /// The configured rollout remains the authority: an `off` configuration
    /// is refused rather than silently promoted by a UI toggle. A pause takes
    /// effect on the next turn and on the capture worker's next claim; a
    /// request already in flight is allowed to settle.
    pub fn set_session_enabled(
        &self,
        session_id: &leveler_core::SessionId,
        enabled: bool,
    ) -> Result<MemoryConfig, String> {
        let configured = self.config();
        if enabled && configured.rollout == MemoryRollout::Off {
            return Err(
                "Memory is disabled by configuration (`[memory].rollout = \"off\"`). Set \
                 rollout = \"active\" in config.toml to enable it."
                    .to_owned(),
            );
        }
        let mut paused = self
            .paused_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if enabled {
            paused.remove(session_id.as_str());
        } else {
            paused.insert(session_id.as_str().to_owned());
        }
        drop(paused);
        Ok(self.config_for(Some(session_id.as_str())))
    }

    /// The explicitly configured memory route, if the user set one.
    pub fn model_override(&self) -> Option<leveler_model::ModelRef> {
        self.config
            .snapshot()
            .loaded
            .memory_model
            .as_deref()
            .and_then(leveler_model::ModelRef::parse)
    }

    /// Store root (`<LevelerHome>/memory`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The workspace the runtime serves (the no-workspace namespace when the
    /// process has no repository).
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    pub fn is_workspace_ephemeral(&self) -> bool {
        self.storage.is_ephemeral()
    }

    /// Initialize both scopes. Idempotent and cheap after the first call.
    pub fn ensure_initialized(&self) -> Result<(), String> {
        self.storage
            .ensure_initialized()
            .map_err(|error| error.to_string())
    }

    /// Legacy Memory file-tool policy. MSM: the Vault is write-protected by
    /// the MindSpace policy and there is no active legacy memory root, so no
    /// Memory-owned file policy is installed for model tools.
    pub async fn access_resource(
        &self,
        _session_scope: Option<&str>,
    ) -> Option<MemoryAccessResource> {
        None
    }

    /// The memory index sections for this turn's prompt: the stable core
    /// memory block (cached leading prefix). Under MSM the only memory context
    /// is the MindSpace core memory block plus the unified recall brief; no
    /// legacy pending-observation section exists.
    pub async fn prompt_index(&self, session_scope: Option<&str>) -> Option<PromptIndexes> {
        let config = self.config_for(session_scope);
        if !config.can_expose_memory() {
            return None;
        }
        let mindspace = self.mindspace_runtime();
        mindspace.core_memory_block(session_scope).await
    }

    /// Whether a review may read memory for this session.
    ///
    /// The configured (or per-session paused) rollout is the authority; a
    /// review never promotes memory that the user turned off.
    pub fn review_memory_enabled(&self, session_scope: Option<&str>) -> bool {
        self.config_for(session_scope).can_expose_memory()
    }

    /// Bounded recall over the unified MindSpace memory + knowledge for the
    /// read-only reviewer `memory_search` tool.
    pub async fn review_recall(
        &self,
        session_scope: Option<&str>,
        query: &str,
        budget: leveler_mindspace::memory_engine::recall::RecallBudget,
    ) -> Result<Vec<leveler_mindspace::memory_engine::recall::RecallHit>, String> {
        if !self.review_memory_enabled(session_scope) {
            return Err("memory is disabled by configuration or paused for this session".into());
        }
        let mindspace = self.mindspace_runtime();
        mindspace
            .review_memory_recall(session_scope, query, budget)
            .await
    }

    /// Drop a session's cached index and activity after it is deleted.
    pub fn forget_session(&self, session_scope: &str) {
        self.index_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_scope);
        self.paused_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_scope);
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_scope);
    }

    pub(crate) fn record_activity(&self, session_scope: &str, update: MemoryActivity) {
        let mut activity = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = activity.entry(session_scope.to_string()).or_default();
        entry.merge(update);
    }

    pub fn activity(&self, session_scope: &str) -> MemoryActivity {
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_scope)
            .cloned()
            .unwrap_or_default()
    }

    /// Atomically reserve a session's single capture worker slot.
    ///
    /// Returns the worker's cancellation token, or `None` when a worker is
    /// already running. The check and the insert share one lock so two turns
    /// finishing together cannot both start a worker.
    pub(crate) fn try_begin_capture_worker(
        &self,
        session_scope: &str,
    ) -> Option<tokio_util::sync::CancellationToken> {
        let mut workers = self
            .capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if workers.contains_key(session_scope) {
            return None;
        }
        let token = tokio_util::sync::CancellationToken::new();
        workers.insert(session_scope.to_string(), token.clone());
        Some(token)
    }

    pub(crate) fn finish_capture_worker(&self, session_scope: &str) {
        self.capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_scope);
    }

    /// Ask every background worker to stop. The slot stays occupied until that
    /// worker releases its own lease and leaves, so a second worker cannot
    /// claim the same job while the first is still winding down.
    pub fn cancel_workers(&self) {
        let workers = self
            .capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for token in workers.values() {
            token.cancel();
        }
        drop(workers);
    }

    /// Cancel workers and wait until they drop the slots they own.
    ///
    /// A normal quit calls this before `process::exit`. Exit skips `Drop`, so
    /// without the wait a capture lease stays `running` until it expires.
    /// The wait does not steal another process's lease and does not shorten
    /// the lease of a worker that never observes the cancel. Five seconds is
    /// enough for the in-flight claim to release; a model call is dropped by
    /// the cancellation token rather than run to completion.
    pub async fn shutdown_workers(&self) {
        const SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
        self.cancel_workers();
        let deadline = tokio::time::Instant::now() + SHUTDOWN_WAIT;
        loop {
            let captures_left = self
                .capture_workers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len();
            if captures_left == 0 {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    captures_left,
                    "memory workers did not release their leases before shutdown"
                );
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// Persist a user-authored `/remember` note in the global scope.
    pub async fn remember(&self, content: &str) -> Result<Option<PathBuf>, String> {
        self.remember_in_scope("global", content).await
    }

    /// Persist an explicit remember note in the named scope for the process
    /// context (no session identity: global or the process project).
    pub async fn remember_in_scope(
        &self,
        scope: &str,
        content: &str,
    ) -> Result<Option<PathBuf>, String> {
        self.remember_in_scope_for_session(None, scope, None, content, None)
            .await
    }

    /// Session-aware explicit remember: the unified MindSpace memory writer.
    /// Explicit remembers work even when automatic capture is paused or off;
    /// only `rollout = "off"` (or an explicitly disabled MindSpace) refuses.
    pub async fn remember_in_scope_for_session(
        &self,
        session_scope: Option<&str>,
        scope: &str,
        category: Option<&str>,
        content: &str,
        supersedes: Option<&str>,
    ) -> Result<Option<PathBuf>, String> {
        Ok(self
            .remember_outcome_in_scope_for_session(
                session_scope,
                scope,
                category,
                content,
                supersedes,
            )
            .await?
            .and_then(|outcome| outcome.node_id.map(|_| PathBuf::from(outcome.path))))
    }

    /// Session-aware explicit remember returning the Host's structured
    /// outcome (`applied`, `unchanged`, `existing`) so callers report the real
    /// persistence result instead of inferring success from tool prose.
    pub async fn remember_outcome_in_scope_for_session(
        &self,
        session_scope: Option<&str>,
        scope: &str,
        category: Option<&str>,
        content: &str,
        supersedes: Option<&str>,
    ) -> Result<Option<leveler_mindspace::memory::MemoryNoteOutcome>, String> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if self.config_for(session_scope).rollout == MemoryRollout::Off {
            return Err(
                "Memory is off in this configuration (`[memory].rollout = \"off\"`); nothing was saved."
                    .to_owned(),
            );
        }
        // Structured secret check before the Host write authority: never
        // classify a save failure by matching diagnostic text.
        if let Err(detection) = leveler_mindspace::secret::ensure_no_secret(trimmed) {
            let _ = detection;
            return Err(
                "Refused: the note contains a credential-shaped secret, so nothing was saved. \
                 Use the secret custody flow for credentials, or remove the value from the note."
                    .to_owned(),
            );
        }
        let mindspace = self.mindspace_runtime();
        let context = mindspace.memory_context(session_scope).await;
        match mindspace
            .remember_memory(&context, scope, category, trimmed, supersedes, true)
            .await
        {
            Ok(outcome) => Ok(Some(outcome).filter(|outcome| outcome.node_id.is_some())),
            Err(error) => Err(error),
        }
    }

    /// Forget every automatically learned note visible to this identity.
    /// User-authored notes are never touched.
    pub async fn forget_auto_learned_for_session(
        &self,
        session_scope: Option<&str>,
    ) -> Result<usize, String> {
        if self.config_for(session_scope).rollout == MemoryRollout::Off {
            return Err("Memory is off in this configuration; nothing was forgotten.".to_owned());
        }
        let mindspace = self.mindspace_runtime();
        let context = mindspace.memory_context(session_scope).await;
        mindspace.forget_auto_learned(&context).await
    }

    /// List unified memory notes visible to the session's identity/project.
    pub async fn memory_entries(
        &self,
        session: Option<&leveler_core::SessionId>,
    ) -> Result<Vec<MemoryListEntry>, String> {
        let mindspace = self.mindspace_runtime();
        let context = mindspace
            .memory_context(session.map(leveler_core::SessionId::as_str))
            .await;
        mindspace.memory_list(&context, None).await
    }

    /// Whether historical memory notes exist (used to decide whether the
    /// read-only history search tool needs to be exposed).
    pub async fn has_historical_memory(&self, session_scope: Option<&str>) -> bool {
        let mindspace = self.mindspace_runtime();
        let context = mindspace.memory_context(session_scope).await;
        mindspace.has_historical_memory(&context).await
    }

    /// Unified scoped recall search (memory + knowledge).
    pub async fn memory_search(
        &self,
        session: Option<&leveler_core::SessionId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemorySearchHit>, String> {
        self.memory_search_with_history(session, query, limit, false)
            .await
    }

    /// Scoped read-only memory search; `include_history` also returns
    /// superseded/archived/expired notes labelled with their status.
    pub async fn memory_search_with_history(
        &self,
        session: Option<&leveler_core::SessionId>,
        query: &str,
        limit: usize,
        include_history: bool,
    ) -> Result<Vec<MemorySearchHit>, String> {
        let mindspace = self.mindspace_runtime();
        let context = mindspace
            .memory_context(session.map(leveler_core::SessionId::as_str))
            .await;
        mindspace
            .search_memory(&context, query, limit, include_history)
            .await
    }

    /// Move a memory note through its lifecycle (`active`, `candidate`,
    /// `superseded`, `expired`, `archived`, `rejected`).
    pub async fn transition_memory_for_session(
        &self,
        session: Option<&leveler_core::SessionId>,
        reference: &str,
        state: &str,
    ) -> Result<leveler_mindspace::memory::MemoryNoteOutcome, String> {
        let status = parse_memory_state(state)?;
        let mindspace = self.mindspace_runtime();
        let context = mindspace
            .memory_context(session.map(leveler_core::SessionId::as_str))
            .await;
        let outcome = mindspace
            .transition_memory(&context, reference, status)
            .await?;
        Ok(outcome)
    }

    /// Replace a memory note's body (preserving MKP frontmatter and history).
    pub async fn update_memory_for_session(
        &self,
        session: Option<&leveler_core::SessionId>,
        reference: &str,
        content: &str,
    ) -> Result<leveler_mindspace::memory::MemoryNoteOutcome, String> {
        let mindspace = self.mindspace_runtime();
        let context = mindspace
            .memory_context(session.map(leveler_core::SessionId::as_str))
            .await;
        let actor = match &context.bot_id {
            Some(_) => context.write_actor(),
            None => leveler_mindspace::memory::MemoryActor::user(),
        };
        mindspace
            .update_memory_body(&context, reference, content, &actor)
            .await
    }

    /// Replace one fact line inside a memory topic note in place (same note
    /// identity, other facts and history preserved).
    pub async fn update_memory_fact_for_session(
        &self,
        session_scope: Option<&str>,
        reference: &str,
        old_fact: &str,
        new_fact: &str,
    ) -> Result<leveler_mindspace::memory::MemoryNoteOutcome, String> {
        if self.config_for(session_scope).rollout == MemoryRollout::Off {
            return Err(
                "Memory is off in this configuration (`[memory].rollout = \"off\"`); nothing was updated."
                    .to_owned(),
            );
        }
        let mindspace = self.mindspace_runtime();
        let (actor, path) = mindspace
            .manual_correction_target(session_scope, reference)
            .await?;
        mindspace
            .update_memory_fact(actor, &path, old_fact, new_fact)
            .await
    }

    /// Promote memory notes into a formal knowledge note (sources archived,
    /// provenance persisted as Markdown relations).
    pub async fn promote_memory_for_session(
        &self,
        session_scope: Option<&str>,
        references: &[String],
        directory: &str,
        title: &str,
        body: &str,
    ) -> Result<leveler_mindspace::promotion::KnowledgePromotionOutcome, String> {
        if self.config_for(session_scope).rollout == MemoryRollout::Off {
            return Err(
                "Memory is off in this configuration (`[memory].rollout = \"off\"`); nothing was promoted."
                    .to_owned(),
            );
        }
        let mindspace = self.mindspace_runtime();
        let context = mindspace.memory_context(session_scope).await;
        mindspace
            .promote_memory(&context, references, directory, title, body)
            .await
    }

    /// Rebuild the derived MindSpace index.
    pub async fn reindex_memory(&self) -> Result<String, String> {
        self.mindspace_runtime().reindex_memory().await
    }

    /// Run one manual incremental memory Dream pass (CLI).
    pub async fn dream_memory(&self) -> Result<(bool, String), String> {
        self.mindspace_runtime().dream_memory_cli().await
    }

    /// Current memory Dream control state (paused/running/cancel/last run).
    pub async fn dream_status(&self) -> Result<serde_json::Value, String> {
        self.mindspace_runtime().memory_dream_status().await
    }

    /// Pause memory Dream passes for the bound Space.
    pub async fn pause_dream(&self) -> Result<bool, String> {
        self.mindspace_runtime().pause_memory_dream().await
    }

    /// Resume memory Dream passes for the bound Space.
    pub async fn resume_dream(&self) -> Result<bool, String> {
        self.mindspace_runtime().resume_memory_dream().await
    }

    /// Cancel the currently running memory Dream pass.
    pub async fn cancel_dream(&self) -> Result<bool, String> {
        self.mindspace_runtime().cancel_memory_dream().await
    }

    /// Preview legacy `<home>/memory/` content for migration into Vault
    /// Markdown. Read-only: creates nothing and leaves legacy files untouched.
    pub async fn legacy_migration_preview(&self) -> Result<LegacyMigrationPreview, String> {
        self.mindspace_runtime().legacy_migration_preview().await
    }

    /// Apply the additive legacy migration idempotently.
    pub async fn apply_legacy_migration(&self) -> Result<LegacyMigrationResult, String> {
        self.mindspace_runtime().apply_legacy_migration().await
    }

    /// Roll back notes created by the last legacy migration.
    pub async fn rollback_legacy_migration(&self) -> Result<LegacyMigrationRollback, String> {
        self.mindspace_runtime().rollback_legacy_migration().await
    }

    /// Explicit remember for a Bot identity (no session): writes the Bot's
    /// private memory scope (`06-Memory/Bots/<bot-id>/`).
    pub async fn remember_for_bot(
        &self,
        bot_id: &str,
        content: &str,
    ) -> Result<Option<leveler_mindspace::memory::MemoryNoteOutcome>, String> {
        let content = content.trim();
        if content.is_empty() {
            return Ok(None);
        }
        if self.config().rollout == MemoryRollout::Off {
            return Err("Memory is off in this configuration; nothing was saved.".to_owned());
        }
        let mindspace = self.mindspace_runtime();
        let context = crate::mindspace::memory::MemorySessionContext {
            session_id: None,
            project_key: None,
            bot_id: Some(bot_id.to_owned()),
            project_ephemeral: false,
        };
        let outcome = mindspace
            .remember_memory(&context, "bot", None, content, None, true)
            .await?;
        Ok(if outcome.node_id.is_some() {
            Some(outcome)
        } else {
            None
        })
    }

    /// Session-aware explicit forget over unified memory (whole note or one
    /// fact line inside a topic note).
    pub async fn forget_for_session(
        &self,
        session_scope: Option<&str>,
        reference: &str,
        fact: Option<&str>,
    ) -> Result<String, String> {
        Ok(self
            .forget_outcome_for_session(session_scope, reference, fact)
            .await?
            .message)
    }

    /// Session-aware forget returning the Host's structured result: whether
    /// the note had already been forgotten and whether a single fact line was
    /// removed instead of the whole note.
    pub async fn forget_outcome_for_session(
        &self,
        session_scope: Option<&str>,
        reference: &str,
        fact: Option<&str>,
    ) -> Result<MemoryForgetReport, String> {
        self.forget_outcome_for_session_with_replacement(session_scope, reference, fact, None)
            .await
    }

    /// Forget one fact, optionally replacing its Markdown line with the
    /// surviving unrelated text when a single line carries several facts.
    pub async fn forget_outcome_for_session_with_replacement(
        &self,
        session_scope: Option<&str>,
        reference: &str,
        fact: Option<&str>,
        replacement: Option<&str>,
    ) -> Result<MemoryForgetReport, String> {
        if self.config_for(session_scope).rollout == MemoryRollout::Off {
            return Err(
                "Memory is off in this configuration; there is nothing to forget.".to_owned(),
            );
        }
        let mindspace = self.mindspace_runtime();
        let context = mindspace.memory_context(session_scope).await;
        if let Some(fact) = fact {
            let message = mindspace
                .forget_memory_fact(&context, reference, fact, replacement)
                .await?;
            return Ok(MemoryForgetReport {
                message,
                already_forgotten: false,
                reference: reference.to_owned(),
                fact_level: true,
            });
        }
        if replacement.is_some() {
            return Err(
                "replacement requires a single fact selector; omit it to forget the whole note"
                    .to_owned(),
            );
        }
        let (_node, outcome) = mindspace.forget_memory(&context, reference, None).await?;
        let message = if outcome.already_forgotten {
            "it had already been forgotten.".to_owned()
        } else {
            "the note was removed and suppressed from future recall.".to_owned()
        };
        Ok(MemoryForgetReport {
            message,
            already_forgotten: outcome.already_forgotten,
            reference: reference.to_owned(),
            fact_level: false,
        })
    }
}

/// Structured outcome of one forget operation.
pub struct MemoryForgetReport {
    pub message: String,
    pub already_forgotten: bool,
    pub reference: String,
    pub fact_level: bool,
}

/// The prompt memory context for one turn: the stable core memory block that
/// lives in the cached leading prefix. The unified recall brief travels
/// separately as trailing per-request context.
#[derive(Clone)]
pub struct PromptIndexes {
    pub(crate) stable: Arc<str>,
    pub(crate) pending: Option<Arc<str>>,
    /// Node ID and content hash of each fully rendered core note.
    pub(crate) complete: HashMap<String, String>,
}

fn parse_memory_state(state: &str) -> Result<leveler_mindspace::model::NodeStatus, String> {
    use leveler_mindspace::model::NodeStatus;
    match state.trim().to_ascii_lowercase().as_str() {
        "active" => Ok(NodeStatus::Active),
        "candidate" | "draft" => Ok(NodeStatus::Draft),
        "superseded" => Ok(NodeStatus::Superseded),
        "expired" => Ok(NodeStatus::Expired),
        "archived" => Ok(NodeStatus::Archived),
        "rejected" => Ok(NodeStatus::Rejected),
        other => Err(format!(
            "unknown memory state `{other}`; use active, candidate, superseded, expired, archived or rejected"
        )),
    }
}
