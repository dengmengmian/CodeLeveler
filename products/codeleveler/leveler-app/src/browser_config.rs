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
    BrowserDiscovery, CandidateStatus, DiscoveryInput, DiscoveryReport, discover_all,
    discover_from_input, discovery_in,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserSettingsView {
    pub configured: Option<String>,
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
    /// The runtime assembles its browser handle once; a save needs a restart.
    pub restart_required: Vec<String>,
}

pub fn view(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let report = discover_all(env);
    view_with_report(path, env, &report)
}

/// Deterministic seam for tests/hosts: same projection against an explicit
/// discovery input.
pub fn view_with_input(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
    input: &DiscoveryInput,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let report = discover_from_input(env, input);
    view_with_report(path, env, &report)
}

fn view_with_report(
    path: &Path,
    env: &leveler_core::EnvSnapshot,
    report: &DiscoveryReport,
) -> Result<BrowserSettingsView, BrowserSettingsError> {
    let text = read_text(path)?;
    let config = GlobalConfig::from_toml_str(&text)
        .map_err(|error| BrowserSettingsError::Parse(error.to_string()))?;
    let configured_product = config.into_bundle().browser_default;
    let configured = configured_product.map(|product| product.as_str().to_string());
    let (effective, effective_candidate, effective_label) =
        if let Some(product) = configured_product {
            let candidate = report.select_candidate(product).ok();
            (
                Some(product.as_str().to_string()),
                candidate.as_ref().map(|c| c.id.clone()),
                candidate
                    .map(|c| c.display_name)
                    .or_else(|| Some(product_label(product).to_string())),
            )
        } else if let Some(candidate) = report.automation_default() {
            (
                Some(candidate.product.as_str().to_string()),
                Some(candidate.id.clone()),
                Some(candidate.display_name.clone()),
            )
        } else {
            (None, None, None)
        };
    let options = BrowserProduct::ALL
        .iter()
        .map(|product| option_view(*product, discovery_in(report, env, *product)))
        .collect();
    let discovered = report
        .browsers
        .iter()
        .map(|browser| DiscoveredBrowserView {
            id: browser.id.clone(),
            label: browser.display_name.clone(),
            product: browser.product.map(|p| p.as_str().to_string()),
            channel: browser.channel.clone(),
            version: browser.version.clone(),
            source: browser.origin.as_str().to_string(),
            path: browser
                .application_path
                .as_ref()
                .or(browser.executable.as_ref())
                .map(|p| p.to_string_lossy().into_owned()),
            state: browser.status.as_str().to_string(),
            available: browser.status == CandidateStatus::Candidate,
            launch_verified: false,
            auto_eligible: browser.auto_eligible,
            is_os_default: browser.is_os_default,
            protocol_hint: browser.protocol_hint.as_str().to_string(),
            trust: browser.trust.as_str().to_string(),
            reason: browser.reason.clone().or_else(|| {
                (browser.product == Some(BrowserProduct::Safari)).then(|| {
                    "需要在 Safari 设置中开启“允许远程自动化”；桌面无法读取该设置".to_string()
                })
            }),
        })
        .collect();
    Ok(BrowserSettingsView {
        configured,
        effective,
        effective_label,
        effective_candidate,
        options,
        discovered,
        restart_required: vec!["browser".to_string()],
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

pub fn save(path: &Path, product: Option<BrowserProduct>) -> Result<(), BrowserSettingsError> {
    crate::config_edit::edit(
        path,
        |doc| match product {
            Some(product) => {
                if !doc.contains_key("browser") {
                    doc["browser"] = toml_edit::Item::Table(toml_edit::Table::new());
                }
                let table = doc["browser"].as_table_mut().ok_or_else(|| {
                    BrowserSettingsError::Rejected("`browser` 不是 TOML 表".to_string())
                })?;
                table["default"] = toml_edit::value(product.as_str());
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
        BrowserCandidate, CandidateOrigin, CandidateTrust, Launcher, OsApplication,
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
            BrowserDiscovery::Candidate(BrowserCandidate {
                id: "chrome@test".into(),
                product: BrowserProduct::Chrome,
                launcher: Launcher::Cdp {
                    executable: std::path::PathBuf::from("/tmp/chrome"),
                },
                origin: CandidateOrigin::Path,
                trust: CandidateTrust::Unverified,
                auto_eligible: false,
                display_name: "Google Chrome".into(),
            }),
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
