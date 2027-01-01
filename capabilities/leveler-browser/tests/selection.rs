//! Deterministic browser discovery, selection and exposure contracts.
//!
//! These tests use controlled OS metadata inputs and frozen `EnvSnapshot`
//! values, so they assert real behavior on any host and never print a silent
//! SKIP that looks like a pass. Real macOS Launch Services acceptance lives in
//! `discovery_macos.rs` (opt-in).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use leveler_browser::{
    Browser, BrowserError, BrowserProduct, CandidateOrigin, CandidateStatus, CandidateTrust,
    DiscoveryInput, OsApplication, ProtocolHint, SignatureInfo, automation_default_from_input,
    discover_from_input, which,
};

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

fn env(root: &Path, bin: &Path) -> leveler_core::EnvSnapshot {
    leveler_core::EnvSnapshot::new(
        [
            (OsString::from("HOME"), root.as_os_str().to_os_string()),
            (OsString::from("PATH"), bin.as_os_str().to_os_string()),
        ],
        root.to_path_buf(),
        root.to_path_buf(),
    )
}

fn write_exe(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn os_app(
    bundle: &str,
    name: &str,
    exe: &Path,
    origin: CandidateOrigin,
    trust: CandidateTrust,
) -> OsApplication {
    OsApplication {
        bundle_id: Some(bundle.into()),
        desktop_id: None,
        display_name: name.into(),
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

fn browser(
    env: leveler_core::EnvSnapshot,
    configured: Option<BrowserProduct>,
    input: DiscoveryInput,
) -> Browser {
    Browser::new_with_discovery(
        env,
        std::env::temp_dir().join(format!("leveler-selection-profile-{}", std::process::id())),
        configured,
        input,
    )
}

#[test]
fn configured_absent_product_is_an_error_not_another_browser_and_explicit_still_works() {
    let tmp = TempDir::new("absent");
    let bin = tmp.path().join("bin");
    let chrome = tmp
        .path()
        .join("Apps/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
    write_exe(&chrome);
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![os_app(
            "com.google.chrome.for.testing",
            "Google Chrome for Testing",
            &chrome,
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
        )],
        default_browser_bundle: Some("com.google.chrome.for.testing".into()),
        default_desktop_id: None,
    };
    let b = browser(e, Some(BrowserProduct::Edge), input);
    assert!(
        b.has_supported_candidate(),
        "alternate candidate must keep pack exposed"
    );
    let err = b
        .resolve(None)
        .expect_err("configured Edge is absent and must not silently fall back");
    assert!(matches!(err, BrowserError::Unavailable(_)), "{err:?}");
    let text = err.to_string();
    assert!(text.contains("edge"), "{text}");
    assert!(text.contains("configured as [browser].default"), "{text}");
    assert!(
        text.contains("chrome"),
        "candidate list must be present: {text}"
    );
    assert_eq!(
        b.resolve(Some(BrowserProduct::Chrome)).unwrap(),
        BrowserProduct::Chrome
    );
    assert!(
        b.unavailable_detail().contains("candidate")
            || b.unavailable_detail().contains("available")
    );
}

#[test]
fn nothing_configured_uses_qualified_os_default_or_reports_explicit_absence() {
    let tmp = TempDir::new("default");
    let bin = tmp.path().join("bin");
    let chrome = tmp
        .path()
        .join("Apps/Google Chrome.app/Contents/MacOS/Google Chrome");
    let edge = tmp
        .path()
        .join("Apps/Microsoft Edge.app/Contents/MacOS/Microsoft Edge");
    write_exe(&chrome);
    write_exe(&edge);
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![
            os_app(
                "com.google.Chrome",
                "Google Chrome",
                &chrome,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
            os_app(
                "com.microsoft.edgemac",
                "Microsoft Edge",
                &edge,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
        ],
        default_browser_bundle: Some("com.microsoft.edgemac".into()),
        default_desktop_id: None,
    };
    assert_eq!(
        automation_default_from_input(&e, &input),
        Some(BrowserProduct::Edge)
    );
    assert_eq!(
        browser(e.clone(), None, input).resolve(None).unwrap(),
        BrowserProduct::Edge
    );

    let empty = DiscoveryInput::default();
    let err = browser(e.clone(), None, empty.clone())
        .resolve(None)
        .expect_err("no browser is an error");
    assert!(matches!(err, BrowserError::Unavailable(_)), "{err:?}");
    assert!(err.to_string().contains("no browser selected"), "{err}");
    assert!(
        browser(e, None, empty)
            .unavailable_detail()
            .contains("no native browser candidates")
    );
}

#[test]
fn explicit_beats_configured_beats_automation_default() {
    let tmp = TempDir::new("precedence");
    let bin = tmp.path().join("bin");
    let chrome = tmp.path().join("Chrome/Google Chrome");
    let edge = tmp.path().join("Edge/Microsoft Edge");
    write_exe(&chrome);
    write_exe(&edge);
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![
            os_app(
                "com.google.Chrome",
                "Google Chrome",
                &chrome,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
            os_app(
                "com.microsoft.edgemac",
                "Microsoft Edge",
                &edge,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
        ],
        default_browser_bundle: Some("com.microsoft.edgemac".into()),
        default_desktop_id: None,
    };
    assert_eq!(
        browser(e.clone(), Some(BrowserProduct::Chrome), input.clone())
            .resolve(Some(BrowserProduct::Edge))
            .unwrap(),
        BrowserProduct::Edge
    );
    assert_eq!(
        browser(e.clone(), Some(BrowserProduct::Chrome), input.clone())
            .resolve(None)
            .unwrap(),
        BrowserProduct::Chrome
    );
    assert_eq!(
        browser(e, None, input).resolve(None).unwrap(),
        BrowserProduct::Edge
    );
}

#[test]
fn edge_and_chrome_are_never_each_other() {
    let tmp = TempDir::new("isolation");
    let bin = tmp.path().join("bin");
    let chrome = tmp.path().join("Chrome/Google Chrome");
    let edge = tmp.path().join("Edge/Microsoft Edge");
    write_exe(&chrome);
    write_exe(&edge);
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![
            os_app(
                "com.google.Chrome",
                "Google Chrome",
                &chrome,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
            os_app(
                "com.microsoft.edgemac",
                "Microsoft Edge",
                &edge,
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
        ],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&e, &input);
    let c = report.select_candidate(BrowserProduct::Chrome).unwrap();
    let d = report.select_candidate(BrowserProduct::Edge).unwrap();
    assert_ne!(format!("{:?}", c.launcher), format!("{:?}", d.launcher));
}

#[test]
fn path_fixture_rejects_non_executable_and_broken_symlink_and_never_auto_defaults() {
    let tmp = TempDir::new("fixture");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    let non_exec = bin.join("chrome");
    #[cfg(windows)]
    let non_exec = bin.join("chrome.cmd");
    std::fs::write(&non_exec, "not executable").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
        let broken = bin.join("edge");
        std::os::unix::fs::symlink(bin.join("missing-target"), &broken).unwrap();
        assert!(which(&env(tmp.path(), &bin), "edge").is_none());
    }
    #[cfg(unix)]
    assert_eq!(which(&env(tmp.path(), &bin), "chrome"), None);
    #[cfg(windows)]
    assert_eq!(which(&env(tmp.path(), &bin), "chrome"), None);
    let good = bin.join(if cfg!(windows) {
        "chromium.exe"
    } else {
        "chromium"
    });
    write_exe(&good);
    assert_eq!(
        which(&env(tmp.path(), &bin), "chromium").as_deref(),
        Some(good.as_path())
    );

    let e = env(tmp.path(), &bin);
    let report = discover_from_input(&e, &DiscoveryInput::default());
    let chromium = report
        .browsers
        .iter()
        .find(|b| b.product == Some(BrowserProduct::Chromium))
        .unwrap();
    assert_eq!(chromium.trust, CandidateTrust::Unverified);
    assert!(!chromium.auto_eligible);
    assert!(
        report.automation_default().is_none(),
        "unverified PATH must not auto-start"
    );
    assert!(report.select_candidate(BrowserProduct::Chromium).is_ok());
    assert!(report.select_candidate(BrowserProduct::Chrome).is_err());
    assert!(report.select_candidate(BrowserProduct::Edge).is_err());
}

#[test]
fn unsupported_and_unknown_candidates_are_visible_but_never_auto_selected() {
    let tmp = TempDir::new("unsupported");
    let bin = tmp.path().join("bin");
    let firefox = tmp.path().join("Firefox.app/Contents/MacOS/firefox");
    let helium = tmp.path().join("Helium.app/Contents/MacOS/Helium");
    write_exe(&firefox);
    write_exe(&helium);
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![
            os_app(
                "org.mozilla.firefoxdeveloperedition",
                "Firefox Developer Edition",
                &firefox,
                CandidateOrigin::LaunchServices,
                CandidateTrust::Registered,
            ),
            OsApplication {
                framework_hint: Some("Chromium".into()),
                ..os_app(
                    "net.imput.helium",
                    "Helium",
                    &helium,
                    CandidateOrigin::LaunchServices,
                    CandidateTrust::Registered,
                )
            },
        ],
        default_browser_bundle: Some("org.mozilla.firefoxdeveloperedition".into()),
        default_desktop_id: None,
    };
    let report = discover_from_input(&e, &input);
    assert_eq!(report.browsers.len(), 2);
    let ff = report
        .browsers
        .iter()
        .find(|b| b.display_name == "Firefox")
        .unwrap();
    assert_eq!(ff.status, CandidateStatus::Unsupported);
    assert_eq!(ff.protocol_hint, ProtocolHint::Unknown);
    let helium = report
        .browsers
        .iter()
        .find(|b| b.display_name == "Helium")
        .unwrap();
    assert_eq!(helium.status, CandidateStatus::Candidate);
    assert_eq!(helium.protocol_hint, ProtocolHint::Cdp);
    assert_eq!(helium.product, None);
    assert!(
        !helium.auto_eligible,
        "an unverified-signature open candidate is never auto-selected"
    );
    assert!(report.has_supported_candidate());
    assert!(report.automation_default().is_none());
    assert!(report.select_candidate(BrowserProduct::Chrome).is_err());
}

#[test]
fn refresh_discovers_new_path_candidate_and_live_selection_is_not_reset() {
    let tmp = TempDir::new("refresh");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let e = env(tmp.path(), &bin);
    let b = browser(e, Some(BrowserProduct::Chromium), DiscoveryInput::default());
    assert!(b.resolve(Some(BrowserProduct::Chromium)).is_err());
    let exe = bin.join("chromium");
    write_exe(&exe);
    b.refresh_discovery();
    assert_eq!(
        b.resolve(Some(BrowserProduct::Chromium)).unwrap(),
        BrowserProduct::Chromium
    );
    std::fs::remove_file(&exe).unwrap();
    b.refresh_discovery();
    assert!(b.resolve(Some(BrowserProduct::Chromium)).is_err());
}

#[test]
fn discovery_never_executes_candidate_programs() {
    let tmp = TempDir::new("no-exec");
    let bin = tmp.path().join("bin");
    let marker = tmp.path().join("ran");
    let exe = tmp
        .path()
        .join("Apps/Google Chrome.app/Contents/MacOS/Google Chrome");
    if let Some(parent) = exe.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(
        &exe,
        format!("#!/bin/sh\necho ran > '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![os_app(
            "com.google.Chrome",
            "Google Chrome",
            &exe,
            CandidateOrigin::SystemApplication,
            CandidateTrust::StandardInstall,
        )],
        default_browser_bundle: Some("com.google.Chrome".into()),
        default_desktop_id: None,
    };
    let b = browser(e, None, input);
    b.refresh_discovery();
    assert!(b.resolve(None).is_ok());
    assert!(!marker.exists(), "discovery must not execute candidates");
}

#[test]
fn explicit_unavailable_product_is_a_structured_error_not_a_substitution() {
    let tmp = TempDir::new("explicit-absent");
    let bin = tmp.path().join("bin");
    let chrome = tmp
        .path()
        .join("Apps/Google Chrome.app/Contents/MacOS/Google Chrome");
    write_exe(&chrome);
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![os_app(
            "com.google.Chrome",
            "Google Chrome",
            &chrome,
            CandidateOrigin::SystemApplication,
            CandidateTrust::StandardInstall,
        )],
        default_browser_bundle: Some("com.google.Chrome".into()),
        default_desktop_id: None,
    };
    let b = browser(e, None, input);
    let err = b
        .resolve(Some(BrowserProduct::Edge))
        .expect_err("explicit edge is absent");
    let text = err.to_string();
    assert!(text.contains("edge"), "{text}");
    assert!(text.contains("explicitly requested"), "{text}");
    assert!(
        text.contains("chrome"),
        "candidate list must be present: {text}"
    );
    assert!(text.contains("supported:"), "{text}");
    assert_ne!(
        b.resolve(Some(BrowserProduct::Edge)),
        Ok(BrowserProduct::Chrome)
    );
}

#[test]
fn registered_app_installed_later_becomes_available_on_refresh() {
    let tmp = TempDir::new("late-install");
    let bin = tmp.path().join("bin");
    let exe = tmp
        .path()
        .join("Apps/Google Chrome.app/Contents/MacOS/Google Chrome");
    let e = env(tmp.path(), &bin);
    let input = DiscoveryInput {
        applications: vec![os_app(
            "com.google.Chrome",
            "Google Chrome",
            &exe,
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
        )],
        default_browser_bundle: Some("com.google.Chrome".into()),
        default_desktop_id: None,
    };
    let b = browser(e, Some(BrowserProduct::Chrome), input);
    assert!(b.resolve(None).is_err(), "not installed yet");
    let _ = std::fs::create_dir_all(exe.parent().unwrap());
    write_exe(&exe);
    b.refresh_discovery();
    assert_eq!(b.resolve(None).unwrap(), BrowserProduct::Chrome);
    assert!(
        b.discovery_snapshot()
            .browsers
            .iter()
            .any(|bb| bb.product == Some(BrowserProduct::Chrome))
    );
}
