//! The CodeLeveler half of the browser: everything the two protocols do NOT
//! own.
//!
//! Refs and generations, tab ownership between agent sessions, lazy start,
//! disconnect lifecycle, candidate selection, on-demand protocol verification
//! and capability negotiation. A backend below this line knows nothing about
//! any of it; this module never speaks CDP or WebDriver directly.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use leveler_core::EnvSnapshot;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::backend::{Act, BrowserBackend};
use crate::cdp::CdpBackend;
use crate::discover::{
    BrowserCandidate, BrowserConfiguration, BrowserSelection, CandidateStatus, DiscoveryReport,
    Launcher, discover_from_input_with_custom, fingerprint_now, select_product,
};
use crate::environment::{
    BrowserDefaultEnvironment, BrowserEnvironment, BrowserEnvironmentBinding,
    BrowserEnvironmentKind, BrowserEnvironmentRef, BrowserEnvironmentStatus, BrowserHostConfig,
    BrowserInstanceState, BrowserMode, binding_from_candidate, cleanup_ephemeral_profile,
    cleanup_stale_ephemeral, compare_versions, create_ephemeral_profile, environment_id_valid,
    is_child_scope, remove_managed_profile_data,
};
use crate::platform::DiscoveryInput;
use crate::verify::{
    BrowserCapabilities, BrowserIdentity, CapabilityState, ProbeOutcome, VerificationFailure,
    VerificationFailureKind, VerificationResult, VerificationState, VerificationStore,
};
use crate::webdriver::WebDriverBackend;
use crate::{
    ActionOutcome, BrowserCapabilityCandidate, BrowserCapabilityFact, BrowserError, BrowserProduct,
    BrowserResult, BrowserSessionId, BrowserSnapshot, BrowserStatus, InspectKind, InspectReport,
    ProductSource, SelectedTarget, TabId, TabInfo,
};

/// Snapshot output budget. Never truncates silently.
const MAX_SNAPSHOT_LINES: usize = 500;
const MAX_SNAPSHOT_CHARS: usize = 24_000;

/// One verification probe counter for isolated temporary profile directories.
static PROBE_PROFILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Generation values are partitioned into epochs so refs minted by an earlier
/// browser instance can never match a restarted instance that reuses the same
/// string tab ids. Within an epoch generations stay consecutive and readable
/// (`<generation>e<n>` format is unchanged).
const GENERATION_EPOCH_STRIDE: u64 = 1_000_000;

/// What one tab's refs are currently keyed to. `session: None` means the
/// page exists in the browser but has no structured ownership evidence yet;
/// no agent session may act on it (Full authority may).
struct TabState {
    session: Option<BrowserSessionId>,
    generation: u64,
}

struct TabLease {
    backend: Arc<dyn BrowserBackend>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
    generation: u64,
}

/// The live half of one browser instance: one browser process, its tabs and
/// who owns them.
struct Live {
    backend: Arc<dyn BrowserBackend>,
    identity: BrowserIdentity,
    capabilities: BrowserCapabilities,
    tabs: HashMap<TabId, TabState>,
    active: HashMap<BrowserSessionId, TabId>,
    /// First generation used by newly created tabs in this instance.
    generation_base: u64,
    /// Per-tab operation serialization: snapshot/act/navigate/reload/close on
    /// one tab never interleave; different tabs stay independent.
    tab_locks: HashMap<TabId, Arc<Mutex<()>>>,
    /// Set the moment the protocol connection drops. A live-looking status
    /// over a dead connection is the defect this field exists to prevent.
    disconnected: Option<String>,
}

/// Who owns one live browser instance.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InstanceOwner {
    /// Legacy single-profile API: all sessions share the historical browser,
    /// keeping the pre-R3 contract (tab ownership across sessions).
    SharedLegacy,
    /// One Agent browser scope owns this environment's instance.
    Session(BrowserSessionId),
    /// A user-requested manual open from Desktop/CLI (headed login / status).
    Manual(String),
}

impl InstanceOwner {
    fn label(&self) -> String {
        match self {
            Self::SharedLegacy => "shared".into(),
            Self::Session(session) => format!("session #{}", short_hash(session.as_str())),
            Self::Manual(label) => {
                let clean: String = label.chars().filter(|c| !c.is_control()).take(40).collect();
                if clean.trim().is_empty() {
                    "manual".into()
                } else {
                    clean.trim().to_string()
                }
            }
        }
    }

    fn session_matches(&self, session: &BrowserSessionId) -> bool {
        match self {
            Self::SharedLegacy => true,
            Self::Session(owner) => owner == session,
            Self::Manual(_) => false,
        }
    }
}

/// One live browser instance bound to one Host environment and owner.
struct Instance {
    env: BrowserEnvironment,
    owner: InstanceOwner,
    /// Set when the instance is removed/closed; operations holding this Arc
    /// can no longer commit after closure.
    closed: AtomicBool,
    live: Mutex<Live>,
}

/// Process-local usage state for one Agent browser scope.
#[derive(Default, Clone)]
struct SessionRuntime {
    /// Environment id currently selected by this scope.
    active_env: Option<String>,
    /// Persisted selection loaded from disk: `None` means no durable fact,
    /// `Some("temporary")` a fresh ephemeral environment, or a profile id.
    persisted_selection: Option<String>,
    /// Ephemeral selection hint -> environment id.
    ephemeral: HashMap<String, String>,
    /// Whether the durable selection was already consulted.
    loaded: bool,
}

/// Process-local coordinator for environments, instances and session scopes.
struct HostRuntime {
    /// Managed ephemeral root; `None` in the legacy single-profile API.
    ephemeral_root: Option<PathBuf>,
    /// True only for the legacy constructor that keeps shared single-live
    /// semantics for pre-R3 callers/tests.
    legacy_shared: bool,
    ephemeral_mode: std::sync::Mutex<BrowserMode>,
    default_environment: std::sync::Mutex<BrowserDefaultEnvironment>,
    environments: std::sync::RwLock<HashMap<String, BrowserEnvironment>>,
    ephemeral_envs: std::sync::RwLock<HashMap<String, BrowserEnvironment>>,
    instances: Mutex<HashMap<String, Arc<Instance>>>,
    start_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    sessions: Mutex<HashMap<BrowserSessionId, SessionRuntime>>,
    starting: std::sync::Mutex<HashSet<String>>,
    session_state_dir: std::sync::RwLock<Option<PathBuf>>,
    ephemeral_counter: AtomicU64,
    observed_versions: std::sync::Mutex<HashMap<String, String>>,
    version_observer: std::sync::RwLock<Option<Arc<dyn Fn(&str, &str) + Send + Sync>>>,
}

impl HostRuntime {
    fn legacy(_profile_dir: PathBuf) -> Self {
        Self {
            ephemeral_root: None,
            legacy_shared: true,
            ephemeral_mode: std::sync::Mutex::new(BrowserMode::Headless),
            default_environment: std::sync::Mutex::new(BrowserDefaultEnvironment::Persistent(
                "legacy".into(),
            )),
            environments: std::sync::RwLock::new(HashMap::new()),
            ephemeral_envs: std::sync::RwLock::new(HashMap::new()),
            instances: Mutex::new(HashMap::new()),
            start_locks: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            starting: std::sync::Mutex::new(HashSet::new()),
            session_state_dir: std::sync::RwLock::new(None),
            ephemeral_counter: AtomicU64::new(0),
            observed_versions: std::sync::Mutex::new(HashMap::new()),
            version_observer: std::sync::RwLock::new(None),
        }
    }

    fn hosted(config: &BrowserHostConfig) -> Self {
        let environments = config
            .environments
            .iter()
            .map(|env| (env.id.clone(), env.clone()))
            .collect();
        Self {
            ephemeral_root: Some(config.ephemeral_root.clone()),
            legacy_shared: false,
            ephemeral_mode: std::sync::Mutex::new(config.ephemeral_mode),
            default_environment: std::sync::Mutex::new(config.default_environment.clone()),
            environments: std::sync::RwLock::new(environments),
            ephemeral_envs: std::sync::RwLock::new(HashMap::new()),
            instances: Mutex::new(HashMap::new()),
            start_locks: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            starting: std::sync::Mutex::new(HashSet::new()),
            session_state_dir: std::sync::RwLock::new(config.session_state_dir.clone()),
            ephemeral_counter: AtomicU64::new(0),
            observed_versions: std::sync::Mutex::new(HashMap::new()),
            version_observer: std::sync::RwLock::new(None),
        }
    }

    fn mark_starting(&self, id: &str) -> StartingGuard<'_> {
        self.starting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string());
        StartingGuard {
            host: self,
            id: id.to_string(),
        }
    }

    fn is_starting(&self, id: &str) -> bool {
        self.starting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(id)
    }
}

struct StartingGuard<'a> {
    host: &'a HostRuntime,
    id: String,
}

impl Drop for StartingGuard<'_> {
    fn drop(&mut self) {
        self.host
            .starting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

fn short_hash(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (hash >> 32) as u32)
}

enum DiscoveryMode {
    /// Query current OS metadata on refresh/rescan.
    System,
    /// Deterministic metadata input for tests/embedded hosts.
    Input(DiscoveryInput),
}

/// The browser capability handle. Cheap to hold: nothing starts until the
/// first navigate. It coordinates one or more real browser instances keyed by
/// Host environment while keeping discovery/configuration/verification shared.
pub struct Browser {
    env: EnvSnapshot,
    /// Legacy profile directory (also the verification root in legacy mode).
    profile_dir: PathBuf,
    config: Arc<std::sync::RwLock<BrowserConfiguration>>,
    unrestricted: bool,
    discovery_mode: Arc<DiscoveryMode>,
    /// One in-process discovery snapshot; refreshed at turn/rescan/failure
    /// boundaries, never per protocol call and never by polling.
    discovery: Arc<std::sync::Mutex<Option<DiscoveryReport>>>,
    /// In-process verification facts keyed by executable identity fingerprint.
    verification: Arc<VerificationStore>,
    /// Next browser-instance epoch. Shared across derived call-authority
    /// handles so every replacement instance advances it.
    next_epoch: Arc<AtomicU64>,
    host: Arc<HostRuntime>,
}

fn legacy_environment(profile_dir: &Path) -> BrowserEnvironment {
    BrowserEnvironment {
        id: "legacy".into(),
        display_name: "Legacy project browser profile".into(),
        kind: BrowserEnvironmentKind::Legacy,
        profile_dir: profile_dir.to_path_buf(),
        lock_path: profile_dir.join("profile.lock"),
        mode: BrowserMode::Headless,
        binding: None,
        exposed_to_agents: true,
        last_version: None,
    }
}

impl Browser {
    pub fn new(env: EnvSnapshot, profile_dir: PathBuf, configured: Option<BrowserProduct>) -> Self {
        Self::new_with_config(
            env,
            profile_dir,
            BrowserConfiguration::from_product(configured),
        )
    }

    /// Construct with full browser configuration: default selector and manual
    /// `[[browser.custom]]` definitions.
    pub fn new_with_config(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        config: BrowserConfiguration,
    ) -> Self {
        Self::new_inner(env, profile_dir, config, Arc::new(DiscoveryMode::System))
    }

    /// Deterministic discovery input for tests/embedded hosts. `refresh_discovery`
    /// still revalidates the input's paths and the frozen PATH each time.
    pub fn new_with_discovery(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        configured: Option<BrowserProduct>,
        input: DiscoveryInput,
    ) -> Self {
        Self::new_with_discovery_and_config(
            env,
            profile_dir,
            BrowserConfiguration::from_product(configured),
            input,
        )
    }

    pub fn new_with_discovery_and_config(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        config: BrowserConfiguration,
        input: DiscoveryInput,
    ) -> Self {
        Self::new_inner(
            env,
            profile_dir,
            config,
            Arc::new(DiscoveryMode::Input(input)),
        )
    }

    /// Multi-instance host configuration: per-session temporary profiles,
    /// configured persistent environments, and explicit launch modes.
    pub fn new_with_host_config(
        env: EnvSnapshot,
        config: BrowserConfiguration,
        host_config: BrowserHostConfig,
    ) -> Self {
        Self::new_hosted(env, config, host_config, Arc::new(DiscoveryMode::System))
    }

    /// Deterministic discovery input for tests/embedded hosts in hosted mode.
    pub fn new_with_discovery_and_host_config(
        env: EnvSnapshot,
        config: BrowserConfiguration,
        host_config: BrowserHostConfig,
        input: DiscoveryInput,
    ) -> Self {
        Self::new_hosted(
            env,
            config,
            host_config,
            Arc::new(DiscoveryMode::Input(input)),
        )
    }

    fn new_hosted(
        env: EnvSnapshot,
        config: BrowserConfiguration,
        host_config: BrowserHostConfig,
        discovery_mode: Arc<DiscoveryMode>,
    ) -> Self {
        // A previous host crash may leave marked ephemeral profiles behind.
        // Only containers without a live OS lock are removed.
        let _ = cleanup_stale_ephemeral(&host_config.ephemeral_root);
        let profile_dir = host_config.legacy_profile_dir.clone();
        let host = Arc::new(HostRuntime::hosted(&host_config));
        Self {
            env,
            profile_dir,
            config: Arc::new(std::sync::RwLock::new(config)),
            unrestricted: false,
            discovery_mode,
            discovery: Arc::new(std::sync::Mutex::new(None)),
            verification: Arc::new(VerificationStore::new()),
            next_epoch: Arc::new(AtomicU64::new(0)),
            host,
        }
    }

    fn new_inner(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        config: BrowserConfiguration,
        discovery_mode: Arc<DiscoveryMode>,
    ) -> Self {
        let host = Arc::new(HostRuntime::legacy(profile_dir.clone()));
        Self {
            env,
            profile_dir,
            config: Arc::new(std::sync::RwLock::new(config)),
            unrestricted: false,
            discovery_mode,
            discovery: Arc::new(std::sync::Mutex::new(None)),
            verification: Arc::new(VerificationStore::new()),
            next_epoch: Arc::new(AtomicU64::new(0)),
            host,
        }
    }

    /// Derive a per-call handle from frozen host authority. Shared browser state
    /// keeps its owners; the permission bypass expires when this handle drops.
    pub fn with_call_authority(&self, unrestricted: bool) -> Self {
        Self {
            env: self.env.clone(),
            profile_dir: self.profile_dir.clone(),
            config: self.config.clone(),
            unrestricted,
            discovery_mode: self.discovery_mode.clone(),
            discovery: self.discovery.clone(),
            verification: self.verification.clone(),
            next_epoch: self.next_epoch.clone(),
            host: self.host.clone(),
        }
    }

    /// Hot-sync Host environment configuration without touching live
    /// instances. Existing instances keep their ownership and are closed only
    /// by their session/host lifecycle; subsequent launches use the new set.
    pub fn set_host_config(&self, config: BrowserHostConfig) {
        if self.host.legacy_shared {
            return;
        }
        let mut environments = self
            .host
            .environments
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        environments.clear();
        for env in config.environments {
            environments.insert(env.id.clone(), env);
        }
        *self
            .host
            .default_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config.default_environment;
        *self
            .host
            .ephemeral_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config.ephemeral_mode;
        *self
            .host
            .session_state_dir
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config.session_state_dir;
    }

    /// Observe the real version first seen on a configured environment so the
    /// Host can persist its upgrade/downgrade guard metadata.
    pub fn set_version_observer(&self, observer: Arc<dyn Fn(&str, &str) + Send + Sync>) {
        *self
            .host
            .version_observer
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(observer);
    }

    /// Whether this handle uses the multi-instance Host environment model.
    pub fn has_host_environments(&self) -> bool {
        !self.host.legacy_shared
    }

    /// Apply a new configuration generation without rebuilding the runtime.
    /// A live session and its tabs are untouched; subsequent selection uses
    /// the new default/manual list.
    pub fn set_configuration(&self, config: BrowserConfiguration) {
        if *self
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            == config
        {
            // The same configuration generation is not a rescan request;
            // explicit refresh/rescan boundaries own OS rediscovery.
            return;
        }
        *self
            .config
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
        self.refresh_discovery();
    }

    pub fn configuration(&self) -> BrowserConfiguration {
        self.config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Refresh the in-process discovery snapshot without touching a live
    /// session. Safe to call at a turn/settings/rescan boundary.
    pub fn refresh_discovery(&self) {
        let input = match self.discovery_mode.as_ref() {
            DiscoveryMode::System => DiscoveryInput::system(&self.env),
            DiscoveryMode::Input(input) => input.clone(),
        };
        let config = self.configuration();
        let report = discover_from_input_with_custom(&self.env, &input, &config.custom);
        // Prune verification states whose candidate disappeared or whose
        // executable identity changed. A live session is not touched.
        let mut current: HashMap<String, String> = report
            .browsers
            .iter()
            .filter(|b| b.status == CandidateStatus::Candidate && b.launcher.is_some())
            .map(|b| (b.id.clone(), b.identity_fingerprint.clone()))
            .collect();
        for (alias, target) in &report.manual_aliases {
            if let Some(browser) = report.browsers.iter().find(|b| &b.id == target) {
                current.insert(alias.clone(), browser.identity_fingerprint.clone());
            }
        }
        self.verification.retain_current(&current);
        *self
            .discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(report);
    }

    /// Current discovery snapshot (refreshing once if this handle has none).
    pub fn discovery_snapshot(&self) -> DiscoveryReport {
        if let Some(report) = self
            .discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return report;
        }
        self.refresh_discovery();
        self.discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default()
    }

    /// Whether any explicit/configured native browser launch has a statically
    /// valid target. Default failure alone must not hide the whole pack.
    pub fn has_supported_candidate(&self) -> bool {
        self.discovery_snapshot().has_supported_candidate()
    }

    /// Why the native browser capability has no usable candidate.
    pub fn unavailable_detail(&self) -> String {
        self.discovery_snapshot().unavailable_detail()
    }

    /// Compatibility resolver for a built-in product only.
    pub fn resolve(&self, explicit: Option<BrowserProduct>) -> BrowserResult<BrowserProduct> {
        let target = self.resolve_target(explicit.map(BrowserSelection::Product))?;
        target.product.ok_or_else(|| {
            BrowserError::Unavailable("selected candidate has no built-in product id".into())
        })
    }

    /// Resolve a product id, a configured default, or a host candidate id.
    pub fn resolve_target(
        &self,
        explicit: Option<BrowserSelection>,
    ) -> BrowserResult<SelectedTarget> {
        let report = self.discovery_snapshot();
        match self.resolve_target_with_report(explicit.as_ref(), &report) {
            Ok(target) => Ok(target),
            Err(_) => {
                self.refresh_discovery();
                let refreshed = self.discovery_snapshot();
                self.resolve_target_with_report(explicit.as_ref(), &refreshed)
            }
        }
    }

    fn resolve_target_with_report(
        &self,
        explicit: Option<&BrowserSelection>,
        report: &DiscoveryReport,
    ) -> BrowserResult<SelectedTarget> {
        if let Some(selection) = explicit {
            return self.select_with_source(selection, ProductSource::Explicit, report);
        }
        let config = self.configuration();
        if let Some(selection) = config.selection() {
            return self.select_with_source(&selection, ProductSource::Configured, report);
        }
        if let Some(candidate) = report.automation_default() {
            return Ok(SelectedTarget {
                product: candidate.product,
                source: ProductSource::AutomationDefault,
                candidate,
            });
        }
        let _ = select_product(None, None, None);
        Err(BrowserError::Unavailable(format!(
            "no browser selected: no supported auto-selectable candidate is available; candidates: {}",
            report.candidates_summary()
        )))
    }

    fn select_with_source(
        &self,
        selection: &BrowserSelection,
        source: ProductSource,
        report: &DiscoveryReport,
    ) -> BrowserResult<SelectedTarget> {
        match selection {
            BrowserSelection::Product(product) => {
                let candidate = report
                    .select_candidate(*product)
                    .map_err(|error| enrich_unavailable(error, selection, source, report))?;
                Ok(SelectedTarget {
                    product: Some(*product),
                    source,
                    candidate,
                })
            }
            BrowserSelection::Candidate(id) => {
                let candidate = report
                    .select_candidate_id(id)
                    .map_err(|error| enrich_unavailable(error, selection, source, report))?;
                Ok(SelectedTarget {
                    product: candidate.product,
                    source,
                    candidate,
                })
            }
        }
    }

    /// Resolve a candidate whose executable identity still matches discovery.
    /// A replaced/upgraded binary triggers one discovery refresh so its cache
    /// and verification facts cannot be inherited.
    fn resolve_current_target(
        &self,
        explicit: Option<BrowserSelection>,
    ) -> BrowserResult<SelectedTarget> {
        let target = self.resolve_target(explicit.clone())?;
        let system = matches!(self.discovery_mode.as_ref(), DiscoveryMode::System);
        if fingerprint_now(&target.candidate, system) == target.candidate.identity_fingerprint {
            return Ok(target);
        }
        self.refresh_discovery();
        let report = self.discovery_snapshot();
        let target = self.resolve_target_with_report(explicit.as_ref(), &report)?;
        if fingerprint_now(&target.candidate, system) == target.candidate.identity_fingerprint {
            Ok(target)
        } else {
            Err(BrowserError::IdentityChanged(format!(
                "{} no longer matches the discovered executable identity; retry after rescanning",
                target.candidate.display_name
            )))
        }
    }

    /// Verification state for a host candidate id, bound to its current
    /// executable fingerprint. Also used by Desktop and CLI diagnostics.
    pub fn verification_state(&self, candidate_id: &str) -> VerificationState {
        let report = self.discovery_snapshot();
        let Some(browser) = report.find(candidate_id) else {
            return VerificationState::Unverified {
                reason: Some("candidate is not currently discovered".into()),
            };
        };
        if browser.status != CandidateStatus::Candidate {
            return VerificationState::Unverified {
                reason: browser
                    .reason
                    .clone()
                    .or_else(|| Some(format!("candidate state: {}", browser.status.as_str()))),
            };
        }
        self.verification
            .state_for(candidate_id, &browser.identity_fingerprint)
    }

    /// Current lifecycle state, without starting anything. In the legacy
    /// single-profile API this reports that one browser; in hosted mode it
    /// projects the first live/disconnected instance (per-environment detail is
    /// available through [`Self::environment_status`]).
    pub async fn status(&self) -> BrowserStatus {
        let instances = self.host.instances.lock().await;
        let selected = if self.host.legacy_shared {
            instances.get("legacy").cloned()
        } else {
            instances.values().next().cloned()
        };
        drop(instances);
        let Some(instance) = selected else {
            return BrowserStatus::NotStarted;
        };
        let (backend, identity, capabilities, recorded) = {
            let live = instance.live.lock().await;
            (
                live.backend.clone(),
                live.identity.clone(),
                live.capabilities.clone(),
                live.disconnected.clone(),
            )
        };
        if let Some(reason) = recorded {
            return BrowserStatus::Disconnected {
                browser: identity,
                reason,
            };
        }
        if !backend.is_live().await {
            let reason = format!("{} is no longer answering", identity.display_name);
            if !instance.closed.load(Ordering::SeqCst) {
                let mut live = instance.live.lock().await;
                if Arc::ptr_eq(&live.backend, &backend) && live.disconnected.is_none() {
                    live.disconnected = Some(reason.clone());
                }
            }
            return BrowserStatus::Disconnected {
                browser: identity,
                reason,
            };
        }
        BrowserStatus::Live {
            browser: identity,
            capabilities,
        }
    }

    /// The built-in product currently driving, if one is live (compat API).
    pub async fn live_product(&self) -> Option<BrowserProduct> {
        let instances = self.host.instances.lock().await;
        let entry = if self.host.legacy_shared {
            instances.get("legacy").cloned()
        } else {
            instances.values().next().cloned()
        };
        drop(instances);
        let instance = entry?;
        let live = instance.live.lock().await;
        live.identity.product
    }

    /// Whether any real browser session is live (including open candidates).
    pub async fn has_live_session(&self) -> bool {
        !self.host.instances.lock().await.is_empty()
    }

    /// Identity of the live browser, if any.
    pub async fn live_identity(&self) -> Option<BrowserIdentity> {
        let instances = self.host.instances.lock().await;
        let entry = if self.host.legacy_shared {
            instances.get("legacy").cloned()
        } else {
            instances.values().next().cloned()
        };
        drop(instances);
        let instance = entry?;
        let live = instance.live.lock().await;
        Some(live.identity.clone())
    }

    /// Close every owned browser instance and reap each process tree.
    /// Idempotent. Managed ephemeral profiles are removed only after their
    /// instances have stopped; persistent data is never deleted here.
    pub async fn shutdown(&self) {
        let instances: Vec<Arc<Instance>> = {
            let mut map = self.host.instances.lock().await;
            map.drain().map(|(_, instance)| instance).collect()
        };
        for instance in &instances {
            instance.closed.store(true, Ordering::SeqCst);
        }
        let backends: Vec<Arc<dyn BrowserBackend>> = {
            let mut list = Vec::new();
            for instance in &instances {
                let backend = instance.live.lock().await.backend.clone();
                list.push(backend);
            }
            list
        };
        futures_util::future::join_all(backends.into_iter().map(|backend| async move {
            backend.shutdown().await;
        }))
        .await;
        let temporary: Vec<BrowserEnvironment> = instances
            .iter()
            .map(|instance| instance.env.clone())
            .collect();
        // Drop every backend/instance reference before touching lock-guarded
        // directories: the profile lock must already be released.
        drop(instances);
        if let Some(root) = self.host.ephemeral_root.as_ref() {
            let ephemeral: Vec<BrowserEnvironment> = {
                let mut map = self
                    .host
                    .ephemeral_envs
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.drain().map(|(_, env)| env).collect()
            };
            for env in &ephemeral {
                cleanup_ephemeral_profile(root, &root.join(&env.id));
            }
        }
        for env in &temporary {
            if env.kind == BrowserEnvironmentKind::Temporary {
                self.cleanup_environment_data(env);
            }
        }
        self.host.sessions.lock().await.clear();
    }

    /// Close one Agent browser scope: every instance owned by that scope is
    /// shut down gracefully and its ephemeral profiles are removed. Other
    /// scopes and persistent profile data are untouched.
    pub async fn close_session(&self, session: &BrowserSessionId) {
        if self.host.legacy_shared {
            return;
        }
        let owned: Vec<Arc<Instance>> = {
            let mut map = self.host.instances.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, instance)| instance.owner == InstanceOwner::Session(session.clone()))
                .map(|(id, _)| id.clone())
                .collect();
            keys.into_iter().filter_map(|id| map.remove(&id)).collect()
        };
        for instance in &owned {
            instance.closed.store(true, Ordering::SeqCst);
        }
        let backends: Vec<Arc<dyn BrowserBackend>> = {
            let mut list = Vec::new();
            for instance in &owned {
                list.push(instance.live.lock().await.backend.clone());
            }
            list
        };
        futures_util::future::join_all(backends.into_iter().map(|backend| async move {
            backend.shutdown().await;
        }))
        .await;
        let mut ephemeral_ids: Vec<String> = owned
            .iter()
            .filter(|instance| instance.env.kind == BrowserEnvironmentKind::Ephemeral)
            .map(|instance| instance.env.id.clone())
            .collect();
        let temporary_envs: Vec<BrowserEnvironment> = owned
            .iter()
            .filter(|instance| instance.env.kind == BrowserEnvironmentKind::Temporary)
            .map(|instance| instance.env.clone())
            .collect();
        // Release every backend/profile-lock reference before removing the
        // marked scratch containers.
        drop(owned);
        let state = self.host.sessions.lock().await.remove(session);
        if let Some(state) = state {
            ephemeral_ids.extend(state.ephemeral.values().cloned());
            if let Some(active) = state.active_env {
                ephemeral_ids.push(active);
            }
        }
        if let Some(root) = self.host.ephemeral_root.as_ref() {
            ephemeral_ids.sort();
            ephemeral_ids.dedup();
            let mut ephemeral = self
                .host
                .ephemeral_envs
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for id in ephemeral_ids {
                if ephemeral.remove(&id).is_some()
                    && cleanup_ephemeral_profile(root, &root.join(&id))
                {
                    // removed
                } else if cleanup_ephemeral_profile(root, &root.join(&id)) {
                    // marked ephemeral instance outside the map
                }
            }
        }
        for env in &temporary_envs {
            self.cleanup_environment_data(env);
        }
        if !is_child_scope(session.as_str()) {
            self.remove_session_selection(session);
        }
    }

    /// The one shared projection of browser capability facts. Every surface
    /// (turn composition, tools, CLI/TUI/Desktop diagnostics, Server
    /// `/v1/capabilities`) reads this instead of re-deriving availability from
    /// its own subset of the discovery report.
    pub async fn capability_fact(&self) -> BrowserCapabilityFact {
        let report = self.discovery_snapshot();
        let installed = !report.browsers.is_empty();
        let supported_candidate = report.has_supported_candidate();
        let candidates: Vec<BrowserCapabilityCandidate> = report
            .browsers
            .iter()
            .filter(|browser| {
                browser.status == CandidateStatus::Candidate && browser.launcher.is_some()
            })
            .map(|browser| BrowserCapabilityCandidate {
                id: browser.id.clone(),
                product: browser.product,
                name: browser.display_name.clone(),
                protocol: browser.protocol_hint.as_str().to_string(),
                auto_eligible: browser.auto_eligible,
            })
            .collect();
        let default = self.resolve_target_with_report(None, &report);
        let (default_available, default_product, default_candidate, default_reason) = match default
        {
            Ok(target) => (true, target.product, Some(target.candidate.id), None),
            Err(error) => (false, None, None, Some(error.to_string())),
        };
        let live_entries: Vec<(
            Arc<dyn BrowserBackend>,
            BrowserIdentity,
            BrowserCapabilities,
            Option<String>,
        )> = {
            let instances = self.host.instances.lock().await;
            let mut entries = Vec::new();
            for instance in instances.values() {
                let live = instance.live.lock().await;
                entries.push((
                    live.backend.clone(),
                    live.identity.clone(),
                    live.capabilities.clone(),
                    live.disconnected.clone(),
                ));
            }
            entries
        };
        let mut live = false;
        let mut live_connected = false;
        let mut live_product = None;
        let mut live_candidate = None;
        let mut live_capabilities = None;
        for (backend, identity, capabilities, recorded) in live_entries {
            let connected = recorded.is_none() && backend.is_live().await;
            if !live || (connected && !live_connected) {
                live = true;
                live_connected = connected;
                live_product = identity.product;
                live_candidate = Some(identity.candidate);
                live_capabilities = connected.then_some(capabilities);
            }
        }
        let tool_available = supported_candidate || live;
        let reason = if tool_available {
            None
        } else {
            Some(report.unavailable_detail())
        };
        BrowserCapabilityFact {
            installed,
            supported_candidate,
            default_available,
            default_product,
            default_candidate,
            default_reason,
            tool_available,
            candidates,
            live,
            live_connected,
            live_product,
            live_candidate,
            live_capabilities,
            reason,
        }
    }

    // ── Environment selection and Host projections ──────────────────────────

    fn configured_environment(&self, id: &str) -> Option<BrowserEnvironment> {
        if self.host.legacy_shared {
            return (id == "legacy").then(|| legacy_environment(&self.profile_dir));
        }
        if let Some(env) = self
            .host
            .environments
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
        {
            return Some(env);
        }
        self.host
            .ephemeral_envs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    fn environment_authorized(&self, session: &BrowserSessionId, env: &BrowserEnvironment) -> bool {
        if self.host.legacy_shared {
            return true;
        }
        // Ephemeral environments are only reachable through the owning
        // session's own active/ephemeral state (explicit tokens only resolve
        // configured environments), so they are always authorized there.
        if env.kind == BrowserEnvironmentKind::Ephemeral {
            return true;
        }
        if is_child_scope(session.as_str()) {
            return false;
        }
        env.exposed_to_agents
    }

    fn session_state_dir(&self) -> Option<PathBuf> {
        self.host
            .session_state_dir
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn session_selection_path(&self, session: &BrowserSessionId) -> Option<PathBuf> {
        let dir = self.session_state_dir()?;
        if is_child_scope(session.as_str()) {
            return None;
        }
        Some(dir.join(format!("{}.json", full_hash(session.as_str()))))
    }

    fn load_session_selection(&self, session: &BrowserSessionId) -> Option<String> {
        let path = self.session_selection_path(session)?;
        let bytes = std::fs::read(path).ok()?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let selection = value.get("selection").and_then(|v| v.as_str())?.to_string();
        if selection == "temporary" || environment_id_valid(&selection) {
            Some(selection)
        } else {
            None
        }
    }

    fn persist_session_selection(&self, session: &BrowserSessionId, selection: &str) {
        let Some(path) = self.session_selection_path(session) else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let _ = leveler_core::private_fs::restrict_dir(parent);
        let body = serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "selection": selection,
        }))
        .unwrap_or_default();
        let staged = parent.join(format!(
            ".{}.{}.tmp",
            full_hash(session.as_str()),
            std::process::id()
        ));
        if std::fs::write(&staged, &body).is_err() {
            return;
        }
        let _ = leveler_core::private_fs::restrict_file(&staged);
        if std::fs::rename(&staged, &path).is_err() {
            let _ = std::fs::remove_file(&staged);
        }
    }

    fn remove_session_selection(&self, session: &BrowserSessionId) {
        if let Some(path) = self.session_selection_path(session) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn load_session_into(
        &self,
        map: &mut HashMap<BrowserSessionId, SessionRuntime>,
        session: &BrowserSessionId,
    ) {
        let entry = map.entry(session.clone()).or_default();
        if entry.loaded {
            return;
        }
        entry.loaded = true;
        if self.host.legacy_shared {
            entry.active_env = Some("legacy".into());
            return;
        }
        if let Some(selection) = self.load_session_selection(session) {
            if selection == "temporary" {
                entry.persisted_selection = Some("temporary".into());
            } else {
                entry.active_env = Some(selection.clone());
                entry.persisted_selection = Some(selection);
            }
        }
    }

    async fn session_snapshot(&self, session: &BrowserSessionId) -> SessionRuntime {
        let mut map = self.host.sessions.lock().await;
        self.load_session_into(&mut map, session);
        map.get(session).cloned().unwrap_or_default()
    }

    /// Resolve an environment that already has a spec, or `None` when a fresh
    /// ephemeral environment must be created for launch. Explicit tokens must
    /// name a configured environment the session is authorized to use; paths
    /// and unknown ids produce one generic refusal without listing others.
    async fn resolve_existing_environment(
        &self,
        session: &BrowserSessionId,
        explicit_env: Option<&str>,
    ) -> BrowserResult<Option<BrowserEnvironment>> {
        if self.host.legacy_shared {
            return Ok(Some(legacy_environment(&self.profile_dir)));
        }
        if let Some(token) = explicit_env {
            if !environment_id_valid(token) {
                return Err(BrowserError::Unavailable(
                    "browser environment is not available for this session".into(),
                ));
            }
            let configured = self
                .host
                .environments
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(token)
                .cloned();
            return match configured {
                Some(env) if self.environment_authorized(session, &env) => Ok(Some(env)),
                _ => Err(BrowserError::Unavailable(
                    "browser environment is not available for this session".into(),
                )),
            };
        }
        let state = self.session_snapshot(session).await;
        if let Some(active) = &state.active_env {
            return match self.configured_environment(active) {
                Some(env) if self.environment_authorized(session, &env) => Ok(Some(env)),
                _ => Err(BrowserError::Unavailable(
                    "the session's selected browser environment is no longer available".into(),
                )),
            };
        }
        if let Some(selection) = &state.persisted_selection {
            if selection == "temporary" {
                return Ok(None);
            }
            return match self.config_environment(selection) {
                Some(env) if self.environment_authorized(session, &env) => Ok(Some(env)),
                _ => Err(BrowserError::Unavailable(
                    "the session's saved browser environment is no longer available".into(),
                )),
            };
        }
        let default = self
            .host
            .default_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match default {
            BrowserDefaultEnvironment::Persistent(id) if !is_child_scope(session.as_str()) => {
                match self.config_environment(&id) {
                    Some(env) if self.environment_authorized(session, &env) => Ok(Some(env)),
                    _ => Err(BrowserError::Unavailable(
                        "the default browser environment is not available".into(),
                    )),
                }
            }
            _ => Ok(None),
        }
    }

    fn config_environment(&self, id: &str) -> Option<BrowserEnvironment> {
        self.host
            .environments
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Provide a spec for launch, creating a managed per-session ephemeral
    /// environment on first use when no configured/persistent environment was
    /// selected.
    async fn environment_for_launch(
        &self,
        session: &BrowserSessionId,
        explicit_env: Option<&str>,
        explicit_selection: Option<&BrowserSelection>,
    ) -> BrowserResult<BrowserEnvironment> {
        if let Some(env) = self
            .resolve_existing_environment(session, explicit_env)
            .await?
        {
            return Ok(env);
        }
        let hint = explicit_selection
            .map(BrowserSelection::as_string)
            .unwrap_or_else(|| "default".into());
        let root = self.host.ephemeral_root.clone().ok_or_else(|| {
            BrowserError::ProfileUnavailable("no managed ephemeral root is configured".into())
        })?;
        // Serialize allocation under the session map so two concurrent first
        // calls for one scope cannot create two ephemeral environments.
        let mut map = self.host.sessions.lock().await;
        self.load_session_into(&mut map, session);
        if let Some(id) = map
            .get(session)
            .and_then(|s| s.ephemeral.get(&hint))
            .cloned()
            && let Some(env) = self
                .host
                .ephemeral_envs
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&id)
                .cloned()
        {
            return Ok(env);
        }
        let sequence = self.host.ephemeral_counter.fetch_add(1, Ordering::SeqCst);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = format!(
            "{}:{}:{}:{}:{}",
            session.as_str(),
            hint,
            std::process::id(),
            now,
            sequence
        );
        let id = format!("tmp_{}", full_hash(&seed));
        let (profile_dir, lock_path) = create_ephemeral_profile(&root, &id)?;
        let mode = *self
            .host
            .ephemeral_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let env = BrowserEnvironment {
            id: id.clone(),
            display_name: "Temporary browser environment".into(),
            kind: BrowserEnvironmentKind::Ephemeral,
            profile_dir,
            lock_path,
            mode,
            binding: None,
            exposed_to_agents: false,
            last_version: None,
        };
        self.host
            .ephemeral_envs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), env.clone());
        if let Some(state) = map.get_mut(session) {
            state.ephemeral.insert(hint, id);
        }
        Ok(env)
    }

    async fn bind_session_environment(&self, session: &BrowserSessionId, env: &BrowserEnvironment) {
        if self.host.legacy_shared {
            return;
        }
        let selection = if env.kind == BrowserEnvironmentKind::Ephemeral {
            "temporary".to_string()
        } else {
            env.id.clone()
        };
        {
            let mut map = self.host.sessions.lock().await;
            self.load_session_into(&mut map, session);
            if let Some(state) = map.get_mut(session) {
                state.active_env = Some(env.id.clone());
                state.persisted_selection = Some(selection.clone());
            }
        }
        if !is_child_scope(session.as_str()) {
            self.persist_session_selection(session, &selection);
        }
    }

    async fn discard_ephemeral(&self, session: &BrowserSessionId, env_id: &str) {
        let spec = self
            .host
            .ephemeral_envs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(env_id);
        {
            let mut map = self.host.sessions.lock().await;
            if let Some(state) = map.get_mut(session) {
                state.ephemeral.retain(|_, id| id != env_id);
                if state.active_env.as_deref() == Some(env_id) {
                    state.active_env = None;
                }
            }
        }
        if let Some(root) = self.host.ephemeral_root.as_ref() {
            cleanup_ephemeral_profile(root, &root.join(env_id));
        }
        let _ = spec;
    }

    fn verification_base(&self) -> PathBuf {
        self.host
            .ephemeral_root
            .as_ref()
            .map(|root| root.join("verification"))
            .unwrap_or_else(|| self.profile_dir.join("verification"))
    }

    fn observed_version(&self, env_id: &str) -> Option<String> {
        self.host
            .observed_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(env_id)
            .cloned()
    }

    fn effective_last_version(&self, env: &BrowserEnvironment) -> Option<String> {
        let observed = self.observed_version(&env.id);
        match (env.last_version.clone(), observed) {
            (Some(stored), Some(obs)) => match compare_versions(&obs, &stored) {
                Some(std::cmp::Ordering::Less) => Some(stored),
                _ => Some(obs),
            },
            (Some(stored), None) => Some(stored),
            (None, Some(obs)) => Some(obs),
            (None, None) => None,
        }
    }

    fn observe_version(&self, env: &BrowserEnvironment, version: &str) {
        {
            let mut map = self
                .host
                .observed_versions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let replace = match map.get(&env.id) {
                Some(current) => matches!(
                    compare_versions(version, current),
                    Some(std::cmp::Ordering::Greater)
                ),
                None => true,
            };
            if replace {
                map.insert(env.id.clone(), version.to_string());
            }
        }
        if !self.host.legacy_shared && env.kind != BrowserEnvironmentKind::Ephemeral {
            let observer = self
                .host
                .version_observer
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(observer) = observer {
                observer(&env.id, version);
            }
        }
    }

    fn validate_explicit_binding(
        &self,
        env: &BrowserEnvironment,
        explicit: Option<&BrowserSelection>,
    ) -> BrowserResult<()> {
        if self.host.legacy_shared {
            return Ok(());
        }
        let Some(selection) = explicit else {
            return Ok(());
        };
        let Some(binding) = &env.binding else {
            return Ok(());
        };
        match selection {
            BrowserSelection::Product(product) => {
                if binding.product != Some(*product) {
                    return Err(BrowserError::Conflict(format!(
                        "browser environment '{}' is bound to a different browser",
                        env.display_name
                    )));
                }
                Ok(())
            }
            BrowserSelection::Candidate(id) => {
                let report = self.discovery_snapshot();
                let Some(found) = report.find(id) else {
                    return Err(BrowserError::Unavailable(
                        "the requested browser candidate is not available".into(),
                    ));
                };
                let compatible = found.status == CandidateStatus::Candidate
                    && found.launcher.is_some()
                    && found.channel.eq_ignore_ascii_case(&binding.channel)
                    && match binding.product {
                        Some(product) => found.product == Some(product),
                        None => binding.candidate_id.as_deref() == Some(found.id.as_str()),
                    };
                if !compatible {
                    return Err(BrowserError::Conflict(format!(
                        "browser environment '{}' is bound to another browser product or channel",
                        env.display_name
                    )));
                }
                Ok(())
            }
        }
    }

    fn resolve_bound_target(
        &self,
        env: &BrowserEnvironment,
        binding: &BrowserEnvironmentBinding,
        explicit: Option<BrowserSelection>,
    ) -> BrowserResult<SelectedTarget> {
        self.validate_explicit_binding(env, explicit.as_ref())?;
        let source = if explicit.is_some() {
            ProductSource::Explicit
        } else {
            ProductSource::Configured
        };
        let system = matches!(self.discovery_mode.as_ref(), DiscoveryMode::System);
        for attempt in 0..2 {
            let report = self.discovery_snapshot();
            let candidate = match &explicit {
                Some(BrowserSelection::Candidate(id)) => report.select_candidate_id(id)?,
                Some(BrowserSelection::Product(_)) | None => {
                    let selected = report
                        .browsers
                        .iter()
                        .find(|b| {
                            b.status == CandidateStatus::Candidate
                                && b.launcher.is_some()
                                && b.channel.eq_ignore_ascii_case(&binding.channel)
                                && match binding.product {
                                    Some(product) => b.product == Some(product),
                                    None => {
                                        binding.candidate_id.as_deref().is_some_and(|id| b.id == id)
                                    }
                                }
                        })
                        .and_then(candidate_from_discovered);
                    selected.ok_or_else(|| {
                        let wanted = match binding.product {
                            Some(product) => format!("{} ({})", product.as_str(), binding.channel),
                            None => binding
                                .candidate_id
                                .clone()
                                .unwrap_or_else(|| binding.family.clone()),
                        };
                        BrowserError::Unavailable(format!(
                            "browser environment '{}' is bound to {wanted}, which is not available",
                            env.display_name
                        ))
                    })?
                }
            };
            if fingerprint_now(&candidate, system) == candidate.identity_fingerprint {
                if let (Some(last), Some(current)) = (
                    self.effective_last_version(env),
                    candidate.version.as_deref(),
                ) && matches!(
                    compare_versions(current, &last),
                    Some(std::cmp::Ordering::Less)
                ) {
                    return Err(BrowserError::Conflict(format!(
                        "browser environment '{}' was last used with version {last}; current \
                         version {current} is older and cannot safely open this profile",
                        env.display_name
                    )));
                }
                return Ok(SelectedTarget {
                    product: candidate.product.or(binding.product),
                    source,
                    candidate,
                });
            }
            if attempt == 0 {
                self.refresh_discovery();
            } else {
                return Err(BrowserError::IdentityChanged(format!(
                    "{} no longer matches the discovered executable identity; retry after rescanning",
                    candidate.display_name
                )));
            }
        }
        unreachable!("the bounded candidate refresh loop always returns")
    }

    async fn resolve_target_for_env(
        &self,
        env: &BrowserEnvironment,
        explicit: Option<BrowserSelection>,
    ) -> BrowserResult<SelectedTarget> {
        if self.host.legacy_shared {
            return self.resolve_current_target(explicit);
        }
        let target = if let Some(binding) = &env.binding {
            self.resolve_bound_target(env, binding, explicit)?
        } else {
            self.resolve_current_target(explicit)?
        };
        if env.mode == BrowserMode::Headless
            && matches!(target.candidate.launcher, Launcher::WebDriver { .. })
        {
            return Err(BrowserError::Unsupported(
                "Safari automation supports headed mode only; headless is not supported".into(),
            ));
        }
        Ok(target)
    }

    // ── Instance creation / lookup ──────────────────────────────────────────

    async fn start_lock(&self, env_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.host.start_locks.lock().await;
        locks
            .entry(env_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    async fn launch_and_verify_env(
        &self,
        env_spec: &BrowserEnvironment,
        candidate: &BrowserCandidate,
        fingerprint: &str,
        attempt: u64,
        owner_label: &str,
    ) -> BrowserResult<(Arc<dyn BrowserBackend>, ProbeOutcome)> {
        let backend = launch_environment_backend(
            &candidate.launcher,
            env_spec,
            &self.env,
            !self.unrestricted,
            owner_label,
        )
        .await?;
        if let Some(fact) = self.verification.cached_fact(fingerprint) {
            let protocol = fact.protocol;
            let version = fact
                .version
                .or_else(|| candidate.version.clone())
                .or(backend.version().await);
            return Ok((
                backend,
                ProbeOutcome {
                    protocol,
                    version,
                    capabilities: fact.capabilities,
                },
            ));
        }
        let probe = match probe_backend(&backend, candidate.version.as_deref()).await {
            Ok(probe) => probe,
            Err(error) => {
                backend.shutdown().await;
                return Err(error);
            }
        };
        let fact = crate::verify::fact(
            &candidate.id,
            fingerprint,
            &candidate.identity,
            probe.clone(),
            true,
        );
        let result = if probe.capabilities.is_partial() {
            VerificationResult::Partial(fact)
        } else {
            VerificationResult::Verified(fact)
        };
        self.verification
            .record_if_current(&candidate.id, fingerprint, attempt, result);
        Ok((backend, probe))
    }

    async fn launch_instance(
        &self,
        env: &BrowserEnvironment,
        owner: InstanceOwner,
        explicit_selection: Option<BrowserSelection>,
        owner_label: &str,
    ) -> BrowserResult<Instance> {
        if env.kind == BrowserEnvironmentKind::Ephemeral
            && let Some(root) = self.host.ephemeral_root.as_ref()
        {
            // Re-assert the managed marker/permissions before every launch;
            // a previous failed or concurrent launch may have discarded it.
            let _ = create_ephemeral_profile(root, &env.id)?;
        }
        let target = self.resolve_target_for_env(env, explicit_selection).await?;
        let candidate = target.candidate;
        let fingerprint = candidate.identity_fingerprint.clone();
        let attempt = self
            .verification
            .mark_verifying(&candidate.id, &fingerprint);
        let launched = self
            .launch_and_verify_env(env, &candidate, &fingerprint, attempt, owner_label)
            .await;
        let (backend, probe) = match launched {
            Ok(value) => value,
            Err(error) => {
                let failure = verification_failure(&error, &candidate.id, &fingerprint);
                let result = if matches!(error, BrowserError::Unsupported(_)) {
                    VerificationResult::Unsupported(failure)
                } else {
                    VerificationResult::Failed(failure)
                };
                self.verification
                    .record_if_current(&candidate.id, &fingerprint, attempt, result);
                return Err(error);
            }
        };
        let identity = BrowserIdentity {
            candidate: candidate.id.clone(),
            product: target.product,
            display_name: candidate.display_name.clone(),
            protocol: probe.protocol.clone(),
            version: probe.version.clone(),
        };
        let generation_base = self
            .next_epoch
            .fetch_add(1, Ordering::SeqCst)
            .saturating_mul(GENERATION_EPOCH_STRIDE);
        let mut env_updated = env.clone();
        if !self.host.legacy_shared && env_updated.binding.is_none() {
            env_updated.binding = Some(binding_from_candidate(&candidate));
        }
        if let Some(version) = identity.version.clone() {
            self.observe_version(&env_updated, &version);
        }
        Ok(Instance {
            env: env_updated,
            owner,
            closed: AtomicBool::new(false),
            live: Mutex::new(Live {
                backend,
                identity,
                capabilities: probe.capabilities,
                tabs: HashMap::new(),
                active: HashMap::new(),
                generation_base,
                tab_locks: HashMap::new(),
                disconnected: None,
            }),
        })
    }

    async fn ensure_instance_for_session(
        &self,
        session: &BrowserSessionId,
        explicit_env: Option<&str>,
        explicit_selection: Option<BrowserSelection>,
    ) -> BrowserResult<Arc<Instance>> {
        let env = self
            .environment_for_launch(session, explicit_env, explicit_selection.as_ref())
            .await?;
        let start_lock = self.start_lock(&env.id).await;
        let _start = start_lock.lock().await;
        let _starting = (!self.host.legacy_shared).then(|| self.host.mark_starting(&env.id));
        self.validate_explicit_binding(&env, explicit_selection.as_ref())?;
        let existing = {
            let mut map = self.host.instances.lock().await;
            match map.get(&env.id).cloned() {
                Some(instance) if instance.closed.load(Ordering::SeqCst) => {
                    map.remove(&env.id);
                    None
                }
                other => other,
            }
        };
        if let Some(instance) = existing {
            if !self.host.legacy_shared && !instance.owner.session_matches(session) {
                return Err(BrowserError::ProfileBusy(format!(
                    "browser environment '{}' is already in use",
                    env.display_name
                )));
            }
            let (backend, disconnected, identity, live_disconnected_state) = {
                let live = instance.live.lock().await;
                (
                    live.backend.clone(),
                    live.disconnected.clone(),
                    live.identity.clone(),
                    live.disconnected.is_some(),
                )
            };
            let alive = !live_disconnected_state && backend.is_live().await;
            let another_browser = if self.host.legacy_shared {
                explicit_selection
                    .as_ref()
                    .is_some_and(|selection| match selection {
                        BrowserSelection::Product(product) => identity.product != Some(*product),
                        BrowserSelection::Candidate(id) => &identity.candidate != id,
                    })
            } else {
                match &explicit_selection {
                    Some(BrowserSelection::Candidate(id)) => {
                        &identity.candidate != id
                            && env
                                .binding
                                .as_ref()
                                .is_some_and(|binding| binding.product.is_none())
                    }
                    Some(BrowserSelection::Product(product)) => env
                        .binding
                        .as_ref()
                        .and_then(|binding| binding.product)
                        .is_some_and(|bound| bound != *product),
                    None => false,
                }
            };
            if alive && !another_browser {
                self.bind_session_environment(session, &instance.env).await;
                return Ok(instance);
            }
            if alive && another_browser {
                let foreign: Vec<String> = {
                    let live = instance.live.lock().await;
                    live.tabs
                        .values()
                        .filter_map(|tab| {
                            tab.session
                                .as_ref()
                                .filter(|owner| *owner != session)
                                .map(|owner| owner.as_str().to_string())
                        })
                        .collect()
                };
                if !foreign.is_empty() {
                    let owners = foreign.join(", ");
                    return Err(BrowserError::Conflict(format!(
                        "cannot switch from {} while another session ({owners}) owns live tabs in \
                         the shared browser",
                        identity.display_name
                    )));
                }
                if !self.host.legacy_shared
                    && matches!(explicit_selection, Some(BrowserSelection::Candidate(_)))
                {
                    return Err(BrowserError::Conflict(format!(
                        "browser environment '{}' is already running with another candidate",
                        env.display_name
                    )));
                }
                // Resolve and verify the requested switch target BEFORE tearing
                // down the healthy instance; a failed resolution must leave the
                // current browser untouched.
                let _ = self
                    .resolve_target_for_env(&env, explicit_selection.clone())
                    .await?;
            }
            if let Some(reason) = disconnected
                && alive
            {
                let _ = reason;
            }
            // Replace the old instance (disconnected or explicitly switched).
            self.host.instances.lock().await.remove(&env.id);
            instance.closed.store(true, Ordering::SeqCst);
            {
                let live = instance.live.lock().await;
                live.backend.shutdown().await;
            }
        }
        let owner = if self.host.legacy_shared {
            InstanceOwner::SharedLegacy
        } else {
            InstanceOwner::Session(session.clone())
        };
        let owner_label = owner.label();
        match self
            .launch_instance(&env, owner, explicit_selection, &owner_label)
            .await
        {
            Ok(instance) => {
                let instance = Arc::new(instance);
                if !self.host.legacy_shared && env.kind == BrowserEnvironmentKind::Ephemeral {
                    self.host
                        .ephemeral_envs
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(env.id.clone(), instance.env.clone());
                }
                self.host
                    .instances
                    .lock()
                    .await
                    .insert(env.id.clone(), instance.clone());
                self.bind_session_environment(session, &instance.env).await;
                Ok(instance)
            }
            Err(error) => {
                if !self.host.legacy_shared && env.kind == BrowserEnvironmentKind::Ephemeral {
                    self.discard_ephemeral(session, &env.id).await;
                }
                Err(error)
            }
        }
    }

    async fn operation_instance(
        &self,
        session: &BrowserSessionId,
        explicit_env: Option<&str>,
    ) -> BrowserResult<Arc<Instance>> {
        let Some(env) = self
            .resolve_existing_environment(session, explicit_env)
            .await?
        else {
            return Err(BrowserError::Unavailable(
                "no browser has been started in this session".into(),
            ));
        };
        let instance = self.host.instances.lock().await.get(&env.id).cloned();
        let Some(instance) = instance else {
            return Err(BrowserError::Unavailable(
                "no browser has been started in this session".into(),
            ));
        };
        if !self.host.legacy_shared && !instance.owner.session_matches(session) {
            return Err(BrowserError::ProfileBusy(format!(
                "browser environment '{}' is already in use",
                env.display_name
            )));
        }
        if explicit_env.is_some() {
            self.bind_session_environment(session, &instance.env).await;
        }
        Ok(instance)
    }

    /// Model-visible label of the environment currently selected for a
    /// session, when it resolves. Never returns a filesystem path.
    pub async fn session_environment(
        &self,
        session: &BrowserSessionId,
    ) -> Option<BrowserEnvironmentRef> {
        let env = self
            .resolve_existing_environment(session, None)
            .await
            .ok()
            .flatten()?;
        environment_ref(&env)
    }

    /// Remove scratch browser data for an environment after its instance and
    /// profile lock are gone. Persistent and legacy data are never touched.
    fn cleanup_environment_data(&self, env: &BrowserEnvironment) {
        match env.kind {
            BrowserEnvironmentKind::Ephemeral => {
                if let Some(root) = self.host.ephemeral_root.as_ref() {
                    cleanup_ephemeral_profile(root, &root.join(&env.id));
                }
            }
            BrowserEnvironmentKind::Temporary => {
                if let Some(container) = env.profile_dir.parent()
                    && let Some(root) = container.parent()
                {
                    let _ = remove_managed_profile_data(root, container, "temporary");
                }
            }
            BrowserEnvironmentKind::Persistent | BrowserEnvironmentKind::Legacy => {}
        }
    }

    /// Environment runtime projection for a configured environment.
    pub async fn environment_status(&self, env_id: &str) -> Option<BrowserEnvironmentStatus> {
        let env = self.configured_environment(env_id)?;
        if self.host.is_starting(env_id) {
            return Some(BrowserEnvironmentStatus {
                id: env.id.clone(),
                display_name: env.display_name.clone(),
                kind: env.kind,
                mode: env.mode,
                owner: None,
                state: BrowserInstanceState::Starting,
                product: None,
                candidate: None,
                reason: None,
            });
        }
        let instance = self.host.instances.lock().await.get(env_id).cloned();
        let Some(instance) = instance else {
            return Some(BrowserEnvironmentStatus {
                id: env.id.clone(),
                display_name: env.display_name.clone(),
                kind: env.kind,
                mode: env.mode,
                owner: None,
                state: BrowserInstanceState::Closed,
                product: None,
                candidate: None,
                reason: None,
            });
        };
        let (backend, identity, recorded) = {
            let live = instance.live.lock().await;
            (
                live.backend.clone(),
                live.identity.clone(),
                live.disconnected.clone(),
            )
        };
        if recorded.is_some() || !backend.is_live().await {
            let reason = recorded
                .unwrap_or_else(|| format!("{} is no longer answering", identity.display_name));
            if matches!(instance.owner, InstanceOwner::Manual(_)) {
                self.host.instances.lock().await.remove(env_id);
                instance.closed.store(true, Ordering::SeqCst);
                backend.shutdown().await;
                drop(backend);
                let dead_env = instance.env.clone();
                let dead_mode = instance.env.mode;
                drop(instance);
                self.cleanup_environment_data(&dead_env);
                return Some(BrowserEnvironmentStatus {
                    id: env.id.clone(),
                    display_name: env.display_name.clone(),
                    kind: env.kind,
                    mode: dead_mode,
                    owner: None,
                    state: BrowserInstanceState::Closed,
                    product: identity.product,
                    candidate: Some(identity.candidate.clone()),
                    reason: None,
                });
            }
            if !instance.closed.load(Ordering::SeqCst) {
                let mut live = instance.live.lock().await;
                if live.disconnected.is_none() {
                    live.disconnected = Some(reason.clone());
                }
            }
            return Some(BrowserEnvironmentStatus {
                id: env.id.clone(),
                display_name: env.display_name.clone(),
                kind: env.kind,
                mode: instance.env.mode,
                owner: Some(instance.owner.label()),
                state: BrowserInstanceState::Disconnected,
                product: identity.product,
                candidate: Some(identity.candidate),
                reason: Some(reason),
            });
        }
        Some(BrowserEnvironmentStatus {
            id: env.id.clone(),
            display_name: env.display_name.clone(),
            kind: env.kind,
            mode: instance.env.mode,
            owner: Some(instance.owner.label()),
            state: BrowserInstanceState::Live,
            product: identity.product,
            candidate: Some(identity.candidate),
            reason: None,
        })
    }

    pub async fn environment_statuses(&self) -> Vec<BrowserEnvironmentStatus> {
        let ids: Vec<String> = if self.host.legacy_shared {
            vec!["legacy".into()]
        } else {
            let mut ids: Vec<String> = self
                .host
                .environments
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .cloned()
                .collect();
            ids.sort();
            ids
        };
        let mut statuses = Vec::new();
        for id in ids {
            if let Some(status) = self.environment_status(&id).await {
                statuses.push(status);
            }
        }
        statuses
    }

    /// Open a configured environment as a user-owned browser instance (headed
    /// manual login or a background open). Only the user's own manual
    /// environment can be reopened in another mode; an instance held by an
    /// active Agent session is never closed or taken over.
    pub async fn open_environment(
        &self,
        env_id: &str,
        mode_override: Option<BrowserMode>,
        owner_label: &str,
        allow_restart: bool,
    ) -> BrowserResult<BrowserEnvironmentStatus> {
        if self.host.legacy_shared {
            return Err(BrowserError::Unsupported(
                "this browser handle has no configured environments".into(),
            ));
        }
        let mut env = self.config_environment(env_id).ok_or_else(|| {
            BrowserError::Unavailable("browser environment is not available".into())
        })?;
        if env.kind == BrowserEnvironmentKind::Ephemeral {
            return Err(BrowserError::Unavailable(
                "browser environment is not available".into(),
            ));
        }
        if let Some(mode) = mode_override {
            env.mode = mode;
        }
        let start_lock = self.start_lock(&env.id).await;
        let _start = start_lock.lock().await;
        let _starting = Some(self.host.mark_starting(&env.id));
        let existing = self.host.instances.lock().await.get(&env.id).cloned();
        if let Some(instance) = existing {
            match &instance.owner {
                InstanceOwner::Manual(_) => {
                    let (backend, mode) = {
                        let live = instance.live.lock().await;
                        (live.backend.clone(), instance.env.mode)
                    };
                    let alive = !instance.closed.load(Ordering::SeqCst) && backend.is_live().await;
                    if alive && mode == env.mode {
                        drop(_start);
                        drop(_starting);
                        return self.environment_status(&env.id).await.ok_or_else(|| {
                            BrowserError::Unavailable("browser environment is not available".into())
                        });
                    }
                    if alive && mode != env.mode {
                        if !allow_restart {
                            return Err(BrowserError::Conflict(format!(
                                "browser environment '{}' is open in {} mode; mode changes require \
                                 closing and reopening the browser (current pages are not preserved)",
                                env.display_name, mode
                            )));
                        }
                        // Explicit user restart of a manual instance: flush
                        // and close the old instance before reopening.
                        self.host.instances.lock().await.remove(&env.id);
                        instance.closed.store(true, Ordering::SeqCst);
                        backend.shutdown().await;
                    } else if !alive {
                        self.host.instances.lock().await.remove(&env.id);
                        instance.closed.store(true, Ordering::SeqCst);
                        backend.shutdown().await;
                    }
                }
                _ => {
                    return Err(BrowserError::ProfileBusy(format!(
                        "browser environment '{}' is in use by another session",
                        env.display_name
                    )));
                }
            }
        }
        let owner = InstanceOwner::Manual(owner_label.to_string());
        let label = owner.label();
        let instance = self.launch_instance(&env, owner, None, &label).await?;
        let instance = Arc::new(instance);
        let rendered_mode = instance.env.mode;
        let identity = instance.live.lock().await.identity.clone();
        self.host
            .instances
            .lock()
            .await
            .insert(env.id.clone(), instance);
        drop(_start);
        drop(_starting);
        Ok(BrowserEnvironmentStatus {
            id: env.id.clone(),
            display_name: env.display_name.clone(),
            kind: env.kind,
            mode: rendered_mode,
            owner: Some(label),
            state: BrowserInstanceState::Live,
            product: identity.product,
            candidate: Some(identity.candidate),
            reason: None,
        })
    }

    /// Close a configured environment only when it is owned by a manual open.
    /// An active Agent session's instance is never closed from the management
    /// surface; its owner (session end / host shutdown) releases it.
    pub async fn close_environment(&self, env_id: &str) -> BrowserResult<BrowserEnvironmentStatus> {
        if self.host.legacy_shared {
            return Err(BrowserError::Unsupported(
                "this browser handle has no configured environments".into(),
            ));
        }
        let env = self.config_environment(env_id).ok_or_else(|| {
            BrowserError::Unavailable("browser environment is not available".into())
        })?;
        let instance = self.host.instances.lock().await.get(env_id).cloned();
        let Some(instance) = instance else {
            return Ok(BrowserEnvironmentStatus {
                id: env.id.clone(),
                display_name: env.display_name.clone(),
                kind: env.kind,
                mode: env.mode,
                owner: None,
                state: BrowserInstanceState::Closed,
                product: None,
                candidate: None,
                reason: None,
            });
        };
        if !matches!(instance.owner, InstanceOwner::Manual(_)) {
            return Err(BrowserError::ProfileBusy(format!(
                "browser environment '{}' is in use by another session",
                env.display_name
            )));
        }
        self.host.instances.lock().await.remove(env_id);
        instance.closed.store(true, Ordering::SeqCst);
        let backend = { instance.live.lock().await.backend.clone() };
        backend.shutdown().await;
        drop(backend);
        let closed_env = instance.env.clone();
        let closed_mode = instance.env.mode;
        drop(instance);
        self.cleanup_environment_data(&closed_env);
        Ok(BrowserEnvironmentStatus {
            id: env.id.clone(),
            display_name: env.display_name.clone(),
            kind: env.kind,
            mode: closed_mode,
            owner: None,
            state: BrowserInstanceState::Closed,
            product: None,
            candidate: None,
            reason: None,
        })
    }

    /// Wait until a manually opened environment closes (user closed window),
    /// polling through the same liveness truth as status.
    pub async fn wait_environment_closed(&self, env_id: &str) {
        loop {
            let status = self.environment_status(env_id).await;
            match status.map(|s| s.state) {
                Some(BrowserInstanceState::Live | BrowserInstanceState::Starting) => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                _ => return,
            }
        }
    }

    /// Explicit test connection: launch the selected candidate in an isolated
    /// temporary profile, verify its protocol/capabilities, clean up, and
    /// record the outcome in the in-process cache. Does not touch a live
    /// session or another session's tabs.
    pub async fn test_candidate(
        &self,
        selection: BrowserSelection,
        cancel: Option<CancellationToken>,
    ) -> VerificationResult {
        let cancel = cancel.unwrap_or_default();
        let candidate_id = selection.as_string();
        if cancel.is_cancelled() {
            return cancelled_verification(&candidate_id, "");
        }
        self.refresh_discovery();
        let target = match self.resolve_current_target(Some(selection.clone())) {
            Ok(target) => target,
            Err(error) => return verification_failure_result(&error, &candidate_id, ""),
        };
        let candidate = target.candidate;
        let fingerprint = candidate.identity_fingerprint.clone();
        let lock = self.verification.lock_for(&fingerprint);
        let entered = self.verification.sequence();
        let _guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let outcome = cancelled_verification(&candidate.id, &fingerprint);
                let attempt = self
                    .verification
                    .mark_verifying(&candidate.id, &fingerprint);
                self.verification
                    .record_if_current(&candidate.id, &fingerprint, attempt, outcome.clone());
                return outcome;
            }
            guard = lock.lock() => guard,
        };
        if let Some(result) =
            self.verification
                .coalesced_concurrent(&candidate.id, &fingerprint, entered)
        {
            return result;
        }
        let attempt = self
            .verification
            .mark_verifying(&candidate.id, &fingerprint);
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => cancelled_verification(&candidate.id, &fingerprint),
            result = self.probe_candidate_standalone(&candidate, &fingerprint, &cancel) => result,
        };
        self.verification
            .record_if_current(&candidate.id, &fingerprint, attempt, outcome.clone());
        outcome
    }

    async fn probe_candidate_standalone(
        &self,
        candidate: &BrowserCandidate,
        fingerprint: &str,
        cancel: &CancellationToken,
    ) -> VerificationResult {
        let base = self.verification_base();
        if let Err(error) = std::fs::create_dir_all(&base) {
            return verification_failure_result(
                &BrowserError::ProfileUnavailable(format!("create verification profile: {error}")),
                &candidate.id,
                fingerprint,
            );
        }
        let _ = leveler_core::private_fs::restrict_dir(&base);
        let dir = base.join(format!(
            "{}-{}-{}",
            std::process::id(),
            PROBE_PROFILE_COUNTER.fetch_add(1, Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _profile_guard = TempProfile::create(&dir);
        let launch = launch_backend(&candidate.launcher, &dir, &self.env, !self.unrestricted);
        let backend = tokio::select! {
            biased;
            _ = cancel.cancelled() => return cancelled_verification(&candidate.id, fingerprint),
            result = launch => match result {
                Ok(backend) => backend,
                Err(error) => return verification_failure_result(&error, &candidate.id, fingerprint),
            },
        };
        let probe = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                backend.shutdown().await;
                return cancelled_verification(&candidate.id, fingerprint);
            }
            result = probe_backend(&backend, candidate.version.as_deref()) => result,
        };
        backend.shutdown().await;
        match probe {
            Ok(probe) => {
                let fact = crate::verify::fact(
                    &candidate.id,
                    fingerprint,
                    &candidate.identity,
                    probe,
                    false,
                );
                if fact.capabilities.is_partial() {
                    VerificationResult::Partial(fact)
                } else {
                    VerificationResult::Verified(fact)
                }
            }
            Err(error) => {
                let failure = verification_failure(&error, &candidate.id, fingerprint);
                if matches!(error, BrowserError::Unsupported(_)) {
                    VerificationResult::Unsupported(failure)
                } else {
                    VerificationResult::Failed(failure)
                }
            }
        }
    }

    async fn backend_for(
        &self,
        instance: &Arc<Instance>,
    ) -> BrowserResult<Arc<dyn BrowserBackend>> {
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed".into(),
            ));
        }
        let guard = instance.live.lock().await;
        if let Some(reason) = &guard.disconnected {
            return Err(BrowserError::Disconnected(format!(
                "{}: {reason}",
                guard.identity.display_name
            )));
        }
        Ok(guard.backend.clone())
    }

    /// Record a disconnect the moment a protocol call reports one, so status
    /// can never say Live over a dead connection (§24).
    async fn note(&self, instance: &Arc<Instance>, e: BrowserError) -> BrowserError {
        if let BrowserError::Disconnected(reason) = &e
            && !instance.closed.load(Ordering::SeqCst)
        {
            let mut live = instance.live.lock().await;
            if live.disconnected.is_none() {
                live.disconnected = Some(reason.clone());
            }
        }
        e
    }

    async fn guarded<T>(
        &self,
        instance: &Arc<Instance>,
        result: BrowserResult<T>,
    ) -> BrowserResult<T> {
        match result {
            Err(e) => Err(self.note(instance, e).await),
            ok => ok,
        }
    }

    /// The tab this agent session is currently on, within its active
    /// environment instance.
    pub async fn active_tab(&self, session: &BrowserSessionId) -> BrowserResult<TabId> {
        let instance = self.operation_instance(session, None).await?;
        let live = instance.live.lock().await;
        live.active
            .get(session)
            .cloned()
            .ok_or_else(|| BrowserError::TabClosed("this session has no open tab".into()))
    }

    /// A held tab: the instance backend, this tab's serialization guard, and
    /// the generation observed when the lease began.
    async fn acquire_tab(
        &self,
        instance: &Arc<Instance>,
        session: &BrowserSessionId,
        tab: &TabId,
    ) -> BrowserResult<TabLease> {
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed".into(),
            ));
        }
        let (backend, lock) = {
            let mut live = instance.live.lock().await;
            if let Some(reason) = &live.disconnected {
                return Err(BrowserError::Disconnected(reason.clone()));
            }
            own_tab(&live.tabs, session, tab, self.unrestricted)?;
            let backend = live.backend.clone();
            let lock = live
                .tab_locks
                .entry(tab.clone())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone();
            (backend, lock)
        };
        let lease_guard = lock.lock_owned().await;
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed".into(),
            ));
        }
        let generation = {
            let live = instance.live.lock().await;
            if let Some(reason) = &live.disconnected {
                return Err(BrowserError::Disconnected(reason.clone()));
            }
            if !Arc::ptr_eq(&live.backend, &backend) {
                return Err(BrowserError::Disconnected(
                    "the browser instance was replaced".into(),
                ));
            }
            own_tab(&live.tabs, session, tab, self.unrestricted)?;
            live.tabs
                .get(tab)
                .map(|state| state.generation)
                .ok_or_else(|| BrowserError::TabClosed(format!("unknown tab {tab}")))?
        };
        Ok(TabLease {
            backend,
            _guard: lease_guard,
            generation,
        })
    }

    async fn mark_active_if_same(
        &self,
        instance: &Arc<Instance>,
        session: &BrowserSessionId,
        tab: &TabId,
        backend: &Arc<dyn BrowserBackend>,
    ) {
        if instance.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut live = instance.live.lock().await;
        if Arc::ptr_eq(&live.backend, backend)
            && live.tabs.get(tab).and_then(|state| state.session.as_ref()) == Some(session)
        {
            live.active.insert(session.clone(), tab.clone());
        }
    }

    async fn validate_commit_state(
        &self,
        instance: &Arc<Instance>,
        lease: &TabLease,
        tab: &TabId,
    ) -> BrowserResult<()> {
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed during the operation".into(),
            ));
        }
        let live = instance.live.lock().await;
        if let Some(reason) = &live.disconnected {
            return Err(BrowserError::Disconnected(reason.clone()));
        }
        if !Arc::ptr_eq(&live.backend, &lease.backend) {
            return Err(BrowserError::Disconnected(
                "the browser instance was replaced during the operation".into(),
            ));
        }
        let state = live
            .tabs
            .get(tab)
            .ok_or_else(|| BrowserError::TabClosed(format!("tab {tab} is closed")))?;
        if state.generation != lease.generation {
            return Err(BrowserError::RefStale(format!(
                "tab {tab} generation moved concurrently"
            )));
        }
        Ok(())
    }

    async fn commit_generation(
        &self,
        instance: &Arc<Instance>,
        lease: &TabLease,
        tab: &TabId,
        expected: u64,
        next: u64,
    ) -> BrowserResult<()> {
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed during the operation".into(),
            ));
        }
        let mut live = instance.live.lock().await;
        if !Arc::ptr_eq(&live.backend, &lease.backend) {
            return Err(BrowserError::Disconnected(
                "the browser instance was replaced during the operation".into(),
            ));
        }
        let state = live
            .tabs
            .get_mut(tab)
            .ok_or_else(|| BrowserError::TabClosed(format!("tab {tab} is closed")))?;
        if state.generation != expected {
            return Err(BrowserError::RefStale(format!(
                "tab {tab} generation moved concurrently"
            )));
        }
        state.generation = next;
        Ok(())
    }

    async fn commit_bump(
        &self,
        instance: &Arc<Instance>,
        lease: &TabLease,
        tab: &TabId,
    ) -> BrowserResult<u64> {
        let next = lease
            .generation
            .checked_add(1)
            .ok_or_else(|| BrowserError::ActionFailed("snapshot generation overflow".into()))?;
        self.commit_generation(instance, lease, tab, lease.generation, next)
            .await?;
        Ok(next)
    }

    // ── the operations the three tools are built from ───────────────────────

    /// Open `url`, reusing this session's tab or creating one. The only entry
    /// point that starts (or restarts) a browser.
    pub async fn navigate(
        &self,
        session: &BrowserSessionId,
        explicit: Option<BrowserProduct>,
        url: &str,
    ) -> BrowserResult<ActionOutcome> {
        self.navigate_selection(session, explicit.map(BrowserSelection::Product), url)
            .await
    }

    /// Navigate with a built-in product or a host-provided candidate id.
    pub async fn navigate_selection(
        &self,
        session: &BrowserSessionId,
        explicit: Option<BrowserSelection>,
        url: &str,
    ) -> BrowserResult<ActionOutcome> {
        self.navigate_selection_in(session, None, explicit, url)
            .await
    }

    /// Navigate inside an explicit Host environment token (or the session's
    /// active/default environment when omitted).
    pub async fn navigate_selection_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        explicit: Option<BrowserSelection>,
        url: &str,
    ) -> BrowserResult<ActionOutcome> {
        if !self.unrestricted {
            refuse_metadata_target(url)?;
        }
        let instance = self
            .ensure_instance_for_session(session, environment, explicit)
            .await?;
        self.ensure_capability(&instance, "navigate").await?;
        let backend = self.backend_for(&instance).await?;
        let tab = match self.active_tab_in_scoped(session, &instance).await {
            Ok(t) => t,
            Err(_) => self.open_tab(&instance, session, &backend).await?,
        };
        let lease = self.acquire_tab(&instance, session, &tab).await?;
        self.mark_active_if_same(&instance, session, &tab, &lease.backend)
            .await;
        self.guarded(&instance, lease.backend.navigate(&tab, url).await)
            .await?;
        let (final_url, _) = lease.backend.locate(&tab).await.unwrap_or_default();
        if !self.unrestricted && is_metadata_url(&final_url) {
            let _ = lease.backend.navigate(&tab, "about:blank").await;
            return Err(BrowserError::Denied(format!(
                "navigation redirected to cloud instance-metadata address: {final_url}"
            )));
        }
        self.commit_bump(&instance, &lease, &tab).await?;
        self.outcome(&instance, &lease.backend, &tab, true, None)
            .await
    }

    pub async fn reload(&self, session: &BrowserSessionId) -> BrowserResult<ActionOutcome> {
        self.reload_in(session, None).await
    }

    pub async fn reload_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
    ) -> BrowserResult<ActionOutcome> {
        let instance = self.operation_instance(session, environment).await?;
        let backend = self.backend_for(&instance).await?;
        let tab = self.active_tab_in_scoped(session, &instance).await?;
        let lease = self.acquire_tab(&instance, session, &tab).await?;
        self.mark_active_if_same(&instance, session, &tab, &lease.backend)
            .await;
        self.guarded(&instance, lease.backend.reload(&tab).await)
            .await?;
        let _ = backend;
        self.commit_bump(&instance, &lease, &tab).await?;
        self.outcome(&instance, &lease.backend, &tab, true, None)
            .await
    }

    /// A new, empty tab owned by this session.
    pub async fn new_tab(&self, session: &BrowserSessionId) -> BrowserResult<TabId> {
        self.new_tab_in(session, None).await
    }

    pub async fn new_tab_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
    ) -> BrowserResult<TabId> {
        let instance = self.operation_instance(session, environment).await?;
        let backend = self.backend_for(&instance).await?;
        self.open_tab(&instance, session, &backend).await
    }

    async fn open_tab(
        &self,
        instance: &Arc<Instance>,
        session: &BrowserSessionId,
        backend: &Arc<dyn BrowserBackend>,
    ) -> BrowserResult<TabId> {
        let tab = self.guarded(instance, backend.new_tab().await).await?;
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed".into(),
            ));
        }
        let mut live = instance.live.lock().await;
        if !Arc::ptr_eq(&live.backend, backend) {
            return Err(BrowserError::Disconnected(
                "the browser instance was replaced".into(),
            ));
        }
        let generation_base = live.generation_base;
        live.tabs.insert(
            tab.clone(),
            TabState {
                session: Some(session.clone()),
                generation: generation_base,
            },
        );
        live.tab_locks
            .entry(tab.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())));
        live.active.insert(session.clone(), tab.clone());
        Ok(tab)
    }

    pub async fn close_tab(&self, session: &BrowserSessionId, tab: &TabId) -> BrowserResult<()> {
        self.close_tab_in(session, None, tab).await
    }

    pub async fn close_tab_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        tab: &TabId,
    ) -> BrowserResult<()> {
        let instance = self.operation_instance(session, environment).await?;
        let _backend = self.backend_for(&instance).await?;
        let lease = self.acquire_tab(&instance, session, tab).await?;
        self.guarded(&instance, lease.backend.close_tab(tab).await)
            .await?;
        if !instance.closed.load(Ordering::SeqCst) {
            let mut live = instance.live.lock().await;
            if Arc::ptr_eq(&live.backend, &lease.backend) {
                live.tabs.remove(tab);
                live.active.retain(|_, t| t != tab);
                live.tab_locks.remove(tab);
            }
        }
        Ok(())
    }

    pub async fn select_tab(
        &self,
        session: &BrowserSessionId,
        tab: &TabId,
    ) -> BrowserResult<ActionOutcome> {
        self.select_tab_in(session, None, tab).await
    }

    pub async fn select_tab_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        tab: &TabId,
    ) -> BrowserResult<ActionOutcome> {
        let instance = self.operation_instance(session, environment).await?;
        let _backend = self.backend_for(&instance).await?;
        let lease = self.acquire_tab(&instance, session, tab).await?;
        self.mark_active_if_same(&instance, session, tab, &lease.backend)
            .await;
        self.outcome(&instance, &lease.backend, tab, false, None)
            .await
    }

    /// The tabs this session owns, reconciled against what the browser still
    /// has.
    pub async fn tabs(&self, session: &BrowserSessionId) -> BrowserResult<Vec<TabInfo>> {
        self.tabs_in(session, None).await
    }

    pub async fn tabs_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
    ) -> BrowserResult<Vec<TabInfo>> {
        let instance = self.operation_instance(session, environment).await?;
        let backend = self.backend_for(&instance).await?;
        let raw = self.guarded(&instance, backend.list_tabs().await).await?;
        if instance.closed.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser instance was closed".into(),
            ));
        }
        let mut live = instance.live.lock().await;
        if !Arc::ptr_eq(&live.backend, &backend) {
            return Err(BrowserError::Disconnected(
                "the browser instance was replaced".into(),
            ));
        }
        reconcile_tabs(&mut live, &raw);
        let current = live.active.get(session).cloned();
        Ok(owned_tabs(
            &live.tabs,
            &raw,
            session,
            current.as_ref(),
            self.unrestricted,
        ))
    }

    /// A bounded semantic snapshot. Mints a new generation ONLY after the
    /// backend produced the snapshot and the tab/session/instance are still
    /// current.
    pub async fn snapshot(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
    ) -> BrowserResult<BrowserSnapshot> {
        self.snapshot_in(session, None, tab).await
    }

    pub async fn snapshot_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        tab: Option<TabId>,
    ) -> BrowserResult<BrowserSnapshot> {
        let instance = self.operation_instance(session, environment).await?;
        let _backend = self.backend_for(&instance).await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab_in_scoped(session, &instance).await?,
        };
        let lease = self.acquire_tab(&instance, session, &tab).await?;
        self.mark_active_if_same(&instance, session, &tab, &lease.backend)
            .await;
        let next = lease
            .generation
            .checked_add(1)
            .ok_or_else(|| BrowserError::ActionFailed("snapshot generation overflow".into()))?;
        let raw = self
            .guarded(&instance, lease.backend.snapshot(&tab, next).await)
            .await?;
        self.validate_commit_state(&instance, &lease, &tab).await?;
        self.guarded(&instance, lease.backend.commit_snapshot(&tab, next).await)
            .await?;
        self.commit_generation(&instance, &lease, &tab, lease.generation, next)
            .await?;
        let (text, truncated, nodes_returned, approximate_total) =
            budget(&raw.text, raw.nodes, raw.total);
        Ok(BrowserSnapshot {
            tab,
            url: raw.url,
            title: raw.title,
            generation: next,
            text,
            truncated,
            nodes_returned,
            approximate_total,
            environment: environment_ref(&instance.env),
        })
    }

    /// Perform one interaction. The ref's generation is checked HERE, before
    /// any protocol call.
    pub async fn act(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
        act: Act<'_>,
    ) -> BrowserResult<ActionOutcome> {
        let instance = self.operation_instance(session, None).await?;
        self.act_on_instance(&instance, session, tab, act).await
    }

    async fn act_on_instance(
        &self,
        instance: &Arc<Instance>,
        session: &BrowserSessionId,
        tab: Option<TabId>,
        act: Act<'_>,
    ) -> BrowserResult<ActionOutcome> {
        let _backend = self.backend_for(instance).await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab_in_scoped(session, instance).await?,
        };
        let lease = self.acquire_tab(instance, session, &tab).await?;
        self.mark_active_if_same(instance, session, &tab, &lease.backend)
            .await;
        let generation = lease.generation;
        if let Some(r) = act_ref(&act) {
            check_ref(r, generation)?;
        }
        let capability = act_capability(&act);
        self.ensure_capability(instance, capability).await?;
        let before = lease
            .backend
            .locate(&tab)
            .await
            .map(|(u, _)| u)
            .unwrap_or_default();
        let before_tabs: HashSet<TabId> = if matches!(act, Act::Click { .. }) {
            instance.live.lock().await.tabs.keys().cloned().collect()
        } else {
            HashSet::new()
        };
        if let Err(error) = self
            .guarded(instance, lease.backend.act(&tab, &act).await)
            .await
        {
            if let BrowserError::Unsupported(detail) = &error {
                self.mark_capability_unsupported(instance, capability, detail)
                    .await;
            }
            return Err(error);
        }
        let new_tab = if matches!(act, Act::Click { .. }) {
            self.adopt_new_tabs(instance, session, &tab, &before_tabs, &lease.backend)
                .await
        } else {
            None
        };
        let after = lease
            .backend
            .locate(&tab)
            .await
            .map(|(u, _)| u)
            .unwrap_or_default();
        if !self.unrestricted && is_metadata_url(&after) {
            let _ = lease.backend.navigate(&tab, "about:blank").await;
            return Err(BrowserError::Denied(format!(
                "action navigated to cloud instance-metadata address: {after}"
            )));
        }
        let navigated = !before.is_empty() && before != after;
        if navigated {
            self.commit_bump(instance, &lease, &tab).await?;
        }
        self.outcome(instance, &lease.backend, &tab, navigated, new_tab)
            .await
    }

    pub async fn screenshot(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
    ) -> BrowserResult<String> {
        self.screenshot_in(session, None, tab).await
    }

    pub async fn screenshot_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        tab: Option<TabId>,
    ) -> BrowserResult<String> {
        let instance = self.operation_instance(session, environment).await?;
        let _backend = self.backend_for(&instance).await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab_in_scoped(session, &instance).await?,
        };
        let lease = self.acquire_tab(&instance, session, &tab).await?;
        self.ensure_capability(&instance, "screenshot").await?;
        let outcome = self
            .guarded(&instance, lease.backend.screenshot(&tab).await)
            .await;
        if let Err(BrowserError::Unsupported(detail)) = &outcome {
            self.mark_capability_unsupported(&instance, "screenshot", detail)
                .await;
        }
        outcome
    }

    /// Read one observation channel. A backend that has no such channel says
    /// so; it is never served by the other backend (§34).
    pub async fn inspect(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
        kind: InspectKind,
    ) -> BrowserResult<InspectReport> {
        self.inspect_in(session, None, tab, kind).await
    }

    pub async fn inspect_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        tab: Option<TabId>,
        kind: InspectKind,
    ) -> BrowserResult<InspectReport> {
        let instance = self.operation_instance(session, environment).await?;
        let _backend = self.backend_for(&instance).await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab_in_scoped(session, &instance).await?,
        };
        let lease = self.acquire_tab(&instance, session, &tab).await?;
        let capability = match kind {
            InspectKind::Console => "console",
            InspectKind::PageErrors => "page_errors",
            InspectKind::Network => "network",
        };
        self.ensure_capability(&instance, capability).await?;
        let outcome = self
            .guarded(&instance, lease.backend.inspect(&tab, kind).await)
            .await;
        if let Err(BrowserError::Unsupported(detail)) = &outcome {
            self.mark_capability_unsupported(&instance, capability, detail)
                .await;
        }
        outcome
    }

    /// Act on the instance's active environment binding to the tool surface
    /// when an explicit environment was supplied.
    pub async fn act_in(
        &self,
        session: &BrowserSessionId,
        environment: Option<&str>,
        tab: Option<TabId>,
        act: Act<'_>,
    ) -> BrowserResult<ActionOutcome> {
        let instance = self.operation_instance(session, environment).await?;
        self.act_on_instance(&instance, session, tab, act).await
    }

    async fn active_tab_in_scoped(
        &self,
        session: &BrowserSessionId,
        instance: &Arc<Instance>,
    ) -> BrowserResult<TabId> {
        let live = instance.live.lock().await;
        live.active
            .get(session)
            .cloned()
            .ok_or_else(|| BrowserError::TabClosed("this session has no open tab".into()))
    }

    /// Refuse an operation the negotiated capabilities explicitly mark
    /// unsupported, with the browser's real name and reason.
    async fn ensure_capability(&self, instance: &Arc<Instance>, name: &str) -> BrowserResult<()> {
        let live = instance.live.lock().await;
        if let Some(fact) = live
            .capabilities
            .facts
            .iter()
            .find(|fact| fact.name == name && fact.state == CapabilityState::Unsupported)
        {
            let detail = fact
                .detail
                .clone()
                .unwrap_or_else(|| "unsupported by this protocol".into());
            return Err(BrowserError::Unsupported(format!(
                "{} does not support {name}: {detail}",
                live.identity.display_name
            )));
        }
        Ok(())
    }

    async fn mark_capability_unsupported(
        &self,
        instance: &Arc<Instance>,
        name: &str,
        detail: &str,
    ) {
        if instance.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut live = instance.live.lock().await;
        live.capabilities
            .set(name, CapabilityState::Unsupported, Some(detail.to_string()));
    }

    /// Reconcile newly seen browser pages. Ownership comes only from the
    /// browser's structured opener relationship to a tab that already has an
    /// owner; a page with no evidence stays explicitly unowned.
    async fn adopt_new_tabs(
        &self,
        instance: &Arc<Instance>,
        session: &BrowserSessionId,
        clicked: &TabId,
        before_tabs: &HashSet<TabId>,
        backend: &Arc<dyn BrowserBackend>,
    ) -> Option<TabId> {
        let live_tabs = match backend.list_tabs().await {
            Ok(live) => live,
            Err(error) => {
                let _ = self.note(instance, error).await;
                return None;
            }
        };
        if instance.closed.load(Ordering::SeqCst) {
            return None;
        }
        let mut live = instance.live.lock().await;
        if !Arc::ptr_eq(&live.backend, backend) {
            return None;
        }
        let _ = reconcile_tabs(&mut live, &live_tabs);
        // Attribute the popup by its structured opener (the tab this click
        // actually targeted), not by insertion order: concurrent clicks on
        // different tabs can reconcile both popups in one call, and the other
        // click's later reconcile then inserts nothing new.
        let mut adopted = None;
        for raw in &live_tabs {
            if before_tabs.contains(&raw.tab) || raw.opener.as_ref() != Some(clicked) {
                continue;
            }
            if live
                .tabs
                .get(&raw.tab)
                .and_then(|state| state.session.as_ref())
                == Some(session)
            {
                adopted = Some(raw.tab.clone());
            }
        }
        adopted
    }

    async fn outcome(
        &self,
        instance: &Arc<Instance>,
        backend: &Arc<dyn BrowserBackend>,
        tab: &TabId,
        navigated: bool,
        new_tab: Option<TabId>,
    ) -> BrowserResult<ActionOutcome> {
        let (url, title) = backend.locate(tab).await.unwrap_or_default();
        let identity = instance.live.lock().await.identity.clone();
        Ok(ActionOutcome {
            tab: tab.clone(),
            url,
            title,
            navigated,
            new_tab,
            browser: Some(identity),
            environment: environment_ref(&instance.env),
        })
    }
}

fn environment_ref(env: &BrowserEnvironment) -> Option<BrowserEnvironmentRef> {
    Some(BrowserEnvironmentRef {
        id: env.id.clone(),
        display_name: env.display_name.clone(),
        kind: env.kind,
        mode: env.mode,
    })
}

fn candidate_from_discovered(b: &crate::DiscoveredBrowser) -> Option<BrowserCandidate> {
    Some(BrowserCandidate {
        id: b.id.clone(),
        product: b.product,
        launcher: b.launcher.clone()?,
        origin: b.origin,
        trust: b.trust,
        auto_eligible: b.auto_eligible,
        display_name: b.display_name.clone(),
        channel: b.channel.clone(),
        version: b.version.clone(),
        protocol_hint: b.protocol_hint,
        identity: b.identity.clone(),
        identity_fingerprint: b.identity_fingerprint.clone(),
        application_path: b.application_path.clone(),
    })
}

fn full_hash(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Isolated temporary profile for an explicit test connection. Removed when
/// the verification future ends (normally, by cancellation or by error).
struct TempProfile {
    path: PathBuf,
    armed: bool,
}

impl TempProfile {
    fn create(path: &PathBuf) -> Self {
        let _ = std::fs::create_dir_all(path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
        }
        Self {
            path: path.clone(),
            armed: true,
        }
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

async fn launch_backend(
    launcher: &Launcher,
    profile_dir: &std::path::Path,
    env: &EnvSnapshot,
    block_metadata: bool,
) -> BrowserResult<Arc<dyn BrowserBackend>> {
    match launcher {
        Launcher::Cdp { executable } => Ok(Arc::new(
            CdpBackend::launch_with_metadata_block(executable, profile_dir, env, block_metadata)
                .await?,
        )),
        Launcher::WebDriver { driver } => {
            Ok(Arc::new(WebDriverBackend::launch(driver, env).await?))
        }
    }
}

async fn launch_environment_backend(
    launcher: &Launcher,
    env_spec: &BrowserEnvironment,
    env: &EnvSnapshot,
    block_metadata: bool,
    owner_label: &str,
) -> BrowserResult<Arc<dyn BrowserBackend>> {
    match launcher {
        Launcher::Cdp { executable } => Ok(Arc::new(
            CdpBackend::launch_with_options(
                executable,
                &env_spec.profile_dir,
                &env_spec.lock_path,
                env,
                block_metadata,
                env_spec.mode,
                Some(owner_label),
            )
            .await?,
        )),
        Launcher::WebDriver { driver } => {
            // Safari mode support is enforced before launch in
            // `resolve_target_for_env`; the driver path itself is unchanged.
            Ok(Arc::new(WebDriverBackend::launch(driver, env).await?))
        }
    }
}

fn probe_data_url() -> String {
    let html = "<html><body><input aria-label=\"probe-field\"><select aria-label=\"probe-select\"><option value=\"a\">a</option><option value=\"b\">b</option></select><button onclick=\"document.title='probe-ok'\">probe</button></body></html>";
    let mut out = String::from("data:text/html;charset=utf-8,");
    for byte in html.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn ref_for_role(snapshot: &str, role: &str) -> Option<String> {
    for line in snapshot.lines() {
        let trimmed = line.trim_start();
        let rest = trimmed.strip_prefix('[')?;
        let (token, after) = rest.split_once("] ")?;
        if after.starts_with(role) {
            return Some(token.to_string());
        }
    }
    None
}

fn bounded_capability_detail(error: &BrowserError) -> String {
    let text = error.to_string();
    text.chars().take(200).collect()
}

const PROBE_OPTIONAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

async fn probe_capability<F>(capabilities: &mut BrowserCapabilities, name: &str, future: F)
where
    F: std::future::Future<Output = BrowserResult<()>>,
{
    match tokio::time::timeout(PROBE_OPTIONAL_TIMEOUT, future).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            let state = match &error {
                // A single timeout is not proof the capability never works;
                // keep it unverified so later explicit use/retry can succeed.
                BrowserError::Timeout { .. } => CapabilityState::Unverified,
                BrowserError::Disconnected(_) => CapabilityState::Unverified,
                _ => CapabilityState::Unsupported,
            };
            capabilities.set(name, state, Some(bounded_capability_detail(&error)));
        }
        Err(_) => capabilities.set(
            name,
            CapabilityState::Unverified,
            Some(format!(
                "probe did not complete within {}s",
                PROBE_OPTIONAL_TIMEOUT.as_secs()
            )),
        ),
    }
}

/// Probe the essential automation contract on one live backend. Core
/// operations (tab creation, navigation, snapshot) failing invalidates the
/// verification; optional operations failing are negotiated honestly as
/// `Unsupported` or `Unverified` capability facts instead of collapsing the
/// whole browser.
async fn probe_backend(
    backend: &Arc<dyn BrowserBackend>,
    fallback_version: Option<&str>,
) -> BrowserResult<ProbeOutcome> {
    let protocol = backend.protocol().to_string();
    let version = backend
        .version()
        .await
        .or_else(|| fallback_version.map(str::to_string));
    let mut capabilities = BrowserCapabilities::for_protocol(&protocol);
    if protocol == "cdp" {
        let tab = backend.new_tab().await?;
        let core = async {
            backend.navigate(&tab, &probe_data_url()).await?;
            let snap = backend.snapshot(&tab, 1).await?;
            backend.commit_snapshot(&tab, 1).await?;
            let field = ref_for_role(&snap.text, "textbox");
            let select = ref_for_role(&snap.text, "combobox");
            let button = ref_for_role(&snap.text, "button");

            if let Some(r) = field.as_deref() {
                probe_capability(&mut capabilities, "fill", async {
                    backend
                        .act(
                            &tab,
                            &Act::Fill {
                                r#ref: r,
                                text: "probe",
                            },
                        )
                        .await
                })
                .await;
                probe_capability(&mut capabilities, "type", async {
                    backend
                        .act(
                            &tab,
                            &Act::Type {
                                r#ref: r,
                                text: "!",
                            },
                        )
                        .await
                })
                .await;
                probe_capability(&mut capabilities, "press", async {
                    backend
                        .act(
                            &tab,
                            &Act::Press {
                                r#ref: Some(r),
                                key: "Tab",
                            },
                        )
                        .await
                })
                .await;
            } else {
                for cap in ["fill", "type", "press"] {
                    capabilities.set(
                        cap,
                        CapabilityState::Unsupported,
                        Some("probe snapshot did not expose a textbox".into()),
                    );
                }
            }
            if let Some(r) = select.as_deref() {
                let values = vec!["b".to_string()];
                probe_capability(&mut capabilities, "select", async {
                    backend
                        .act(
                            &tab,
                            &Act::Select {
                                r#ref: r,
                                values: &values,
                            },
                        )
                        .await
                })
                .await;
            } else {
                capabilities.set(
                    "select",
                    CapabilityState::Unsupported,
                    Some("probe snapshot did not expose a combobox".into()),
                );
            }
            if let Some(r) = button.as_deref() {
                let click_outcome = tokio::time::timeout(
                    PROBE_OPTIONAL_TIMEOUT,
                    backend.act(&tab, &Act::Click { r#ref: r }),
                )
                .await;
                match click_outcome {
                    Ok(Ok(())) => {
                        let title = backend
                            .locate(&tab)
                            .await
                            .map(|(_, title)| title)
                            .unwrap_or_default();
                        if title != "probe-ok" {
                            capabilities.set(
                                "click",
                                CapabilityState::Unsupported,
                                Some("click did not trigger the page handler".into()),
                            );
                        }
                    }
                    Ok(Err(error)) => {
                        let state = match &error {
                            BrowserError::Timeout { .. } | BrowserError::Disconnected(_) => {
                                CapabilityState::Unverified
                            }
                            _ => CapabilityState::Unsupported,
                        };
                        capabilities.set("click", state, Some(bounded_capability_detail(&error)));
                    }
                    Err(_) => capabilities.set(
                        "click",
                        CapabilityState::Unverified,
                        Some(format!(
                            "probe did not complete within {}s",
                            PROBE_OPTIONAL_TIMEOUT.as_secs()
                        )),
                    ),
                }
            } else {
                capabilities.set(
                    "click",
                    CapabilityState::Unsupported,
                    Some("probe snapshot did not expose a button".into()),
                );
            }
            probe_capability(&mut capabilities, "screenshot", async {
                backend.screenshot(&tab).await.map(|_| ())
            })
            .await;
            for (kind, name) in [
                (InspectKind::Console, "console"),
                (InspectKind::PageErrors, "page_errors"),
                (InspectKind::Network, "network"),
            ] {
                probe_capability(&mut capabilities, name, async {
                    backend.inspect(&tab, kind).await.map(|_| ())
                })
                .await;
            }
            probe_capability(&mut capabilities, "scroll", async {
                backend
                    .act(
                        &tab,
                        &Act::Scroll {
                            r#ref: None,
                            dx: 0.0,
                            dy: 10.0,
                        },
                    )
                    .await
            })
            .await;
            if !backend.is_live().await {
                return Err(BrowserError::Disconnected(
                    "browser connection dropped during verification".into(),
                ));
            }
            Ok::<(), BrowserError>(())
        }
        .await;
        let _ = backend.close_tab(&tab).await;
        core?;
    }
    Ok(ProbeOutcome {
        protocol,
        version,
        capabilities,
    })
}

fn verification_failure(
    error: &BrowserError,
    candidate_id: &str,
    fingerprint: &str,
) -> VerificationFailure {
    let (kind, retryable) = match error {
        BrowserError::Unavailable(_) => (VerificationFailureKind::NotFound, false),
        BrowserError::LaunchFailed(_) => (VerificationFailureKind::NotExecutable, false),
        BrowserError::LaunchExited { .. } => (VerificationFailureKind::ProcessExited, true),
        BrowserError::ProtocolFailed(_) => (VerificationFailureKind::ProtocolNotEstablished, true),
        BrowserError::IdentityChanged(_) => (VerificationFailureKind::IdentityChanged, true),
        BrowserError::Prerequisite(_) => (VerificationFailureKind::AuthorizationRequired, false),
        BrowserError::Denied(_) => (VerificationFailureKind::AuthorizationRequired, false),
        BrowserError::ProfileUnavailable(_) => (VerificationFailureKind::EnvironmentError, true),
        BrowserError::ProfileBusy(_) => (VerificationFailureKind::EnvironmentError, true),
        BrowserError::Disconnected(_) => (VerificationFailureKind::SessionDisconnected, true),
        BrowserError::Timeout { stage, .. } if stage == "launch" => {
            (VerificationFailureKind::LaunchTimeout, true)
        }
        BrowserError::Timeout { .. } => (VerificationFailureKind::ProtocolNotEstablished, true),
        BrowserError::Unsupported(_) => (VerificationFailureKind::ProtocolIncompatible, false),
        BrowserError::ActionFailed(_) | BrowserError::RefStale(_) | BrowserError::TabClosed(_) => {
            (VerificationFailureKind::ProtocolNotEstablished, true)
        }
        BrowserError::Cancelled => (VerificationFailureKind::Cancelled, true),
        BrowserError::Conflict(_) => (VerificationFailureKind::AuthorizationRequired, true),
    };
    VerificationFailure {
        candidate_id: candidate_id.to_string(),
        fingerprint: fingerprint.to_string(),
        kind,
        message: error.to_string(),
        retryable,
    }
}

fn verification_failure_result(
    error: &BrowserError,
    candidate_id: &str,
    fingerprint: &str,
) -> VerificationResult {
    let failure = verification_failure(error, candidate_id, fingerprint);
    if matches!(error, BrowserError::Unsupported(_)) {
        VerificationResult::Unsupported(failure)
    } else {
        VerificationResult::Failed(failure)
    }
}

fn cancelled_verification(candidate_id: &str, fingerprint: &str) -> VerificationResult {
    VerificationResult::Failed(VerificationFailure {
        candidate_id: candidate_id.to_string(),
        fingerprint: fingerprint.to_string(),
        kind: VerificationFailureKind::Cancelled,
        message: "browser verification cancelled".into(),
        retryable: true,
    })
}

fn enrich_unavailable(
    error: BrowserError,
    selection: &BrowserSelection,
    source: ProductSource,
    report: &DiscoveryReport,
) -> BrowserError {
    match error {
        BrowserError::Unavailable(reason) => {
            let subject = match selection {
                BrowserSelection::Product(product) => product.to_string(),
                BrowserSelection::Candidate(id) => format!("browser candidate `{id}`"),
            };
            BrowserError::Unavailable(format!(
                "{subject} is {}, and {reason}; candidates: {}",
                source.as_str(),
                report.candidates_summary()
            ))
        }
        other => other,
    }
}

fn act_capability(act: &Act<'_>) -> &'static str {
    match act {
        Act::Click { .. } => "click",
        Act::Fill { .. } => "fill",
        Act::Type { .. } => "type",
        Act::Press { .. } => "press",
        Act::Select { .. } => "select",
        Act::Scroll { .. } => "scroll",
    }
}

fn act_ref<'a>(act: &Act<'a>) -> Option<&'a str> {
    match act {
        Act::Click { r#ref }
        | Act::Fill { r#ref, .. }
        | Act::Type { r#ref, .. }
        | Act::Select { r#ref, .. } => Some(r#ref),
        Act::Press { r#ref, .. } | Act::Scroll { r#ref, .. } => *r#ref,
    }
}

/// A model-facing ref is `<generation>e<n>`. Self-describing, so a superseded
/// one is refused before any protocol call and without server-side memory.
fn check_ref(r#ref: &str, current: u64) -> BrowserResult<()> {
    let Some((generation, token)) = parse_ref(r#ref) else {
        return Err(BrowserError::RefStale(format!(
            "{ref} is not a ref from a snapshot"
        )));
    };
    let _ = token;
    if generation != current {
        return Err(BrowserError::RefStale(format!(
            "{ref} is from snapshot generation {generation}; this tab is on {current}"
        )));
    }
    Ok(())
}

fn parse_ref(s: &str) -> Option<(u64, u64)> {
    let s = crate::backend::ref_label(s);
    let (generation, rest) = s.split_once('e')?;
    Some((generation.parse().ok()?, rest.parse().ok()?))
}

/// Scoped calls may only act on tabs they own. Existence remains mechanical;
/// a page with no ownership evidence belongs to no session.
fn own_tab(
    tabs: &HashMap<TabId, TabState>,
    session: &BrowserSessionId,
    tab: &TabId,
    unrestricted: bool,
) -> BrowserResult<()> {
    match tabs.get(tab) {
        None => Err(BrowserError::TabClosed(format!("unknown tab {tab}"))),
        Some(s) if !unrestricted && s.session.as_ref() != Some(session) => {
            if s.session.is_none() {
                Err(BrowserError::TabClosed(format!(
                    "tab {tab} has no owning session"
                )))
            } else {
                Err(BrowserError::TabClosed(format!(
                    "tab {tab} belongs to another session"
                )))
            }
        }
        Some(_) => Ok(()),
    }
}

/// Apply call authority to existing tab visibility. Pure, so scoped isolation
/// and unrestricted access are tested without a browser.
fn owned_tabs(
    tabs: &HashMap<TabId, TabState>,
    live: &[crate::backend::RawTab],
    session: &BrowserSessionId,
    current: Option<&TabId>,
    unrestricted: bool,
) -> Vec<TabInfo> {
    let mut out = Vec::new();
    for raw in live {
        match tabs.get(&raw.tab) {
            Some(state) if unrestricted || state.session.as_ref() == Some(session) => {
                out.push(TabInfo {
                    tab: raw.tab.clone(),
                    url: raw.url.clone(),
                    title: raw.title.clone(),
                    active: current == Some(&raw.tab),
                })
            }
            _ => continue,
        }
    }
    out.sort_by(|a, b| a.tab.cmp(&b.tab));
    out
}

/// Fold one raw backend tab list into the Browser's tab map:
/// - newly seen pages enter unowned (generation starts at this instance's base),
/// - ownership is inherited only through structured opener links to an already
///   owned tab (fixed point handles child popups opened by popups),
/// - pages the browser no longer reports are dropped.
///
/// Returns the ids inserted by this reconciliation.
fn reconcile_tabs(live: &mut Live, raw: &[crate::backend::RawTab]) -> Vec<TabId> {
    let mut inserted = Vec::new();
    for tab in raw {
        if !live.tabs.contains_key(&tab.tab) {
            live.tabs.insert(
                tab.tab.clone(),
                TabState {
                    session: None,
                    generation: live.generation_base,
                },
            );
            inserted.push(tab.tab.clone());
        }
    }
    loop {
        let mut changed = false;
        for tab in raw {
            let Some(opener) = &tab.opener else {
                continue;
            };
            let Some(owner) = live
                .tabs
                .get(opener)
                .and_then(|state| state.session.clone())
            else {
                continue;
            };
            if let Some(state) = live.tabs.get_mut(&tab.tab)
                && state.session.is_none()
            {
                state.session = Some(owner);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let alive: std::collections::HashSet<&TabId> = raw.iter().map(|tab| &tab.tab).collect();
    live.tabs.retain(|id, _| alive.contains(id));
    live.active.retain(|_, tab| alive.contains(tab));
    live.tab_locks.retain(|id, _| alive.contains(id));
    inserted.retain(|id| live.tabs.contains_key(id));
    inserted
}

/// Enforce the snapshot output budget. Truncation is always reported.
fn budget(text: &str, nodes: usize, total: usize) -> (String, bool, usize, Option<usize>) {
    if text.len() <= MAX_SNAPSHOT_CHARS && text.lines().count() <= MAX_SNAPSHOT_LINES {
        return (text.to_string(), false, nodes, None);
    }
    let mut out = String::new();
    for (kept, line) in text.lines().enumerate() {
        if kept >= MAX_SNAPSHOT_LINES || out.len() + line.len() + 1 > MAX_SNAPSHOT_CHARS {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    let kept = out.matches("] ").count();
    (out, true, kept, Some(total))
}

/// The one navigation-target rule that survives.
///
/// It is a navigation-target guard, not a network egress boundary: the browser
/// is an explicitly network-authorised capability, so localhost, LAN dev servers
/// and the public internet are reachable, and a page can still attempt
/// subresource/WebSocket/fetch requests. What it does is refuse the model being
/// steered into a cloud instance-metadata endpoint as a page target, including
/// literal, trailing-dot, legacy IPv4, IPv4-mapped and redirect/click outcomes
/// the browser reports. CDP sessions additionally install a best-effort
/// `Network.setBlockedURLs` pattern set for metadata hosts; this is not an OS
/// network sandbox and does not claim to stop every page-initiated request.
fn refuse_metadata_target(url: &str) -> BrowserResult<()> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(BrowserError::Denied(format!(
            "{url} is not an http/https URL"
        )));
    };
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return Err(BrowserError::Denied(format!(
            "{scheme}: is not a scheme the browser navigates to (http/https only)"
        )));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = metadata_host_of_authority(authority);
    if host.is_empty() {
        return Err(BrowserError::Denied(format!("{url} has no host")));
    }
    if is_metadata_host(&host) {
        return Err(BrowserError::Denied(format!(
            "{host} is a cloud instance-metadata address"
        )));
    }
    Ok(())
}

fn metadata_host_of_authority(authority: &str) -> String {
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None => host_port.split(':').next().unwrap_or(host_port),
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) fn is_metadata_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = metadata_host_of_authority(authority);
    !host.is_empty() && is_metadata_host(&host)
}

/// Link-local, which is where every cloud provider parks its metadata service,
/// plus the known provider endpoints and legacy numeric hosts that resolve to
/// them.
fn is_metadata_host(host: &str) -> bool {
    if let Some(v4) = parse_ipv4_legacy(host) {
        return v4.is_link_local() || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200);
    }
    if let Ok(v6) = host.parse::<std::net::Ipv6Addr>() {
        let seg = v6.segments();
        // fe80::/10 link-local, plus the fd00:ec2::254 EC2 IPv6 endpoint.
        if (seg[0] & 0xffc0) == 0xfe80
            || v6 == "fd00:ec2::254".parse::<std::net::Ipv6Addr>().unwrap()
        {
            return true;
        }
        if let Some(v4) = v6.to_ipv4_mapped() {
            return v4.is_link_local() || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200);
        }
        return false;
    }
    matches!(host, "metadata.google.internal" | "metadata.goog")
}

/// Parse the `inet_aton` legacy numeric forms accepted by Chromium: decimal,
/// octal and hexadecimal parts with one to four components.
fn parse_ipv4_legacy(host: &str) -> Option<std::net::Ipv4Addr> {
    if host.is_empty() {
        return None;
    }
    let parts = host.split('.').collect::<Vec<_>>();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let mut values = Vec::with_capacity(parts.len());
    for part in &parts {
        let value = if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
            if hex.is_empty() {
                0
            } else {
                u32::from_str_radix(hex, 16).ok()?
            }
        } else if part.len() > 1 && part.starts_with('0') {
            u32::from_str_radix(&part[1..], 8).ok()?
        } else {
            part.parse::<u32>().ok()?
        };
        values.push(value);
    }
    let n = values.len();
    let max = |idx: usize| -> u64 {
        if idx == n - 1 {
            1u64 << (8 * (5 - n))
        } else {
            256
        }
    };
    for (idx, value) in values.iter().enumerate() {
        if u64::from(*value) >= max(idx) {
            return None;
        }
    }
    let addr = match n {
        1 => values[0],
        2 => (values[0] << 24) | values[1],
        3 => (values[0] << 24) | (values[1] << 16) | values[2],
        _ => (values[0] << 24) | (values[1] << 16) | (values[2] << 8) | values[3],
    };
    Some(std::net::Ipv4Addr::from(addr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::RawTab;
    use crate::{CandidateOrigin, CandidateTrust, SignatureInfo};

    fn state(session: &str) -> TabState {
        TabState {
            session: Some(BrowserSessionId::new(session)),
            generation: 0,
        }
    }

    fn raw(id: &str, url: &str, title: &str) -> RawTab {
        RawTab {
            tab: TabId::new(id),
            url: url.into(),
            title: title.into(),
            opener: None,
        }
    }

    #[test]
    fn a_session_sees_only_its_own_tabs() {
        let mut tabs = HashMap::new();
        tabs.insert(TabId::new("t1"), state("A"));
        tabs.insert(TabId::new("t2"), state("B"));
        let live = [raw("t1", "http://a", "A"), raw("t2", "http://b", "B")];

        let a = owned_tabs(&tabs, &live, &BrowserSessionId::new("A"), None, false);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].tab.as_str(), "t1");
        assert!(a.iter().all(|t| t.url != "http://b" && t.title != "B"));

        let b = owned_tabs(&tabs, &live, &BrowserSessionId::new("B"), None, false);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].tab.as_str(), "t2");
    }

    #[test]
    fn a_tab_the_browser_no_longer_has_disappears() {
        let mut tabs = HashMap::new();
        tabs.insert(TabId::new("t1"), state("A"));
        tabs.insert(TabId::new("t2"), state("A"));
        let live = [raw("t1", "http://a", "A")];
        let a = owned_tabs(&tabs, &live, &BrowserSessionId::new("A"), None, false);
        assert_eq!(a.len(), 1);
    }

    #[test]
    fn only_the_focused_tab_is_active() {
        let mut tabs = HashMap::new();
        tabs.insert(TabId::new("t1"), state("A"));
        tabs.insert(TabId::new("t3"), state("A"));
        let live = [raw("t1", "u1", "x"), raw("t3", "u3", "y")];
        let cur = TabId::new("t3");
        let a = owned_tabs(&tabs, &live, &BrowserSessionId::new("A"), Some(&cur), false);
        let active: Vec<_> = a
            .iter()
            .filter(|t| t.active)
            .map(|t| t.tab.as_str())
            .collect();
        assert_eq!(active, vec!["t3"]);
    }

    #[test]
    fn unrestricted_call_accesses_foreign_tabs_without_transferring_ownership() {
        let mut tabs = HashMap::new();
        tabs.insert(TabId::new("t1"), state("A"));
        let session = BrowserSessionId::new("B");
        assert!(own_tab(&tabs, &session, &TabId::new("t1"), true).is_ok());
        let live = [raw("t1", "http://a", "A")];
        assert_eq!(owned_tabs(&tabs, &live, &session, None, true).len(), 1);
        assert_eq!(
            tabs[&TabId::new("t1")].session,
            Some(BrowserSessionId::new("A"))
        );
        assert!(own_tab(&tabs, &session, &TabId::new("unknown"), true).is_err());
        assert!(own_tab(&tabs, &session, &TabId::new("t1"), false).is_err());
    }

    #[test]
    fn another_sessions_tab_is_refused() {
        let mut tabs = HashMap::new();
        tabs.insert(TabId::new("t1"), state("A"));
        assert!(own_tab(&tabs, &BrowserSessionId::new("A"), &TabId::new("t1"), false).is_ok());
        assert!(matches!(
            own_tab(&tabs, &BrowserSessionId::new("B"), &TabId::new("t1"), false),
            Err(BrowserError::TabClosed(_))
        ));
        assert!(matches!(
            own_tab(&tabs, &BrowserSessionId::new("A"), &TabId::new("t9"), false),
            Err(BrowserError::TabClosed(_))
        ));
    }

    #[test]
    fn a_ref_from_a_superseded_snapshot_is_stale_before_any_protocol_call() {
        assert!(check_ref("7e12", 7).is_ok());
        assert!(check_ref("[7e12]", 7).is_ok());
        let e = check_ref("6e12", 7).unwrap_err();
        assert!(matches!(e, BrowserError::RefStale(_)), "{e:?}");
        assert!(e.to_string().contains("generation 6"), "{e}");
        // Nothing that is not a snapshot ref resolves to an element.
        assert!(check_ref("e12", 7).is_err());
        assert!(check_ref("button", 7).is_err());
        assert!(check_ref("", 7).is_err());
    }

    #[test]
    fn truncation_is_reported_never_silent() {
        let short = "[1e1] button \"Go\"";
        let (text, trunc, nodes, total) = budget(short, 1, 1);
        assert_eq!(text, short);
        assert!(!trunc && nodes == 1 && total.is_none());

        let long: String = (0..MAX_SNAPSHOT_LINES + 50)
            .map(|i| format!("[1e{i}] button \"b{i}\"\n"))
            .collect();
        let (_t, trunc, _n, total) = budget(&long, 550, 550);
        assert!(trunc);
        assert_eq!(total, Some(550));
    }

    /// The browser is a network-authorised capability, so the ordinary web —
    /// localhost, a LAN dev box, the public internet — is reachable.
    #[test]
    fn ordinary_navigation_targets_are_allowed() {
        for url in [
            "http://localhost:3000/users",
            "http://127.0.0.1:5173/",
            "https://[::1]:8080/",
            "http://192.168.1.50:3000/",
            "http://10.0.0.7/app",
            "https://example.com/docs",
            "https://api.github.com/repos",
        ] {
            assert!(
                refuse_metadata_target(url).is_ok(),
                "{url} must be reachable"
            );
        }
    }

    /// The one exception, and the reason for it: reading instance metadata is
    /// a credential read, not a page visit.
    #[test]
    fn instance_metadata_endpoints_are_refused() {
        for url in [
            "http://169.254.169.254/latest/meta-data/",
            "http://169.254.169.254./latest/meta-data/",
            "http://[fe80::1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://[::ffff:a9fe:a9fe]/",
            "http://2852039166/latest/meta-data/",
            "http://0xa9fea9fe/latest/meta-data/",
            "http://0251.0376.0251.0376/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://metadata.google.internal./computeMetadata/v1/",
            "http://metadata.goog./computeMetadata/v1/",
            "http://[fd00:ec2::254]/latest/meta-data/",
        ] {
            let e = refuse_metadata_target(url).unwrap_err();
            assert!(matches!(e, BrowserError::Denied(_)), "{url}: {e:?}");
        }
    }

    #[test]
    fn only_http_urls_are_navigated_to() {
        for url in [
            "file:///etc/passwd",
            "data:text/html,x",
            "ftp://h/",
            "not-a-url",
        ] {
            assert!(refuse_metadata_target(url).is_err(), "{url}");
        }
    }

    #[derive(Default)]
    struct FakeBackend {
        alive: Arc<std::sync::atomic::AtomicBool>,
        shutdown_called: Arc<std::sync::atomic::AtomicBool>,
    }

    impl FakeBackend {
        fn new(alive: bool) -> (Arc<Self>, Arc<std::sync::atomic::AtomicBool>) {
            let shutdown_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
            (
                Arc::new(Self {
                    alive: Arc::new(std::sync::atomic::AtomicBool::new(alive)),
                    shutdown_called: shutdown_called.clone(),
                }),
                shutdown_called,
            )
        }
    }

    #[async_trait::async_trait]
    impl BrowserBackend for FakeBackend {
        async fn new_tab(&self) -> BrowserResult<TabId> {
            Ok(TabId::new("fake-tab"))
        }
        async fn close_tab(&self, _tab: &TabId) -> BrowserResult<()> {
            Ok(())
        }
        async fn list_tabs(&self) -> BrowserResult<Vec<crate::backend::RawTab>> {
            Ok(Vec::new())
        }
        async fn navigate(&self, _tab: &TabId, _url: &str) -> BrowserResult<()> {
            Ok(())
        }
        async fn reload(&self, _tab: &TabId) -> BrowserResult<()> {
            Ok(())
        }
        async fn locate(&self, _tab: &TabId) -> BrowserResult<(String, String)> {
            Ok(("http://example.test/".into(), "Fake".into()))
        }
        async fn snapshot(
            &self,
            _tab: &TabId,
            _generation: u64,
        ) -> BrowserResult<crate::backend::RawSnapshot> {
            Ok(crate::backend::RawSnapshot {
                url: "http://example.test/".into(),
                title: "Fake".into(),
                text: String::new(),
                nodes: 0,
                total: 0,
            })
        }
        async fn act(&self, _tab: &TabId, _act: &Act<'_>) -> BrowserResult<()> {
            Ok(())
        }
        async fn screenshot(&self, _tab: &TabId) -> BrowserResult<String> {
            Ok(String::new())
        }
        async fn inspect(&self, _tab: &TabId, _kind: InspectKind) -> BrowserResult<InspectReport> {
            Ok(InspectReport::Console(Vec::new()))
        }
        async fn is_live(&self) -> bool {
            self.alive.load(std::sync::atomic::Ordering::SeqCst)
        }
        async fn shutdown(&self) {
            self.shutdown_called
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn fake_live(
        backend: Arc<FakeBackend>,
        product: BrowserProduct,
        tabs: &[(&str, &str)],
    ) -> Live {
        let mut map = HashMap::new();
        for (tab, session) in tabs {
            map.insert(TabId::new(*tab), state(session));
        }
        Live {
            backend,
            identity: BrowserIdentity {
                candidate: format!("{product}:test"),
                product: Some(product),
                display_name: product.as_str().to_string(),
                protocol: "cdp".into(),
                version: None,
            },
            capabilities: BrowserCapabilities::for_protocol("cdp"),
            tabs: map,
            active: HashMap::new(),
            generation_base: 0,
            tab_locks: HashMap::new(),
            disconnected: None,
        }
    }

    fn test_browser() -> Browser {
        Browser::new_with_discovery(
            EnvSnapshot::new([], std::path::PathBuf::new(), std::env::temp_dir()),
            std::env::temp_dir().join("leveler-browser-session-test"),
            None,
            DiscoveryInput::default(),
        )
    }

    async fn install_live(browser: &Browser, live: Live) {
        let instance = Arc::new(Instance {
            env: legacy_environment(&browser.profile_dir),
            owner: InstanceOwner::SharedLegacy,
            closed: AtomicBool::new(false),
            live: Mutex::new(live),
        });
        browser
            .host
            .instances
            .lock()
            .await
            .insert("legacy".into(), instance);
    }

    async fn legacy_instance(browser: &Browser) -> Option<Arc<Instance>> {
        browser.host.instances.lock().await.get("legacy").cloned()
    }

    async fn legacy_has_tab(browser: &Browser, tab: &str) -> bool {
        let Some(instance) = legacy_instance(browser).await else {
            return false;
        };
        let live = instance.live.lock().await;
        live.tabs.contains_key(&TabId::new(tab))
    }

    #[tokio::test]
    async fn status_reports_disconnected_when_backend_is_no_longer_live() {
        let browser = test_browser();
        let (backend, _) = FakeBackend::new(false);
        install_live(&browser, fake_live(backend, BrowserProduct::Chrome, &[])).await;
        let status = browser.status().await;
        assert!(
            matches!(status, BrowserStatus::Disconnected { .. }),
            "dead backend must not report Live: {status:?}"
        );
    }

    #[tokio::test]
    async fn product_switch_refuses_when_another_session_owns_tabs() {
        let browser = test_browser();
        let (backend, shutdown) = FakeBackend::new(true);
        install_live(
            &browser,
            fake_live(backend, BrowserProduct::Chrome, &[("t1", "session-a")]),
        )
        .await;
        let error = browser
            .navigate(
                &BrowserSessionId::new("session-b"),
                Some(BrowserProduct::Edge),
                "http://127.0.0.1:9/",
            )
            .await
            .expect_err("foreign session owns shared browser state");
        let text = error.to_string();
        assert!(
            matches!(error, BrowserError::Conflict(_)),
            "expected structured conflict, got {error:?}"
        );
        assert!(
            !shutdown.load(std::sync::atomic::Ordering::SeqCst),
            "conflict must not shut down the shared browser"
        );
        assert!(
            legacy_instance(&browser).await.is_some(),
            "shared browser must remain live"
        );
        assert!(
            text.contains("session-a") || text.contains("another session"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn unavailable_switch_target_does_not_shut_down_existing_browser() {
        let browser = test_browser();
        let (backend, shutdown) = FakeBackend::new(true);
        install_live(
            &browser,
            fake_live(backend, BrowserProduct::Chrome, &[("t1", "session-a")]),
        )
        .await;
        // Edge is not installed in this empty EnvSnapshot.
        let error = browser
            .navigate(
                &BrowserSessionId::new("session-a"),
                Some(BrowserProduct::Edge),
                "http://127.0.0.1:9/",
            )
            .await
            .expect_err("Edge unavailable");
        assert!(matches!(error, BrowserError::Unavailable(_)), "{error:?}");
        assert!(
            !shutdown.load(std::sync::atomic::Ordering::SeqCst),
            "failed switch must not destroy the live browser"
        );
        assert!(legacy_instance(&browser).await.is_some());
    }

    #[tokio::test]
    async fn discovery_refresh_preserves_live_session_and_its_product() {
        let browser = test_browser();
        let (fake, _) = FakeBackend::new(true);
        install_live(
            &browser,
            fake_live(fake, BrowserProduct::Chrome, &[("t1", "A")]),
        )
        .await;
        browser.refresh_discovery();
        assert!(matches!(
            browser.status().await,
            BrowserStatus::Live { browser, .. }
                if browser.product == Some(BrowserProduct::Chrome)
        ));
        assert_eq!(browser.live_product().await, Some(BrowserProduct::Chrome));
        assert!(legacy_has_tab(&browser, "t1").await);
    }

    #[tokio::test]
    async fn live_session_keeps_browser_capability_relevant_when_no_candidate_remains() {
        let browser = test_browser();
        assert!(!browser.has_supported_candidate());
        let (fake, _) = FakeBackend::new(true);
        install_live(&browser, fake_live(fake, BrowserProduct::Chrome, &[])).await;
        assert!(browser.live_product().await.is_some());
        assert!(
            browser
                .unavailable_detail()
                .contains("no native browser candidates")
        );
    }

    #[tokio::test]
    async fn shutdown_is_idempotent_and_clears_live_state() {
        let browser = test_browser();
        let (fake, shutdown_called) = FakeBackend::new(true);
        install_live(&browser, fake_live(fake, BrowserProduct::Chrome, &[])).await;
        browser.shutdown().await;
        browser.shutdown().await;
        assert!(shutdown_called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(matches!(browser.status().await, BrowserStatus::NotStarted));
    }

    #[tokio::test]
    async fn approval_level_authority_cannot_access_foreign_tabs_or_metadata() {
        // Same call authority wiring the tools use after admission: a non-Full
        // call must keep tab ownership and the metadata navigation guard.
        let browser = test_browser().with_call_authority(false);
        let (fake, _) = FakeBackend::new(true);
        let live = fake_live(fake, BrowserProduct::Chrome, &[("t1", "session-A")]);
        install_live(&browser, live).await;
        let other = BrowserSessionId::new("session-B");
        let err = browser
            .act(
                &other,
                Some(TabId::new("t1")),
                Act::Scroll {
                    r#ref: None,
                    dx: 0.0,
                    dy: 1.0,
                },
            )
            .await
            .expect_err("non-Full call must not act on another session's tab");
        assert!(matches!(err, BrowserError::TabClosed(_)), "{err:?}");
        let err = browser
            .navigate(
                &other,
                Some(BrowserProduct::Chrome),
                "http://169.254.169.254/",
            )
            .await
            .expect_err("non-Full navigation must still refuse metadata");
        assert!(matches!(err, BrowserError::Denied(_)), "{err:?}");
    }

    struct PartialProbeBackend {
        title: std::sync::Mutex<String>,
    }

    #[async_trait::async_trait]
    impl BrowserBackend for PartialProbeBackend {
        fn protocol(&self) -> &'static str {
            "cdp"
        }
        async fn version(&self) -> Option<String> {
            Some("Custom/1.2.3".into())
        }
        async fn new_tab(&self) -> BrowserResult<TabId> {
            Ok(TabId::new("probe-tab"))
        }
        async fn close_tab(&self, _tab: &TabId) -> BrowserResult<()> {
            Ok(())
        }
        async fn list_tabs(&self) -> BrowserResult<Vec<RawTab>> {
            Ok(vec![])
        }
        async fn navigate(&self, _tab: &TabId, _url: &str) -> BrowserResult<()> {
            Ok(())
        }
        async fn reload(&self, _tab: &TabId) -> BrowserResult<()> {
            Ok(())
        }
        async fn locate(&self, _tab: &TabId) -> BrowserResult<(String, String)> {
            let title = self
                .title
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Ok(("data:text/html,probe".into(), title))
        }
        async fn snapshot(
            &self,
            _tab: &TabId,
            generation: u64,
        ) -> BrowserResult<crate::backend::RawSnapshot> {
            Ok(crate::backend::RawSnapshot {
                url: "data:text/html,probe".into(),
                title: self
                    .title
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
                text: format!(
                    "[{generation}e1] textbox \"probe-field\"\n[{generation}e2] combobox \"probe-select\"\n[{generation}e3] button \"probe\""
                ),
                nodes: 3,
                total: 3,
            })
        }
        async fn act(&self, _tab: &TabId, act: &Act<'_>) -> BrowserResult<()> {
            if matches!(act, Act::Click { .. }) {
                *self
                    .title
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = "probe-ok".into();
            }
            Ok(())
        }
        async fn screenshot(&self, _tab: &TabId) -> BrowserResult<String> {
            Err(BrowserError::Unsupported(
                "screenshot unsupported by this protocol".into(),
            ))
        }
        async fn inspect(&self, _tab: &TabId, kind: InspectKind) -> BrowserResult<InspectReport> {
            match kind {
                InspectKind::Network => Err(BrowserError::Unsupported(
                    "network observation unsupported".into(),
                )),
                _ => Ok(InspectReport::Console(Vec::new())),
            }
        }
        async fn is_live(&self) -> bool {
            true
        }
        async fn shutdown(&self) {}
    }

    #[tokio::test]
    async fn probe_negotiates_partial_capabilities_without_failing_the_whole_browser() {
        let backend: Arc<dyn BrowserBackend> = Arc::new(PartialProbeBackend {
            title: std::sync::Mutex::new(String::new()),
        });
        let probe = probe_backend(&backend, None)
            .await
            .expect("core navigate/snapshot succeed");
        assert_eq!(probe.protocol, "cdp");
        assert_eq!(probe.version.as_deref(), Some("Custom/1.2.3"));
        assert!(probe.capabilities.supports("navigate"));
        assert!(probe.capabilities.supports("snapshot"));
        assert!(probe.capabilities.supports("click"));
        assert!(probe.capabilities.supports("fill"));
        assert!(probe.capabilities.supports("select"));
        assert!(probe.capabilities.supports("console"));
        assert!(!probe.capabilities.supports("screenshot"));
        assert!(!probe.capabilities.supports("network"));
        assert!(probe.capabilities.is_partial());
        let unsupported = probe.capabilities.unsupported();
        assert!(unsupported.iter().any(|f| f.name == "screenshot"));
        assert!(unsupported.iter().any(|f| f.name == "network"));
    }

    #[tokio::test]
    async fn probe_core_failure_returns_a_typed_error_not_a_verified_outcome() {
        struct NoPageBackend;
        #[async_trait::async_trait]
        impl BrowserBackend for NoPageBackend {
            async fn new_tab(&self) -> BrowserResult<TabId> {
                Ok(TabId::new("t"))
            }
            async fn close_tab(&self, _tab: &TabId) -> BrowserResult<()> {
                Ok(())
            }
            async fn list_tabs(&self) -> BrowserResult<Vec<RawTab>> {
                Ok(vec![])
            }
            async fn navigate(&self, _tab: &TabId, _url: &str) -> BrowserResult<()> {
                Err(BrowserError::Unsupported(
                    "CDP Page domain is unavailable".into(),
                ))
            }
            async fn reload(&self, _tab: &TabId) -> BrowserResult<()> {
                Ok(())
            }
            async fn locate(&self, _tab: &TabId) -> BrowserResult<(String, String)> {
                Ok((String::new(), String::new()))
            }
            async fn snapshot(
                &self,
                _tab: &TabId,
                _generation: u64,
            ) -> BrowserResult<crate::backend::RawSnapshot> {
                unreachable!()
            }
            async fn act(&self, _tab: &TabId, _act: &Act<'_>) -> BrowserResult<()> {
                Ok(())
            }
            async fn screenshot(&self, _tab: &TabId) -> BrowserResult<String> {
                Ok(String::new())
            }
            async fn inspect(
                &self,
                _tab: &TabId,
                _kind: InspectKind,
            ) -> BrowserResult<InspectReport> {
                Ok(InspectReport::Console(Vec::new()))
            }
            async fn is_live(&self) -> bool {
                true
            }
            async fn shutdown(&self) {}
        }
        let backend: Arc<dyn BrowserBackend> = Arc::new(NoPageBackend);
        let error = probe_backend(&backend, None)
            .await
            .expect_err("missing Page domain cannot verify automation");
        assert!(matches!(error, BrowserError::Unsupported(_)), "{error:?}");
    }

    #[tokio::test]
    async fn unsupported_negotiated_capability_is_refused_before_protocol_call() {
        let browser = test_browser();
        let (fake, _) = FakeBackend::new(true);
        let mut live = fake_live(fake, BrowserProduct::Chrome, &[("t1", "A")]);
        live.capabilities.set(
            "scroll",
            CapabilityState::Unsupported,
            Some("probe timed out".into()),
        );
        install_live(&browser, live).await;
        let session = BrowserSessionId::new("A");
        let err = browser
            .act(
                &session,
                Some(TabId::new("t1")),
                Act::Scroll {
                    r#ref: None,
                    dx: 0.0,
                    dy: 10.0,
                },
            )
            .await
            .expect_err("unsupported capability must be refused");
        assert!(matches!(err, BrowserError::Unsupported(_)), "{err:?}");
        assert!(err.to_string().contains("scroll"), "{err}");
        assert!(err.to_string().contains("probe timed out"), "{err}");
    }

    #[derive(Clone)]
    struct ScriptedBackend {
        alive: Arc<std::sync::atomic::AtomicBool>,
        tabs: Arc<std::sync::Mutex<Vec<RawTab>>>,
        fail_snapshot: Arc<std::sync::atomic::AtomicBool>,
        snapshot_sleep_ms: u64,
        snapshot_calls: Arc<AtomicU64>,
        act_calls: Arc<AtomicU64>,
        fail_commit: Arc<std::sync::atomic::AtomicBool>,
        commit_calls: Arc<AtomicU64>,
        act_popups: Arc<std::sync::Mutex<Option<Vec<RawTab>>>>,
        act_barrier: Arc<std::sync::Mutex<Option<Arc<tokio::sync::Barrier>>>>,
    }

    impl ScriptedBackend {
        fn new(tabs: Vec<RawTab>) -> Arc<Self> {
            Arc::new(Self {
                alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                tabs: Arc::new(std::sync::Mutex::new(tabs)),
                fail_snapshot: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                snapshot_sleep_ms: 0,
                snapshot_calls: Arc::new(AtomicU64::new(0)),
                act_calls: Arc::new(AtomicU64::new(0)),
                fail_commit: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                commit_calls: Arc::new(AtomicU64::new(0)),
                act_popups: Arc::new(std::sync::Mutex::new(None)),
                act_barrier: Arc::new(std::sync::Mutex::new(None)),
            })
        }

        fn add_popups_during_concurrent_act(
            &self,
            tabs: Vec<RawTab>,
            barrier: Arc<tokio::sync::Barrier>,
        ) {
            *self.act_popups.lock().unwrap() = Some(tabs);
            *self.act_barrier.lock().unwrap() = Some(barrier);
        }

        fn set_tabs(&self, tabs: Vec<RawTab>) {
            *self.tabs.lock().unwrap() = tabs;
        }
    }

    #[async_trait::async_trait]
    impl BrowserBackend for ScriptedBackend {
        async fn new_tab(&self) -> BrowserResult<TabId> {
            Ok(TabId::new("scripted-tab"))
        }
        async fn close_tab(&self, _tab: &TabId) -> BrowserResult<()> {
            Ok(())
        }
        async fn list_tabs(&self) -> BrowserResult<Vec<RawTab>> {
            Ok(self.tabs.lock().unwrap().clone())
        }
        async fn navigate(&self, _tab: &TabId, _url: &str) -> BrowserResult<()> {
            Ok(())
        }
        async fn reload(&self, _tab: &TabId) -> BrowserResult<()> {
            Ok(())
        }
        async fn locate(&self, _tab: &TabId) -> BrowserResult<(String, String)> {
            Ok(("http://example.test/".into(), "Scripted".into()))
        }
        async fn snapshot(
            &self,
            _tab: &TabId,
            generation: u64,
        ) -> BrowserResult<crate::backend::RawSnapshot> {
            self.snapshot_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.snapshot_sleep_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.snapshot_sleep_ms)).await;
            }
            if self.fail_snapshot.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(BrowserError::ActionFailed(
                    "page script failed: Uncaught".into(),
                ));
            }
            Ok(crate::backend::RawSnapshot {
                url: "http://example.test/".into(),
                title: "Scripted".into(),
                text: format!("[{generation}e1] button \"Run\""),
                nodes: 1,
                total: 1,
            })
        }
        async fn commit_snapshot(&self, _tab: &TabId, _generation: u64) -> BrowserResult<()> {
            self.commit_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.fail_commit.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(BrowserError::ActionFailed(
                    "snapshot page state changed before commit".into(),
                ));
            }
            Ok(())
        }
        async fn act(&self, _tab: &TabId, _act: &Act<'_>) -> BrowserResult<()> {
            self.act_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(tabs) = self.act_popups.lock().unwrap().take() {
                *self.tabs.lock().unwrap() = tabs;
            }
            let barrier = self.act_barrier.lock().unwrap().clone();
            if let Some(barrier) = barrier {
                barrier.wait().await;
            }
            Ok(())
        }
        async fn screenshot(&self, _tab: &TabId) -> BrowserResult<String> {
            Ok(String::new())
        }
        async fn inspect(&self, _tab: &TabId, _kind: InspectKind) -> BrowserResult<InspectReport> {
            Ok(InspectReport::Console(Vec::new()))
        }
        async fn is_live(&self) -> bool {
            self.alive.load(std::sync::atomic::Ordering::SeqCst)
        }
        async fn shutdown(&self) {
            self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn scripted_live(
        backend: Arc<ScriptedBackend>,
        generation_base: u64,
        tabs: &[(&str, Option<&str>, u64)],
    ) -> Live {
        let mut map = HashMap::new();
        let mut active = HashMap::new();
        for (tab, owner, generation) in tabs {
            let id = TabId::new(*tab);
            map.insert(
                id.clone(),
                TabState {
                    session: owner.map(BrowserSessionId::new),
                    generation: *generation,
                },
            );
            if let Some(owner) = owner {
                active.entry(BrowserSessionId::new(*owner)).or_insert(id);
            }
        }
        Live {
            backend,
            identity: BrowserIdentity {
                candidate: "chrome-for-testing:test".into(),
                product: Some(BrowserProduct::Chrome),
                display_name: "Google Chrome for Testing".into(),
                protocol: "cdp".into(),
                version: None,
            },
            capabilities: BrowserCapabilities::for_protocol("cdp"),
            tabs: map,
            active,
            generation_base,
            tab_locks: HashMap::new(),
            disconnected: None,
        }
    }

    #[tokio::test]
    async fn failed_snapshot_keeps_generation_and_previous_ref_valid() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![raw("t1", "http://a", "A")]);
        install_live(
            &browser,
            scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]),
        )
        .await;
        let session = BrowserSessionId::new("A");

        let first = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(first.generation, 1);
        backend
            .fail_snapshot
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let error = browser
            .snapshot(&session, None)
            .await
            .expect_err("script failure is not a snapshot");
        assert!(matches!(error, BrowserError::ActionFailed(_)), "{error:?}");
        // Generation was not advanced: the old ref is still accepted.
        browser
            .act(&session, None, Act::Click { r#ref: "1e1" })
            .await
            .expect("previous valid ref must survive a failed snapshot");

        backend
            .fail_snapshot
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let second = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(second.generation, 2);
        let stale = browser
            .act(&session, None, Act::Click { r#ref: "1e1" })
            .await
            .expect_err("a successful snapshot supersedes the old generation");
        assert!(matches!(stale, BrowserError::RefStale(_)), "{stale:?}");
    }

    #[tokio::test]
    async fn concurrent_snapshots_on_one_tab_are_serialized() {
        let browser = Arc::new(test_browser());
        let mut backend = ScriptedBackend::new(vec![raw("t1", "http://a", "A")]);
        Arc::get_mut(&mut backend).unwrap().snapshot_sleep_ms = 80;
        install_live(
            &browser,
            scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]),
        )
        .await;
        let session = BrowserSessionId::new("A");
        let (a, b) = tokio::join!(
            browser.snapshot(&session, None),
            browser.snapshot(&session, None)
        );
        let a = a.expect("first snapshot");
        let b = b.expect("second snapshot");
        let mut gens = vec![a.generation, b.generation];
        gens.sort_unstable();
        assert_eq!(gens, vec![1, 2], "snapshots must not share a generation");
        assert!(a.text.contains(&format!("{}e1", a.generation)));
        assert!(b.text.contains(&format!("{}e1", b.generation)));
        assert_eq!(
            backend
                .snapshot_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            2
        );
    }

    #[tokio::test]
    async fn navigation_invalidates_refs_and_later_snapshot_commits_after_it() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![raw("t1", "http://a", "A")]);
        install_live(
            &browser,
            scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]),
        )
        .await;
        let session = BrowserSessionId::new("A");
        let first = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(first.generation, 1);
        browser
            .navigate(&session, None, "http://example.test/next")
            .await
            .expect("navigate");
        let stale = browser
            .act(&session, None, Act::Click { r#ref: "1e1" })
            .await
            .expect_err("navigation must invalidate earlier refs");
        assert!(matches!(stale, BrowserError::RefStale(_)), "{stale:?}");
        let next = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(next.generation, 3);
    }

    #[tokio::test]
    async fn restarted_browser_instance_cannot_revive_old_refs() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![raw("tab-1", "http://a", "A")]);
        install_live(
            &browser,
            scripted_live(backend.clone(), 0, &[("tab-1", Some("A"), 0)]),
        )
        .await;
        let session = BrowserSessionId::new("A");
        let old = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(old.generation, 1);
        browser.shutdown().await;
        let backend2 = ScriptedBackend::new(vec![raw("tab-1", "http://a", "A")]);
        install_live(
            &browser,
            scripted_live(
                backend2,
                GENERATION_EPOCH_STRIDE,
                &[("tab-1", Some("A"), GENERATION_EPOCH_STRIDE)],
            ),
        )
        .await;
        let fresh = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(fresh.generation, GENERATION_EPOCH_STRIDE + 1);
        let stale = browser
            .act(&session, None, Act::Click { r#ref: "1e1" })
            .await
            .expect_err("a restarted instance must not reuse a generation epoch");
        assert!(matches!(stale, BrowserError::RefStale(_)), "{stale:?}");
    }

    #[tokio::test]
    async fn disconnected_browser_rejects_old_refs_without_interpreting_them() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![raw("t1", "http://a", "A")]);
        let mut live = scripted_live(backend, 0, &[("t1", Some("A"), 0)]);
        live.disconnected = Some("connection dropped".into());
        install_live(&browser, live).await;
        let session = BrowserSessionId::new("A");
        let error = browser
            .act(&session, None, Act::Click { r#ref: "1e1" })
            .await
            .expect_err("disconnected session must not interpret refs");
        assert!(matches!(error, BrowserError::Disconnected(_)), "{error:?}");
    }

    #[test]
    fn opener_evidence_not_clicker_assigns_popup_ownership() {
        let backend = ScriptedBackend::new(vec![]);
        let mut live = scripted_live(backend, 0, &[("t1", Some("A"), 0), ("t2", Some("B"), 0)]);
        live.tab_locks
            .insert(TabId::new("t1"), Arc::new(Mutex::new(())));
        let raw_tabs = vec![
            RawTab {
                tab: TabId::new("t1"),
                url: "http://a".into(),
                title: "A".into(),
                opener: None,
            },
            RawTab {
                tab: TabId::new("t2"),
                url: "http://b".into(),
                title: "B".into(),
                opener: None,
            },
            RawTab {
                tab: TabId::new("t3"),
                url: "http://popup-b".into(),
                title: "Popup".into(),
                opener: Some(TabId::new("t2")),
            },
            RawTab {
                tab: TabId::new("t4"),
                url: "http://child".into(),
                title: "Child".into(),
                opener: Some(TabId::new("t3")),
            },
            RawTab {
                tab: TabId::new("t5"),
                url: "http://orphan".into(),
                title: "Orphan".into(),
                opener: Some(TabId::new("unknown-target")),
            },
            RawTab {
                tab: TabId::new("t6"),
                url: "http://no-opener".into(),
                title: "No Opener".into(),
                opener: None,
            },
        ];
        let inserted = reconcile_tabs(&mut live, &raw_tabs);
        assert_eq!(
            live.tabs[&TabId::new("t3")].session,
            Some(BrowserSessionId::new("B"))
        );
        assert_eq!(
            live.tabs[&TabId::new("t4")].session,
            Some(BrowserSessionId::new("B"))
        );
        assert_eq!(live.tabs[&TabId::new("t5")].session, None);
        assert_eq!(live.tabs[&TabId::new("t6")].session, None);
        assert_eq!(inserted.len(), 4);
        assert!(
            own_tab(
                &live.tabs,
                &BrowserSessionId::new("A"),
                &TabId::new("t3"),
                false
            )
            .unwrap_err()
            .to_string()
            .contains("another session")
        );
        assert!(
            own_tab(
                &live.tabs,
                &BrowserSessionId::new("B"),
                &TabId::new("t3"),
                false
            )
            .is_ok()
        );
        assert!(
            own_tab(
                &live.tabs,
                &BrowserSessionId::new("A"),
                &TabId::new("t6"),
                false
            )
            .unwrap_err()
            .to_string()
            .contains("no owning session")
        );
    }

    #[tokio::test]
    async fn other_sessions_delayed_popup_is_not_adopted_by_clicker() {
        let browser = test_browser();
        let backend =
            ScriptedBackend::new(vec![raw("t1", "http://a", "A"), raw("t2", "http://b", "B")]);
        install_live(
            &browser,
            scripted_live(
                backend.clone(),
                0,
                &[("t1", Some("A"), 0), ("t2", Some("B"), 0)],
            ),
        )
        .await;
        let session = BrowserSessionId::new("A");
        let other = BrowserSessionId::new("B");
        // The popup belonging to B's page appears while A is clicking.
        backend.set_tabs(vec![
            raw("t1", "http://a", "A"),
            raw("t2", "http://b", "B"),
            RawTab {
                tab: TabId::new("t3"),
                url: "http://popup-b".into(),
                title: "Popup".into(),
                opener: Some(TabId::new("t2")),
            },
            RawTab {
                tab: TabId::new("t4"),
                url: "http://unknown".into(),
                title: "Unknown".into(),
                opener: None,
            },
        ]);
        let outcome = browser
            .act(
                &session,
                Some(TabId::new("t1")),
                Act::Click { r#ref: "0e1" },
            )
            .await
            .expect("A's click");
        assert_eq!(
            outcome.new_tab, None,
            "A must not adopt B's popup or an orphan"
        );
        let a_tabs = browser.tabs(&session).await.unwrap();
        assert_eq!(a_tabs.len(), 1);
        let b_tabs = browser.tabs(&other).await.unwrap();
        let b_ids: Vec<_> = b_tabs.iter().map(|t| t.tab.as_str()).collect();
        assert_eq!(b_ids, vec!["t2", "t3"]);
        let full = browser.with_call_authority(true);
        // Full keeps its visibility contract for existing/unowned pages.
        assert_eq!(full.tabs(&session).await.unwrap().len(), 4);
        assert!(
            browser
                .act(
                    &session,
                    Some(TabId::new("t4")),
                    Act::Click { r#ref: "0e1" }
                )
                .await
                .is_err(),
            "a scoped session cannot operate an unowned page"
        );
    }

    #[tokio::test]
    async fn own_popup_is_adopted_into_clicking_session() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![raw("t1", "http://a", "A")]);
        install_live(
            &browser,
            scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]),
        )
        .await;
        let session = BrowserSessionId::new("A");
        backend.set_tabs(vec![
            raw("t1", "http://a", "A"),
            RawTab {
                tab: TabId::new("t9"),
                url: "http://popup-a".into(),
                title: "Popup".into(),
                opener: Some(TabId::new("t1")),
            },
        ]);
        let outcome = browser
            .act(
                &session,
                Some(TabId::new("t1")),
                Act::Click { r#ref: "0e1" },
            )
            .await
            .expect("click");
        assert_eq!(outcome.new_tab, Some(TabId::new("t9")));
        let tabs = browser.tabs(&session).await.unwrap();
        assert!(tabs.iter().any(|t| t.tab == TabId::new("t9")));
    }

    fn capability_fixture_env(name: &str) -> (std::path::PathBuf, EnvSnapshot) {
        let root = std::env::temp_dir().join(format!(
            "leveler-browser-fact-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let env = EnvSnapshot::new(
            [
                (
                    std::ffi::OsString::from("PATH"),
                    root.as_os_str().to_os_string(),
                ),
                (
                    std::ffi::OsString::from("HOME"),
                    root.as_os_str().to_os_string(),
                ),
            ],
            root.clone(),
            root.clone(),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
        }
        (root, env)
    }

    fn capability_fake_exe(root: &std::path::Path, rel: &str) -> std::path::PathBuf {
        let exe = root.join(rel);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        exe
    }

    fn capability_app(
        bundle: Option<&str>,
        display: &str,
        exe: &std::path::Path,
    ) -> crate::platform::OsApplication {
        crate::platform::OsApplication {
            bundle_id: bundle.map(str::to_string),
            desktop_id: None,
            display_name: display.into(),
            executable: Some(exe.to_path_buf()),
            application_path: None,
            version: Some("1.0".into()),
            url_schemes: vec!["http".into(), "https".into()],
            framework_hint: None,
            origin: CandidateOrigin::LaunchServices,
            trust: CandidateTrust::Registered,
            launch_block: None,
            signature: SignatureInfo::default(),
        }
    }

    #[tokio::test]
    async fn capability_fact_reports_no_browser_consistently() {
        let (root, env) = capability_fixture_env("none");
        let browser = Browser::new_with_discovery_and_config(
            env,
            root.join("profile"),
            BrowserConfiguration::default(),
            DiscoveryInput::default(),
        );
        let fact = browser.capability_fact().await;
        assert!(!fact.installed);
        assert!(!fact.supported_candidate);
        assert!(!fact.default_available);
        assert!(!fact.tool_available);
        assert!(!fact.live);
        assert!(fact.candidates.is_empty());
        assert!(
            fact.reason
                .as_deref()
                .is_some_and(|r| r.contains("no drivable native browser"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn capability_fact_reports_default_and_explicit_candidates_separately() {
        let (root, env) = capability_fixture_env("chrome");
        let exe = capability_fake_exe(
            &root,
            "Apps/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        );
        let input = DiscoveryInput {
            applications: vec![capability_app(
                Some("com.google.chrome.for.testing"),
                "Google Chrome for Testing",
                &exe,
            )],
            default_browser_bundle: Some("com.google.chrome.for.testing".into()),
            default_desktop_id: None,
        };
        let browser = Browser::new_with_discovery_and_config(
            env.clone(),
            root.join("profile"),
            BrowserConfiguration::default(),
            input.clone(),
        );
        let fact = browser.capability_fact().await;
        assert!(fact.installed);
        assert!(fact.supported_candidate);
        assert!(fact.default_available);
        assert_eq!(fact.default_product, Some(BrowserProduct::Chrome));
        assert!(
            fact.candidates.iter().any(|c| {
                c.id.starts_with("chrome-for-testing:") && c.product == Some(BrowserProduct::Chrome)
            }),
            "{:?}",
            fact.candidates
        );
        assert!(
            fact.default_candidate
                .as_deref()
                .is_some_and(|id| id.starts_with("chrome-for-testing:"))
        );
        assert!(fact.tool_available);
        assert!(fact.reason.is_none());

        // The configured default is missing, but another explicit candidate
        // stays usable: tools stay available and default failure is separate.
        let edge_config = BrowserConfiguration {
            default: Some("edge".into()),
            custom: vec![],
        };
        let edge_browser = Browser::new_with_discovery_and_config(
            env.clone(),
            root.join("profile-edge"),
            edge_config,
            input,
        );
        let edge_fact = edge_browser.capability_fact().await;
        assert!(edge_fact.supported_candidate);
        assert!(edge_fact.tool_available, "Chrome remains explicitly usable");
        assert!(!edge_fact.default_available);
        assert!(edge_fact.default_product.is_none());
        assert!(
            edge_fact
                .default_reason
                .as_deref()
                .is_some_and(|r| r.contains("edge"))
        );
        assert!(
            edge_fact
                .candidates
                .iter()
                .any(|c| c.product == Some(BrowserProduct::Chrome))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn capability_fact_accepts_an_open_candidate_as_the_resolved_default() {
        let (root, env) = capability_fixture_env("open");
        let exe = capability_fake_exe(&root, "bin/my-chromium");
        let config = BrowserConfiguration {
            default: Some("open-browser".into()),
            custom: vec![crate::CustomBrowser {
                id: "open-browser".into(),
                name: "My Chromium".into(),
                executable: exe,
                application_path: None,
            }],
        };
        let browser = Browser::new_with_discovery_and_config(
            env,
            root.join("profile"),
            config,
            DiscoveryInput::default(),
        );
        let fact = browser.capability_fact().await;
        assert!(fact.supported_candidate);
        assert!(
            fact.default_available,
            "open candidate must resolve as default"
        );
        assert!(
            fact.default_product.is_none(),
            "open candidate has no built-in product id"
        );
        assert_eq!(fact.default_candidate.as_deref(), Some("open-browser"));
        assert!(fact.tool_available);
        assert!(fact.candidates.iter().any(|c| c.id == "open-browser"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn capability_fact_distinguishes_installed_unsupported_from_missing() {
        let (root, env) = capability_fixture_env("unsupported");
        let exe = capability_fake_exe(&root, "Apps/Firefox.app/Contents/MacOS/firefox");
        let input = DiscoveryInput {
            applications: vec![capability_app(Some("org.mozilla.firefox"), "Firefox", &exe)],
            default_browser_bundle: Some("org.mozilla.firefox".into()),
            default_desktop_id: None,
        };
        let browser = Browser::new_with_discovery_and_config(
            env,
            root.join("profile"),
            BrowserConfiguration::default(),
            input,
        );
        let fact = browser.capability_fact().await;
        assert!(fact.installed, "a browser was discovered");
        assert!(
            !fact.supported_candidate,
            "unsupported protocol is not a drivable candidate"
        );
        assert!(!fact.tool_available);
        assert!(fact.candidates.is_empty());
        assert!(fact.reason.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn failed_snapshot_commit_keeps_generation_and_old_ref_valid() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![raw("t1", "http://a", "A")]);
        install_live(
            &browser,
            scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]),
        )
        .await;
        let session = BrowserSessionId::new("A");
        let first = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(first.generation, 1);
        assert_eq!(
            backend
                .commit_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        backend
            .fail_commit
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let error = browser
            .snapshot(&session, None)
            .await
            .expect_err("commit failure must fail the snapshot");
        assert!(matches!(error, BrowserError::ActionFailed(_)), "{error:?}");
        // Generation is still 1; the old ref stays valid.
        browser
            .act(&session, None, Act::Click { r#ref: "1e1" })
            .await
            .expect("old ref remains valid after failed commit");
        backend
            .fail_commit
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let second = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(second.generation, 2);
    }

    #[tokio::test]
    async fn concurrent_clicks_return_each_openers_popup() {
        let browser = test_browser();
        let backend = ScriptedBackend::new(vec![
            raw("t1", "http://example.test/one", "One"),
            raw("t2", "http://example.test/two", "Two"),
        ]);
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut popups = vec![
            raw("t1", "http://example.test/one", "One"),
            raw("t2", "http://example.test/two", "Two"),
        ];
        popups.push(RawTab {
            tab: TabId::new("p1"),
            url: "http://example.test/popup-one".into(),
            title: "Popup One".into(),
            opener: Some(TabId::new("t1")),
        });
        popups.push(RawTab {
            tab: TabId::new("p2"),
            url: "http://example.test/popup-two".into(),
            title: "Popup Two".into(),
            opener: Some(TabId::new("t2")),
        });
        backend.add_popups_during_concurrent_act(popups, barrier);
        install_live(
            &browser,
            scripted_live(
                backend.clone(),
                0,
                &[("t1", Some("A"), 0), ("t2", Some("A"), 0)],
            ),
        )
        .await;
        let session = BrowserSessionId::new("A");
        let (one, two) = tokio::join!(
            browser.act(
                &session,
                Some(TabId::new("t1")),
                Act::Click { r#ref: "0e1" }
            ),
            browser.act(
                &session,
                Some(TabId::new("t2")),
                Act::Click { r#ref: "0e1" }
            ),
        );
        let one = one.expect("first click");
        let two = two.expect("second click");
        assert_eq!(one.new_tab, Some(TabId::new("p1")));
        assert_eq!(two.new_tab, Some(TabId::new("p2")));
    }

    #[test]
    fn unchanged_configuration_does_not_rescan_discovery() {
        let (root, env) = capability_fixture_env("same-config");
        let exe = capability_fake_exe(&root, "bin/my-chromium");
        let config = BrowserConfiguration {
            default: Some("open-browser".into()),
            custom: vec![crate::CustomBrowser {
                id: "open-browser".into(),
                name: "My Chromium".into(),
                executable: exe.clone(),
                application_path: None,
            }],
        };
        let browser = Browser::new_with_discovery_and_config(
            env,
            root.join("profile"),
            config.clone(),
            DiscoveryInput::default(),
        );
        assert!(
            browser
                .discovery_snapshot()
                .find("open-browser")
                .is_some_and(|b| b.status == CandidateStatus::Candidate)
        );
        // The same configuration generation is not a rescan request: an
        // explicit refresh remains the authority for filesystem changes.
        std::fs::remove_file(&exe).unwrap();
        browser.set_configuration(config);
        assert!(
            browser
                .discovery_snapshot()
                .find("open-browser")
                .is_some_and(|b| b.status == CandidateStatus::Candidate),
            "setting the same configuration must not trigger a second discovery scan"
        );
        browser.refresh_discovery();
        assert!(matches!(
            browser
                .discovery_snapshot()
                .find("open-browser")
                .map(|b| b.status),
            Some(CandidateStatus::Invalid)
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}
