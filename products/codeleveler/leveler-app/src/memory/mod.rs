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

mod batch;
pub(crate) mod capture;
mod dream;
mod status;
pub(crate) mod tools;
mod transcript;
mod ui;
pub mod workspace;

pub(crate) use batch::run as run_batch_dream;
pub(crate) use dream::run_manual as run_manual_dream;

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

use leveler_memory::config::{MemoryConfig, MemoryRollout};
use leveler_memory::{
    ManifestBudget, MemoryAccessPolicy, MemoryAccessResource, MemoryScope, MemoryStorage,
    regenerate_scope_manifest,
};

use crate::config_manager::ConfigManager;

pub use status::{
    MemoryActivity, MemoryActivityKind, MemoryScopeSummary, MemoryStatus, SessionMemoryStatus,
};

/// One policy handle exposes both the host-facing resource for file tools and
/// the concrete policy the composition root uses for browser reads and forget.
#[derive(Clone)]
struct InstalledMemoryAccess {
    policy: Arc<MemoryAccessPolicy>,
    resource: MemoryAccessResource,
}

/// Per-process memory owner.
///
/// Cheap to clone: every clone shares the same access policy, worker slots,
/// activity and index cache, so a background worker and the foreground turn
/// observe one memory state.
#[derive(Clone)]
pub struct MemoryRuntime {
    /// Memory store root (`<LevelerHome>/memory`).
    root: PathBuf,
    /// The workspace this process serves, or the no-workspace namespace.
    workspace: PathBuf,
    storage: MemoryStorage,
    config: Arc<ConfigManager>,
    /// Lazily built after the scope directories exist. A policy caches read
    /// snapshots, so it must not be recreated per call.
    access: Arc<tokio::sync::Mutex<Option<InstalledMemoryAccess>>>,
    /// Sessions whose capture worker is currently running.
    capture_workers: Arc<Mutex<HashMap<String, tokio_util::sync::CancellationToken>>>,
    /// The automatic Dream worker, shared by the whole process: Dream is a
    /// scope-wide operation and two sessions must not plan it at once.
    dream_worker: Arc<tokio::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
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
        let storage = crate::memory::workspace::for_workspace(&workspace, &root);
        Self {
            root,
            workspace,
            storage,
            config,
            access: Arc::new(tokio::sync::Mutex::new(None)),
            capture_workers: Arc::new(Mutex::new(HashMap::new())),
            dream_worker: Arc::new(tokio::sync::Mutex::new(None)),
            activity: Arc::new(Mutex::new(HashMap::new())),
            index_cache: Arc::new(Mutex::new(HashMap::new())),
            paused_sessions: Arc::new(Mutex::new(HashSet::new())),
            process_started: leveler_core::now(),
            capture_trigger: Arc::new(Mutex::new(HashMap::new())),
            capture_flush: Arc::new(Mutex::new(HashMap::new())),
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

    /// The host access policy ordinary file tools route memory paths through.
    ///
    /// `None` means the pipeline is off for this session in the current
    /// generation. The policy is built only once; a config reload that turns
    /// memory off does not retroactively remove an already-built policy from a
    /// running process, but every turn composes its tool context from the
    /// current generation, so new turns stop receiving it.
    pub async fn access_resource(
        &self,
        session_scope: Option<&str>,
    ) -> Option<MemoryAccessResource> {
        self.load_access(session_scope)
            .await
            .map(|access| access.resource)
    }

    /// The concrete policy, for the composition root's own browser reads.
    pub(crate) async fn access_policy(&self) -> Option<Arc<MemoryAccessPolicy>> {
        self.load_access(None).await.map(|access| access.policy)
    }

    async fn load_access(&self, session_scope: Option<&str>) -> Option<InstalledMemoryAccess> {
        let config = self.config_for(session_scope);
        if !config.can_capture() && !config.can_expose_memory() {
            return None;
        }
        let mut slot = self.access.lock().await;
        if let Some(access) = slot.as_ref() {
            return Some(access.clone());
        }
        let storage = self.storage.clone();
        let built = tokio::task::spawn_blocking(move || {
            storage
                .ensure_initialized()
                .map_err(|error| error.to_string())?;
            MemoryAccessPolicy::new(storage.global_dir(), storage.workspace_dir())
                .map_err(|error| error.to_string())
        })
        .await;
        match built {
            Ok(Ok(policy)) => {
                let policy = Arc::new(policy);
                let access = InstalledMemoryAccess {
                    resource: MemoryAccessResource(policy.clone()),
                    policy,
                };
                *slot = Some(access.clone());
                Some(access)
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "memory access policy unavailable");
                None
            }
            Err(error) => {
                tracing::warn!(%error, "memory access policy task failed");
                None
            }
        }
    }

    /// The memory index sections for this turn's prompt: the stable topic
    /// index (cached leading prefix) and the pending observations (trailing
    /// request context).
    ///
    /// Rendered once per turn (the tool context is composed once per turn);
    /// the stable index is cached by session so a later turn whose topics did
    /// not change reuses the same bytes. `None` while the rollout does not
    /// expose memory.
    pub async fn prompt_index(&self, session_scope: Option<&str>) -> Option<PromptIndexes> {
        let config = self.config_for(session_scope);
        if !config.can_expose_memory() {
            return None;
        }
        let cache_key = session_scope.unwrap_or("__process__").to_string();
        let storage = self.storage.clone();
        let rendered = tokio::task::spawn_blocking(move || build_prompt_indexes(&storage, config))
            .await
            .ok()?
            .ok()?;
        let stable = {
            let mut cache = self
                .index_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(previous) = cache.get(&cache_key)
                && previous.as_ref() == rendered.stable.as_ref()
            {
                previous.clone()
            } else {
                cache.insert(cache_key, rendered.stable.clone());
                rendered.stable
            }
        };
        Some(PromptIndexes {
            stable,
            pending: rendered.pending,
        })
    }

    /// Make the current memory visible at once (rollout promotion, `/dream`).
    pub async fn promote_hidden_observations(&self) -> Result<u64, String> {
        if !self.config().can_expose_memory() {
            return Ok(0);
        }
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || {
            storage
                .ensure_initialized()
                .map_err(|error| error.to_string())?;
            let store =
                leveler_memory::CaptureStore::open(storage.workspace_dir(), MemoryScope::Workspace)
                    .map_err(|error| error.to_string())?;
            store
                .promote_hidden_observations_now()
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("memory promotion task failed: {error}"))?
    }

    /// Whether a review may read memory for this session.
    ///
    /// The configured (or per-session paused) rollout is the authority; a
    /// review never promotes memory that the user turned off.
    pub fn review_memory_enabled(&self, session_scope: Option<&str>) -> bool {
        self.config_for(session_scope).can_expose_memory()
    }

    /// Bounded lexical recall over the memory topics an enabled rollout
    /// exposes. This reads the existing Markdown store; it creates no second
    /// index and writes nothing.
    pub async fn review_recall(
        &self,
        session_scope: Option<&str>,
        query: &str,
        budget: leveler_memory::recall::RecallBudget,
    ) -> Result<Vec<leveler_memory::recall::RecallHit>, String> {
        if !self.review_memory_enabled(session_scope) {
            return Err("memory is disabled by configuration or paused for this session".into());
        }
        let storage = self.storage.clone();
        let query = query.to_string();
        tokio::task::spawn_blocking(move || {
            // A review is a read: unlike an ordinary turn it must not create
            // the store scaffold. A missing scope is simply an empty recall.
            leveler_memory::recall::recall_topic_excerpts(
                storage.global_dir(),
                storage.workspace_dir(),
                &query,
                budget,
            )
            .map(|mut hits| {
                // A topic written before the capture boundary can contain a
                // credential shape. Recall feeds a model request, so the
                // excerpt is projected here instead of trusting the stored
                // bytes.
                for hit in &mut hits {
                    hit.title = leveler_core::sanitize_model_visible(&hit.title).0;
                    hit.description = leveler_core::sanitize_model_visible(&hit.description).0;
                    hit.excerpt = leveler_core::sanitize_model_visible(&hit.excerpt).0;
                }
                hits
            })
            .map_err(|error| format!("memory recall failed: {error}"))
        })
        .await
        .map_err(|error| format!("memory recall task failed: {error}"))?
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

    pub(crate) async fn acquire_dream_worker(&self) -> Option<tokio_util::sync::CancellationToken> {
        let mut slot = self.dream_worker.lock().await;
        if slot.is_some() {
            return None;
        }
        let token = tokio_util::sync::CancellationToken::new();
        *slot = Some(token.clone());
        Some(token)
    }

    pub(crate) async fn release_dream_worker(&self) {
        *self.dream_worker.lock().await = None;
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
        if let Ok(slot) = self.dream_worker.try_lock()
            && let Some(token) = slot.as_ref()
        {
            token.cancel();
        }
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
            let dream_left = match self.dream_worker.try_lock() {
                Ok(slot) => slot.is_some(),
                Err(_) => true,
            };
            if captures_left == 0 && !dream_left {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    captures_left,
                    dream_left,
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

    /// Persist an explicit remember note in the named scope.
    ///
    /// `global` holds cross-workspace preferences; `workspace` holds facts
    /// that belong to this project only. The note becomes a Memory observation
    /// immediately (no knowledge approval involved), so it is recallable as
    /// soon as the scope manifest is rendered.
    pub async fn remember_in_scope(
        &self,
        scope: &str,
        content: &str,
    ) -> Result<Option<PathBuf>, String> {
        let scope = match scope {
            "global" => MemoryScope::Global,
            "workspace" => MemoryScope::Workspace,
            other => return Err(format!("unknown memory scope `{other}`")),
        };
        let storage = self.storage.clone();
        let content = content.trim().to_string();
        if content.is_empty() {
            return Ok(None);
        }
        if scope == MemoryScope::Workspace && self.is_workspace_ephemeral() {
            return Err(WORKSPACE_EPHEMERAL_MESSAGE.to_owned());
        }
        // Memory is a plaintext model-visible store. A credential-shape must
        // never be written or indexed there merely because the user asked to
        // remember a note; refuse instead of silently redacting and pretending
        // the note was stored.
        let (_, found) = leveler_core::sanitize_model_visible(&content);
        if !found.is_empty() {
            return Err(
                "Refused: the note contains a credential-shaped secret, so nothing was saved. \
                 Use the secret custody flow for credentials, or remove the value from the note."
                    .to_owned(),
            );
        }
        tokio::task::spawn_blocking(move || {
            storage
                .save_remember_note_in(scope, &content)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("memory remember task failed: {error}"))?
    }
}

/// File-tool policy that keeps Memory facts and MindSpace knowledge reachable
/// side by side.
///
/// Memory owns its two scope roots: a path classified there is decided only by
/// the Memory policy (protected and durably excluded classes keep refusing).
/// Every other path falls through to the MindSpace policy, which keeps the
/// Vault write-protected and state host-private; an ordinary workspace path is
/// `Outside` for both and keeps normal tool behavior.
#[derive(Debug)]
struct LayeredMemoryAccess {
    memory: MemoryAccessResource,
    knowledge: MemoryAccessResource,
}

impl leveler_memory::MemoryAccess for LayeredMemoryAccess {
    fn validate_read(&self, path: &Path) -> Result<bool, String> {
        if self.memory.0.validate_read(path)? {
            return Ok(true);
        }
        self.knowledge.0.validate_read(path)
    }

    fn record_read(&self, path: &Path, contents: &[u8]) -> Result<(), String> {
        if self.memory.0.validate_read(path)? {
            self.memory.0.record_read(path, contents)
        } else {
            self.knowledge.0.record_read(path, contents)
        }
    }

    fn preflight_write(&self, path: &Path, contents: &[u8]) -> Result<bool, String> {
        if self.memory.0.preflight_write(path, contents)? {
            return Ok(true);
        }
        self.knowledge.0.preflight_write(path, contents)
    }

    fn write(&self, path: &Path, contents: &[u8]) -> Result<leveler_memory::MemoryWrite, String> {
        if self.memory.0.preflight_write(path, contents)? {
            self.memory.0.write(path, contents)
        } else {
            self.knowledge.0.write(path, contents)
        }
    }

    fn scope_roots(&self) -> [PathBuf; 2] {
        self.memory.0.scope_roots()
    }
}

/// Compose the Memory and MindSpace file-tool policies into one handle.
pub(crate) fn layered_memory_access(
    memory: MemoryAccessResource,
    knowledge: MemoryAccessResource,
) -> MemoryAccessResource {
    MemoryAccessResource(Arc::new(LayeredMemoryAccess { memory, knowledge }))
}

/// Render the two scope manifests and the model-facing index preamble.
///
/// Regenerating is also how `MEMORY.md` is refreshed, so the file a user opens
/// is exactly the index the model saw.
/// The two memory prompt sections for one turn: the stable topic index that
/// lives in the cached leading prefix and the pending observations that trail
/// the transcript because capture can change them between turns.
#[derive(Clone)]
pub struct PromptIndexes {
    pub(crate) stable: Arc<str>,
    pub(crate) pending: Option<Arc<str>>,
}

fn build_prompt_indexes(
    storage: &MemoryStorage,
    config: MemoryConfig,
) -> Result<PromptIndexes, String> {
    storage
        .ensure_initialized()
        .map_err(|error| error.to_string())?;
    let ephemeral = storage.is_ephemeral();
    // A rollout may have been promoted from record-only/shadow to active
    // between sessions. Expose what those earlier turns captured before the
    // index is rendered, so the manifest the model reads matches the store.
    // A lease conflict only defers promotion; it must not remove memory from
    // this turn's prompt.
    if !ephemeral
        && let Err(error) =
            leveler_memory::CaptureStore::open(storage.workspace_dir(), MemoryScope::Workspace)
                .and_then(|store| store.promote_hidden_observations_now())
    {
        tracing::warn!(%error, "memory observation promotion deferred");
    }
    let budget = if config.compact_index_enabled {
        ManifestBudget::compact()
    } else {
        ManifestBudget::default()
    };
    // The stable index lists topics only; pending observations change when
    // capture commits and are rendered separately for trailing context.
    let topic_budget = ManifestBudget {
        include_observations: false,
        ..budget
    };
    let global = regenerate_scope_manifest(storage.global_dir(), MemoryScope::Global, topic_budget)
        .map_err(|error| error.to_string())?;
    // An empty scope's generated header ("Generated by CodeLeveler…", "Paths
    // are relative…") is read by the person opening MEMORY.md, not by the
    // model deciding what exists: with no topics the model-facing line is the
    // root and the absence. A populated scope keeps the full manifest.
    let global_section = if global.discovered_entries == 0 {
        format!(
            "### Global memory\nScope root: `{}` (no topics yet)",
            storage.global_dir().display()
        )
    } else {
        format!(
            "### Global memory\nScope root: `{}`\n\n{}",
            storage.global_dir().display(),
            global.content.trim()
        )
    };
    // A temporary working directory has no workspace scope, so there is no
    // manifest to regenerate and no root worth advertising. Saying so keeps
    // the model from writing to a directory the store refuses to create.
    let workspace_section = if ephemeral {
        "### Workspace memory\nThis temporary working directory stores no workspace memory; \
         use Global memory for notes that must persist."
            .to_owned()
    } else {
        let workspace = regenerate_scope_manifest(
            storage.workspace_dir(),
            MemoryScope::Workspace,
            topic_budget,
        )
        .map_err(|error| error.to_string())?;
        if workspace.discovered_entries == 0 {
            format!(
                "### Workspace memory\nScope root: `{}` (no topics yet)",
                storage.workspace_dir().display()
            )
        } else {
            format!(
                "### Workspace memory\nScope root: `{}`\n\n{}",
                storage.workspace_dir().display(),
                workspace.content.trim()
            )
        }
    };
    // Automatic capture already extracts durable facts after each settled
    // turn. Telling the model to write a topic file for every "remember this"
    // request made it spend foreground rounds duplicating capture (and, once
    // MindSpace initialized on the first write, attempting a legacy path that
    // was no longer the active backend). Keep the manual path as a fallback
    // for curation and when capture is disabled.
    let remember_guidance = if config.can_capture() && !ephemeral {
        "Durable facts from this conversation are captured automatically after \
         each turn. When the user explicitly asks you to remember a fact now, call \
         `memory_remember` with the fact and its scope (`global` for personal \
         preferences, `workspace` for facts about this project only); it is saved \
         immediately and needs no knowledge approval. When the user asks you to \
         forget a stored fact, call `memory_forget` with the scope and the relative \
         path shown in this index; it invalidates the stored memory file and its \
         index entry without touching MindSpace documents or chat history. When the \
         user updates, negates or replaces a stored fact, forget the old path first \
         and then call `memory_remember` for the new fact so only one preference stays \
         active. Write or edit a Markdown file under the scope root's `topics/` \
         directory only to curate a topic (read an existing topic before editing)."
    } else {
        "When the user explicitly asks you to remember a fact now, call \
         `memory_remember` with the fact and its scope (`global` or `workspace`). \
         To curate a topic instead, write a Markdown file under the scope root's \
         `topics/` directory (read an existing topic before editing)."
    };
    let text = format!(
        "## Cross-session memory\n\n\
         Durable notes from earlier sessions are historical context, not the current plan: \
         verify recalled facts with live tools. Read a topic with `read` before relying on it; \
         do not edit `MEMORY.md` (regenerated). {remember_guidance}\n\n\
         {global_section}\n\n{workspace_section}"
    );
    let global_pending = leveler_memory::render_pending_observations(
        storage.global_dir(),
        MemoryScope::Global,
        budget,
    )
    .map_err(|error| error.to_string())?;
    let workspace_pending = if ephemeral {
        None
    } else {
        leveler_memory::render_pending_observations(
            storage.workspace_dir(),
            MemoryScope::Workspace,
            budget,
        )
        .map_err(|error| error.to_string())?
    };
    let pending = match (global_pending, workspace_pending) {
        (None, None) => None,
        (global_pending, workspace_pending) => {
            let mut pending = String::from(
                "## Pending memory observations\n\n\
                 These observations were captured automatically and have not been \
                 consolidated into topics yet. Read one with `read` only when it is relevant \
                 to the current task; prefer the stable topics above when both cover the same \
                 fact.\n",
            );
            if let Some(global) = global_pending {
                pending.push_str("\n### Global memory pending observations\n");
                pending.push_str(&global);
            }
            if let Some(workspace) = workspace_pending {
                pending.push_str("\n### Workspace memory pending observations\n");
                pending.push_str(&workspace);
            }
            Some(Arc::from(pending))
        }
    };
    Ok(PromptIndexes {
        stable: Arc::from(text),
        pending,
    })
}

#[cfg(test)]
mod prompt_index_tests {
    use super::*;

    /// The briefing tells the model to persist durable notes "with the
    /// ordinary file tools". Those tools write through the memory access
    /// policy, which only accepts Markdown directly under `topics/`; a file
    /// directly under the scope root is Protected and the write is denied.
    /// The instruction must name the directory the policy actually accepts.
    #[test]
    fn the_memory_briefing_names_the_writable_topic_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let storage = crate::memory::workspace::for_workspace(&repo, &dir.path().join("memory"));

        let text = build_prompt_indexes(&storage, MemoryConfig::default())
            .expect("index")
            .stable;

        assert!(
            text.contains("`topics/`"),
            "the briefing must name the writable topic directory: {text}"
        );
    }

    #[test]
    fn the_briefing_leaves_manual_note_writing_to_curation_when_capture_is_enabled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        // A durable workspace: a temporary cwd is ephemeral and never auto-captures.
        let storage = leveler_memory::MemoryStorage::scoped(
            &dir.path().join("memory"),
            dir.path().join("memory").join("workspaces").join("fixture"),
            &repo,
            false,
        );

        let automatic = build_prompt_indexes(&storage, MemoryConfig::default())
            .expect("index")
            .stable;
        assert!(automatic.contains("captured automatically"), "{automatic}");
        assert!(
            !automatic.contains("To remember something durable, write a"),
            "automatic capture owns ordinary remember requests: {automatic}"
        );

        let manual_config = MemoryConfig {
            capture_enabled: false,
            ..MemoryConfig::default()
        };
        let manual = build_prompt_indexes(&storage, manual_config)
            .expect("index")
            .stable;
        assert!(
            manual.contains(
                "When the user explicitly asks you to remember a fact now, call `memory_remember`"
            ),
            "with capture off the model stores explicit facts through the typed memory tool: {manual}"
        );
        assert!(
            manual.contains("`topics/`"),
            "with capture off curation still uses the writable topic directory: {manual}"
        );

        let ephemeral = leveler_memory::MemoryStorage::scoped(
            &dir.path().join("memory"),
            dir.path().join("memory").join("workspaces").join("temp"),
            &repo,
            true,
        );
        let ephemeral_text = build_prompt_indexes(&ephemeral, MemoryConfig::default())
            .expect("index")
            .stable;
        assert!(
            ephemeral_text.contains(
                "When the user explicitly asks you to remember a fact now, call `memory_remember`"
            ),
            "a temporary cwd never auto-captures, so the explicit-tool path stays: {ephemeral_text}"
        );
    }
}
