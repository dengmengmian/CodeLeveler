//! R2 open candidate selection, manual browsers, identity invalidation and
//! verification failure/cancellation contracts.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use leveler_browser::{
    Browser, BrowserConfiguration, BrowserError, BrowserProduct, BrowserSelection, CandidateOrigin,
    CandidateStatus, CandidateTrust, CustomBrowser, DiscoveryInput, OsApplication, SignatureInfo,
    SignatureState,
};
#[cfg(unix)]
use leveler_browser::{
    BrowserSessionId, VerificationFailureKind, VerificationResult, VerificationState,
};
#[cfg(unix)]
use tokio_util::sync::CancellationToken;

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "leveler-r2-selection-{label}-{}-{}",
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

fn write_exe(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(unix)]
fn script_browser(env: leveler_core::EnvSnapshot, body: &str) -> (Browser, PathBuf, PathBuf) {
    let root = env.temp_dir().to_path_buf();
    let exe = root.join("Custom Browser.app/Contents/MacOS/Custom Browser");
    write_exe(&exe, body);
    let config = BrowserConfiguration {
        default: Some("custom-browser".into()),
        custom: vec![CustomBrowser {
            id: "custom-browser".into(),
            name: "My Browser".into(),
            executable: exe.clone(),
            application_path: None,
        }],
    };
    let profile = root.join("state/browser/profile");
    (
        Browser::new_with_discovery_and_config(env, profile, config, DiscoveryInput::default()),
        exe,
        root,
    )
}

#[test]
fn manual_browser_is_a_unified_candidate_and_selected_by_id_not_path() {
    let tmp = TempDir::new("manual");
    let e = env(tmp.path());
    let exe = tmp
        .path()
        .join("Custom Browser.app/Contents/MacOS/Custom Browser");
    write_exe(&exe, "#!/bin/sh\nexit 7\n");
    let config = BrowserConfiguration {
        default: Some("custom-browser".into()),
        custom: vec![CustomBrowser {
            id: "custom-browser".into(),
            name: "My Browser".into(),
            executable: exe.clone(),
            application_path: None,
        }],
    };
    let b = Browser::new_with_discovery_and_config(
        e,
        tmp.path().join("profile"),
        config,
        DiscoveryInput::default(),
    );
    b.refresh_discovery();
    let report = b.discovery_snapshot();
    let c = report
        .browsers
        .iter()
        .find(|x| x.id == "custom-browser")
        .expect("manual browser must appear in the unified candidate list");
    assert_eq!(c.display_name, "My Browser");
    assert_eq!(c.product, None);
    assert_eq!(c.origin, CandidateOrigin::Manual);
    assert_eq!(c.status, CandidateStatus::Candidate);
    assert!(
        !c.auto_eligible,
        "manual config is not picked automatically"
    );
    assert!(report.has_supported_candidate());

    let target = b.resolve_target(None).expect("configured default resolves");
    assert_eq!(target.candidate.id, "custom-browser");
    assert!(target.candidate.product.is_none());
    let explicit = b
        .resolve_target(Some(BrowserSelection::Candidate("custom-browser".into())))
        .unwrap();
    assert_eq!(explicit.candidate.id, "custom-browser");
    assert!(matches!(
        b.resolve_target(Some(BrowserSelection::Candidate("/bin/echo".into()))),
        Err(BrowserError::Unavailable(_))
    ));
    // Selecting the built-in Chrome product must not pick the manual unknown.
    assert!(b.resolve(Some(BrowserProduct::Chrome)).is_err());
}

#[test]
fn duplicate_manual_entry_aliases_auto_discovered_candidate_without_duplicate_row() {
    let tmp = TempDir::new("dedup");
    let e = env(tmp.path());
    let app = tmp.path().join("Apps/Brave Browser.app");
    let exe = app.join("Contents/MacOS/Brave Browser");
    write_exe(&exe, "#!/bin/sh\nexit 7\n");
    let input = DiscoveryInput {
        applications: vec![OsApplication {
            bundle_id: Some("com.brave.Browser".into()),
            desktop_id: None,
            display_name: "Brave Browser".into(),
            executable: Some(exe.clone()),
            application_path: Some(app.clone()),
            version: Some("1.80.0".into()),
            url_schemes: vec!["http".into(), "https".into()],
            framework_hint: Some("Chromium".into()),
            origin: CandidateOrigin::LaunchServices,
            trust: CandidateTrust::Registered,
            launch_block: None,
            signature: SignatureInfo {
                state: SignatureState::Valid,
                identifier: Some("com.brave.Browser".into()),
                publisher: Some("TEAMBRAVE".into()),
            },
        }],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let config = BrowserConfiguration {
        default: None,
        custom: vec![CustomBrowser {
            id: "my-brave".into(),
            name: "My Brave".into(),
            executable: exe.clone(),
            application_path: Some(app),
        }],
    };
    let b = Browser::new_with_discovery_and_config(e, tmp.path().join("profile"), config, input);
    b.refresh_discovery();
    let report = b.discovery_snapshot();
    assert_eq!(
        report
            .browsers
            .iter()
            .filter(|x| x.display_name.contains("Brave"))
            .count(),
        1,
        "manual entry for an already discovered executable must not duplicate"
    );
    assert!(
        report
            .manual_aliases
            .iter()
            .any(|(alias, _)| alias == "my-brave"),
        "{:?}",
        report.manual_aliases
    );
    let target = b
        .resolve_target(Some(BrowserSelection::Candidate("my-brave".into())))
        .expect("alias resolves to the discovered candidate");
    assert_eq!(target.candidate.id, "my-brave");
    assert_eq!(target.candidate.display_name, "Brave Browser");
}

#[test]
fn multiple_installs_of_the_same_product_are_kept_and_exactly_selectable() {
    let tmp = TempDir::new("multi");
    let e = env(tmp.path());
    let a_app = tmp.path().join("Apps/Google Chrome for Testing.app");
    let a_exe = a_app.join("Contents/MacOS/Google Chrome for Testing");
    let b_app = tmp.path().join("Other/Google Chrome for Testing.app");
    let b_exe = b_app.join("Contents/MacOS/Google Chrome for Testing");
    write_exe(&a_exe, "#!/bin/sh\nexit 7\n");
    write_exe(&b_exe, "#!/bin/sh\nexit 8\n");
    let make = |app: &Path, exe: &Path, version: &str| OsApplication {
        bundle_id: Some("com.google.chrome.for.testing".into()),
        desktop_id: None,
        display_name: "Google Chrome for Testing".into(),
        executable: Some(exe.to_path_buf()),
        application_path: Some(app.to_path_buf()),
        version: Some(version.into()),
        url_schemes: vec!["http".into(), "https".into()],
        framework_hint: Some("Chromium".into()),
        origin: CandidateOrigin::LaunchServices,
        trust: CandidateTrust::Registered,
        launch_block: None,
        signature: SignatureInfo {
            state: SignatureState::AdHoc,
            identifier: Some("Google Chrome for Testing".into()),
            publisher: None,
        },
    };
    let input = DiscoveryInput {
        applications: vec![
            make(&a_app, &a_exe, "159.0.1"),
            make(&b_app, &b_exe, "160.0.1"),
        ],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let b = Browser::new_with_discovery_and_config(
        e,
        tmp.path().join("profile"),
        BrowserConfiguration::default(),
        input.clone(),
    );
    b.refresh_discovery();
    let report = b.discovery_snapshot();
    let cft: Vec<_> = report
        .browsers
        .iter()
        .filter(|x| x.product == Some(BrowserProduct::Chrome))
        .collect();
    assert_eq!(cft.len(), 2, "two installs stay separate candidates");
    let ids: Vec<&str> = cft.iter().map(|x| x.id.as_str()).collect();
    assert_ne!(ids[0], ids[1]);
    let second = report
        .select_candidate_id(&cft[1].id)
        .expect("exact candidate id selected");
    assert_eq!(second.id, cft[1].id);
    let config = BrowserConfiguration {
        default: Some(cft[1].id.clone()),
        custom: Vec::new(),
    };
    let configured = Browser::new_with_discovery_and_config(
        env(tmp.path()),
        tmp.path().join("profile2"),
        config,
        DiscoveryInput {
            applications: input.applications.clone(),
            default_browser_bundle: None,
            default_desktop_id: None,
        },
    );
    configured.refresh_discovery();
    let target = configured.resolve_target(None).unwrap();
    assert_eq!(target.candidate.id, cft[1].id);
    assert_eq!(target.source.as_str(), "configured as [browser].default");
}

#[cfg(unix)]
#[tokio::test]
async fn failed_protocol_launch_is_classified_and_identity_change_invalidates_state() {
    let tmp = TempDir::new("verify-fail");
    let e = env(tmp.path());
    let (browser, exe, _root) = script_browser(e, "#!/bin/sh\nexit 7\n");
    let id = "custom-browser".to_string();
    let result = browser
        .test_candidate(BrowserSelection::Candidate(id.clone()), None)
        .await;
    match result {
        VerificationResult::Failed(failure) => {
            assert_eq!(
                failure.kind,
                VerificationFailureKind::ProcessExited,
                "{failure:?}"
            );
            assert!(
                failure.message.contains('7') || failure.message.contains("exit"),
                "{failure:?}"
            );
        }
        other => panic!("exiting program must not verify: {other:?}"),
    }
    assert!(matches!(
        browser.verification_state(&id),
        VerificationState::Failed(_)
    ));
    // A first real navigate fails with the same typed launch failure, not a
    // collapsed "not installed" error, and leaves no live session.
    let err = browser
        .navigate(&BrowserSessionId::new("s"), None, "http://127.0.0.1:9/")
        .await
        .expect_err("cannot navigate with a program that exits");
    assert!(matches!(err, BrowserError::LaunchExited { .. }), "{err:?}");
    assert!(!browser.has_live_session().await);

    // Replacing the executable invalidates the recorded verification.
    write_exe(&exe, "#!/bin/sh\nexit 9\n# replaced\n");
    browser.refresh_discovery();
    match browser.verification_state(&id) {
        VerificationState::Unverified { reason } => {
            assert!(
                reason.is_some(),
                "changed identity must explain re-verification"
            );
        }
        other => panic!("replaced executable must not keep its old verification: {other:?}"),
    }
    let again = browser
        .test_candidate(BrowserSelection::Candidate(id.clone()), None)
        .await;
    match again {
        VerificationResult::Failed(failure) => {
            assert_eq!(failure.kind, VerificationFailureKind::ProcessExited);
            assert!(failure.message.contains('9'), "{failure:?}");
        }
        other => panic!("replacement still exits: {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_verification_cleans_process_and_isolated_profile() {
    let tmp = TempDir::new("verify-cancel");
    let e = env(tmp.path());
    let pid_file = tmp.path().join("child.pid");
    let body = format!(
        "#!/bin/sh\n/bin/sleep 60 &\necho $! > '{}'\nwait\n",
        pid_file.display()
    );
    let (browser, _exe, _root) = script_browser(e, &body);
    let id = "custom-browser".to_string();
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        cancel.cancel();
    });
    let result = browser
        .test_candidate(BrowserSelection::Candidate(id.clone()), Some(token))
        .await;
    match result {
        VerificationResult::Failed(failure) => {
            assert_eq!(
                failure.kind,
                VerificationFailureKind::Cancelled,
                "{failure:?}"
            );
        }
        other => panic!("cancelled verification must report cancellation: {other:?}"),
    }
    match browser.verification_state(&id) {
        VerificationState::Failed(failure) => {
            assert_eq!(
                failure.kind,
                VerificationFailureKind::Cancelled,
                "{failure:?}"
            );
        }
        other => panic!("cancelled verification must be recorded for the candidate: {other:?}"),
    }
    // The shell child that was spawned (and its sleep) must be gone.
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap_or_default()
        .trim()
        .parse()
        .unwrap_or(0);
    if pid > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        #[cfg(unix)]
        {
            let alive = unsafe { libc::kill(pid, 0) == 0 };
            if alive {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            assert!(!alive, "cancelled verification left child {pid} alive");
        }
    }
    // The temporary profile under profile/verification must be removed.
    let verify_root = tmp.path().join("state/browser/profile/verification");
    let leftovers: Vec<_> = std::fs::read_dir(&verify_root)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "isolated probe profile must be cleaned: {leftovers:?}"
    );
}

#[test]
fn hot_configuration_changes_apply_without_rebuilding_the_handle() {
    let tmp = TempDir::new("hot");
    let e = env(tmp.path());
    let app = tmp.path().join("Apps/Brave Browser.app");
    let exe = app.join("Contents/MacOS/Brave Browser");
    write_exe(&exe, "#!/bin/sh\nexit 7\n");
    let input = DiscoveryInput {
        applications: vec![OsApplication {
            bundle_id: Some("com.brave.Browser".into()),
            desktop_id: None,
            display_name: "Brave Browser".into(),
            executable: Some(exe.clone()),
            application_path: Some(app.clone()),
            version: Some("1.80.0".into()),
            url_schemes: vec!["http".into(), "https".into()],
            framework_hint: Some("Chromium".into()),
            origin: CandidateOrigin::LaunchServices,
            trust: CandidateTrust::Registered,
            launch_block: None,
            signature: SignatureInfo {
                state: SignatureState::Valid,
                identifier: Some("com.brave.Browser".into()),
                publisher: Some("TEAMBRAVE".into()),
            },
        }],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let custom_exe = tmp.path().join("Custom/Executable");
    write_exe(&custom_exe, "#!/bin/sh\nexit 8\n");
    let browser = Browser::new_with_discovery_and_config(
        e,
        tmp.path().join("profile"),
        BrowserConfiguration::default(),
        input,
    );
    browser.refresh_discovery();
    let first = browser.resolve_target(None).expect("auto generic");
    assert_eq!(first.candidate.display_name, "Brave Browser");
    assert_eq!(first.source.as_str(), "the host automation default");

    let custom = BrowserConfiguration {
        default: Some("my-custom".into()),
        custom: vec![CustomBrowser {
            id: "my-custom".into(),
            name: "My Custom".into(),
            executable: custom_exe.clone(),
            application_path: None,
        }],
    };
    browser.set_configuration(custom.clone());
    let target = browser
        .resolve_target(None)
        .expect("configured custom after hot apply");
    assert_eq!(target.candidate.id, "my-custom");
    assert_eq!(target.candidate.display_name, "My Custom");
    assert_eq!(target.source.as_str(), "configured as [browser].default");
    let report = browser.discovery_snapshot();
    assert_eq!(
        report.browsers.len(),
        2,
        "auto candidate and manual candidate coexist"
    );
}
