//! R3-C real-browser profile, mode and persistence acceptance.
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test -p leveler-browser --test r3c_profiles_modes -- --ignored --test-threads=1 --nocapture
//! ```

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use leveler_browser::{
    Browser, BrowserConfiguration, BrowserEnvironment, BrowserEnvironmentKind, BrowserError,
    BrowserHostConfig, BrowserMode, BrowserProduct, BrowserSessionId, binding_from_candidate,
    create_managed_profile, discover_all,
};

fn require_acceptance(label: &str) {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE").unwrap_or_else(|_| {
        panic!("BLOCKED {label}: LEVELER_BROWSER_ACCEPTANCE is unset; set it to chrome explicitly")
    });
    if BrowserProduct::parse(&raw) != Some(BrowserProduct::Chrome) {
        panic!("BLOCKED {label}: R3-C tests use Chrome/CDP, got {raw}");
    }
    let env = real_env(&std::env::temp_dir().join(format!("r3c-probe-{label}")));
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
        "leveler-r3c-{}-{}-{}",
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

struct Server {
    base: String,
    stop: Arc<AtomicBool>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        std::thread::spawn(move || serve(stream));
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
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn percent_decode(raw: &str) -> String {
    let mut out = String::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn query_value(query: &str, key: &str) -> Option<String> {
    for part in query.split('&') {
        if let Some((name, value)) = part.split_once('=')
            && name == key
        {
            return Some(percent_decode(value));
        }
    }
    None
}

fn serve(mut stream: TcpStream) {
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
    let first = text.lines().next().unwrap_or("");
    let target = first.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let cookie_header = text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("cookie")
                .then(|| value.trim().to_string())
        })
        .unwrap_or_default();
    let mut extra_headers = String::new();
    let body = match path {
        "/login" => {
            let sid = query_value(query, "sid").unwrap_or_else(|| "anonymous".into());
            let marker = query_value(query, "marker").unwrap_or_else(|| sid.clone());
            extra_headers.push_str(&format!(
                "Set-Cookie: r3c_sid={sid}; Max-Age=86400; Path=/; HttpOnly\r\n"
            ));
            login_page(&marker)
        }
        "/session-login" => {
            let sid = query_value(query, "sid").unwrap_or_else(|| "session".into());
            extra_headers.push_str(&format!("Set-Cookie: r3c_session={sid}; Path=/; HttpOnly\r\n"));
            login_page(&sid)
        }
        "/who" => {
            let sid = cookie_header
                .split(';')
                .find_map(|part| {
                    let part = part.trim();
                    part.strip_prefix("r3c_sid=").map(str::to_string)
                })
                .unwrap_or_else(|| "none".into());
            let session = cookie_header
                .split(';')
                .find_map(|part| part.trim().strip_prefix("r3c_session=").map(str::to_string))
                .unwrap_or_else(|| "none".into());
            who_page(&sid, &session)
        }
        "/page" => {
            let marker = query_value(query, "marker").unwrap_or_else(|| "plain".into());
            format!(
                "<!doctype html><html><head><title>Page</title></head><body><h1>PAGE {marker}</h1></body></html>"
            )
        }
        _ => "<!doctype html><html><head><title>Not found</title></head><body><h1>404</h1></body></html>".into(),
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn login_page(marker: &str) -> String {
    let marker_json = serde_json::to_string(marker).unwrap();
    format!(
        "<!doctype html><html><head><title>Login</title></head><body>\
         <h1>LOGIN {marker}</h1>\
         <div id=\"ls\">pending</div><div id=\"idb\">pending</div>\
         <script>\
         localStorage.setItem('r3c_ls', {marker_json});\
         document.getElementById('ls').textContent='LS '+localStorage.getItem('r3c_ls');\
         var req=indexedDB.open('r3c_db',1);\
         req.onupgradeneeded=function(e){{e.target.result.createObjectStore('kv');}};\
         req.onsuccess=function(e){{var db=e.target.result; var tx=db.transaction('kv','readwrite');\
           tx.objectStore('kv').put({marker_json},'marker');\
           tx.oncomplete=function(){{document.getElementById('idb').textContent='IDB '+{marker_json};}};}};\
         </script></body></html>"
    )
}

fn who_page(sid: &str, session: &str) -> String {
    let session_json = serde_json::to_string(session).unwrap();
    format!(
        "<!doctype html><html><head><title>Who</title></head><body>\
         <h1>WHO {sid}</h1><div id=\"session\">SESSION {session}</div>\
         <div id=\"ls\">pending</div><div id=\"idb\">pending</div>\
         <script>\
         document.getElementById('session').textContent='SESSION '+{session_json};\
         document.getElementById('ls').textContent='LS '+(localStorage.getItem('r3c_ls')||'none');\
         var req=indexedDB.open('r3c_db',1);\
         req.onupgradeneeded=function(e){{e.target.result.createObjectStore('kv');}};\
         req.onsuccess=function(e){{var db=e.target.result; var tx=db.transaction('kv','readonly');\
           var r=tx.objectStore('kv').get('marker');\
           r.onsuccess=function(){{document.getElementById('idb').textContent='IDB '+(r.result||'none');}};\
           r.onerror=function(){{document.getElementById('idb').textContent='IDB none';}};}};\
         </script></body></html>"
    )
}

struct Harness {
    root: PathBuf,
    env: leveler_core::EnvSnapshot,
}

impl Harness {
    fn new(label: &str) -> Self {
        require_acceptance(label);
        let root = unique_root(label);
        let env = real_env(&root);
        Self { root, env }
    }

    fn host_config(&self, mode: BrowserMode) -> BrowserHostConfig {
        let mut config = BrowserHostConfig::empty(self.root.join("ephemeral"));
        config.ephemeral_mode = mode;
        config.legacy_profile_dir = self.root.join("legacy-profile");
        config.session_state_dir = Some(self.root.join("session-selections"));
        config
    }

    fn browser(&self, mode: BrowserMode) -> Browser {
        Browser::new_with_host_config(
            self.env.clone(),
            BrowserConfiguration::default(),
            self.host_config(mode),
        )
    }

    fn browser_with(&self, host: BrowserHostConfig) -> Browser {
        Browser::new_with_host_config(self.env.clone(), BrowserConfiguration::default(), host)
    }

    fn temporary_env(&self, id: &str, name: &str, mode: BrowserMode) -> BrowserEnvironment {
        let root = self.root.join("temporary-profiles");
        let (data, lock) = create_managed_profile(&root, id, "temporary").unwrap();
        let report = discover_all(&self.env);
        let candidate = report
            .automation_default()
            .expect("a real Chrome candidate for profile binding");
        BrowserEnvironment {
            id: id.to_string(),
            display_name: name.to_string(),
            kind: BrowserEnvironmentKind::Temporary,
            profile_dir: data,
            lock_path: lock,
            mode,
            binding: Some(binding_from_candidate(&candidate)),
            exposed_to_agents: true,
            last_version: None,
        }
    }

    fn persistent_env(&self, id: &str, name: &str, mode: BrowserMode) -> BrowserEnvironment {
        let root = self.root.join("profiles");
        let (data, lock) = create_managed_profile(&root, id, "persistent").unwrap();
        let report = discover_all(&self.env);
        let candidate = report
            .automation_default()
            .expect("a real Chrome candidate for profile binding");
        let binding = binding_from_candidate(&candidate);
        BrowserEnvironment {
            id: id.to_string(),
            display_name: name.to_string(),
            kind: BrowserEnvironmentKind::Persistent,
            profile_dir: data,
            lock_path: lock,
            mode,
            binding: Some(binding),
            exposed_to_agents: true,
            last_version: None,
        }
    }

    async fn finish(self) -> usize {
        let remaining = processes_for(&self.root);
        let _ = std::fs::remove_dir_all(&self.root);
        remaining
    }
}

fn processes_for(root: &Path) -> usize {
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

fn main_processes_for(profile_dir: &Path) -> Vec<String> {
    let needle = profile_dir.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .filter(|line| line.contains("--user-data-dir=") && !line.contains("--type="))
        .map(str::to_string)
        .collect()
}

fn main_pids_for(profile_dir: &Path) -> Vec<i32> {
    main_processes_for(profile_dir)
        .iter()
        .filter_map(|line| line.split_whitespace().next().and_then(|p| p.parse().ok()))
        .collect()
}

async fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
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

fn session(name: &str) -> BrowserSessionId {
    BrowserSessionId::new(name)
}

async fn snapshot_until(browser: &Browser, session: &BrowserSessionId, expected: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let snap = browser.snapshot(session, None).await.expect("snapshot");
        if snap.text.contains(expected) {
            return snap.text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "snapshot never contained {expected:?}: {}",
            snap.text
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn ephemeral_entries(root: &Path) -> usize {
    std::fs::read_dir(root.join("ephemeral"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("tmp_"))
                .count()
        })
        .unwrap_or(0)
}

async fn login(
    browser: &Browser,
    session: &BrowserSessionId,
    environment: Option<&str>,
    server: &Server,
    sid: &str,
    marker: &str,
) {
    let url = format!("{}/login?sid={sid}&marker={marker}", server.base);
    browser
        .navigate_selection_in(session, environment, None, &url)
        .await
        .expect("login navigate");
    snapshot_until(browser, session, &format!("IDB {marker}")).await;
}

async fn verify_who(
    browser: &Browser,
    session: &BrowserSessionId,
    environment: Option<&str>,
    server: &Server,
    sid: &str,
    marker: &str,
) {
    let url = format!("{}/who", server.base);
    browser
        .navigate_selection_in(session, environment, None, &url)
        .await
        .expect("who navigate");
    let text = snapshot_until(browser, session, &format!("IDB {marker}")).await;
    assert!(
        text.contains(&format!("WHO {sid}")),
        "cookie mismatch:\n{text}"
    );
    assert!(
        text.contains(&format!("LS {marker}")),
        "localStorage mismatch:\n{text}"
    );
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3c_four_mode_combinations_use_real_launch_flags_and_clean_up() {
    let h = Harness::new("four-modes");
    let server = Server::start();
    let url = format!("{}/page?marker=modes", server.base);

    // Temporary + Headless
    let browser = h.browser(BrowserMode::Headless);
    let s = session("temp-headless");
    let outcome = browser
        .navigate_selection_in(&s, None, None, &url)
        .await
        .unwrap();
    let env = outcome.environment.unwrap();
    assert_eq!(env.kind, BrowserEnvironmentKind::Ephemeral);
    assert_eq!(env.mode, BrowserMode::Headless);
    let profile_dir = h.root.join("ephemeral").join(&env.id).join("data");
    let main = main_processes_for(&profile_dir);
    assert_eq!(main.len(), 1, "{main:?}");
    assert!(main[0].contains("--headless=new"), "{}", main[0]);
    browser.shutdown().await;
    wait_until(
        || processes_for(&h.root) == 0,
        "temp headless processes gone",
    )
    .await;
    assert_eq!(ephemeral_entries(&h.root), 0);

    // Temporary + Headed
    let browser = h.browser(BrowserMode::Headed);
    let s = session("temp-headed");
    let outcome = browser
        .navigate_selection_in(&s, None, None, &url)
        .await
        .unwrap();
    let env = outcome.environment.unwrap();
    assert_eq!(env.kind, BrowserEnvironmentKind::Ephemeral);
    assert_eq!(env.mode, BrowserMode::Headed);
    let profile_dir = h.root.join("ephemeral").join(&env.id).join("data");
    let main = main_processes_for(&profile_dir);
    assert_eq!(main.len(), 1, "{main:?}");
    assert!(
        !main[0].contains("--headless=new"),
        "headed launch: {}",
        main[0]
    );
    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "temp headed processes gone").await;
    assert_eq!(ephemeral_entries(&h.root), 0);

    // Persistent + Headless
    let env_headless = h.persistent_env("prof_modes_hl", "Modes Headless", BrowserMode::Headless);
    let mut host = h.host_config(BrowserMode::Headless);
    host.environments = vec![env_headless.clone()];
    let browser = h.browser_with(host);
    let s = session("persist-headless");
    browser
        .navigate_selection_in(&s, Some("prof_modes_hl"), None, &url)
        .await
        .unwrap();
    let main = main_processes_for(&env_headless.profile_dir);
    assert_eq!(main.len(), 1, "{main:?}");
    assert!(main[0].contains("--headless=new"), "{}", main[0]);
    browser.shutdown().await;
    wait_until(
        || processes_for(&h.root) == 0,
        "persist headless processes gone",
    )
    .await;
    assert!(env_headless.profile_dir.is_dir());

    // Persistent + Headed
    let env_headed = h.persistent_env("prof_modes_hd", "Modes Headed", BrowserMode::Headed);
    let mut host = h.host_config(BrowserMode::Headless);
    host.environments = vec![env_headed.clone()];
    let browser = h.browser_with(host);
    let s = session("persist-headed");
    browser
        .navigate_selection_in(&s, Some("prof_modes_hd"), None, &url)
        .await
        .unwrap();
    let main = main_processes_for(&env_headed.profile_dir);
    assert_eq!(main.len(), 1, "{main:?}");
    assert!(
        !main[0].contains("--headless=new"),
        "headed launch: {}",
        main[0]
    );
    browser.shutdown().await;
    wait_until(
        || processes_for(&h.root) == 0,
        "persist headed processes gone",
    )
    .await;
    assert!(env_headed.profile_dir.is_dir());
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3c_persistent_cookie_20_rounds_and_mode_switches_10_each() {
    let h = Harness::new("persistence");
    let server = Server::start();
    let env = h.persistent_env("prof_persist", "Persistent", BrowserMode::Headless);
    let host = |mode: BrowserMode| {
        let mut config = h.host_config(BrowserMode::Headless);
        let mut env = env.clone();
        env.mode = mode;
        config.environments = vec![env];
        config
    };
    let s = session("persist");

    // 20 normal close cycles: persistent cookie, localStorage and IndexedDB.
    for round in 0..20 {
        let sid = format!("persist-{round}-{}", std::process::id());
        let marker = format!("marker-{round}");
        let browser = h.browser_with(host(BrowserMode::Headless));
        login(&browser, &s, Some("prof_persist"), &server, &sid, &marker).await;
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "round process gone").await;
        let browser = h.browser_with(host(BrowserMode::Headless));
        verify_who(&browser, &s, Some("prof_persist"), &server, &sid, &marker).await;
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "verify process gone").await;
    }

    // 10 headed -> headless cycles: headed login, graceful close, headless reuse.
    for round in 0..10 {
        let sid = format!("hl-{round}");
        let marker = format!("hlmarker-{round}");
        let browser = h.browser_with(host(BrowserMode::Headed));
        login(&browser, &s, Some("prof_persist"), &server, &sid, &marker).await;
        let main = main_processes_for(&env.profile_dir);
        assert!(
            main.len() == 1 && !main[0].contains("--headless=new"),
            "round {round} must launch headed: {main:?}"
        );
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "headed close gone").await;
        let browser = h.browser_with(host(BrowserMode::Headless));
        verify_who(&browser, &s, Some("prof_persist"), &server, &sid, &marker).await;
        let main = main_processes_for(&env.profile_dir);
        assert!(main[0].contains("--headless=new"), "{}", main[0]);
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "headless close gone").await;
    }

    // 10 headless -> headed cycles.
    for round in 0..10 {
        let sid = format!("lh-{round}");
        let marker = format!("lhmarker-{round}");
        let browser = h.browser_with(host(BrowserMode::Headless));
        login(&browser, &s, Some("prof_persist"), &server, &sid, &marker).await;
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "headless close gone").await;
        let browser = h.browser_with(host(BrowserMode::Headed));
        verify_who(&browser, &s, Some("prof_persist"), &server, &sid, &marker).await;
        let main = main_processes_for(&env.profile_dir);
        assert!(!main[0].contains("--headless=new"), "{main:?}");
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "headed close gone").await;
    }

    // Session cookie is not persistent across a normal close, while the
    // persistent cookie from this profile remains.
    let browser = h.browser_with(host(BrowserMode::Headless));
    let session_login = format!("{}/session-login?sid=transient", server.base);
    browser
        .navigate_selection_in(&s, Some("prof_persist"), None, &session_login)
        .await
        .unwrap();
    snapshot_until(&browser, &s, "LS transient").await;
    browser.shutdown().await;
    wait_until(
        || processes_for(&h.root) == 0,
        "session cookie process gone",
    )
    .await;
    let browser = h.browser_with(host(BrowserMode::Headless));
    browser
        .navigate_selection_in(
            &s,
            Some("prof_persist"),
            None,
            &format!("{}/who", server.base),
        )
        .await
        .unwrap();
    let text = snapshot_until(&browser, &s, "SESSION none").await;
    assert!(
        text.contains("SESSION none"),
        "session cookie must not persist:\n{text}"
    );
    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "final process gone").await;

    assert!(env.profile_dir.is_dir());
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3c_two_persistent_profiles_isolate_accounts_for_10_concurrent_rounds() {
    let h = Harness::new("two-profiles");
    let server = Server::start();
    let personal = h.persistent_env("prof_personal", "Personal", BrowserMode::Headless);
    let business = h.persistent_env("prof_business", "Business", BrowserMode::Headless);
    let mut host = h.host_config(BrowserMode::Headless);
    host.environments = vec![personal.clone(), business.clone()];
    let a = session("account-a");
    let b = session("account-b");

    let token_a = "alice-account".to_string();
    let token_b = "bob-account".to_string();
    let marker_a = "ls-alice-account".to_string();
    let marker_b = "ls-bob-account".to_string();
    for round in 0..10 {
        let browser = h.browser_with(host.clone());
        // Seed distinct accounts once into the two environments; every later
        // round proves both persisted accounts remain separate and valid.
        if round == 0 {
            login(
                &browser,
                &a,
                Some("prof_personal"),
                &server,
                &token_a,
                &marker_a,
            )
            .await;
            login(
                &browser,
                &b,
                Some("prof_business"),
                &server,
                &token_b,
                &marker_b,
            )
            .await;
        }
        // Both environments access the same site simultaneously.
        let who_url = format!("{}/who", server.base);
        let (ra, rb) = tokio::join!(
            browser.navigate_selection_in(&a, Some("prof_personal"), None, &who_url),
            browser.navigate_selection_in(&b, Some("prof_business"), None, &who_url),
        );
        ra.expect("personal who");
        rb.expect("business who");
        let text_a = snapshot_until(&browser, &a, &format!("IDB {marker_a}")).await;
        let text_b = snapshot_until(&browser, &b, &format!("IDB {marker_b}")).await;
        assert!(text_a.contains(&format!("WHO {token_a}")), "{text_a}");
        assert!(text_a.contains(&format!("LS {marker_a}")), "{text_a}");
        assert!(!text_a.contains(&token_b), "cross-account leak:\n{text_a}");
        assert!(text_b.contains(&format!("WHO {token_b}")), "{text_b}");
        assert!(text_b.contains(&format!("LS {marker_b}")), "{text_b}");
        assert!(!text_b.contains(&token_a), "cross-account leak:\n{text_b}");

        // Closing one instance leaves the other running.
        browser.close_session(&a).await;
        wait_until(
            || main_pids_for(&personal.profile_dir).is_empty(),
            "personal process gone",
        )
        .await;
        let still_b = browser.snapshot(&b, None).await.unwrap();
        assert!(still_b.text.contains(&format!("WHO {token_b}")));
        browser.shutdown().await;
        wait_until(|| processes_for(&h.root) == 0, "round processes gone").await;
    }

    assert!(personal.profile_dir.is_dir());
    assert!(business.profile_dir.is_dir());
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3c_manual_open_lifecycle_binding_and_version_guards() {
    let h = Harness::new("manual-open");
    let server = Server::start();
    let env = h.persistent_env("prof_manual", "Manual", BrowserMode::Headed);
    let mut host = h.host_config(BrowserMode::Headless);
    host.environments = vec![env.clone()];
    let browser = h.browser_with(host.clone());
    let agent = session("agent-session");

    // Manual open is owned by the user, not an Agent session.
    let opened = browser
        .open_environment(
            "prof_manual",
            Some(BrowserMode::Headed),
            "test-manual",
            false,
        )
        .await
        .expect("manual headed open");
    assert_eq!(opened.state, leveler_browser::BrowserInstanceState::Live);
    let main = main_processes_for(&env.profile_dir);
    assert_eq!(main.len(), 1, "{main:?}");
    assert!(!main[0].contains("--headless=new"), "{main:?}");

    // Agent sessions see the profile as busy and cannot steal it.
    let busy = browser
        .navigate_selection_in(
            &agent,
            Some("prof_manual"),
            None,
            &format!("{}/page?marker=busy", server.base),
        )
        .await
        .expect_err("manual instance must block agents");
    assert!(matches!(busy, BrowserError::ProfileBusy(_)), "{busy:?}");

    // A second manual open in the same mode reuses the live instance; a mode
    // change requires an explicit restart (or close + reopen).
    let same = browser
        .open_environment(
            "prof_manual",
            Some(BrowserMode::Headed),
            "test-manual",
            false,
        )
        .await
        .unwrap();
    assert_eq!(same.state, leveler_browser::BrowserInstanceState::Live);
    let restart_needed = browser
        .open_environment(
            "prof_manual",
            Some(BrowserMode::Headless),
            "test-manual",
            false,
        )
        .await
        .expect_err("mode change requires explicit restart");
    assert!(
        matches!(restart_needed, BrowserError::Conflict(_)),
        "{restart_needed:?}"
    );

    let closed = browser.close_environment("prof_manual").await.unwrap();
    assert_eq!(closed.state, leveler_browser::BrowserInstanceState::Closed);
    wait_until(
        || processes_for(&h.root) == 0,
        "manual close processes gone",
    )
    .await;
    assert!(env.profile_dir.is_dir(), "persistent data preserved");

    // Reopen headless: real launch flag is headless and data survives.
    let opened = browser
        .open_environment(
            "prof_manual",
            Some(BrowserMode::Headless),
            "test-manual",
            true,
        )
        .await
        .unwrap();
    assert_eq!(opened.state, leveler_browser::BrowserInstanceState::Live);
    let main = main_processes_for(&env.profile_dir);
    assert!(main[0].contains("--headless=new"), "{main:?}");
    // Explíct user restart from headless -> headed is allowed for the manual
    // owner and performs a real graceful close + relaunch.
    let restarted = browser
        .open_environment(
            "prof_manual",
            Some(BrowserMode::Headed),
            "test-manual",
            true,
        )
        .await
        .unwrap();
    assert_eq!(restarted.state, leveler_browser::BrowserInstanceState::Live);
    let main = main_processes_for(&env.profile_dir);
    assert!(!main[0].contains("--headless=new"), "{main:?}");

    // Simulate the user closing the browser process: status detects it, the
    // instance is released and the profile lock becomes available again.
    let pids = main_pids_for(&env.profile_dir);
    for pid in pids {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status();
    }
    wait_until(
        || processes_for(&h.root) == 0,
        "closed window processes gone",
    )
    .await;
    let status = browser.environment_status("prof_manual").await.unwrap();
    assert_eq!(status.state, leveler_browser::BrowserInstanceState::Closed);
    let reopened = browser
        .open_environment(
            "prof_manual",
            Some(BrowserMode::Headless),
            "test-manual",
            true,
        )
        .await
        .unwrap();
    assert_eq!(reopened.state, leveler_browser::BrowserInstanceState::Live);
    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "final manual process gone").await;

    // Binding mismatch, missing channel and downgrade protection.
    let mismatch = browser
        .navigate_selection_in(
            &agent,
            Some("prof_manual"),
            Some(leveler_browser::BrowserSelection::Product(
                BrowserProduct::Edge,
            )),
            &format!("{}/page?marker=edge", server.base),
        )
        .await
        .expect_err("cross-product binding conflict");
    assert!(
        matches!(mismatch, BrowserError::Conflict(_)),
        "{mismatch:?}"
    );

    let mut wrong_channel = env.clone();
    wrong_channel.binding.as_mut().unwrap().channel = "no-such-channel".into();
    let mut wrong_host = host.clone();
    wrong_host.environments = vec![wrong_channel];
    let browser = h.browser_with(wrong_host);
    let unavailable = browser
        .navigate_selection_in(
            &agent,
            Some("prof_manual"),
            None,
            &format!("{}/page?marker=wrong", server.base),
        )
        .await
        .expect_err("unavailable bound channel");
    assert!(
        matches!(unavailable, BrowserError::Unavailable(_)),
        "{unavailable:?}"
    );
    browser.shutdown().await;

    let mut downgrade = env.clone();
    downgrade.last_version = Some("999.0.0.0".into());
    let mut downgrade_host = host.clone();
    downgrade_host.environments = vec![downgrade];
    let browser = h.browser_with(downgrade_host);
    let refused = browser
        .navigate_selection_in(
            &agent,
            Some("prof_manual"),
            None,
            &format!("{}/page?marker=downgrade", server.base),
        )
        .await
        .expect_err("downgrade refused");
    assert!(matches!(refused, BrowserError::Conflict(_)), "{refused:?}");
    assert!(refused.to_string().contains("older"), "{refused}");
    assert!(
        env.profile_dir.is_dir(),
        "downgrade refusal keeps profile data"
    );
    browser.shutdown().await;

    // Same product upgrade/same version is allowed and the observed version
    // is reported to the Host observer.
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_clone = seen.clone();
    let mut upgrade = env.clone();
    upgrade.last_version = Some("1.0.0.0".into());
    let mut upgrade_host = host.clone();
    upgrade_host.environments = vec![upgrade];
    let browser = h.browser_with(upgrade_host);
    browser.set_version_observer(Arc::new(move |id, version| {
        seen_clone.lock().unwrap().push(format!("{id}:{version}"));
    }));
    browser
        .navigate_selection_in(
            &agent,
            Some("prof_manual"),
            None,
            &format!("{}/page?marker=upgrade", server.base),
        )
        .await
        .expect("upgrade allowed");
    assert_eq!(seen.lock().unwrap().len(), 1, "{seen:?}");
    assert!(seen.lock().unwrap()[0].starts_with("prof_manual:"));
    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "guard processes gone").await;
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3c_configured_temporary_profiles_clean_data_on_release_but_keep_config() {
    let h = Harness::new("temporary-profile");
    let server = Server::start();
    let env = h.temporary_env("prof_temp_scratch", "Scratch", BrowserMode::Headless);
    let mut host = h.host_config(BrowserMode::Headless);
    host.environments = vec![env.clone()];
    let browser = h.browser_with(host.clone());
    let session = session("temp-agent");
    browser
        .navigate_selection_in(
            &session,
            Some("prof_temp_scratch"),
            None,
            &format!("{}/login?sid=scratch&marker=scratch", server.base),
        )
        .await
        .unwrap();
    snapshot_until(&browser, &session, "LS scratch").await;
    assert!(env.profile_dir.is_dir());
    browser.close_session(&session).await;
    wait_until(|| processes_for(&h.root) == 0, "temp session browser gone").await;
    // Data directory removed; container marker/config remain for the next open.
    assert!(!env.profile_dir.exists(), "temporary data must be removed");
    assert!(
        env.profile_dir
            .parent()
            .unwrap()
            .join("owner.json")
            .is_file()
    );

    // Manual temporary open + close also removes its browser data.
    let opened = browser
        .open_environment(
            "prof_temp_scratch",
            Some(BrowserMode::Headless),
            "desktop",
            false,
        )
        .await
        .unwrap();
    assert_eq!(opened.state, leveler_browser::BrowserInstanceState::Live);
    assert!(env.profile_dir.is_dir());
    browser
        .close_environment("prof_temp_scratch")
        .await
        .unwrap();
    wait_until(|| processes_for(&h.root) == 0, "manual temp browser gone").await;
    assert!(
        !env.profile_dir.exists(),
        "manual temporary close removes data"
    );
    assert!(
        env.profile_dir
            .parent()
            .unwrap()
            .join("owner.json")
            .is_file()
    );
    browser.shutdown().await;
    assert_eq!(h.finish().await, 0);
}
