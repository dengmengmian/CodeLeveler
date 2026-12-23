//! R4 real-browser resource/footprint and lifecycle measurement (opt-in).
//!
//! ```text
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test --release -p leveler-browser --test r4_resources -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Prints one `R4_RESOURCE {json}` line per controlled scenario. Host RSS/FD,
//! browser process count/RSS sum, main physical footprint (`footprint`), TCP
//! connections (`lsof`), and profile disk bytes are measured on the real CFT.

#[allow(dead_code)]
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use leveler_browser::{
    Browser, BrowserConfiguration, BrowserEnvironment, BrowserEnvironmentKind, BrowserHostConfig,
    BrowserMode, BrowserProduct, BrowserSessionId, binding_from_candidate, create_managed_profile,
    discover_all,
};
use support::LocalServer;

fn require_acceptance() {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE")
        .unwrap_or_else(|_| panic!("BLOCKED: set LEVELER_BROWSER_ACCEPTANCE=chrome explicitly"));
    if BrowserProduct::parse(&raw) != Some(BrowserProduct::Chrome) {
        panic!("BLOCKED: R4 resources use Chrome/CDP, got {raw}");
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

fn unique_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "leveler-r4-res-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[derive(Clone)]
struct ProcInfo {
    pid: u32,
    rss_kb: u64,
    cmd: String,
}

fn root_processes(root: &Path) -> Vec<ProcInfo> {
    let needle = root.to_string_lossy().into_owned();
    let real = std::fs::canonicalize(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| needle.clone());
    let out = Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle) || line.contains(&real))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let _ppid: u32 = parts.next()?.parse().ok()?;
            let rss_kb = parts.next()?.parse().ok()?;
            Some(ProcInfo {
                pid,
                rss_kb,
                cmd: parts.collect::<Vec<_>>().join(" "),
            })
        })
        .collect()
}

fn browser_procs(root: &Path) -> Vec<ProcInfo> {
    root_processes(root)
        .into_iter()
        .filter(|p| p.cmd.contains("--user-data-dir=") && !p.cmd.contains("--type="))
        .collect()
}

fn all_browser_tree(root: &Path) -> Vec<ProcInfo> {
    root_processes(root)
        .into_iter()
        .filter(|p| p.cmd.contains("--user-data-dir="))
        .collect()
}

fn pid_tree_count(root: &Path) -> usize {
    all_browser_tree(root).len()
}

fn lsof_fd_count(pid: u32) -> usize {
    let out = Command::new("/usr/sbin/lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "0-2047", "-Fn"])
        .output();
    out.map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| l.starts_with('f'))
            .count()
    })
    .unwrap_or(0)
}

fn lsof_tcp_lines(pids: &[u32]) -> usize {
    if pids.is_empty() {
        return 0;
    }
    let mut args = vec!["-a".to_string()];
    for pid in pids {
        args.push("-p".into());
        args.push(pid.to_string());
    }
    args.extend(["-iTCP".into(), "-Fn".into()]);
    Command::new("/usr/sbin/lsof")
        .args(&args)
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| l.starts_with('n'))
                .count()
        })
        .unwrap_or(0)
}

fn footprint_kb(pid: u32) -> Option<f64> {
    let out = Command::new("/usr/bin/footprint")
        .args(["-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let marker = if text.contains("phys_footprint:") {
        "phys_footprint:"
    } else {
        "Physical footprint:"
    };
    let idx = text.find(marker)?;
    let rest = &text[idx + marker.len()..];
    let token = rest.split_whitespace().next()?;
    let value: f64 = token.parse().ok()?;
    let unit = rest.split_whitespace().nth(1).unwrap_or("KB");
    Some(match unit {
        "MB" => value * 1024.0,
        "GB" => value * 1024.0 * 1024.0,
        "B" => value / 1024.0,
        _ => value,
    })
}

fn self_rss_kb() -> u64 {
    let pid = std::process::id().to_string();
    Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

fn dir_usage(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    fn walk(path: &Path, bytes: &mut u64, files: &mut u64) {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_dir() {
                        walk(&entry.path(), bytes, files);
                    } else if meta.is_file() {
                        *bytes += meta.len();
                        *files += 1;
                    }
                }
            }
        }
    }
    walk(path, &mut bytes, &mut files);
    (bytes, files)
}

fn ephemeral_entries(root: &Path, label: &str) -> usize {
    std::fs::read_dir(root.join(format!("ephemeral-{label}")))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("tmp_"))
                .count()
        })
        .unwrap_or(0)
}

fn sample(label: &str, root: &Path, extra: serde_json::Value) {
    let procs = root_processes(root);
    let browsers: Vec<ProcInfo> = procs
        .iter()
        .filter(|p| p.cmd.contains("--user-data-dir="))
        .cloned()
        .collect();
    let mains = browser_procs(root);
    let main_pids: Vec<u32> = mains.iter().map(|p| p.pid).collect();
    let browser_rss_sum: u64 = browsers.iter().map(|p| p.rss_kb).sum();
    let host_rss = self_rss_kb();
    let host_fds = lsof_fd_count(std::process::id());
    let tcp = lsof_tcp_lines(&main_pids);
    let mut fp = serde_json::Map::new();
    for m in &mains {
        if let Some(kb) = footprint_kb(m.pid) {
            fp.insert(m.pid.to_string(), serde_json::json!(kb.round()));
        }
    }
    let usage = dir_usage(root);
    let payload = serde_json::json!({
        "scenario": label,
        "host_rss_kb": host_rss,
        "host_fds": host_fds,
        "browser_processes": browsers.len(),
        "browser_main_processes": mains.len(),
        "browser_rss_sum_kb": browser_rss_sum,
        "browser_main_rss_kb": mains.iter().map(|p| p.rss_kb).sum::<u64>(),
        "browser_main_footprint_kb": fp,
        "browser_tcp_connections": tcp,
        "root_disk_bytes": usage.0,
        "root_disk_files": usage.1,
        "profile_disk": extra.get("profile_disk").cloned().unwrap_or(serde_json::Value::Null),
        "extra": extra,
    });
    println!("R4_RESOURCE {}", serde_json::to_string(&payload).unwrap());
}

async fn wait_clean(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while pid_tree_count(root) > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

struct Harness {
    root: PathBuf,
    env: leveler_core::EnvSnapshot,
}

impl Harness {
    fn new() -> Self {
        require_acceptance();
        let root = unique_root();
        let env = real_env(&root);
        if let Err(error) = leveler_browser::availability(&env, BrowserProduct::Chrome) {
            panic!("BLOCKED: Chrome is not drivable here: {error}");
        }
        Self { root, env }
    }
    fn host_config(
        &self,
        label: &str,
        mode: BrowserMode,
        envs: Vec<BrowserEnvironment>,
    ) -> BrowserHostConfig {
        let mut config = BrowserHostConfig::empty(self.root.join(format!("ephemeral-{label}")));
        config.ephemeral_mode = mode;
        config.legacy_profile_dir = self.root.join("legacy");
        config.session_state_dir = Some(self.root.join("session-selections"));
        config.environments = envs;
        config
    }
    fn browser(&self, label: &str, mode: BrowserMode, envs: Vec<BrowserEnvironment>) -> Browser {
        Browser::new_with_host_config(
            self.env.clone(),
            BrowserConfiguration::default(),
            self.host_config(label, mode, envs),
        )
    }
    fn persistent_env(&self, id: &str) -> BrowserEnvironment {
        let profiles = self.root.join("profiles");
        let (data, lock) = create_managed_profile(&profiles, id, "persistent").unwrap();
        let candidate = discover_all(&self.env)
            .automation_default()
            .expect("candidate");
        BrowserEnvironment {
            id: id.to_string(),
            display_name: "Resource Persistent".into(),
            kind: BrowserEnvironmentKind::Persistent,
            profile_dir: data,
            lock_path: lock,
            mode: BrowserMode::Headless,
            binding: Some(binding_from_candidate(&candidate)),
            exposed_to_agents: true,
            last_version: None,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "R4 resource/footprint measurement; run explicitly with LEVELER_BROWSER_ACCEPTANCE=chrome"]
async fn r4_resource_scenarios() {
    let h = Harness::new();
    let server = LocalServer::start(
        [("/page".to_string(), "<!doctype html><html><head><title>R4 Res</title></head><body><h1>R4 RESOURCE PAGE</h1><p>controlled local page</p></body></html>".to_string())]
            .into_iter()
            .collect(),
    );
    let url = format!("{}/page", server.base);
    sample("no_browser", &h.root, serde_json::json!({}));

    // 1 / 2 / 3 headless ephemeral instances
    for count in 1..=3 {
        let browser = h.browser("hl", BrowserMode::Headless, vec![]);
        let sessions: Vec<BrowserSessionId> = (0..count)
            .map(|i| BrowserSessionId::new(format!("res-{count}-{i}")))
            .collect();
        let t = Instant::now();
        if count == 1 {
            browser
                .navigate_selection_in(&sessions[0], None, None, &url)
                .await
                .unwrap();
        } else {
            let mut handles = Vec::new();
            let bref = &browser;
            for s in &sessions {
                let u = url.clone();
                let s = s.clone();
                handles.push(async move { bref.navigate_selection_in(&s, None, None, &u).await });
            }
            futures_util::future::join_all(handles)
                .await
                .into_iter()
                .for_each(|r| {
                    r.unwrap();
                });
        }
        let ready_ms = (t.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        tokio::time::sleep(Duration::from_millis(300)).await;
        sample(
            &format!("headless_{count}_instances"),
            &h.root,
            serde_json::json!({"ready_ms": ready_ms}),
        );
        let t = Instant::now();
        browser.shutdown().await;
        wait_clean(&h.root).await;
        let close_ms = (t.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        sample(
            &format!("headless_{count}_closed"),
            &h.root,
            serde_json::json!({"close_ms": close_ms, "ephemeral_left": ephemeral_entries(&h.root, "hl")}),
        );
    }

    // Headed 1 instance
    {
        let browser = h.browser("hd", BrowserMode::Headed, vec![]);
        let s = BrowserSessionId::new("res-headed");
        let t = Instant::now();
        browser
            .navigate_selection_in(&s, None, None, &url)
            .await
            .unwrap();
        let ready_ms = (t.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let headed_flags: Vec<bool> = browser_procs(&h.root)
            .iter()
            .map(|p| p.cmd.contains("--headless=new"))
            .collect();
        sample(
            "headed_1_instance",
            &h.root,
            serde_json::json!({"ready_ms": ready_ms, "headless_flags": headed_flags}),
        );
        let t = Instant::now();
        browser.shutdown().await;
        wait_clean(&h.root).await;
        let close_ms = (t.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        sample(
            "headed_closed",
            &h.root,
            serde_json::json!({"close_ms": close_ms}),
        );
    }

    // Multi-tab: 6 tabs in one instance
    {
        let browser = h.browser("mt", BrowserMode::Headless, vec![]);
        let s = BrowserSessionId::new("res-multitab");
        browser
            .navigate_selection_in(&s, None, None, &url)
            .await
            .unwrap();
        let mut tabs = vec![browser.active_tab(&s).await.unwrap()];
        for i in 0..5 {
            let tab = browser.new_tab_in(&s, None).await.unwrap();
            browser
                .navigate_selection_in(&s, None, None, &format!("{url}?tab={i}"))
                .await
                .unwrap();
            tabs.push(tab);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let n = browser.tabs(&s).await.map(|t| t.len()).unwrap_or(0);
        sample("multitab_6", &h.root, serde_json::json!({"tabs": n}));
        for tab in tabs.iter().skip(1) {
            let _ = browser.close_tab_in(&s, None, tab).await;
        }
        browser.shutdown().await;
        wait_clean(&h.root).await;
        sample(
            "multitab_closed",
            &h.root,
            serde_json::json!({"ephemeral_left": ephemeral_entries(&h.root, "mt")}),
        );
    }

    // Parent + two child scopes; close one child only
    {
        let browser = h.browser("pc", BrowserMode::Headless, vec![]);
        let parent = BrowserSessionId::new("res-parent");
        let child_a = BrowserSessionId::new("res-parent:agent:a");
        let child_b = BrowserSessionId::new("res-parent:agent:b");
        browser
            .navigate_selection_in(&parent, None, None, &url)
            .await
            .unwrap();
        browser
            .navigate_selection_in(&child_a, None, None, &url)
            .await
            .unwrap();
        browser
            .navigate_selection_in(&child_b, None, None, &url)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        sample(
            "parent_plus_2_children",
            &h.root,
            serde_json::json!({"scopes": 3}),
        );
        browser.close_session(&child_a).await;
        let deadline = Instant::now() + Duration::from_secs(8);
        while browser_procs(&h.root).len() > 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        sample(
            "parent_plus_child_after_close_one_child",
            &h.root,
            serde_json::json!({"closed_scope": "child_a"}),
        );
        browser.shutdown().await;
        wait_clean(&h.root).await;
    }

    // Crash one scope while another continues
    {
        let browser = h.browser("cr", BrowserMode::Headless, vec![]);
        let a = BrowserSessionId::new("res-crash-a");
        let b = BrowserSessionId::new("res-crash-b");
        browser
            .navigate_selection_in(&a, None, None, &url)
            .await
            .unwrap();
        let pid_a = browser_procs(&h.root).first().map(|p| p.pid);
        browser
            .navigate_selection_in(&b, None, None, &url)
            .await
            .unwrap();
        let pids = browser_procs(&h.root);
        let pid_b = pids.iter().map(|p| p.pid).find(|p| Some(*p) != pid_a);
        if let Some(pid) = pid_a {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while browser_procs(&h.root).iter().any(|p| Some(p.pid) == pid_a)
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let b_ok = browser
            .navigate_selection_in(&b, None, None, &format!("{url}?after=crash"))
            .await
            .is_ok();
        tokio::time::sleep(Duration::from_millis(200)).await;
        sample(
            "crash_one_scope_other_continues",
            &h.root,
            serde_json::json!({"killed_pid": pid_a, "other_pid": pid_b, "other_navigation_ok": b_ok}),
        );
        browser.close_session(&a).await;
        browser.shutdown().await;
        wait_clean(&h.root).await;
    }

    // Persistent environment lifecycle: data retained, lock released and reusable
    {
        let prof = h.persistent_env("prof_res");
        let data = prof.profile_dir.clone();
        {
            let browser = h.browser("prof", BrowserMode::Headless, vec![prof.clone()]);
            let s = BrowserSessionId::new("res-persistent");
            browser
                .navigate_selection_in(&s, Some("prof_res"), None, &url)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let (bytes, files) = dir_usage(&data);
            sample(
                "persistent_open",
                &h.root,
                serde_json::json!({"profile_dir_bytes": bytes, "profile_files": files, "profile_disk": {"bytes": bytes, "files": files}}),
            );
            browser.shutdown().await;
            wait_clean(&h.root).await;
        }
        let (bytes, files) = dir_usage(&data);
        let reusable = {
            let browser = h.browser("prof2", BrowserMode::Headless, vec![prof.clone()]);
            let s = BrowserSessionId::new("res-persistent-2");
            let ok = browser
                .navigate_selection_in(&s, Some("prof_res"), None, &url)
                .await
                .is_ok();
            browser.shutdown().await;
            wait_clean(&h.root).await;
            ok
        };
        sample(
            "persistent_closed_and_reopened",
            &h.root,
            serde_json::json!({"profile_disk": {"bytes": bytes, "files": files}, "profile_dir_still_present": data.is_dir(), "reopened_lock_released": reusable, "ephemeral_left": ephemeral_entries(&h.root, "prof") + ephemeral_entries(&h.root, "prof2")}),
        );
    }

    let final_procs = root_processes(&h.root);
    println!(
        "R4_RESOURCE_FINAL {}",
        serde_json::json!({"leftover_processes": final_procs.len(), "root": h.root.to_string_lossy()})
    );
    assert_eq!(final_procs.len(), 0, "resource run left owned processes");
    let _ = std::fs::remove_dir_all(&h.root);
}
