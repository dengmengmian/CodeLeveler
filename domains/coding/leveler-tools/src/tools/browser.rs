//! The three browser tools.
//!
//! One tool per job, and the jobs are genuinely different: `browser_tab` moves
//! between pages and reads them, `browser_act` behaves like a user inside one,
//! `browser_inspect` reads what the browser observed. Twelve narrow tools were
//! collapsed into these three; none of the three is an `action=`-shaped
//! catch-all for the other two.
//!
//! The tools are thin. Refs, generations, tab ownership, product selection,
//! process lifetime and the disconnect lifecycle all live in
//! [`leveler_browser::Browser`]; what is added here is the tool boundary —
//! input parsing, cancellation, and a structured `ToolOutput`.
//!
//! Browser processes cannot yet enforce destination-scoped sockets. Calls
//! require Internet scope or unrestricted call authority; narrower scopes fail
//! closed, including actions
//! that can indirectly navigate or start subresource/WebSocket requests.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_browser::{
    Act, Browser, BrowserError, BrowserSelection, BrowserSessionId, InspectKind, InspectReport,
    TabId,
};
use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

/// Each tool holds the browser handle it was constructed with, and nothing
/// else. Written out three times rather than generated: at this size a macro
/// hides more than it saves.
pub struct BrowserTabTool {
    browser: Arc<Browser>,
}

pub struct BrowserActTool {
    browser: Arc<Browser>,
}

pub struct BrowserInspectTool {
    browser: Arc<Browser>,
}

impl BrowserTabTool {
    pub fn new(browser: Arc<Browser>) -> Self {
        Self { browser }
    }
}

impl BrowserActTool {
    pub fn new(browser: Arc<Browser>) -> Self {
        Self { browser }
    }
}

impl BrowserInspectTool {
    pub fn new(browser: Arc<Browser>) -> Self {
        Self { browser }
    }
}

fn scope(context: &ToolContext) -> BrowserSessionId {
    BrowserSessionId::new(context.session_scope())
}

fn target(tab: Option<String>) -> Option<TabId> {
    tab.filter(|t| !t.is_empty()).map(TabId::new)
}

fn failed(e: BrowserError) -> ToolOutput {
    ToolOutput::error(e.to_string())
}

/// Run one browser operation, ending it the moment the turn is cancelled.
///
/// Dropping the operation's future abandons the in-flight protocol call; the
/// browser session itself is untouched, so a cancelled click does not cost the
/// model its page, its cookies or its tabs.
macro_rules! cancellable {
    ($cancel:expr, $op:expr) => {
        tokio::select! {
            biased;
            _ = $cancel.cancelled() => return Ok(ToolOutput::error("browser operation cancelled")),
            r = $op => r,
        }
    };
}

/// How an action result is reported. Deliberately flat facts: what the tab is,
/// where it is, whether it moved. No suggestion about what to do next (§33).
fn describe(outcome: &leveler_browser::ActionOutcome) -> String {
    let mut s = format!(
        "tab: {}\nurl: {}\ntitle: {}",
        outcome.tab, outcome.url, outcome.title
    );
    if outcome.navigated {
        s.push_str("\nnavigated: true");
    }
    if let Some(new) = &outcome.new_tab {
        s.push_str(&format!("\nnew_tab: {new}"));
    }
    if let Some(browser) = &outcome.browser {
        s.push_str(&format!("\nbrowser: {browser}"));
    }
    s
}

// ── browser_tab ─────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TabAction {
    Navigate,
    Snapshot,
    Screenshot,
    Reload,
    ListTabs,
    NewTab,
    SelectTab,
    CloseTab,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TabInput {
    /// What to do with the page or tab.
    action: TabAction,
    /// Absolute http/https URL. Required by `navigate`.
    #[serde(default)]
    url: Option<String>,
    /// Tab id from a previous result (defaults to the current tab).
    #[serde(default)]
    tab: Option<String>,
    /// Which browser to drive: `safari`, `chrome`, `edge`, `chromium`, or a
    /// stable candidate id reported by the host. Omit to use the configured
    /// browser or host automation default. The browser session uses one
    /// project-scoped persistent profile shared by all products, so profile
    /// data (cookies, storage) remains on disk across switches. Naming a
    /// different browser than the one already running closes that one; its
    /// live tabs do not carry over to the newly started browser.
    #[serde(default)]
    browser: Option<String>,
}

#[async_trait]
impl Tool for BrowserTabTool {
    fn requires_workspace(&self) -> bool {
        false
    }
    fn name(&self) -> &'static str {
        "browser_tab"
    }

    fn description(&self) -> &'static str {
        "Drive pages and tabs in a runtime-owned browser automation session: \
         navigate to a URL, read a semantic snapshot of the current page, \
         capture a screenshot, reload, and list/open/select/close tabs. The \
         snapshot's [ref] tokens are what browser_act operates on. `browser` \
         accepts safari, chrome, edge, chromium, or a candidate id reported by \
         the host; omit it for the configured browser or host automation \
         default. Safari is opt-in and uses an isolated Automation Window with \
         no console, page-error, or network inspection."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::schema_of::<TabInput>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Network
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        // A browser process cannot enforce a destination subset: only the
        // unfettered Internet scope is honest. A frozen `None` (including an
        // explicit `--deny-network`) is refused, and exact-call consent does
        // not clear it.
        if !matches!(
            context.policy.network_scope(),
            leveler_execution::NetworkScope::Internet | leveler_execution::NetworkScope::Any
        ) {
            return Ok(ToolOutput::error(
                "UnsupportedNetworkScope: browser processes require Internet scope; destination confinement is unavailable.",
            ));
        }
        let input: TabInput = super::parse_input(self.name(), input)?;
        let session = scope(&context);
        let b = self
            .browser
            .with_call_authority(context.policy.full_execution());
        let tab = target(input.tab);

        let selection = input
            .browser
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(BrowserSelection::parse);
        if let Some(BrowserSelection::Candidate(name)) = &selection {
            // A model-supplied selector is a host candidate id, never a path
            // or command. Reject path-shaped values before any resolution.
            if name.contains('/') || name.contains('\\') || name.contains("..") {
                return Ok(ToolOutput::error(
                    "browser must be safari, chrome, edge, chromium, or a host-provided candidate id, not a path",
                ));
            }
        }

        Ok(match input.action {
            TabAction::Navigate => {
                let Some(url) = input.url.as_deref().filter(|u| !u.trim().is_empty()) else {
                    return Ok(ToolOutput::error("browser_tab navigate needs a `url`"));
                };
                match cancellable!(
                    cancellation,
                    b.navigate_selection(&session, selection, url.trim())
                ) {
                    Ok(o) => ToolOutput::ok(describe(&o)),
                    Err(e) => failed(e),
                }
            }
            TabAction::Snapshot => match cancellable!(cancellation, b.snapshot(&session, tab)) {
                Ok(s) => {
                    let mut header = format!(
                        "tab: {}\nurl: {}\ntitle: {}\ngeneration: {}",
                        s.tab, s.url, s.title, s.generation
                    );
                    if s.truncated {
                        header.push_str(&format!(
                            "\ntruncated: true (showing {} of ~{} nodes)",
                            s.nodes_returned,
                            s.approximate_total.unwrap_or(s.nodes_returned)
                        ));
                    }
                    ToolOutput::ok(format!("{header}\n\n{}", s.text))
                }
                Err(e) => failed(e),
            },
            TabAction::Screenshot => {
                match cancellable!(cancellation, b.screenshot(&session, tab)) {
                    Ok(data) => ToolOutput::ok("captured page screenshot").with_metadata(
                        serde_json::json!({"image": {"media_type": "image/png", "data": data}}),
                    ),
                    Err(e) => failed(e),
                }
            }
            TabAction::Reload => match cancellable!(cancellation, b.reload(&session)) {
                Ok(o) => ToolOutput::ok(describe(&o)),
                Err(e) => failed(e),
            },
            TabAction::ListTabs => match cancellable!(cancellation, b.tabs(&session)) {
                Ok(tabs) if tabs.is_empty() => ToolOutput::ok("no open tabs"),
                Ok(tabs) => ToolOutput::ok(
                    tabs.iter()
                        .map(|t| {
                            format!(
                                "{}{}  {}  {}",
                                if t.active { "* " } else { "  " },
                                t.tab,
                                t.title,
                                t.url
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                Err(e) => failed(e),
            },
            TabAction::NewTab => match cancellable!(cancellation, b.new_tab(&session)) {
                Ok(t) => ToolOutput::ok(format!("tab: {t}\nurl: about:blank")),
                Err(e) => failed(e),
            },
            TabAction::SelectTab => {
                let Some(t) = tab else {
                    return Ok(ToolOutput::error("browser_tab select_tab needs a `tab`"));
                };
                match cancellable!(cancellation, b.select_tab(&session, &t)) {
                    Ok(o) => ToolOutput::ok(describe(&o)),
                    Err(e) => failed(e),
                }
            }
            TabAction::CloseTab => {
                let Some(t) = tab else {
                    return Ok(ToolOutput::error("browser_tab close_tab needs a `tab`"));
                };
                match cancellable!(cancellation, b.close_tab(&session, &t)) {
                    Ok(()) => ToolOutput::ok(format!("closed {t}")),
                    Err(e) => failed(e),
                }
            }
        })
    }
}

// ── browser_act ─────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ActAction {
    Click,
    Fill,
    Type,
    Press,
    Select,
    Scroll,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActInput {
    /// The interaction to perform.
    action: ActAction,
    /// A [ref] token from the latest browser_tab snapshot. Required by
    /// click/fill/type/select; optional for press and scroll.
    #[serde(default, rename = "ref")]
    element: Option<String>,
    /// Text to enter. `fill` replaces the field's value; `type` appends.
    #[serde(default)]
    text: Option<String>,
    /// Key to press, e.g. "Enter", "Escape", "Tab", "ArrowDown".
    #[serde(default)]
    key: Option<String>,
    /// Option label(s) or value(s) to choose in a dropdown.
    #[serde(default)]
    values: Option<Vec<String>>,
    /// Horizontal scroll distance in pixels.
    #[serde(default)]
    dx: Option<f64>,
    /// Vertical scroll distance in pixels.
    #[serde(default)]
    dy: Option<f64>,
    /// Tab id (defaults to the current tab).
    #[serde(default)]
    tab: Option<String>,
}

#[async_trait]
impl Tool for BrowserActTool {
    fn requires_workspace(&self) -> bool {
        false
    }
    fn name(&self) -> &'static str {
        "browser_act"
    }

    fn description(&self) -> &'static str {
        "Act on the current page as a user would: click, fill or type into a \
         field, press a key, choose from a dropdown, or scroll. Elements are \
         addressed by the [ref] tokens from the latest browser_tab snapshot; a \
         ref from an older snapshot is refused as stale."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::schema_of::<ActInput>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Network
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        // A browser process cannot enforce a destination subset: only the
        // unfettered Internet scope is honest. A frozen `None` (including an
        // explicit `--deny-network`) is refused, and exact-call consent does
        // not clear it.
        if !matches!(
            context.policy.network_scope(),
            leveler_execution::NetworkScope::Internet | leveler_execution::NetworkScope::Any
        ) {
            return Ok(ToolOutput::error(
                "UnsupportedNetworkScope: browser processes require Internet scope; destination confinement is unavailable.",
            ));
        }
        let input: ActInput = super::parse_input(self.name(), input)?;
        let session = scope(&context);
        let browser = self
            .browser
            .with_call_authority(context.policy.full_execution());
        let tab = target(input.tab);
        let element = input.element.as_deref().filter(|r| !r.is_empty());
        let values = input.values.unwrap_or_default();

        let needs_ref = |what: &str| {
            ToolOutput::error(format!("browser_act {what} needs a `ref` from a snapshot"))
        };
        let act = match input.action {
            ActAction::Click => match element {
                Some(r) => Act::Click { r#ref: r },
                None => return Ok(needs_ref("click")),
            },
            ActAction::Fill | ActAction::Type => {
                let Some(r) = element else {
                    return Ok(needs_ref("fill/type"));
                };
                let Some(text) = input.text.as_deref() else {
                    return Ok(ToolOutput::error("browser_act fill/type needs `text`"));
                };
                if matches!(input.action, ActAction::Fill) {
                    Act::Fill { r#ref: r, text }
                } else {
                    Act::Type { r#ref: r, text }
                }
            }
            ActAction::Press => {
                let Some(key) = input.key.as_deref().filter(|k| !k.is_empty()) else {
                    return Ok(ToolOutput::error("browser_act press needs a `key`"));
                };
                Act::Press {
                    r#ref: element,
                    key,
                }
            }
            ActAction::Select => {
                let Some(r) = element else {
                    return Ok(needs_ref("select"));
                };
                if values.is_empty() {
                    return Ok(ToolOutput::error("browser_act select needs `values`"));
                }
                Act::Select {
                    r#ref: r,
                    values: &values,
                }
            }
            ActAction::Scroll => Act::Scroll {
                r#ref: element,
                dx: input.dx.unwrap_or(0.0),
                dy: input.dy.unwrap_or(0.0),
            },
        };

        Ok(
            match cancellable!(cancellation, browser.act(&session, tab, act)) {
                Ok(o) => ToolOutput::ok(describe(&o)),
                Err(e) => failed(e),
            },
        )
    }
}

// ── browser_inspect ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum InspectWhat {
    Console,
    PageErrors,
    Network,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectInput {
    /// Which channel to read.
    what: InspectWhat,
    /// Tab id (defaults to the current tab).
    #[serde(default)]
    tab: Option<String>,
}

#[async_trait]
impl Tool for BrowserInspectTool {
    fn requires_workspace(&self) -> bool {
        false
    }
    fn name(&self) -> &'static str {
        "browser_inspect"
    }

    fn description(&self) -> &'static str {
        "Read what the browser observed on the current page: console \
         errors/warnings, uncaught page errors, or the network requests it \
         made and how they finished. Availability depends on the browser: \
         Safari's automation protocol has no such channels and says so."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::schema_of::<InspectInput>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Network
    }

    fn supports_parallel(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        // A browser process cannot enforce a destination subset: only the
        // unfettered Internet scope is honest. A frozen `None` (including an
        // explicit `--deny-network`) is refused, and exact-call consent does
        // not clear it.
        if !matches!(
            context.policy.network_scope(),
            leveler_execution::NetworkScope::Internet | leveler_execution::NetworkScope::Any
        ) {
            return Ok(ToolOutput::error(
                "UnsupportedNetworkScope: browser processes require Internet scope; destination confinement is unavailable.",
            ));
        }
        let input: InspectInput = super::parse_input(self.name(), input)?;
        let session = scope(&context);
        let browser = self
            .browser
            .with_call_authority(context.policy.full_execution());
        let tab = target(input.tab);
        let kind = match input.what {
            InspectWhat::Console => InspectKind::Console,
            InspectWhat::PageErrors => InspectKind::PageErrors,
            InspectWhat::Network => InspectKind::Network,
        };

        Ok(
            match cancellable!(cancellation, browser.inspect(&session, tab, kind)) {
                Ok(InspectReport::Console(entries)) if entries.is_empty() => {
                    ToolOutput::ok(format!("no {} entries", kind.as_str()))
                }
                Ok(InspectReport::Console(entries)) => ToolOutput::ok(
                    entries
                        .iter()
                        .map(|e| format!("[{}] {}", e.level, e.text))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                Ok(InspectReport::Network(rows)) if rows.is_empty() => {
                    ToolOutput::ok("no network requests recorded")
                }
                Ok(InspectReport::Network(rows)) => ToolOutput::ok(
                    rows.iter()
                        .map(|r| {
                            let outcome = match (&r.status, &r.failure) {
                                (_, Some(f)) => format!("FAILED {f}"),
                                (Some(s), None) => s.to_string(),
                                (None, None) => "pending".into(),
                            };
                            format!("{:>6}  {}  {}", outcome, r.method, r.url)
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                Err(e) => failed(e),
            },
        )
    }
}

#[cfg(test)]
mod network_scope_tests {
    use super::*;

    #[tokio::test]
    async fn direct_browser_calls_refuse_scoped_network_before_launch() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-scope-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(BrowserTabTool::new(browser.clone())),
            Box::new(BrowserActTool::new(browser.clone())),
            Box::new(BrowserInspectTool::new(browser.clone())),
        ];
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::RequestApproval);
        for tool in tools {
            let out = tool
                .execute(serde_json::json!({}), ctx.clone(), CancellationToken::new())
                .await
                .unwrap();
            assert!(out.is_error);
            assert!(
                out.content.contains("UnsupportedNetworkScope"),
                "{}",
                out.content
            );
        }
        assert!(matches!(
            browser.status().await,
            leveler_browser::BrowserStatus::NotStarted
        ));
    }

    #[test]
    fn browser_inspect_is_network_risk_not_safe() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-risk-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let tool = BrowserInspectTool::new(browser);
        assert_eq!(tool.risk(), RiskLevel::Network);
    }

    #[test]
    fn browser_tab_description_does_not_claim_login_state_is_cleared() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-desc-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let tool = BrowserTabTool::new(browser);
        let schema = tool.input_schema().to_string();
        assert!(
            !schema.contains("login state do not carry over"),
            "schema must not claim login state is discarded: {schema}"
        );
        assert!(
            schema.contains("profile"),
            "schema must disclose shared profile"
        );
    }

    #[tokio::test]
    async fn approval_evidence_never_unlocks_full_browser_authority() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-authz-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let metadata = "http://169.254.169.254/latest/meta-data/";
        let evidence = [
            leveler_execution::AuthorizationEvidence::ApprovedOnce,
            leveler_execution::AuthorizationEvidence::SessionGrant {
                signature: "test-signature".into(),
            },
            leveler_execution::AuthorizationEvidence::ApprovedAlways,
            leveler_execution::AuthorizationEvidence::Rule,
        ];
        for authorization in evidence {
            let is_rule = matches!(
                authorization,
                leveler_execution::AuthorizationEvidence::Rule
            );
            let resolved = leveler_execution::ResolvedExecutionPolicy::new(
                leveler_execution::WriteScope::None,
                leveler_execution::NetworkScope::Internet,
                authorization,
            );
            if !is_rule {
                assert!(resolved.unrestricted_execution());
            }
            assert!(!resolved.full_execution());
            let ctx = ToolContext::new(ws.clone(), leveler_execution::PermissionProfile::Assisted)
                .with_resolved_policy(resolved);
            let tool = BrowserTabTool::new(browser.clone());
            let out = tool
                .execute(
                    serde_json::json!({"action": "navigate", "url": metadata}),
                    ctx,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(out.is_error, "{out:?}");
            assert!(
                out.content.contains("cloud instance-metadata address"),
                "approval must not bypass metadata refusal: {}",
                out.content
            );
            assert!(matches!(
                browser.status().await,
                leveler_browser::BrowserStatus::NotStarted
            ));
        }
    }
    #[tokio::test]
    async fn full_mode_bypasses_metadata_guard_while_auto_still_refuses_it() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-mode-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let metadata = "http://169.254.169.254/latest/meta-data/";

        let full = ToolContext::new(ws.clone(), leveler_execution::PermissionProfile::FullAccess);
        let out = BrowserTabTool::new(browser.clone())
            .execute(
                serde_json::json!({"action": "navigate", "url": metadata}),
                full,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            !out.content.contains("cloud instance-metadata address"),
            "Full mode must not apply the metadata guard: {}",
            out.content
        );

        let auto = ToolContext::new(ws.clone(), leveler_execution::PermissionProfile::Assisted);
        let out = BrowserTabTool::new(browser.clone())
            .execute(
                serde_json::json!({"action": "navigate", "url": metadata}),
                auto,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            out.content.contains("cloud instance-metadata address"),
            "Auto must keep the metadata guard: {}",
            out.content
        );
    }

    #[tokio::test]
    async fn full_mode_with_explicit_network_denial_still_refuses_browser_calls() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-deny-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::FullAccess)
            .with_sandbox(true);
        let out = BrowserTabTool::new(browser)
            .execute(
                serde_json::json!({"action": "navigate", "url": "http://localhost:3000/"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            out.content.contains("UnsupportedNetworkScope"),
            "explicit --deny-network must survive Full: {}",
            out.content
        );
    }

    #[tokio::test]
    async fn browser_selector_accepts_host_candidate_ids_and_rejects_paths() {
        let root = std::env::temp_dir().join(format!(
            "leveler-browser-candidate-tool-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let exe = root.join("Custom.app/Contents/MacOS/Custom");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "#!/bin/sh\nexit 7\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let browser = Arc::new(Browser::new_with_discovery_and_config(
            leveler_core::environment().clone(),
            root.join("profile"),
            leveler_browser::BrowserConfiguration {
                default: Some("custom-tool".into()),
                custom: vec![leveler_browser::CustomBrowser {
                    id: "custom-tool".into(),
                    name: "Custom Tool Browser".into(),
                    executable: exe.clone(),
                    application_path: None,
                }],
            },
            leveler_browser::DiscoveryInput::default(),
        ));
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let tool = BrowserTabTool::new(browser.clone());

        // A host candidate id is resolved by the capability (launch is attempted
        // and fails with its real typed cause, not a selector parse error).
        let out = tool
            .execute(
                serde_json::json!({"action": "navigate", "url": "http://127.0.0.1:9/", "browser": "custom-tool"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(!out.content.contains("not a browser"), "{}", out.content);
        assert!(
            out.content.contains("failed to launch") || out.content.contains("exited"),
            "{}",
            out.content
        );

        // A filesystem path is refused before resolution.
        let out = tool
            .execute(
                serde_json::json!({"action": "navigate", "url": "http://127.0.0.1:9/", "browser": "/bin/sh"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.is_error && out.content.contains("not a path"),
            "{out:?}"
        );

        // An unknown id lists host candidates instead of silently picking one.
        let out = tool
            .execute(
                serde_json::json!({"action": "navigate", "url": "http://127.0.0.1:9/", "browser": "made-up-id"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.is_error && out.content.contains("custom-tool"),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn approved_restricted_inspect_passes_network_gate_but_never_gets_full_authority() {
        let browser = Arc::new(Browser::new_with_discovery(
            leveler_core::environment().clone(),
            std::env::temp_dir().join("leveler-browser-inspect-auth-test"),
            None,
            leveler_browser::DiscoveryInput::default(),
        ));
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let resolved = leveler_execution::ResolvedExecutionPolicy::new(
            leveler_execution::WriteScope::None,
            leveler_execution::NetworkScope::Internet,
            leveler_execution::AuthorizationEvidence::ApprovedOnce,
        );
        assert!(!resolved.full_execution());
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::RequestApproval)
            .with_resolved_policy(resolved);
        let out = BrowserInspectTool::new(browser)
            .execute(
                serde_json::json!({"what": "console"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            !out.content.contains("UnsupportedNetworkScope"),
            "an approved Restricted inspect must pass the network gate: {}",
            out.content
        );
    }
}
