//! R3-B0 real-browser acceptance (Chrome for Testing / real Chrome).
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test -p leveler-browser --test r3b0_real_browser -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Each test uses a unique temporary profile and a local 127.0.0.1 fixture;
//! no user browser profile or real credentials are touched.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use leveler_browser::{
    Act, Browser, BrowserConfiguration, BrowserError, BrowserProduct, BrowserSessionId,
    BrowserStatus, CustomBrowser, InspectKind, InspectReport,
};

fn require_acceptance(label: &str) {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE").unwrap_or_else(|_| {
        panic!("BLOCKED {label}: LEVELER_BROWSER_ACCEPTANCE is unset; set it to chrome explicitly")
    });
    if BrowserProduct::parse(&raw) != Some(BrowserProduct::Chrome) {
        panic!("BLOCKED {label}: R3-B0 real-browser tests use the Chrome/CDP product, got {raw}");
    }
    let env = real_env(&std::env::temp_dir().join(format!("r3b0-probe-{label}")));
    if let Err(error) = leveler_browser::availability(&env, BrowserProduct::Chrome) {
        panic!("BLOCKED {label}: Chrome is not drivable here: {error}");
    }
}

fn real_env(root: &Path) -> leveler_core::EnvSnapshot {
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
    leveler_core::EnvSnapshot::new(vars, root.to_path_buf(), tmp)
}

fn unique_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "leveler-r3b0-{}-{}-{}",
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

struct Harness {
    root: PathBuf,
    env: leveler_core::EnvSnapshot,
    browser: Browser,
    profile: PathBuf,
}

impl Harness {
    fn new(label: &str) -> Self {
        require_acceptance(label);
        let root = unique_root(label);
        let env = real_env(&root);
        let profile = root.join("profile");
        let browser = Browser::new(env.clone(), profile.clone(), None);
        Self {
            root,
            env,
            browser,
            profile,
        }
    }

    fn new_browser_on(&self, profile: &Path) -> Browser {
        Browser::new(self.env.clone(), profile.to_path_buf(), None)
    }

    async fn finish(self) -> usize {
        self.browser.shutdown().await;
        let mut remaining = 0;
        for _ in 0..30 {
            remaining = browser_processes(&self.profile);
            if remaining == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let _ = std::fs::remove_dir_all(&self.root);
        remaining
    }
}

#[cfg(unix)]
fn browser_pids(profile: &Path) -> Vec<i32> {
    let needle = profile.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .filter_map(|line| line.split_whitespace().next().and_then(|p| p.parse().ok()))
        .collect()
}

fn browser_processes(profile: &Path) -> usize {
    let needle = profile.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .count()
}

fn session(name: &str) -> BrowserSessionId {
    BrowserSessionId::new(name)
}

fn ref_for(snapshot: &str, needle: &str) -> String {
    for line in snapshot.lines() {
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
    panic!("no ref matching {needle:?} in snapshot:\n{snapshot}");
}

// ── local controllable server ───────────────────────────────────────────────

struct RequestRecord {
    path: String,
    cookie: String,
}

struct Server {
    base: String,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<RequestRecord>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let log = Arc::new(Mutex::new(Vec::new()));
        let records = log.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let records = records.clone();
                        std::thread::spawn(move || serve(stream, &records));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            stop,
            log,
        }
    }

    fn cookie_for(&self, path_prefix: &str) -> Option<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|record| record.path.starts_with(path_prefix))
            .map(|record| record.cookie.clone())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn serve(mut stream: TcpStream, records: &Arc<Mutex<Vec<RequestRecord>>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let mut cookie = String::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some(value) = header
            .strip_prefix("Cookie:")
            .or_else(|| header.strip_prefix("cookie:"))
        {
            cookie = value.trim().to_string();
        }
    }
    records.lock().unwrap().push(RequestRecord {
        path: path.clone(),
        cookie: cookie.clone(),
    });
    let (status, extra_headers, body) = response_for(&path);
    let reason = if status == 200 { "OK" } else { "Not Found" };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for header in extra_headers {
        head.push_str(&header);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn query_value(path: &str, key: &str) -> Option<String> {
    let query = path.split_once('?')?.1;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            return Some(v.replace("%20", " "));
        }
    }
    None
}

fn response_for(path: &str) -> (u16, Vec<String>, String) {
    let plain = path.split('?').next().unwrap_or("/");
    let page = |body: String| {
        (
            200,
            vec![],
            format!(
                "<!doctype html><html><head><title>R3B0 Fixture</title></head><body>{body}</body></html>"
            ),
        )
    };
    match plain {
        "/login" => {
            let token = query_value(path, "token").unwrap_or_default();
            let cookies = vec![
                format!("Set-Cookie: r3b0_sid={token}; Path=/; Max-Age=86400; SameSite=Lax"),
                format!("Set-Cookie: r3b0_tmp={token}; Path=/; SameSite=Lax"),
            ];
            let body = "<h1>Login seeded</h1><div id=\"status\">pending</div><script>\
                 var token = new URLSearchParams(location.search).get('token');\
                 localStorage.setItem('r3b0_ls', token);\
                 var req = indexedDB.open('r3b0db', 1);\
                 req.onupgradeneeded = function(){ req.result.createObjectStore('kv'); };\
                 req.onsuccess = function(){ var tx = req.result.transaction('kv','readwrite');\
                   tx.objectStore('kv').put(token,'token');\
                   tx.oncomplete = function(){ document.getElementById('status').textContent='seeded:'+token; };\
                   tx.onerror = function(){ document.getElementById('status').textContent='idb-error'; }; };\
                 req.onerror = function(){ document.getElementById('status').textContent='idb-open-error'; };\
                 </script>".to_string();
            (
                200,
                cookies,
                format!(
                    "<!doctype html><html><head><title>Login</title></head><body>{body}</body></html>"
                ),
            )
        }
        "/who" => page(
            "<h1>Who</h1><div id=\"who\">ls:pending idb:pending</div><script>\
             document.getElementById('who').textContent = 'ls:' + (localStorage.getItem('r3b0_ls') || 'none');\
             var req = indexedDB.open('r3b0db', 1);\
             req.onupgradeneeded = function(){ req.result.createObjectStore('kv'); };\
             req.onsuccess = function(){ var tx = req.result.transaction('kv','readonly');\
               var r = tx.objectStore('kv').get('token');\
               r.onsuccess = function(){ document.getElementById('who').textContent += ' idb:' + (r.result || 'none'); };\
               r.onerror = function(){ document.getElementById('who').textContent += ' idb-error'; }; };\
             </script>"
                .to_string(),
        ),
        "/win-open" => page(
            "<h1>WinOpen</h1><div id=\"state\">idle</div>\
             <button onclick=\"window.open('/popup?from=WIN')\">Open Window</button>\
             <a href=\"/popup?from=BLANK\" target=\"_blank\">Open Blank</a>\
             <button onclick=\"window.open('/popup?from=M1'); window.open('/popup?from=M2')\">Multi</button>\
             <button onclick=\"window.open('/popup?from=SELF&selfclose=1')\">Self Close</button>\
             <button onclick=\"document.getElementById('state').textContent='marked'\">Mark</button>"
                .into(),
        ),
        "/async-popup" => page(
            "<h1>Async Popup</h1><button onclick=\"setTimeout(function(){ var a=document.createElement('a');\
             a.href='/popup?from=ASYNC'; a.target='_blank'; document.body.appendChild(a); a.click(); }, 150)\">Spawn Async</button>"
                .into(),
        ),
        "/delayed" => page(
            "<h1>Delayed B</h1><button onclick=\"setTimeout(function(){ var a=document.createElement('a');\
             a.href='/popup?from=B_DELAYED'; a.target='_blank'; document.body.appendChild(a); a.click(); }, 300)\">Spawn Delayed</button>"
                .into(),
        ),
        "/noop" => page(
            "<h1>Session A</h1><button onclick=\"document.getElementById('out').textContent='a-clicked'\">A Noop</button><div id=\"out\">idle</div>"
                .into(),
        ),
        "/popup" => {
            let from = query_value(path, "from").unwrap_or_else(|| "NONE".into());
            let selfclose = query_value(path, "selfclose").is_some();
            let close = if selfclose {
                "setTimeout(function(){ window.close(); }, 120);"
            } else {
                ""
            };
            (
                200,
                vec![],
                format!(
                    "<!doctype html><html><head><title>Popup {from}</title></head><body>\
                     <h1>Popup {from}</h1><div id=\"data\">payload-{from}</div>\
                     <button onclick=\"window.open('/popup?from=CHILD')\">Open Child</button>\
                     <button onclick=\"console.log('popup-console-{from}'); console.error('popup-error-{from}');\
                       fetch('/api?from={from}').catch(function(){{}});\
                       setTimeout(function(){{ throw new Error('popup-page-error-{from}'); }}, 0)\">Emit</button>\
                     <script>{close}</script></body></html>"
                ),
            )
        }
        "/api" => (
            200,
            vec![],
            "<!doctype html><html><head><title>API</title></head><body>ok</body></html>".into(),
        ),
        "/patch" => (
            200,
            vec![],
            "<!doctype html><html><head><title>Patch</title><script>window.__origRect = Element.prototype.getBoundingClientRect;</script></head><body>\
             <h1>Patch</h1><div id=\"out\">idle</div>\
             <button onclick=\"document.getElementById('out').textContent='ok-clicked'; Element.prototype.getBoundingClientRect = window.__origRect;\">OK</button>\
             <button onclick=\"Element.prototype.getBoundingClientRect = function(){ throw new Error('patched'); };\">Patch</button>\
             </body></html>"
                .into(),
        ),
        "/slow" => (
            200,
            vec![],
            "<!doctype html><html><head><title>Slow</title><script>\
             var realRect = Element.prototype.getBoundingClientRect; var slowOnce = true;\
             Element.prototype.getBoundingClientRect = function(){ if (slowOnce) { slowOnce = false; var end = Date.now() + 400; while (Date.now() < end) {} } return realRect.call(this); };\
             </script></head><body><h1>Slow</h1><div id=\"out\">idle</div>\
             <button onclick=\"document.getElementById('out').textContent='slow-clicked'\">Slow Button</button></body></html>"
                .into(),
        ),
        "/target" => page("<h1>Target</h1><div id=\"out\">target-page</div>".into()),
        "/popup-blocked" => (
            200,
            vec![],
            "<!doctype html><html><head><title>Blocked</title></head><body><h1>Blocked</h1>\
             <div id=\"out\">idle</div>\
             <button onclick=\"document.getElementById('out').textContent='still-works'\">After Block</button>\
             <script>window.open('/popup?from=BLOCKED');</script></body></html>"
                .into(),
        ),
        "/frame" => page(
            "<h1>Frame</h1><iframe src=\"/frame-inner\" width=\"300\" height=\"120\"></iframe>\
             <button onclick=\"document.getElementById('state').textContent='frame-ok'\">Frame Mark</button><div id=\"state\">idle</div>"
                .into(),
        ),
        "/frame-inner" => page(
            "<h1>Inner</h1><button onclick=\"window.open('/popup?from=IFRAME')\">Frame Open</button>".into(),
        ),
        _ => page("<h1>Home</h1>".into()),
    }
}

async fn navigate(
    browser: &Browser,
    s: &BrowserSessionId,
    url: &str,
) -> Result<leveler_browser::ActionOutcome, BrowserError> {
    browser.navigate(s, Some(BrowserProduct::Chrome), url).await
}

async fn snapshot_when(
    browser: &Browser,
    s: &BrowserSessionId,
    tab: &leveler_browser::TabId,
    what: &str,
    ready: impl Fn(&leveler_browser::BrowserSnapshot) -> bool,
) -> leveler_browser::BrowserSnapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(snap) = browser.snapshot(s, Some(tab.clone())).await
            && ready(&snap)
        {
            return snap;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for popup {tab:?} to become {what}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn external_new_page(profile: &Path, url: &str) -> String {
    use futures_util::{SinkExt, StreamExt};
    let port_text = std::fs::read_to_string(profile.join("DevToolsActivePort"))
        .expect("DevToolsActivePort for external client");
    let mut lines = port_text.lines();
    let port = lines.next().unwrap_or("").trim();
    let path = lines.next().unwrap_or("").trim();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}{path}"))
        .await
        .expect("external CDP connect");
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        serde_json::json!({
            "id": 1,
            "method": "Target.createTarget",
            "params": {"url": url}
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("send createTarget");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "external createTarget timed out");
        let Some(message) = ws.next().await else {
            panic!("external CDP closed");
        };
        let message = message.expect("external CDP message");
        let text = match message {
            tokio_tungstenite::tungstenite::Message::Text(text) => text,
            _ => continue,
        };
        let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if value.get("id").and_then(|id| id.as_u64()) == Some(1) {
            return value["result"]["targetId"]
                .as_str()
                .expect("targetId")
                .to_string();
        }
    }
}

// ── B0-03: window.open, popups and observation ──────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_window_open_popups_and_observation() {
    let server = Server::start();
    let h = Harness::new("winopen");
    let s = session("A");

    navigate(&h.browser, &s, &format!("{}/win-open", server.base))
        .await
        .expect("navigate");
    let main = h.browser.active_tab(&s).await.expect("main tab");

    // A. ordinary page works; B target=_blank; C window.open click.
    let first = h.browser.snapshot(&s, None).await.expect("snapshot");
    assert!(first.text.contains("WinOpen"), "{}", first.text);
    let blank_ref = ref_for(&first.text, "link \"Open Blank\"");
    let blank = h
        .browser
        .act(&s, None, Act::Click { r#ref: &blank_ref })
        .await
        .expect("target=_blank click");
    assert!(
        blank.new_tab.is_some(),
        "target=_blank must adopt a new tab"
    );
    let blank_tab = blank.new_tab.clone().unwrap();
    let blank_text = snapshot_when(&h.browser, &s, &blank_tab, "loaded", |snap| {
        snap.url.contains("from=BLANK")
    })
    .await;
    assert!(
        blank_text.url.contains("from=BLANK"),
        "{:?}",
        blank_text.url
    );
    h.browser
        .close_tab(&s, &blank_tab)
        .await
        .expect("close blank");
    h.browser.select_tab(&s, &main).await.expect("select main");

    // C: the historical window.open freeze. 20 repeated rounds.
    let mut max_click = Duration::ZERO;
    let rounds: usize = std::env::var("LEVELER_R3B0_WINDOW_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);
    for round in 0..rounds {
        navigate(
            &h.browser,
            &s,
            &format!("{}/win-open?round={round}", server.base),
        )
        .await
        .expect("navigate round");
        let snap = h.browser.snapshot(&s, None).await.expect("snapshot round");
        let win_ref = ref_for(&snap.text, "button \"Open Window\"");
        let started = Instant::now();
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            h.browser.act(&s, None, Act::Click { r#ref: &win_ref }),
        )
        .await
        .unwrap_or_else(|_| panic!("window.open round {round} froze past 5s"))
        .unwrap_or_else(|e| panic!("window.open round {round}: {e}"));
        let elapsed = started.elapsed();
        max_click = max_click.max(elapsed);
        assert!(
            outcome.new_tab.is_some(),
            "window.open round {round} must register a popup"
        );
        let popup = outcome.new_tab.unwrap();
        snapshot_when(&h.browser, &s, &popup, "loaded", |snap| {
            snap.url.contains("from=WIN") && snap.text.contains("payload-WIN")
        })
        .await;
        assert!(
            elapsed < Duration::from_secs(3),
            "round {round} click took {elapsed:?}"
        );
        h.browser.select_tab(&s, &main).await.expect("select main");
        // H: original page remains operable after opening the popup.
        let original = h
            .browser
            .snapshot(&s, None)
            .await
            .expect("original snapshot");
        let mark_ref = ref_for(&original.text, "button \"Mark\"");
        h.browser
            .act(&s, None, Act::Click { r#ref: &mark_ref })
            .await
            .expect("original click after popup");
        let marked = h.browser.snapshot(&s, None).await.unwrap();
        assert!(marked.text.contains("marked"), "{}", marked.text);
        h.browser.close_tab(&s, &popup).await.expect("close popup");
        h.browser.select_tab(&s, &main).await.expect("select main");
    }
    println!(
        "EVIDENCE_R3B0_WINDOW_OPEN rounds={rounds} max_click_ms={}",
        max_click.as_millis()
    );
    // Console / Network / Page errors remain observable on a popup tab.
    navigate(&h.browser, &s, &format!("{}/win-open", server.base))
        .await
        .unwrap();
    let snap = h.browser.snapshot(&s, None).await.unwrap();
    let win_ref = ref_for(&snap.text, "button \"Open Window\"");
    let popup = h
        .browser
        .act(&s, None, Act::Click { r#ref: &win_ref })
        .await
        .unwrap()
        .new_tab
        .expect("popup tab");
    let popup_snap = snapshot_when(&h.browser, &s, &popup, "emitting", |snap| {
        snap.text.contains("button \"Emit\"")
    })
    .await;
    let emit_ref = ref_for(&popup_snap.text, "button \"Emit\"");
    h.browser
        .act(&s, Some(popup.clone()), Act::Click { r#ref: &emit_ref })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    match h
        .browser
        .inspect(&s, Some(popup.clone()), InspectKind::Console)
        .await
        .unwrap()
    {
        InspectReport::Console(entries) => assert!(
            entries.iter().any(|e| e.text.contains("popup-console-WIN")),
            "{entries:?}"
        ),
        other => panic!("{other:?}"),
    }
    match h
        .browser
        .inspect(&s, Some(popup.clone()), InspectKind::PageErrors)
        .await
        .unwrap()
    {
        InspectReport::Console(entries) => assert!(
            entries
                .iter()
                .any(|e| e.text.contains("popup-page-error-WIN")),
            "{entries:?}"
        ),
        other => panic!("{other:?}"),
    }
    match h
        .browser
        .inspect(&s, Some(popup.clone()), InspectKind::Network)
        .await
        .unwrap()
    {
        InspectReport::Network(rows) => assert!(
            rows.iter()
                .any(|r| r.url.contains("/api?from=WIN") && r.status == Some(200)),
            "{rows:?}"
        ),
        other => panic!("{other:?}"),
    }
    h.browser.close_tab(&s, &popup).await.unwrap();

    // D: popup created asynchronously after the click returns.
    navigate(&h.browser, &s, &format!("{}/async-popup", server.base))
        .await
        .unwrap();
    let snap = h.browser.snapshot(&s, None).await.unwrap();
    let async_ref = ref_for(&snap.text, "button \"Spawn Async\"");
    let _ = h
        .browser
        .act(&s, None, Act::Click { r#ref: &async_ref })
        .await
        .expect("async popup click");
    let async_tab = {
        let browser = &h.browser;
        let session = s.clone();
        let mut found: Option<leveler_browser::TabId> = None;
        for _ in 0..40 {
            if let Ok(tabs) = browser.tabs(&session).await
                && let Some(tab) = tabs
                    .iter()
                    .find(|t| t.url.contains("from=ASYNC"))
                    .map(|t| t.tab.clone())
            {
                found = Some(tab);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        found.expect("async popup must be registered and owned by its opener session")
    };
    let async_snap = snapshot_when(&h.browser, &s, &async_tab, "loaded", |snap| {
        snap.text.contains("payload-ASYNC")
    })
    .await;
    assert!(
        async_snap.text.contains("payload-ASYNC"),
        "{}",
        async_snap.text
    );
    h.browser.close_tab(&s, &async_tab).await.unwrap();
    h.browser.select_tab(&s, &main).await.expect("select main");

    // F: two pages open popups at the same time.
    let second_page = h.browser.new_tab(&s).await.expect("second page");
    h.browser
        .navigate(
            &s,
            Some(BrowserProduct::Chrome),
            &format!("{}/win-open", server.base),
        )
        .await
        .unwrap();
    let snap_main = h.browser.snapshot(&s, Some(main.clone())).await.unwrap();
    let snap_second = h
        .browser
        .snapshot(&s, Some(second_page.clone()))
        .await
        .unwrap();
    let ref_main = ref_for(&snap_main.text, "button \"Open Window\"");
    let ref_second = ref_for(&snap_second.text, "button \"Open Window\"");
    let browser_ref = &h.browser;
    let (first_open, second_open) = tokio::join!(
        browser_ref.act(&s, Some(main.clone()), Act::Click { r#ref: &ref_main }),
        browser_ref.act(
            &s,
            Some(second_page.clone()),
            Act::Click { r#ref: &ref_second }
        )
    );
    let first_open = first_open.expect("first page popup");
    let second_open = second_open.expect("second page popup");
    let first_popup = first_open.new_tab.expect("first popup tab");
    let second_popup = second_open.new_tab.expect("second popup tab");
    assert_ne!(
        first_popup, second_popup,
        "two pages opened distinct popups"
    );
    snapshot_when(&h.browser, &s, &first_popup, "loaded", |snap| {
        snap.url.contains("from=WIN")
    })
    .await;
    snapshot_when(&h.browser, &s, &second_popup, "loaded", |snap| {
        snap.url.contains("from=WIN")
    })
    .await;
    let popup_count = h
        .browser
        .tabs(&s)
        .await
        .unwrap()
        .iter()
        .filter(|t| t.url.contains("from=WIN"))
        .count();
    assert_eq!(popup_count, 2, "both concurrent popups stay registered");
    for tab in [first_popup, second_popup, second_page] {
        h.browser.close_tab(&s, &tab).await.unwrap();
    }
    h.browser.select_tab(&s, &main).await.unwrap();

    // G: popup closes itself right after opening.
    navigate(&h.browser, &s, &format!("{}/win-open", server.base))
        .await
        .unwrap();
    let snap = h.browser.snapshot(&s, None).await.unwrap();
    let self_ref = ref_for(&snap.text, "button \"Self Close\"");
    let self_out = h
        .browser
        .act(&s, None, Act::Click { r#ref: &self_ref })
        .await
        .unwrap();
    if let Some(tab) = self_out.new_tab {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let listed = h
                .browser
                .tabs(&s)
                .await
                .map(|tabs| tabs.iter().any(|t| t.tab == tab))
                .unwrap_or(false);
            if !listed {
                break;
            }
            if Instant::now() >= deadline {
                panic!("self-closing popup {tab:?} was never cleaned up");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let tabs = h.browser.tabs(&s).await.unwrap();
    assert!(
        !tabs.iter().any(|t| t.url.contains("from=SELF")),
        "self-closed popup still listed: {tabs:?}"
    );

    // J: page with an iframe still opens popups through the normal path.
    navigate(&h.browser, &s, &format!("{}/frame", server.base))
        .await
        .unwrap();
    let frame_snap = h.browser.snapshot(&s, None).await.unwrap();
    assert!(frame_snap.text.contains("iframe"), "{}", frame_snap.text);
    let mark_ref = ref_for(&frame_snap.text, "button \"Frame Mark\"");
    h.browser
        .act(&s, None, Act::Click { r#ref: &mark_ref })
        .await
        .unwrap();
    assert!(
        h.browser
            .snapshot(&s, None)
            .await
            .unwrap()
            .text
            .contains("frame-ok")
    );
    navigate(&h.browser, &s, &format!("{}/win-open", server.base))
        .await
        .unwrap();
    let snap = h.browser.snapshot(&s, None).await.unwrap();
    let win_ref = ref_for(&snap.text, "button \"Open Window\"");
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        h.browser.act(&s, None, Act::Click { r#ref: &win_ref }),
    )
    .await
    .expect("no freeze with iframe")
    .unwrap();
    if let Some(tab) = outcome.new_tab {
        h.browser.close_tab(&s, &tab).await.unwrap();
    }

    // Browser popup policy refusal (script-popup without a gesture): the page
    // stays usable and no popup is invented.
    h.browser.select_tab(&s, &main).await.unwrap();
    navigate(&h.browser, &s, &format!("{}/popup-blocked", server.base))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let blocked = h.browser.snapshot(&s, None).await.unwrap();
    assert!(blocked.text.contains("Blocked"), "{}", blocked.text);
    let after_ref = ref_for(&blocked.text, "button \"After Block\"");
    h.browser
        .act(&s, None, Act::Click { r#ref: &after_ref })
        .await
        .expect("page still operable after blocked popup");
    assert!(
        h.browser
            .snapshot(&s, None)
            .await
            .unwrap()
            .text
            .contains("still-works")
    );
    assert!(
        !h.browser
            .tabs(&s)
            .await
            .unwrap()
            .iter()
            .any(|t| t.url.contains("from=BLOCKED")),
        "blocked popup must not appear as a tab"
    );

    let remaining = h.finish().await;
    assert_eq!(remaining, 0, "browser processes left behind");
}

// ── B0-04: popup ownership ──────────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_popup_ownership_across_sessions() {
    let server = Server::start();
    let h = Harness::new("popup-owner");
    let a = session("A");
    let b = session("B");

    // A owns one page; B opens its own page and clicks a delayed-popup button.
    navigate(&h.browser, &a, &format!("{}/noop", server.base))
        .await
        .expect("A page");
    let b_tab = h.browser.new_tab(&b).await.expect("B new tab");
    navigate(&h.browser, &b, &format!("{}/delayed", server.base))
        .await
        .expect("B page");

    let a_snap = h.browser.snapshot(&a, None).await.unwrap();
    let a_ref = ref_for(&a_snap.text, "button \"A Noop\"");
    let b_snap = h.browser.snapshot(&b, None).await.unwrap();
    let b_ref = ref_for(&b_snap.text, "button \"Spawn Delayed\"");

    h.browser
        .act(&b, Some(b_tab.clone()), Act::Click { r#ref: &b_ref })
        .await
        .expect("B delayed click");
    // While B's popup is still pending, A clicks its own button.
    let a_outcome = h
        .browser
        .act(&a, None, Act::Click { r#ref: &a_ref })
        .await
        .expect("A click");
    assert_eq!(
        a_outcome.new_tab, None,
        "A must not adopt B's delayed popup"
    );
    tokio::time::sleep(Duration::from_millis(900)).await;

    let a_tabs = h.browser.tabs(&a).await.unwrap();
    assert!(
        !a_tabs.iter().any(|t| t.url.contains("from=B_DELAYED")),
        "A sees B's popup: {a_tabs:?}"
    );
    let b_tabs = h.browser.tabs(&b).await.unwrap();
    let b_popup = b_tabs
        .iter()
        .find(|t| t.url.contains("from=B_DELAYED"))
        .map(|t| t.tab.clone())
        .unwrap_or_else(|| panic!("B's delayed popup must belong to B: {b_tabs:?}"));
    // Repeated listing is idempotent (no duplicate tabs).
    let again = h.browser.tabs(&b).await.unwrap();
    assert_eq!(
        again
            .iter()
            .filter(|t| t.url.contains("from=B_DELAYED"))
            .count(),
        1
    );
    // Cross-session ref/tab use is refused.
    let b_popup_snap = snapshot_when(&h.browser, &b, &b_popup, "loaded", |snap| {
        snap.text.contains("payload-B_DELAYED")
    })
    .await;
    assert!(b_popup_snap.text.contains("payload-B_DELAYED"));
    let stolen_ref = ref_for(&b_popup_snap.text, "button \"Open Child\"");
    let denied = h
        .browser
        .act(&a, Some(b_popup.clone()), Act::Click { r#ref: &stolen_ref })
        .await
        .expect_err("A cannot act on B's popup");
    assert!(matches!(denied, BrowserError::TabClosed(_)), "{denied:?}");

    // Popup opening its own child popup stays with B.
    let b_child = h
        .browser
        .act(&b, Some(b_popup.clone()), Act::Click { r#ref: &stolen_ref })
        .await
        .expect("child popup click")
        .new_tab;
    let mut child_tabs = h.browser.tabs(&b).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !child_tabs.iter().any(|t| t.url.contains("from=CHILD")) {
        assert!(
            Instant::now() < deadline,
            "child popup not registered: {child_tabs:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
        child_tabs = h.browser.tabs(&b).await.unwrap();
    }
    let child = child_tabs
        .iter()
        .find(|t| t.url.contains("from=CHILD"))
        .map(|t| t.tab.clone())
        .unwrap();
    if let Some(returned) = b_child {
        assert_eq!(returned, child, "click result points at child popup");
    }
    snapshot_when(&h.browser, &b, &child, "loaded", |snap| {
        snap.url.contains("from=CHILD")
    })
    .await;
    h.browser.close_tab(&b, &child).await.unwrap();

    // Opener closes right after creating its popup: the popup was already
    // attributed to the opener's session and stays owned there.
    let opener_tab = h.browser.new_tab(&a).await.expect("opener tab");
    h.browser
        .navigate(
            &a,
            Some(BrowserProduct::Chrome),
            &format!("{}/win-open", server.base),
        )
        .await
        .unwrap();
    let opener_snap = h
        .browser
        .snapshot(&a, Some(opener_tab.clone()))
        .await
        .unwrap();
    let open_ref = ref_for(&opener_snap.text, "button \"Open Window\"");
    let owned_popup = h
        .browser
        .act(
            &a,
            Some(opener_tab.clone()),
            Act::Click { r#ref: &open_ref },
        )
        .await
        .unwrap()
        .new_tab
        .expect("popup created before opener closes");
    h.browser.close_tab(&a, &opener_tab).await.unwrap();
    let a_tabs = h.browser.tabs(&a).await.unwrap();
    assert!(
        a_tabs.iter().any(|t| t.tab == owned_popup),
        "popup stays with opener's session after the opener closes: {a_tabs:?}"
    );
    snapshot_when(&h.browser, &a, &owned_popup, "loaded", |snap| {
        snap.url.contains("from=WIN")
    })
    .await;
    h.browser.close_tab(&a, &owned_popup).await.unwrap();

    // A page created by another host authority (no opener evidence) stays
    // explicitly unowned: neither session claims it, Full keeps its existing
    // visibility contract, and a scoped session cannot operate it.
    let external_url = format!("{}/popup?from=EXTERNAL", server.base);
    let _external_target = external_new_page(&h.profile, &external_url).await;
    let a_tabs = h.browser.tabs(&a).await.unwrap();
    assert!(
        !a_tabs.iter().any(|t| t.url.contains("from=EXTERNAL")),
        "A must not adopt an opener-less external page: {a_tabs:?}"
    );
    let b_tabs = h.browser.tabs(&b).await.unwrap();
    assert!(
        !b_tabs.iter().any(|t| t.url.contains("from=EXTERNAL")),
        "B must not adopt an opener-less external page: {b_tabs:?}"
    );
    let full = h.browser.with_call_authority(true);
    let full_tabs = full.tabs(&a).await.unwrap();
    let unowned = full_tabs
        .iter()
        .find(|t| t.url.contains("from=EXTERNAL"))
        .map(|t| t.tab.clone())
        .unwrap_or_else(|| panic!("unowned page should remain known for Full: {full_tabs:?}"));
    let full_snap = snapshot_when(&full, &a, &unowned, "loaded", |snap| {
        snap.text.contains("payload-EXTERNAL")
    })
    .await;
    assert!(full_snap.text.contains("payload-EXTERNAL"));
    let denied_unowned = h
        .browser
        .snapshot(&a, Some(unowned.clone()))
        .await
        .expect_err("scoped session cannot snapshot an unowned page");
    assert!(
        matches!(denied_unowned, BrowserError::TabClosed(_)),
        "{denied_unowned:?}"
    );

    // Cancel during popup creation: the browser must stay usable and any
    // created popup must still belong to the opener's session.
    navigate(&h.browser, &a, &format!("{}/win-open", server.base))
        .await
        .unwrap();
    let snap = h.browser.snapshot(&a, None).await.unwrap();
    let win_ref = ref_for(&snap.text, "button \"Open Window\"");
    let timed = tokio::time::timeout(
        Duration::from_millis(1),
        h.browser.act(&a, None, Act::Click { r#ref: &win_ref }),
    )
    .await;
    let _ = timed;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ok = h.browser.snapshot(&a, None).await.is_ok();
        if ok || Instant::now() >= deadline {
            assert!(ok, "browser stayed frozen after a cancelled click");
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tabs = h.browser.tabs(&a).await.unwrap();
    for tab in tabs.iter().filter(|t| t.url.contains("from=WIN")) {
        h.browser.close_tab(&a, &tab.tab).await.unwrap();
    }

    let remaining = h.finish().await;
    assert_eq!(remaining, 0, "browser processes left behind");
}

// ── B0-05: snapshot generation and navigation ───────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_snapshot_failure_concurrency_and_navigation() {
    let server = Server::start();
    let h = Harness::new("snapshot");
    let s = session("A");
    navigate(&h.browser, &s, &format!("{}/patch", server.base))
        .await
        .unwrap();
    let first = h.browser.snapshot(&s, None).await.unwrap();
    assert_eq!(
        first.generation, 2,
        "navigate mints generation 1; the first snapshot commits generation 2"
    );
    let old_ok = ref_for(&first.text, "button \"OK\"");
    let patch_ref = ref_for(&first.text, "button \"Patch\"");
    h.browser
        .act(&s, None, Act::Click { r#ref: &patch_ref })
        .await
        .expect("patch click");
    let failed = h
        .browser
        .snapshot(&s, None)
        .await
        .expect_err("snapshot must fail while getBoundingClientRect throws");
    assert!(
        matches!(failed, BrowserError::ActionFailed(_)),
        "{failed:?}"
    );
    // Old ref still valid and usable.
    h.browser
        .act(&s, None, Act::Click { r#ref: &old_ok })
        .await
        .expect("old ref remains usable after a failed snapshot");
    let recovered = h.browser.snapshot(&s, None).await.unwrap();
    assert_eq!(
        recovered.generation,
        first.generation + 1,
        "failed snapshot must not advance generation"
    );
    assert!(recovered.text.contains("ok-clicked"), "{}", recovered.text);
    let stale = h
        .browser
        .act(&s, None, Act::Click { r#ref: &old_ok })
        .await
        .expect_err("successful snapshot supersedes old ref");
    assert!(matches!(stale, BrowserError::RefStale(_)), "{stale:?}");

    // Concurrent snapshots on one tab serialize into distinct generations.
    let gen_before = h.browser.snapshot(&s, None).await.unwrap().generation;
    let browser = Arc::new(h.browser);
    let s1 = s.clone();
    let s2 = s.clone();
    let b1 = browser.clone();
    let b2 = browser.clone();
    let (one, two) = tokio::join!(
        tokio::spawn(async move { b1.snapshot(&s1, None).await }),
        tokio::spawn(async move { b2.snapshot(&s2, None).await })
    );
    let one = one.unwrap().expect("snapshot one");
    let two = two.unwrap().expect("snapshot two");
    let mut gens = vec![one.generation, two.generation];
    gens.sort_unstable();
    assert_eq!(
        gens,
        vec![gen_before + 1, gen_before + 2],
        "concurrent snapshots must not share a generation"
    );

    // Navigation concurrent with a slow snapshot: both are serialized by the
    // tab, and the old page's ref is stale afterward.
    let browser = Arc::try_unwrap(browser).unwrap_or_else(|_| panic!("unique browser"));
    navigate(&browser, &s, &format!("{}/slow", server.base))
        .await
        .unwrap();
    let slow_first = browser.snapshot(&s, None).await.expect("warm slow");
    let slow_ref = ref_for(&slow_first.text, "button \"Slow Button\"");
    // slowOnce was consumed by the warm snapshot; fresh page for the race.
    navigate(&browser, &s, &format!("{}/slow?race=1", server.base))
        .await
        .unwrap();
    let want = format!("{}/target", server.base);
    let browser_arc = Arc::new(browser);
    let bs = browser_arc.clone();
    let sec = s.clone();
    let snap_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        bs.snapshot(&sec, None).await
    });
    let bn = browser_arc.clone();
    let s_nav = s.clone();
    let nav_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        bn.navigate(&s_nav, Some(BrowserProduct::Chrome), &want)
            .await
    });
    let snap_result = snap_task.await.unwrap();
    let nav_result = nav_task.await.unwrap().expect("navigate during snapshot");
    assert!(nav_result.url.contains("/target"), "{}", nav_result.url);
    if let Ok(slow_snap) = snap_result {
        let bad = browser_arc
            .act(&s, None, Act::Click { r#ref: &slow_ref })
            .await;
        assert!(
            matches!(
                bad,
                Err(BrowserError::RefStale(_)) | Err(BrowserError::TabClosed(_))
            ),
            "ref from before navigation must be stale, got {bad:?}"
        );
        let after = browser_arc.snapshot(&s, None).await.unwrap();
        assert!(after.generation > slow_snap.generation);
        assert!(after.text.contains("Target") || after.url.contains("/target"));
    }

    // Closing a tab invalidates its refs and is rejected mechanically.
    let closed_tab = browser_arc.active_tab(&s).await.unwrap();
    let live_snap = browser_arc.snapshot(&s, None).await.unwrap();
    let some_ref = ref_for(&live_snap.text, "heading");
    browser_arc.close_tab(&s, &closed_tab).await.unwrap();
    let closed_err = browser_arc
        .act(
            &s,
            Some(closed_tab.clone()),
            Act::Click { r#ref: &some_ref },
        )
        .await
        .expect_err("closed tab has no usable refs");
    assert!(
        matches!(closed_err, BrowserError::TabClosed(_)),
        "{closed_err:?}"
    );

    // Restarting the browser instance must not revive old-generation refs.
    let browser_arc = Arc::try_unwrap(browser_arc).unwrap_or_else(|_| panic!("unique"));
    browser_arc.shutdown().await;
    navigate(&browser_arc, &s, &format!("{}/patch", server.base))
        .await
        .expect("restart navigate");
    let fresh = browser_arc.snapshot(&s, None).await.unwrap();
    assert!(
        fresh.generation > first.generation + 100,
        "new instance uses a new generation epoch: {}",
        fresh.generation
    );
    let revived = browser_arc
        .act(&s, None, Act::Click { r#ref: &old_ok })
        .await
        .expect_err("old instance ref must not work in a new instance");
    assert!(matches!(revived, BrowserError::RefStale(_)), "{revived:?}");
    browser_arc.shutdown().await;
    let remaining = browser_processes(&h.profile);
    let _ = std::fs::remove_dir_all(&h.root);
    assert_eq!(remaining, 0, "browser processes left behind");
}

// ── B0-07: same-profile conflict ────────────────────────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_same_profile_conflict_preserves_owner() {
    let server = Server::start();
    let h = Harness::new("profile-conflict");
    let a = session("A");
    navigate(&h.browser, &a, &format!("{}/win-open", server.base))
        .await
        .expect("A navigate");
    let port_file = h.profile.join("DevToolsActivePort");
    let before = std::fs::read_to_string(&port_file).expect("A port file");
    assert!(!before.trim().is_empty());

    for attempt in 0..3 {
        let second = h.new_browser_on(&h.profile);
        let b = session("B");
        let error = navigate(&second, &b, &format!("{}/noop", server.base))
            .await
            .expect_err("second instance on the same profile must fail");
        assert!(
            matches!(error, BrowserError::ProfileBusy(_)),
            "attempt {attempt}: expected ProfileBusy, got {error:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&port_file).unwrap(),
            before,
            "attempt {attempt}: the owner's DevToolsActivePort changed"
        );
        second.shutdown().await;
    }
    // A is still fully usable after the conflicts.
    let snap = h.browser.snapshot(&a, None).await.unwrap();
    assert!(snap.text.contains("WinOpen"), "{}", snap.text);
    navigate(&h.browser, &a, &format!("{}/target", server.base))
        .await
        .expect("A navigate after conflicts");
    h.browser.shutdown().await;
    assert_eq!(browser_processes(&h.profile), 0);

    // Same profile can be used again once the owner closed.
    let third = h.new_browser_on(&h.profile);
    let c = session("C");
    navigate(&third, &c, &format!("{}/target", server.base))
        .await
        .expect("reuse after close");
    assert!(
        third
            .snapshot(&c, None)
            .await
            .unwrap()
            .text
            .contains("Target")
    );
    third.shutdown().await;
    assert_eq!(browser_processes(&h.profile), 0);

    // Concurrent starts race on the lock: exactly one wins.
    let race_profile = h.root.join("race-profile");
    let one = h.new_browser_on(&race_profile);
    let two = h.new_browser_on(&race_profile);
    let s1 = session("R1");
    let s2 = session("R2");
    let url_one = format!("{}/target", server.base);
    let url_two = format!("{}/win-open", server.base);
    let (r1, r2) = tokio::join!(navigate(&one, &s1, &url_one), navigate(&two, &s2, &url_two));
    let exactly_one_owner = matches!(
        (&r1, &r2),
        (Ok(_), Err(BrowserError::ProfileBusy(_))) | (Err(BrowserError::ProfileBusy(_)), Ok(_))
    );
    assert!(
        exactly_one_owner,
        "concurrent starts must elect one owner: {r1:?} / {r2:?}"
    );
    one.shutdown().await;
    two.shutdown().await;
    assert_eq!(browser_processes(&race_profile), 0);
    let _ = std::fs::remove_dir_all(&h.root);
}

// ── B0-02: persistent data across graceful shutdown ─────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_graceful_shutdown_preserves_persistent_data_20_rounds() {
    let server = Server::start();
    let root = unique_root("cookie20");
    let env = real_env(&root);
    let profile = root.join("profile");
    let evidence_path = std::env::var("LEVELER_R3B0_EVIDENCE").ok();
    let mut rounds = Vec::new();
    let mut shutdown_ms = Vec::new();

    for round in 0..20 {
        let token = format!(
            "synthetic-{}-{}-{}-{}",
            std::process::id(),
            round,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            rand_suffix(round)
        );
        let s = session("cookie");
        let browser = Browser::new(env.clone(), profile.clone(), None);
        navigate(
            &browser,
            &s,
            &format!("{}/login?token={token}", server.base),
        )
        .await
        .expect("login navigate");
        let mut seeded = false;
        for _ in 0..60 {
            if let Ok(snap) = browser.snapshot(&s, None).await
                && snap.text.contains(&format!("seeded:{token}"))
            {
                seeded = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(seeded, "round {round}: login page did not finish seeding");
        // Server must have received the persistent cookie on a subsequent load.
        navigate(
            &browser,
            &s,
            &format!("{}/who?tag=pre{round}&expect={token}", server.base),
        )
        .await
        .expect("pre who navigate");
        let mut who_text = String::new();
        for _ in 0..60 {
            let snap = browser.snapshot(&s, None).await.expect("who snapshot");
            who_text = snap.text.clone();
            if who_text.contains(&format!("ls:{token}"))
                && who_text.contains(&format!("idb:{token}"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            who_text.contains(&format!("ls:{token}")),
            "round {round}: localStorage marker missing before shutdown: {who_text}"
        );
        assert!(
            who_text.contains(&format!("idb:{token}")),
            "round {round}: IndexedDB marker missing before shutdown: {who_text}"
        );
        let cookie = server
            .cookie_for(&format!("/who?tag=pre{round}"))
            .expect("pre request logged");
        assert!(
            cookie.contains(&format!("r3b0_sid={token}")),
            "round {round}: browser did not send persistent cookie: {cookie}"
        );

        let started = Instant::now();
        browser.shutdown().await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        shutdown_ms.push(elapsed_ms);
        drop(browser);
        let mut live_procs = browser_processes(&profile);
        for _ in 0..60 {
            if live_procs == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            live_procs = browser_processes(&profile);
        }
        assert_eq!(
            live_procs, 0,
            "round {round}: processes left after shutdown"
        );

        // Restart a fresh browser handle over the same profile.
        let restarted = Browser::new(env.clone(), profile.clone(), None);
        let s2 = session("cookie-restart");
        navigate(
            &restarted,
            &s2,
            &format!("{}/who?tag=post{round}", server.base),
        )
        .await
        .expect("restart navigate");
        let mut after_text = String::new();
        for _ in 0..80 {
            let snap = restarted
                .snapshot(&s2, None)
                .await
                .expect("restart snapshot");
            after_text = snap.text.clone();
            if after_text.contains(&format!("ls:{token}"))
                && after_text.contains(&format!("idb:{token}"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let cookie_after = server
            .cookie_for(&format!("/who?tag=post{round}"))
            .expect("post request logged");
        let cookie_kept = cookie_after.contains(&format!("r3b0_sid={token}"));
        let ls_kept = after_text.contains(&format!("ls:{token}"));
        let idb_kept = after_text.contains(&format!("idb:{token}"));
        assert!(
            cookie_kept,
            "round {round}: persistent cookie lost after graceful shutdown: {cookie_after}"
        );
        assert!(
            ls_kept,
            "round {round}: localStorage lost after graceful shutdown: {after_text}"
        );
        assert!(
            idb_kept,
            "round {round}: IndexedDB lost after graceful shutdown: {after_text}"
        );
        restarted.shutdown().await;
        drop(restarted);
        let mut live_procs = browser_processes(&profile);
        for _ in 0..60 {
            if live_procs == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            live_procs = browser_processes(&profile);
        }
        assert_eq!(live_procs, 0, "round {round}: restart processes left");
        rounds.push(serde_json::json!({
            "round": round,
            "token": token,
            "persistent_cookie_kept": cookie_kept,
            "local_storage_kept": ls_kept,
            "indexed_db_kept": idb_kept,
            "shutdown_ms": elapsed_ms,
            "processes_after_shutdown": live_procs,
        }));
        println!(
            "EVIDENCE_R3B0_COOKIE round={round} cookie={cookie_kept} ls={ls_kept} idb={idb_kept} shutdown_ms={elapsed_ms}"
        );
    }
    let avg = shutdown_ms.iter().sum::<u64>() as f64 / shutdown_ms.len() as f64;
    println!(
        "EVIDENCE_R3B0_SHUTDOWN rounds=20 avg_ms={:.1} max_ms={}",
        avg,
        shutdown_ms.iter().max().unwrap_or(&0)
    );
    if let Some(path) = evidence_path {
        let body = serde_json::json!({
            "rounds": rounds,
            "persistent_cookie_kept": rounds.iter().filter(|r| r["persistent_cookie_kept"] == true).count(),
            "local_storage_kept": rounds.iter().filter(|r| r["local_storage_kept"] == true).count(),
            "indexed_db_kept": rounds.iter().filter(|r| r["indexed_db_kept"] == true).count(),
            "shutdown_ms_avg": avg,
            "shutdown_ms_max": shutdown_ms.iter().max().copied().unwrap_or(0),
        });
        std::fs::write(path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
    }
    let remaining = browser_processes(&profile);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(remaining, 0, "processes left after 20 rounds");
}

fn rand_suffix(round: usize) -> u64 {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos() as u64;
    seed.wrapping_mul(6364136223846793005)
        .wrapping_add(round as u64)
}

// ── B0-02: shutdown of an already-exited or exited-by-peer browser ─────────

#[cfg(unix)]
#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_shutdown_after_browser_already_exited_is_bounded_and_clean() {
    let server = Server::start();
    let h = Harness::new("already-exited");
    let s = session("A");
    navigate(&h.browser, &s, &format!("{}/target", server.base))
        .await
        .expect("navigate");
    let pids = browser_pids(&h.profile);
    assert!(!pids.is_empty(), "a live browser must have processes");
    let main = pids[0];
    // Kill the main browser process behind the capability's back (SIGKILL).
    unsafe {
        libc::kill(main, libc::SIGKILL);
    }
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(6), h.browser.shutdown())
        .await
        .expect("shutdown of an already-exited browser must be bounded");
    let elapsed = started.elapsed();
    assert!(
        matches!(h.browser.status().await, BrowserStatus::NotStarted),
        "shutdown clears live state"
    );
    // Repeated shutdown is a no-op.
    tokio::time::timeout(Duration::from_secs(2), h.browser.shutdown())
        .await
        .expect("repeated shutdown is bounded");
    let mut remaining = browser_processes(&h.profile);
    for _ in 0..80 {
        if remaining == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        remaining = browser_processes(&h.profile);
    }
    assert_eq!(
        remaining, 0,
        "descendants left after already-exited shutdown"
    );
    println!(
        "EVIDENCE_R3B0_ALREADY_EXITED shutdown_ms={} remaining=0",
        elapsed.as_millis()
    );
    let _ = std::fs::remove_dir_all(&h.root);
}

// ── Performance probe (opt-in evidence, not a pass/fail timing gate) ───────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_performance_probe() {
    let server = Server::start();
    let root = unique_root("perf");
    let env = real_env(&root);
    let mut first_nav = Vec::new();
    let mut snapshot = Vec::new();
    let mut shutdown = Vec::new();
    let mut window_open = Vec::new();
    let mut conflict = Vec::new();
    let mut discovery = Vec::new();

    for sample in 0..3 {
        let profile = root.join(format!("profile-{sample}"));
        let browser = Browser::new(env.clone(), profile.clone(), None);
        let started = Instant::now();
        let fact = browser.capability_fact().await;
        discovery.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(fact.tool_available);
        let s = session("perf");
        let started = Instant::now();
        navigate(&browser, &s, &format!("{}/target", server.base))
            .await
            .expect("navigate");
        first_nav.push(started.elapsed().as_secs_f64() * 1000.0);
        for _ in 0..5 {
            let started = Instant::now();
            browser.snapshot(&s, None).await.expect("snapshot");
            snapshot.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        // window.open click measurement on the same browser.
        navigate(&browser, &s, &format!("{}/win-open", server.base))
            .await
            .unwrap();
        let snap = browser.snapshot(&s, None).await.unwrap();
        let win_ref = ref_for(&snap.text, "button \"Open Window\"");
        let started = Instant::now();
        let outcome = browser
            .act(&s, None, Act::Click { r#ref: &win_ref })
            .await
            .expect("window.open click");
        window_open.push(started.elapsed().as_secs_f64() * 1000.0);
        if let Some(tab) = outcome.new_tab {
            browser.close_tab(&s, &tab).await.unwrap();
        }
        // Same-profile conflict detection while this instance holds the lock.
        let second = Browser::new(env.clone(), profile.clone(), None);
        let s2 = session("perf2");
        let started = Instant::now();
        let error = navigate(&second, &s2, &format!("{}/target", server.base))
            .await
            .expect_err("second instance conflicts");
        assert!(matches!(error, BrowserError::ProfileBusy(_)), "{error:?}");
        conflict.push(started.elapsed().as_secs_f64() * 1000.0);
        second.shutdown().await;
        let started = Instant::now();
        browser.shutdown().await;
        shutdown.push(started.elapsed().as_secs_f64() * 1000.0);
        drop(browser);
    }
    let median = |values: &mut Vec<f64>| {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        values[values.len() / 2]
    };
    let data = serde_json::json!({
        "samples": 3,
        "discovery_ms_median": median(&mut discovery),
        "first_navigate_ms_median": median(&mut first_nav),
        "snapshot_ms_median": median(&mut snapshot),
        "window_open_click_ms_median": median(&mut window_open),
        "profile_conflict_detect_ms_median": median(&mut conflict),
        "graceful_shutdown_ms_median": median(&mut shutdown),
        "first_navigate_samples_ms": first_nav,
        "snapshot_samples_ms": snapshot,
        "window_open_samples_ms": window_open,
        "conflict_samples_ms": conflict,
        "shutdown_samples_ms": shutdown,
        "chrome_after_exit": browser_processes(&root.join("profile-0")),
    });
    println!("EVIDENCE_R3B0_PERF {}", data);
    if let Ok(path) = std::env::var("LEVELER_R3B0_PERF_EVIDENCE") {
        std::fs::write(path, serde_json::to_vec_pretty(&data).unwrap()).unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}

// ── open-candidate CDP path (no fixed product enum) ─────────────────────────

#[tokio::test]
#[ignore = "real browser acceptance; set LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r3b0_open_candidate_cdp_path_works() {
    let server = Server::start();
    require_acceptance("open-candidate");
    let root = unique_root("open-candidate");
    let env = real_env(&root);
    let exe = PathBuf::from(
        "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    );
    assert!(
        exe.is_file(),
        "BLOCKED: Chrome for Testing executable is required for the open-candidate fixture"
    );
    let profile = root.join("profile");
    let config = BrowserConfiguration {
        default: Some("r3b0-open".into()),
        custom: vec![CustomBrowser {
            id: "r3b0-open".into(),
            name: "R3B0 Open Chromium".into(),
            executable: exe,
            application_path: Some(PathBuf::from("/Applications/Google Chrome for Testing.app")),
        }],
    };
    let browser = Browser::new_with_config(env, profile.clone(), config);
    let fact = browser.capability_fact().await;
    assert!(fact.default_available);
    assert_eq!(fact.default_candidate.as_deref(), Some("r3b0-open"));
    assert!(fact.tool_available);
    let s = session("open");
    browser
        .navigate_selection(&s, None, &format!("{}/win-open", server.base))
        .await
        .expect("open candidate navigate");
    let snap = browser.snapshot(&s, None).await.unwrap();
    assert!(snap.text.contains("WinOpen"));
    let win_ref = ref_for(&snap.text, "button \"Open Window\"");
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        browser.act(&s, None, Act::Click { r#ref: &win_ref }),
    )
    .await
    .expect("open candidate window.open not frozen")
    .unwrap();
    assert!(outcome.new_tab.is_some());
    if let Some(tab) = outcome.new_tab {
        browser.close_tab(&s, &tab).await.unwrap();
    }
    assert!(matches!(browser.status().await, BrowserStatus::Live { .. }));
    browser.shutdown().await;
    assert_eq!(browser_processes(&profile), 0);
    let _ = std::fs::remove_dir_all(&root);
}
