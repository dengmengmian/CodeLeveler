//! R3-D side-effect integrity against a real browser and a local server.
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test -p leveler-tools --test r3d_side_effect_integrity -- --ignored --test-threads=1 --nocapture
//! ```

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use leveler_browser::{
    Browser, BrowserConfiguration, BrowserHostConfig, BrowserProduct, BrowserSessionId,
};
use leveler_tools::tools::{BrowserActTool, BrowserTabTool};
use leveler_tools::{Tool, ToolContext};
use tokio_util::sync::CancellationToken;

fn require_acceptance() {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE").unwrap_or_else(|_| {
        panic!("BLOCKED: LEVELER_BROWSER_ACCEPTANCE is unset; set it to chrome explicitly")
    });
    if BrowserProduct::parse(&raw) != Some(BrowserProduct::Chrome) {
        panic!("BLOCKED: R3-D side-effect tests use Chrome/CDP, got {raw}");
    }
    let env = real_env();
    if let Err(error) = leveler_browser::availability(&env, BrowserProduct::Chrome) {
        panic!("BLOCKED: Chrome is not drivable here: {error}");
    }
}

fn real_env() -> leveler_core::EnvSnapshot {
    let root = unique_root("env");
    let home = root.join("home");
    let tmp = root.join("tmp");
    let _ = std::fs::create_dir_all(&home);
    let _ = std::fs::create_dir_all(&tmp);
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(key, _)| {
            let name = key.to_string_lossy();
            !matches!(
                name.as_ref(),
                "HOME" | "TMPDIR" | "TMP" | "TEMP" | "LEVELER_HOME"
            )
        })
        .collect();
    vars.push(("HOME".into(), home.into_os_string()));
    vars.push(("TMPDIR".into(), tmp.clone().into_os_string()));
    vars.push(("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()));
    leveler_core::EnvSnapshot::new(vars, root, tmp)
}

fn unique_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "leveler-r3d-{}-{}-{}",
        label,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[derive(Default)]
struct Counters {
    slow_mutations: AtomicUsize,
    slow_requests: AtomicUsize,
    posts: AtomicUsize,
}

struct Server {
    base: String,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let counters = Arc::new(Counters::default());
        let shared = counters.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let counters = shared.clone();
                        std::thread::spawn(move || serve(stream, counters));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            stop,
            counters,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn serve(mut stream: TcpStream, counters: Arc<Counters>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    if buffer.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let path = target.split_once('?').map(|(p, _)| p).unwrap_or(target);
    let content_length: usize = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    if content_length > 0 && buffer.len() < content_length {
        // Drain a small request body for POST requests.
        let mut body = vec![0u8; content_length];
        let mut read_total = 0;
        while read_total < content_length {
            match stream.read(&mut body[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(_) => break,
            }
        }
    }
    let (status, body) = match (method, path) {
        ("GET", "/page") | ("GET", "/page-slow") => {
            let slow = path == "/page-slow";
            let body = format!(
                "<!doctype html><html><head><title>Action</title></head><body>\
                 <h1>ACTION PAGE</h1><div id=\"state\">idle</div>\
                 <button onclick=\"document.getElementById('state').textContent='pending';fetch('/mutate-post{}',{{method:'POST'}}).then(()=>{{document.getElementById('state').textContent='done';}}).catch(()=>{{document.getElementById('state').textContent='failed';}})\">Submit</button>\
                 </body></html>",
                if slow { "-slow" } else { "" }
            );
            ("200 OK", body)
        }
        ("POST", "/mutate") | ("POST", "/mutate-slow") => {
            counters.posts.fetch_add(1, Ordering::SeqCst);
            (
                "200 OK",
                "<!doctype html><html><body><h1>MUTATED</h1></body></html>".to_string(),
            )
        }
        ("POST", "/mutate-post") => {
            counters.posts.fetch_add(1, Ordering::SeqCst);
            ("200 OK", "ok".to_string())
        }
        ("POST", "/mutate-post-slow") => {
            counters.posts.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1500));
            ("200 OK", "ok".to_string())
        }
        ("GET", "/mutate-slow") => {
            counters.slow_requests.fetch_add(1, Ordering::SeqCst);
            counters.slow_mutations.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1500));
            (
                "200 OK",
                "<!doctype html><html><body><h1>SLOW MUTATION DONE</h1></body></html>".to_string(),
            )
        }
        _ => (
            "200 OK",
            "<!doctype html><html><body><h1>PLAIN PAGE</h1></body></html>".to_string(),
        ),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn tool_context(session: &str) -> ToolContext {
    let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
    let policy = leveler_execution::ResolvedExecutionPolicy::new(
        leveler_execution::WriteScope::None,
        leveler_execution::NetworkScope::Internet,
        leveler_execution::AuthorizationEvidence::Rule,
    );
    ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted)
        .with_resolved_policy(policy)
        .with_session_scope(session)
}

fn ref_for(content: &str, needle: &str) -> String {
    for line in content.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix('[') else {
            continue;
        };
        let Some((token, after)) = rest.split_once("] ") else {
            continue;
        };
        if after.starts_with(needle) {
            return token.to_string();
        }
    }
    panic!("no ref matching {needle:?} in:\n{content}");
}

async fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        if condition() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn processes_for(root: &std::path::Path) -> usize {
    let needle = root.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .count()
}

fn main_pids(profile_dir: &std::path::Path) -> Vec<i32> {
    let needle = profile_dir.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .filter(|line| line.contains("--user-data-dir=") && !line.contains("--type="))
        .filter_map(|line| line.split_whitespace().next().and_then(|p| p.parse().ok()))
        .collect()
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3d_cancelled_dispatch_is_unknown_precancel_is_not_sent_and_no_auto_replay() {
    require_acceptance();
    let root = unique_root("tool-side-effects");
    let env = real_env();
    let server = Server::start();
    let mut host = BrowserHostConfig::empty(root.join("ephemeral"));
    host.legacy_profile_dir = root.join("legacy-profile");
    host.session_state_dir = Some(root.join("session-selections"));
    let browser = Arc::new(Browser::new_with_host_config(
        env,
        BrowserConfiguration::default(),
        host,
    ));
    let session = "tool-session";
    let tab_tool = BrowserTabTool::new(browser.clone());
    let act_tool = BrowserActTool::new(browser.clone());
    let context = tool_context(session);

    // Pre-cancelled navigate is not sent: no server request, no launch.
    let pre = CancellationToken::new();
    pre.cancel();
    let out = tab_tool
        .execute(
            serde_json::json!({"action": "navigate", "url": format!("{}/mutate-slow", server.base)}),
            context.clone(),
            pre,
        )
        .await
        .unwrap();
    assert!(out.is_error, "{out:?}");
    assert!(
        out.content.contains("cancelled before dispatch"),
        "{}",
        out.content
    );
    assert_eq!(out.metadata["outcome"], "not_sent");
    assert_eq!(server.counters.slow_mutations.load(Ordering::SeqCst), 0);
    assert_eq!(server.counters.slow_requests.load(Ordering::SeqCst), 0);

    // Load the action page and capture a ref.
    let page_url = format!("{}/page", server.base);
    let out = tab_tool
        .execute(
            serde_json::json!({"action": "navigate", "url": page_url}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("environment:"), "{}", out.content);
    let snap = tab_tool
        .execute(
            serde_json::json!({"action": "snapshot"}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!snap.is_error, "{}", snap.content);
    assert!(snap.content.contains("environment:"), "{}", snap.content);
    let submit_ref = ref_for(&snap.content, "button \"Submit\"");

    // A click that completes reports only dispatch, never business confirmation.
    let click = act_tool
        .execute(
            serde_json::json!({"action": "click", "ref": submit_ref}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!click.is_error, "{}", click.content);
    assert!(
        click.content.contains("effect: dispatched"),
        "{}",
        click.content
    );
    assert!(click.content.contains("not confirmed"), "{}", click.content);
    assert_eq!(click.metadata["outcome"], "dispatched");
    wait_until(
        || server.counters.posts.load(Ordering::SeqCst) == 1,
        "real POST observed by server",
    )
    .await;

    // Cancellation after dispatch: server receives the mutation, but the tool
    // result says outcome unknown and does not replay automatically.
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(180)).await;
        cancel_trigger.cancel();
    });
    let slow_url = format!("{}/mutate-slow", server.base);
    let out = tab_tool
        .execute(
            serde_json::json!({"action": "navigate", "url": slow_url}),
            context.clone(),
            cancel,
        )
        .await
        .unwrap();
    assert!(out.is_error, "{out:?}");
    assert!(
        out.content.contains("after dispatch") && out.content.contains("outcome unknown"),
        "{}",
        out.content
    );
    assert_eq!(out.metadata["outcome"], "unknown");
    wait_until(
        || server.counters.slow_mutations.load(Ordering::SeqCst) == 1,
        "server recorded dispatch that was later cancelled",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.counters.slow_mutations.load(Ordering::SeqCst),
        1,
        "cancellation must not trigger an automatic replay"
    );
    // The browser stays usable after call cancellation.
    let page = tab_tool
        .execute(
            serde_json::json!({"action": "navigate", "url": format!("{}/page", server.base)}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!page.is_error, "{}", page.content);

    // A browser crash after a click dispatch leaves the business result
    // unknown; a later explicit action does not replay the old click.
    let slow_click_url = format!("{}/page-slow", server.base);
    tab_tool
        .execute(
            serde_json::json!({"action": "navigate", "url": slow_click_url}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let snap = tab_tool
        .execute(
            serde_json::json!({"action": "snapshot"}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let slow_ref = ref_for(&snap.content, "button \"Submit\"");
    let before_posts = server.counters.posts.load(Ordering::SeqCst);
    let click = act_tool
        .execute(
            serde_json::json!({"action": "click", "ref": slow_ref}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!click.is_error, "{}", click.content);
    wait_until(
        || server.counters.posts.load(Ordering::SeqCst) == before_posts + 1,
        "slow click POST reached server",
    )
    .await;
    let env_ref = browser
        .session_environment(&BrowserSessionId::new(session))
        .await
        .unwrap();
    let profile_dir = root.join("ephemeral").join(&env_ref.id).join("data");
    let pids = main_pids(&profile_dir);
    assert!(!pids.is_empty());
    for pid in pids {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status();
    }
    wait_until(
        || processes_for(&profile_dir) == 0,
        "crashed browser process gone",
    )
    .await;
    let disconnected = act_tool
        .execute(
            serde_json::json!({"action": "click", "ref": slow_ref}),
            context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(disconnected.is_error, "{disconnected:?}");
    assert!(
        disconnected.content.contains("outcome: unknown"),
        "{}",
        disconnected.content
    );
    assert_eq!(disconnected.metadata["outcome"], "unknown");
    // No automatic replay happened; the count is exactly the original POST.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        server.counters.posts.load(Ordering::SeqCst),
        before_posts + 1
    );

    browser.shutdown().await;
    wait_until(|| processes_for(&root) == 0, "all processes gone").await;
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(processes_for(&root), 0);
}
