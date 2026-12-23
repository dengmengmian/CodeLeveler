//! The Agent browser default (`[browser].default`) and the read-only discovery
//! view used by Desktop settings.
//!
//! `[browser].default` is read once when the runtime assembles its browser
//! handle, so a saved default reaches the next runtime start. Discovery is
//! read-only OS metadata: opening settings or rescanning never starts a
//! browser. The options list keeps the existing four configured products for
//! backward compatibility; `discovered` exposes the open candidate list
//! (including Chrome for Testing, Firefox, ego lite and invalid registrations).

use std::path::Path;

pub use leveler_browser::BrowserProduct;
use leveler_browser::{
    BrowserDiscovery, BrowserSelection, CandidateStatus, CustomBrowser, DiscoveryInput,
    DiscoveryReport, VerificationState, discover_all, discover_from_input, discovery_in,
};
use serde::Serialize;

use crate::global_config::GlobalConfig;

#[derive(Debug, thiserror::Error)]
pub enum BrowserSettingsError {
    #[error("config is not valid TOML: {0}")]
    Parse(String),
    #[error("{0}")]
    Rejected(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("the configuration kept changing while it was being updated; nothing was written")]
    ConcurrentModification,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserOptionState {
    /// A statically valid executable candidate exists. Launchability and
    /// protocol compatibility are verified only by a real launch.
    Candidate,
    /// No usable executable candidate exists (or the path is not executable).
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserOptionView {
    pub id: String,
    pub label: String,
    /// Whether a statically valid executable candidate exists. This is not a
    /// verified capability: the UI must show `state` and require a real launch
    /// before claiming the product works.
    pub available: bool,
    pub state: BrowserOptionState,
    /// False until a real launch handshake has been observed; static discovery
    /// never proves launchability or protocol compatibility.
    pub launch_verified: bool,
    /// A caveat worth showing, never an internal error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One open discovery entry shown in the settings list. It is not restricted
/// to the four built-in products; unsupported and invalid candidates are shown
/// with their real state and reason instead of disappearing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscoveredBrowserView {
    pub id: String,
    pub label: String,
    /// Supported automation product id, when this candidate can be driven by
    /// the existing backends.
    pub product: Option<String>,
    pub channel: String,
    pub version: Option<String>,
    pub source: String,
    pub path: Option<String>,
    pub state: String,
    pub available: bool,
    pub launch_verified: bool,
    pub auto_eligible: bool,
    pub is_os_default: bool,
    pub protocol_hint: String,
    pub trust: String,
    pub reason: Option<String>,
    pub signature: String,
    pub publisher: Option<String>,
    pub identity_auto_trusted: bool,
    pub identity_reason: Option<String>,
    pub verification: BrowserVerificationView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserCapabilityView {
    pub name: String,
    pub state: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserVerificationView {
    pub state: String,
    pub kind: Option<String>,
    pub message: Option<String>,
    pub protocol: Option<String>,
    pub version: Option<String>,
    pub capabilities: Vec<BrowserCapabilityView>,
    pub via_live_session: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserSettingsView {
    pub configured: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_label: Option<String>,
    /// What the runtime would pick now: configured product, else a qualified OS
    /// default / built-in CDP order (Safari is opt-in and never auto-selected).
    pub effective: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_candidate: Option<String>,
    pub options: Vec<BrowserOptionView>,
    /// Every discovered browser-like application, including unsupported and
    /// invalid entries, from the same discovery fact source the runtime uses.
    pub discovered: Vec<DiscoveredBrowserView>,
    /// Browser configuration is hot-applied on reload/turn boundary.
    pub restart_required: Vec<String>,
    /// UI language from `[ui].lang` / environment (`zh` or `en`).
    pub language: Option<String>,
}

/// Parse the current config file into the capability configuration shape.
pub fn current_configuration(
    path: &Path,
) -> Result<leveler_browser::BrowserConfiguration, BrowserSettingsError> {
    let text = read_text(path)?;
    let config = GlobalConfig::from_toml_str(&text)
        .map_err(|error| BrowserSettingsError::Parse(error.to_string()))?;
    Ok(config.browser_configuration())
}

pub fn view(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let report = discover_all(env);
    view_with_report(path, env, &report, None)
}

/// View backed by the live capability handle: refreshes OS discovery once,
/// projects verification states from the handle's in-process cache, and never
/// starts a browser.
pub fn view_for_browser(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
    browser: &leveler_browser::Browser,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    browser.refresh_discovery();
    view_for_browser_snapshot(path, env, browser)
}

/// Project the current in-process discovery snapshot without rescanning.
/// Callers that own an explicit rescan boundary (CLI list/rescan, Desktop
/// Refresh, config hot-apply) refresh exactly once before projecting.
pub fn view_for_browser_snapshot(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
    browser: &leveler_browser::Browser,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let report = browser.discovery_snapshot();
    view_with_report(path, env, &report, Some(browser))
}

/// Deterministic seam for tests/hosts: same projection against an explicit
/// discovery input.
pub fn view_with_input(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
    input: &DiscoveryInput,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let report = discover_from_input(env, input);
    view_with_report(path, env, &report, None)
}

fn verification_view(state: &VerificationState) -> BrowserVerificationView {
    let capabilities = |caps: &leveler_browser::BrowserCapabilities| {
        caps.facts
            .iter()
            .map(|f| BrowserCapabilityView {
                name: f.name.clone(),
                state: f.state.as_str().to_string(),
                detail: f.detail.clone(),
            })
            .collect::<Vec<_>>()
    };
    match state {
        VerificationState::Unverified { reason } => BrowserVerificationView {
            state: "unverified".into(),
            kind: None,
            message: reason.clone(),
            protocol: None,
            version: None,
            capabilities: Vec::new(),
            via_live_session: None,
        },
        VerificationState::Verifying => BrowserVerificationView {
            state: "verifying".into(),
            kind: None,
            message: None,
            protocol: None,
            version: None,
            capabilities: Vec::new(),
            via_live_session: None,
        },
        VerificationState::Verified(fact) => BrowserVerificationView {
            state: "verified".into(),
            kind: None,
            message: None,
            protocol: Some(fact.protocol.clone()),
            version: fact.version.clone(),
            capabilities: capabilities(&fact.capabilities),
            via_live_session: Some(fact.via_live_session),
        },
        VerificationState::Partial(fact) => BrowserVerificationView {
            state: "partial".into(),
            kind: None,
            message: Some("some capabilities are unsupported by this protocol".into()),
            protocol: Some(fact.protocol.clone()),
            version: fact.version.clone(),
            capabilities: capabilities(&fact.capabilities),
            via_live_session: Some(fact.via_live_session),
        },
        VerificationState::Unsupported(failure) => BrowserVerificationView {
            state: "unsupported".into(),
            kind: Some(failure.kind.as_str().to_string()),
            message: Some(failure.message.clone()),
            protocol: None,
            version: None,
            capabilities: Vec::new(),
            via_live_session: None,
        },
        VerificationState::Failed(failure) => BrowserVerificationView {
            state: "failed".into(),
            kind: Some(failure.kind.as_str().to_string()),
            message: Some(failure.message.clone()),
            protocol: None,
            version: None,
            capabilities: Vec::new(),
            via_live_session: None,
        },
    }
}

fn view_with_report(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
    report: &DiscoveryReport,
    browser: Option<&leveler_browser::Browser>,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let text = read_text(path)?;
    let config = GlobalConfig::from_toml_str(&text)
        .map_err(|error| BrowserSettingsError::Parse(error.to_string()))?;
    let browser_config = config.browser_configuration();
    let report = &leveler_browser::merge_custom_browsers(report.clone(), &browser_config.custom);
    let language = config.lang.clone();
    let configured = browser_config.default.clone();
    let configured_label = configured.as_deref().map(|raw| {
        let selection = BrowserSelection::parse(raw);
        match &selection {
            BrowserSelection::Product(product) => product_label(*product).to_string(),
            BrowserSelection::Candidate(id) => browser_config
                .custom
                .iter()
                .find(|entry| &entry.id == id)
                .map(|entry| entry.name.clone())
                .or_else(|| report.find(id).map(|b| b.display_name.clone()))
                .unwrap_or_else(|| id.clone()),
        }
    });
    let resolve = |selection: &BrowserSelection| -> Option<leveler_browser::BrowserCandidate> {
        match selection {
            BrowserSelection::Product(product) => report.select_candidate(*product).ok(),
            BrowserSelection::Candidate(id) => report.select_candidate_id(id).ok(),
        }
    };
    let (effective, effective_candidate, effective_label) =
        if let Some(selection) = browser_config.selection() {
            match resolve(&selection) {
                Some(candidate) => (
                    Some(
                        candidate
                            .product
                            .map(|p| p.as_str().to_string())
                            .unwrap_or_else(|| candidate.id.clone()),
                    ),
                    Some(candidate.id.clone()),
                    Some(candidate.display_name.clone()),
                ),
                None => (
                    Some(match &selection {
                        BrowserSelection::Product(product) => product.as_str().to_string(),
                        BrowserSelection::Candidate(id) => id.clone(),
                    }),
                    None,
                    configured_label.clone(),
                ),
            }
        } else if let Some(candidate) = report.automation_default() {
            (
                Some(
                    candidate
                        .product
                        .map(|p| p.as_str().to_string())
                        .unwrap_or_else(|| candidate.id.clone()),
                ),
                Some(candidate.id.clone()),
                Some(candidate.display_name.clone()),
            )
        } else {
            (None, None, None)
        };
    let mut options: Vec<BrowserOptionView> = BrowserProduct::ALL
        .iter()
        .map(|product| option_view(*product, discovery_in(report, env, *product)))
        .collect();
    for entry in &browser_config.custom {
        let found = report.find(&entry.id);
        let (available, state, note) = match found {
            Some(b) if b.status == CandidateStatus::Candidate && b.launcher.is_some() => (
                true,
                BrowserOptionState::Candidate,
                Some("手动添加；首次使用或测试连接后验证协议与能力".to_string()),
            ),
            Some(b) => (
                false,
                BrowserOptionState::Unavailable,
                Some(format!(
                    "手动添加但不可用：{}",
                    b.reason
                        .clone()
                        .unwrap_or_else(|| b.status.as_str().to_string())
                )),
            ),
            None => (
                false,
                BrowserOptionState::Unavailable,
                Some("手动配置的可执行文件未找到".to_string()),
            ),
        };
        options.push(BrowserOptionView {
            id: entry.id.clone(),
            label: entry.name.clone(),
            available,
            state,
            launch_verified: browser
                .map(|b| b.verification_state(&entry.id).is_verified())
                .unwrap_or(false),
            note,
        });
    }
    let discovered = report
        .browsers
        .iter()
        .map(|browser_row| {
            let verification = browser
                .map(|b| b.verification_state(&browser_row.id))
                .unwrap_or(VerificationState::Unverified { reason: None });
            DiscoveredBrowserView {
                id: browser_row.id.clone(),
                label: browser_row.display_name.clone(),
                product: browser_row.product.map(|p| p.as_str().to_string()),
                channel: browser_row.channel.clone(),
                version: browser_row.version.clone(),
                source: browser_row.origin.as_str().to_string(),
                path: browser_row
                    .application_path
                    .as_ref()
                    .or(browser_row.executable.as_ref())
                    .map(|p| p.to_string_lossy().into_owned()),
                state: browser_row.status.as_str().to_string(),
                available: browser_row.status == CandidateStatus::Candidate,
                launch_verified: verification.is_verified(),
                auto_eligible: browser_row.auto_eligible,
                is_os_default: browser_row.is_os_default,
                protocol_hint: browser_row.protocol_hint.as_str().to_string(),
                trust: browser_row.trust.as_str().to_string(),
                reason: browser_row.reason.clone().or_else(|| {
                    (browser_row.product == Some(BrowserProduct::Safari)).then(|| {
                        "需要在 Safari 设置中开启“允许远程自动化”；桌面无法读取该设置".to_string()
                    })
                }),
                signature: browser_row.identity.signature.as_str().to_string(),
                publisher: browser_row.identity.publisher.clone(),
                identity_auto_trusted: browser_row.identity.auto_trusted,
                identity_reason: browser_row.identity.reason.clone(),
                verification: verification_view(&verification),
            }
        })
        .collect();
    Ok(BrowserSettingsView {
        configured,
        configured_label,
        effective,
        effective_label,
        effective_candidate,
        options,
        discovered,
        language,
        restart_required: Vec::new(),
    })
}

fn option_view(product: BrowserProduct, discovery: BrowserDiscovery) -> BrowserOptionView {
    let (available, state, discovery_note) = match discovery {
        BrowserDiscovery::Candidate(candidate) => (
            true,
            BrowserOptionState::Candidate,
            Some(format!(
                "已发现 {}（{}）；首次启动成功后才验证协议与操作能力",
                candidate.display_name,
                candidate.origin.as_str()
            )),
        ),
        BrowserDiscovery::Invalid { reason, .. } => (
            false,
            BrowserOptionState::Unavailable,
            Some(format!("发现候选路径但不可用：{reason}")),
        ),
        BrowserDiscovery::NotInstalled { .. } => (
            false,
            BrowserOptionState::Unavailable,
            Some("未检测到可执行文件".to_string()),
        ),
    };
    let safari_note = matches!(product, BrowserProduct::Safari)
        .then(|| "需要在 Safari 设置中开启“允许远程自动化”；桌面无法读取该设置".to_string());
    let note = match (safari_note, discovery_note) {
        (Some(safari), Some(discovery)) => Some(format!("{discovery}；{safari}")),
        (Some(safari), None) => Some(safari),
        (None, discovery) => discovery,
    };
    BrowserOptionView {
        id: product.as_str().to_string(),
        label: product_label(product).to_string(),
        available,
        state,
        launch_verified: false,
        note,
    }
}

/// Backward-compatible product-only save.
pub fn save(path: &Path, product: Option<BrowserProduct>) -> Result<(), BrowserSettingsError> {
    save_default(
        path,
        product.map(|p| p.as_str()).map(str::to_string).as_deref(),
    )
}

/// Save `[browser].default` as a built-in product id, custom id, or host
/// candidate id; `None` removes only the default key.
pub fn save_default(path: &Path, default: Option<&str>) -> Result<(), BrowserSettingsError> {
    let default = default.map(str::trim);
    if matches!(default, Some("")) {
        return Err(BrowserSettingsError::Rejected(
            "[browser].default must not be blank; remove it instead".to_string(),
        ));
    }
    crate::config_edit::edit(
        path,
        |doc| match default {
            Some(value) => {
                if !doc.contains_key("browser") {
                    doc["browser"] = toml_edit::Item::Table(toml_edit::Table::new());
                }
                let table = doc["browser"].as_table_mut().ok_or_else(|| {
                    BrowserSettingsError::Rejected("`browser` 不是 TOML 表".to_string())
                })?;
                table["default"] = toml_edit::value(value);
                Ok(())
            }
            None => {
                let remove_table = match doc.get_mut("browser") {
                    None => false,
                    Some(item) => match item.as_table_mut() {
                        Some(table) => {
                            table.remove("default");
                            table.is_empty()
                        }
                        None => {
                            return Err(BrowserSettingsError::Rejected(
                                "`browser` 不是 TOML 表".to_string(),
                            ));
                        }
                    },
                };
                if remove_table {
                    doc.remove("browser");
                }
                Ok(())
            }
        },
        |candidate| {
            GlobalConfig::from_toml_str(candidate)
                .map(|_| ())
                .map_err(|error| BrowserSettingsError::Rejected(error.to_string()))
        },
    )
    .map_err(|error| match error {
        crate::config_edit::EditError::Apply(error)
        | crate::config_edit::EditError::Validate(error) => error,
        crate::config_edit::EditError::Parse(message) => BrowserSettingsError::Parse(message),
        crate::config_edit::EditError::Io(message) => BrowserSettingsError::Io(message),
        crate::config_edit::EditError::ConcurrentModification => {
            BrowserSettingsError::ConcurrentModification
        }
    })
}

/// Add a manual browser entry derived from an application/executable path
/// selected by the user. Rejects duplicates (existing manual config or an
/// auto-discovered candidate with the same executable).
pub fn add_custom_from_path(
    path: &Path,
    chosen: &Path,
    discovered: Option<&DiscoveryReport>,
) -> Result<CustomBrowser, BrowserSettingsError> {
    let info = leveler_browser::inspect_application_path(chosen)
        .map_err(BrowserSettingsError::Rejected)?;
    let text = read_text(path)?;
    let config = GlobalConfig::from_toml_str(&text)
        .map_err(|error| BrowserSettingsError::Parse(error.to_string()))?;
    let existing = config.browser_configuration();
    let canonical =
        std::fs::canonicalize(&info.executable).unwrap_or_else(|_| info.executable.clone());
    for entry in &existing.custom {
        let entry_canonical =
            std::fs::canonicalize(&entry.executable).unwrap_or_else(|_| entry.executable.clone());
        if entry_canonical == canonical {
            return Err(BrowserSettingsError::Rejected(format!(
                "已手动添加同一可执行文件：{}（id: {}）",
                entry.name, entry.id
            )));
        }
    }
    if let Some(report) = discovered
        && let Some(found) = report.browsers.iter().find(|b| {
            b.status == CandidateStatus::Candidate
                && b.launcher.is_some()
                && b.executable
                    .as_ref()
                    .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
                    .is_some_and(|p| p == canonical)
        })
    {
        return Err(BrowserSettingsError::Rejected(format!(
            "该浏览器已被自动发现：{}（id: {}），无需手动添加",
            found.display_name, found.id
        )));
    }
    let mut slug = String::new();
    for ch in info.display_name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() {
        "custom-browser".to_string()
    } else {
        format!("custom-{slug}")
    };
    let mut id = base.clone();
    let mut suffix = 2;
    while existing.custom.iter().any(|e| e.id == id) {
        id = format!("{base}-{suffix}");
        suffix += 1;
        if suffix > 99 {
            return Err(BrowserSettingsError::Rejected(
                "could not allocate a unique custom browser id".into(),
            ));
        }
    }
    let name = info
        .display_name
        .trim()
        .chars()
        .take(120)
        .collect::<String>();
    let entry = CustomBrowser {
        id: id.clone(),
        name: if name.is_empty() { id.clone() } else { name },
        executable: info.executable,
        application_path: info.application_path,
    };
    save_custom_entry(path, &entry)?;
    Ok(entry)
}

fn save_custom_entry(path: &Path, entry: &CustomBrowser) -> Result<(), BrowserSettingsError> {
    crate::config_edit::edit(
        path,
        |doc| {
            if !doc.contains_key("browser") {
                doc["browser"] = toml_edit::Item::Table(toml_edit::Table::new());
            }
            let table = doc["browser"].as_table_mut().ok_or_else(|| {
                BrowserSettingsError::Rejected("`browser` 不是 TOML 表".to_string())
            })?;
            if !table.contains_key("custom") {
                table.insert(
                    "custom",
                    toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()),
                );
            }
            let list = table
                .get_mut("custom")
                .and_then(|i| i.as_array_of_tables_mut())
                .ok_or_else(|| {
                    BrowserSettingsError::Rejected("`browser.custom` 不是表数组".to_string())
                })?;
            let mut t = toml_edit::Table::new();
            t["id"] = toml_edit::value(entry.id.clone());
            t["name"] = toml_edit::value(entry.name.clone());
            t["executable"] = toml_edit::value(entry.executable.to_string_lossy().into_owned());
            if let Some(app) = &entry.application_path {
                t["application"] = toml_edit::value(app.to_string_lossy().into_owned());
            }
            list.push(t);
            Ok(())
        },
        |candidate| {
            GlobalConfig::from_toml_str(candidate)
                .map(|_| ())
                .map_err(|error| BrowserSettingsError::Rejected(error.to_string()))
        },
    )
    .map_err(map_edit_error)
}

fn map_edit_error(
    error: crate::config_edit::EditError<BrowserSettingsError>,
) -> BrowserSettingsError {
    match error {
        crate::config_edit::EditError::Apply(error)
        | crate::config_edit::EditError::Validate(error) => error,
        crate::config_edit::EditError::Parse(message) => BrowserSettingsError::Parse(message),
        crate::config_edit::EditError::Io(message) => BrowserSettingsError::Io(message),
        crate::config_edit::EditError::ConcurrentModification => {
            BrowserSettingsError::ConcurrentModification
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomRemoveOutcome {
    pub removed_id: String,
    pub default_cleared: bool,
}

/// Remove one manual browser definition, preserving unrelated config and any
/// other custom entries. If it was the configured default, the default is
/// cleared (explicitly reported) so the next turn uses automatic selection;
/// a live browser session is not killed.
pub fn remove_custom(path: &Path, id: &str) -> Result<CustomRemoveOutcome, BrowserSettingsError> {
    let id = id.trim();
    if id.is_empty() {
        return Err(BrowserSettingsError::Rejected(
            "custom browser id must not be empty".into(),
        ));
    }
    let mut removed = false;
    let mut default_cleared = false;
    crate::config_edit::edit(
        path,
        |doc| {
            let Some(browser) = doc.get_mut("browser") else {
                return Err(BrowserSettingsError::Rejected(format!(
                    "custom browser `{id}` is not configured"
                )));
            };
            let Some(table) = browser.as_table_mut() else {
                return Err(BrowserSettingsError::Rejected(
                    "`browser` 不是 TOML 表".to_string(),
                ));
            };
            let mut found_index: Option<usize> = None;
            if let Some(list) = table.get("custom").and_then(|i| i.as_array_of_tables()) {
                for (index, item) in list.iter().enumerate() {
                    if item.get("id").and_then(|v| v.as_str()) == Some(id) {
                        found_index = Some(index);
                        break;
                    }
                }
            }
            let Some(index) = found_index else {
                return Err(BrowserSettingsError::Rejected(format!(
                    "custom browser `{id}` is not configured"
                )));
            };
            if let Some(list) = table
                .get_mut("custom")
                .and_then(|i| i.as_array_of_tables_mut())
            {
                list.remove(index);
                if list.is_empty() {
                    table.remove("custom");
                }
                removed = true;
            }
            if table.get("default").and_then(|v| v.as_str()) == Some(id) {
                table.remove("default");
                default_cleared = true;
            }
            if table.is_empty() {
                doc.remove("browser");
            }
            Ok(())
        },
        |candidate| {
            GlobalConfig::from_toml_str(candidate)
                .map(|_| ())
                .map_err(|error| BrowserSettingsError::Rejected(error.to_string()))
        },
    )
    .map_err(map_edit_error)?;
    if !removed {
        return Err(BrowserSettingsError::Rejected(format!(
            "custom browser `{id}` is not configured"
        )));
    }
    Ok(CustomRemoveOutcome {
        removed_id: id.to_string(),
        default_cleared,
    })
}

fn product_label(product: BrowserProduct) -> &'static str {
    match product {
        BrowserProduct::Safari => "Safari",
        BrowserProduct::Chrome => "Google Chrome",
        BrowserProduct::Edge => "Microsoft Edge",
        BrowserProduct::Chromium => "Chromium",
    }
}

fn read_text(path: &Path) -> Result<String, BrowserSettingsError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(BrowserSettingsError::Io(format!(
            "{}: {error}",
            path.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_browser::{
        BrowserCandidate, CandidateOrigin, CandidateTrust, IdentityTrust, Launcher, OsApplication,
        SignatureInfo, SignatureState,
    };

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "leveler-browser-config-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn a_choice_is_written_canonically_and_auto_removes_only_its_own_key() {
        let tmp = temp_dir("save");
        let path = tmp.join("config.toml");
        std::fs::write(&path, "default_model = \"p/m\"\n").unwrap();
        save(&path, Some(BrowserProduct::Chrome)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("[browser]") && text.contains("default = \"chrome\""),
            "{text}"
        );
        assert!(text.contains("default_model"), "unrelated keys survive");
        save(&path, None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("[browser]"), "{text}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn static_discovery_is_projected_as_candidate_or_unavailable_never_verified() {
        let candidate = option_view(
            BrowserProduct::Chrome,
            BrowserDiscovery::Candidate(Box::new(BrowserCandidate {
                id: "chrome@test".into(),
                product: Some(BrowserProduct::Chrome),
                launcher: Launcher::Cdp {
                    executable: std::path::PathBuf::from("/tmp/chrome"),
                },
                origin: CandidateOrigin::Path,
                trust: CandidateTrust::Unverified,
                auto_eligible: false,
                display_name: "Google Chrome".into(),
                channel: "path".into(),
                version: None,
                protocol_hint: leveler_browser::ProtocolHint::Cdp,
                identity: IdentityTrust {
                    signature: SignatureState::Unknown,
                    publisher: None,
                    identifier: None,
                    bundle_id: None,
                    source: "path".into(),
                    auto_trusted: false,
                    reason: Some("untrusted".into()),
                },
                identity_fingerprint: "test".into(),
                application_path: None,
            })),
        );
        assert!(candidate.available);
        assert_eq!(candidate.state, BrowserOptionState::Candidate);
        assert!(!candidate.launch_verified);
        assert!(candidate.note.as_deref().unwrap_or("").contains("启动"));

        for discovery in [
            BrowserDiscovery::Invalid {
                product: BrowserProduct::Chromium,
                path: std::path::PathBuf::from("/tmp/chromium"),
                reason: "not executable".into(),
            },
            BrowserDiscovery::NotInstalled {
                product: BrowserProduct::Edge,
            },
        ] {
            let unavailable = option_view(BrowserProduct::Chromium, discovery);
            assert!(!unavailable.available);
            assert_eq!(unavailable.state, BrowserOptionState::Unavailable);
            assert!(!unavailable.launch_verified);
            assert!(unavailable.note.is_some());
        }
    }

    #[test]
    fn discovered_list_and_default_resolution_share_the_same_report() {
        let tmp = temp_dir("view");
        let path = tmp.join("config.toml");
        std::fs::write(&path, "\n[browser]\ndefault = \"edge\"\n").unwrap();
        let root = tmp.join("apps");
        let exe =
            root.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let env = leveler_core::EnvSnapshot::new(
            [
                (
                    std::ffi::OsString::from("HOME"),
                    tmp.as_os_str().to_os_string(),
                ),
                (
                    std::ffi::OsString::from("PATH"),
                    tmp.join("empty-bin").as_os_str().to_os_string(),
                ),
            ],
            tmp.clone(),
            tmp.clone(),
        );
        let input = DiscoveryInput {
            applications: vec![OsApplication {
                bundle_id: Some("com.google.chrome.for.testing".into()),
                desktop_id: None,
                display_name: "Google Chrome for Testing".into(),
                executable: Some(exe.clone()),
                application_path: Some(root.join("Google Chrome for Testing.app")),
                version: Some("159.0.8154.112".into()),
                url_schemes: vec!["http".into(), "https".into()],
                framework_hint: Some("Chromium".into()),
                origin: CandidateOrigin::LaunchServices,
                trust: CandidateTrust::Registered,
                launch_block: None,
                signature: SignatureInfo::default(),
            }],
            default_browser_bundle: Some("com.google.chrome.for.testing".into()),
            default_desktop_id: None,
        };
        let view = view_with_input(&path, &env, &input).unwrap();
        assert_eq!(view.configured.as_deref(), Some("edge"));
        assert_eq!(view.effective.as_deref(), Some("edge"));
        assert!(view.effective_candidate.is_none());
        assert_eq!(view.discovered.len(), 1);
        assert_eq!(view.discovered[0].label, "Google Chrome for Testing");
        assert_eq!(view.discovered[0].state, "candidate");
        assert!(!view.discovered[0].launch_verified);
        assert!(view.discovered[0].auto_eligible);
        assert!(
            view.options
                .iter()
                .find(|o| o.id == "chrome")
                .unwrap()
                .available
        );
        assert!(
            !view
                .options
                .iter()
                .find(|o| o.id == "edge")
                .unwrap()
                .available
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unsupported_and_invalid_discovered_browsers_are_listed_with_reasons() {
        let tmp = temp_dir("unsupported");
        let path = tmp.join("config.toml");
        std::fs::write(&path, "").unwrap();
        let env = leveler_core::EnvSnapshot::new(
            [
                (
                    std::ffi::OsString::from("HOME"),
                    tmp.as_os_str().to_os_string(),
                ),
                (
                    std::ffi::OsString::from("PATH"),
                    tmp.join("empty-bin").as_os_str().to_os_string(),
                ),
            ],
            tmp.clone(),
            tmp.clone(),
        );
        let missing = tmp.join("Firefox.app/Contents/MacOS/firefox");
        let input = DiscoveryInput {
            applications: vec![OsApplication {
                bundle_id: Some("org.mozilla.firefoxdeveloperedition".into()),
                desktop_id: None,
                display_name: "Firefox Developer Edition".into(),
                executable: Some(missing),
                application_path: Some(tmp.join("Firefox Developer Edition.app")),
                version: Some("139.0".into()),
                url_schemes: vec!["http".into(), "https".into()],
                framework_hint: None,
                origin: CandidateOrigin::LaunchServices,
                trust: CandidateTrust::Registered,
                launch_block: None,
                signature: SignatureInfo::default(),
            }],
            default_browser_bundle: None,
            default_desktop_id: None,
        };
        let view = view_with_input(&path, &env, &input).unwrap();
        assert_eq!(view.discovered.len(), 1);
        assert_eq!(view.discovered[0].state, "invalid");
        assert_eq!(view.discovered[0].product, None);
        assert!(view.discovered[0].reason.is_some());
        assert!(view.effective.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn an_unknown_product_is_rejected_by_the_loader() {
        let tmp = temp_dir("unknown");
        let path = tmp.join("config.toml");
        std::fs::write(&path, "[browser]\ndefault = \"firefox\"\n").unwrap();
        assert!(view(&path, leveler_core::environment()).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
