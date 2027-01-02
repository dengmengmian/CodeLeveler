//! Which browser to drive, and whether this machine can actually drive it.
//!
//! Discovery has one pipeline with layered facts:
//!
//! 1. OS metadata (Launch Services / Info.plist, Windows registry, Linux
//!    Desktop Entries) and the frozen `PATH` snapshot produce static candidates.
//! 2. A candidate is a valid executable path plus its origin/trust; it is NOT
//!    proof that the program launches, speaks CDP/WebDriver, or supports every
//!    operation. That proof exists only after a real launch in an isolated
//!    profile.
//! 3. Selection is separate from discovery: explicit request, then
//!    `[browser].default`, then a qualified OS default or the built-in CDP order
//!    (Chrome/Edge/Chromium). Explicit/configured targets are never silently
//!    replaced. Safari remains opt-in for auto-selection.
//!
//! Discovery is read-only: it never executes a candidate, resolves wrapper
//! text, scans the whole disk, or starts a browser.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use leveler_core::EnvSnapshot;

use crate::platform::{DiscoveryInput, OsApplication, system_discovery_input};
use crate::verify::{IdentityTrust, SignatureInfo, SignatureState};
use crate::{BrowserError, BrowserProduct, ProductSource, SelectedProduct};

/// Where a candidate was discovered. The same executable can be reached from
/// more than one source; deduplication keeps the most trustworthy record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateOrigin {
    LaunchServices,
    SystemApplication,
    UserApplication,
    StandardInstall,
    DesktopEntry,
    Registry,
    AppPath,
    Flatpak,
    Snap,
    Path,
    Manual,
}

impl CandidateOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LaunchServices => "launch_services",
            Self::SystemApplication => "system_application",
            Self::UserApplication => "user_application",
            Self::StandardInstall => "standard_install",
            Self::DesktopEntry => "desktop_entry",
            Self::Registry => "registry",
            Self::AppPath => "app_path",
            Self::Flatpak => "flatpak",
            Self::Snap => "snap",
            Self::Path => "path",
            Self::Manual => "manual",
        }
    }
}

/// Static trust tier. It affects automatic selection and UI wording, NOT
/// authorization: every real browser launch still follows the existing
/// Permission Mode / Authority contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateTrust {
    /// Registered by the OS (Launch Services / system registry) or an OS
    /// standard application directory for a known preset.
    Registered,
    /// Standard package/install location.
    StandardInstall,
    /// Unverified PATH file or user-provided metadata.
    Unverified,
}

impl CandidateTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::StandardInstall => "standard_install",
            Self::Unverified => "unverified",
        }
    }
    fn rank(self) -> u8 {
        match self {
            Self::Registered => 0,
            Self::StandardInstall => 1,
            Self::Unverified => 2,
        }
    }
}

/// Candidate protocol hint derived from metadata, never a compatibility claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolHint {
    Cdp,
    WebDriver,
    Unknown,
}

impl ProtocolHint {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cdp => "cdp",
            Self::WebDriver => "webdriver",
            Self::Unknown => "unknown",
        }
    }
}

/// A target the caller can name: a built-in product id or a host-provided
/// stable candidate id. This is a host-validated reference, never a path or
/// command string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserSelection {
    Product(BrowserProduct),
    Candidate(String),
}

impl From<BrowserProduct> for BrowserSelection {
    fn from(product: BrowserProduct) -> Self {
        Self::Product(product)
    }
}

impl BrowserSelection {
    /// Parse a tool/config selector: built-in product names stay compatible;
    /// anything else is a candidate id resolved against host discovery.
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        match BrowserProduct::parse(trimmed) {
            Some(product) => Self::Product(product),
            None => Self::Candidate(trimmed.to_string()),
        }
    }

    pub fn as_string(&self) -> String {
        match self {
            Self::Product(p) => p.as_str().to_string(),
            Self::Candidate(id) => id.clone(),
        }
    }
}

/// One user-configured browser executable (portable, unregistered, custom
/// build). The executable is an absolute path; it is never a shell command or
/// argument list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomBrowser {
    pub id: String,
    pub name: String,
    pub executable: PathBuf,
    pub application_path: Option<PathBuf>,
}

/// Product-level browser configuration handed to the capability handle.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowserConfiguration {
    /// Raw `[browser].default`: a product id, a custom id, or a candidate id.
    pub default: Option<String>,
    pub custom: Vec<CustomBrowser>,
}

impl BrowserConfiguration {
    pub fn from_product(product: Option<BrowserProduct>) -> Self {
        Self {
            default: product.map(|p| p.as_str().to_string()),
            custom: Vec::new(),
        }
    }
    pub fn selection(&self) -> Option<BrowserSelection> {
        self.default
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(BrowserSelection::parse)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateStatus {
    /// Statically valid executable candidate for a supported automation product.
    Candidate,
    /// Discovered app/registration whose executable is missing or invalid.
    Invalid,
    /// A browser-like application that this version cannot drive natively.
    Unsupported,
}

impl CandidateStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Candidate => "candidate",
            Self::Invalid => "invalid",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One open, user-facing discovered browser candidate. Unlike the old
/// `BrowserProduct` enum, this can represent Firefox, ego lite, Brave or an
/// unknown Chromium-like app without inventing a supported product value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredBrowser {
    pub id: String,
    pub product: Option<BrowserProduct>,
    pub display_name: String,
    pub channel: String,
    pub version: Option<String>,
    pub executable: Option<PathBuf>,
    pub application_path: Option<PathBuf>,
    pub launcher: Option<Launcher>,
    pub origin: CandidateOrigin,
    pub protocol_hint: ProtocolHint,
    pub trust: CandidateTrust,
    pub status: CandidateStatus,
    pub reason: Option<String>,
    pub is_os_default: bool,
    pub auto_eligible: bool,
    /// Changes when path identity, metadata, signature, or version changes;
    /// used to invalidate in-process facts after an upgrade/replacement.
    pub identity_fingerprint: String,
    /// Code identity facts and automatic-trust decision (not authorization).
    pub identity: IdentityTrust,
}

/// A statically valid candidate that can be selected for a supported product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserCandidate {
    pub id: String,
    pub product: Option<BrowserProduct>,
    pub launcher: Launcher,
    pub origin: CandidateOrigin,
    pub trust: CandidateTrust,
    pub auto_eligible: bool,
    pub display_name: String,
    pub channel: String,
    pub version: Option<String>,
    pub protocol_hint: ProtocolHint,
    pub identity: IdentityTrust,
    pub identity_fingerprint: String,
    pub application_path: Option<PathBuf>,
}

/// Static discovery outcome for one supported product (compat surface).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserDiscovery {
    Candidate(Box<BrowserCandidate>),
    Invalid {
        product: BrowserProduct,
        path: PathBuf,
        reason: String,
    },
    NotInstalled {
        product: BrowserProduct,
    },
}

/// Result of one read-only discovery pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoveryReport {
    pub browsers: Vec<DiscoveredBrowser>,
    pub default_browser: Option<String>,
    /// Manual/custom ids that resolve to an already-discovered executable.
    pub manual_aliases: Vec<(String, String)>,
}

/// What a statically valid candidate is launched from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launcher {
    Cdp { executable: PathBuf },
    WebDriver { driver: PathBuf },
}

struct Preset {
    id: &'static str,
    display: &'static str,
    channel: &'static str,
    product: Option<BrowserProduct>,
    protocol: ProtocolHint,
    supported_reason: Option<&'static str>,
    bundle_ids: &'static [&'static str],
    desktop_ids: &'static [&'static str],
    exec_names: &'static [&'static str],
    app_names: &'static [&'static str],
    /// Known publisher identities for this preset. Empty means the preset has
    /// no publisher constraint beyond a valid signature.
    team_ids: &'static [&'static str],
}

const PRESETS: &[Preset] = &[
    Preset {
        id: "chrome",
        display: "Google Chrome",
        channel: "stable",
        product: Some(BrowserProduct::Chrome),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.google.Chrome"],
        desktop_ids: &[
            "google-chrome",
            "google-chrome.desktop",
            "com.google.chrome",
        ],
        exec_names: &[
            "google-chrome",
            "google-chrome-stable",
            "chrome",
            "chrome.exe",
        ],
        app_names: &["Google Chrome.app"],
        team_ids: &["EQHXZ8M8AV"],
    },
    Preset {
        id: "chrome-beta",
        display: "Google Chrome Beta",
        channel: "beta",
        product: Some(BrowserProduct::Chrome),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.google.Chrome.beta"],
        desktop_ids: &["google-chrome-beta"],
        exec_names: &["google-chrome-beta", "chrome-beta", "chrome-beta.exe"],
        app_names: &["Google Chrome Beta.app"],
        team_ids: &["EQHXZ8M8AV"],
    },
    Preset {
        id: "chrome-canary",
        display: "Google Chrome Canary",
        channel: "canary",
        product: Some(BrowserProduct::Chrome),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.google.Chrome.canary"],
        desktop_ids: &["google-chrome-canary"],
        exec_names: &["google-chrome-canary", "chrome-canary", "chrome-canary.exe"],
        app_names: &["Google Chrome Canary.app"],
        team_ids: &["EQHXZ8M8AV"],
    },
    Preset {
        id: "chrome-for-testing",
        display: "Google Chrome for Testing",
        channel: "for-testing",
        product: Some(BrowserProduct::Chrome),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.google.chrome.for.testing"],
        desktop_ids: &["chrome-for-testing"],
        exec_names: &["google chrome for testing", "chrome-for-testing"],
        app_names: &["Google Chrome for Testing.app"],
        team_ids: &["EQHXZ8M8AV"],
    },
    Preset {
        id: "edge",
        display: "Microsoft Edge",
        channel: "stable",
        product: Some(BrowserProduct::Edge),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.microsoft.edgemac"],
        desktop_ids: &[
            "microsoft-edge",
            "microsoft-edge-stable",
            "com.microsoft.edge",
        ],
        exec_names: &[
            "microsoft-edge",
            "microsoft-edge-stable",
            "msedge",
            "msedge.exe",
        ],
        app_names: &["Microsoft Edge.app"],
        team_ids: &["UBF8T346G9"],
    },
    Preset {
        id: "edge-beta",
        display: "Microsoft Edge Beta",
        channel: "beta",
        product: Some(BrowserProduct::Edge),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.microsoft.edgemac.beta"],
        desktop_ids: &["microsoft-edge-beta"],
        exec_names: &["microsoft-edge-beta"],
        app_names: &["Microsoft Edge Beta.app"],
        team_ids: &["UBF8T346G9"],
    },
    Preset {
        id: "edge-dev",
        display: "Microsoft Edge Dev",
        channel: "dev",
        product: Some(BrowserProduct::Edge),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.microsoft.edgemac.dev"],
        desktop_ids: &["microsoft-edge-dev"],
        exec_names: &["microsoft-edge-dev"],
        app_names: &["Microsoft Edge Dev.app"],
        team_ids: &["UBF8T346G9"],
    },
    Preset {
        id: "edge-canary",
        display: "Microsoft Edge Canary",
        channel: "canary",
        product: Some(BrowserProduct::Edge),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.microsoft.edgemac.canary"],
        desktop_ids: &["microsoft-edge-canary"],
        exec_names: &["microsoft-edge-canary"],
        app_names: &["Microsoft Edge Canary.app"],
        team_ids: &["UBF8T346G9"],
    },
    Preset {
        id: "chromium",
        display: "Chromium",
        channel: "stable",
        product: Some(BrowserProduct::Chromium),
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["org.chromium.Chromium"],
        desktop_ids: &["chromium", "chromium-browser", "org.chromium.chromium"],
        exec_names: &["chromium", "chromium-browser", "chromium.exe"],
        app_names: &["Chromium.app"],
        team_ids: &[],
    },
    Preset {
        id: "safari",
        display: "Safari",
        channel: "stable",
        product: Some(BrowserProduct::Safari),
        protocol: ProtocolHint::WebDriver,
        supported_reason: None,
        bundle_ids: &["com.apple.Safari"],
        desktop_ids: &[],
        exec_names: &["safari"],
        app_names: &["Safari.app"],
        team_ids: &[],
    },
    Preset {
        id: "brave",
        display: "Brave Browser",
        channel: "stable",
        product: None,
        protocol: ProtocolHint::Cdp,
        supported_reason: None,
        bundle_ids: &["com.brave.Browser"],
        desktop_ids: &["brave-browser"],
        exec_names: &["brave", "brave-browser", "brave browser", "brave.exe"],
        app_names: &["Brave Browser.app"],
        team_ids: &[],
    },
    Preset {
        id: "firefox",
        display: "Firefox",
        channel: "stable",
        product: None,
        protocol: ProtocolHint::Unknown,
        supported_reason: Some("native protocol is not supported for Firefox in this version"),
        bundle_ids: &[
            "org.mozilla.firefox",
            "org.mozilla.firefoxdeveloperedition",
            "org.mozilla.firefoxnightly",
            "org.mozilla.firefoxesr",
        ],
        desktop_ids: &["firefox", "firefox-esr", "firefox-developer-edition"],
        exec_names: &[
            "firefox",
            "firefox-esr",
            "firefox.exe",
            "firefox developer edition",
        ],
        app_names: &[
            "Firefox.app",
            "Firefox Developer Edition.app",
            "Firefox Nightly.app",
        ],
        team_ids: &[],
    },
    Preset {
        id: "ego-lite",
        display: "ego lite",
        channel: "stable",
        product: None,
        protocol: ProtocolHint::Unknown,
        supported_reason: Some(
            "ego-browser is used through its Skill; native external CDP is not supported",
        ),
        bundle_ids: &["com.citrolabs.ego.lite"],
        desktop_ids: &["ego-browser", "ego-lite"],
        exec_names: &["ego lite", "ego-browser"],
        app_names: &["ego lite.app"],
        team_ids: &[],
    },
];

/// Bundle ids the OS metadata reader should resolve even when an app is not
/// currently the default HTTP handler.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn preset_bundle_ids() -> impl Iterator<Item = &'static str> {
    PRESETS
        .iter()
        .filter(|p| p.product.is_some() || matches!(p.id, "firefox" | "ego-lite" | "brave"))
        .flat_map(|p| p.bundle_ids.iter().copied())
}

/// Well-known `.app` names for standard macOS application directories. Other
/// registered apps arrive through Launch Services.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn preset_mac_app_names() -> Vec<&'static str> {
    PRESETS
        .iter()
        .flat_map(|p| p.app_names.iter().copied())
        .collect()
}

const NON_BROWSER_BUNDLE_IDS: &[&str] = &[
    "com.googlecode.iterm2",
    "com.charliemonroe.Downie-4",
    "com.tencent.imamac",
    "com.cmuxterm.app",
    "com.work.pc.doubao.browser",
];

/// Known non-browser URL handlers. Native discovery skips their expensive
/// code-signature inspection before the application classifier filters them.
pub(crate) fn is_known_non_browser_bundle(bundle_id: &str) -> bool {
    NON_BROWSER_BUNDLE_IDS
        .iter()
        .any(|b| b.eq_ignore_ascii_case(bundle_id))
}

const BROWSER_KEYWORDS: &[&str] = &[
    "browser", "chrome", "chromium", "firefox", "safari", "edge", "brave", "opera", "vivaldi",
    "helium", "arc", "web",
];

fn preset_by_bundle(id: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|preset| preset.bundle_ids.iter().any(|b| b.eq_ignore_ascii_case(id)))
}

fn preset_by_desktop(id: &str) -> Option<&'static Preset> {
    let lower = id.to_ascii_lowercase();
    PRESETS.iter().find(|preset| {
        preset.desktop_ids.iter().any(|d| {
            let d = d.to_ascii_lowercase();
            d == lower || d == lower.trim_end_matches(".desktop") || format!("{d}.desktop") == lower
        })
    })
}

fn preset_by_exec(name: &str) -> Option<&'static Preset> {
    let lower = name.to_ascii_lowercase();
    for preset in PRESETS {
        for exec in preset.exec_names {
            let e = exec.to_ascii_lowercase();
            if e == lower || format!("{e}.exe") == lower || upper_trim_exe(&lower) == e {
                return Some(preset);
            }
        }
    }
    None
}

fn upper_trim_exe(name: &str) -> String {
    name.strip_suffix(".exe").unwrap_or(name).to_string()
}

fn preset_by_app_path(path: &Path) -> Option<&'static Preset> {
    let file = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    for preset in PRESETS {
        for app in preset.app_names {
            if app.to_ascii_lowercase() == file {
                return Some(preset);
            }
        }
    }
    None
}

/// Generic Chromium engine layout check used when no macOS framework
/// directory hint is available (Linux/Windows installs). Read-only metadata
/// files shipped beside the executable; never inspects display names and
/// never runs the program.
fn chromium_engine_files(executable: &Path) -> bool {
    let Some(dir) = executable.parent() else {
        return false;
    };
    let icu =
        dir.join("icudtl.dat").is_file() || dir.join("resources").join("icudtl.dat").is_file();
    let snapshot = dir.join("resources.pak").is_file()
        || dir.join("v8_context_snapshot.bin").is_file()
        || dir.join("snapshot_blob.bin").is_file()
        || dir.join("chrome_100_percent.pak").is_file();
    icu && snapshot
}

fn is_non_browser(app: &OsApplication) -> bool {
    if let Some(id) = &app.bundle_id
        && is_known_non_browser_bundle(id)
    {
        return true;
    }
    if let Some(path) = &app.application_path
        && path.to_string_lossy().contains("/Contents/Helpers/")
    {
        return true;
    }
    if let Some(exec) = &app.executable
        && let Some(name) = exec.file_name()
    {
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "iterm2" | "downie 4" | "ima.copilot" | "cmux" | "doubaowork browser"
        ) {
            return true;
        }
    }
    false
}

fn has_http_schemes(app: &OsApplication) -> bool {
    let has_http = app
        .url_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("http"));
    let has_https = app
        .url_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("https"));
    has_http && has_https
}

fn looks_like_browser_name(app: &OsApplication) -> bool {
    let mut names = vec![app.display_name.to_ascii_lowercase()];
    if let Some(exec) = &app.executable
        && let Some(name) = exec.file_name()
    {
        names.push(name.to_string_lossy().to_ascii_lowercase());
    }
    if let Some(path) = &app.application_path
        && let Some(name) = path.file_name()
    {
        names.push(name.to_string_lossy().to_ascii_lowercase());
    }
    if let Some(id) = &app.bundle_id {
        names.push(id.to_ascii_lowercase());
    }
    names
        .iter()
        .any(|n| BROWSER_KEYWORDS.iter().any(|k| n.contains(k)))
}

fn fingerprint(
    executable: Option<&Path>,
    application: Option<&Path>,
    version: Option<&str>,
    signature: &SignatureInfo,
) -> String {
    let key_path = executable
        .or(application)
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut meta = String::new();
    if let Some(path) = executable.or(application)
        && let Ok(m) = std::fs::metadata(path)
    {
        let modified = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        meta = format!("{}:{}", m.len(), modified);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.push_str(&format!(
                ":{:o}:{}:{}.{}",
                m.mode(),
                m.ino(),
                m.ctime(),
                m.ctime_nsec()
            ));
        }
    }
    let signature_key = format!(
        "{}:{}:{}",
        signature.state.as_str(),
        signature.identifier.as_deref().unwrap_or(""),
        signature.publisher.as_deref().unwrap_or("")
    );
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in key_path
        .as_bytes()
        .iter()
        .chain(version.unwrap_or("").as_bytes())
        .chain(meta.as_bytes())
        .chain(signature_key.as_bytes())
        .chain(b"|")
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn short_hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (hash & 0xffff_ffff) as u32)
}

/// Validate the static executable prerequisites for a candidate path. Read-only
/// metadata only: this never runs the program and never inspects wrapper text.
pub fn validate_executable(path: &Path) -> Result<(), String> {
    let link_meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err("path does not exist".into());
        }
        Err(error) => return Err(format!("cannot inspect path: {error}")),
    };
    if link_meta.file_type().is_symlink() {
        match std::fs::metadata(path) {
            Ok(target) if target.is_file() => {}
            Ok(_) => return Err("symlink target is not a regular file".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err("symlink target is missing".into());
            }
            Err(error) => return Err(format!("cannot inspect symlink target: {error}")),
        }
    } else if !link_meta.is_file() {
        return Err("not a regular file".into());
    }
    #[cfg(windows)]
    {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("cmd" | "bat")) {
            return Err("batch wrappers are not supported for automatic launch".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta =
            std::fs::metadata(path).map_err(|error| format!("cannot inspect file: {error}"))?;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err("not executable".into());
        }
    }
    Ok(())
}

fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Resolve a valid executable by name from the snapshot's `PATH`.
pub fn which(env: &EnvSnapshot, name: &str) -> Option<PathBuf> {
    which_candidate(env, name).ok()
}

fn which_candidate(env: &EnvSnapshot, name: &str) -> Result<PathBuf, Option<(PathBuf, String)>> {
    let suffixes: &[&str] = if cfg!(windows) { &["", ".exe"] } else { &[""] };
    let mut invalid: Option<(PathBuf, String)> = None;
    for dir in env.paths("PATH") {
        for suffix in suffixes {
            let candidate = dir.join(format!("{name}{suffix}"));
            if !path_exists(&candidate) {
                continue;
            }
            match validate_executable(&candidate) {
                Ok(()) => return Ok(candidate),
                Err(reason) => {
                    if invalid.is_none() {
                        invalid = Some((candidate, reason));
                    }
                }
            }
        }
    }
    Err(invalid)
}

/// The pure product precedence retained for compatibility.
pub fn select_product(
    explicit: Option<BrowserProduct>,
    configured: Option<BrowserProduct>,
    automation_default: Option<BrowserProduct>,
) -> Result<SelectedProduct, BrowserError> {
    if let Some(product) = explicit {
        return Ok(SelectedProduct {
            product,
            source: ProductSource::Explicit,
        });
    }
    if let Some(product) = configured {
        return Ok(SelectedProduct {
            product,
            source: ProductSource::Configured,
        });
    }
    if let Some(product) = automation_default {
        return Ok(SelectedProduct {
            product,
            source: ProductSource::AutomationDefault,
        });
    }
    Err(BrowserError::Unavailable(
        "no browser selected: no supported browser candidate is available; install Chrome, Edge or Chromium, or configure a supported browser".into(),
    ))
}

fn product_rank(product: BrowserProduct) -> u8 {
    match product {
        BrowserProduct::Chrome => 0,
        BrowserProduct::Edge => 1,
        BrowserProduct::Chromium => 2,
        BrowserProduct::Safari => 3,
    }
}

fn origin_rank(origin: CandidateOrigin) -> u8 {
    match origin {
        CandidateOrigin::SystemApplication | CandidateOrigin::StandardInstall => 0,
        CandidateOrigin::LaunchServices => 1,
        CandidateOrigin::Registry | CandidateOrigin::AppPath => 2,
        CandidateOrigin::DesktopEntry => 3,
        CandidateOrigin::UserApplication => 4,
        CandidateOrigin::Flatpak | CandidateOrigin::Snap => 5,
        CandidateOrigin::Manual => 6,
        CandidateOrigin::Path => 7,
    }
}

fn channel_rank(channel: &str) -> u8 {
    match channel {
        "stable" => 0,
        "beta" | "dev" => 1,
        "canary" => 2,
        "for-testing" => 3,
        _ => 4,
    }
}

impl DiscoveredBrowser {
    fn candidate_rank(&self) -> (u8, u8, u8, String) {
        (
            origin_rank(self.origin),
            channel_rank(&self.channel),
            if self.auto_eligible { 0 } else { 1 },
            self.id.clone(),
        )
    }
}

impl DiscoveryReport {
    fn best_for_product(&self, product: BrowserProduct) -> Option<&DiscoveredBrowser> {
        let mut list: Vec<&DiscoveredBrowser> = self
            .browsers
            .iter()
            .filter(|b| {
                b.status == CandidateStatus::Candidate
                    && b.product == Some(product)
                    && b.launcher.is_some()
            })
            .collect();
        list.sort_by_key(|b| b.candidate_rank());
        list.into_iter().next()
    }

    fn candidate_from(b: &DiscoveredBrowser) -> Option<BrowserCandidate> {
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

    /// A supported, statically valid candidate for an explicit/configured
    /// product target. PATH candidates remain usable when a user or model
    /// names the product, but are never used as an automatic default.
    pub fn select_candidate(
        &self,
        product: BrowserProduct,
    ) -> Result<BrowserCandidate, BrowserError> {
        if let Some(b) = self.best_for_product(product) {
            return Self::candidate_from(b)
                .ok_or_else(|| BrowserError::Unavailable("candidate has no launcher".into()));
        }
        let invalid: Vec<&DiscoveredBrowser> = self
            .browsers
            .iter()
            .filter(|b| b.product == Some(product) && b.status == CandidateStatus::Invalid)
            .collect();
        let reason = if let Some(first) = invalid.first() {
            format!(
                "no usable executable: {}",
                first
                    .reason
                    .clone()
                    .unwrap_or_else(|| "invalid executable".into())
            )
        } else if self.browsers.iter().any(|b| b.product == Some(product)) {
            "no usable executable candidate".into()
        } else {
            "not installed on this machine".into()
        };
        Err(BrowserError::Unavailable(reason))
    }

    /// Resolve a host-provided stable candidate id (or an alias registered by
    /// the resolver). Never accepts a filesystem path or command.
    pub fn select_candidate_id(&self, id: &str) -> Result<BrowserCandidate, BrowserError> {
        let direct = self.browsers.iter().find(|b| b.id == id);
        let alias_target = self
            .manual_aliases
            .iter()
            .find(|(alias, _)| alias == id)
            .and_then(|(_, target)| self.browsers.iter().find(|b| &b.id == target));
        let (b, requested_id) = match (direct, alias_target) {
            (Some(b), _) => (b, id),
            (None, Some(b)) => (b, id),
            (None, None) => {
                return Err(BrowserError::Unavailable(format!(
                    "no browser candidate with id `{id}` is available; candidates: {}",
                    self.candidates_summary()
                )));
            }
        };
        if b.status == CandidateStatus::Candidate {
            let mut candidate = Self::candidate_from(b).ok_or_else(|| {
                BrowserError::Unavailable(format!(
                    "candidate `{requested_id}` ({}) has no executable launcher",
                    b.display_name
                ))
            })?;
            candidate.id = requested_id.to_string();
            return Ok(candidate);
        }
        Err(BrowserError::Unavailable(format!(
            "candidate `{requested_id}` ({}) is not usable: {}",
            b.display_name,
            b.reason
                .clone()
                .unwrap_or_else(|| b.status.as_str().to_string())
        )))
    }

    /// Find a discovered browser by its stable id (including manual aliases
    /// for lookups only; selection still goes through `select_candidate_id`).
    pub fn find(&self, id: &str) -> Option<&DiscoveredBrowser> {
        if let Some(b) = self.browsers.iter().find(|b| b.id == id) {
            return Some(b);
        }
        self.manual_aliases
            .iter()
            .find(|(alias, _)| alias == id)
            .and_then(|(_, target)| self.browsers.iter().find(|b| &b.id == target))
    }

    /// Qualified OS default first (any auto-eligible non-Safari supported
    /// candidate), then the legacy Chrome -> Edge -> Chromium order, then any
    /// other auto-eligible generic Chromium candidate in deterministic order.
    pub fn automation_default(&self) -> Option<BrowserCandidate> {
        if self.default_browser.is_some()
            && let Some(b) = self.browsers.iter().find(|b| {
                b.is_os_default
                    && b.status == CandidateStatus::Candidate
                    && b.auto_eligible
                    && b.product != Some(BrowserProduct::Safari)
                    && b.launcher.is_some()
            })
        {
            return Self::candidate_from(b);
        }
        for product in [
            BrowserProduct::Chrome,
            BrowserProduct::Edge,
            BrowserProduct::Chromium,
        ] {
            let mut list: Vec<&DiscoveredBrowser> = self
                .browsers
                .iter()
                .filter(|b| {
                    b.status == CandidateStatus::Candidate
                        && b.product == Some(product)
                        && b.auto_eligible
                        && b.launcher.is_some()
                })
                .collect();
            list.sort_by_key(|b| b.candidate_rank());
            if let Some(b) = list.into_iter().next() {
                return Self::candidate_from(b);
            }
        }
        let mut generic: Vec<&DiscoveredBrowser> = self
            .browsers
            .iter()
            .filter(|b| {
                b.status == CandidateStatus::Candidate
                    && b.product.is_none()
                    && b.protocol_hint == ProtocolHint::Cdp
                    && b.auto_eligible
                    && b.launcher.is_some()
            })
            .collect();
        generic.sort_by_key(|b| b.candidate_rank());
        generic.into_iter().next().and_then(Self::candidate_from)
    }

    /// Whether any explicit/configured native browser call has a valid target.
    pub fn has_supported_candidate(&self) -> bool {
        self.browsers
            .iter()
            .any(|b| b.status == CandidateStatus::Candidate && b.launcher.is_some())
    }

    /// Candidate choices for structured errors/details, without leaking
    /// private paths. Product candidates come first, then open candidates with
    /// their stable ids so the model can select one without guessing paths.
    pub fn candidates_summary(&self) -> String {
        let mut supported: Vec<String> = Vec::new();
        for product in BrowserProduct::ALL {
            let Some(b) = self.best_for_product(product) else {
                continue;
            };
            let caveat = if product == BrowserProduct::Safari {
                ", requires Remote Automation"
            } else {
                ""
            };
            supported.push(format!(
                "{} ({}{caveat}, id {})",
                product.as_str(),
                b.display_name,
                b.id
            ));
        }
        for b in &self.browsers {
            if b.status != CandidateStatus::Candidate || b.product.is_some() {
                continue;
            }
            let item = format!(
                "{} (id {}, protocol {})",
                b.display_name,
                b.id,
                b.protocol_hint.as_str()
            );
            if !supported.contains(&item) {
                supported.push(item);
            }
        }
        let mut other: Vec<String> = Vec::new();
        for b in &self.browsers {
            if b.status == CandidateStatus::Candidate {
                continue;
            }
            let state = match b.status {
                CandidateStatus::Candidate => "candidate",
                CandidateStatus::Invalid => "invalid",
                CandidateStatus::Unsupported => "unsupported",
            };
            let reason = b
                .reason
                .as_deref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default();
            let item = format!("{} [{state}{reason}]", b.display_name);
            if !other.contains(&item) {
                other.push(item);
            }
        }
        let mut parts = Vec::new();
        if !supported.is_empty() {
            parts.push(format!("supported: {}", supported.join(", ")));
        }
        if !other.is_empty() {
            parts.push(format!("discovered: {}", other.join(", ")));
        }
        if parts.is_empty() {
            "no native browser candidates discovered".into()
        } else {
            parts.join("; ")
        }
    }

    /// A host-facing explanation when the browser capability is unavailable.
    pub fn unavailable_detail(&self) -> String {
        format!(
            "no drivable native browser candidate ({})",
            self.candidates_summary()
        )
    }
}

/// Build the current discovery report from the frozen environment and native
/// OS metadata (read-only; never executes a candidate).
pub fn discover_all(env: &EnvSnapshot) -> DiscoveryReport {
    let input = system_discovery_input(env);
    discover_from_input(env, &input)
}

/// Build the current discovery report including explicit manual browsers.
pub fn discover_all_with_custom(env: &EnvSnapshot, custom: &[CustomBrowser]) -> DiscoveryReport {
    let input = system_discovery_input(env);
    discover_from_input_with_custom(env, &input, custom)
}

/// Deterministic discovery with manual browsers merged through the same
/// candidate model (no second registry).
pub fn discover_from_input_with_custom(
    env: &EnvSnapshot,
    input: &DiscoveryInput,
    custom: &[CustomBrowser],
) -> DiscoveryReport {
    merge_custom_browsers(discover_from_input(env, input), custom)
}

/// Merge manual browser definitions into an existing discovery report using
/// the same candidate model and deduplication rules.
pub fn merge_custom_browsers(
    mut report: DiscoveryReport,
    custom: &[CustomBrowser],
) -> DiscoveryReport {
    for entry in custom {
        add_manual_candidate(&mut report, entry);
    }
    if !custom.is_empty() {
        report
            .browsers
            .sort_by_key(|b| (b.product.map(product_rank).unwrap_or(9), b.candidate_rank()));
    }
    report
}

fn add_manual_candidate(report: &mut DiscoveryReport, entry: &CustomBrowser) {
    let canonical_exe =
        std::fs::canonicalize(&entry.executable).unwrap_or_else(|_| entry.executable.clone());
    if let Some(existing) = report.browsers.iter().find(|b| {
        b.status == CandidateStatus::Candidate
            && b.launcher.is_some()
            && b.executable
                .as_ref()
                .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
                .is_some_and(|p| p == canonical_exe)
    }) {
        if existing.id != entry.id
            && !report
                .manual_aliases
                .iter()
                .any(|(alias, _)| alias == &entry.id)
        {
            report
                .manual_aliases
                .push((entry.id.clone(), existing.id.clone()));
        }
        return;
    }
    if let Some(_existing) = report.browsers.iter().find(|b| b.id == entry.id) {
        // Duplicate id with a different executable is a configuration error,
        // not a second candidate silently replacing the first.
        return;
    }
    let preset = entry
        .application_path
        .as_deref()
        .and_then(preset_by_app_path)
        .or_else(|| {
            entry
                .executable
                .file_name()
                .and_then(|n| preset_by_exec(&n.to_string_lossy()))
        });
    let protocol_hint = preset.map(|p| p.protocol).unwrap_or_else(|| {
        if chromium_engine_files(&entry.executable) {
            ProtocolHint::Cdp
        } else {
            ProtocolHint::Unknown
        }
    });
    let product = preset.and_then(|p| p.product);
    let path_error = validate_executable(&entry.executable).err();
    let status = if path_error.is_some() {
        CandidateStatus::Invalid
    } else {
        CandidateStatus::Candidate
    };
    let launcher = if status != CandidateStatus::Candidate {
        None
    } else if product == Some(BrowserProduct::Safari) {
        #[cfg(target_os = "macos")]
        {
            let driver = Path::new("/usr/bin/safaridriver");
            validate_executable(driver)
                .ok()
                .map(|()| Launcher::WebDriver {
                    driver: driver.to_path_buf(),
                })
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    } else {
        Some(Launcher::Cdp {
            executable: entry.executable.clone(),
        })
    };
    let signature_path = entry
        .application_path
        .as_ref()
        .filter(|p| p.exists())
        .unwrap_or(&entry.executable);
    let signature = crate::platform::evaluate_signature(signature_path);
    let identity = IdentityTrust {
        signature: signature.state,
        publisher: signature.publisher.clone(),
        identifier: signature.identifier.clone(),
        bundle_id: None,
        source: CandidateOrigin::Manual.as_str().to_string(),
        auto_trusted: false,
        reason: Some("manual browser is user-configured, not auto-selected".into()),
    };
    let version: Option<String> = None;
    let fingerprint = fingerprint(
        Some(&entry.executable),
        entry.application_path.as_deref(),
        version.as_deref(),
        &signature,
    );
    report.browsers.push(DiscoveredBrowser {
        id: entry.id.clone(),
        product,
        display_name: entry.name.clone(),
        channel: "manual".into(),
        version,
        executable: Some(entry.executable.clone()),
        application_path: entry.application_path.clone(),
        launcher,
        origin: CandidateOrigin::Manual,
        protocol_hint,
        trust: CandidateTrust::Unverified,
        status,
        reason: path_error,
        is_os_default: false,
        auto_eligible: false,
        identity_fingerprint: fingerprint,
        identity,
    });
}

/// Deterministic discovery from an explicit OS metadata input plus the frozen
/// `PATH`. Used by deterministic tests, hosts and the native platform readers.
pub fn discover_from_input(env: &EnvSnapshot, input: &DiscoveryInput) -> DiscoveryReport {
    let mut browsers: Vec<DiscoveredBrowser> = Vec::new();
    for app in &input.applications {
        if let Some(browser) = classify_application(app, input) {
            browsers.push(browser);
        }
    }
    add_path_candidates(env, &mut browsers);
    dedup_browsers(&mut browsers);
    browsers.sort_by_key(|b| (b.product.map(product_rank).unwrap_or(9), b.candidate_rank()));
    let default_browser = input
        .default_browser_bundle
        .clone()
        .or_else(|| input.default_desktop_id.clone());
    DiscoveryReport {
        browsers,
        default_browser,
        manual_aliases: Vec::new(),
    }
}

fn mark_os_default(app: &OsApplication, input: &DiscoveryInput) -> bool {
    if let Some(default) = &input.default_browser_bundle
        && app
            .bundle_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(default))
    {
        return true;
    }
    if let Some(default) = &input.default_desktop_id
        && app
            .desktop_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(default))
    {
        return true;
    }
    false
}

fn classify_application(app: &OsApplication, input: &DiscoveryInput) -> Option<DiscoveredBrowser> {
    if is_non_browser(app) {
        return None;
    }
    // A bundle identifier is a strong identity claim on macOS: when it is
    // present and unknown, never fall back to a matching display name or path.
    let preset = app
        .bundle_id
        .as_deref()
        .and_then(preset_by_bundle)
        .or_else(|| app.desktop_id.as_deref().and_then(preset_by_desktop))
        .or_else(|| {
            if app.bundle_id.is_some() {
                return None;
            }
            app.application_path
                .as_deref()
                .and_then(preset_by_app_path)
                .or_else(|| {
                    app.executable
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .and_then(|n| preset_by_exec(&n.to_string_lossy()))
                })
        });
    let preset: Option<&Preset> = match preset {
        Some(p) => Some(p),
        None => {
            let looks_browser = has_http_schemes(app)
                && (looks_like_browser_name(app) || app.framework_hint.is_some());
            if !looks_browser {
                return None;
            }
            None
        }
    };
    let app_path = app.application_path.clone();
    let name = match preset {
        Some(p) => p.display.to_string(),
        None => app.display_name.clone(),
    };
    let channel = preset
        .map(|p| p.channel.to_string())
        .unwrap_or_else(|| "unknown".into());
    let framework_chromium = app
        .framework_hint
        .as_deref()
        .is_some_and(|hint| hint.to_ascii_lowercase().contains("chrom"))
        || app.executable.as_deref().is_some_and(chromium_engine_files);
    let protocol_hint = match preset {
        Some(p) => p.protocol,
        None => {
            if framework_chromium {
                ProtocolHint::Cdp
            } else {
                ProtocolHint::Unknown
            }
        }
    };
    let product = preset.and_then(|p| p.product);
    #[cfg(target_os = "macos")]
    let mut executable = app.executable.clone();
    #[cfg(not(target_os = "macos"))]
    let executable = app.executable.clone();
    // Safari's automation launcher is the system driver, not Safari's bundle
    // executable; the app still has to exist.
    let launcher_error = if product == Some(BrowserProduct::Safari) {
        #[cfg(target_os = "macos")]
        {
            let driver = Path::new("/usr/bin/safaridriver");
            if !path_exists(driver) {
                Some("safaridriver is not installed".to_string())
            } else {
                match validate_executable(driver) {
                    Ok(()) => {
                        executable = Some(driver.to_path_buf());
                        None
                    }
                    Err(reason) => Some(reason),
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Some("Safari automation is available only on macOS".to_string())
        }
    } else {
        None
    };
    let path_error = if let Some(reason) = app.launch_block.clone() {
        Some(reason)
    } else if let Some(err) = launcher_error {
        Some(err)
    } else {
        match &executable {
            None => Some("no executable path in application metadata".to_string()),
            Some(path) => validate_executable(path).err(),
        }
    };
    let id_path = app_path
        .as_ref()
        .or(executable.as_ref())
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.clone());
    let id_base = preset.map(|p| p.id).unwrap_or("unknown");
    let id = format!("{id_base}:{}", short_hash(&id_path));
    let is_os_default = mark_os_default(app, input);
    let supported_reason = preset.and_then(|p| p.supported_reason);
    let in_trusted_source = matches!(
        app.origin,
        CandidateOrigin::LaunchServices
            | CandidateOrigin::SystemApplication
            | CandidateOrigin::UserApplication
            | CandidateOrigin::StandardInstall
            | CandidateOrigin::Registry
            | CandidateOrigin::AppPath
    ) || (matches!(app.origin, CandidateOrigin::DesktopEntry)
        && app.trust != CandidateTrust::Unverified);
    let executable_path = executable.clone();
    let mut status = CandidateStatus::Candidate;
    let mut reason = None;
    let mut launcher = None;
    if let Some(blocked) = app.launch_block.clone() {
        status = CandidateStatus::Unsupported;
        reason = Some(blocked);
    } else if let Some(reason_text) = path_error {
        status = CandidateStatus::Invalid;
        reason = Some(reason_text);
    } else if let Some(unsupported) = supported_reason {
        status = CandidateStatus::Unsupported;
        reason = Some(unsupported.to_string());
    } else if product == Some(BrowserProduct::Safari) {
        launcher = executable_path.as_ref().map(|driver| Launcher::WebDriver {
            driver: driver.clone(),
        });
    } else if product.is_some() {
        launcher = executable_path.as_ref().map(|exe| Launcher::Cdp {
            executable: exe.clone(),
        });
    } else if protocol_hint == ProtocolHint::Cdp {
        // Open candidate: a Chromium-family program not tied to an enumerated
        // BrowserProduct. Its protocol is still only a hint; a real on-demand
        // verification confirms the CDP contract before use.
        launcher = executable_path.as_ref().map(|exe| Launcher::Cdp {
            executable: exe.clone(),
        });
    } else {
        status = CandidateStatus::Unsupported;
        reason = Some("unknown browser candidate; native protocol is not confirmed".into());
    }
    let trust = app.trust;
    let identity = evaluate_identity(
        app,
        preset,
        product,
        &trust,
        status == CandidateStatus::Candidate && launcher.is_some(),
        in_trusted_source,
    );
    let auto_eligible = status == CandidateStatus::Candidate
        && launcher.is_some()
        && product != Some(BrowserProduct::Safari)
        && matches!(
            trust,
            CandidateTrust::Registered | CandidateTrust::StandardInstall
        )
        && in_trusted_source
        && identity.auto_trusted;
    let fingerprint = fingerprint(
        executable_path.as_deref(),
        app_path.as_deref(),
        app.version.as_deref(),
        &app.signature,
    );
    Some(DiscoveredBrowser {
        id,
        product,
        display_name: name,
        channel,
        version: app.version.clone(),
        executable: executable_path,
        application_path: app_path,
        launcher,
        origin: app.origin,
        protocol_hint,
        trust,
        status,
        reason,
        is_os_default,
        auto_eligible,
        identity_fingerprint: fingerprint,
        identity,
    })
}

/// Identity trust for automatic eligibility. This is never authorization:
/// explicit/config selection and the Permission Mode still decide execution.
fn evaluate_identity(
    app: &OsApplication,
    preset: Option<&Preset>,
    product: Option<BrowserProduct>,
    trust: &CandidateTrust,
    statically_usable: bool,
    in_trusted_source: bool,
) -> IdentityTrust {
    let signature = &app.signature;
    let mut auto_trusted = statically_usable
        && matches!(
            trust,
            CandidateTrust::Registered | CandidateTrust::StandardInstall
        )
        && in_trusted_source
        && product != Some(BrowserProduct::Safari);
    let mut reason: Option<String> = None;
    let mut deny = |why: String| {
        auto_trusted = false;
        if reason.is_none() {
            reason = Some(why);
        }
    };
    if !statically_usable {
        deny("candidate is not statically usable".into());
    } else if !matches!(
        trust,
        CandidateTrust::Registered | CandidateTrust::StandardInstall
    ) || !in_trusted_source
    {
        deny("source is not trusted for automatic selection".into());
    } else if let Some(product) = product.filter(|p| *p != BrowserProduct::Safari) {
        match signature.state {
            SignatureState::Invalid => deny("code signature is invalid".into()),
            SignatureState::Unsigned => deny("application is unsigned".into()),
            SignatureState::AdHoc => {
                let allows_adhoc = preset
                    .is_some_and(|p| p.channel == "for-testing" || matches!(p.id, "chromium"));
                if !allows_adhoc {
                    deny("ad-hoc signature is not accepted for this product".into());
                }
            }
            SignatureState::Valid => {
                let expected_teams = preset.map(|p| p.team_ids).unwrap_or(&[]);
                if !expected_teams.is_empty() {
                    let matches_team = signature
                        .publisher
                        .as_deref()
                        .is_some_and(|team| expected_teams.contains(&team));
                    if !matches_team {
                        deny("signer does not match the known publisher".into());
                    }
                }
            }
            // Deterministic metadata inputs may carry no signature fact.
            SignatureState::Unknown => {}
        }
        let _ = product;
    } else {
        // Unenumerated Chromium candidates are auto-selectable only with a
        // real, valid publisher signature; a hint from a framework name or
        // display text is not trust.
        if !matches!(signature.state, SignatureState::Valid) {
            deny(match signature.state {
                SignatureState::AdHoc => "unverified browser has an ad-hoc signature".into(),
                SignatureState::Unsigned => "unverified browser is unsigned".into(),
                SignatureState::Invalid => "unverified browser has an invalid signature".into(),
                SignatureState::Unknown => "browser identity was not verified".into(),
                SignatureState::Valid => unreachable!(),
            });
        }
    }
    IdentityTrust {
        signature: signature.state,
        publisher: signature.publisher.clone(),
        identifier: signature.identifier.clone(),
        bundle_id: app.bundle_id.clone(),
        source: app.origin.as_str().to_string(),
        auto_trusted,
        reason,
    }
}

fn add_path_candidates(env: &EnvSnapshot, browsers: &mut Vec<DiscoveredBrowser>) {
    let mut invalid_seen: Vec<PathBuf> = Vec::new();
    for product in [
        BrowserProduct::Chrome,
        BrowserProduct::Edge,
        BrowserProduct::Chromium,
    ] {
        for name in chromium_path_names(product) {
            match which_candidate(env, name) {
                Ok(executable) => {
                    let canonical =
                        std::fs::canonicalize(&executable).unwrap_or(executable.clone());
                    if browsers.iter().any(|b| {
                        b.executable
                            .as_ref()
                            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
                            .as_ref()
                            == Some(&canonical)
                    }) {
                        continue;
                    }
                    let display = PRESETS
                        .iter()
                        .find(|p| p.id == preset_id_for_product(product))
                        .map(|p| p.display)
                        .unwrap_or(product.as_str())
                        .to_string();
                    let path_str = canonical.to_string_lossy().into_owned();
                    browsers.push(DiscoveredBrowser {
                        id: format!("path-{}-{}", product.as_str(), short_hash(&path_str)),
                        product: Some(product),
                        display_name: display,
                        channel: "path".into(),
                        version: None,
                        executable: Some(executable.clone()),
                        application_path: None,
                        launcher: Some(Launcher::Cdp {
                            executable: executable.clone(),
                        }),
                        origin: CandidateOrigin::Path,
                        protocol_hint: ProtocolHint::Cdp,
                        trust: CandidateTrust::Unverified,
                        status: CandidateStatus::Candidate,
                        reason: None,
                        is_os_default: false,
                        auto_eligible: false,
                        identity_fingerprint: fingerprint(
                            Some(&executable),
                            None,
                            None,
                            &SignatureInfo::default(),
                        ),
                        identity: IdentityTrust {
                            signature: SignatureState::Unknown,
                            publisher: None,
                            identifier: None,
                            bundle_id: None,
                            source: "path".to_string(),
                            auto_trusted: false,
                            reason: Some("source is not trusted for automatic selection".into()),
                        },
                    });
                }
                Err(Some((path, reason))) => {
                    if invalid_seen.contains(&path) {
                        continue;
                    }
                    invalid_seen.push(path.clone());
                    let display = PRESETS
                        .iter()
                        .find(|p| p.id == preset_id_for_product(product))
                        .map(|p| p.display)
                        .unwrap_or(product.as_str())
                        .to_string();
                    let path_str = path.to_string_lossy().into_owned();
                    browsers.push(DiscoveredBrowser {
                        id: format!("path-{}-{}", product.as_str(), short_hash(&path_str)),
                        product: Some(product),
                        display_name: display,
                        channel: "path".into(),
                        version: None,
                        executable: Some(path),
                        application_path: None,
                        launcher: None,
                        origin: CandidateOrigin::Path,
                        protocol_hint: ProtocolHint::Cdp,
                        trust: CandidateTrust::Unverified,
                        status: CandidateStatus::Invalid,
                        reason: Some(reason),
                        is_os_default: false,
                        auto_eligible: false,
                        identity_fingerprint: fingerprint(
                            None,
                            None,
                            None,
                            &SignatureInfo::default(),
                        ),
                        identity: IdentityTrust {
                            signature: SignatureState::Unknown,
                            publisher: None,
                            identifier: None,
                            bundle_id: None,
                            source: "path".to_string(),
                            auto_trusted: false,
                            reason: Some("source is not trusted for automatic selection".into()),
                        },
                    });
                }
                Err(None) => {}
            }
        }
    }
}

fn preset_id_for_product(product: BrowserProduct) -> &'static str {
    match product {
        BrowserProduct::Chrome => "chrome",
        BrowserProduct::Edge => "edge",
        BrowserProduct::Chromium => "chromium",
        BrowserProduct::Safari => "safari",
    }
}

fn dedup_browsers(browsers: &mut Vec<DiscoveredBrowser>) {
    let mut best: HashMap<String, usize> = HashMap::new();
    let mut keep: Vec<bool> = vec![true; browsers.len()];
    for (idx, browser) in browsers.iter().enumerate() {
        let key = browser
            .executable
            .as_ref()
            .or(browser.application_path.as_ref())
            .map(|p| {
                std::fs::canonicalize(p)
                    .unwrap_or_else(|_| p.clone())
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| browser.id.clone());
        let rank = (
            browser.trust.rank(),
            origin_rank(browser.origin),
            browser.product.map(product_rank).unwrap_or(9),
            browser.id.clone(),
        );
        if let Some(&prev) = best.get(&key) {
            let prev_rank = (
                browsers[prev].trust.rank(),
                origin_rank(browsers[prev].origin),
                browsers[prev].product.map(product_rank).unwrap_or(9),
                browsers[prev].id.clone(),
            );
            if rank < prev_rank {
                keep[prev] = false;
                best.insert(key, idx);
            } else {
                keep[idx] = false;
            }
        } else {
            best.insert(key, idx);
        }
    }
    let mut iter = keep.into_iter();
    browsers.retain(|_| iter.next().unwrap_or(true));
}

/// Static discovery for a supported product using system OS metadata + PATH.
pub fn discovery(env: &EnvSnapshot, product: BrowserProduct) -> BrowserDiscovery {
    discovery_in(&discover_all(env), env, product)
}

/// Static discovery for a product against an explicit report (test/host seam).
pub fn discovery_in(
    report: &DiscoveryReport,
    _env: &EnvSnapshot,
    product: BrowserProduct,
) -> BrowserDiscovery {
    match report.select_candidate(product) {
        Ok(candidate) => BrowserDiscovery::Candidate(Box::new(candidate)),
        Err(BrowserError::Unavailable(reason)) => {
            let invalid = report
                .browsers
                .iter()
                .find(|b| b.product == Some(product) && b.status == CandidateStatus::Invalid);
            match invalid {
                Some(b) => BrowserDiscovery::Invalid {
                    product,
                    path: b
                        .executable
                        .clone()
                        .or(b.application_path.clone())
                        .unwrap_or_default(),
                    reason,
                },
                None => BrowserDiscovery::NotInstalled { product },
            }
        }
        Err(other) => BrowserDiscovery::Invalid {
            product,
            path: PathBuf::new(),
            reason: other.to_string(),
        },
    }
}

/// Static candidate lookup for `product` (compat surface).
pub fn availability(env: &EnvSnapshot, product: BrowserProduct) -> Result<Launcher, BrowserError> {
    match discovery(env, product) {
        BrowserDiscovery::Candidate(candidate) => Ok(candidate.launcher.clone()),
        BrowserDiscovery::Invalid { reason, .. } => Err(BrowserError::Unavailable(format!(
            "{product} has no usable executable: {reason}"
        ))),
        BrowserDiscovery::NotInstalled { .. } => Err(BrowserError::Unavailable(format!(
            "{product} is not installed on this machine"
        ))),
    }
}

/// Host's unconfigured automation product using real OS discovery + PATH.
pub fn automation_default_product(env: &EnvSnapshot) -> Option<BrowserProduct> {
    discover_all(env)
        .automation_default()
        .and_then(|c| c.product)
}

/// Host's unconfigured automation product against an explicit input.
pub fn automation_default_from_input(
    env: &EnvSnapshot,
    input: &DiscoveryInput,
) -> Option<BrowserProduct> {
    discover_from_input(env, input)
        .automation_default()
        .and_then(|c| c.product)
}

/// PATH names, per product. Linux installs are usually only on PATH.
fn chromium_path_names(product: BrowserProduct) -> &'static [&'static str] {
    match product {
        BrowserProduct::Chrome => &["google-chrome", "google-chrome-stable", "chrome"],
        BrowserProduct::Edge => &["microsoft-edge", "microsoft-edge-stable", "msedge"],
        BrowserProduct::Chromium => &["chromium", "chromium-browser"],
        BrowserProduct::Safari => &[],
    }
}

/// Recompute the identity fingerprint of a resolved candidate from current
/// filesystem metadata (and the platform signature when requested). Used to
/// detect a replaced/upgraded executable before launch and cache reuse.
pub(crate) fn fingerprint_now(
    candidate: &BrowserCandidate,
    evaluate_platform_signature: bool,
) -> String {
    let executable_path = match &candidate.launcher {
        Launcher::Cdp { executable } => executable,
        Launcher::WebDriver { driver } => driver,
    };
    let signature = if evaluate_platform_signature {
        let target = candidate
            .application_path
            .as_deref()
            .filter(|p| p.exists())
            .unwrap_or(executable_path);
        crate::platform::evaluate_signature(target)
    } else {
        SignatureInfo {
            state: candidate.identity.signature,
            identifier: candidate.identity.identifier.clone(),
            publisher: candidate.identity.publisher.clone(),
        }
    };
    fingerprint(
        Some(executable_path),
        candidate.application_path.as_deref(),
        candidate.version.as_deref(),
        &signature,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn temp_env(name: &str) -> (PathBuf, EnvSnapshot) {
        let root = std::env::temp_dir().join(format!(
            "leveler-browser-discover-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let env = EnvSnapshot::new(
            [
                (OsString::from("PATH"), root.as_os_str().to_os_string()),
                (OsString::from("HOME"), root.as_os_str().to_os_string()),
            ],
            root.clone(),
            root.clone(),
        );
        (root, env)
    }

    fn write_script(path: &Path, body: &str, mode: u32) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        #[cfg(not(unix))]
        let _ = mode;
    }

    fn raw_app(
        bundle: Option<&str>,
        display: &str,
        exe: &Path,
        origin: CandidateOrigin,
        trust: CandidateTrust,
    ) -> OsApplication {
        OsApplication {
            bundle_id: bundle.map(str::to_string),
            desktop_id: None,
            display_name: display.into(),
            executable: Some(exe.to_path_buf()),
            application_path: None,
            version: Some("1.0".into()),
            url_schemes: vec!["http".into(), "https".into()],
            framework_hint: None,
            origin,
            trust,
            launch_block: None,
            signature: SignatureInfo::default(),
        }
    }

    #[test]
    fn configured_product_is_used() {
        let s = select_product(None, Some(BrowserProduct::Safari), None).unwrap();
        assert_eq!(s.product, BrowserProduct::Safari);
        assert_eq!(s.source, ProductSource::Configured);
    }

    #[test]
    fn os_registered_known_browser_is_discovered_and_auto_selectable() {
        let (root, env) = temp_env("os-known");
        let exe = root
            .join("Apps/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![raw_app(
                Some("com.google.chrome.for.testing"),
                "Google Chrome for Testing",
                &exe,
                CandidateOrigin::LaunchServices,
                CandidateTrust::Registered,
            )],
            default_browser_bundle: Some("com.google.chrome.for.testing".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        let b = report
            .browsers
            .iter()
            .find(|b| b.status == CandidateStatus::Candidate)
            .unwrap();
        assert_eq!(b.product, Some(BrowserProduct::Chrome));
        assert_eq!(b.channel, "for-testing");
        assert!(b.auto_eligible);
        let selected = report.automation_default().unwrap();
        assert_eq!(selected.product, Some(BrowserProduct::Chrome));
        assert!(selected.display_name.contains("for Testing"));
    }

    #[test]
    fn duplicate_sources_for_one_executable_are_deduplicated() {
        let (root, env) = temp_env("dedup");
        let exe = root.join("Apps/Google Chrome.app/Contents/MacOS/Google Chrome");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![
                raw_app(
                    Some("com.google.Chrome"),
                    "Google Chrome",
                    &exe,
                    CandidateOrigin::SystemApplication,
                    CandidateTrust::StandardInstall,
                ),
                raw_app(
                    Some("com.google.Chrome"),
                    "Google Chrome",
                    &exe,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                ),
            ],
            default_browser_bundle: None,
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert_eq!(report.browsers.len(), 1, "{:?}", report.browsers);
    }

    #[test]
    fn different_install_paths_and_channels_are_not_merged() {
        let (root, env) = temp_env("channels");
        let stable = root.join("stable/Google Chrome.app/Contents/MacOS/Google Chrome");
        let cft =
            root.join("cft/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
        write_script(&stable, "#!/bin/sh\nexit 0\n", 0o755);
        write_script(&cft, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![
                raw_app(
                    Some("com.google.Chrome"),
                    "Google Chrome",
                    &stable,
                    CandidateOrigin::SystemApplication,
                    CandidateTrust::StandardInstall,
                ),
                raw_app(
                    Some("com.google.chrome.for.testing"),
                    "Chrome for Testing",
                    &cft,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                ),
            ],
            default_browser_bundle: None,
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert_eq!(report.browsers.len(), 2);
        assert_ne!(report.browsers[0].id, report.browsers[1].id);
        let selected = report.automation_default().unwrap();
        assert!(
            selected.display_name.contains("Chrome") && !selected.display_name.contains("Testing")
        );
    }

    #[test]
    fn non_browser_http_handler_is_filtered() {
        let (root, env) = temp_env("filter");
        let iterm = root.join("Apps/iTerm.app/Contents/MacOS/iTerm2");
        write_script(&iterm, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![OsApplication {
                application_path: Some(root.join("Apps/iTerm.app")),
                ..raw_app(
                    Some("com.googlecode.iterm2"),
                    "iTerm2",
                    &iterm,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                )
            }],
            default_browser_bundle: Some("com.googlecode.iterm2".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert!(report.browsers.is_empty(), "{:?}", report.browsers);
        assert!(report.automation_default().is_none());
    }

    #[test]
    fn unsupported_browser_is_discovered_but_never_auto_selected() {
        let (root, env) = temp_env("unsupported");
        let exe = root.join("Firefox.app/Contents/MacOS/firefox");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![raw_app(
                Some("org.mozilla.firefoxdeveloperedition"),
                "Firefox Developer Edition",
                &exe,
                CandidateOrigin::LaunchServices,
                CandidateTrust::Registered,
            )],
            default_browser_bundle: Some("org.mozilla.firefoxdeveloperedition".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        let b = &report.browsers[0];
        assert_eq!(b.status, CandidateStatus::Unsupported);
        assert_eq!(b.product, None);
        assert_eq!(b.protocol_hint, ProtocolHint::Unknown);
        assert!(!b.auto_eligible);
        assert!(report.automation_default().is_none());
    }

    #[test]
    fn unknown_browser_handler_is_visible_but_not_auto_executed() {
        let (root, env) = temp_env("unknown");
        let exe = root.join("Helium.app/Contents/MacOS/Helium");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![OsApplication {
                application_path: Some(root.join("Helium.app")),
                framework_hint: Some("Chromium".into()),
                ..raw_app(
                    Some("net.imput.helium"),
                    "Helium",
                    &exe,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                )
            }],
            default_browser_bundle: None,
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert_eq!(report.browsers.len(), 1);
        let b = &report.browsers[0];
        // R2: an unenumerated Chromium-family handler is an open candidate
        // (protocol hint Cdp), but without a verified publisher signature it
        // is not auto-selected. It stays explicitly selectable by its stable id.
        assert_eq!(b.status, CandidateStatus::Candidate);
        assert_eq!(b.product, None);
        assert_eq!(b.protocol_hint, ProtocolHint::Cdp);
        assert!(!b.auto_eligible);
        assert!(report.automation_default().is_none());
        assert!(report.has_supported_candidate());
        assert!(report.select_candidate_id(&b.id).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn invalid_executable_is_reported_as_unavailable_with_reason() {
        let (root, env) = temp_env("invalid");
        let exe = root.join("Chromium.app/Contents/MacOS/Chromium");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "no exec").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o644)).unwrap();
        let input = DiscoveryInput {
            applications: vec![raw_app(
                Some("org.chromium.Chromium"),
                "Chromium",
                &exe,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            )],
            default_browser_bundle: None,
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert_eq!(report.browsers[0].status, CandidateStatus::Invalid);
        assert!(report.select_candidate(BrowserProduct::Chromium).is_err());
    }

    #[test]
    fn uninstalled_registered_app_is_reported_invalid_not_selected() {
        let (root, env) = temp_env("gone");
        let exe = root.join("Gone/Google Chrome.app/Contents/MacOS/Google Chrome");
        let input = DiscoveryInput {
            applications: vec![raw_app(
                Some("com.google.Chrome"),
                "Google Chrome",
                &exe,
                CandidateOrigin::LaunchServices,
                CandidateTrust::Registered,
            )],
            default_browser_bundle: None,
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert_eq!(report.browsers[0].status, CandidateStatus::Invalid);
        assert!(report.automation_default().is_none());
    }

    #[test]
    fn path_candidate_is_unverified_and_not_auto_default_but_explicit_config_can_use_it() {
        let (root, env) = temp_env("path");
        let bin = root.join("bin");
        write_script(&bin.join("chromium"), "#!/bin/sh\nexit 0\n", 0o755);
        let path_env = EnvSnapshot::new(
            [
                (OsString::from("PATH"), bin.as_os_str().to_os_string()),
                (OsString::from("HOME"), root.as_os_str().to_os_string()),
            ],
            root.clone(),
            root.clone(),
        );
        let input = DiscoveryInput::default();
        let report = discover_from_input(&path_env, &input);
        let b = report
            .browsers
            .iter()
            .find(|b| b.product == Some(BrowserProduct::Chromium))
            .unwrap();
        assert_eq!(b.trust, CandidateTrust::Unverified);
        assert!(!b.auto_eligible);
        assert!(report.automation_default().is_none());
        let selected = report.select_candidate(BrowserProduct::Chromium).unwrap();
        assert_eq!(selected.product, Some(BrowserProduct::Chromium));
        let _ = env;
    }

    #[test]
    fn discovery_never_executes_candidates() {
        let (root, env) = temp_env("no-exec");
        let marker = root.join("executed");
        let exe = root.join("Google Chrome.app/Contents/MacOS/Google Chrome");
        let body = format!("#!/bin/sh\necho ran > '{}'\nexit 0\n", marker.display());
        write_script(&exe, &body, 0o755);
        let input = DiscoveryInput {
            applications: vec![raw_app(
                Some("com.google.Chrome"),
                "Google Chrome",
                &exe,
                CandidateOrigin::LaunchServices,
                CandidateTrust::Registered,
            )],
            default_browser_bundle: Some("com.google.Chrome".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert!(report.automation_default().is_some());
        assert!(!marker.exists(), "discovery executed a candidate");
    }

    #[test]
    fn new_install_and_removal_are_reflected_by_fresh_discovery_and_fingerprint() {
        let (root, env) = temp_env("refresh");
        let bin = root.join("bin");
        let exe = bin.join("chromium");
        let path_env = EnvSnapshot::new(
            [
                (OsString::from("PATH"), bin.as_os_str().to_os_string()),
                (OsString::from("HOME"), root.as_os_str().to_os_string()),
            ],
            root.clone(),
            root.clone(),
        );
        let first = discover_from_input(&path_env, &DiscoveryInput::default());
        assert!(first.browsers.is_empty());
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let second = discover_from_input(&path_env, &DiscoveryInput::default());
        assert!(
            second
                .browsers
                .iter()
                .any(|b| b.product == Some(BrowserProduct::Chromium))
        );
        let old_fp = second.browsers[0].identity_fingerprint.clone();
        // Upgrade/replacement changes metadata and invalidates identity.
        let replacement = bin.join("chromium-new");
        write_script(
            &replacement,
            "#!/bin/sh\n# newer build marker\nexit 0\n",
            0o755,
        );
        std::fs::rename(&replacement, &exe).unwrap();
        let third = discover_from_input(&path_env, &DiscoveryInput::default());
        assert_ne!(old_fp, third.browsers[0].identity_fingerprint);
        std::fs::remove_file(&exe).unwrap();
        let fourth = discover_from_input(&path_env, &DiscoveryInput::default());
        assert!(fourth.browsers.is_empty());
        let _ = env;
    }

    #[test]
    fn localized_display_name_does_not_change_mechanical_identity() {
        let (root, env) = temp_env("locale");
        let exe = root.join("Chrome.app/Contents/MacOS/Google Chrome");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let a = discover_from_input(
            &env,
            &DiscoveryInput {
                applications: vec![raw_app(
                    Some("com.google.Chrome"),
                    "Google Chrome",
                    &exe,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                )],
                default_browser_bundle: None,
                default_desktop_id: None,
            },
        );
        let b = discover_from_input(
            &env,
            &DiscoveryInput {
                applications: vec![raw_app(
                    Some("com.google.Chrome"),
                    "谷歌浏览器",
                    &exe,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                )],
                default_browser_bundle: None,
                default_desktop_id: None,
            },
        );
        assert_eq!(a.browsers[0].id, b.browsers[0].id);
        assert_eq!(a.browsers[0].product, b.browsers[0].product);
        assert_eq!(a.browsers[0].display_name, b.browsers[0].display_name);
    }

    #[test]
    fn missing_configured_product_does_not_silently_use_other_candidate() {
        let (root, env) = temp_env("no-fallback");
        let edge_exe = root.join("Edge/msedge");
        write_script(&edge_exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![raw_app(
                Some("com.microsoft.edgemac"),
                "Microsoft Edge",
                &edge_exe,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            )],
            default_browser_bundle: Some("com.microsoft.edgemac".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert!(report.select_candidate(BrowserProduct::Chrome).is_err());
        assert!(report.select_candidate(BrowserProduct::Edge).is_ok());
        assert!(report.has_supported_candidate());
        assert!(report.candidates_summary().contains("edge"));
    }

    #[test]
    fn os_default_edge_outranks_chrome_only_when_qualified() {
        let (root, env) = temp_env("os-default");
        let chrome_exe = root.join("Chrome/Google Chrome");
        let edge_exe = root.join("Edge/Microsoft Edge");
        write_script(&chrome_exe, "#!/bin/sh\nexit 0\n", 0o755);
        write_script(&edge_exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![
                raw_app(
                    Some("com.google.Chrome"),
                    "Google Chrome",
                    &chrome_exe,
                    CandidateOrigin::SystemApplication,
                    CandidateTrust::StandardInstall,
                ),
                raw_app(
                    Some("com.microsoft.edgemac"),
                    "Microsoft Edge",
                    &edge_exe,
                    CandidateOrigin::SystemApplication,
                    CandidateTrust::StandardInstall,
                ),
            ],
            default_browser_bundle: Some("com.microsoft.edgemac".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        assert_eq!(
            report.automation_default().unwrap().product,
            Some(BrowserProduct::Edge)
        );
    }

    #[test]
    fn safari_os_default_never_becomes_auto_default() {
        let (root, env) = temp_env("safari-default");
        let chrome_exe = root.join("Chrome/Google Chrome");
        write_script(&chrome_exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![
                raw_app(
                    Some("com.google.Chrome"),
                    "Google Chrome",
                    &chrome_exe,
                    CandidateOrigin::SystemApplication,
                    CandidateTrust::StandardInstall,
                ),
                raw_app(
                    Some("com.apple.Safari"),
                    "Safari",
                    Path::new("/usr/bin/safaridriver"),
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                ),
            ],
            default_browser_bundle: Some("com.apple.Safari".into()),
            default_desktop_id: None,
        };
        let report = discover_from_input(&env, &input);
        let auto = report.automation_default().unwrap();
        assert_eq!(auto.product, Some(BrowserProduct::Chrome));
        let safari = report
            .browsers
            .iter()
            .find(|b| b.product == Some(BrowserProduct::Safari));
        if cfg!(target_os = "macos") {
            assert!(safari.is_some());
            assert!(!safari.unwrap().auto_eligible);
        }
    }

    #[test]
    fn path_fixture_rejects_non_executable_and_broken_symlink() {
        let (root, env) = temp_env("fixture");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let non_exec = bin.join("chrome");
        std::fs::write(&non_exec, "no").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
        #[cfg(unix)]
        {
            let broken = bin.join("edge");
            std::os::unix::fs::symlink(bin.join("missing"), &broken).unwrap();
            assert!(which(&env, "edge").is_none());
            assert!(which(&env, "chrome").is_none());
        }
        #[cfg(not(unix))]
        let _ = &env;
    }
    #[test]
    fn linux_desktop_entry_candidate_uses_shared_preset_and_sandbox_is_not_launchable() {
        let (root, env) = temp_env("linux-desktop");
        let exe = root.join("usr/bin/google-chrome-stable");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![
                OsApplication {
                    bundle_id: None,
                    desktop_id: Some("google-chrome.desktop".into()),
                    display_name: "Google Chrome".into(),
                    executable: Some(exe.clone()),
                    application_path: None,
                    version: None,
                    url_schemes: vec!["http".into(), "https".into()],
                    framework_hint: None,
                    origin: CandidateOrigin::DesktopEntry,
                    trust: CandidateTrust::StandardInstall,
                    launch_block: None,
                    signature: SignatureInfo::default(),
                },
                OsApplication {
                    bundle_id: None,
                    desktop_id: Some("org.chromium.Chromium.desktop".into()),
                    display_name: "Chromium".into(),
                    executable: None,
                    application_path: None,
                    version: None,
                    url_schemes: vec!["http".into(), "https".into()],
                    framework_hint: None,
                    origin: CandidateOrigin::Flatpak,
                    trust: CandidateTrust::Unverified,
                    launch_block: Some(
                        "sandboxed Flatpak/Snap launch form is not supported in this version"
                            .into(),
                    ),
                    signature: SignatureInfo::default(),
                },
            ],
            default_browser_bundle: None,
            default_desktop_id: Some("google-chrome.desktop".into()),
        };
        let report = discover_from_input(&env, &input);
        let chrome = report
            .browsers
            .iter()
            .find(|b| b.product == Some(BrowserProduct::Chrome))
            .unwrap();
        assert_eq!(chrome.status, CandidateStatus::Candidate);
        assert!(chrome.auto_eligible);
        assert!(chrome.is_os_default);
        let flatpak = report
            .browsers
            .iter()
            .find(|b| b.product == Some(BrowserProduct::Chromium))
            .unwrap();
        assert_eq!(flatpak.status, CandidateStatus::Unsupported);
        assert!(flatpak.reason.as_deref().unwrap_or("").contains("Flatpak"));
        assert!(report.select_candidate(BrowserProduct::Chromium).is_err());
    }

    #[test]
    fn user_desktop_entry_is_unverified_and_not_auto_selected() {
        let (root, env) = temp_env("user-desktop");
        let exe = root.join("bin/chromium");
        write_script(&exe, "#!/bin/sh\nexit 0\n", 0o755);
        let input = DiscoveryInput {
            applications: vec![OsApplication {
                bundle_id: None,
                desktop_id: Some("chromium.desktop".into()),
                display_name: "Chromium".into(),
                executable: Some(exe),
                application_path: None,
                version: None,
                url_schemes: vec!["http".into(), "https".into()],
                framework_hint: None,
                origin: CandidateOrigin::DesktopEntry,
                trust: CandidateTrust::Unverified,
                launch_block: None,
                signature: SignatureInfo::default(),
            }],
            default_browser_bundle: None,
            default_desktop_id: Some("chromium.desktop".into()),
        };
        let report = discover_from_input(&env, &input);
        let b = &report.browsers[0];
        assert_eq!(b.status, CandidateStatus::Candidate);
        assert_eq!(b.trust, CandidateTrust::Unverified);
        assert!(!b.auto_eligible);
        assert!(report.automation_default().is_none());
        assert!(report.select_candidate(BrowserProduct::Chromium).is_ok());
    }
}
