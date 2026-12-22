//! Live browser acceptance, against a REAL browser.
//!
//! Opt-in by design (§42): a plain `cargo test --workspace` must never be able
//! to imply that browser acceptance passed. Set the product to drive and run
//! the suite explicitly:
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome  cargo test -p leveler-browser --test acceptance -- --test-threads=1
//! LEVELER_BROWSER_ACCEPTANCE=safari  cargo test -p leveler-browser --test acceptance -- --test-threads=1
//! ```
//!
//! The real-browser tests are `#[ignore]`d by default so a plain workspace test
//! run can never report browser acceptance as passed. Run them explicitly with
//! `--ignored` and `LEVELER_BROWSER_ACCEPTANCE=<product>`; at run time a missing
//! browser or prerequisite fails loudly as BLOCKED instead of printing a
//! SKIP that looks like a pass.
//!
//! Each test owns a unique temp profile and an ephemeral fixture port, so
//! nothing is shared between tests or between runs (§41).

mod support;

use std::collections::HashMap;
use std::path::PathBuf;

use leveler_browser::{Act, Browser, BrowserProduct, BrowserSessionId, InspectKind, InspectReport};
use support::{LocalServer, ref_for};

/// The product this run drives, or `None` when acceptance was not requested.
fn requested() -> BrowserProduct {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE").unwrap_or_else(|_| {
        panic!("BLOCKED: LEVELER_BROWSER_ACCEPTANCE is unset; real-browser acceptance must be requested explicitly")
    });
    BrowserProduct::parse(&raw).unwrap_or_else(|| {
        panic!("LEVELER_BROWSER_ACCEPTANCE={raw} is not a browser CodeLeveler drives")
    })
}

/// The frozen host environment for an explicit acceptance run. Integration
/// tests do not inherit an installed process snapshot, so capture the real
/// process environment here rather than using the empty library-default snapshot.
fn acceptance_env() -> leveler_core::EnvSnapshot {
    leveler_core::EnvSnapshot::new(
        std::env::vars_os(),
        std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir()),
        std::env::temp_dir(),
    )
}

/// A browser handle over a private profile. A missing product/prerequisite
/// fails as BLOCKED: an explicit acceptance run must not pass by skipping.
fn browser(test: &str) -> Option<(Browser, BrowserProduct, PathBuf)> {
    let product = requested();
    let env = acceptance_env();
    if let Err(e) = leveler_browser::availability(&env, product) {
        panic!("BLOCKED {test}: {product} is not drivable here — {e}");
    }
    let profile = std::env::temp_dir().join(format!(
        "leveler-browser-acceptance-{}-{}",
        std::process::id(),
        test
    ));
    let _ = std::fs::remove_dir_all(&profile);
    // The product is passed EXPLICITLY on every navigate, so this suite tests
    // the product it says it tests and never inherits another selection source.
    Some((Browser::new(env, profile.clone(), None), product, profile))
}

fn session() -> BrowserSessionId {
    BrowserSessionId::new("acceptance")
}

/// The first navigate of a test, which is also where a browser is started.
///
/// A browser process on a loaded runner can stop answering its first
/// navigation: the protocol connection is up, but `Page.navigate` never
/// returns. That is an environment failure rather than a product result, so
/// one fresh browser process is tried before the test fails. The attempt is
/// printed, so a test that needed it never reads as a first-try pass.
///
/// A prerequisite only the user can satisfy — Safari's Remote Automation
/// toggle — surfaces as a loud BLOCKED failure; it never turns into a silent
/// skip that looks like a pass.
async fn started(
    b: &Browser,
    s: &BrowserSessionId,
    p: BrowserProduct,
    url: &str,
    test: &str,
) -> bool {
    match b.navigate(s, Some(p), url).await {
        Ok(_) => true,
        Err(leveler_browser::BrowserError::Unavailable(why)) => {
            panic!("BLOCKED {test}: {why}")
        }
        Err(e @ leveler_browser::BrowserError::Timeout { .. }) => {
            println!("RETRY {test}: first navigate did not answer: {e}");
            b.shutdown().await;
            match b.navigate(s, Some(p), url).await {
                Ok(_) => true,
                Err(leveler_browser::BrowserError::Unavailable(why)) => {
                    panic!("BLOCKED {test} after retry: {why}")
                }
                Err(e) => panic!("{test}: navigate failed after one retry: {e}"),
            }
        }
        Err(e) => panic!("{test}: navigate failed: {e}"),
    }
}

fn page(body: &str) -> String {
    format!("<!doctype html><html><head><title>Fixture</title></head><body>{body}</body></html>")
}

fn routes(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ── B1: interaction ─────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn b1_click_changes_the_page() {
    let Some((b, product, profile)) = browser("b1") else {
        return;
    };
    let server = LocalServer::start(routes(&[(
        "/",
        page(
            r#"<h1>Counter</h1><div id="out">idle</div>
               <button onclick="document.getElementById('out').textContent='clicked'">Run</button>"#,
        ),
    )]));
    let s = session();

    if !started(&b, &s, product, &server.base, "b1").await {
        return;
    }
    let before = b.snapshot(&s, None).await.expect("snapshot");
    assert!(
        before.text.contains("idle"),
        "fixture text:\n{}",
        before.text
    );
    let r = ref_for(&before.text, "button \"Run\"").expect("a ref for the button");

    let click = b
        .act(&s, None, Act::Click { r#ref: &r })
        .await
        .expect("click");
    assert_eq!(
        click.new_tab, None,
        "an ordinary click must not adopt Chrome's startup tab as a popup"
    );

    let after = b.snapshot(&s, None).await.expect("snapshot");
    assert!(
        after.text.contains("clicked"),
        "DOM did not change:\n{}",
        after.text
    );
    assert!(
        after.generation > before.generation,
        "every snapshot mints a new generation"
    );
    println!("PASS b1 {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── B2: form ────────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn b2_fill_and_submit_a_form() {
    let Some((b, product, profile)) = browser("b2") else {
        return;
    };
    let server = LocalServer::start(routes(&[(
        "/",
        page(
            r#"<h1>Sign in</h1>
               <label for="u">Username</label><input id="u">
               <select id="role"><option>reader</option><option>admin</option></select>
               <div id="out">empty</div>
               <button onclick="document.getElementById('out').textContent =
                 'hello ' + document.getElementById('u').value + ' as ' +
                 document.getElementById('role').value">Save</button>"#,
        ),
    )]));
    let s = session();

    if !started(&b, &s, product, &server.base, "b2").await {
        return;
    }
    let snap = b.snapshot(&s, None).await.expect("snapshot");
    // Exercise the token exactly as the model sees it in the snapshot.
    let field = format!(
        "[{}]",
        ref_for(&snap.text, "textbox").expect("a ref for the textbox")
    );
    let role = ref_for(&snap.text, "combobox").expect("a ref for the select");

    b.act(
        &s,
        None,
        Act::Fill {
            r#ref: &field,
            text: "ada",
        },
    )
    .await
    .expect("fill");
    b.act(
        &s,
        None,
        Act::Select {
            r#ref: &role,
            values: &["admin".to_string()],
        },
    )
    .await
    .expect("select");

    // The refs above came from `snap`; acting does not supersede them, so the
    // button ref from the same snapshot is still the current generation.
    let button = ref_for(&snap.text, "button \"Save\"").expect("a ref for the button");
    b.act(&s, None, Act::Click { r#ref: &button })
        .await
        .expect("click");

    let after = b.snapshot(&s, None).await.expect("snapshot");
    assert!(
        after.text.contains("hello ada as admin"),
        "form did not submit what was entered:\n{}",
        after.text
    );
    println!("PASS b2 {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── B3: navigation + state ──────────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn b3_state_survives_navigation() {
    let Some((b, product, profile)) = browser("b3") else {
        return;
    };
    let server = LocalServer::start(routes(&[
        (
            "/a",
            page(r#"<h1>A</h1><script>localStorage.setItem('token','pear')</script>"#),
        ),
        (
            "/b",
            page(
                r#"<h1>B</h1><div id="out">none</div>
                   <script>document.getElementById('out').textContent =
                     'token=' + (localStorage.getItem('token') || 'none')</script>"#,
            ),
        ),
    ]));
    let s = session();

    let page_a = format!("{}/a", server.base);
    if !started(&b, &s, product, &page_a, "b3").await {
        return;
    }
    let a = b.snapshot(&s, None).await.expect("snapshot A");
    let stale = ref_for(&a.text, "heading").expect("a ref on page A");

    let outcome = b
        .navigate(&s, Some(product), &format!("{}/b", server.base))
        .await
        .expect("navigate B");
    assert!(outcome.url.ends_with("/b"), "url: {}", outcome.url);

    let after = b.snapshot(&s, None).await.expect("snapshot B");
    assert!(
        after.text.contains("token=pear"),
        "state did not survive the navigation:\n{}",
        after.text
    );

    // A ref minted on page A must be mechanically stale on page B, never
    // retargeted onto B's similar-looking heading.
    let err = b
        .act(&s, None, Act::Click { r#ref: &stale })
        .await
        .expect_err("a ref from the previous page must not resolve");
    assert!(
        err.to_string().contains("stale"),
        "expected a stale ref, got: {err}"
    );
    println!("PASS b3 {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── network: localhost and the public internet are both reachable ───────────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn localhost_is_reachable() {
    let Some((b, product, profile)) = browser("localhost") else {
        return;
    };
    let server = LocalServer::start(routes(&[("/", page("<h1>dev server</h1>"))]));
    let s = session();
    if !started(&b, &s, product, &server.base, "localhost").await {
        return;
    }
    let snap = b.snapshot(&s, None).await.expect("snapshot");
    assert!(snap.text.contains("dev server"), "{}", snap.text);
    println!("PASS localhost {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

/// The browser is a network-authorised capability: the public internet is
/// reachable, with no per-request gate to satisfy.
#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn the_public_internet_is_reachable() {
    let Some((b, product, profile)) = browser("public") else {
        return;
    };
    let s = session();
    let outcome = match b.navigate(&s, Some(product), "https://example.com/").await {
        Ok(o) => o,
        Err(leveler_browser::BrowserError::Unavailable(why)) => {
            panic!("BLOCKED public: {why}")
        }
        Err(e) => panic!("the public internet must be reachable: {e}"),
    };
    assert!(
        outcome.url.starts_with("https://example.com"),
        "{}",
        outcome.url
    );
    let snap = b.snapshot(&s, None).await.expect("snapshot");
    // The document title, not the body: example.com belongs to IANA and its
    // copy changes without notice. On 2026-09-29 they dropped the
    // `<h1>Example Domain</h1>` heading and added `/s.js`, which rewrites every
    // `<p>` as one `<span>` per character; the body no longer contains this
    // string, and its runs arrive split. The title is the part of a real public
    // page this test is entitled to rely on.
    assert!(
        snap.title.to_lowercase().contains("example domain"),
        "the page did not load:\ntitle: {}\n{}",
        snap.title,
        snap.text
    );
    println!("PASS public-internet {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── metadata target guard ───────────────────────────────────────────────────

/// The navigation-target guard survives a real browser: a literal metadata
/// target is refused before the page is navigated, a link click that lands on
/// metadata is refused and reset to about:blank, and a local server redirect
/// toward metadata is blocked. The same live session and localhost navigation
/// must keep working afterwards.
#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn metadata_navigation_guard_blocks_literal_click_and_redirect() {
    let Some((b, product, profile)) = browser("metadata") else {
        return;
    };
    let server = LocalServer::start(routes(&[(
        "/",
        page(
            r#"<h1>Guard</h1>
               <a href="http://169.254.169.254/latest/meta-data/">metadata link</a>"#,
        ),
    )]));
    let s = session();
    if !started(&b, &s, product, &server.base, "metadata").await {
        return;
    }

    // Literal target is refused before navigation; the existing session stays live.
    let err = b
        .navigate(
            &s,
            Some(product),
            "http://169.254.169.254/latest/meta-data/",
        )
        .await
        .expect_err("literal metadata navigation must be denied");
    assert!(
        matches!(err, leveler_browser::BrowserError::Denied(_)),
        "{err:?}"
    );
    assert!(matches!(
        b.status().await,
        leveler_browser::BrowserStatus::Live { .. }
    ));

    // A click whose outcome is a metadata URL is refused and the page reset.
    let snap = b.snapshot(&s, None).await.expect("snapshot");
    let link = ref_for(&snap.text, "link").expect("a ref for the metadata link");
    let err = b
        .act(&s, None, Act::Click { r#ref: &link })
        .await
        .expect_err("clicking a metadata link must be denied");
    assert!(
        matches!(err, leveler_browser::BrowserError::Denied(_)),
        "{err:?}"
    );
    let cleared = b.snapshot(&s, None).await.expect("snapshot after reset");
    assert!(
        !cleared.url.contains("169.254"),
        "page must be reset: {}",
        cleared.url
    );

    // A local server 302 to metadata is denied (post-navigation check sees
    // the redirected request) and the page is reset to about:blank.
    let redirect_server = LocalServer::start_with_redirects(
        routes(&[("/", page("<h1>redirect source</h1>"))]),
        routes(&[(
            "/redirect",
            "http://169.254.169.254/latest/meta-data/".into(),
        )]),
    );
    let redirect = format!("{}/redirect", redirect_server.base);
    match b.navigate(&s, Some(product), &redirect).await {
        Err(leveler_browser::BrowserError::Denied(_)) => {}
        Err(e) => panic!("redirect to metadata must be denied, got: {e}"),
        Ok(outcome) => panic!("redirect to metadata must not succeed: {outcome:?}"),
    }

    // Ordinary localhost navigation still works on the same session.
    b.navigate(&s, Some(product), &server.base)
        .await
        .expect("local navigation after guard");
    println!("PASS metadata-guard {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── tabs ────────────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn tabs_open_list_and_close() {
    let Some((b, product, profile)) = browser("tabs") else {
        return;
    };
    let server = LocalServer::start(routes(&[("/", page("<h1>one</h1>"))]));
    let s = session();
    if !started(&b, &s, product, &server.base, "tabs").await {
        return;
    }

    let second = b.new_tab(&s).await.expect("new tab");
    b.navigate(&s, Some(product), &server.base)
        .await
        .expect("navigate 2");
    let listed = b.tabs(&s).await.expect("tabs");
    assert!(listed.len() >= 2, "expected two tabs, got {listed:?}");

    b.close_tab(&s, &second).await.expect("close");
    let after = b.tabs(&s).await.expect("tabs");
    assert!(
        !after.iter().any(|t| t.tab == second),
        "the closed tab is still listed: {after:?}"
    );
    println!("PASS tabs {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── screenshot ──────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn screenshot_returns_a_png() {
    let Some((b, product, profile)) = browser("screenshot") else {
        return;
    };
    let server = LocalServer::start(routes(&[("/", page("<h1>shot</h1>"))]));
    let s = session();
    if !started(&b, &s, product, &server.base, "screenshot").await {
        return;
    }
    let b64 = b.screenshot(&s, None).await.expect("screenshot");
    let bytes = base64_decode(&b64).expect("valid base64");
    assert_eq!(&bytes[..4], b"\x89PNG", "not a PNG");
    println!("PASS screenshot {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── inspect: real where the protocol has it, explicit where it does not ─────

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn inspect_reports_what_the_backend_can_actually_see() {
    let Some((b, product, profile)) = browser("inspect") else {
        return;
    };
    let server = LocalServer::start(routes(&[(
        "/",
        page(
            r#"<h1>diag</h1>
               <script>
                 console.log('ordinary console message');
                 console.error('boom from console');
                 fetch('/missing-endpoint').catch(function(){});
                 setTimeout(function(){ throw new Error('uncaught page error') }, 0);
               </script>"#,
        ),
    )]));
    let s = session();
    if !started(&b, &s, product, &server.base, "inspect").await {
        return;
    }
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;

    for kind in [
        InspectKind::Console,
        InspectKind::PageErrors,
        InspectKind::Network,
    ] {
        let out = b.inspect(&s, None, kind).await;
        match (product, out) {
            // WebDriver has no observation channel at all; the answer must say
            // so rather than return an empty list.
            (BrowserProduct::Safari, Err(e)) => {
                assert!(
                    e.to_string().contains("does not support"),
                    "safari {kind:?} must be explicitly unsupported, got: {e}"
                );
                println!("UNSUPPORTED inspect/{} safari — {e}", kind.as_str());
            }
            (BrowserProduct::Safari, Ok(_)) => {
                panic!("safari cannot observe {kind:?} and must not claim to")
            }
            (_, Ok(report)) => {
                let found = match (&kind, &report) {
                    (InspectKind::Console, InspectReport::Console(e)) => {
                        e.iter()
                            .any(|c| c.text.contains("ordinary console message"))
                            && e.iter().any(|c| c.text.contains("boom from console"))
                    }
                    (InspectKind::PageErrors, InspectReport::Console(e)) => {
                        e.iter().any(|c| c.text.contains("uncaught page error"))
                    }
                    (InspectKind::Network, InspectReport::Network(n)) => {
                        n.iter().any(|r| r.url.contains("missing-endpoint"))
                    }
                    _ => false,
                };
                assert!(found, "{product} {kind:?} saw nothing: {report:?}");
                println!("PASS inspect/{} {product}", kind.as_str());
            }
            (_, Err(e)) => panic!("{product} {kind:?} failed: {e}"),
        }
    }
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

// ── lifecycle: cancellation, disconnect, cleanup ────────────────────────────

/// A cancelled call ends when the token fires, not when the deadline expires,
/// and it does NOT take the session down with it (§23).
#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn cancelling_an_operation_ends_it_without_ending_the_session() {
    let Some((b, product, profile)) = browser("cancel") else {
        return;
    };
    // A route that never answers: only cancellation can end this navigate.
    let hang = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = hang.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in hang.incoming() {
            // Accept and hold: the browser waits for a response that never comes.
            std::mem::forget(stream);
        }
    });
    let server = LocalServer::start(routes(&[("/", page("<h1>alive</h1>"))]));
    let s = session();
    if !started(&b, &s, product, &server.base, "cancel").await {
        return;
    }

    let cancel = tokio_util::sync::CancellationToken::new();
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        token.cancel();
    });

    let hanging = format!("http://127.0.0.1:{port}/");
    let started = std::time::Instant::now();
    let outcome = tokio::select! {
        r = b.navigate(&s, Some(product), &hanging) => Some(r),
        _ = cancel.cancelled() => None,
    };
    let elapsed = started.elapsed();
    assert!(
        outcome.is_none(),
        "the hanging navigate should not have finished"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "cancellation waited for a timeout instead of the token: {elapsed:?}"
    );

    // The session survives: a cancelled operation is not a dead browser.
    //
    // How SOON it is reusable is a protocol difference, not a defect. CDP is
    // multiplexed, so the next call goes straight through. WebDriver has no
    // cancel: the abandoned command keeps running on the server and the
    // session accepts nothing else until the page-load timeout ends it. Both
    // recover; only one recovers instantly, so this polls and reports which.
    let recovery = std::time::Instant::now();
    let deadline = recovery + std::time::Duration::from_secs(60);
    loop {
        match b.navigate(&s, Some(product), &server.base).await {
            Ok(_) => break,
            Err(e) if std::time::Instant::now() < deadline => {
                let _ = e;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Err(e) => panic!("the session never became usable after a cancel: {e}"),
        }
    }
    let recovered_in = recovery.elapsed();
    let snap = b.snapshot(&s, None).await.expect("snapshot");
    assert!(snap.text.contains("alive"), "{}", snap.text);
    println!(
        "PASS cancellation {product} (call ended in {elapsed:?}, session reusable after {recovered_in:?})"
    );
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

/// Killing the browser must produce a disconnected status and a disconnected
/// error — never a Live status over a dead connection (§24).
#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn killing_the_browser_is_reported_as_a_disconnect() {
    let Some((b, product, profile)) = browser("crash") else {
        return;
    };
    let server = LocalServer::start(routes(&[("/", page("<h1>alive</h1>"))]));
    let s = session();
    if !started(&b, &s, product, &server.base, "crash").await {
        return;
    }
    assert!(matches!(
        b.status().await,
        leveler_browser::BrowserStatus::Live { .. }
    ));

    // The kill has to be REAL before the contract below means anything. When
    // the kill silently matched nothing, this test used to report "a killed
    // browser must not answer a snapshot" — a true statement about a browser
    // nobody had killed, and a false one about the product.
    let killed = kill_browser_processes(product, &profile);
    assert!(
        !killed.is_empty(),
        "the external kill matched no process, so nothing was killed; {} is not how \
         this run's browser is found",
        process_marker(product, &profile)
    );
    wait_until_no_browser_process(
        product,
        &profile,
        "the external kill did not end the browser",
    );

    // Death is observed through the protocol connection, and the socket takes
    // a moment to report it. Poll the mechanical fact with a deadline instead
    // of assuming a duration: a browser that was never killed keeps answering
    // and fails here.
    wait_for_disconnect(&b, &s, "a killed browser").await;

    let err = b
        .snapshot(&s, None)
        .await
        .expect_err("a killed browser must not answer a snapshot");
    println!("after kill: {err}");
    assert!(
        matches!(err, leveler_browser::BrowserError::Disconnected(_)),
        "a killed browser must report a disconnect, got: {err}"
    );
    assert!(
        matches!(
            b.status().await,
            leveler_browser::BrowserStatus::Disconnected { .. }
        ),
        "status stayed Live over a dead connection: {:?}",
        b.status().await
    );

    // A navigate is the one operation that starts a fresh session.
    if !started(&b, &s, product, &server.base, "cleanup").await {
        return;
    }
    assert!(matches!(
        b.status().await,
        leveler_browser::BrowserStatus::Live { .. }
    ));
    println!("PASS crash-lifecycle {product}");
    b.shutdown().await;
    let _ = std::fs::remove_dir_all(&profile);
}

/// After shutdown no browser process of ours is left behind (§25).
#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn shutdown_leaves_no_process_behind() {
    let Some((b, product, profile)) = browser("cleanup") else {
        return;
    };
    let server = LocalServer::start(routes(&[("/", page("<h1>bye</h1>"))]));
    let s = session();
    if !started(&b, &s, product, &server.base, "cleanup").await {
        return;
    }
    let before = count_browser_processes(product, &profile);
    assert!(before > 0, "expected a running browser to count");

    // Something this run does NOT own, alive across the shutdown. Cleanup is
    // scoped by the ownership marker, so it must not reach this — the same
    // rule that keeps the developer's own browser out of it.
    let mut decoy = Decoy::start();

    b.shutdown().await;
    wait_until_no_browser_process(product, &profile, "browser processes outlived the session");
    assert!(
        decoy.still_running(),
        "shutdown ended a process this run does not own"
    );
    println!("PASS process-cleanup {product} ({before} → 0, unrelated process untouched)");
    let _ = std::fs::remove_dir_all(&profile);
}

// ── helpers: what this run owns, and what it may end ────────────────────────

/// One process on this machine, as the operating system reports it.
struct Proc {
    pid: u32,
    command: String,
}

/// How this test recognises the processes it started.
///
/// A CDP product is identified by the private profile directory it was given,
/// so a browser the developer happens to have open is never counted. Safari
/// has no such thing — WebDriver drives the installed Safari under the user's
/// own profile — so its marker is `safaridriver` itself. That asymmetry is the
/// protocol's, and the test states it rather than papering over it.
fn process_marker(product: BrowserProduct, profile: &std::path::Path) -> String {
    match product {
        BrowserProduct::Safari => "safaridriver".to_string(),
        _ => profile.display().to_string(),
    }
}

/// The pids whose command line carries `marker`. This is the whole ownership
/// test, and it is deliberately about the COMMAND LINE rather than the image
/// name: "end every msedge.exe" would reach a browser this run never started,
/// and nothing downstream can undo that. Pure, so it is checked on every
/// platform rather than only where a browser can be driven.
fn owned_pids(table: &[Proc], marker: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = table
        .iter()
        .filter(|p| p.command.contains(marker))
        .map(|p| p.pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Every process, with its command line.
///
/// Failing to look is NOT an empty machine. Answering `0` when the listing
/// tool was missing is how these assertions stayed quietly satisfied on a
/// platform where nothing was ever actually observed, so every path here
/// either returns a real table or panics naming what was unavailable.
#[cfg(unix)]
fn process_table() -> Vec<Proc> {
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .unwrap_or_else(|e| panic!("ps is required to see this run's browser processes: {e}"));
    assert!(
        out.status.success(),
        "ps failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let (pid, command) = l.split_once(char::is_whitespace)?;
            Some(Proc {
                pid: pid.parse().ok()?,
                command: command.trim_start().to_string(),
            })
        })
        .collect()
}

/// Every process, with its command line.
///
/// `powershell` rather than `pwsh` (5.1 ships with Windows, PowerShell 7 does
/// not) and `Get-CimInstance Win32_Process` rather than `wmic` (removed from
/// current Windows). A process's own user can read its command line without
/// elevation, which is all this run ever needs. The script carries no double
/// quote, so Rust's Windows argument quoting cannot collide with it.
#[cfg(windows)]
fn process_table() -> Vec<Proc> {
    const SCRIPT: &str = "Get-CimInstance Win32_Process | \
        Where-Object { $_.CommandLine } | \
        ForEach-Object { $_.ProcessId.ToString() + [char]9 + $_.CommandLine }";
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .output()
        .unwrap_or_else(|e| {
            panic!("powershell is required to see this run's browser processes: {e}")
        });
    assert!(
        out.status.success(),
        "Get-CimInstance Win32_Process failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (pid, command) = l.split_once('\t')?;
            Some(Proc {
                pid: pid.trim().parse().ok()?,
                command: command.to_string(),
            })
        })
        .collect()
}

fn count_browser_processes(product: BrowserProduct, profile: &std::path::Path) -> usize {
    owned_pids(&process_table(), &process_marker(product, profile)).len()
}

/// End every process this run owns, and report which pids that was.
fn kill_browser_processes(product: BrowserProduct, profile: &std::path::Path) -> Vec<u32> {
    let pids = owned_pids(&process_table(), &process_marker(product, profile));
    kill_pids(&pids);
    pids
}

/// End `pids`. Ending a process that has already exited is not a failure;
/// a kill facility that does not exist is. The kill's own output is captured
/// rather than printed: "No such process" is the expected race here, and
/// whether the browser is really gone is decided by the caller's re-check,
/// not by this command's exit status.
#[cfg(unix)]
fn kill_pids(pids: &[u32]) {
    for pid in pids {
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output()
            .unwrap_or_else(|e| panic!("kill is required to end this run's browser: {e}"));
    }
}

#[cfg(windows)]
fn kill_pids(pids: &[u32]) {
    for pid in pids {
        std::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .output()
            .unwrap_or_else(|e| panic!("taskkill is required to end this run's browser: {e}"));
    }
}

/// Wait until no process this run owns remains, or fail naming the survivors.
fn wait_until_no_browser_process(product: BrowserProduct, profile: &std::path::Path, what: &str) {
    let marker = process_marker(product, profile);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let left = owned_pids(&process_table(), &marker);
        if left.is_empty() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "{what}: {} browser process(es) still alive: {left:?}",
                left.len()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Wait until the session reports the drop, or fail saying it never did.
///
/// `status` is passive — only a call that observes the closed socket records
/// the disconnect — so the wait has to probe, and the probe is also what makes
/// the failure loud: a browser that is still alive answers every probe and
/// never reaches the deadline's condition.
async fn wait_for_disconnect(b: &Browser, s: &BrowserSessionId, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if matches!(
            b.status().await,
            leveler_browser::BrowserStatus::Disconnected { .. }
        ) {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "{what} never reported a disconnect: the status stayed Live over a dead connection"
            );
        }
        let _ = b.snapshot(s, None).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// A process this run does not own, kept alive across a cleanup.
struct Decoy {
    child: std::process::Child,
}

impl Decoy {
    fn start() -> Self {
        #[cfg(unix)]
        let mut cmd = {
            let mut c = std::process::Command::new("sleep");
            c.arg("60");
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("powershell");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ]);
            c
        };
        let child = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("a decoy process is required to prove cleanup is scoped");
        Self { child }
    }

    fn still_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Decoy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The ownership decision, against a process table holding BOTH this run's
/// browser and a browser this run does not own.
#[test]
fn only_processes_carrying_the_owned_profile_are_selected() {
    let ours = "/tmp/leveler-browser-acceptance-4711-crash";
    let table = vec![
        Proc {
            pid: 11,
            command: format!("/opt/msedge/msedge --headless=new --user-data-dir={ours}"),
        },
        Proc {
            pid: 12,
            command: format!("/opt/msedge/msedge --type=renderer --user-data-dir={ours}"),
        },
        // A developer's own Edge: same executable, no ownership marker.
        Proc {
            pid: 13,
            command: "/opt/msedge/msedge --user-data-dir=/home/dev/.config/microsoft-edge".into(),
        },
        // The same image name with no profile at all.
        Proc {
            pid: 14,
            command: "msedge.exe --type=crashpad-handler".into(),
        },
        Proc {
            pid: 15,
            command: "unrelated-daemon --serve".into(),
        },
    ];
    assert_eq!(owned_pids(&table, ours), vec![11, 12]);
    assert!(owned_pids(&table, "/tmp/nothing-started-here").is_empty());
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = T.iter().position(|t| *t == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
