//! The CodeLeveler half of the browser: everything the two protocols do NOT
//! own.
//!
//! Refs and generations, tab ownership between agent sessions, lazy start,
//! disconnect lifecycle, and the product decision. A backend below this line
//! knows nothing about any of it; this module never speaks CDP or WebDriver.
//!
//! Ref ownership is single (§18): the generation is decided HERE, the DOM
//! carries the label the snapshot script stamped, and there is no third copy.
//! Every snapshot mints a new generation, so exactly one generation's labels
//! exist in a page at a time and a superseded ref matches nothing.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use leveler_core::EnvSnapshot;
use tokio::sync::Mutex;

use crate::backend::{Act, BrowserBackend};
use crate::cdp::CdpBackend;
use crate::discover::discover_from_input;
use crate::discover::{BrowserCandidate, DiscoveryReport, Launcher, select_product};
use crate::platform::DiscoveryInput;
use crate::webdriver::WebDriverBackend;
use crate::{
    ActionOutcome, BrowserError, BrowserProduct, BrowserResult, BrowserSessionId, BrowserSnapshot,
    BrowserStatus, InspectKind, InspectReport, ProductSource, SelectedProduct, TabId, TabInfo,
};

/// Snapshot output budget. Never truncates silently.
const MAX_SNAPSHOT_LINES: usize = 500;
const MAX_SNAPSHOT_CHARS: usize = 24_000;

/// What one tab's refs are currently keyed to.
struct TabState {
    session: BrowserSessionId,
    generation: u64,
}

/// The live half: one browser, its tabs, and who owns them.
struct Live {
    backend: Arc<dyn BrowserBackend>,
    product: BrowserProduct,
    tabs: HashMap<TabId, TabState>,
    active: HashMap<BrowserSessionId, TabId>,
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
    /// `[browser].default`, when the user set one.
    configured: Option<BrowserProduct>,
    live: Arc<Mutex<Option<Live>>>,
    unrestricted: bool,
    discovery_mode: Arc<DiscoveryMode>,
    /// One in-process discovery snapshot; refreshed at turn/rescan/failure
    /// boundaries, never per protocol call and never by polling.
    discovery: Arc<std::sync::Mutex<Option<DiscoveryReport>>>,
}

impl Browser {
    pub fn new(env: EnvSnapshot, profile_dir: PathBuf, configured: Option<BrowserProduct>) -> Self {
        Self::new_inner(
            env,
            profile_dir,
            configured,
            Arc::new(DiscoveryMode::System),
        )
    }

    /// Deterministic discovery input for tests/embedded hosts. `refresh_discovery`
    /// still revalidates the input's paths and the frozen PATH each time.
    pub fn new_with_discovery(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        configured: Option<BrowserProduct>,
        input: DiscoveryInput,
    ) -> Self {
        Self::new_inner(
            env,
            profile_dir,
            configured,
            Arc::new(DiscoveryMode::Input(input)),
        )
    }

    fn new_inner(
        env: EnvSnapshot,
        profile_dir: PathBuf,
        configured: Option<BrowserProduct>,
        discovery_mode: Arc<DiscoveryMode>,
    ) -> Self {
        Self {
            env,
            profile_dir,
            configured,
            live: Arc::new(Mutex::new(None)),
            unrestricted: false,
            discovery_mode,
            discovery: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Derive a per-call handle from frozen host authority. Shared browser state
    /// keeps its owners; the permission bypass expires when this handle drops.
    pub fn with_call_authority(&self, unrestricted: bool) -> Self {
        Self {
            env: self.env.clone(),
            profile_dir: self.profile_dir.clone(),
            configured: self.configured,
            live: self.live.clone(),
            unrestricted,
            discovery_mode: self.discovery_mode.clone(),
            discovery: self.discovery.clone(),
        }
    }

    /// Refresh the in-process discovery snapshot without touching a live
    /// session. Safe to call at a turn/settings/rescan boundary.
    pub fn refresh_discovery(&self) {
        let input = match self.discovery_mode.as_ref() {
            DiscoveryMode::System => DiscoveryInput::system(&self.env),
            DiscoveryMode::Input(input) => input.clone(),
        };
        let report = discover_from_input(&self.env, &input);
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

    /// Which product this host would drive, and whether it can. The answer the
    /// composition root turns into capability availability.
    ///
    /// Explicit and configured products are authoritative. With neither set,
    /// the host chooses its first available CDP automation product before any
    /// browser session starts.
    pub fn resolve(&self, explicit: Option<BrowserProduct>) -> BrowserResult<BrowserProduct> {
        let report = self.discovery_snapshot();
        self.resolve_selection(explicit, &report)
            .map(|(selected, _)| selected.product)
    }

    pub(crate) fn resolve_selection(
        &self,
        explicit: Option<BrowserProduct>,
        report: &DiscoveryReport,
    ) -> BrowserResult<(SelectedProduct, BrowserCandidate)> {
        if let Some(product) = explicit {
            let selected = SelectedProduct {
                product,
                source: ProductSource::Explicit,
            };
            let candidate = report
                .select_candidate(product)
                .map_err(|error| enrich_unavailable(error, selected, report))?;
            return Ok((selected, candidate));
        }
        if let Some(product) = self.configured {
            let selected = SelectedProduct {
                product,
                source: ProductSource::Configured,
            };
            let candidate = report
                .select_candidate(product)
                .map_err(|error| enrich_unavailable(error, selected, report))?;
            return Ok((selected, candidate));
        }
        if let Some(candidate) = report.automation_default() {
            return Ok((
                SelectedProduct {
                    product: candidate.product,
                    source: ProductSource::AutomationDefault,
                },
                candidate,
            ));
        }
        let _ = select_product(explicit, self.configured, None);
        Err(BrowserError::Unavailable(format!(
            "no browser selected: no supported auto-selectable candidate is available; candidates: {}",
            report.candidates_summary()
        )))
    }

    /// Resolve a launcher, refreshing the discovery snapshot once when the
    /// cached facts cannot satisfy the request (for example a browser installed
    /// during a long turn).
    fn resolve_launcher(
        &self,
        explicit: Option<BrowserProduct>,
    ) -> BrowserResult<(SelectedProduct, BrowserCandidate)> {
        let report = self.discovery_snapshot();
        match self.resolve_selection(explicit, &report) {
            Ok(selected) => Ok(selected),
            Err(_) => {
                self.refresh_discovery();
                let refreshed = self.discovery_snapshot();
                self.resolve_selection(explicit, &refreshed)
            }
        }
    }

    /// Current lifecycle state, without starting anything. A live handle
    /// whose backend no longer answers is reported as disconnected rather than
    /// as a healthy session; the check is the backend's own liveness signal,
    /// not a periodic poll.
    pub async fn status(&self) -> BrowserStatus {
        let (backend, product, recorded) = {
            let guard = self.live.lock().await;
            match guard.as_ref() {
                None => return BrowserStatus::NotStarted,
                Some(l) => (l.backend.clone(), l.product, l.disconnected.clone()),
            }
        };
        if let Some(reason) = recorded {
            return BrowserStatus::Disconnected { product, reason };
        }
        if !backend.is_live().await {
            let reason = format!("{product} is no longer answering");
            let mut guard = self.live.lock().await;
            if let Some(l) = guard.as_mut()
                && std::sync::Arc::ptr_eq(&l.backend, &backend)
                && l.disconnected.is_none()
            {
                l.disconnected = Some(reason.clone());
            }
            return BrowserStatus::Disconnected { product, reason };
        }
        BrowserStatus::Live { product }
    }

    /// The product currently driving, if one is live.
    pub async fn live_product(&self) -> Option<BrowserProduct> {
        self.live.lock().await.as_ref().map(|l| l.product)
    }

    /// Close the browser and reap its process tree. For daemon shutdown.
    pub async fn shutdown(&self) {
        let live = self.live.lock().await.take();
        if let Some(live) = live {
            live.backend.shutdown().await;
        }
    }

    /// Start the selected browser, or reuse the live one.
    ///
    /// A disconnected browser is REPLACED here and only here: every other
    /// operation reports the disconnect instead of quietly restarting, so the
    /// model is never handed a fresh, empty page that looks like its old one.
    async fn ensure_live(
        &self,
        session: &BrowserSessionId,
        explicit: Option<BrowserProduct>,
    ) -> BrowserResult<()> {
        let mut guard = self.live.lock().await;
        if let Some(live) = guard.as_ref() {
            // Two reasons to replace what is running: the caller named a
            // different browser, or this one is no longer answering.
            let another_browser = explicit.is_some_and(|p| p != live.product);
            let gone = live.disconnected.is_some() || !live.backend.is_live().await;
            if !another_browser && !gone {
                return Ok(());
            }
            if another_browser && !gone {
                let foreign: std::collections::BTreeSet<&str> = live
                    .tabs
                    .values()
                    .filter(|tab| &tab.session != session)
                    .map(|tab| tab.session.as_str())
                    .collect();
                if !foreign.is_empty() {
                    let owners = foreign.into_iter().collect::<Vec<_>>().join(", ");
                    return Err(BrowserError::Conflict(format!(
                        "cannot switch from {} to {} while another session ({owners}) owns live tabs \
                         in the shared browser",
                        live.product,
                        explicit.map(|p| p.to_string()).unwrap_or_default()
                    )));
                }
            }
        }

        // Validate the requested target BEFORE tearing down an existing live
        // browser: an unavailable target must leave the current session intact.
        let (selected, candidate) = self.resolve_launcher(explicit)?;
        let product = selected.product;
        let launcher = candidate.launcher;
        if let Some(old) = guard.take() {
            old.backend.shutdown().await;
        }
        let backend: Arc<dyn BrowserBackend> = match launcher {
            Launcher::Cdp { executable } => Arc::new(
                CdpBackend::launch_with_metadata_block(
                    &executable,
                    &self.profile_dir,
                    &self.env,
                    !self.unrestricted,
                )
                .await?,
            ),
            Launcher::WebDriver { driver } => {
                Arc::new(WebDriverBackend::launch(&driver, &self.env).await?)
            }
        };
        *guard = Some(Live {
            backend,
            product,
            tabs: HashMap::new(),
            active: HashMap::new(),
            disconnected: None,
        });
        Ok(())
    }

    /// The live backend, or the mechanical reason there is none.
    async fn backend(&self) -> BrowserResult<Arc<dyn BrowserBackend>> {
        let guard = self.live.lock().await;
        match guard.as_ref() {
            Some(l) if l.disconnected.is_none() => Ok(l.backend.clone()),
            Some(l) => Err(BrowserError::Disconnected(format!(
                "{}: {}",
                l.product,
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

    async fn own(&self, session: &BrowserSessionId, tab: &TabId) -> BrowserResult<()> {
        let guard = self.live.lock().await;
        let tabs = &guard
            .as_ref()
            .ok_or_else(|| BrowserError::Unavailable("no browser started".into()))?
            .tabs;
        own_tab(tabs, session, tab, self.unrestricted)
    }

    async fn generation(&self, tab: &TabId) -> BrowserResult<u64> {
        self.live
            .lock()
            .await
            .as_ref()
            .and_then(|l| l.tabs.get(tab))
            .map(|t| t.generation)
            .ok_or_else(|| BrowserError::TabClosed(format!("unknown tab {tab}")))
    }

    async fn bump(&self, tab: &TabId) -> BrowserResult<u64> {
        let mut guard = self.live.lock().await;
        let state = guard
            .as_mut()
            .and_then(|l| l.tabs.get_mut(tab))
            .ok_or_else(|| BrowserError::TabClosed(format!("unknown tab {tab}")))?;
        state.generation += 1;
        Ok(state.generation)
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
        if !self.unrestricted {
            refuse_metadata_target(url)?;
        }
        self.ensure_live(session, explicit).await?;
        let backend = self.backend().await?;
        let tab = match self.active_tab(session).await {
            Ok(t) => t,
            Err(_) => self.open_tab(session, &backend).await?,
        };
        self.guarded(backend.navigate(&tab, url).await).await?;
        let (final_url, _) = backend.locate(&tab).await.unwrap_or_default();
        if !self.unrestricted && is_metadata_url(&final_url) {
            // Defense in depth for a redirect that landed on metadata; the
            // initial target was already refused above.
            let _ = backend.navigate(&tab, "about:blank").await;
            return Err(BrowserError::Denied(format!(
                "navigation redirected to cloud instance-metadata address: {final_url}"
            )));
        }
        // Navigation replaces the document, so every prior ref is dead before
        // the model can even ask.
        self.bump(&tab).await?;
        self.outcome(&backend, &tab, true, None).await
    }

    pub async fn reload(&self, session: &BrowserSessionId) -> BrowserResult<ActionOutcome> {
        let backend = self.backend().await?;
        let tab = self.active_tab(session).await?;
        self.own(session, &tab).await?;
        self.guarded(backend.reload(&tab).await).await?;
        self.bump(&tab).await?;
        self.outcome(&backend, &tab, true, None).await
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
        if let Some(l) = guard.as_mut() {
            l.tabs.insert(
                tab.clone(),
                TabState {
                    session: session.clone(),
                    generation: 0,
                },
            );
            l.active.insert(session.clone(), tab.clone());
        }
        Ok(tab)
    }

    pub async fn close_tab(&self, session: &BrowserSessionId, tab: &TabId) -> BrowserResult<()> {
        let backend = self.backend().await?;
        self.own(session, tab).await?;
        self.guarded(backend.close_tab(tab).await).await?;
        let mut guard = self.live.lock().await;
        if let Some(l) = guard.as_mut() {
            l.tabs.remove(tab);
            l.active.retain(|_, t| t != tab);
        }
        Ok(())
    }

    pub async fn select_tab(
        &self,
        session: &BrowserSessionId,
        tab: &TabId,
    ) -> BrowserResult<ActionOutcome> {
        let backend = self.backend().await?;
        self.own(session, tab).await?;
        {
            let mut guard = self.live.lock().await;
            if let Some(l) = guard.as_mut() {
                l.active.insert(session.clone(), tab.clone());
            }
        }
        self.outcome(&backend, tab, false, None).await
    }

    /// The tabs this session owns, reconciled against what the browser still
    /// has. Scoped calls see only this session's tabs (§19).
    pub async fn tabs(&self, session: &BrowserSessionId) -> BrowserResult<Vec<TabInfo>> {
        let backend = self.backend().await?;
        let live = self.guarded(backend.list_tabs().await).await?;
        let mut guard = self.live.lock().await;
        let l = guard
            .as_mut()
            .ok_or_else(|| BrowserError::Unavailable("no browser started".into()))?;
        let ids: Vec<TabId> = live.iter().map(|t| t.tab.clone()).collect();
        l.tabs.retain(|id, _| ids.contains(id));
        l.active.retain(|_, t| ids.contains(t));
        let current = l.active.get(session).cloned();
        Ok(owned_tabs(
            &l.tabs,
            &live,
            session,
            current.as_ref(),
            self.unrestricted,
        ))
    }

    /// A bounded semantic snapshot. Mints a new generation, so the refs it
    /// returns are the only live ones on that tab.
    pub async fn snapshot(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
    ) -> BrowserResult<BrowserSnapshot> {
        let backend = self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        self.own(session, &tab).await?;
        {
            let mut guard = self.live.lock().await;
            if let Some(l) = guard.as_mut() {
                l.active.insert(session.clone(), tab.clone());
            }
        }
        let generation = self.bump(&tab).await?;
        let raw = self
            .guarded(backend.snapshot(&tab, generation).await)
            .await?;
        let (text, truncated, nodes_returned, approximate_total) =
            budget(&raw.text, raw.nodes, raw.total);
        Ok(BrowserSnapshot {
            tab,
            url: raw.url,
            title: raw.title,
            generation,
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
        let backend = self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        self.own(session, &tab).await?;
        let generation = self.generation(&tab).await?;
        if let Some(r) = act_ref(&act) {
            check_ref(r, generation)?;
        }
        let before = backend
            .locate(&tab)
            .await
            .map(|(u, _)| u)
            .unwrap_or_default();
        self.guarded(backend.act(&tab, &act).await).await?;
        // A click can open a tab. Adopt it into THIS session so the model can
        // reach it, and no other session can (§19).
        let new_tab = if matches!(act, Act::Click { .. }) {
            self.adopt_new_tabs(session, &backend).await
        } else {
            None
        };
        let after = backend
            .locate(&tab)
            .await
            .map(|(u, _)| u)
            .unwrap_or_default();
        if !self.unrestricted && is_metadata_url(&after) {
            let _ = backend.navigate(&tab, "about:blank").await;
            return Err(BrowserError::Denied(format!(
                "action navigated to cloud instance-metadata address: {after}"
            )));
        }
        let navigated = !before.is_empty() && before != after;
        if navigated {
            self.bump(&tab).await?;
        }
        self.outcome(&backend, &tab, navigated, new_tab).await
    }

    pub async fn screenshot(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
    ) -> BrowserResult<String> {
        let backend = self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        self.own(session, &tab).await?;
        self.guarded(backend.screenshot(&tab).await).await
    }

    /// Read one observation channel. A backend that has no such channel says
    /// so; it is never served by the other backend (§34).
    pub async fn inspect(
        &self,
        session: &BrowserSessionId,
        tab: Option<TabId>,
        kind: InspectKind,
    ) -> BrowserResult<InspectReport> {
        let backend = self.backend().await?;
        let tab = match tab {
            Some(t) => t,
            None => self.active_tab(session).await?,
        };
        self.own(session, &tab).await?;
        self.guarded(backend.inspect(&tab, kind).await).await
    }

    /// Adopt page targets the browser has that this session does not know of.
    async fn adopt_new_tabs(
        &self,
        session: &BrowserSessionId,
        backend: &Arc<dyn BrowserBackend>,
    ) -> Option<TabId> {
        let live = backend.list_tabs().await.ok()?;
        let mut guard = self.live.lock().await;
        let l = guard.as_mut()?;
        let mut adopted = None;
        for t in live {
            if l.tabs.contains_key(&t.tab) {
                continue;
            }
            l.tabs.insert(
                t.tab.clone(),
                TabState {
                    session: session.clone(),
                    generation: 0,
                },
            );
            adopted = Some(t.tab);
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
        })
    }
}

fn enrich_unavailable(
    error: BrowserError,
    selected: SelectedProduct,
    report: &DiscoveryReport,
) -> BrowserError {
    match error {
        BrowserError::Unavailable(reason) => BrowserError::Unavailable(format!(
            "{} is {}, and {}; candidates: {}",
            selected.product,
            selected.source.as_str(),
            reason,
            report.candidates_summary()
        )),
        other => other,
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

/// Scoped calls may only act on tabs they own. Existence remains mechanical.
fn own_tab(
    tabs: &HashMap<TabId, TabState>,
    session: &BrowserSessionId,
    tab: &TabId,
    unrestricted: bool,
) -> BrowserResult<()> {
    match tabs.get(tab) {
        None => Err(BrowserError::TabClosed(format!("unknown tab {tab}"))),
        Some(s) if !unrestricted && &s.session != session => Err(BrowserError::TabClosed(format!(
            "tab {tab} belongs to another session"
        ))),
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
            Some(state) if unrestricted || &state.session == session => out.push(TabInfo {
                tab: raw.tab.clone(),
                url: raw.url.clone(),
                title: raw.title.clone(),
                active: current == Some(&raw.tab),
            }),
            _ => continue,
        }
    }
    out.sort_by(|a, b| a.tab.cmp(&b.tab));
    out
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

    fn state(session: &str) -> TabState {
        TabState {
            session: BrowserSessionId::new(session),
            generation: 0,
        }
    }

    fn raw(id: &str, url: &str, title: &str) -> RawTab {
        RawTab {
            tab: TabId::new(id),
            url: url.into(),
            title: title.into(),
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
        assert_eq!(tabs[&TabId::new("t1")].session, BrowserSessionId::new("A"));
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
            product,
            tabs: map,
            active: HashMap::new(),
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
            BrowserStatus::Live {
                product: BrowserProduct::Chrome
            }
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
}
