//! R3-B hosted multi-instance / per-session isolation acceptance.
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test -p leveler-browser --test r3b_multi_instance -- --ignored --test-threads=1 --nocapture
//! ```

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use leveler_browser::{
    Act, Browser, BrowserConfiguration, BrowserEnvironment, BrowserEnvironmentKind, BrowserError,
    BrowserHostConfig, BrowserMode, BrowserProduct, BrowserSessionId, BrowserStatus,
    create_managed_profile,
};

fn require_acceptance(label: &str) {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE").unwrap_or_else(|_| {
        panic!("BLOCKED {label}: LEVELER_BROWSER_ACCEPTANCE is unset; set it to chrome explicitly")
    });
    if BrowserProduct::parse(&raw) != Some(BrowserProduct::Chrome) {
        panic!("BLOCKED {label}: R3-B multi-instance tests use Chrome/CDP, got {raw}");
    }
    let env = real_env(&std::env::temp_dir().join(format!("r3b-probe-{label}")));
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
        "leveler-r3b-{}-{}-{}",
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

fn serve(mut stream: TcpStream) {
    let mut request = [0u8; 4096];
    let Ok(read) = stream.read(&mut request) else {
        return;
    };
    let text = String::from_utf8_lossy(&request[..read]);
    let path = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let label = path.trim_start_matches('/').replace(['/', '?', '&'], "-");
    let body = format!(
        "<!doctype html><html><head><title>Page {label}</title></head><body><h1 id=\"heading\">Page {label}</h1><p id=\"marker\">marker-{label}</p><button onclick=\"document.getElementById('marker').textContent='clicked-{label}'\">Mark</button></body></html>"
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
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

    fn host_config(&self) -> BrowserHostConfig {
        let mut config = BrowserHostConfig::empty(self.root.join("ephemeral"));
        config.legacy_profile_dir = self.root.join("legacy-profile");
        config.session_state_dir = Some(self.root.join("session-selections"));
        config
    }

    fn browser(&self) -> Browser {
        Browser::new_with_host_config(
            self.env.clone(),
            BrowserConfiguration::default(),
            self.host_config(),
        )
    }

    fn browser_with(&self, host: BrowserHostConfig) -> Browser {
        Browser::new_with_host_config(self.env.clone(), BrowserConfiguration::default(), host)
    }

    fn persistent_env(&self, id: &str, mode: BrowserMode) -> BrowserEnvironment {
        let root = self.root.join("profiles");
        let (data, lock) = create_managed_profile(&root, id, "persistent").unwrap();
        BrowserEnvironment {
            id: id.to_string(),
            display_name: format!("Profile {id}"),
            kind: BrowserEnvironmentKind::Persistent,
            profile_dir: data,
            lock_path: lock,
            mode,
            binding: None,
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

fn main_pids(root: &Path) -> Vec<i32> {
    let needle = root.to_string_lossy().into_owned();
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

fn ephemeral_entries(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root.join("ephemeral"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("tmp_"))
                })
                .collect()
        })
        .unwrap_or_default()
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
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn session(name: &str) -> BrowserSessionId {
    BrowserSessionId::new(name)
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3b_default_ephemeral_is_per_session_and_reuses_within_session() {
    let h = Harness::new("isolated");
    let server = Server::start();
    let browser = h.browser();
    let a = session("session-a");
    let b = session("session-b");

    // No browser is started until a browser operation asks for one.
    assert!(matches!(browser.status().await, BrowserStatus::NotStarted));
    assert!(ephemeral_entries(&h.root).is_empty());
    assert_eq!(processes_for(&h.root), 0);

    let url_a = format!("{}/page-a", server.base);
    let url_b = format!("{}/page-b", server.base);
    browser
        .navigate_selection_in(&a, None, None, &url_a)
        .await
        .expect("session A navigate");
    assert_eq!(ephemeral_entries(&h.root).len(), 1);
    let main_a = main_pids(&h.root);
    assert_eq!(main_a.len(), 1, "one real instance for session A");

    // Same session reuses its instance and tab.
    let second = browser
        .navigate_selection_in(&a, None, None, &url_a)
        .await
        .expect("session A reuse");
    assert!(second.url.ends_with("/page-a"));
    assert_eq!(ephemeral_entries(&h.root).len(), 1);
    assert_eq!(main_pids(&h.root), main_a);
    assert_eq!(browser.tabs(&a).await.unwrap().len(), 1);

    // A second session gets its own instance, temporary profile and pages.
    browser
        .navigate_selection_in(&b, None, None, &url_b)
        .await
        .expect("session B navigate");
    assert_eq!(ephemeral_entries(&h.root).len(), 2);
    assert_eq!(main_pids(&h.root).len(), 2);
    let snap_a = browser.snapshot(&a, None).await.unwrap();
    let snap_b = browser.snapshot(&b, None).await.unwrap();
    assert!(snap_a.text.contains("marker-page-a"), "{}", snap_a.text);
    assert!(snap_b.text.contains("marker-page-b"), "{}", snap_b.text);
    assert!(snap_a.environment.is_some());
    assert_ne!(
        snap_a.environment.as_ref().unwrap().id,
        snap_b.environment.as_ref().unwrap().id
    );

    // Closing session B releases only B's instance/temporary profile.
    browser.close_session(&b).await;
    wait_until(
        || main_pids(&h.root).len() == 1,
        "session B browser process gone",
    )
    .await;
    assert_eq!(ephemeral_entries(&h.root).len(), 1);
    let after = browser.snapshot(&a, None).await.unwrap();
    assert!(after.text.contains("marker-page-a"), "{}", after.text);
    // B no longer has a browser environment.
    assert!(matches!(
        browser.snapshot(&b, None).await,
        Err(BrowserError::Unavailable(_))
    ));

    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "all browser processes gone").await;
    assert!(ephemeral_entries(&h.root).is_empty());
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3b_parent_child_and_sibling_scopes_do_not_share_pages() {
    let h = Harness::new("parent-child");
    let server = Server::start();
    let browser = h.browser();
    let parent = session("session-parent");
    let child = session("session-parent:agent:child-1");
    let sibling = session("session-parent:agent:child-2");

    browser
        .navigate_selection_in(&parent, None, None, &format!("{}/parent-a", server.base))
        .await
        .expect("parent navigate");
    let child_outcome = browser
        .navigate_selection_in(&child, None, None, &format!("{}/child-b", server.base))
        .await
        .expect("child navigate");
    let sibling_outcome = browser
        .navigate_selection_in(&sibling, None, None, &format!("{}/sibling-c", server.base))
        .await
        .expect("sibling navigate");
    assert!(child_outcome.url.ends_with("/child-b"));
    assert!(sibling_outcome.url.ends_with("/sibling-c"));
    assert!(
        browser
            .snapshot(&parent, None)
            .await
            .unwrap()
            .text
            .contains("marker-parent-a")
    );
    assert!(
        browser
            .snapshot(&child, None)
            .await
            .unwrap()
            .text
            .contains("marker-child-b")
    );
    assert!(
        browser
            .snapshot(&sibling, None)
            .await
            .unwrap()
            .text
            .contains("marker-sibling-c")
    );
    assert_eq!(ephemeral_entries(&h.root).len(), 3);
    assert_eq!(main_pids(&h.root).len(), 3);

    // The parent's page can still be operated after children navigated.
    let parent_snap = browser.snapshot(&parent, None).await.unwrap();
    let ref_line = parent_snap
        .text
        .lines()
        .find(|line| line.contains("button \"Mark\""))
        .expect("parent button ref");
    let r = ref_line
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
        .map(|(token, _)| token.to_string())
        .unwrap();
    browser
        .act(&parent, None, Act::Click { r#ref: &r })
        .await
        .expect("parent click");
    assert!(
        browser
            .snapshot(&parent, None)
            .await
            .unwrap()
            .text
            .contains("clicked-parent-a")
    );

    // A finished child releases only its own scope.
    browser.close_session(&child).await;
    wait_until(
        || main_pids(&h.root).len() == 2,
        "child browser process gone",
    )
    .await;
    assert_eq!(ephemeral_entries(&h.root).len(), 2);
    assert!(
        browser
            .snapshot(&parent, None)
            .await
            .unwrap()
            .text
            .contains("clicked-parent-a")
    );
    assert!(
        browser
            .snapshot(&sibling, None)
            .await
            .unwrap()
            .text
            .contains("marker-sibling-c")
    );

    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "all processes gone").await;
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3b_concurrent_first_calls_create_one_instance_per_scope() {
    let h = Harness::new("concurrent");
    let server = Server::start();
    let browser = Arc::new(h.browser());
    let a = session("concurrent-a");
    let b = session("concurrent-b");
    let url = format!("{}/same", server.base);
    let (one, two) = tokio::join!(
        browser.navigate_selection_in(&a, None, None, &url),
        browser.navigate_selection_in(&a, None, None, &url),
    );
    assert!(one.is_ok(), "{one:?}");
    assert!(two.is_ok(), "{two:?}");
    assert_eq!(
        ephemeral_entries(&h.root).len(),
        1,
        "one ephemeral env per scope"
    );
    assert_eq!(
        main_pids(&h.root).len(),
        1,
        "one browser instance for one scope"
    );

    let url_b = format!("{}/other", server.base);
    let (x, y) = tokio::join!(
        browser.navigate_selection_in(&b, None, None, &url_b),
        browser.navigate_selection_in(&b, None, None, &url_b),
    );
    assert!(x.is_ok(), "{x:?}");
    assert!(y.is_ok(), "{y:?}");
    assert_eq!(ephemeral_entries(&h.root).len(), 2);
    assert_eq!(main_pids(&h.root).len(), 2);

    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "all processes gone").await;
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3b_persistent_environment_is_exclusive_and_child_cannot_select_it() {
    let h = Harness::new("persistent");
    let server = Server::start();
    let env_a = h.persistent_env("prof_exclusive_a", BrowserMode::Headless);
    let mut host = h.host_config();
    host.environments = vec![env_a.clone()];
    let browser = h.browser_with(host);
    let first = session("session-first");
    let second = session("session-second");
    let child = session("session-first:agent:child");

    browser
        .navigate_selection_in(
            &first,
            Some("prof_exclusive_a"),
            None,
            &format!("{}/first", server.base),
        )
        .await
        .expect("first session owns profile");
    let busy = browser
        .navigate_selection_in(
            &second,
            Some("prof_exclusive_a"),
            None,
            &format!("{}/second", server.base),
        )
        .await
        .expect_err("second session must be refused");
    assert!(matches!(busy, BrowserError::ProfileBusy(_)), "{busy:?}");
    // The owner remains live and its page is unaffected.
    assert!(
        browser
            .snapshot(&first, None)
            .await
            .unwrap()
            .text
            .contains("marker-first")
    );

    // Child agents never inherit persistent-profile authorization.
    let denied = browser
        .navigate_selection_in(
            &child,
            Some("prof_exclusive_a"),
            None,
            &format!("{}/child", server.base),
        )
        .await
        .expect_err("child must not select persistent environment");
    assert!(matches!(denied, BrowserError::Unavailable(_)), "{denied:?}");

    browser.close_session(&first).await;
    wait_until(
        || main_pids(&h.root).is_empty(),
        "first session browser gone",
    )
    .await;
    // Persistent profile data directory remains after session close.
    assert!(env_a.profile_dir.is_dir(), "persistent data kept");
    // After the owner releases, the second session can use it.
    browser
        .navigate_selection_in(
            &second,
            Some("prof_exclusive_a"),
            None,
            &format!("{}/second", server.base),
        )
        .await
        .expect("profile available after release");
    assert!(
        browser
            .snapshot(&second, None)
            .await
            .unwrap()
            .text
            .contains("marker-second")
    );

    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "all processes gone").await;
    assert!(
        env_a.profile_dir.is_dir(),
        "persistent data kept after shutdown"
    );
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3b_crash_is_isolated_and_restart_invalidates_old_refs() {
    let h = Harness::new("crash");
    let server = Server::start();
    let browser = h.browser();
    let a = session("crash-a");
    let b = session("crash-b");
    browser
        .navigate_selection_in(&a, None, None, &format!("{}/crash-a", server.base))
        .await
        .unwrap();
    browser
        .navigate_selection_in(&b, None, None, &format!("{}/healthy-b", server.base))
        .await
        .unwrap();
    let snap_a = browser.snapshot(&a, None).await.unwrap();
    let old_ref = snap_a
        .text
        .lines()
        .find(|line| line.contains("button \"Mark\""))
        .and_then(|line| line.trim_start().strip_prefix('['))
        .and_then(|rest| rest.split_once("] "))
        .map(|(token, _)| token.to_string())
        .unwrap();
    let healthy_snap_b = browser.snapshot(&b, None).await.unwrap();

    // Find A's ephemeral profile path from its environment id and kill that
    // browser's process tree only.
    let a_env_id = snap_a.environment.as_ref().unwrap().id.clone();
    let a_profile = h.root.join("ephemeral").join(&a_env_id).join("data");
    let needle = a_profile.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .unwrap();
    let pids: Vec<i32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .filter_map(|line| line.split_whitespace().next().and_then(|p| p.parse().ok()))
        .collect();
    assert!(!pids.is_empty());
    for pid in &pids {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status();
    }
    wait_until(
        || processes_for(&a_profile) == 0,
        "crashed A processes gone",
    )
    .await;

    // B is healthy and still answers; A reports Disconnected, never Live.
    assert!(browser.snapshot(&a, None).await.is_err());
    let crashed_status = browser
        .environment_status(&a_env_id)
        .await
        .expect("crashed environment status");
    assert!(
        matches!(
            crashed_status.state,
            leveler_browser::BrowserInstanceState::Disconnected
        ),
        "{crashed_status:?}"
    );
    let b_after = browser.snapshot(&b, None).await.unwrap();
    assert!(b_after.text.contains("marker-healthy-b"));
    assert_eq!(
        b_after.generation,
        healthy_snap_b.generation + 1,
        "only the healthy session's own snapshot advances its generation"
    );

    // Explicit navigate restarts A in a new instance/epoch; old refs fail.
    browser
        .navigate_selection_in(
            &a,
            None,
            None,
            &format!("{}/crash-a-restarted", server.base),
        )
        .await
        .expect("restart A");
    let revived = browser
        .act(&a, None, Act::Click { r#ref: &old_ref })
        .await
        .expect_err("old ref must not revive");
    assert!(matches!(revived, BrowserError::RefStale(_)), "{revived:?}");
    assert!(
        browser
            .snapshot(&a, None)
            .await
            .unwrap()
            .text
            .contains("marker-crash-a-restarted")
    );

    browser.shutdown().await;
    wait_until(|| processes_for(&h.root) == 0, "all processes gone").await;
    assert_eq!(h.finish().await, 0);
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3b_unused_session_creates_no_profile_or_process() {
    let h = Harness::new("unused");
    let browser = h.browser();
    let session = session("never-uses-browser");
    assert!(browser.tabs(&session).await.is_err());
    assert!(ephemeral_entries(&h.root).is_empty());
    assert_eq!(processes_for(&h.root), 0);
    assert!(matches!(browser.status().await, BrowserStatus::NotStarted));
    browser.shutdown().await;
    assert_eq!(h.finish().await, 0);
}
