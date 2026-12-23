//! R2 universal browser candidate discovery and identity trust contracts.
//! Deterministic fixtures inject OS metadata; real OS acceptance lives in the
//! opt-in macOS tests and the R2 real-browser evidence.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use leveler_browser::{
    BrowserProduct, CandidateOrigin, CandidateStatus, CandidateTrust, DiscoveryInput, Launcher,
    OsApplication, ProtocolHint, SignatureInfo, SignatureState, automation_default_from_input,
    discover_from_input,
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "leveler-r2-discovery-{label}-{}-{}",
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

fn env(root: &Path) -> leveler_core::EnvSnapshot {
    let bin = root.join("empty-bin");
    std::fs::create_dir_all(&bin).unwrap();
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

fn app(
    bundle: &str,
    display: &str,
    app_dir: &Path,
    exe: &Path,
    framework_hint: Option<&str>,
    origin: CandidateOrigin,
    trust: CandidateTrust,
    signature: SignatureInfo,
) -> OsApplication {
    OsApplication {
        bundle_id: Some(bundle.into()),
        desktop_id: None,
        display_name: display.into(),
        executable: Some(exe.to_path_buf()),
        application_path: Some(app_dir.to_path_buf()),
        version: Some("1.80.0".into()),
        url_schemes: vec!["http".into(), "https".into()],
        framework_hint: framework_hint.map(str::to_string),
        origin,
        trust,
        launch_block: None,
        signature,
    }
}

fn valid(publisher: &str) -> SignatureInfo {
    SignatureInfo {
        state: SignatureState::Valid,
        identifier: Some("test.identifier".into()),
        publisher: Some(publisher.into()),
    }
}

#[test]
fn generic_chromium_family_browser_is_a_candidate_and_auto_selectable() {
    let tmp = TempDir::new("generic");
    let app_dir = tmp.path().join("Apps/Brave Browser.app");
    let exe = app_dir.join("Contents/MacOS/Brave Browser");
    write_exe(&exe);
    let input = DiscoveryInput {
        applications: vec![app(
            "com.brave.Browser",
            "Brave Browser",
            &app_dir,
            &exe,
            Some("Chromium"),
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
            valid("TEAMBRAVE"),
        )],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report
        .browsers
        .iter()
        .find(|b| b.display_name == "Brave Browser")
        .expect("generic browser must be discovered");
    assert_eq!(
        b.product, None,
        "must not be disguised as an enumerated product"
    );
    assert_eq!(b.status, CandidateStatus::Candidate, "{b:?}");
    assert_eq!(b.protocol_hint, ProtocolHint::Cdp);
    assert!(matches!(b.launcher, Some(Launcher::Cdp { .. })), "{b:?}");
    assert!(
        b.auto_eligible,
        "a trusted registered Chromium browser is auto-selectable: {b:?}"
    );
    assert!(report.has_supported_candidate());
    let selected = report
        .automation_default()
        .expect("generic CDP candidate must be auto-selectable when it is the only one");
    assert_eq!(selected.id, b.id);
    assert_eq!(selected.product, None);
    assert!(
        automation_default_from_input(&env(tmp.path()), &input).is_none(),
        "the product-only compatibility API cannot invent a product for an open candidate"
    );
}

#[test]
fn same_name_program_does_not_become_chrome_or_gain_auto_trust() {
    let tmp = TempDir::new("samename");
    let app_dir = tmp.path().join("Apps/Google Chrome.app");
    let exe = app_dir.join("Contents/MacOS/Google Chrome");
    write_exe(&exe);
    let input = DiscoveryInput {
        applications: vec![app(
            "com.evil.chrome",
            "Google Chrome",
            &app_dir,
            &exe,
            Some("Chromium"),
            CandidateOrigin::SystemApplication,
            CandidateTrust::StandardInstall,
            SignatureInfo {
                state: SignatureState::Unsigned,
                identifier: None,
                publisher: None,
            },
        )],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report.browsers.first().expect("browser-like app visible");
    assert_eq!(
        b.product, None,
        "display name/path must not prove Chrome identity"
    );
    assert!(
        !b.auto_eligible,
        "unsigned unknown browser must not be auto-selected"
    );
    assert!(
        report.select_candidate(BrowserProduct::Chrome).is_err(),
        "selecting chrome must not pick a same-name impostor"
    );
    assert!(report.automation_default().is_none());
}

#[test]
fn known_chrome_with_foreign_signer_is_not_auto_eligible() {
    let tmp = TempDir::new("signer");
    let app_dir = tmp.path().join("Apps/Google Chrome.app");
    let exe = app_dir.join("Contents/MacOS/Google Chrome");
    write_exe(&exe);
    let input = DiscoveryInput {
        applications: vec![app(
            "com.google.Chrome",
            "Google Chrome",
            &app_dir,
            &exe,
            Some("Chromium"),
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
            valid("EVILTEAM123"),
        )],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report.browsers.first().unwrap();
    assert_eq!(b.product, Some(BrowserProduct::Chrome));
    assert_eq!(b.status, CandidateStatus::Candidate);
    assert!(
        !b.auto_eligible,
        "a valid signature from a foreign signer must not qualify the Chrome preset: {b:?}"
    );
}

#[test]
fn chrome_for_testing_adhoc_registered_still_auto_selects() {
    let tmp = TempDir::new("cft");
    let app_dir = tmp.path().join("Apps/Google Chrome for Testing.app");
    let exe = app_dir.join("Contents/MacOS/Google Chrome for Testing");
    write_exe(&exe);
    let input = DiscoveryInput {
        applications: vec![app(
            "com.google.chrome.for.testing",
            "Google Chrome for Testing",
            &app_dir,
            &exe,
            Some("Chromium"),
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
            SignatureInfo {
                state: SignatureState::AdHoc,
                identifier: Some("Google Chrome for Testing".into()),
                publisher: None,
            },
        )],
        default_browser_bundle: Some("com.google.chrome.for.testing".into()),
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report.browsers.first().unwrap();
    assert_eq!(b.product, Some(BrowserProduct::Chrome));
    assert!(
        b.auto_eligible,
        "R1 Chrome for Testing ad-hoc identity must keep working: {b:?}"
    );
    let selected = report.automation_default().expect("CFT auto default");
    assert_eq!(selected.product, Some(BrowserProduct::Chrome));
}

#[test]
fn invalid_signature_is_visible_but_not_auto_eligible() {
    let tmp = TempDir::new("invalid");
    let app_dir = tmp.path().join("Apps/Google Chrome.app");
    let exe = app_dir.join("Contents/MacOS/Google Chrome");
    write_exe(&exe);
    let input = DiscoveryInput {
        applications: vec![app(
            "com.google.Chrome",
            "Google Chrome",
            &app_dir,
            &exe,
            Some("Chromium"),
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
            SignatureInfo {
                state: SignatureState::Invalid,
                identifier: Some("com.google.Chrome".into()),
                publisher: Some("EQHXZ8M8AV".into()),
            },
        )],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report.browsers.first().unwrap();
    assert_eq!(b.status, CandidateStatus::Candidate);
    assert!(
        !b.auto_eligible,
        "invalid signature must not be trusted for auto selection"
    );
}

#[test]
fn unknown_protocol_browser_stays_unsupported() {
    let tmp = TempDir::new("unknownproto");
    let app_dir = tmp.path().join("Apps/Foo Browser.app");
    let exe = app_dir.join("Contents/MacOS/Foo Browser");
    write_exe(&exe);
    let input = DiscoveryInput {
        applications: vec![app(
            "com.example.foobrowser",
            "Foo Browser",
            &app_dir,
            &exe,
            None,
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
            valid("TEAMFOO"),
        )],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report.browsers.first().unwrap();
    assert_eq!(b.status, CandidateStatus::Unsupported, "{b:?}");
    assert!(!report.has_supported_candidate());
    assert!(report.automation_default().is_none());
}

#[test]
fn candidate_identity_fingerprint_tracks_program_replacement() {
    let tmp = TempDir::new("fingerprint");
    let app_dir = tmp.path().join("Apps/Brave Browser.app");
    let exe = app_dir.join("Contents/MacOS/Brave Browser");
    write_exe(&exe);
    let make = |version: &str| DiscoveryInput {
        applications: vec![OsApplication {
            version: Some(version.into()),
            ..app(
                "com.brave.Browser",
                "Brave Browser",
                &app_dir,
                &exe,
                Some("Chromium"),
                CandidateOrigin::LaunchServices,
                CandidateTrust::Registered,
                valid("TEAMBRAVE"),
            )
        }],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let e = env(tmp.path());
    let first = discover_from_input(&e, &make("1.80.0"));
    let second = discover_from_input(&e, &make("1.80.0"));
    assert_eq!(first.browsers[0].id, second.browsers[0].id);
    assert_eq!(
        first.browsers[0].identity_fingerprint,
        second.browsers[0].identity_fingerprint
    );
    let upgraded = discover_from_input(&e, &make("1.81.0"));
    assert_ne!(
        first.browsers[0].identity_fingerprint, upgraded.browsers[0].identity_fingerprint,
        "version change must invalidate the identity fingerprint"
    );
    // Replace the executable bytes (size/mtime change) with the same version.
    std::fs::write(&exe, "#!/bin/sh\nexit 1\n# replaced binary payload\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let replaced = discover_from_input(&e, &make("1.80.0"));
    assert_ne!(
        second.browsers[0].identity_fingerprint, replaced.browsers[0].identity_fingerprint,
        "replacing the executable must invalidate the identity fingerprint"
    );
}

#[test]
fn chromium_engine_layout_metadata_hints_open_candidate_without_brand_names() {
    let tmp = TempDir::new("engine");
    let app_dir = tmp.path().join("Apps/Vivaldi.app");
    let exe = app_dir.join("Contents/MacOS/vivaldi-bin");
    write_exe(&exe);
    // Cross-platform Chromium engine payload files beside the binary.
    std::fs::write(exe.parent().unwrap().join("icudtl.dat"), b"icu").unwrap();
    std::fs::write(exe.parent().unwrap().join("resources.pak"), b"pak").unwrap();
    let input = DiscoveryInput {
        applications: vec![app(
            "com.vivaldi.Vivaldi",
            "Vivaldi",
            &app_dir,
            &exe,
            None,
            CandidateOrigin::LaunchServices,
            CandidateTrust::Registered,
            valid("TEAMVIVALDI"),
        )],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&env(tmp.path()), &input);
    let b = report
        .browsers
        .first()
        .expect("browser-like app discovered");
    assert_eq!(b.product, None);
    assert_eq!(b.status, CandidateStatus::Candidate, "{b:?}");
    assert_eq!(b.protocol_hint, ProtocolHint::Cdp);
    assert!(
        b.auto_eligible,
        "signed registered Chromium-engine browser is auto-selectable"
    );
    assert!(report.automation_default().is_some());
}
