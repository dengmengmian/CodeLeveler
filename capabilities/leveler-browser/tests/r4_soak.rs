//! R4 finite real-browser soak (opt-in, fixed duration, local controlled pages).
//!
//! ```text
//! R4_SOAK_URL=http://127.0.0.1:<port> R4_SOAK_MINUTES=65 \
//! LEVELER_BROWSER_ACCEPTANCE=chrome \
//!   cargo test --release -p leveler-browser --test r4_soak -- --ignored --nocapture
//! ```
//!
//! Each cycle exercises a real ephemeral headless session (form fill+submit,
//! snapshots, new tabs, popups, console/page-error/network inspection), a
//! persistent environment, periodic headed launch/close, and an owned browser
//! crash+recovery. The parent Python soak wrapper independently samples process
//! RSS/FDs/connections and server state; this test reports per-cycle facts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use leveler_browser::{
    Act, Browser, BrowserConfiguration, BrowserEnvironment, BrowserEnvironmentKind,
    BrowserHostConfig, BrowserMode, BrowserProduct, BrowserSessionId, InspectKind, InspectReport,
    binding_from_candidate, create_managed_profile, discover_all,
};

fn require_acceptance() {
    let raw = std::env::var("LEVELER_BROWSER_ACCEPTANCE")
        .unwrap_or_else(|_| panic!("BLOCKED: set LEVELER_BROWSER_ACCEPTANCE=chrome explicitly"));
    if BrowserProduct::parse(&raw) != Some(BrowserProduct::Chrome) {
        panic!("BLOCKED: R4 soak uses Chrome/CDP, got {raw}");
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
        "leveler-r4-soak-{}-{}",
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
        environments: Vec<BrowserEnvironment>,
    ) -> BrowserHostConfig {
        let mut config = BrowserHostConfig::empty(self.root.join(format!("ephemeral-{label}")));
        config.ephemeral_mode = mode;
        config.legacy_profile_dir = self.root.join("legacy-profile");
        config.session_state_dir = Some(self.root.join("session-selections"));
        config.environments = environments;
        config
    }

    fn browser(&self, host: BrowserHostConfig) -> Browser {
        Browser::new_with_host_config(self.env.clone(), BrowserConfiguration::default(), host)
    }

    fn persistent_env(&self, id: &str, name: &str, mode: BrowserMode) -> BrowserEnvironment {
        let root = self.root.join("profiles");
        let (data, lock) = create_managed_profile(&root, id, "persistent").unwrap();
        let report = discover_all(&self.env);
        let candidate = report
            .automation_default()
            .expect("a real Chrome candidate for profile binding");
        BrowserEnvironment {
            id: id.to_string(),
            display_name: name.to_string(),
            kind: BrowserEnvironmentKind::Persistent,
            profile_dir: data,
            lock_path: lock,
            mode,
            binding: Some(binding_from_candidate(&candidate)),
            exposed_to_agents: true,
            last_version: None,
        }
    }
}

fn ps_lines_for(root: &Path) -> Vec<String> {
    let needle = root.to_string_lossy().into_owned();
    let out = std::process::Command::new("ps")
        .args(["-Ao", "pid=,args="])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .map(str::to_string)
        .collect()
}

fn main_pid_for(root: &Path, env_id: &str) -> Option<i32> {
    ps_lines_for(root)
        .into_iter()
        .find(|line| {
            line.contains(env_id) && line.contains("--user-data-dir=") && !line.contains("--type=")
        })
        .and_then(|line| line.split_whitespace().next().and_then(|p| p.parse().ok()))
}

fn ref_for_role(snapshot: &str, role: &str) -> Option<String> {
    for line in snapshot.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix('[') else {
            continue;
        };
        let Some((token, after)) = rest.split_once("] ") else {
            continue;
        };
        if after.starts_with(role) {
            return Some(token.to_string());
        }
    }
    None
}

async fn wait_snapshot(
    browser: &Browser,
    session: &BrowserSessionId,
    expected: &str,
) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match browser.snapshot(session, None).await {
            Ok(snap) if snap.text.contains(expected) => return Ok(snap.text),
            Ok(snap) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "snapshot never contained {expected:?}: {}",
                        snap.text.chars().take(240).collect::<String>()
                    ));
                }
            }
            Err(error) => return Err(error.to_string()),
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn log_line(out: &mut std::fs::File, value: &serde_json::Value) {
    let text = serde_json::to_string(value).unwrap();
    println!("R4_SOAK_CYCLE {text}");
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

async fn sleep_until(deadline: Instant) {
    let now = Instant::now();
    if deadline > now {
        tokio::time::sleep(deadline - now).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "R4 finite real-browser soak; run explicitly with R4_SOAK_URL and LEVELER_BROWSER_ACCEPTANCE"]
async fn r4_finite_real_browser_soak() {
    let base = std::env::var("R4_SOAK_URL")
        .expect("R4_SOAK_URL is required (local controlled fixture server)");
    let minutes: f64 = std::env::var("R4_SOAK_MINUTES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60.0);
    let interval_s: f64 = std::env::var("R4_SOAK_INTERVAL_S")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(4.0);
    let out_path = std::env::var("R4_SOAK_OUT").ok();
    let mut out = out_path
        .as_deref()
        .and_then(|path| std::fs::File::create(path).ok());
    let memory = Harness::new();
    let root_display = memory.root.to_string_lossy().into_owned();

    let prof_hl = memory.persistent_env("prof_soak_hl", "Soak Headless", BrowserMode::Headless);
    let prof_hd = memory.persistent_env("prof_soak_hd", "Soak Headed", BrowserMode::Headed);
    let prof_hl_dir = prof_hl.profile_dir.clone();
    let prof_hd_dir = prof_hd.profile_dir.clone();
    let headless =
        memory.browser(memory.host_config("hl", BrowserMode::Headless, vec![prof_hl.clone()]));
    let main = BrowserSessionId::new("soak-main");
    let prof_session = BrowserSessionId::new("soak-prof");

    let started = Instant::now();
    let duration = Duration::from_secs_f64(minutes * 60.0);
    let mut cycle = 0u64;
    let mut ok_cycles = 0u64;
    let mut failed_cycles = 0u64;
    let mut errors: Vec<String> = Vec::new();
    let mut main_saves = 0u64;
    let mut popup_ok = 0u64;
    let mut inspect_ok = 0u64;
    let mut mult_tab_ok = 0u64;
    let mut prof_checks = 0u64;
    let mut headed_runs = 0u64;
    let mut crash_runs = 0u64;
    let started_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut max_cycle_ms = 0.0f64;
    let mut total_cycle_ms = 0.0f64;
    let mut console_max = 0u64;
    let mut page_error_max = 0u64;
    let mut network_max = 0u64;

    // Persistent profile login seed (real cookie/localStorage/IndexedDB).
    let login_url = format!("{base}/login?account=acctA&marker=soakpersist");
    if let Err(error) = headless
        .navigate_selection_in(&prof_session, Some("prof_soak_hl"), None, &login_url)
        .await
    {
        errors.push(format!("persistent login navigate: {error}"));
    } else if let Err(error) = wait_snapshot(&headless, &prof_session, "idb=soakpersist").await {
        errors.push(format!("persistent login snapshot: {error}"));
    } else {
        prof_checks += 1;
    }

    while started.elapsed() < duration {
        cycle += 1;
        let cycle_start = Instant::now();
        let mut cycle_errors: Vec<String> = Vec::new();
        let mut cycle_record = serde_json::Map::new();
        cycle_record.insert("cycle".into(), cycle.into());
        cycle_record.insert(
            "elapsed_s".into(),
            ((cycle_start.duration_since(started).as_secs_f64()) * 100.0)
                .round()
                .into(),
        );

        // 1. Headless ephemeral main task: form fill + save + confirmed snapshot.
        let form_url = format!("{base}/form");
        match headless
            .navigate_selection_in(&main, None, None, &form_url)
            .await
        {
            Ok(_) => match headless.snapshot(&main, None).await {
                Ok(snap) => {
                    let field = ref_for_role(&snap.text, "textbox");
                    let button = ref_for_role(&snap.text, "button");
                    if let (Some(field), Some(button)) = (field, button) {
                        let value = format!("soak-{cycle}");
                        let fill = headless
                            .act(
                                &main,
                                None,
                                Act::Fill {
                                    r#ref: &field,
                                    text: &value,
                                },
                            )
                            .await;
                        if let Err(error) = fill {
                            cycle_errors.push(format!("fill: {error}"));
                        } else if let Err(error) = headless
                            .act(&main, None, Act::Click { r#ref: &button })
                            .await
                        {
                            cycle_errors.push(format!("click: {error}"));
                        } else {
                            match wait_snapshot(&headless, &main, "SAVED {\"kind\": \"form\"").await
                            {
                                Ok(_) => main_saves += 1,
                                Err(error) => cycle_errors.push(format!("save snapshot: {error}")),
                            }
                        }
                    } else {
                        cycle_errors.push(format!(
                            "form refs missing: {}",
                            snap.text.chars().take(200).collect::<String>()
                        ));
                    }
                }
                Err(error) => cycle_errors.push(format!("form snapshot: {error}")),
            },
            Err(error) => cycle_errors.push(format!("form navigate: {error}")),
        }

        // 2. Persistent profile read every 5 cycles.
        if cycle.is_multiple_of(5) {
            let who_url = format!("{base}/who");
            match headless
                .navigate_selection_in(&prof_session, Some("prof_soak_hl"), None, &who_url)
                .await
            {
                Ok(_) => match wait_snapshot(&headless, &prof_session, "idb=soakpersist").await {
                    Ok(text)
                        if text.contains("WHO acctA") && text.contains("marker=soakpersist") =>
                    {
                        prof_checks += 1;
                    }
                    Ok(text) => cycle_errors.push(format!(
                        "persistent identity mismatch: {}",
                        text.chars().take(200).collect::<String>()
                    )),
                    Err(error) => cycle_errors.push(format!("persistent snapshot: {error}")),
                },
                Err(error) => cycle_errors.push(format!("persistent navigate: {error}")),
            }
        }

        // 3. Multi-tab open/close every 4 cycles.
        if cycle.is_multiple_of(4) {
            let main_tab = headless.active_tab(&main).await.ok();
            match headless.new_tab_in(&main, None).await {
                Ok(tab) => {
                    let page_b = format!("{base}/page-b");
                    match headless
                        .navigate_selection_in(&main, None, None, &page_b)
                        .await
                    {
                        Ok(_) => match wait_snapshot(&headless, &main, "PAGE B").await {
                            Ok(_) => {
                                if let Err(error) = headless.close_tab_in(&main, None, &tab).await {
                                    cycle_errors.push(format!("close extra tab: {error}"));
                                } else if let Some(main_tab) = main_tab.clone() {
                                    if let Err(error) =
                                        headless.select_tab_in(&main, None, &main_tab).await
                                    {
                                        cycle_errors.push(format!("restore main tab: {error}"));
                                    } else {
                                        mult_tab_ok += 1;
                                    }
                                } else {
                                    mult_tab_ok += 1;
                                }
                            }
                            Err(error) => cycle_errors.push(format!("new tab snapshot: {error}")),
                        },
                        Err(error) => cycle_errors.push(format!("new tab navigate: {error}")),
                    }
                }
                Err(error) => cycle_errors.push(format!("new tab open: {error}")),
            }
        }

        // 4. Popup adoption + close every 6 cycles.
        if cycle.is_multiple_of(6) {
            let main_tab = headless.active_tab(&main).await.ok();
            let popup_url = format!("{base}/popup?signal=soak-{cycle}");
            match headless
                .navigate_selection_in(&main, None, None, &popup_url)
                .await
            {
                Ok(_) => match headless.snapshot(&main, None).await {
                    Ok(snap) => {
                        if let Some(button) = ref_for_role(&snap.text, "button \"Open Window\"")
                            .or_else(|| ref_for_role(&snap.text, "button"))
                        {
                            match headless
                                .act(&main, None, Act::Click { r#ref: &button })
                                .await
                            {
                                Ok(outcome) => {
                                    let popup_tab = match outcome.new_tab {
                                        Some(tab) => Some(tab),
                                        None => headless.tabs(&main).await.ok().and_then(|tabs| {
                                            tabs.into_iter()
                                                .find(|t| t.tab != outcome.tab)
                                                .map(|t| t.tab)
                                        }),
                                    };
                                    if let Some(popup_tab) = popup_tab {
                                        match headless
                                            .snapshot_in(&main, None, Some(popup_tab.clone()))
                                            .await
                                        {
                                            Ok(snap)
                                                if snap.text.contains("POPUP RESULT")
                                                    && snap.text.contains(&format!(
                                                        "signal=soak-{cycle}"
                                                    )) =>
                                            {
                                                match headless
                                                    .close_tab_in(&main, None, &popup_tab)
                                                    .await
                                                {
                                                    Ok(()) => {
                                                        if let Some(main_tab) = main_tab.clone() {
                                                            if let Err(error) = headless
                                                                .select_tab_in(
                                                                    &main, None, &main_tab,
                                                                )
                                                                .await
                                                            {
                                                                cycle_errors.push(format!(
                                                                    "restore main tab after popup: {error}"
                                                                ));
                                                            } else {
                                                                popup_ok += 1;
                                                            }
                                                        } else {
                                                            popup_ok += 1;
                                                        }
                                                    }
                                                    Err(error) => cycle_errors
                                                        .push(format!("close popup: {error}")),
                                                }
                                            }
                                            Ok(snap) => cycle_errors.push(format!(
                                                "popup content mismatch: {}",
                                                snap.text.chars().take(200).collect::<String>()
                                            )),
                                            Err(error) => cycle_errors
                                                .push(format!("popup snapshot: {error}")),
                                        }
                                    } else {
                                        cycle_errors.push(format!(
                                            "popup not adopted: {:?}",
                                            headless.tabs(&main).await.map(|t| t.len())
                                        ));
                                    }
                                }
                                Err(error) => cycle_errors.push(format!("popup click: {error}")),
                            }
                        } else {
                            cycle_errors.push("popup open-window ref missing".into());
                        }
                    }
                    Err(error) => cycle_errors.push(format!("popup snapshot: {error}")),
                },
                Err(error) => cycle_errors.push(format!("popup navigate: {error}")),
            }
        }

        // 5. Console / page error / network diagnostics every 8 cycles.
        if cycle.is_multiple_of(8) {
            let obs_url = format!("{base}/obs-fail?tag=soak{cycle}");
            match headless
                .navigate_selection_in(&main, None, None, &obs_url)
                .await
            {
                Ok(_) => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let console = headless.inspect(&main, None, InspectKind::Console).await;
                    let pagerr = headless.inspect(&main, None, InspectKind::PageErrors).await;
                    let network = headless.inspect(&main, None, InspectKind::Network).await;
                    match (console, pagerr, network) {
                        (
                            Ok(InspectReport::Console(c_entries)),
                            Ok(InspectReport::Console(p_entries)),
                            Ok(InspectReport::Network(n_entries)),
                        ) => {
                            let c_match = c_entries
                                .iter()
                                .filter(|e| e.text.contains("R4_CONSOLE_soak"))
                                .count() as u64;
                            let p_match = p_entries
                                .iter()
                                .filter(|e| e.text.contains("R4_PAGEERROR_soak"))
                                .count() as u64;
                            let n_match = n_entries
                                .iter()
                                .filter(|e| e.url.contains("/api/fail"))
                                .count() as u64;
                            console_max = console_max.max(c_match);
                            page_error_max = page_error_max.max(p_match);
                            network_max = network_max.max(n_match);
                            if c_match >= 1 && p_match >= 1 && n_match >= 1 {
                                inspect_ok += 1;
                            } else {
                                cycle_errors.push(format!(
                                    "inspect mismatch: console={c_match} page={p_match} network={n_match}"
                                ));
                            }
                        }
                        (c, p, n) => cycle_errors.push(format!(
                            "inspect error: console={c:?} page={p:?} network={n:?}"
                        )),
                    }
                }
                Err(error) => cycle_errors.push(format!("obs navigate: {error}")),
            }
        }

        // 6. Owned browser crash + session cleanup every 25 cycles.
        if cycle.is_multiple_of(25) {
            let crash_session = BrowserSessionId::new(format!("soak-crash-{cycle}"));
            match headless
                .navigate_selection_in(&crash_session, None, None, &format!("{base}/page-a"))
                .await
            {
                Ok(outcome) => {
                    let env_id = outcome
                        .environment
                        .as_ref()
                        .map(|env| env.id.clone())
                        .unwrap_or_default();
                    if let Some(pid) = main_pid_for(&memory.root, &env_id) {
                        let _ = std::process::Command::new("kill")
                            .args(["-9", &pid.to_string()])
                            .status();
                        let deadline = Instant::now() + Duration::from_secs(5);
                        loop {
                            let remaining = ps_lines_for(&memory.root)
                                .into_iter()
                                .filter(|line| line.contains(&env_id))
                                .count();
                            if remaining == 0 || Instant::now() >= deadline {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        let observed = headless.snapshot(&crash_session, None).await;
                        if observed.is_ok() {
                            cycle_errors
                                .push("crash: dead browser still returned a snapshot".into());
                        }
                        headless.close_session(&crash_session).await;
                        let leftover = ps_lines_for(&memory.root)
                            .into_iter()
                            .filter(|line| line.contains(&env_id))
                            .count();
                        if leftover > 0 {
                            cycle_errors.push(format!("crash cleanup left {leftover} processes"));
                        } else {
                            crash_runs += 1;
                        }
                    } else {
                        cycle_errors.push(format!("crash: no main pid for env {env_id}"));
                    }
                }
                Err(error) => cycle_errors.push(format!("crash navigate: {error}")),
            }
        }

        // 7. Headed launch + save + graceful close every 12 cycles.
        if cycle.is_multiple_of(12) {
            let baseline_procs = ps_lines_for(&memory.root).len();
            let headed = memory.browser(memory.host_config(
                "hd",
                BrowserMode::Headed,
                vec![prof_hd.clone()],
            ));
            let hsession = BrowserSessionId::new(format!("soak-headed-{cycle}"));
            let headed_url = format!("{base}/page-b");
            let mut headed_ok = false;
            match headed
                .navigate_selection_in(&hsession, Some("prof_soak_hd"), None, &headed_url)
                .await
            {
                Ok(_) => match headed.snapshot(&hsession, None).await {
                    Ok(snap) => {
                        let field = ref_for_role(&snap.text, "textbox");
                        let button = ref_for_role(&snap.text, "button");
                        if let (Some(field), Some(button)) = (field, button) {
                            let value = format!("headed-{cycle}");
                            let fill = headed
                                .act(
                                    &hsession,
                                    None,
                                    Act::Fill {
                                        r#ref: &field,
                                        text: &value,
                                    },
                                )
                                .await;
                            if let Err(error) = fill {
                                cycle_errors.push(format!("headed fill: {error}"));
                            } else if let Err(error) = headed
                                .act(&hsession, None, Act::Click { r#ref: &button })
                                .await
                            {
                                cycle_errors.push(format!("headed click: {error}"));
                            } else if let Err(error) =
                                wait_snapshot(&headed, &hsession, "SAVED").await
                            {
                                cycle_errors.push(format!("headed save snapshot: {error}"));
                            } else {
                                headed_ok = true;
                            }
                        } else {
                            cycle_errors.push("headed refs missing".into());
                        }
                    }
                    Err(error) => cycle_errors.push(format!("headed snapshot: {error}")),
                },
                Err(error) => cycle_errors.push(format!("headed navigate: {error}")),
            }
            headed.shutdown().await;
            let deadline = Instant::now() + Duration::from_secs(8);
            while ps_lines_for(&memory.root).len() > baseline_procs && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let headed_left = ps_lines_for(&memory.root)
                .len()
                .saturating_sub(baseline_procs);
            if headed_left > 0 {
                cycle_errors.push(format!("headed cleanup left {headed_left} processes"));
            } else if headed_ok {
                headed_runs += 1;
            }
        }

        let cycle_ms = (cycle_start.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        total_cycle_ms += cycle_ms;
        max_cycle_ms = max_cycle_ms.max(cycle_ms);
        cycle_record.insert("cycle_ms".into(), cycle_ms.into());
        if cycle_errors.is_empty() {
            ok_cycles += 1;
        } else {
            failed_cycles += 1;
            for error in &cycle_errors {
                errors.push(format!("cycle {cycle}: {error}"));
            }
            cycle_record.insert("errors".into(), serde_json::json!(cycle_errors));
        }
        if cycle.is_multiple_of(5) || !cycle_errors.is_empty() || cycle <= 2 {
            cycle_record.insert("ok".into(), cycle_errors.is_empty().into());
            if let Some(file) = out.as_mut() {
                log_line(file, &serde_json::Value::Object(cycle_record));
            } else {
                println!("R4_SOAK_CYCLE {}", serde_json::Value::Object(cycle_record));
            }
        }
        let target = cycle_start + Duration::from_secs_f64(interval_s);
        sleep_until(target).await;
    }

    // Graceful shutdown: all owned browser processes and ephemeral profiles go.
    headless.shutdown().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ps_lines_for(&memory.root).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let leftover = ps_lines_for(&memory.root).len();
    let ephemeral_left = std::fs::read_dir(memory.root.join("ephemeral-hl"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("tmp_"))
                .count()
        })
        .unwrap_or(0);
    let summary = serde_json::json!({
        "duration_s": ((started.elapsed().as_secs_f64()) * 100.0).round() / 100.0,
        "cycles": cycle,
        "ok_cycles": ok_cycles,
        "failed_cycles": failed_cycles,
        "main_saves": main_saves,
        "popup_ok": popup_ok,
        "inspect_ok": inspect_ok,
        "multi_tab_ok": mult_tab_ok,
        "prof_checks": prof_checks,
        "headed_runs": headed_runs,
        "crash_runs": crash_runs,
        "console_max": console_max,
        "page_error_max": page_error_max,
        "network_max": network_max,
        "cycle_ms_avg": (total_cycle_ms / cycle.max(1) as f64 * 100.0).round() / 100.0,
        "cycle_ms_max": max_cycle_ms,
        "errors_count": errors.len(),
        "errors_sample": errors.iter().take(20).collect::<Vec<_>>(),
        "leftover_processes": leftover,
        "ephemeral_left": ephemeral_left,
        "persistent_dirs_present": prof_hl_dir.is_dir() && prof_hd_dir.is_dir(),
        "root": root_display,
        "started_at_unix": started_at,
    });
    println!(
        "R4_SOAK_SUMMARY {}",
        serde_json::to_string(&summary).unwrap()
    );
    if let Some(file) = out.as_mut() {
        let _ = writeln!(file, "SUMMARY {}", serde_json::to_string(&summary).unwrap());
        let _ = file.flush();
    }
    assert_eq!(leftover, 0, "soak left owned renderer processes behind");
    assert_eq!(ephemeral_left, 0, "soak left ephemeral profiles behind");
    assert!(prof_hl_dir.is_dir() && prof_hd_dir.is_dir());
    assert!(
        errors.is_empty(),
        "soak recorded unexpected errors: {}",
        errors.len()
    );
    let _ = std::fs::remove_dir_all(&memory.root);
}
