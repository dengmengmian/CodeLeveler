//! The CodeLeveler half of the browser: everything the two protocols do NOT
//! own.
//!
//! Refs and generations, tab ownership between agent sessions, lazy start,
//! disconnect lifecycle, candidate selection, on-demand protocol verification
//! and capability negotiation. A backend below this line knows nothing about
//! any of it; this module never speaks CDP or WebDriver directly.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use leveler_core::EnvSnapshot;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::backend::{Act, BrowserBackend};
use crate::cdp::CdpBackend;
use crate::discover::{
    BrowserCandidate, BrowserConfiguration, BrowserSelection, CandidateStatus, DiscoveryReport,
    Launcher, discover_from_input_with_custom, fingerprint_now, select_product,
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

/// The live half: one browser, its tabs, and who owns them.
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

enum DiscoveryMode {
    /// Query current OS metadata on refresh/rescan.
    System,
    /// Deterministic metadata input for tests/embedded hosts.
    Input(DiscoveryInput),
}

/// The browser capability handle. Cheap to hold: nothing starts until the
/// first navigate.
pub struct Browser {
    env: EnvSnapshot,
    profile_dir: PathBuf,
    config: Arc<std::sync::RwLock<BrowserConfiguration>>,
    live: Arc<Mutex<Option<Live>>>,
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

    fn new_inner(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        config: BrowserConfiguration,
        discovery_mode: Arc<DiscoveryMode>,
    ) -> Self {
        Self {
            env,
            profile_dir,
            config: Arc::new(std::sync::RwLock::new(config)),
            live: Arc::new(Mutex::new(None)),
            unrestricted: false,
            discovery_mode,
            discovery: Arc::new(std::sync::Mutex::new(None)),
            verification: Arc::new(VerificationStore::new()),
            next_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Derive a per-call handle from frozen host authority. Shared browser state
    /// keeps its owners; the permission bypass expires when this handle drops.
    pub fn with_call_authority(&self, unrestricted: bool) -> Self {
        Self {
            env: self.env.clone(),
            profile_dir: self.profile_dir.clone(),
            config: self.config.clone(),
            live: self.live.clone(),
            unrestricted,
            discovery_mode: self.discovery_mode.clone(),
            discovery: self.discovery.clone(),
            verification: self.verification.clone(),
            next_epoch: self.next_epoch.clone(),
        }
    }

    /// Apply a new configuration generation without rebuilding the runtime.
    /// A live session and its tabs are untouched; subsequent selection uses
    /// the new default/manual list.
    pub fn set_configuration(&self, config: BrowserConfiguration) {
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

    /// Current lifecycle state, without starting anything. A live handle
    /// whose backend no longer answers is reported as disconnected rather than
    /// as a healthy session; the check is the backend's own liveness signal,
    /// not a periodic poll.
    pub async fn status(&self) -> BrowserStatus {
        let (backend, identity, capabilities, recorded) = {
            let guard = self.live.lock().await;
            match guard.as_ref() {
                None => return BrowserStatus::NotStarted,
                Some(l) => (
                    l.backend.clone(),
                    l.identity.clone(),
                    l.capabilities.clone(),
                    l.disconnected.clone(),
                ),
            }
        };
        if let Some(reason) = recorded {
            return BrowserStatus::Disconnected {
                browser: identity,
                reason,
            };
        }
        if !backend.is_live().await {
            let reason = format!("{} is no longer answering", identity.display_name);
            let mut guard = self.live.lock().await;
            if let Some(l) = guard.as_mut()
                && std::sync::Arc::ptr_eq(&l.backend, &backend)
                && l.disconnected.is_none()
            {
                l.disconnected = Some(reason.clone());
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
        self.live
            .lock()
            .await
            .as_ref()
            .and_then(|l| l.identity.product)
    }

    /// Whether any real browser session is live (including open candidates).
    pub async fn has_live_session(&self) -> bool {
        self.live.lock().await.is_some()
    }

    /// Identity of the live browser, if any.
    pub async fn live_identity(&self) -> Option<BrowserIdentity> {
        self.live.lock().await.as_ref().map(|l| l.identity.clone())
    }

    /// Close the browser and reap its process tree. For daemon shutdown.
    pub async fn shutdown(&self) {
        let live = self.live.lock().await.take();
        if let Some(live) = live {
            live.backend.shutdown().await;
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
        let live_snapshot = {
            let guard = self.live.lock().await;
            guard.as_ref().map(|live| {
                (
                    live.backend.clone(),
                    live.identity.clone(),
                    live.capabilities.clone(),
                    live.disconnected.clone(),
                )
            })
        };
        let (live, live_connected, live_product, live_candidate, live_capabilities) =
            match live_snapshot {
                None => (false, false, None, None, None),
                Some((backend, identity, capabilities, recorded)) => {
                    let connected = recorded.is_none() && backend.is_live().await;
                    (
                        true,
                        connected,
                        identity.product,
                        Some(identity.candidate),
                        connected.then_some(capabilities),
                    )
                }
            };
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

    /// Refuse an operation the negotiated capabilities explicitly mark
    /// unsupported, with the browser's real name and reason instead of
    /// waiting for a protocol timeout.
    async fn ensure_capability(&self, name: &str) -> BrowserResult<()> {
        let guard = self.live.lock().await;
        let Some(live) = guard.as_ref() else {
            return Ok(());
        };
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

    /// Record an operation the live backend explicitly reported Unsupported,
    /// so the same session does not retry it blindly.
    async fn mark_capability_unsupported(&self, name: &str, detail: &str) {
        let mut guard = self.live.lock().await;
        if let Some(live) = guard.as_mut() {
            live.capabilities
                .set(name, CapabilityState::Unsupported, Some(detail.to_string()));
        }
    }

    /// Start the selected browser, or reuse the live one.
    ///
    /// First real use runs the on-demand protocol verification against the
    /// live backend (no second browser launch). A disconnected browser is
    /// REPLACED here and only here: every other operation reports the
    /// disconnect instead of quietly restarting.
    async fn ensure_live(
        &self,
        session: &BrowserSessionId,
        explicit: Option<BrowserSelection>,
    ) -> BrowserResult<()> {
        let mut guard = self.live.lock().await;
        if let Some(live) = guard.as_ref() {
            let another_browser = explicit.as_ref().is_some_and(|selection| match selection {
                BrowserSelection::Product(product) => live.identity.product != Some(*product),
                BrowserSelection::Candidate(id) => &live.identity.candidate != id,
            });
            let gone = live.disconnected.is_some() || !live.backend.is_live().await;
            if !another_browser && !gone {
                return Ok(());
            }
            if another_browser && !gone {
                let foreign: std::collections::BTreeSet<&str> = live
                    .tabs
                    .values()
                    .filter_map(|tab| {
                        tab.session
                            .as_ref()
                            .filter(|owner| *owner != session)
                            .map(|owner| owner.as_str())
                    })
                    .collect();
                if !foreign.is_empty() {
                    let owners = foreign.into_iter().collect::<Vec<_>>().join(", ");
                    return Err(BrowserError::Conflict(format!(
                        "cannot switch from {} to {} while another session ({owners}) owns live tabs \
                         in the shared browser",
                        live.identity.display_name,
                        explicit
                            .as_ref()
                            .map(BrowserSelection::as_string)
                            .unwrap_or_default()
                    )));
                }
            }
        }

        // Validate the requested target and its current identity BEFORE
        // tearing down an existing live browser.
        let target = self.resolve_current_target(explicit)?;
        let candidate = target.candidate;
        let fingerprint = candidate.identity_fingerprint.clone();
        if let Some(old) = guard.take() {
            old.backend.shutdown().await;
        }
        let attempt = self
            .verification
            .mark_verifying(&candidate.id, &fingerprint);
        let launched = self
            .launch_and_verify_live(&candidate, &fingerprint, attempt)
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
        *guard = Some(Live {
            backend,
            identity,
            capabilities: probe.capabilities,
            tabs: HashMap::new(),
            active: HashMap::new(),
            generation_base,
            tab_locks: HashMap::new(),
            disconnected: None,
        });
        Ok(())
    }

    async fn launch_and_verify_live(
        &self,
        candidate: &BrowserCandidate,
        fingerprint: &str,
        attempt: u64,
    ) -> BrowserResult<(Arc<dyn BrowserBackend>, ProbeOutcome)> {
        let backend = launch_backend(
            &candidate.launcher,
            &self.profile_dir,
            &self.env,
            !self.unrestricted,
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
        let base = self.profile_dir.join("verification");
        if let Err(error) = std::fs::create_dir_all(&base) {
            return verification_failure_result(
                &BrowserError::ProfileUnavailable(format!("create verification profile: {error}")),
                &candidate.id,
                fingerprint,
            );
        }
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

    /// The live backend, or the mechanical reason there is none.
    async fn backend(&self) -> BrowserResult<Arc<dyn BrowserBackend>> {
        let guard = self.live.lock().await;
        match guard.as_ref() {
            Some(l) if l.disconnected.is_none() => Ok(l.backend.clone()),
            Some(l) => Err(BrowserError::Disconnected(format!(
                "{}: {}",
                l.identity.display_name,
                l.disconnected.clone().unwrap_or_default()
            ))),
            None => Err(BrowserError::Unavailable(
                "no browser has been started in this session".into(),
            )),
        }
    }

    /// Record a disconnect the moment a protocol call reports one, so status
    /// can never say Live over a dead connection (§24).
    async fn note(&self, e: BrowserError) -> BrowserError {
        if let BrowserError::Disconnected(reason) = &e
            && let Some(l) = self.live.lock().await.as_mut()
            && l.disconnected.is_none()
        {
            l.disconnected = Some(reason.clone());
        }
        e
    }

    /// Run a protocol result through the disconnect recorder, so a dropped
    /// connection is remembered at the moment it is observed.
    async fn guarded<T>(&self, result: BrowserResult<T>) -> BrowserResult<T> {
        match result {
            Err(e) => Err(self.note(e).await),
            ok => ok,
        }
    }

    /// The tab this agent session is currently on.
    pub async fn active_tab(&self, session: &BrowserSessionId) -> BrowserResult<TabId> {
        let guard = self.live.lock().await;
        guard
            .as_ref()
            .and_then(|l| l.active.get(session))
            .cloned()
            .ok_or_else(|| BrowserError::TabClosed("this session has no open tab".into()))
    }

    /// A held tab: the live backend, this tab's serialization guard, and the
    /// generation observed when the lease began. Every protocol call on one
    /// tab runs under this lease so snapshot/act/navigate cannot interleave.
    async fn acquire_tab(
        &self,
        session: &BrowserSessionId,
        tab: &TabId,
    ) -> BrowserResult<TabLease> {
        let (backend, lock) = {
            let mut guard = self.live.lock().await;
            let live = guard
                .as_mut()
                .ok_or_else(|| BrowserError::Unavailable("no browser started".into()))?;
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
        let generation = {
            let guard = self.live.lock().await;
            let live = guard
                .as_ref()
                .ok_or_else(|| BrowserError::Disconnected("the browser session ended".into()))?;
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
        session: &BrowserSessionId,
        tab: &TabId,
        backend: &Arc<dyn BrowserBackend>,
    ) {
        let mut guard = self.live.lock().await;
        if let Some(live) = guard.as_mut()
            && Arc::ptr_eq(&live.backend, backend)
            && live.tabs.get(tab).and_then(|state| state.session.as_ref()) == Some(session)
        {
            // `active` is the session's own current tab. Full authority may
            // inspect another session's or an unowned tab explicitly, but that
            // one-off access never rebinds this session's active pointer.
            live.active.insert(session.clone(), tab.clone());
        }
    }

    async fn validate_commit_state(&self, lease: &TabLease, tab: &TabId) -> BrowserResult<()> {
        let guard = self.live.lock().await;
        let live = guard.as_ref().ok_or_else(|| {
            BrowserError::Disconnected("the browser session ended during the operation".into())
        })?;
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

    /// Publish a generation only after the operation succeeded and the tab,
    /// session and browser instance are still the ones the operation ran on.
    async fn commit_generation(
        &self,
        lease: &TabLease,
        tab: &TabId,
        expected: u64,
        next: u64,
    ) -> BrowserResult<()> {
        let mut guard = self.live.lock().await;
        let live = guard.as_mut().ok_or_else(|| {
            BrowserError::Disconnected("the browser session ended during the operation".into())
        })?;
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

    async fn commit_bump(&self, lease: &TabLease, tab: &TabId) -> BrowserResult<u64> {
        let next = lease
            .generation
            .checked_add(1)
            .ok_or_else(|| BrowserError::ActionFailed("snapshot generation overflow".into()))?;
        self.commit_generation(lease, tab, lease.generation, next)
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
        if !self.unrestricted {
            refuse_metadata_target(url)?;
        }
        self.ensure_live(session, explicit).await?;
        self.ensure_capability("navigate").await?;
        let backend = self.backend().await?;
        let tab = match self.active_tab(session).await {
            Ok(t) => t,
            Err(_) => self.open_tab(session, &backend).await?,
        };
        let lease = self.acquire_tab(session, &tab).await?;
        self.mark_active_if_same(session, &tab, &lease.backend)
            .await;
        self.guarded(lease.backend.navigate(&tab, url).await)
            .await?;
        let (final_url, _) = lease.backend.locate(&tab).await.unwrap_or_default();
        if !self.unrestricted && is_metadata_url(&final_url) {
            let _ = lease.backend.navigate(&tab, "about:blank").await;
            return Err(BrowserError::Denied(format!(
                "navigation redirected to cloud instance-metadata address: {final_url}"
            )));
        }
        self.commit_bump(&lease, &tab).await?;
        self.outcome(&lease.backend, &tab, true, None).await
    }

    pub async fn reload(&self, session: &BrowserSessionId) -> BrowserResult<ActionOutcome> {
        self.backend().await?;
        let tab = self.active_tab(session).await?;
        let lease = self.acquire_tab(session, &tab).await?;
        self.mark_active_if_same(session, &tab, &lease.backend)
            .await;
        self.guarded(lease.backend.reload(&tab).await).await?;
        self.commit_bump(&lease, &tab).await?;
        self.outcome(&lease.backend, &tab, true, None).await
    }

    /// A new, empty tab owned by this session.
    pub async fn new_tab(&self, session: &BrowserSessionId) -> BrowserResult<TabId> {
        let backend = self.backend().await?;
        self.open_tab(session, &backend).await
    }

    async fn open_tab(
        &self,
        session: &BrowserSessionId,
        backend: &Arc<dyn BrowserBackend>,
    ) -> BrowserResult<TabId> {
        let tab = self.guarded(backend.new_tab().await).await?;
        let mut guard = self.live.lock().await;
        let live = guard
            .as_mut()
            .ok_or_else(|| BrowserError::Unavailable("no browser started".into()))?;
        if !Arc::ptr_eq(&live.backend, backend) {
            return Err(BrowserError::Disconnected(
                "the browser instance was replaced".into(),
            ));
        }
        live.tabs.insert(
            tab.clone(),
            TabState {
                session: Some(session.clone()),
                generation: live.generation_base,
            },
        );
        live.tab_locks
            .entry(tab.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())));
        live.active.insert(session.clone(), tab.clone());
        Ok(tab)
    }

    pub async fn close_tab(&self, session: &BrowserSessionId, tab: &TabId) -> BrowserResult<()> {
        self.backend().await?;
        let lease = self.acquire_tab(session, tab).await?;
        self.guarded(lease.backend.close_tab(tab).await).await?;
        let mut guard = self.live.lock().await;
        if let Some(live) = guard.as_mut()
            && Arc::ptr_eq(&live.backend, &lease.backend)
        {
            live.tabs.remove(tab);
            live.active.retain(|_, t| t != tab);
            live.tab_locks.remove(tab);
        }
        Ok(())
    }

    pub async fn select_tab(
        &self,
        session: &BrowserSessionId,
        tab: &TabId,
    ) -> BrowserResult<ActionOutcome> {
        self.backend().await?;
        let lease = self.acquire_tab(session, tab).await?;
        self.mark_active_if_same(session, tab, &lease.backend).await;
        self.outcome(&lease.backend, tab, false, None).await
    }

    /// The tabs this session owns, reconciled against what the browser still
    /// has. Scoped calls see only this session's tabs (§19); a newly seen page
    /// gets an owner only from structured opener evidence.
    pub async fn tabs(&self, session: &BrowserSessionId) -> BrowserResult<Vec<TabInfo>> {
        let backend = self.backend().await?;
        let live = self.guarded(backend.list_tabs().await).await?;
        let mut guard = self.live.lock().await;
        let l = guard
            .as_mut()
            .ok_or_else(|| BrowserError::Unavailable("no browser started".into()))?;
        if !Arc::ptr_eq(&l.backend, &backend) {
            return Err(BrowserError::Disconnected(
                "the browser instance was replaced".into(),
            ));
        }
        reconcile_tabs(l, &live);
        let current = l.active.get(session).cloned();
        Ok(owned_tabs(
            &l.tabs,
            &live,
            session,
            current.as_ref(),
            self.unrestricted,
        ))
    }

    /// A bounded semantic snapshot. Mints a new generation ONLY after the
    /// backend produced the snapshot and the tab/session/instance are still
    /// current: a failed attempt leaves the previous valid snapshot usable.
    pub async fn snapshot(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
    ) -> BrowserResult<BrowserSnapshot> {
        self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        let lease = self.acquire_tab(session, &tab).await?;
        self.mark_active_if_same(session, &tab, &lease.backend)
            .await;
        let next = lease
            .generation
            .checked_add(1)
            .ok_or_else(|| BrowserError::ActionFailed("snapshot generation overflow".into()))?;
        let raw = self
            .guarded(lease.backend.snapshot(&tab, next).await)
            .await?;
        // Validate the live instance/tab/generation again, then commit the
        // page's pending DOM markers and finally publish the generation.
        // A failed/timed-out/cancelled prepare never reaches this commit, so
        // the previous snapshot's DOM markers stay intact.
        self.validate_commit_state(&lease, &tab).await?;
        self.guarded(lease.backend.commit_snapshot(&tab, next).await)
            .await?;
        self.commit_generation(&lease, &tab, lease.generation, next)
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
        })
    }

    /// Perform one interaction. The ref's generation is checked HERE, before
    /// any protocol call: a ref from a superseded snapshot is stale, never a
    /// lookalike element (§18).
    pub async fn act(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
        act: Act<'_>,
    ) -> BrowserResult<ActionOutcome> {
        self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        let lease = self.acquire_tab(session, &tab).await?;
        self.mark_active_if_same(session, &tab, &lease.backend)
            .await;
        let generation = lease.generation;
        if let Some(r) = act_ref(&act) {
            check_ref(r, generation)?;
        }
        let capability = act_capability(&act);
        self.ensure_capability(capability).await?;
        let before = lease
            .backend
            .locate(&tab)
            .await
            .map(|(u, _)| u)
            .unwrap_or_default();
        if let Err(error) = self.guarded(lease.backend.act(&tab, &act).await).await {
            if let BrowserError::Unsupported(detail) = &error {
                self.mark_capability_unsupported(capability, detail).await;
            }
            return Err(error);
        }
        // A click can open a tab. Only a page whose structured opener is a
        // tab THIS session owns is adopted into this session.
        let new_tab = if matches!(act, Act::Click { .. }) {
            self.adopt_new_tabs(session, &lease.backend).await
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
            self.commit_bump(&lease, &tab).await?;
        }
        self.outcome(&lease.backend, &tab, navigated, new_tab).await
    }

    pub async fn screenshot(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
    ) -> BrowserResult<String> {
        self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        let lease = self.acquire_tab(session, &tab).await?;
        self.ensure_capability("screenshot").await?;
        let outcome = self.guarded(lease.backend.screenshot(&tab).await).await;
        if let Err(BrowserError::Unsupported(detail)) = &outcome {
            self.mark_capability_unsupported("screenshot", detail).await;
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
        self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        let lease = self.acquire_tab(session, &tab).await?;
        let capability = match kind {
            InspectKind::Console => "console",
            InspectKind::PageErrors => "page_errors",
            InspectKind::Network => "network",
        };
        self.ensure_capability(capability).await?;
        let outcome = self.guarded(lease.backend.inspect(&tab, kind).await).await;
        if let Err(BrowserError::Unsupported(detail)) = &outcome {
            self.mark_capability_unsupported(capability, detail).await;
        }
        outcome
    }

    /// Reconcile newly seen browser pages. Ownership comes only from the
    /// browser's structured opener relationship to a tab that already has an
    /// owner; a page with no evidence stays explicitly unowned (never guessed
    /// from titles, URLs, timing or the current clicker).
    async fn adopt_new_tabs(
        &self,
        session: &BrowserSessionId,
        backend: &Arc<dyn BrowserBackend>,
    ) -> Option<TabId> {
        let live = match backend.list_tabs().await {
            Ok(live) => live,
            Err(error) => {
                let _ = self.note(error).await;
                return None;
            }
        };
        let mut guard = self.live.lock().await;
        let l = guard.as_mut()?;
        if !Arc::ptr_eq(&l.backend, backend) {
            return None;
        }
        let inserted = reconcile_tabs(l, &live);
        let mut adopted = None;
        for tab in inserted {
            if l.tabs.get(&tab).and_then(|state| state.session.as_ref()) == Some(session) {
                adopted = Some(tab);
            }
        }
        adopted
    }

    async fn outcome(
        &self,
        backend: &Arc<dyn BrowserBackend>,
        tab: &TabId,
        navigated: bool,
        new_tab: Option<TabId>,
    ) -> BrowserResult<ActionOutcome> {
        let (url, title) = backend.locate(tab).await.unwrap_or_default();
        Ok(ActionOutcome {
            tab: tab.clone(),
            url,
            title,
            navigated,
            new_tab,
            browser: self.live_identity().await,
        })
    }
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

    #[tokio::test]
    async fn status_reports_disconnected_when_backend_is_no_longer_live() {
        let browser = test_browser();
        let (backend, _) = FakeBackend::new(false);
        *browser.live.lock().await = Some(fake_live(backend, BrowserProduct::Chrome, &[]));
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
        *browser.live.lock().await = Some(fake_live(
            backend,
            BrowserProduct::Chrome,
            &[("t1", "session-a")],
        ));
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
        let live = browser.live.lock().await;
        assert!(live.is_some(), "shared browser must remain live");
        assert!(
            text.contains("session-a") || text.contains("another session"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn unavailable_switch_target_does_not_shut_down_existing_browser() {
        let browser = test_browser();
        let (backend, shutdown) = FakeBackend::new(true);
        *browser.live.lock().await = Some(fake_live(
            backend,
            BrowserProduct::Chrome,
            &[("t1", "session-a")],
        ));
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
        assert!(browser.live.lock().await.is_some());
    }

    #[tokio::test]
    async fn discovery_refresh_preserves_live_session_and_its_product() {
        let browser = test_browser();
        let (fake, _) = FakeBackend::new(true);
        *browser.live.lock().await = Some(fake_live(fake, BrowserProduct::Chrome, &[("t1", "A")]));
        browser.refresh_discovery();
        assert!(matches!(
            browser.status().await,
            BrowserStatus::Live { browser, .. }
                if browser.product == Some(BrowserProduct::Chrome)
        ));
        assert_eq!(browser.live_product().await, Some(BrowserProduct::Chrome));
        assert!(
            browser
                .live
                .lock()
                .await
                .as_ref()
                .is_some_and(|l| l.tabs.contains_key(&TabId::new("t1")))
        );
    }

    #[tokio::test]
    async fn live_session_keeps_browser_capability_relevant_when_no_candidate_remains() {
        let browser = test_browser();
        assert!(!browser.has_supported_candidate());
        let (fake, _) = FakeBackend::new(true);
        *browser.live.lock().await = Some(fake_live(fake, BrowserProduct::Chrome, &[]));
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
        *browser.live.lock().await = Some(fake_live(fake, BrowserProduct::Chrome, &[]));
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
        *browser.live.lock().await = Some(live);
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
        *browser.live.lock().await = Some(live);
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
            })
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
        *browser.live.lock().await =
            Some(scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]));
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
        *browser.live.lock().await =
            Some(scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]));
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
        *browser.live.lock().await =
            Some(scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]));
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
        *browser.live.lock().await = Some(scripted_live(
            backend.clone(),
            0,
            &[("tab-1", Some("A"), 0)],
        ));
        let session = BrowserSessionId::new("A");
        let old = browser.snapshot(&session, None).await.unwrap();
        assert_eq!(old.generation, 1);
        browser.shutdown().await;
        let backend2 = ScriptedBackend::new(vec![raw("tab-1", "http://a", "A")]);
        *browser.live.lock().await = Some(scripted_live(
            backend2,
            GENERATION_EPOCH_STRIDE,
            &[("tab-1", Some("A"), GENERATION_EPOCH_STRIDE)],
        ));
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
        *browser.live.lock().await = Some(live);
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
        *browser.live.lock().await = Some(scripted_live(
            backend.clone(),
            0,
            &[("t1", Some("A"), 0), ("t2", Some("B"), 0)],
        ));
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
        *browser.live.lock().await =
            Some(scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]));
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
        use std::os::unix::fs::PermissionsExt;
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
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
        (root, env)
    }

    fn capability_fake_exe(root: &std::path::Path, rel: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let exe = root.join(rel);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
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
        *browser.live.lock().await =
            Some(scripted_live(backend.clone(), 0, &[("t1", Some("A"), 0)]));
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
}
