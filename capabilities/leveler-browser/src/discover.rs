//! Which browser to drive, and whether this machine can actually drive it.
//!
//! Two independent questions, kept apart:
//!
//! - **SELECTION** — which PRODUCT does the user want? A pure, deterministic
//!   precedence: the call, then `[browser].default`, then the host's automation
//!   default. The automation default is the first installed CDP product in the
//!   stable Chrome, Edge, Chromium order; Safari is opt-in because WebDriver
//!   lacks the observation channels frontend debugging requires (§3).
//! - **AVAILABILITY** — does a basic executable candidate exist? A candidate
//!   satisfies the static prerequisites to be attempted; it is not proof that
//!   the program launches, speaks CDP/WebDriver, or supports every operation.
//!   That proof exists only for a live session after a real handshake. A
//!   wrapper around a missing binary is therefore a candidate until launched;
//!   it is never reported as verified by static discovery.
//!
//! A selected product that has no usable candidate is an error naming both the
//! product and why it was selected. It is never another product (§34).

use std::path::{Path, PathBuf};

use leveler_core::EnvSnapshot;

use crate::{BrowserError, BrowserProduct, ProductSource, SelectedProduct};

/// Where a candidate executable was found. Discovery sources are kept apart
/// because the same executable can be reached through more than one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateOrigin {
    /// Platform application directory (`/Applications` on macOS).
    SystemApplication,
    /// Per-user application directory (`~/Applications` on macOS).
    UserApplication,
    /// Platform package/install directory.
    StandardInstall,
    /// Snapshot `PATH`.
    Path,
}

/// One static candidate: executable prerequisites are satisfied, protocol
/// compatibility is NOT verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserCandidate {
    pub product: BrowserProduct,
    pub launcher: Launcher,
    pub origin: CandidateOrigin,
}

/// Static discovery outcome for one product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserDiscovery {
    /// A launchable candidate path exists and passes static executable checks.
    /// Launchability, protocol compatibility, capabilities and session readiness
    /// remain unverified until a real launch.
    Candidate(BrowserCandidate),
    /// A candidate path exists but is statically unusable (missing symlink
    /// target, non-regular file, no executable permission, ...).
    Invalid {
        product: BrowserProduct,
        path: PathBuf,
        reason: String,
    },
    /// No candidate path was found at all.
    NotInstalled { product: BrowserProduct },
}

/// Static discovery for `product` using only the frozen host snapshot and
/// read-only filesystem metadata. It never executes a candidate.
pub fn discovery(env: &EnvSnapshot, product: BrowserProduct) -> BrowserDiscovery {
    match product {
        BrowserProduct::Safari => safari_discovery(),
        p => cdp_discovery(env, p),
    }
}

/// Resolve a valid executable by name from the snapshot's `PATH`.
///
/// A path entry that exists but is not a regular executable file is skipped;
/// `which` only returns a candidate that passes the static checks.
pub fn which(env: &EnvSnapshot, name: &str) -> Option<PathBuf> {
    which_candidate(env, name).ok()
}

fn which_candidate(env: &EnvSnapshot, name: &str) -> Result<PathBuf, Option<(PathBuf, String)>> {
    let suffixes: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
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

/// The product precedence (§3). Pure: every input is passed in, so the whole
/// rule is unit-testable on any platform.
///
/// There is no fourth step. When none of the three answers, the browser is
/// unavailable — not "pick whatever is installed".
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
        "no browser selected: install Chrome, Edge or Chromium, or set \
         [browser].default to safari, chrome, edge or chromium"
            .into(),
    ))
}

/// Choose the host's unconfigured automation product.
///
/// This is capability negotiation before a session starts, not a retry after
/// an operation failed. Explicit and configured products never enter this
/// search and therefore are never substituted. Safari stays opt-in: its
/// WebDriver session cannot provide console, page-error, or network inspection
/// and its glass pane intentionally prevents human interaction while active.
pub fn automation_default_product(env: &EnvSnapshot) -> Option<BrowserProduct> {
    automation_default_where(|product| availability(env, product).is_ok())
}

fn automation_default_where(
    mut drivable: impl FnMut(BrowserProduct) -> bool,
) -> Option<BrowserProduct> {
    [
        BrowserProduct::Chrome,
        BrowserProduct::Edge,
        BrowserProduct::Chromium,
    ]
    .into_iter()
    .find(|product| drivable(*product))
}

/// What a statically valid candidate is launched from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launcher {
    /// A Chrome/Edge/Chromium executable driven over CDP.
    Cdp { executable: PathBuf },
    /// `safaridriver`, driven over W3C WebDriver.
    WebDriver { driver: PathBuf },
}

/// Static candidate lookup for `product`.
///
/// `Ok` means a candidate exists and passes static executable checks. It does
/// NOT mean the candidate is verified to launch or speak the protocol; check
/// [`discovery`] for the full fact and error reason.
pub fn availability(env: &EnvSnapshot, product: BrowserProduct) -> Result<Launcher, BrowserError> {
    match discovery(env, product) {
        BrowserDiscovery::Candidate(candidate) => Ok(candidate.launcher),
        BrowserDiscovery::Invalid { reason, .. } => Err(BrowserError::Unavailable(format!(
            "{product} has no usable executable: {reason}"
        ))),
        BrowserDiscovery::NotInstalled { .. } => Err(BrowserError::Unavailable(format!(
            "{product} is not installed on this machine"
        ))),
    }
}

/// Safari's prerequisite is a SETTING, and this process cannot read it.
///
/// The obvious check — read `AllowRemoteAutomation` from Safari's preferences
/// — does not work: that plist lives inside Safari's sandbox container, which
/// macOS protects with TCC, so the read fails identically whether the setting
/// is on, off, or simply unreadable. A check that cannot tell those apart is
/// worse than no check.
///
/// So discovery here is only what can be established without guessing: this is
/// macOS and `safaridriver` is statically executable. The real answer comes
/// from `safaridriver` itself at launch, which states the prerequisite exactly
/// (see [`crate::webdriver`]). Safari's capability therefore remains
/// unverified until a real session starts.
fn safari_discovery() -> BrowserDiscovery {
    #[cfg(target_os = "macos")]
    {
        let driver = Path::new("/usr/bin/safaridriver");
        if !path_exists(driver) {
            return BrowserDiscovery::NotInstalled {
                product: BrowserProduct::Safari,
            };
        }
        match validate_executable(driver) {
            Ok(()) => BrowserDiscovery::Candidate(BrowserCandidate {
                product: BrowserProduct::Safari,
                launcher: Launcher::WebDriver {
                    driver: driver.to_path_buf(),
                },
                origin: CandidateOrigin::StandardInstall,
            }),
            Err(reason) => BrowserDiscovery::Invalid {
                product: BrowserProduct::Safari,
                path: driver.to_path_buf(),
                reason,
            },
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        BrowserDiscovery::NotInstalled {
            product: BrowserProduct::Safari,
        }
    }
}

fn cdp_discovery(env: &EnvSnapshot, product: BrowserProduct) -> BrowserDiscovery {
    let mut invalid: Option<(PathBuf, String)> = None;
    for (path, origin) in chromium_fixed_candidates(env, product) {
        if !path_exists(&path) {
            continue;
        }
        match validate_executable(&path) {
            Ok(()) => {
                return BrowserDiscovery::Candidate(BrowserCandidate {
                    product,
                    launcher: Launcher::Cdp { executable: path },
                    origin,
                });
            }
            Err(reason) => {
                if invalid.is_none() {
                    invalid = Some((path, reason));
                }
            }
        }
    }
    for name in chromium_path_names(product) {
        match which_candidate(env, name) {
            Ok(executable) => {
                return BrowserDiscovery::Candidate(BrowserCandidate {
                    product,
                    launcher: Launcher::Cdp { executable },
                    origin: CandidateOrigin::Path,
                });
            }
            Err(Some((path, reason))) => {
                if invalid.is_none() {
                    invalid = Some((path, reason));
                }
            }
            Err(None) => {}
        }
    }
    match invalid {
        Some((path, reason)) => BrowserDiscovery::Invalid {
            product,
            path,
            reason,
        },
        None => BrowserDiscovery::NotInstalled { product },
    }
}

/// Absolute install locations, per platform and per product.
fn chromium_fixed_candidates(
    env: &EnvSnapshot,
    product: BrowserProduct,
) -> Vec<(PathBuf, CandidateOrigin)> {
    #[cfg(target_os = "macos")]
    {
        let app = match product {
            BrowserProduct::Chrome => "Google Chrome.app/Contents/MacOS/Google Chrome",
            BrowserProduct::Edge => "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            BrowserProduct::Chromium => "Chromium.app/Contents/MacOS/Chromium",
            BrowserProduct::Safari => return Vec::new(),
        };
        let mut out = vec![(
            PathBuf::from(format!("/Applications/{app}")),
            CandidateOrigin::SystemApplication,
        )];
        if let Some(home) = env.var_os("HOME") {
            out.push((
                PathBuf::from(home).join("Applications").join(app),
                CandidateOrigin::UserApplication,
            ));
        }
        out
    }
    #[cfg(windows)]
    {
        let rel = match product {
            BrowserProduct::Chrome => r"Google\Chrome\Application\chrome.exe",
            BrowserProduct::Edge => r"Microsoft\Edge\Application\msedge.exe",
            BrowserProduct::Chromium => r"Chromium\Application\chrome.exe",
            BrowserProduct::Safari => return Vec::new(),
        };
        let mut out = Vec::new();
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(base) = env.var_os_case_insensitive(root) {
                out.push((
                    PathBuf::from(base).join(rel),
                    CandidateOrigin::StandardInstall,
                ));
            }
        }
        out
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let paths: &[&str] = match product {
            BrowserProduct::Chrome => &["/opt/google/chrome/chrome"],
            BrowserProduct::Edge => &["/opt/microsoft/msedge/msedge"],
            BrowserProduct::Chromium => &["/snap/bin/chromium"],
            BrowserProduct::Safari => &[],
        };
        paths
            .iter()
            .map(|path| (PathBuf::from(path), CandidateOrigin::StandardInstall))
            .collect()
    }
}

/// Kept for the existing pure product-isolation tests.
#[cfg(test)]
fn chromium_candidates(product: BrowserProduct) -> Vec<String> {
    let env = EnvSnapshot::new([], PathBuf::new(), std::env::temp_dir());
    chromium_fixed_candidates(&env, product)
        .into_iter()
        .map(|(path, _)| path.to_string_lossy().into_owned())
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    const SAFARI: BrowserProduct = BrowserProduct::Safari;
    const CHROME: BrowserProduct = BrowserProduct::Chrome;
    const EDGE: BrowserProduct = BrowserProduct::Edge;
    const CHROMIUM: BrowserProduct = BrowserProduct::Chromium;

    fn sel(
        explicit: Option<BrowserProduct>,
        configured: Option<BrowserProduct>,
        automation_default: Option<BrowserProduct>,
    ) -> SelectedProduct {
        select_product(explicit, configured, automation_default).expect("selectable")
    }

    fn temp_path_env(name: &str) -> (PathBuf, EnvSnapshot) {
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
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn configured_product_is_used() {
        assert_eq!(sel(None, Some(SAFARI), None).product, SAFARI);
        assert_eq!(sel(None, Some(CHROMIUM), None).product, CHROMIUM);
    }

    #[test]
    fn the_automation_default_is_used_when_nothing_is_configured() {
        let s = sel(None, None, Some(CHROME));
        assert_eq!(s.product, CHROME);
        assert_eq!(s.source, ProductSource::AutomationDefault);
        assert_eq!(sel(None, None, Some(EDGE)).product, EDGE);
    }

    #[test]
    fn explicit_overrides_configuration_in_both_directions() {
        assert_eq!(
            sel(Some(SAFARI), Some(CHROME), Some(CHROME)).product,
            SAFARI
        );
        assert_eq!(
            sel(Some(CHROME), Some(SAFARI), Some(SAFARI)).product,
            CHROME
        );
        assert_eq!(sel(Some(EDGE), Some(CHROME), Some(SAFARI)).product, EDGE);
        assert_eq!(sel(Some(SAFARI), Some(CHROMIUM), None).product, SAFARI);
        assert_eq!(sel(Some(CHROMIUM), Some(SAFARI), None).product, CHROMIUM);
    }

    #[test]
    fn configuration_overrides_the_automation_default() {
        let s = sel(None, Some(CHROME), Some(SAFARI));
        assert_eq!(s.product, CHROME);
        assert_eq!(s.source, ProductSource::Configured);
    }

    #[test]
    fn automation_default_has_a_stable_cdp_order_and_excludes_safari() {
        assert_eq!(automation_default_where(|_| true), Some(CHROME));
        assert_eq!(automation_default_where(|p| p != CHROME), Some(EDGE));
        assert_eq!(
            automation_default_where(|p| p == CHROMIUM || p == SAFARI),
            Some(CHROMIUM)
        );
        assert_eq!(automation_default_where(|p| p == SAFARI), None);
    }

    #[test]
    fn no_answer_anywhere_is_an_error_not_a_guess() {
        let e = select_product(None, None, None).unwrap_err();
        assert!(matches!(e, BrowserError::Unavailable(_)), "{e:?}");
        assert!(e.to_string().contains("[browser].default"), "{e}");
    }

    #[test]
    fn path_search_skips_non_executable_broken_and_directory_candidates() {
        let (root, env) = temp_path_env("path");
        // Non-executable file.
        write_script(&root.join("chrome"), "#!/bin/sh\nexit 0\n", 0o644);
        assert!(which(&env, "chrome").is_none());
        assert!(matches!(
            which_candidate(&env, "chrome"),
            Err(Some((_, reason))) if reason.contains("not executable")
        ));
        assert!(matches!(
            discovery(&env, CHROME),
            BrowserDiscovery::Invalid {
                product: CHROME,
                ..
            }
        ));

        // A valid executable in a later PATH entry wins over an invalid earlier one.
        let later = root.join("later");
        std::fs::create_dir_all(&later).unwrap();
        write_script(&later.join("chrome"), "#!/bin/sh\nexit 0\n", 0o755);
        let env2 = EnvSnapshot::new(
            [
                (
                    OsString::from("PATH"),
                    std::env::join_paths([root.clone(), later.clone()]).unwrap(),
                ),
                (OsString::from("HOME"), root.as_os_str().to_os_string()),
            ],
            root.clone(),
            root.clone(),
        );
        assert_eq!(which(&env2, "chrome"), Some(later.join("chrome")));
        assert!(matches!(
            discovery(&env2, CHROME),
            BrowserDiscovery::Candidate(BrowserCandidate {
                origin: CandidateOrigin::Path,
                ..
            })
        ));

        // Broken symlink.
        let (root_b, env_b) = temp_path_env("broken");
        std::os::unix::fs::symlink("/nonexistent/chrome", root_b.join("chrome")).unwrap();
        assert!(which(&env_b, "chrome").is_none());
        assert!(matches!(
            which_candidate(&env_b, "chrome"),
            Err(Some((_, reason))) if reason.contains("symlink target is missing")
        ));

        // Directory named like an executable.
        let (root_d, env_d) = temp_path_env("dir");
        std::fs::create_dir_all(root_d.join("chrome")).unwrap();
        assert!(which(&env_d, "chrome").is_none());
        assert!(matches!(
            which_candidate(&env_d, "chrome"),
            Err(Some((_, reason))) if reason.contains("not a regular file")
        ));
        for p in [root, later, root_b, root_d] {
            let _ = std::fs::remove_dir_all(p);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn home_candidates_come_from_the_frozen_snapshot_not_the_live_process_env() {
        let (root, env) = temp_path_env("home");
        let candidates = chromium_fixed_candidates(&env, CHROME);
        let user_apps: Vec<_> = candidates
            .iter()
            .filter(|(_, origin)| *origin == CandidateOrigin::UserApplication)
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(
            user_apps,
            vec![
                root.join("Applications")
                    .join("Google Chrome.app/Contents/MacOS/Google Chrome")
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn availability_never_answers_with_another_product() {
        let env = EnvSnapshot::new(
            [(OsString::from("PATH"), OsString::from(""))],
            PathBuf::new(),
            std::env::temp_dir(),
        );
        let chrome = availability(&env, CHROME);
        let edge = availability(&env, EDGE);
        // On a developer machine with browsers installed, availability may be
        // Ok; the invariant is that an error names only the asked product.
        for (p, result) in [(CHROME, chrome), (EDGE, edge)] {
            if let Err(BrowserError::Unavailable(m)) = result {
                assert!(m.contains(p.as_str()), "{p} error must name {p}: {m}");
                for other in [CHROME, EDGE, CHROMIUM] {
                    if other != p {
                        assert!(!m.contains(other.as_str()), "{p} must not mention {other}");
                    }
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn safari_is_unavailable_off_macos() {
        let env = EnvSnapshot::new([], PathBuf::new(), std::env::temp_dir());
        assert!(matches!(
            availability(&env, SAFARI),
            Err(BrowserError::Unavailable(_))
        ));
    }

    #[test]
    fn each_product_looks_only_at_its_own_install_paths() {
        let chrome = chromium_candidates(CHROME);
        let edge = chromium_candidates(EDGE);
        assert!(
            chrome.iter().all(|c| !edge.contains(c)),
            "{chrome:?} vs {edge:?}"
        );
        assert!(
            chromium_path_names(CHROME)
                .iter()
                .all(|n| !chromium_path_names(EDGE).contains(n))
        );
    }
}
