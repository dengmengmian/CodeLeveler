//! R3-D recovery: session environment selection restore, host crash orphan
//! guard, stale ephemeral cleanup and cross-process profile locking.
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test -p leveler-browser --test r3d_recovery -- --ignored --test-threads=1 --nocapture
//! ```

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
        panic!("BLOCKED {label}: R3-D tests use Chrome/CDP, got {raw}");
    }
    let env = real_env_for(&std::env::temp_dir().join(format!("r3d-probe-{label}")));
    if let Err(error) = leveler_browser::availability(&env, BrowserProduct::Chrome) {
        panic!("BLOCKED {label}: Chrome is not drivable here: {error}");
    }
}

fn real_env_for(root: &Path) -> leveler_core::EnvSnapshot {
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
                        std::thread::sleep(Duration::from_millis(5));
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
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buffer.extend_from_slice(&chunk[..n]);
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
    let cookie = text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("cookie")
                .then(|| value.trim().to_string())
        })
        .unwrap_or_default();
    let mut headers = String::new();
    let body = match path {
        "/login" => {
            let sid = query
                .split('&')
                .find_map(|part| part.strip_prefix("sid="))
                .unwrap_or("alice");
            headers.push_str(&format!(
                "Set-Cookie: r3d_sid={sid}; Max-Age=86400; Path=/; HttpOnly\r\n"
            ));
            format!("<!doctype html><html><body><h1>LOGIN {sid}</h1></body></html>")
        }
        "/who" => {
            let sid = cookie
                .split(';')
                .find_map(|part| part.trim().strip_prefix("r3d_sid="))
                .unwrap_or("none");
            format!("<!doctype html><html><body><h1>WHO {sid}</h1></body></html>")
        }
        "/hold" => {
            std::thread::sleep(Duration::from_millis(200));
            "<!doctype html><html><body><h1>HOLD</h1></body></html>".to_string()
        }
        _ => "<!doctype html><html><body><h1>PAGE</h1></body></html>".to_string(),
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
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

fn wait_until(mut condition: impl FnMut() -> bool, what: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn persistent_env(h: &Path, root: &Path) -> BrowserEnvironment {
    let (data, lock) = create_managed_profile(root, "prof_lock", "persistent").unwrap();
    let env = real_env_for(h);
    let candidate = discover_all(&env)
        .automation_default()
        .expect("Chrome candidate");
    BrowserEnvironment {
        id: "prof_lock".into(),
        display_name: "Lock Profile".into(),
        kind: BrowserEnvironmentKind::Persistent,
        profile_dir: data,
        lock_path: lock,
        mode: BrowserMode::Headless,
        binding: Some(binding_from_candidate(&candidate)),
        exposed_to_agents: true,
        last_version: None,
    }
}

fn host_config(root: &Path, environments: Vec<BrowserEnvironment>) -> BrowserHostConfig {
    let mut config = BrowserHostConfig::empty(root.join("ephemeral"));
    config.legacy_profile_dir = root.join("legacy-profile");
    config.session_state_dir = Some(root.join("session-selections"));
    config.environments = environments;
    config
}

async fn snapshot_until(browser: &Browser, session: &BrowserSessionId, expected: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = browser.snapshot(session, None).await.expect("snapshot");
        if snap.text.contains(expected) {
            return snap.text;
        }
        assert!(
            Instant::now() < deadline,
            "snapshot never contained {expected:?}: {}",
            snap.text
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Child process helper: opens the browser then sleeps so the parent can kill
/// the host with SIGKILL and observe orphan-guard behavior.
#[test]
#[ignore = "spawned by r3d_host_crash_orphan_guard_reaps_browser_and_ephemeral_profile"]
fn r3d_orphan_host_child() {
    if std::env::var("LEVELER_R3D_ORPHAN_CHILD").as_deref() != Ok("1") {
        return;
    }
    let root = PathBuf::from(std::env::var("R3D_CHILD_ROOT").unwrap());
    let url = std::env::var("R3D_CHILD_URL").unwrap();
    let env = real_env_for(&root);
    let browser = Browser::new_with_host_config(
        env,
        BrowserConfiguration::default(),
        host_config(&root, vec![]),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        browser
            .navigate_selection_in(&BrowserSessionId::new("orphan-host"), None, None, &url)
            .await
            .expect("child navigate");
        println!("READY");
        stdout_flush();
        tokio::time::sleep(Duration::from_secs(120)).await;
    });
}

fn stdout_flush() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

/// Child process helper: holds an exclusive persistent profile lock.
#[test]
#[ignore = "spawned by r3d_cross_process_profile_lock_and_sigkill_release"]
fn r3d_lock_holder_child() {
    if std::env::var("LEVELER_R3D_LOCK_CHILD").as_deref() != Ok("1") {
        return;
    }
    let root = PathBuf::from(std::env::var("R3D_CHILD_ROOT").unwrap());
    let url = std::env::var("R3D_CHILD_URL").unwrap();
    let env = real_env_for(&root);
    let profile_root = root.join("profiles");
    let (data, lock) = create_managed_profile(&profile_root, "prof_lock", "persistent").unwrap();
    let candidate = discover_all(&env)
        .automation_default()
        .expect("Chrome candidate");
    let environment = BrowserEnvironment {
        id: "prof_lock".into(),
        display_name: "Lock Profile".into(),
        kind: BrowserEnvironmentKind::Persistent,
        profile_dir: data,
        lock_path: lock,
        mode: BrowserMode::Headless,
        binding: Some(binding_from_candidate(&candidate)),
        exposed_to_agents: true,
        last_version: None,
    };
    let browser = Browser::new_with_host_config(
        env,
        BrowserConfiguration::default(),
        host_config(&root, vec![environment]),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        browser
            .navigate_selection_in(
                &BrowserSessionId::new("lock-holder"),
                Some("prof_lock"),
                None,
                &url,
            )
            .await
            .expect("lock holder navigate");
        println!("READY");
        stdout_flush();
        tokio::time::sleep(Duration::from_secs(120)).await;
    });
}

fn spawn_child(test_name: &str, env: &[(&str, &str)]) -> std::process::Child {
    let exe = std::env::current_exe().expect("test binary");
    let mut command = std::process::Command::new(exe);
    command
        .args([
            "--exact",
            test_name,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("LEVELER_BROWSER_ACCEPTANCE", "chrome")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn child test process");
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = BufReader::new(stdout);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("child exited before READY");
            }
            Ok(_) => {
                if line.contains("READY") {
                    return child;
                }
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("child stdout read failed");
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child never printed READY");
        }
    }
}

#[tokio::test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
async fn r3d_session_environment_selection_persists_and_is_revalidated() {
    require_acceptance("selection");
    let root = unique_root("selection");
    let env = real_env_for(&root);
    let server = Server::start();
    let make_env = |id: &str, name: &str| {
        let (data, lock) =
            create_managed_profile(&root.join("profiles"), id, "persistent").unwrap();
        let candidate = discover_all(&env).automation_default().unwrap();
        BrowserEnvironment {
            id: id.into(),
            display_name: name.into(),
            kind: BrowserEnvironmentKind::Persistent,
            profile_dir: data,
            lock_path: lock,
            mode: BrowserMode::Headless,
            binding: Some(binding_from_candidate(&candidate)),
            exposed_to_agents: true,
            last_version: None,
        }
    };
    let env_a = make_env("prof_select_a", "Account A");
    let env_b = make_env("prof_select_b", "Account B");
    let session = BrowserSessionId::new("resume-session");
    let child = BrowserSessionId::new("resume-session:agent:child-1");

    // First process: explicit environment selection and persistent login.
    let browser = Browser::new_with_host_config(
        env.clone(),
        BrowserConfiguration::default(),
        host_config(&root, vec![env_a.clone(), env_b.clone()]),
    );
    browser
        .navigate_selection_in(
            &session,
            Some("prof_select_a"),
            None,
            &format!("{}/login?sid=alice", server.base),
        )
        .await
        .unwrap();
    snapshot_until(&browser, &session, "LOGIN alice").await;

    // A child scope never inherits the parent's persistent selection.
    let child_outcome = browser
        .navigate_selection_in(&child, None, None, &format!("{}/who", server.base))
        .await
        .unwrap();
    let child_env = child_outcome.environment.unwrap();
    assert_eq!(child_env.kind, BrowserEnvironmentKind::Ephemeral);
    assert_ne!(child_env.id, "prof_select_a");
    browser.shutdown().await;
    wait_until(
        || processes_for(&root) == 0,
        "first process browsers gone",
        Duration::from_secs(8),
    );

    // Second process (session resume): no explicit environment, no explicit
    // default; the saved selection is restored after revalidation and the
    // persistent login is still present.
    let browser = Browser::new_with_host_config(
        env.clone(),
        BrowserConfiguration::default(),
        host_config(&root, vec![env_a.clone(), env_b.clone()]),
    );
    let outcome = browser
        .navigate_selection_in(&session, None, None, &format!("{}/who", server.base))
        .await
        .unwrap();
    assert_eq!(outcome.environment.unwrap().id, "prof_select_a");
    snapshot_until(&browser, &session, "WHO alice").await;
    browser.shutdown().await;
    wait_until(
        || processes_for(&root) == 0,
        "second process browsers gone",
        Duration::from_secs(8),
    );

    // Third process: saved environment was removed from configuration. The
    // session does NOT silently fall back to another account environment.
    let browser = Browser::new_with_host_config(
        env.clone(),
        BrowserConfiguration::default(),
        host_config(&root, vec![env_b.clone()]),
    );
    let missing = browser
        .navigate_selection_in(&session, None, None, &format!("{}/who", server.base))
        .await
        .expect_err("saved removed environment must fail explicitly");
    assert!(
        matches!(missing, BrowserError::Unavailable(_)),
        "{missing:?}"
    );
    assert!(
        missing.to_string().contains("no longer available"),
        "{missing}"
    );
    // Explicit selection of the still-valid environment switches and persists.
    browser
        .navigate_selection_in(
            &session,
            Some("prof_select_b"),
            None,
            &format!("{}/login?sid=bob", server.base),
        )
        .await
        .unwrap();
    snapshot_until(&browser, &session, "LOGIN bob").await;
    browser.shutdown().await;
    wait_until(
        || processes_for(&root) == 0,
        "third process browsers gone",
        Duration::from_secs(8),
    );

    // Fourth process: updated selection B is restored and used.
    let browser = Browser::new_with_host_config(
        env.clone(),
        BrowserConfiguration::default(),
        host_config(&root, vec![env_a.clone(), env_b.clone()]),
    );
    let outcome = browser
        .navigate_selection_in(&session, None, None, &format!("{}/who", server.base))
        .await
        .unwrap();
    assert_eq!(outcome.environment.unwrap().id, "prof_select_b");
    snapshot_until(&browser, &session, "WHO bob").await;
    browser.shutdown().await;
    wait_until(
        || processes_for(&root) == 0,
        "fourth process browsers gone",
        Duration::from_secs(8),
    );
    assert!(env_a.profile_dir.is_dir() && env_b.profile_dir.is_dir());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
fn r3d_host_crash_orphan_guard_reaps_browser_and_ephemeral_profile() {
    require_acceptance("orphan");
    let root = unique_root("orphan");
    let server = Server::start();
    let url = format!("{}/hold", server.base);
    let root_s = root.to_string_lossy().into_owned();
    let mut child = spawn_child(
        "r3d_orphan_host_child",
        &[
            ("LEVELER_R3D_ORPHAN_CHILD", "1"),
            ("R3D_CHILD_ROOT", &root_s),
            ("R3D_CHILD_URL", &url),
        ],
    );
    wait_until(
        || processes_for(&root) > 0,
        "child browser started",
        Duration::from_secs(10),
    );
    assert!(root.join("ephemeral").read_dir().unwrap().next().is_some());
    // An unrelated owned process in the parent test must survive.
    let mut unrelated = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("spawn unrelated sleep");

    // Host SIGKILL: Drop never runs in the child; the orphan guard holds the
    // pipe and must terminate the browser's own process group.
    let _ = std::process::Command::new("kill")
        .args(["-9", &child.id().to_string()])
        .status();
    let _ = child.wait();
    wait_until(
        || processes_for(&root) == 0,
        "orphaned browser group killed by guard",
        Duration::from_secs(10),
    );
    assert!(
        unrelated.try_wait().unwrap().is_none(),
        "unrelated process was killed"
    );
    let _ = unrelated.kill();
    let _ = unrelated.wait();

    // The next host startup sweeps marked, unlocked stale ephemeral profiles.
    let env = real_env_for(&root);
    let browser = Browser::new_with_host_config(
        env,
        BrowserConfiguration::default(),
        host_config(&root, vec![]),
    );
    let entries: Vec<_> = root
        .join("ephemeral")
        .read_dir()
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default();
    assert!(
        entries.is_empty(),
        "stale ephemeral entries remained: {entries:?}"
    );
    drop(browser);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "real browser acceptance; run explicitly with LEVELER_BROWSER_ACCEPTANCE"]
fn r3d_cross_process_profile_lock_and_sigkill_release() {
    require_acceptance("cross-process");
    let root = unique_root("cross-process");
    let server = Server::start();
    let url = format!("{}/hold", server.base);
    let root_s = root.to_string_lossy().into_owned();
    let environment = persistent_env(&root, &root.join("profiles"));
    let mut child = spawn_child(
        "r3d_lock_holder_child",
        &[
            ("LEVELER_R3D_LOCK_CHILD", "1"),
            ("R3D_CHILD_ROOT", &root_s),
            ("R3D_CHILD_URL", &url),
        ],
    );
    wait_until(
        || processes_for(&root) > 0,
        "lock holder browser started",
        Duration::from_secs(10),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let env = real_env_for(&root);
        let browser = Browser::new_with_host_config(
            env,
            BrowserConfiguration::default(),
            host_config(&root, vec![environment.clone()]),
        );
        let session = BrowserSessionId::new("second-process");
        let busy = browser
            .navigate_selection_in(
                &session,
                Some("prof_lock"),
                None,
                &format!("{}/hold", server.base),
            )
            .await
            .expect_err("second process must see the profile busy");
        assert!(matches!(busy, BrowserError::ProfileBusy(_)), "{busy:?}");
        assert!(
            environment.profile_dir.is_dir(),
            "busy refusal keeps profile data"
        );
        drop(browser);
    });

    // Kill the holding host without cleanup: OS releases the Leveler flock;
    // the guard terminates its browser group; a fresh process can use the
    // preserved persistent profile.
    let _ = std::process::Command::new("kill")
        .args(["-9", &child.id().to_string()])
        .status();
    let _ = child.wait();
    wait_until(
        || processes_for(&root) == 0,
        "killed host browser gone",
        Duration::from_secs(10),
    );
    runtime.block_on(async {
        let env = real_env_for(&root);
        let browser = Browser::new_with_host_config(
            env,
            BrowserConfiguration::default(),
            host_config(&root, vec![environment.clone()]),
        );
        let session = BrowserSessionId::new("recovered-process");
        browser
            .navigate_selection_in(
                &session,
                Some("prof_lock"),
                None,
                &format!("{}/hold", server.base),
            )
            .await
            .expect("profile available after holding host died");
        assert!(environment.profile_dir.is_dir());
        browser.shutdown().await;
    });
    wait_until(
        || processes_for(&root) == 0,
        "recovered process browser gone",
        Duration::from_secs(10),
    );
    let _ = std::fs::remove_dir_all(&root);
}
