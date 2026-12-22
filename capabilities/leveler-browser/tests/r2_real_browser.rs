//! R2 real third-party / open-candidate acceptance (opt-in).
//!
//! ```text
//! LEVELER_R2_BROWSER_ACCEPTANCE=1 \
//! LEVELER_R2_BROWSER_EXE="/path/Brave Browser.app/Contents/MacOS/Brave Browser" \
//! LEVELER_R2_BROWSER_APP="/path/Brave Browser.app" \
//! LEVELER_R2_BROWSER_NAME="Brave Browser" \
//! cargo test -p leveler-browser --test r2_real_browser -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Uses the production System discovery path plus an explicitly configured
//! manual candidate (no new BrowserProduct, no product-specific backend).

mod support;

use std::path::PathBuf;

use leveler_browser::{
    Act, Browser, BrowserConfiguration, BrowserSelection, BrowserSessionId, BrowserStatus,
    CustomBrowser, InspectKind, InspectReport, VerificationResult, VerificationState,
};
use support::{LocalServer, ref_for};

fn required_env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("BLOCKED: {name} is required for R2 real-browser acceptance"))
}

fn env(root: &std::path::Path) -> leveler_core::EnvSnapshot {
    let home = root.join("home");
    let tmp = root.join("tmp");
    let _ = std::fs::create_dir_all(&home);
    let _ = std::fs::create_dir_all(&tmp);
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(key, _)| {
            let name = key.to_string_lossy();
            !matches!(name.as_ref(), "HOME" | "TMPDIR" | "TMP" | "TEMP")
        })
        .collect();
    vars.push(("HOME".into(), home.into_os_string()));
    vars.push(("TMPDIR".into(), tmp.clone().into_os_string()));
    vars.push(("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()));
    leveler_core::EnvSnapshot::new(vars, root.to_path_buf(), tmp)
}

struct Fixture {
    root: PathBuf,
    browser: Browser,
    candidate_id: String,
    marker: Option<String>,
}

impl Fixture {
    fn new(label: &str) -> Self {
        assert_eq!(
            std::env::var("LEVELER_R2_BROWSER_ACCEPTANCE").as_deref(),
            Ok("1"),
            "BLOCKED: set LEVELER_R2_BROWSER_ACCEPTANCE=1 to run real browser acceptance"
        );
        let exe = PathBuf::from(required_env("LEVELER_R2_BROWSER_EXE"));
        let app = std::env::var("LEVELER_R2_BROWSER_APP")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let name =
            std::env::var("LEVELER_R2_BROWSER_NAME").unwrap_or_else(|_| "Real Browser".to_string());
        let root = std::env::temp_dir().join(format!(
            "leveler-r2-real-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let candidate_id = "real-candidate".to_string();
        let config = BrowserConfiguration {
            default: None,
            custom: vec![CustomBrowser {
                id: candidate_id.clone(),
                name,
                executable: exe,
                application_path: app,
            }],
        };
        let browser =
            Browser::new_with_config(env(&root), root.join("state/browser/profile"), config);
        Self {
            root,
            browser,
            candidate_id,
            marker: std::env::var("LEVELER_R2_BROWSER_PROCESS_MARKER")
                .ok()
                .filter(|s| !s.is_empty()),
        }
    }

    fn marker_count(&self) -> usize {
        let Some(marker) = &self.marker else {
            return 0;
        };
        let out = std::process::Command::new("ps")
            .args(["-Ao", "comm="])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|line| line.contains(marker))
            .count()
    }

    async fn finish(&self) -> usize {
        self.browser.shutdown().await;
        let count = self.marker_count();
        let _ = std::fs::remove_dir_all(&self.root);
        count
    }
}

fn page(body: &str) -> String {
    format!("<!doctype html><html><head><title>R2 Fixture</title></head><body>{body}</body></html>")
}

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_R2_BROWSER_ACCEPTANCE=1"]
async fn real_open_candidate_verification_real_use_and_page_operations() {
    {
        let fixture = Fixture::new("verify");
        let before_procs = fixture.marker_count();
        let candidate = BrowserSelection::Candidate(fixture.candidate_id.clone());

        // 1. On-demand test connection through the generic protocol probe.
        let first = fixture
            .browser
            .test_candidate(candidate.clone(), None)
            .await;
        let fact = match &first {
            VerificationResult::Verified(fact) | VerificationResult::Partial(fact) => fact.clone(),
            other => panic!("generic CDP verification failed: {other:?}"),
        };
        assert_eq!(fact.protocol, "cdp");
        assert!(!fact.via_live_session);
        assert!(fact.capabilities.supports("navigate"));
        assert!(fact.capabilities.supports("snapshot"));
        println!(
            "R2_REAL_VERIFIED {} {} protocol={} version={:?} partial={}",
            fact.candidate_id,
            fact.identity.signature.as_str(),
            fact.protocol,
            fact.version,
            fact.capabilities.is_partial()
        );
        for cap in &fact.capabilities.facts {
            println!("CAP {} {}", cap.name, cap.state.as_str());
        }
        // Isolated temp profile cleaned after verification.
        let leftover: Vec<_> =
            std::fs::read_dir(fixture.root.join("state/browser/profile/verification"))
                .map(|entries| entries.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
        assert!(
            leftover.is_empty(),
            "probe profile left behind: {leftover:?}"
        );
        assert_eq!(
            fixture.marker_count(),
            before_procs,
            "verification left a browser process"
        );

        // 2. Explicit user retest performs a fresh isolated verification of
        // the same identity (D06) and records a fresh fact.
        let second = fixture
            .browser
            .test_candidate(candidate.clone(), None)
            .await;
        let fact2 = match &second {
            VerificationResult::Verified(fact) | VerificationResult::Partial(fact) => fact.clone(),
            other => panic!("retest verification failed: {other:?}"),
        };
        assert_eq!(fact.fingerprint, fact2.fingerprint);
        assert!(fact2.verified_at_ms >= fact.verified_at_ms);
        assert!(!fact2.via_live_session);
        assert_eq!(
            fixture.marker_count(),
            before_procs,
            "retest left a browser process"
        );

        // 3. Cache reuse: the verified fact from test connection is reused by
        // first real use on the same handle instead of running another probe.
        let cached_server = LocalServer::start(
            [(
                "/form",
                page(r#"<h1>R2 Form</h1><label for="n">Name</label><input id="n"><div id="out">saved</div>"#),
            )]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        );
        let cached_session = BrowserSessionId::new("r2-cached");
        fixture
            .browser
            .navigate_selection(
                &cached_session,
                Some(candidate.clone()),
                &format!("{}/form", cached_server.base),
            )
            .await
            .expect("navigate using cached verification");
        match fixture.browser.verification_state(&fixture.candidate_id) {
            VerificationState::Verified(stored) | VerificationState::Partial(stored) => {
                assert!(
                    !stored.via_live_session,
                    "cached fact from test connection must be reused, not replaced by a probe"
                );
                println!("R2_REAL_CACHE_REUSE after test connection");
            }
            other => panic!("expected cached verification: {other:?}"),
        }
        fixture.browser.shutdown().await;
        let _ = std::fs::remove_dir_all(&fixture.root);
    }
    // 3. First real use on a FRESH handle must verify on the live session
    // (visible as via_live_session=true) without a second browser launch.
    let fresh = Fixture::new("live");
    let before_procs = fresh.marker_count();
    let candidate = BrowserSelection::Candidate(fresh.candidate_id.clone());
    let session = BrowserSessionId::new("r2-real");
    let server = LocalServer::start(
        [
            ("/form", page(
                r#"<h1>R2 Form</h1>
                   <label for="n">Name</label><input id="n">
                   <select id="r"><option>reader</option><option>admin</option></select>
                   <button id="go" onclick="fetch('/api?name=' + encodeURIComponent(document.getElementById('n').value)).then(r => r.text()).then(t => { document.getElementById('out').textContent = 'saved ' + t; console.warn('r2-warn'); }); setTimeout(function(){ throw new Error('r2-page-error'); }, 0);">Submit</button>
                   <div id="out">empty</div>
                   <script>fetch('http://127.0.0.1:9/unreachable').catch(function(){});</script>"#,
            )),
            ("/api", "accepted".to_string()),
            ("/second", page(r#"<h1>Second</h1><div>second page</div>"#)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
    );
    let url = format!("{}/form", server.base);
    fresh
        .browser
        .navigate_selection(&session, Some(candidate.clone()), &url)
        .await
        .expect("first real navigate on open candidate");
    match fresh.browser.status().await {
        BrowserStatus::Live {
            browser,
            capabilities,
        } => {
            assert_eq!(browser.candidate, fresh.candidate_id);
            assert_eq!(
                browser.product, None,
                "real third-party target is an open candidate"
            );
            assert_eq!(browser.protocol, "cdp");
            assert!(capabilities.supports("navigate"));
            println!("R2_REAL_LIVE {}", browser);
        }
        other => panic!("expected live session: {other:?}"),
    }
    match fresh.browser.verification_state(&fresh.candidate_id) {
        VerificationState::Verified(fact) | VerificationState::Partial(fact) => {
            assert!(
                fact.via_live_session,
                "first-use verification must reuse the live launch, not a second probe process"
            );
            println!("R2_REAL_FIRST_USE_CACHE_HIT via_live_session=true");
        }
        other => panic!("live first use must record verification: {other:?}"),
    }

    // 4. Real page operations: snapshot, fill, select, click, async update,
    // console/page-error/network observation, screenshot, tabs, stale ref.
    let snap = fresh
        .browser
        .snapshot(&session, None)
        .await
        .expect("snapshot");
    let field = format!("[{}]", ref_for(&snap.text, "textbox").expect("textbox ref"));
    let role = ref_for(&snap.text, "combobox").expect("combobox ref");
    let button = ref_for(&snap.text, "button \"Submit\"").expect("button ref");
    fresh
        .browser
        .act(
            &session,
            None,
            Act::Fill {
                r#ref: &field,
                text: "ada",
            },
        )
        .await
        .expect("fill");
    fresh
        .browser
        .act(
            &session,
            None,
            Act::Select {
                r#ref: &role,
                values: &["admin".to_string()],
            },
        )
        .await
        .expect("select");
    fresh
        .browser
        .act(&session, None, Act::Click { r#ref: &button })
        .await
        .expect("click");
    let mut after = fresh
        .browser
        .snapshot(&session, None)
        .await
        .expect("snapshot after");
    for _ in 0..10 {
        if after.text.contains("saved accepted") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        after = fresh
            .browser
            .snapshot(&session, None)
            .await
            .expect("snapshot poll");
    }
    assert!(
        after.text.contains("saved accepted"),
        "async page update missing:\n{}",
        after.text
    );
    let console = fresh
        .browser
        .inspect(&session, None, InspectKind::Console)
        .await
        .expect("console inspect");
    match console {
        InspectReport::Console(entries) => {
            assert!(
                entries.iter().any(|e| e.text.contains("r2-warn")
                    || e.level == "warning"
                    || e.level == "error"),
                "console entries: {entries:?}"
            );
        }
        other => panic!("unexpected console report: {other:?}"),
    }
    let errors = fresh
        .browser
        .inspect(&session, None, InspectKind::PageErrors)
        .await
        .expect("page errors inspect");
    match errors {
        InspectReport::Console(entries) => {
            assert!(
                entries.iter().any(|e| e.text.contains("r2-page-error")),
                "page errors: {entries:?}"
            );
        }
        other => panic!("unexpected page-error report: {other:?}"),
    }
    let network = fresh
        .browser
        .inspect(&session, None, InspectKind::Network)
        .await
        .expect("network inspect");
    match network {
        InspectReport::Network(rows) => {
            assert!(
                rows.iter()
                    .any(|r| r.url.contains("/api") && r.status == Some(200)),
                "{rows:?}"
            );
            assert!(
                rows.iter()
                    .any(|r| r.failure.is_some() || r.url.contains("127.0.0.1:9")),
                "failed request must be observed: {rows:?}"
            );
        }
        other => panic!("unexpected network report: {other:?}"),
    }
    let image = fresh
        .browser
        .screenshot(&session, None)
        .await
        .expect("screenshot");
    assert!(image.len() > 100, "screenshot data too small");
    // New tab + select + list + stale ref + close.
    let second_tab = fresh.browser.new_tab(&session).await.expect("new tab");
    fresh
        .browser
        .navigate_selection(&session, None, &format!("{}/second", server.base))
        .await
        .expect("navigate second tab");
    let tabs = fresh.browser.tabs(&session).await.expect("tabs");
    assert!(
        tabs.iter().any(|t| t.tab == second_tab),
        "new tab missing: {tabs:?}"
    );
    let stale = fresh
        .browser
        .act(
            &session,
            Some(second_tab.clone()),
            Act::Click { r#ref: &button },
        )
        .await
        .expect_err("ref from previous page must be stale");
    assert!(
        matches!(
            stale,
            leveler_browser::BrowserError::RefStale(_)
                | leveler_browser::BrowserError::TabClosed(_)
        ),
        "{stale:?}"
    );
    fresh
        .browser
        .close_tab(&session, &second_tab)
        .await
        .expect("close tab");
    fresh
        .browser
        .close_tab(&session, &raw_single_tab(&fresh, &session).await)
        .await
        .ok();
    println!("R2_REAL_PAGE_OPS_OK");
    let after_procs = fresh.finish().await;
    assert_eq!(
        after_procs, before_procs,
        "real browser process tree survived shutdown"
    );
}

async fn raw_single_tab(fixture: &Fixture, session: &BrowserSessionId) -> leveler_browser::TabId {
    fixture
        .browser
        .tabs(session)
        .await
        .ok()
        .and_then(|tabs| tabs.into_iter().next().map(|t| t.tab))
        .unwrap_or_else(|| leveler_browser::TabId::new("tab-missing"))
}
