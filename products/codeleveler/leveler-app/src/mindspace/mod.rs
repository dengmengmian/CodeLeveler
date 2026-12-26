//! Optional MindSpace automatic memory/knowledge runtime.
//!
//! An unconfigured Space is initialized only on a real memory write.
//! When enabled, this runtime is the single knowledge backend
//! for the workspace: it routes settled turns through the shared
//! `CaptureStore` (MKP observation format), imports observations into
//! MindSpace state, asks Dream for structured ProposalDrafts, and injects a
//! bounded recall brief into prompt composition. Legacy `~/.leveler/memory` is
//! never touched while MindSpace is the selected backend.

pub(crate) mod access;
pub(crate) mod asset;
pub mod cutover;
mod dream;
mod initialization;
pub(crate) mod maintenance;
mod observation;
mod organizer;
#[cfg(test)]
mod organizer_eval;
mod projection;
mod quality;
pub(crate) mod r3;
pub(crate) mod reassessment;
mod recall;
pub(crate) mod visual;
mod watcher;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use leveler_core::SessionId;
use leveler_memory::config::MemoryRollout;
use leveler_memory::consolidation::{
    ConsolidationLease, ConsolidationStore, DreamClaimRequest, DreamEligibilityConfig,
};
use leveler_memory::{
    CaptureScopeLayout, CaptureStore, ClaimRequest, MemoryScope, ObservationFormat,
};
use leveler_mindspace::config::MindSpaceConfig;
use leveler_mindspace::model::{ObservationStatus, now_utc_rfc3339};
use leveler_mindspace::{MindSpaceService, StateStore};
use leveler_model::ModelRef;
use leveler_storage::Database;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::config_manager::ConfigManager;
use crate::language::Language;
use crate::memory::MemoryRuntime;

pub(crate) use observation::ImportOutcome;

/// Structured setup failure returned by the Runtime authority. Stable codes
/// drive client copy; the message is diagnostic and must not be used as a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MindSpaceSetupError {
    pub code: &'static str,
    pub message: String,
}

impl MindSpaceSetupError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for MindSpaceSetupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

const CAPTURE_RECOVERY_SESSION_LIMIT: usize = 16;
const DECISION_LEASE: Duration = Duration::from_secs(5 * 60);
const DREAM_LEASE: Duration = Duration::from_secs(6 * 60 * 60);
const DREAM_MAX_PENDING_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const DAILY_SECS: i64 = 24 * 60 * 60;
const WEEKLY_SECS: i64 = 7 * 24 * 60 * 60;

/// Resolved `[mindspace]` settings. Disabled by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MindSpaceSettings {
    pub enabled: bool,
    /// An explicit disable (including rollback) must survive subsequent writes.
    pub initialize_on_write: bool,
    pub vault_path: Option<PathBuf>,
    pub state_path: Option<PathBuf>,
    pub space_id: Option<String>,
    pub auto_capture: bool,
    pub auto_dream: bool,
    pub dream_min_pending: usize,
    pub idle_secs: u64,
    pub recall_limit: usize,
    pub recall_max_bytes: usize,
}

impl Default for MindSpaceSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            initialize_on_write: true,
            vault_path: None,
            state_path: None,
            space_id: None,
            auto_capture: true,
            auto_dream: true,
            dream_min_pending: 20,
            idle_secs: 180,
            recall_limit: 6,
            recall_max_bytes: 6 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnowledgeBackend {
    LegacyMemory,
    MindSpace,
    Disabled,
}

impl KnowledgeBackend {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::LegacyMemory => "legacy_memory",
            Self::MindSpace => "mindspace",
            Self::Disabled => "disabled",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct KnowledgeRoute {
    pub backend: KnowledgeBackend,
    pub reason: Option<String>,
    pub space_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedBinding {
    config: MindSpaceConfig,
    space_id: String,
    capture_root: PathBuf,
    capture_layout: CaptureScopeLayout,
}

/// One in-process capture worker slot. `rerun` closes the claim-empty ->
/// slot-release race: a kick that sees an active worker marks it for another
/// drain instead of returning and stranding the newly queued turn.
struct CaptureWorkerSlot {
    token: CancellationToken,
    rerun: bool,
}

fn begin_capture_worker(
    workers: &mut HashMap<String, CaptureWorkerSlot>,
    session_scope: &str,
) -> Option<CancellationToken> {
    if let Some(slot) = workers.get_mut(session_scope) {
        slot.rerun = true;
        return None;
    }
    let token = CancellationToken::new();
    workers.insert(
        session_scope.to_owned(),
        CaptureWorkerSlot {
            token: token.clone(),
            rerun: false,
        },
    );
    Some(token)
}

fn finish_or_rerun_capture_worker(
    workers: &mut HashMap<String, CaptureWorkerSlot>,
    session_scope: &str,
) -> Option<CancellationToken> {
    let slot = workers.get_mut(session_scope)?;
    if slot.rerun && !slot.token.is_cancelled() {
        slot.rerun = false;
        return Some(slot.token.clone());
    }
    workers.remove(session_scope);
    None
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub(crate) struct MindSpaceActivity {
    pub kind: String,
    pub active: bool,
    pub last_error: Option<String>,
    pub last_captured_range: Option<(u32, u32)>,
    pub last_dream_at: Option<i64>,
    pub last_proposal_ids: Vec<String>,
    pub last_imported_observations: usize,
    pub last_plan_decisions: Option<serde_json::Value>,
}

impl MindSpaceActivity {
    fn merge(&mut self, update: Self) {
        if !update.kind.is_empty() {
            self.kind = update.kind;
        }
        self.active = update.active;
        if update.last_error.is_some() {
            self.last_error = update.last_error;
        }
        if update.last_captured_range.is_some() {
            self.last_captured_range = update.last_captured_range;
        }
        if update.last_dream_at.is_some() {
            self.last_dream_at = update.last_dream_at;
        }
        if !update.last_proposal_ids.is_empty() {
            self.last_proposal_ids = update.last_proposal_ids;
        }
        if update.last_imported_observations > 0 {
            self.last_imported_observations = update.last_imported_observations;
        }
        if update.last_plan_decisions.is_some() {
            self.last_plan_decisions = update.last_plan_decisions;
        }
    }
}

/// Per-process MindSpace owner. Cheap to clone; every clone shares worker
/// slots, activity and the scheduler token.
#[derive(Clone)]
pub(crate) struct MindSpaceRuntime {
    home_root: PathBuf,
    workspace: PathBuf,
    config: Arc<ConfigManager>,
    memory: MemoryRuntime,
    database_path: PathBuf,
    capture_workers: Arc<Mutex<HashMap<String, CaptureWorkerSlot>>>,
    dream_worker: Arc<tokio::sync::Mutex<Option<CancellationToken>>>,
    scheduler_token: Arc<tokio::sync::Mutex<Option<CancellationToken>>>,
    scheduler_started: Arc<AtomicBool>,
    watcher_started: Arc<AtomicBool>,
    watcher_generation: Arc<tokio::sync::Mutex<u64>>,
    watcher_token: Arc<Mutex<Option<CancellationToken>>>,
    watcher_status: Arc<Mutex<watcher::WatcherStatus>>,
    reassessment_tasks: Arc<Mutex<HashSet<String>>>,
    visual_workers: Arc<Mutex<HashSet<String>>>,
    visual_cancels: Arc<Mutex<HashMap<String, CancellationToken>>>,
    activity: Arc<Mutex<HashMap<String, MindSpaceActivity>>>,
    last_activity_at: Arc<Mutex<i64>>,
    process_started: leveler_core::Timestamp,
}

impl MindSpaceRuntime {
    pub(crate) fn new(
        layout: &leveler_project::Layout,
        config: Arc<ConfigManager>,
        memory: MemoryRuntime,
    ) -> Self {
        let home_root = layout.home().root().to_path_buf();
        let workspace = memory.workspace().to_path_buf();
        let database_path = layout.database_path();
        Self {
            home_root,
            workspace,
            config,
            memory,
            database_path,
            capture_workers: Arc::new(Mutex::new(HashMap::new())),
            dream_worker: Arc::new(tokio::sync::Mutex::new(None)),
            scheduler_token: Arc::new(tokio::sync::Mutex::new(None)),
            scheduler_started: Arc::new(AtomicBool::new(false)),
            watcher_started: Arc::new(AtomicBool::new(false)),
            watcher_generation: Arc::new(tokio::sync::Mutex::new(0)),
            watcher_token: Arc::new(Mutex::new(None)),
            watcher_status: Arc::new(Mutex::new(watcher::WatcherStatus::default())),
            reassessment_tasks: Arc::new(Mutex::new(HashSet::new())),
            visual_workers: Arc::new(Mutex::new(HashSet::new())),
            visual_cancels: Arc::new(Mutex::new(HashMap::new())),
            activity: Arc::new(Mutex::new(HashMap::new())),
            last_activity_at: Arc::new(Mutex::new(leveler_core::now().timestamp())),
            process_started: leveler_core::now(),
        }
    }

    pub(crate) fn try_claim_visual_task(&self, key: &str) -> bool {
        self.visual_workers
            .lock()
            .map(|mut set| set.insert(key.to_owned()))
            .unwrap_or(false)
    }

    pub(crate) fn finish_visual_task(&self, key: &str) {
        if let Ok(mut set) = self.visual_workers.lock() {
            set.remove(key);
        }
    }

    pub(crate) fn register_visual_cancel(&self, analysis_id: &str, token: CancellationToken) {
        if let Ok(mut tokens) = self.visual_cancels.lock() {
            tokens.insert(analysis_id.to_owned(), token);
        }
    }

    pub(crate) fn clear_visual_cancel(&self, analysis_id: &str) {
        if let Ok(mut tokens) = self.visual_cancels.lock() {
            tokens.remove(analysis_id);
        }
    }

    pub(crate) fn cancel_visual_token(&self, analysis_id: &str) {
        let token = self
            .visual_cancels
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(analysis_id).cloned());
        if let Some(token) = token {
            token.cancel();
        }
    }

    pub(crate) fn settings(&self) -> MindSpaceSettings {
        self.config.snapshot().loaded.mindspace.clone()
    }

    pub(crate) fn enabled(&self) -> bool {
        self.settings().enabled
    }

    pub(crate) fn layout_name(&self) -> Option<&'static str> {
        self.resolve_binding().ok().flatten().map(|binding| {
            leveler_mindspace::detect_layout(&binding.config.vault_path)
                .layout
                .canonical()
                .as_str()
        })
    }

    fn workspace_key(&self) -> String {
        format!(
            "codeleveler:{}",
            crate::memory::workspace::workspace_dir_name(&self.workspace)
        )
    }

    fn resolve_config_path(&self, raw: Option<&PathBuf>, field: &str) -> Result<PathBuf, String> {
        let Some(raw) = raw else {
            return Err(format!(
                "[mindspace].{field} must be configured when MindSpace is enabled"
            ));
        };
        if raw.as_os_str().is_empty() {
            return Err(format!("[mindspace].{field} must not be empty"));
        }
        if raw.is_absolute() {
            return Ok(raw.clone());
        }
        if raw.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(format!(
                "[mindspace].{field} relative path must stay inside the Leveler home"
            ));
        }
        Ok(self.home_root.join(raw))
    }

    fn resolved_config(&self, settings: &MindSpaceSettings) -> Result<MindSpaceConfig, String> {
        let vault_path = self.resolve_config_path(settings.vault_path.as_ref(), "vault_path")?;
        let state_path = self.resolve_config_path(settings.state_path.as_ref(), "state_path")?;
        let config = MindSpaceConfig {
            enabled: true,
            vault_path,
            state_path,
            ..MindSpaceConfig::default()
        };
        config
            .validate()
            .map_err(|error| format!("invalid [mindspace] configuration: {error}"))?;
        Ok(config)
    }

    fn resolve_binding(&self) -> Result<Option<ResolvedBinding>, String> {
        self.resolve_binding_for_read(false)
    }

    /// Resolve an existing Space for read-only browsing. When `allow_disabled`
    /// is true and MindSpace is disabled, the configured/default paths are
    /// inspected without enabling the backend or writing a workspace binding.
    pub(super) fn resolve_binding_for_read(
        &self,
        allow_disabled: bool,
    ) -> Result<Option<ResolvedBinding>, String> {
        let settings = self.settings();
        if !settings.enabled && !allow_disabled {
            return Ok(None);
        }
        let mut effective = settings.clone();
        if !settings.enabled {
            self.setup_defaults(&mut effective);
        }
        let config = self.resolved_config(&effective)?;
        if settings.enabled
            && let Err(error) = leveler_mindspace::backup::recover_interrupted_restore(&config)
        {
            return Err(format!(
                "MindSpace interrupted restore recovery failed: {error}"
            ));
        }
        let state_db = config.state_db_path();
        if !state_db.is_file() {
            return Err(format!(
                "MindSpace state is not initialized at {}; run `leveler mindspace init` first",
                config.state_path.display()
            ));
        }
        if !config.vault_path.is_dir() {
            return Err(format!(
                "MindSpace Vault is missing at {}. Check the storage path before writing.",
                config.vault_path.display()
            ));
        }
        let workspace_key = self.workspace_key();
        let state = StateStore::open_existing(&state_db)
            .map_err(|error| format!("MindSpace state unavailable: {error}"))?;
        let bound = state
            .find_space_by_workspace(&workspace_key)
            .map_err(|error| format!("MindSpace workspace binding unavailable: {error}"))?;
        let explicit = settings.space_id.clone();
        let target_space_id = match (&bound, explicit) {
            (Some(space), Some(requested)) if space.space_id != requested => {
                return Err(format!(
                    "workspace is bound to Space {}, but [mindspace].space_id requests {requested}",
                    space.space_id
                ));
            }
            (Some(space), _) => space.space_id.clone(),
            (None, Some(requested)) => requested,
            (None, None) if !settings.enabled => {
                let spaces = state
                    .list_spaces()
                    .map_err(|error| format!("MindSpace state unavailable: {error}"))?;
                if spaces.len() == 1 {
                    spaces[0].space_id.clone()
                } else {
                    return Err(
                        "workspace has no MindSpace Space binding; set [mindspace].space_id to the \
                         explicitly initialized Space id"
                            .to_owned(),
                    );
                }
            }
            (None, None) => {
                return Err(
                    "workspace has no MindSpace Space binding; set [mindspace].space_id to the \
                     explicitly initialized Space id"
                        .to_owned(),
                );
            }
        };
        if !settings.enabled
            && let Ok(Some(space)) = state.get_space(&target_space_id)
        {
            let configured = dunce::canonicalize(&config.vault_path)
                .unwrap_or_else(|_| config.vault_path.clone())
                .to_string_lossy()
                .into_owned();
            if configured != space.vault_path {
                return Err(format!(
                    "MindSpace Vault/state identity mismatch: configured {} but Space {} is bound to {}",
                    config.vault_path.display(),
                    space.space_id,
                    space.vault_path
                ));
            }
        }
        drop(state);
        let service = MindSpaceService::open_existing(&config, Some(&target_space_id))
            .map_err(|error| format!("MindSpace Space could not be opened: {error}"))?;
        if settings.enabled && bound.is_none() {
            service
                .state()
                .bind_workspace(&workspace_key, &service.space().space_id)
                .map_err(|error| format!("MindSpace workspace binding failed: {error}"))?;
        }
        let space_id = service.space().space_id.clone();
        let capture_root = config.state_path.join("capture").join(&space_id);
        let capture_layout = CaptureScopeLayout::mindspace(
            &capture_root,
            capture_root.join("memory_state.sqlite"),
            &space_id,
        );
        if capture_layout.observation_format
            != (ObservationFormat::MkpV1 {
                space_id: space_id.clone(),
            })
        {
            return Err("MindSpace capture layout format mismatch".to_owned());
        }
        Ok(Some(ResolvedBinding {
            config,
            space_id,
            capture_root,
            capture_layout,
        }))
    }

    pub(crate) fn route(&self, session_scope: Option<&str>) -> KnowledgeRoute {
        let settings = self.settings();
        if !settings.enabled {
            let memory = self.memory.config_for(session_scope);
            if memory.rollout == MemoryRollout::Off {
                return KnowledgeRoute {
                    backend: KnowledgeBackend::Disabled,
                    reason: Some("legacy memory rollout is off and MindSpace is disabled".into()),
                    space_id: None,
                };
            }
            return KnowledgeRoute {
                backend: KnowledgeBackend::LegacyMemory,
                reason: None,
                space_id: None,
            };
        }
        match self.resolve_binding() {
            Ok(Some(binding)) => KnowledgeRoute {
                backend: KnowledgeBackend::MindSpace,
                reason: None,
                space_id: Some(binding.space_id),
            },
            Ok(None) => KnowledgeRoute {
                backend: KnowledgeBackend::Disabled,
                reason: Some("MindSpace is disabled".into()),
                space_id: None,
            },
            Err(reason) => KnowledgeRoute {
                backend: KnowledgeBackend::Disabled,
                reason: Some(reason),
                space_id: None,
            },
        }
    }

    /// File-tool policy for the active MindSpace Vault/state. Installed by
    /// prompt composition so read/write/edit tools cannot bypass Commit
    /// Authority on managed knowledge files.
    pub(crate) fn access_resource(&self) -> Option<leveler_memory::MemoryAccessResource> {
        let binding = self.resolve_binding().ok().flatten()?;
        Some(access::MindSpaceVaultPolicy::resource(
            binding.config.vault_path.clone(),
            binding.config.state_path.clone(),
            self.memory.root().to_path_buf(),
        ))
    }

    pub(crate) fn activity(&self, session_scope: &str) -> MindSpaceActivity {
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_scope)
            .cloned()
            .unwrap_or_default()
    }

    /// Deterministic aggregate of in-memory worker activity for the overview
    /// page. Content-free; worker state only supplements durable counters.
    pub(crate) fn aggregate_activity(&self) -> MindSpaceActivity {
        let map = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        let mut aggregate = MindSpaceActivity::default();
        let mut best_dream_at: Option<i64> = None;
        for key in keys {
            let Some(activity) = map.get(key) else {
                continue;
            };
            if activity.active {
                aggregate.active = true;
                if aggregate.kind.is_empty() || activity.kind == "dreaming" {
                    aggregate.kind = activity.kind.clone();
                }
            } else if aggregate.kind.is_empty() && !activity.kind.is_empty() {
                aggregate.kind = activity.kind.clone();
            }
            if let Some(error) = &activity.last_error {
                aggregate.last_error = Some(error.clone());
            }
            if let Some(range) = activity.last_captured_range
                && aggregate
                    .last_captured_range
                    .is_none_or(|current| range.1 >= current.1)
            {
                aggregate.last_captured_range = Some(range);
            }
            if let Some(dream_at) = activity.last_dream_at
                && best_dream_at.is_none_or(|best| dream_at >= best)
            {
                best_dream_at = Some(dream_at);
                aggregate.last_dream_at = Some(dream_at);
                if !activity.last_proposal_ids.is_empty() {
                    aggregate.last_proposal_ids = activity.last_proposal_ids.clone();
                }
                if activity.last_plan_decisions.is_some() {
                    aggregate.last_plan_decisions = activity.last_plan_decisions.clone();
                }
            }
            aggregate.last_imported_observations = aggregate
                .last_imported_observations
                .max(activity.last_imported_observations);
        }
        aggregate
    }

    fn record_activity(&self, session_scope: &str, update: MindSpaceActivity) {
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_scope.to_owned())
            .or_default()
            .merge(update);
    }

    fn try_begin_capture_worker(&self, session_scope: &str) -> Option<CancellationToken> {
        let mut workers = self
            .capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        begin_capture_worker(&mut workers, session_scope)
    }

    /// Release the slot unless a kick arrived after the worker's last claim;
    /// in that case keep the slot and return the token for another drain pass.
    fn finish_or_rerun_capture_worker(&self, session_scope: &str) -> Option<CancellationToken> {
        let mut workers = self
            .capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        finish_or_rerun_capture_worker(&mut workers, session_scope)
    }

    async fn acquire_dream_worker(&self) -> Option<CancellationToken> {
        let mut slot = self.dream_worker.lock().await;
        if slot.is_some() {
            return None;
        }
        let token = CancellationToken::new();
        *slot = Some(token.clone());
        Some(token)
    }

    async fn release_dream_worker(&self) {
        *self.dream_worker.lock().await = None;
    }

    /// Claim the single in-process worker slot for one issue reassessment
    /// attempt. Returns false when the same attempt is already running.
    pub(crate) fn try_claim_reassessment_task(&self, key: &str) -> bool {
        self.reassessment_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_owned())
    }

    pub(crate) fn finish_reassessment_task(&self, key: &str) {
        self.reassessment_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
    }

    pub(crate) fn cancel_workers(&self) {
        let workers = self
            .capture_workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in workers.values() {
            slot.token.cancel();
        }
        drop(workers);
        if let Ok(slot) = self.dream_worker.try_lock()
            && let Some(token) = slot.as_ref()
        {
            token.cancel();
        }
        if let Ok(mut slot) = self.scheduler_token.try_lock()
            && let Some(token) = slot.take()
        {
            token.cancel();
        }
        if let Ok(mut slot) = self.watcher_token.try_lock()
            && let Some(token) = slot.take()
        {
            token.cancel();
        }
    }

    pub(crate) fn watcher_status_arc(&self) -> Arc<Mutex<watcher::WatcherStatus>> {
        self.watcher_status.clone()
    }

    pub(crate) fn finish_watcher(&self) {
        self.watcher_started.store(false, Ordering::SeqCst);
    }

    pub(crate) fn ensure_watcher_task(&self, binding: ResolvedBinding) {
        // Publish cancellation before spawning. A second setup command may
        // switch Vaults before the first watch task has ever been polled.
        let mut slot = self
            .watcher_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.settings().enabled || self.watcher_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let token = CancellationToken::new();
        *slot = Some(token.clone());
        tokio::spawn(watcher::run_watcher(self.clone(), binding, token));
    }

    /// The writer and the config bridge may both see the same generation.
    /// Stop the previous Vault once, then always bind to the latest route.
    pub(crate) async fn refresh_watcher(&self) -> Result<(), String> {
        let mut observed = self.watcher_generation.lock().await;
        let version = self.config.snapshot().version;
        if *observed == version {
            return Ok(());
        }
        self.stop_watcher().await;
        if self.watcher_started.load(Ordering::SeqCst) {
            return Err("Previous MindSpace watcher is still stopping".to_owned());
        }
        if let Some(binding) = self.resolve_binding()? {
            self.spawn_scheduler();
            self.ensure_watcher_task(binding);
        } else {
            self.shutdown_workers().await;
        }
        *observed = version;
        Ok(())
    }

    pub(crate) async fn stop_watcher(&self) {
        if let Some(token) = self
            .watcher_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            token.cancel();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while self.watcher_started.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub(crate) async fn shutdown_workers(&self) {
        const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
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
                    "MindSpace workers did not release their slots before shutdown"
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn open_capture_store(layout: &CaptureScopeLayout) -> Result<CaptureStore, String> {
        CaptureStore::open_with_layout(layout.clone(), MemoryScope::Workspace)
            .map_err(|error| error.to_string())
    }

    fn open_consolidation(root: &Path) -> Result<Arc<ConsolidationStore>, String> {
        ConsolidationStore::open(root, MemoryScope::Workspace, root, root)
            .map(Arc::new)
            .map_err(|error| error.to_string())
    }

    /// Import every pending MKP observation file currently staged in the
    /// capture scope. Idempotent; used after capture commits, on start, and
    /// before Dream so a crash between commit/import/claim is repaired.
    pub(crate) fn import_inbox_blocking(
        binding: &ResolvedBinding,
    ) -> Result<(usize, usize, Vec<String>), String> {
        let inbox = binding
            .capture_root
            .join(&binding.capture_layout.inbox_relative);
        let entries = match std::fs::read_dir(&inbox) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((0, 0, Vec::new()));
            }
            Err(error) => return Err(format!("MindSpace inbox unreadable: {error}")),
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        paths.sort();
        let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
            .map_err(|error| error.to_string())?;
        let mut imported = 0usize;
        let mut existing = 0usize;
        let mut errors = Vec::new();
        for path in paths {
            let relative = path
                .strip_prefix(&binding.capture_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            match observation::import_capture_observation(&service, &path, &relative) {
                Ok(ImportOutcome::Imported { .. }) => imported += 1,
                Ok(ImportOutcome::Existing { .. }) => existing += 1,
                Ok(ImportOutcome::SkippedSuppressed) => {
                    tracing::info!(path = %relative, "MindSpace capture observation suppressed by forget record");
                }
                Ok(ImportOutcome::SkippedSecret) => {
                    tracing::warn!(path = %relative, "MindSpace capture observation rejected by secret policy");
                }
                Err(error) => errors.push(format!("{relative}: {error}")),
            }
        }
        Ok((imported, existing, errors))
    }

    fn enqueue_turn_blocking(
        binding: &ResolvedBinding,
        session_id: &str,
        turns: &[leveler_storage::TurnRecord],
        process_started: leveler_core::Timestamp,
    ) -> Result<Option<(u32, u32)>, String> {
        let store = Self::open_capture_store(&binding.capture_layout)?;
        store
            .ensure_session(session_id)
            .map_err(|error| error.to_string())?;
        let eligible: Vec<_> = turns
            .iter()
            .filter(|turn| crate::memory::capture::is_capture_eligible(turn))
            .collect();
        if eligible.is_empty() {
            return Ok(None);
        }
        let latest = eligible.last().expect("non-empty eligible");
        if !crate::memory::capture::turn_finished_during_process(
            latest.finished_at.as_deref(),
            process_started,
        ) {
            return Ok(None);
        }
        // Capture indexes eligible turns from 1. On first use of this session's
        // MindSpace cursor, skip historical turns and capture only the latest.
        let eligible_len = u32::try_from(eligible.len())
            .map_err(|_| "session has too many eligible turns".to_owned())?;
        let requested = store
            .cursors(session_id)
            .map_err(|error| error.to_string())?
            .requested;
        if requested == 0 && eligible_len > 1 {
            store
                .record_skipped_range(
                    session_id,
                    leveler_memory::CaptureRange::try_new(1, eligible_len - 1)
                        .map_err(|error| error.to_string())?,
                )
                .map_err(|error| error.to_string())?;
        }
        let from = requested.saturating_add(1);
        if from > eligible_len {
            return Ok(None);
        }
        let range = leveler_memory::CaptureRange::try_new(from, eligible_len)
            .map_err(|error| error.to_string())?;
        store
            .enqueue_for_prompt(session_id, range, eligible_len.saturating_sub(1))
            .map_err(|error| error.to_string())?;
        Ok(Some((range.start_turn(), range.through_turn())))
    }

    /// A first extraction was already leased in the previous queue. Commit
    /// it with the original range and prompt index, without asking the model
    /// for a second extraction or copying any earlier memory.
    pub(crate) async fn adopt_capture(
        &self,
        job: &leveler_memory::CaptureJob,
        outcome: &leveler_memory::CaptureOutcomeDraft,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        capture_target: &MindSpaceSettings,
    ) -> Result<bool, String> {
        if !self.ensure_for_write(session_id.as_str(), true).await? {
            return Ok(false);
        }
        let runtime = self.clone();
        let job = job.clone();
        let range = job.range;
        let outcome = outcome.clone();
        let mut expected = capture_target.clone();
        let (binding, imported) = tokio::task::spawn_blocking(move || {
            let binding = runtime
                .resolve_binding()?
                .ok_or("MindSpace was disabled during capture")?;
            // An in-flight extraction must not follow a manual Space switch.
            let memory = runtime.memory.config_for(Some(&job.session_id));
            runtime.setup_defaults(&mut expected);
            let target = runtime.resolved_config(&expected)?;
            if !expected.can_initialize(memory, true)
                || !runtime.settings().auto_capture
                || target.vault_path != binding.config.vault_path
                || target.state_path != binding.config.state_path
            {
                return Err("MindSpace target or capture policy changed during extraction".into());
            }
            let store = Self::open_capture_store(&binding.capture_layout)?;
            let session = &job.session_id;
            store.ensure_session(session).map_err(|e| e.to_string())?;
            let cursor = store.cursors(session).map_err(|e| e.to_string())?;
            if cursor.requested.saturating_add(1) < range.start_turn() {
                let skip = leveler_memory::CaptureRange::try_new(
                    cursor.requested + 1,
                    range.start_turn() - 1,
                )
                .map_err(|e| e.to_string())?;
                store
                    .record_skipped_range(session, skip)
                    .map_err(|e| e.to_string())?;
            }
            store
                .enqueue_for_prompt(session, range, job.source_prompt_index)
                .map_err(|e| e.to_string())?;
            let request = ClaimRequest {
                owner: leveler_core::new_uuid_string(),
                now: leveler_core::now().timestamp(),
                duration: DECISION_LEASE,
            };
            let lease = store
                .claim_for_session(session, &request)
                .map_err(|e| e.to_string())?
                .ok_or("MindSpace capture is already claimed")?;
            if lease.job.job_id != job.job_id {
                store
                    .release_cancelled(&lease, "different capture range")
                    .map_err(|e| e.to_string())?;
                return Err("Another MindSpace capture is pending for this session".to_owned());
            }
            let now = leveler_core::now().timestamp();
            if let Err(error) = store.commit(&lease, &outcome, now) {
                store
                    .fail_retryable(&lease, now, &error.to_string())
                    .map_err(|e| e.to_string())?;
                return Err(error.to_string());
            }
            let (imported, _, errors) = Self::import_inbox_blocking(&binding)?;
            if !errors.is_empty() {
                return Err(errors.join("; "));
            }
            Ok((binding, imported))
        })
        .await
        .map_err(|e| e.to_string())??;
        self.record_activity(
            session_id.as_str(),
            MindSpaceActivity {
                kind: "capturing".into(),
                last_captured_range: Some((range.start_turn(), range.through_turn())),
                last_imported_observations: imported,
                ..Default::default()
            },
        );
        if imported > 0 {
            self.kick_automatic_dream(
                binding,
                db.clone(),
                session_id.clone(),
                model.clone(),
                false,
                "capture",
            )
            .await;
        }
        Ok(true)
    }

    /// Route one settled turn into MindSpace capture and schedule its worker.
    pub(crate) async fn after_turn(&self, db: &Database, session_id: &SessionId, model: &ModelRef) {
        *self
            .last_activity_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = leveler_core::now().timestamp();
        let binding = match self.resolve_binding() {
            Ok(Some(binding)) => binding,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "MindSpace capture skipped: backend unavailable");
                return;
            }
        };
        self.spawn_scheduler();
        if !self.settings().auto_capture {
            return;
        }
        let turns = match leveler_storage::TurnRepository::new(db)
            .list(session_id)
            .await
        {
            Ok(turns) => turns,
            Err(error) => {
                tracing::warn!(%error, "MindSpace capture could not list durable turns");
                return;
            }
        };
        let binding_clone = binding.clone();
        let session_text = session_id.as_str().to_owned();
        let started = self.process_started;
        let queued = tokio::task::spawn_blocking(move || {
            Self::enqueue_turn_blocking(&binding_clone, &session_text, &turns, started)
        })
        .await;
        match queued {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, "MindSpace capture could not queue the settled turn");
                self.record_activity(
                    session_id.as_str(),
                    MindSpaceActivity {
                        kind: "failed".into(),
                        last_error: Some(error),
                        ..Default::default()
                    },
                );
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "MindSpace capture enqueue task failed");
                return;
            }
        }
        self.kick_capture_worker(binding, db.clone(), session_id.clone(), model.clone());
    }

    fn kick_capture_worker(
        &self,
        binding: ResolvedBinding,
        db: Database,
        session_id: SessionId,
        model: ModelRef,
    ) {
        let key = session_id.as_str().to_owned();
        let Some(cancel) = self.try_begin_capture_worker(&key) else {
            return;
        };
        let runtime = self.clone();
        tokio::spawn(async move {
            let mut cancel = cancel;
            let mut produced = false;
            loop {
                produced |= runtime
                    .run_capture_worker(&binding, &db, &session_id, &model, &cancel)
                    .await;
                match runtime.finish_or_rerun_capture_worker(&key) {
                    Some(next) => cancel = next,
                    None => break,
                }
            }
            if !cancel.is_cancelled() && runtime.settings().auto_dream && produced {
                runtime
                    .kick_automatic_dream(binding, db, session_id, model, false, "capture")
                    .await;
            }
        });
    }

    async fn run_capture_worker(
        &self,
        binding: &ResolvedBinding,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        cancel: &CancellationToken,
    ) -> bool {
        let scope = session_id.as_str().to_owned();
        let store = match Self::open_capture_store(&binding.capture_layout) {
            Ok(store) => store,
            Err(error) => {
                self.record_activity(
                    &scope,
                    MindSpaceActivity {
                        kind: "failed".into(),
                        last_error: Some(error),
                        ..Default::default()
                    },
                );
                return false;
            }
        };
        let owner = format!("{}-{}", std::process::id(), leveler_core::new_uuid_string());
        let mut produced = false;
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let claim_store = store.clone();
            let session_key = scope.clone();
            let owner_clone = owner.clone();
            let claimed = tokio::task::spawn_blocking(move || {
                claim_store.claim_for_session(
                    &session_key,
                    &ClaimRequest {
                        owner: owner_clone,
                        now: leveler_core::now().timestamp(),
                        duration: DECISION_LEASE,
                    },
                )
            })
            .await;
            let lease = match claimed {
                Ok(Ok(Some(lease))) => lease,
                Ok(Ok(None)) => break,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "MindSpace capture claim failed");
                    break;
                }
                Err(error) => {
                    tracing::warn!(%error, "MindSpace capture claim task failed");
                    break;
                }
            };
            self.record_activity(
                &scope,
                MindSpaceActivity {
                    kind: "capturing".into(),
                    active: true,
                    ..Default::default()
                },
            );
            let range = lease.job.range;
            let outcome = crate::memory::capture::extract_range(
                &self.memory,
                &self.config,
                db,
                session_id,
                model,
                &lease.job,
                cancel,
            )
            .await;
            match outcome {
                Ok(outcome) => {
                    let outcome = crate::memory::capture::sanitize_capture_outcome(
                        session_id.as_str(),
                        outcome,
                    );
                    let is_observations = matches!(
                        outcome,
                        leveler_memory::CaptureOutcomeDraft::Observations(_)
                    );
                    let commit_store = store.clone();
                    let commit_lease = lease.clone();
                    let now = leveler_core::now().timestamp();
                    let committed = tokio::task::spawn_blocking(move || {
                        commit_store.commit(&commit_lease, &outcome, now)
                    })
                    .await;
                    match committed {
                        Ok(Ok(result)) => {
                            produced |= is_observations;
                            let relative_files: Vec<String> = result
                                .files
                                .iter()
                                .map(|path| path.to_string_lossy().replace('\\', "/"))
                                .collect();
                            let binding_clone = binding.clone();
                            let files_for_import = result.files.clone();
                            let imported = tokio::task::spawn_blocking(move || {
                                let service = MindSpaceService::open_existing(
                                    &binding_clone.config,
                                    Some(&binding_clone.space_id),
                                )
                                .map_err(|error| error.to_string())?;
                                let mut imported = 0usize;
                                let mut errors = Vec::new();
                                for path in files_for_import {
                                    let absolute = binding_clone.capture_root.join(&path);
                                    let relative = path.to_string_lossy().replace('\\', "/");
                                    match observation::import_capture_observation(
                                        &service, &absolute, &relative,
                                    ) {
                                        Ok(ImportOutcome::Imported { .. }) => imported += 1,
                                        Ok(ImportOutcome::Existing { .. })
                                        | Ok(ImportOutcome::SkippedSuppressed)
                                        | Ok(ImportOutcome::SkippedSecret) => {}
                                        Err(error) => {
                                            errors.push(format!("{relative}: {error}"));
                                        }
                                    }
                                }
                                Ok::<_, String>((imported, errors))
                            })
                            .await;
                            let (imported_count, import_errors) = match imported {
                                Ok(Ok(value)) => value,
                                Ok(Err(error)) => (0, vec![error]),
                                Err(error) => (0, vec![format!("import task failed: {error}")]),
                            };
                            for error in &import_errors {
                                tracing::warn!(%error, "MindSpace capture observation import failed");
                            }
                            self.record_activity(
                                &scope,
                                MindSpaceActivity {
                                    kind: "capturing".into(),
                                    active: false,
                                    last_captured_range: Some((
                                        range.start_turn(),
                                        range.through_turn(),
                                    )),
                                    last_imported_observations: imported_count,
                                    last_error: import_errors.first().cloned(),
                                    ..Default::default()
                                },
                            );
                            tracing::info!(
                                from_turn = range.start_turn(),
                                through_turn = range.through_turn(),
                                files = %relative_files.join(","),
                                imported = imported_count,
                                "MindSpace capture committed"
                            );
                        }
                        Ok(Err(error)) => {
                            let detail = error.to_string();
                            crate::memory::capture::fail_lease(&store, &lease, &detail, false)
                                .await;
                            self.record_activity(
                                &scope,
                                MindSpaceActivity {
                                    kind: "failed".into(),
                                    active: false,
                                    last_error: Some(detail),
                                    ..Default::default()
                                },
                            );
                            break;
                        }
                        Err(error) => {
                            let detail = format!("MindSpace capture commit task failed: {error}");
                            crate::memory::capture::fail_lease(&store, &lease, &detail, false)
                                .await;
                            self.record_activity(
                                &scope,
                                MindSpaceActivity {
                                    kind: "failed".into(),
                                    active: false,
                                    last_error: Some(detail),
                                    ..Default::default()
                                },
                            );
                            break;
                        }
                    }
                }
                Err(crate::memory::capture::ExtractionError::Cancelled) => {
                    crate::memory::capture::release_cancelled(&store, &lease).await;
                    break;
                }
                Err(crate::memory::capture::ExtractionError::Failure(failure)) => {
                    crate::memory::capture::fail_lease(
                        &store,
                        &lease,
                        &failure.detail,
                        failure.terminal,
                    )
                    .await;
                    self.record_activity(
                        &scope,
                        MindSpaceActivity {
                            kind: "failed".into(),
                            active: false,
                            last_error: Some(failure.detail),
                            ..Default::default()
                        },
                    );
                    if failure.terminal
                        || lease.job.attempt >= crate::memory::capture::MAX_CAPTURE_ATTEMPTS
                    {
                        break;
                    }
                    break;
                }
            }
        }
        self.record_activity(
            &scope,
            MindSpaceActivity {
                kind: "capturing".into(),
                active: false,
                ..Default::default()
            },
        );
        // Complete any commit/import window left by a crash or failed import.
        let binding_clone = binding.clone();
        match tokio::task::spawn_blocking(move || Self::import_inbox_blocking(&binding_clone)).await
        {
            Ok(Ok((imported, _, errors))) => {
                if imported > 0 {
                    produced = true;
                    self.record_activity(
                        &scope,
                        MindSpaceActivity {
                            last_imported_observations: imported,
                            ..Default::default()
                        },
                    );
                }
                for error in errors {
                    tracing::warn!(%error, "MindSpace inbox import recovery failed");
                }
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "MindSpace inbox import recovery failed");
            }
            Err(error) => {
                tracing::warn!(%error, "MindSpace inbox import recovery task failed");
            }
        }
        produced
    }

    /// Evaluate eligibility and start one automatic Dream worker.
    pub(crate) async fn kick_automatic_dream(
        &self,
        binding: ResolvedBinding,
        db: Database,
        session_id: SessionId,
        model: ModelRef,
        bypass_eligibility: bool,
        reason: &'static str,
    ) {
        let settings = self.settings();
        if !settings.enabled || !settings.auto_dream {
            return;
        }
        let binding_clone = binding.clone();
        let eligible = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let store = Self::open_consolidation(&binding_clone.capture_root)?;
            let has_pending = store
                .has_pending_external_plan()
                .map_err(|error| error.to_string())?;
            if has_pending {
                return Ok(true);
            }
            let eligibility = store
                .on_capture_completed(
                    leveler_core::now().timestamp(),
                    DreamEligibilityConfig {
                        min_pending_count: settings.dream_min_pending.max(1),
                        max_pending_age: DREAM_MAX_PENDING_AGE,
                    },
                )
                .map_err(|error| error.to_string())?;
            if bypass_eligibility {
                return Ok(eligibility.pending_count > 0 || has_pending);
            }
            Ok(matches!(
                eligibility.disposition,
                leveler_memory::DreamTriggerDisposition::Ready
            ))
        })
        .await;
        let eligible = match eligible {
            Ok(Ok(eligible)) => eligible,
            Ok(Err(error)) => {
                tracing::warn!(%error, "MindSpace Dream eligibility failed");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "MindSpace Dream eligibility task failed");
                return;
            }
        };
        if !eligible {
            return;
        }
        let Some(cancel) = self.acquire_dream_worker().await else {
            return;
        };
        let runtime = self.clone();
        tokio::spawn(async move {
            let outcome = runtime
                .execute_dream(&binding, &db, &session_id, &model, &cancel, reason)
                .await;
            match outcome {
                Ok(Some((ids, observations, decisions))) => {
                    runtime.record_activity(
                        session_id.as_str(),
                        MindSpaceActivity {
                            kind: "dreaming".into(),
                            active: false,
                            last_dream_at: Some(leveler_core::now().timestamp()),
                            last_proposal_ids: ids,
                            last_imported_observations: observations,
                            last_plan_decisions: Some(decisions),
                            ..Default::default()
                        },
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "MindSpace Dream failed");
                    runtime.record_activity(
                        session_id.as_str(),
                        MindSpaceActivity {
                            kind: "failed".into(),
                            active: false,
                            last_error: Some(error),
                            ..Default::default()
                        },
                    );
                }
            }
            runtime.release_dream_worker().await;
        });
    }

    async fn execute_dream(
        &self,
        binding: &ResolvedBinding,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        cancel: &CancellationToken,
        _reason: &'static str,
    ) -> Result<Option<(Vec<String>, usize, serde_json::Value)>, String> {
        let binding = binding.clone();
        let scope = session_id.as_str().to_owned();
        self.record_activity(
            &scope,
            MindSpaceActivity {
                kind: "dreaming".into(),
                active: true,
                ..Default::default()
            },
        );
        let open_root = binding.capture_root.clone();
        let store = tokio::task::spawn_blocking(move || Self::open_consolidation(&open_root))
            .await
            .map_err(|error| format!("MindSpace Dream store task failed: {error}"))??;
        let owner = format!("{}-{}", std::process::id(), leveler_core::new_uuid_string());
        let claim_store = store.clone();
        let lease = tokio::task::spawn_blocking(move || {
            claim_store.claim(&DreamClaimRequest {
                owner,
                now: leveler_core::now().timestamp(),
                duration: DREAM_LEASE,
            })
        })
        .await
        .map_err(|error| format!("MindSpace Dream claim task failed: {error}"))?
        .map_err(|error| error.to_string())?;
        let Some(lease) = lease else {
            return Ok(None);
        };

        let result = self
            .execute_dream_lease(&store, &lease, &binding, db, session_id, model, cancel)
            .await;
        if let Err(error) = &result {
            let release_store = store.clone();
            let release_lease = lease.clone();
            let detail = error.clone();
            let now = leveler_core::now().timestamp();
            let _ = tokio::task::spawn_blocking(move || {
                release_store.fail_retryable(&release_lease, now, &detail)
            })
            .await;
        }
        self.record_activity(
            &scope,
            MindSpaceActivity {
                kind: "dreaming".into(),
                active: false,
                ..Default::default()
            },
        );
        result.map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_dream_lease(
        &self,
        store: &Arc<ConsolidationStore>,
        lease: &ConsolidationLease,
        binding: &ResolvedBinding,
        db: &Database,
        session_id: &SessionId,
        model: &ModelRef,
        cancel: &CancellationToken,
    ) -> Result<(Vec<String>, usize, serde_json::Value), String> {
        if cancel.is_cancelled() {
            return Err("MindSpace Dream cancelled".to_owned());
        }
        // Immutable task language snapshot: config changes during this task
        // affect later tasks only.
        let language = Language::resolve(self.config.snapshot().loaded.lang.as_deref());
        // Repair commit -> import crash window before reading claimed files.
        let binding_import = binding.clone();
        match tokio::task::spawn_blocking(move || Self::import_inbox_blocking(&binding_import))
            .await
        {
            Ok(Ok((imported, _, errors))) => {
                if imported > 0 {
                    tracing::info!(imported, "MindSpace recovery imported pending observations");
                }
                for error in errors {
                    tracing::warn!(%error, "MindSpace Dream inbox import failed");
                }
            }
            Ok(Err(error)) => return Err(error),
            Err(error) => return Err(format!("MindSpace Dream inbox task failed: {error}")),
        }

        // Crash recovery: a persisted external plan is resumed without asking
        // the model again. The lease itself was reclaimed by ConsolidationStore.
        let now = leveler_core::now().timestamp();
        let resume_store = store.clone();
        let resume_lease = lease.clone();
        let existing_plan =
            tokio::task::spawn_blocking(move || resume_store.external_plan(&resume_lease, now))
                .await
                .map_err(|error| format!("MindSpace Dream plan probe task failed: {error}"))?
                .map_err(|error| error.to_string())?;

        let (plan, already_persisted) = if let Some(plan_json) = existing_plan {
            let plan: dream::StoredPlan = serde_json::from_str(&plan_json)
                .map_err(|error| format!("persisted MindSpace plan is invalid: {error}"))?;
            (plan, true)
        } else {
            // Build claimed observation snapshot from the lease and state.
            let binding_snapshot = binding.clone();
            let lease_snapshot = lease.clone();
            let claimed = tokio::task::spawn_blocking(move || {
                let service = MindSpaceService::open_existing(
                    &binding_snapshot.config,
                    Some(&binding_snapshot.space_id),
                )
                .map_err(|error| error.to_string())?;
                let mut claimed = Vec::new();
                for observation in &lease_snapshot.observations {
                    let absolute = binding_snapshot
                        .capture_root
                        .join(&observation.relative_path);
                    let relative = observation.relative_path.to_string_lossy().replace('\\', "/");
                    let parsed = match observation::parse_capture_observation(
                        &absolute,
                        &binding_snapshot.space_id,
                    ) {
                        Ok(parsed) => parsed,
                        Err(error) => {
                            tracing::warn!(%error, "MindSpace Dream skipped unreadable observation");
                            continue;
                        }
                    };
                    if let Some(stored) = service
                        .state()
                        .get_observation(&binding_snapshot.space_id, &parsed.observation_id)
                        .map_err(|error| error.to_string())?
                    {
                        if matches!(
                            stored.status,
                            ObservationStatus::Forgotten | ObservationStatus::Rejected
                        ) {
                            continue;
                        }
                        claimed.push(dream::ClaimedObservationInfo {
                            relative_path: relative,
                            observation: stored,
                        });
                    }
                }
                Ok::<_, String>(claimed)
            })
            .await
            .map_err(|error| format!("MindSpace Dream snapshot task failed: {error}"))??;

            let binding_mark = binding.clone();
            let lease_mark = lease.clone();
            let claimed_mark = claimed.clone();
            tokio::task::spawn_blocking(move || {
                let service = MindSpaceService::open_existing(
                    &binding_mark.config,
                    Some(&binding_mark.space_id),
                )
                .map_err(|error| error.to_string())?;
                dream::mark_observations_claimed(&service, &claimed_mark, &lease_mark.operation_id)
            })
            .await
            .map_err(|error| format!("MindSpace Dream claim mark task failed: {error}"))??;

            if claimed.is_empty() {
                (
                    dream::StoredPlan {
                        schema_version: 2,
                        operation_id: lease.operation_id.clone(),
                        prompt_version: Some(organizer::ORGANIZER_PROMPT_VERSION.to_owned()),
                        evolution_prompt_version: Some(
                            organizer::EVOLUTION_PROMPT_VERSION.to_owned(),
                        ),
                        language: Some(language.as_str().to_owned()),
                        proposals: Vec::new(),
                        assessments: Vec::new(),
                    },
                    false,
                )
            } else {
                let binding_payload = binding.clone();
                let claimed_payload = claimed.clone();
                let session_for_payload = session_id.clone();
                let payload = tokio::task::spawn_blocking(move || {
                    let service = MindSpaceService::open_existing(
                        &binding_payload.config,
                        Some(&binding_payload.space_id),
                    )
                    .map_err(|error| error.to_string())?;
                    organizer::build_payload(
                        &service,
                        &session_for_payload,
                        &claimed_payload,
                        language,
                    )
                })
                .await
                .map_err(|error| format!("MindSpace Dream payload task failed: {error}"))??;
                let registry = self.config.snapshot().registry.clone();
                let raw =
                    dream::request_plan(&registry, model, db, session_id, &payload, cancel).await?;
                let now_text = now_utc_rfc3339();
                let normalize_binding = binding.clone();
                let normalize_claimed = claimed.clone();
                let normalize_model = model.clone();
                let normalize_session = session_id.clone();
                let operation_id = lease.operation_id.clone();
                let plan = tokio::task::spawn_blocking(move || {
                    let service = MindSpaceService::open_existing(
                        &normalize_binding.config,
                        Some(&normalize_binding.space_id),
                    )
                    .map_err(|error| error.to_string())?;
                    organizer::normalize_plan(
                        &service,
                        &operation_id,
                        &normalize_session,
                        &normalize_model,
                        raw,
                        &normalize_claimed,
                        language,
                        &now_text,
                    )
                })
                .await
                .map_err(|error| format!("MindSpace Dream normalize task failed: {error}"))??;
                (plan, false)
            }
        };

        if !already_persisted {
            let plan_json = serde_json::to_string(&plan).map_err(|error| error.to_string())?;
            let persist_store = store.clone();
            let persist_lease = lease.clone();
            let now = leveler_core::now().timestamp();
            tokio::task::spawn_blocking(move || {
                persist_store.persist_external_plan(
                    &persist_lease,
                    "mkp-proposals-v1",
                    &plan_json,
                    now,
                )
            })
            .await
            .map_err(|error| format!("MindSpace plan persist task failed: {error}"))?
            .map_err(|error| error.to_string())?;
        }

        let apply_binding = binding.clone();
        let apply_plan = plan.clone();
        let apply_claimed = {
            // Re-read claimed info for settling observations; files are still
            // present until complete_external_plan archives them.
            let binding_snapshot = binding.clone();
            let lease_snapshot = lease.clone();
            tokio::task::spawn_blocking(move || {
                let service = MindSpaceService::open_existing(
                    &binding_snapshot.config,
                    Some(&binding_snapshot.space_id),
                )
                .map_err(|error| error.to_string())?;
                let mut claimed = Vec::new();
                for observation in &lease_snapshot.observations {
                    let absolute = binding_snapshot
                        .capture_root
                        .join(&observation.relative_path);
                    let relative = observation
                        .relative_path
                        .to_string_lossy()
                        .replace('\\', "/");
                    let Ok(parsed) = observation::parse_capture_observation(
                        &absolute,
                        &binding_snapshot.space_id,
                    ) else {
                        continue;
                    };
                    if let Some(stored) = service
                        .state()
                        .get_observation(&binding_snapshot.space_id, &parsed.observation_id)
                        .map_err(|error| error.to_string())?
                    {
                        claimed.push(dream::ClaimedObservationInfo {
                            relative_path: relative,
                            observation: stored,
                        });
                    }
                }
                Ok::<_, String>(claimed)
            })
            .await
            .map_err(|error| format!("MindSpace Dream settle snapshot task failed: {error}"))??
        };
        let now_text = now_utc_rfc3339();
        let apply_store = store.clone();
        let apply_lease_complete = lease.clone();
        let apply_operation_id = lease.operation_id.clone();
        let settled = tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing(
                &apply_binding.config,
                Some(&apply_binding.space_id),
            )
            .map_err(|error| error.to_string())?;
            let outcome = dream::apply_stored_plan(&service, &apply_plan, &now_text)?;
            let issues_recorded = dream::record_plan_issues(&service, &apply_plan, &now_text)?;
            if issues_recorded > 0 {
                tracing::info!(
                    issues_recorded,
                    "MindSpace Dream recorded defer/conflict attention items"
                );
            }
            let cited: BTreeSet<String> = dream::cited_ids(&apply_plan);
            let assessment_cited: BTreeSet<String> = dream::assessment_cited_ids(&apply_plan);
            dream::settle_observations(
                &service,
                &apply_claimed,
                &cited,
                &assessment_cited,
                &apply_operation_id,
                outcome.proposal_ids.is_empty(),
            )?;
            let now = leveler_core::now().timestamp();
            let completed = apply_store
                .complete_external_plan(&apply_lease_complete, now)
                .map_err(|error| error.to_string())?;
            if service
                .auto_commit_low_auto_enabled()
                .map_err(|error| error.to_string())?
            {
                match service.auto_commit_low_auto(16, &now_text) {
                    Ok(report) => {
                        tracing::info!(
                            attempted = report.attempted,
                            applied = report.applied.len(),
                            conflicted = report.conflicted.len(),
                            failed = report.failed.len(),
                            "MindSpace low_auto policy commit pass finished"
                        );
                    }
                    Err(error) => {
                        let detail = error.to_string();
                        tracing::warn!(%detail, "MindSpace low_auto policy commit pass failed");
                        let _ = service.state().record_audit(
                            Some(&service.space().space_id),
                            Some("policy-auto"),
                            "auto_commit_failed",
                            Some("space"),
                            Some(&service.space().space_id),
                            Some(&serde_json::json!({"error": detail})),
                            &now_text,
                        );
                    }
                }
            }
            let summary = dream::plan_summary(&apply_plan);
            Ok::<_, String>((outcome, completed.observation_count, summary))
        })
        .await
        .map_err(|error| format!("MindSpace Dream apply task failed: {error}"))??;
        let _ = (session_id, now);
        Ok((settled.0.proposal_ids, settled.1, settled.2))
    }

    /// Startup/restart compensation. Scans claimable capture jobs and resumes
    /// durable Dream plans; never creates an uninitialized Space.
    pub(crate) async fn recover(&self, model: &ModelRef) {
        let binding = match self.resolve_binding() {
            Ok(Some(binding)) => binding,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "MindSpace recovery skipped: backend unavailable");
                return;
            }
        };
        self.spawn_scheduler();
        self.ensure_watcher_task(binding.clone());
        let binding_r3 = binding.clone();
        let r3_recovery = tokio::task::spawn_blocking(move || -> Result<String, String> {
            let service =
                MindSpaceService::open_existing(&binding_r3.config, Some(&binding_r3.space_id))
                    .map_err(|error| error.to_string())?;
            let now = now_utc_rfc3339();
            let recovered_issues = service
                .state()
                .recover_interrupted_reassessments(&service.space().space_id, &now)
                .map_err(|error| error.to_string())?
                .len();
            let auto = if service
                .auto_commit_low_auto_enabled()
                .map_err(|error| error.to_string())?
            {
                let report = service
                    .auto_commit_low_auto(16, &now)
                    .map_err(|error| error.to_string())?;
                format!(
                    "auto_commit applied={} conflicted={} failed={}",
                    report.applied.len(),
                    report.conflicted.len(),
                    report.failed.len()
                )
            } else {
                "auto_commit=disabled".to_owned()
            };
            Ok(format!("reassessment_recovered={recovered_issues} {auto}"))
        })
        .await;
        match r3_recovery {
            Ok(Ok(report)) => tracing::info!(%report, "MindSpace R3 recovery pass finished"),
            Ok(Err(error)) => tracing::warn!(%error, "MindSpace R3 recovery pass failed"),
            Err(error) => tracing::warn!(%error, "MindSpace R3 recovery task failed"),
        }
        let binding_import = binding.clone();
        let imported =
            tokio::task::spawn_blocking(move || Self::import_inbox_blocking(&binding_import)).await;
        match imported {
            Ok(Ok((imported_count, _, errors))) => {
                if imported_count > 0 {
                    tracing::info!(
                        imported_count,
                        "MindSpace recovery imported pending observations"
                    );
                }
                for error in errors {
                    tracing::warn!(%error, "MindSpace recovery inbox import failed");
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "MindSpace recovery inbox import failed"),
            Err(error) => tracing::warn!(%error, "MindSpace recovery inbox import task failed"),
        }
        let db = match Database::connect(&self.database_path).await {
            Ok(db) => db,
            Err(error) => {
                tracing::warn!(%error, "MindSpace recovery could not open the session database");
                return;
            }
        };
        if self.settings().auto_capture {
            let binding_scan = binding.clone();
            let now = leveler_core::now().timestamp();
            let sessions = tokio::task::spawn_blocking(move || {
                let store = Self::open_capture_store(&binding_scan.capture_layout)?;
                store
                    .sessions_with_claimable_jobs(now, CAPTURE_RECOVERY_SESSION_LIMIT)
                    .map_err(|error| error.to_string())
            })
            .await;
            match sessions {
                Ok(Ok(sessions)) => {
                    for session in sessions {
                        self.kick_capture_worker(
                            binding.clone(),
                            db.clone(),
                            SessionId::new(session),
                            model.clone(),
                        );
                    }
                }
                Ok(Err(error)) => tracing::warn!(%error, "MindSpace capture recovery scan failed"),
                Err(error) => {
                    tracing::warn!(%error, "MindSpace capture recovery scan task failed")
                }
            }
        }
        // Resume any durable external plan or due automatic Dream.
        let binding_dream = binding.clone();
        let pending_hint = tokio::task::spawn_blocking(move || {
            let store = Self::open_consolidation(&binding_dream.capture_root)?;
            let pending = store
                .has_pending_external_plan()
                .map_err(|error| error.to_string())?;
            let inbox_dir = binding_dream
                .capture_root
                .join(&binding_dream.capture_layout.inbox_relative);
            let mut session_hint = None;
            if let Ok(entries) = std::fs::read_dir(&inbox_dir) {
                let mut paths: Vec<_> = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .collect();
                paths.sort();
                for path in paths {
                    if let Ok(parsed) =
                        observation::parse_capture_observation(&path, &binding_dream.space_id)
                    {
                        session_hint = Some(parsed.session_id);
                        break;
                    }
                }
            }
            Ok::<_, String>((pending, session_hint))
        })
        .await;
        if let Ok(Ok((pending, session_hint))) = pending_hint
            && (pending || session_hint.is_some())
            && let Some(session_id) = session_hint
        {
            self.kick_automatic_dream(
                binding,
                db,
                SessionId::new(session_id),
                model.clone(),
                pending,
                "restart-recovery",
            )
            .await;
        }
    }

    fn spawn_scheduler(&self) {
        if self.scheduler_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let runtime = self.clone();
        let token = CancellationToken::new();
        let scheduler_token = self.scheduler_token.clone();
        let interval_secs = self.settings().idle_secs.clamp(1, 60).div_ceil(3).max(1);
        tokio::spawn(async move {
            {
                let mut slot = scheduler_token.lock().await;
                *slot = Some(token.clone());
            }
            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            loop {
                tokio::select! {
                    biased;
                    () = token.cancelled() => break,
                    _ = ticker.tick() => {
                        let _ = runtime.run_scheduled_tick(leveler_core::now().timestamp()).await;
                    }
                }
            }
            runtime.scheduler_started.store(false, Ordering::SeqCst);
        });
    }

    /// One scheduler tick: daily/weekly maintenance (persisted schedule
    /// markers) and the ~idle_secs automatic Dream trigger. Exposed on
    /// `Application` so tests and hosts can drive the same logic deterministically.
    pub(crate) async fn run_scheduled_tick(
        &self,
        now_unix: i64,
    ) -> Result<Vec<&'static str>, String> {
        let binding = match self.resolve_binding() {
            Ok(Some(binding)) => binding,
            Ok(None) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut actions = Vec::new();
        let binding_maintenance = binding.clone();
        let maintenance =
            tokio::task::spawn_blocking(move || -> Result<Vec<&'static str>, String> {
                let service = MindSpaceService::open_existing(
                    &binding_maintenance.config,
                    Some(&binding_maintenance.space_id),
                )
                .map_err(|error| error.to_string())?;
                let state = service.state();
                let space_id = &binding_maintenance.space_id;
                let now_text = chrono::DateTime::<chrono::Utc>::from_timestamp(now_unix, 0)
                    .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                    .unwrap_or_else(now_utc_rfc3339);
                let mut actions = Vec::new();
                for (kind, key_suffix, period) in [
                    ("daily", "daily", DAILY_SECS),
                    ("weekly", "weekly", WEEKLY_SECS),
                ] {
                    let key = format!("schedule_{key_suffix}_at.{space_id}");
                    let previous = state
                        .get_meta(&key)
                        .map_err(|error| error.to_string())?
                        .and_then(|value| value.parse::<i64>().ok());
                    match previous {
                        None => {
                            state
                                .set_meta(&key, &now_unix.to_string())
                                .map_err(|error| error.to_string())?;
                        }
                        Some(previous) if now_unix.saturating_sub(previous) >= period => {
                            service.reconcile().map_err(|error| error.to_string())?;
                            state
                                .set_meta(&key, &now_unix.to_string())
                                .map_err(|error| error.to_string())?;
                            state
                                .record_audit(
                                    Some(space_id),
                                    Some("system"),
                                    &format!("scheduled_{kind}"),
                                    Some("space"),
                                    Some(space_id),
                                    Some(&json!({"ran_at": now_unix})),
                                    &now_text,
                                )
                                .map_err(|error| error.to_string())?;
                            actions.push(kind);
                        }
                        Some(_) => {}
                    }
                }
                Ok(actions)
            })
            .await
            .map_err(|error| format!("MindSpace scheduled maintenance task failed: {error}"))??;
        actions.extend(maintenance);

        let settings = self.settings();
        let idle_elapsed = leveler_core::now().timestamp().saturating_sub(
            *self
                .last_activity_at
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let idle_due = idle_elapsed >= i64::try_from(settings.idle_secs).unwrap_or(i64::MAX);
        let daily_or_weekly_due = actions
            .iter()
            .any(|action| matches!(*action, "daily" | "weekly"));
        if settings.auto_dream && (idle_due || daily_or_weekly_due) {
            let session_hint_binding = binding.clone();
            let hint = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
                let inbox = session_hint_binding
                    .capture_root
                    .join(&session_hint_binding.capture_layout.inbox_relative);
                let entries = match std::fs::read_dir(&inbox) {
                    Ok(entries) => entries,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(error.to_string()),
                };
                let mut paths: Vec<_> = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .collect();
                paths.sort();
                for path in paths {
                    if let Ok(parsed) = observation::parse_capture_observation(
                        &path,
                        &session_hint_binding.space_id,
                    ) {
                        return Ok(Some(parsed.session_id));
                    }
                }
                Ok(None)
            })
            .await
            .map_err(|error| format!("MindSpace scheduler inbox task failed: {error}"))??;
            if let Some(session_id) = hint {
                let db = Database::connect(&self.database_path)
                    .await
                    .map_err(|error| error.to_string())?;
                let model = self.default_model_for_scheduler(&db).await?;
                self.kick_automatic_dream(
                    binding,
                    db,
                    SessionId::new(session_id),
                    model,
                    true,
                    if daily_or_weekly_due {
                        "scheduled"
                    } else {
                        "idle"
                    },
                )
                .await;
                actions.push(if daily_or_weekly_due {
                    "scheduled-dream"
                } else {
                    "idle-dream"
                });
            }
        }
        Ok(actions)
    }

    async fn default_model_for_scheduler(&self, db: &Database) -> Result<ModelRef, String> {
        let snapshot = self.config.snapshot();
        if let Some(default) = snapshot.loaded.default_model.as_deref()
            && let Some(model) = ModelRef::parse(default)
        {
            return Ok(model);
        }
        let sessions = leveler_storage::SessionRepository::new(db)
            .list()
            .await
            .map_err(|error| error.to_string())?;
        if let Some(session) = sessions.first()
            && let Some(model) = session.model.as_deref()
            && let Some(model) = ModelRef::parse(model)
        {
            return Ok(model);
        }
        snapshot
            .loaded
            .models
            .first()
            .map(|entry| ModelRef::new(entry.profile.provider.as_str(), entry.profile.id.as_str()))
            .ok_or_else(|| "no configured model is available for MindSpace scheduling".to_owned())
    }

    /// Render the bounded recall brief for a session prompt, or `None` when
    /// MindSpace is not the active backend or no verified hit exists.
    pub(crate) async fn prompt_brief(
        &self,
        session_scope: Option<&str>,
        recall_query: Option<&str>,
    ) -> Option<Arc<str>> {
        self.prompt_brief_as(session_scope, None, recall_query)
            .await
    }

    /// Recall brief rendered for a trusted principal. `None` principal is the
    /// owner. A restricted principal skips document-asset recall.
    pub(crate) async fn prompt_brief_as(
        &self,
        session_scope: Option<&str>,
        principal_scope: Option<(&str, &[String])>,
        recall_query: Option<&str>,
    ) -> Option<Arc<str>> {
        let session_scope = session_scope?;
        // The persistent principal is shared with the parent. A Worker can
        // narrow that grant, never replace it for other concurrent sessions.
        let (principal, prefixes) = match principal_scope {
            None => (None, None),
            Some((_, [])) => return None,
            Some((id, paths)) => (
                Some(id.to_owned()),
                (!paths.iter().any(|path| path == "*")).then(|| paths.to_vec()),
            ),
        };
        let binding = self.resolve_binding().ok().flatten()?;
        let settings = self.settings();
        let mut query = recall_query
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map(|query| {
                let mut end = query.len().min(512);
                while !query.is_char_boundary(end) {
                    end -= 1;
                }
                query[..end].to_owned()
            });
        if query.is_none() {
            let db = Database::connect(&self.database_path).await.ok()?;
            let session_id = SessionId::new(session_scope.to_owned());
            query = recall::latest_user_query(&db, &session_id).await;
        }
        let query = query?;
        let session_for_blocking = session_scope.to_owned();
        tokio::task::spawn_blocking(move || {
            let service = MindSpaceService::open_existing_as(
                &binding.config,
                Some(&binding.space_id),
                principal.as_deref(),
            )
            .map_err(|error| error.to_string())?;
            match recall::render_recall_brief_with_assets(
                &service,
                &session_for_blocking,
                &query,
                settings.recall_limit,
                settings.recall_max_bytes,
                prefixes.as_deref(),
            ) {
                Ok(brief) => Ok(brief),
                Err(first_error) if first_error.contains("index") => {
                    // The index is derived and rebuildable. Repair a missing
                    // or stale index before giving up on turn recall.
                    service
                        .rebuild_index()
                        .map_err(|error| format!("{first_error}; rebuild failed: {error}"))?;
                    recall::render_recall_brief_with_assets(
                        &service,
                        &session_for_blocking,
                        &query,
                        settings.recall_limit,
                        settings.recall_max_bytes,
                        prefixes.as_deref(),
                    )
                }
                Err(error) => Err(error),
            }
        })
        .await
        .ok()?
        .ok()?
    }

    /// Synchronize one Bot principal's AccessPolicy rules on every registered
    /// Space with its configured read/write prefixes. A narrowed config removes
    /// old rules in the same write. Safe to call when MindSpace is disabled or
    /// not initialized; the next enabled recall/write synchronizes again.
    pub(crate) fn sync_bot_access_policy(
        &self,
        principal_id: &str,
        read_prefixes: &[String],
        write_prefixes: &[String],
    ) -> Result<(), String> {
        if !self.enabled() {
            return Ok(());
        }
        let settings = self.settings();
        let config = self.resolved_config(&settings)?;
        let state_db = config.state_db_path();
        if !state_db.is_file() {
            return Ok(());
        }
        let state = StateStore::open_existing(&state_db)
            .map_err(|error| format!("MindSpace state unavailable: {error}"))?;
        let now = now_utc_rfc3339();
        for space in state
            .list_spaces()
            .map_err(|error| format!("MindSpace spaces unavailable: {error}"))?
        {
            let Some(policy_id) = space.default_policy_id.as_deref() else {
                continue;
            };
            let Some(mut policy) = state
                .get_access_policy(policy_id)
                .map_err(|error| format!("MindSpace access policy unavailable: {error}"))?
            else {
                continue;
            };
            let before = policy.clone();
            policy.rules.retain(|rule| rule.subject.id != principal_id);
            for prefix in read_prefixes {
                let resource_prefix = (prefix != "*").then(|| prefix.clone());
                policy.rules.push(leveler_mindspace::model::AccessRule {
                    subject: leveler_mindspace::model::AccessSubject {
                        kind: "principal".to_owned(),
                        id: principal_id.to_owned(),
                    },
                    actions: vec!["read".to_owned()],
                    resource_prefix,
                });
            }
            for prefix in write_prefixes {
                let resource_prefix = (prefix != "*").then(|| prefix.clone());
                policy.rules.push(leveler_mindspace::model::AccessRule {
                    subject: leveler_mindspace::model::AccessSubject {
                        kind: "principal".to_owned(),
                        id: principal_id.to_owned(),
                    },
                    actions: vec!["write".to_owned()],
                    resource_prefix,
                });
            }
            if policy != before {
                state
                    .insert_access_policy(&now, &policy)
                    .map_err(|error| format!("MindSpace access policy update failed: {error}"))?;
            }
        }
        Ok(())
    }

    /// Resolve the concrete Vault roots a Bot may read for command read
    /// confinement. Returns `(vault_root, allowed_roots, has_global_read)`.
    /// `None` when MindSpace is not enabled or no Space is bound.
    pub(crate) fn bot_knowledge_roots(
        &self,
        read_prefixes: &[String],
    ) -> Option<(PathBuf, Vec<PathBuf>, bool)> {
        let binding = self.resolve_binding().ok().flatten()?;
        let vault = dunce::canonicalize(&binding.config.vault_path)
            .unwrap_or_else(|_| binding.config.vault_path.clone());
        if read_prefixes.iter().any(|prefix| prefix == "*") {
            return Some((vault.clone(), vec![vault], true));
        }
        let mut roots = Vec::new();
        for prefix in read_prefixes {
            let relative = prefix.trim_end_matches('/');
            let candidate = vault.join(relative);
            let resolved = dunce::canonicalize(&candidate).unwrap_or(candidate);
            if !resolved.starts_with(&vault) {
                continue;
            }
            let root = if resolved.is_file() {
                resolved.parent().map(Path::to_path_buf).unwrap_or(resolved)
            } else {
                resolved
            };
            if !roots.iter().any(|existing| existing == &root) {
                roots.push(root);
            }
        }
        Some((vault, roots, false))
    }

    /// Remember a note under an explicit trusted principal. The existing
    /// AccessPolicy write gate is enforced inside `create_user_note`.
    pub(crate) fn remember_active_as(
        &self,
        principal_id: &str,
        write_scope: &[String],
        session_id: Option<&str>,
        content: &str,
    ) -> leveler_client_protocol::UiMindSpaceActionResult {
        let body = content.trim();
        if body.is_empty() {
            return projection::action_failed("remember_note", "note is empty");
        }
        let opened = match self.open_service_for_space(None) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("remember_note", error),
        };
        use leveler_mindspace::user::{UserNoteDraft, create_user_note};

        // The default destination of a remembered note is the Vault Inbox.
        // Apply the session ceiling before the existing principal write gate.
        let inbox =
            leveler_mindspace::layout::VaultSystemDir::Inbox.dir_name(opened.service.layout());
        if !write_scope
            .iter()
            .any(|p| p == "*" || p.strip_suffix('/') == Some(inbox))
        {
            return projection::action_failed(
                "remember_note",
                "forbidden: the Inbox is outside this session's knowledge write scope",
            );
        }
        let now = now_utc_rfc3339();
        let language = Language::resolve(self.config.snapshot().loaded.lang.as_deref());
        let (title, filename) = r3::remember_title_and_filename(body, language, &now);
        match create_user_note(
            &opened.service,
            UserNoteDraft {
                directory: None,
                filename: Some(filename),
                title,
                content: body.to_owned(),
            },
            principal_id,
            session_id,
            &now,
        ) {
            Ok(outcome) => r3::user_outcome_action("remember_note", outcome),
            Err(error) => projection::action_failed_error("remember_note", &error),
        }
    }
}

impl crate::Application {
    /// The single knowledge backend selected for this workspace/session.
    pub fn knowledge_backend(&self) -> &'static str {
        self.mindspace.route(None).backend.as_str()
    }

    /// Backend, reason and Space id for diagnostics and acceptance.
    pub fn knowledge_route_detail(&self) -> serde_json::Value {
        let route = self.mindspace.route(None);
        serde_json::json!({
            "backend": route.backend.as_str(),
            "reason": route.reason,
            "space_id": route.space_id,
            "mindspace_enabled": self.mindspace.enabled(),
            "output_language": self.knowledge_output_language(),
            "vault_layout": self.mindspace.layout_name(),
        })
    }

    /// Effective generated-content language snapshot for new MindSpace work.
    pub fn knowledge_output_language(&self) -> &'static str {
        Language::resolve(self.config.snapshot().loaded.lang.as_deref()).as_str()
    }

    /// Content-free activity for a session's MindSpace workers.
    pub fn mindspace_activity_json(&self, session_scope: &str) -> serde_json::Value {
        serde_json::to_value(self.mindspace.activity(session_scope))
            .unwrap_or_else(|_| serde_json::json!({}))
    }

    pub(crate) fn mindspace(&self) -> &MindSpaceRuntime {
        &self.mindspace
    }

    /// Run one deterministic scheduling tick (daily/weekly maintenance and
    /// idle Dream trigger). The background scheduler and host entry points
    /// call the same function.
    pub async fn run_mindspace_schedule_tick(&self, now_unix: i64) -> Result<Vec<String>, String> {
        self.mindspace
            .run_scheduled_tick(now_unix)
            .await
            .map(|actions| actions.into_iter().map(str::to_owned).collect())
    }

    /// Start the bounded Vault watcher for the active MindSpace backend.
    /// Idempotent; production startup calls it from recovery as well.
    pub async fn start_mindspace_watcher(&self) -> Result<bool, String> {
        let binding = self
            .mindspace
            .resolve_binding()
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "MindSpace is disabled".to_owned())?;
        let already = self.mindspace.watcher_started.load(Ordering::SeqCst);
        self.mindspace.ensure_watcher_task(binding);
        Ok(!already)
    }

    /// Stop the watcher task and wait briefly for it to exit.
    pub async fn stop_mindspace_watcher(&self) {
        self.mindspace.stop_watcher().await;
    }

    /// Content-free watcher diagnostics for hosts/tests.
    pub fn mindspace_watcher_json(&self) -> serde_json::Value {
        serde_json::to_value(
            self.mindspace
                .watcher_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        )
        .unwrap_or_else(|_| serde_json::json!({}))
    }
}

#[cfg(test)]
mod capture_worker_slot_tests {
    use super::*;

    #[test]
    fn a_kick_during_worker_exit_requests_another_drain_instead_of_stranding_work() {
        let mut workers = HashMap::new();
        let first = begin_capture_worker(&mut workers, "session-1").expect("first worker");
        // A turn queues while the worker is still draining: kick must mark it
        // for another pass rather than returning and dropping the wake-up.
        assert!(begin_capture_worker(&mut workers, "session-1").is_none());
        let rerun = finish_or_rerun_capture_worker(&mut workers, "session-1")
            .expect("rerun keeps the slot and token");
        assert!(!rerun.is_cancelled());
        first.cancel();
        assert!(
            rerun.is_cancelled(),
            "rerun must reuse the same worker token"
        );
        // The rerun pass owns the slot but no second kick is pending yet.
        assert!(finish_or_rerun_capture_worker(&mut workers, "session-1").is_none());
        assert!(workers.is_empty());
        // Once the slot is gone, a new kick starts a fresh worker.
        assert!(begin_capture_worker(&mut workers, "session-1").is_some());
    }

    #[test]
    fn a_cancelled_worker_never_reruns_even_if_a_kick_landed() {
        let mut workers = HashMap::new();
        let token = begin_capture_worker(&mut workers, "session-1").expect("first worker");
        assert!(begin_capture_worker(&mut workers, "session-1").is_none());
        token.cancel();
        assert!(finish_or_rerun_capture_worker(&mut workers, "session-1").is_none());
        assert!(workers.is_empty());
    }
}
