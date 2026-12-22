//! Real macOS Launch Services discovery acceptance (opt-in).
//!
//! Run only on the real machine:
//! `LEVELER_BROWSER_DISCOVERY_ACCEPTANCE=1 cargo test -p leveler-browser --test discovery_macos -- --ignored --nocapture`
//! The deterministic discovery contracts live in `selection.rs` and unit tests.

use std::path::Path;

use leveler_browser::{
    BrowserProduct, CandidateOrigin, CandidateStatus, CandidateTrust, SignatureState, discover_all,
};

fn chrome_process_count() -> usize {
    let out = std::process::Command::new("ps")
        .args(["-Ao", "comm="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains("Google Chrome for Testing") || l.contains("safaridriver"))
        .count()
}

#[test]
#[ignore = "real macOS Launch Services discovery acceptance; set LEVELER_BROWSER_DISCOVERY_ACCEPTANCE=1"]
fn macos_launch_services_real_discovery_is_read_only_and_layered() {
    assert_eq!(
        std::env::var("LEVELER_BROWSER_DISCOVERY_ACCEPTANCE").as_deref(),
        Ok("1"),
        "BLOCKED: explicit real macOS discovery acceptance was not requested"
    );
    let env = leveler_core::EnvSnapshot::new(
        std::env::vars_os(),
        std::env::current_dir().unwrap_or_default(),
        std::env::temp_dir(),
    );
    let before = chrome_process_count();
    let report = discover_all(&env);
    for _ in 0..4 {
        let _ = discover_all(&env);
    }
    let after = chrome_process_count();
    assert_eq!(before, after, "discovery spawned a browser process");

    assert!(
        report.default_browser.is_some(),
        "macOS default handler must be observable"
    );
    for forbidden in ["iTerm", "Downie", "ima.copilot", "cmux", "DoubaoWork"] {
        assert!(
            !report.browsers.iter().any(|b| b.display_name == forbidden),
            "non-browser handler {forbidden} must be filtered: {:?}",
            report
                .browsers
                .iter()
                .map(|b| &b.display_name)
                .collect::<Vec<_>>()
        );
    }

    // On this repository's macOS acceptance machine Chrome for Testing is
    // installed; Launch Services resolves it, including the nonstandard
    // dogfood installation path.
    if Path::new("/Applications/Google Chrome for Testing.app/Contents/Info.plist").exists()
        || Path::new("/Users/mengmian/Develop/app/dengmengmian/dogfood/.local/harnesses/browser/chrome-mac-arm64/Google Chrome for Testing.app/Contents/Info.plist").exists()
    {
        let cft: Vec<_> = report
            .browsers
            .iter()
            .filter(|b| b.display_name == "Google Chrome for Testing")
            .collect();
        assert!(!cft.is_empty(), "Launch Services must discover Chrome for Testing");
        assert!(cft.iter().any(|b| b.origin == CandidateOrigin::LaunchServices && b.trust == CandidateTrust::Registered));
        assert!(cft.iter().any(|b| b.product == Some(BrowserProduct::Chrome)
            && b.status == CandidateStatus::Candidate
            && b.auto_eligible));
        assert!(cft.iter().any(|b| b
            .application_path
            .as_ref()
            .is_some_and(|p| p.to_string_lossy().contains("dogfood"))),
            "the nonstandard dogfood installation must be discovered through Launch Services: {cft:?}");
    }

    if Path::new("/Applications/Firefox Developer Edition.app/Contents/Info.plist").exists() {
        let firefox = report.browsers.iter().find(|b| b.display_name == "Firefox");
        assert!(
            firefox
                .is_some_and(|b| b.status == CandidateStatus::Unsupported && b.product.is_none()),
            "Firefox is discovered but not natively supported"
        );
        assert!(
            firefox
                .is_some_and(|b| b.identity.signature == SignatureState::Valid
                    && b.identity.publisher.is_some()),
            "Firefox has a real Developer ID signature: {firefox:?}"
        );
    }
    if Path::new("/Applications/ego lite.app/Contents/Info.plist").exists() {
        let ego = report
            .browsers
            .iter()
            .find(|b| b.display_name == "ego lite");
        assert!(
            ego.is_some_and(|b| b.status == CandidateStatus::Unsupported && b.product.is_none()),
            "ego lite is discovered but never treated as native CDP"
        );
        assert!(
            ego.is_some_and(|b| b.identity.signature == SignatureState::Valid
                && b.identity.publisher.as_deref() == Some("JGQLC6YQYJ")),
            "ego lite reports its real publisher identity: {ego:?}"
        );
    }
    if let Some(safari) = report
        .browsers
        .iter()
        .find(|b| b.product == Some(BrowserProduct::Safari))
    {
        assert!(
            !safari.auto_eligible,
            "Safari stays opt-in even when it is the macOS default"
        );
    }
    let auto = report.automation_default();
    assert!(
        auto.is_some(),
        "a supported auto-selectable candidate should exist on this machine: {:?}",
        report.browsers
    );
    assert_ne!(auto.unwrap().product, Some(BrowserProduct::Safari));

    println!("REAL_MACOS_DISCOVERY default={:?}", report.default_browser);
    for b in &report.browsers {
        println!(
            "candidate id={} label={} product={:?} origin={:?} trust={:?} status={:?} auto={} os_default={} version={:?} signature={} publisher={:?} path={:?} reason={:?}",
            b.id,
            b.display_name,
            b.product,
            b.origin,
            b.trust,
            b.status,
            b.auto_eligible,
            b.is_os_default,
            b.version,
            b.identity.signature.as_str(),
            b.identity.publisher,
            b.application_path.as_ref().or(b.executable.as_ref()),
            b.reason
        );
    }
    println!("summary: {}", report.candidates_summary());
}
