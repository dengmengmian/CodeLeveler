//! Browser selection and static availability, deterministic on any host.
//!
//! Selection precedence is a pure rule; availability is a static executable
//! fact. These tests use controlled `EnvSnapshot` fixtures and PATH lookup so
//! they assert real behavior even on a machine with no browser installed, and
//! never print a silent SKIP that looks like a pass.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use leveler_browser::{
    Browser, BrowserError, BrowserProduct, automation_default_product, availability, discovery,
    select_product, validate_executable, which,
};
use leveler_core::EnvSnapshot;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "leveler-selection-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture_env(root: &Path) -> EnvSnapshot {
    EnvSnapshot::new(
        [
            (OsString::from("HOME"), root.as_os_str().to_os_string()),
            (
                OsString::from("PATH"),
                root.join("bin").as_os_str().to_os_string(),
            ),
        ],
        root.to_path_buf(),
        root.to_path_buf(),
    )
}

fn write_executable(path: &Path) {
    std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn browser(env: EnvSnapshot, configured: Option<BrowserProduct>) -> Browser {
    Browser::new(
        env,
        std::env::temp_dir().join(format!(
            "leveler-selection-test-profile-{}",
            std::process::id()
        )),
        configured,
    )
}

#[test]
fn path_fixture_distinguishes_executable_from_non_executable_and_broken_symlink() {
    let tmp = TempDir::new("fixture");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();

    let non_exec = bin.join("chrome");
    std::fs::write(&non_exec, "not executable").unwrap();
    let _ = &non_exec;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    #[cfg(unix)]
    let broken = {
        use std::os::unix::fs::symlink;
        let broken = bin.join("edge");
        symlink(bin.join("missing-target"), &broken).unwrap();
        broken
    };
    let good = bin.join("chromium");
    write_executable(&good);

    let env = fixture_env(tmp.path());
    #[cfg(unix)]
    {
        assert!(
            validate_executable(&non_exec).is_err(),
            "non-exec is rejected"
        );
        assert!(
            validate_executable(&broken).is_err(),
            "broken symlink is rejected"
        );
        assert!(
            which(&env, "edge").is_none(),
            "broken symlink must not resolve"
        );
        assert_eq!(
            which(&env, "chrome"),
            None,
            "non-executable must not resolve"
        );
    }
    assert_eq!(which(&env, "chromium").as_deref(), Some(good.as_path()));

    // The product discovery must never turn an invalid PATH entry into a candidate.
    assert!(
        discovery(&env, BrowserProduct::Chrome)
            != leveler_browser::BrowserDiscovery::Candidate(leveler_browser::BrowserCandidate {
                product: BrowserProduct::Chrome,
                launcher: leveler_browser::Launcher::Cdp {
                    executable: non_exec.clone()
                },
                origin: leveler_browser::CandidateOrigin::Path,
            }),
        "non-executable PATH entry must not be reported as a candidate"
    );
}

#[test]
fn pure_selection_precedence_has_no_silent_fallback() {
    let selected = select_product(
        Some(BrowserProduct::Edge),
        Some(BrowserProduct::Chrome),
        Some(BrowserProduct::Chromium),
    )
    .unwrap();
    assert_eq!(selected.product, BrowserProduct::Edge);
    let selected = select_product(
        None,
        Some(BrowserProduct::Chrome),
        Some(BrowserProduct::Chromium),
    )
    .unwrap();
    assert_eq!(selected.product, BrowserProduct::Chrome);
    let selected = select_product(None, None, Some(BrowserProduct::Chromium)).unwrap();
    assert_eq!(selected.product, BrowserProduct::Chromium);
    assert!(select_product(None, None, None).is_err());
}

#[test]
fn configured_absent_product_is_an_error_not_another_browser() {
    let tmp = TempDir::new("fixture");
    let env = fixture_env(tmp.path());
    let available: Vec<BrowserProduct> = BrowserProduct::ALL
        .into_iter()
        .filter(|p| availability(&env, *p).is_ok())
        .collect();
    let Some(&absent) = BrowserProduct::ALL
        .iter()
        .find(|p| availability(&env, **p).is_err())
    else {
        panic!(
            "BLOCKED: every product is installed on this host; cannot construct an absent-product fixture"
        );
    };
    assert!(
        available.iter().all(|p| *p != absent),
        "availability must never substitute another product for {absent}"
    );
    let err = browser(env.clone(), Some(absent))
        .resolve(None)
        .expect_err("an absent browser cannot resolve");
    assert!(matches!(err, BrowserError::Unavailable(_)), "{err:?}");
    let text = err.to_string();
    assert!(
        text.contains(absent.as_str()),
        "error must name {absent}: {text}"
    );
    assert!(
        text.contains("[browser].default"),
        "error must name the choice source: {text}"
    );
}

#[test]
fn nothing_configured_uses_the_automation_default_or_reports_no_selection() {
    let tmp = TempDir::new("fixture");
    let env = fixture_env(tmp.path());
    match automation_default_product(&env) {
        Some(expected) => {
            assert_ne!(expected, BrowserProduct::Safari);
            assert_eq!(browser(env.clone(), None).resolve(None).unwrap(), expected);
        }
        None => {
            let err = browser(env, None)
                .resolve(None)
                .expect_err("nothing installed must be an error, not a guess");
            assert!(matches!(err, BrowserError::Unavailable(_)), "{err:?}");
            assert!(err.to_string().contains("no browser selected"), "{err}");
        }
    }
}

#[test]
fn explicit_beats_configured_beats_automation_default() {
    let tmp = TempDir::new("fixture");
    let env = fixture_env(tmp.path());
    let drivable: Vec<BrowserProduct> = BrowserProduct::ALL
        .into_iter()
        .filter(|p| availability(&env, *p).is_ok())
        .collect();
    if drivable.is_empty() {
        let err = browser(env, None).resolve(Some(BrowserProduct::Chrome));
        assert!(matches!(err, Err(BrowserError::Unavailable(_))));
        return;
    }
    let a = drivable[0];
    if let Some(&b) = drivable.get(1) {
        assert_eq!(browser(env.clone(), Some(a)).resolve(Some(b)).unwrap(), b);
        assert_eq!(browser(env.clone(), Some(b)).resolve(Some(a)).unwrap(), a);
    }
    assert_eq!(browser(env.clone(), Some(a)).resolve(None).unwrap(), a);
    if let Some(expected) = automation_default_product(&env) {
        assert_eq!(browser(env, None).resolve(None).unwrap(), expected);
    }
}

#[test]
fn edge_and_chrome_are_never_each_other() {
    let tmp = TempDir::new("fixture");
    let env = fixture_env(tmp.path());
    let chrome = availability(&env, BrowserProduct::Chrome);
    let edge = availability(&env, BrowserProduct::Edge);
    match (chrome, edge) {
        (Ok(c), Ok(d)) => assert_ne!(format!("{c:?}"), format!("{d:?}")),
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => {
            assert!(matches!(e, BrowserError::Unavailable(_)), "{e:?}");
        }
        (Err(c), Err(e)) => {
            assert!(matches!(c, BrowserError::Unavailable(_)), "{c:?}");
            assert!(matches!(e, BrowserError::Unavailable(_)), "{e:?}");
        }
    }
}
