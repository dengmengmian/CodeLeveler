//! R3 Bot automation end-to-end: a real `leveler serve` daemon, the real CLI
//! (`leveler bot automation ...` and `leveler schedule dispatch`), the real
//! Bot and schedule stores, and a scripted OpenAI-compatible provider.
//!
//! The crash tests build the binary with `--features test-crash-barrier` and
//! SIGKILL the daemon at exact automation-run boundaries, then verify restart
//! reconciliation never duplicates a turn or loses a definite outcome.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(feature = "test-crash-barrier")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_test_support::{ManagedChild, MockResponse, MockServer};

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    config_dir: PathBuf,
    repo: PathBuf,
}

fn test_env(base_url: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    let config_dir = tmp.path().join("configs");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(config_dir.join("providers")).unwrap();
    std::fs::create_dir_all(config_dir.join("models")).unwrap();
    std::fs::write(
        home.join("config.toml"),
        "[retry]\nmax_retries = 0\n\n[assist]\nprompt_suggestions = false\naway_summary = false\n\n[mindspace]\nenabled = false\n",
    )
    .unwrap();
    std::fs::write(
        config_dir.join("providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        config_dir.join("models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 4096
  max_tool_schema_bytes: 65536
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
    Env {
        _tmp: tmp,
        home,
        config_dir,
        repo,
    }
}

fn spawn_daemon(env: &Env, ready: &Path, barrier: Option<(&str, &Path)>) -> ManagedChild {
    let mut command = Command::new(env!("CARGO_BIN_EXE_leveler"));
    command
        .arg("--repo")
        .arg(&env.repo)
        .arg("serve")
        .arg("--ready-json")
        .arg(ready)
        .env("LEVELER_HOME", &env.home)
        .env("HOME", &env.home)
        .env("LEVELER_CONFIG_DIR", &env.config_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some((variable, path)) = barrier {
        command.env(variable, path);
    }
    ManagedChild::spawn(&mut command).expect("spawn leveler serve")
}

fn wait_ready(ready: &Path, child: &mut ManagedChild, timeout: Duration) -> serde_json::Value {
    let deadline = Instant::now() + timeout;
    loop {
        if ready.is_file()
            && let Ok(raw) = std::fs::read_to_string(ready)
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            return value;
        }
        if let Some(status) = child.try_wait().expect("child status") {
            panic!("daemon exited before readiness: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "daemon never became ready within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn cli_command(env: &Env, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_leveler"));
    command
        .arg("--repo")
        .arg(&env.repo)
        .args(args)
        .env("LEVELER_HOME", &env.home)
        .env("HOME", &env.home)
        .env("LEVELER_CONFIG_DIR", &env.config_dir)
        .stdin(Stdio::null());
    command
}

fn run_cli(env: &Env, args: &[&str]) -> std::process::Output {
    cli_command(env, args).output().expect("run leveler CLI")
}

fn cli_json(env: &Env, args: &[&str]) -> serde_json::Value {
    let output = run_cli(env, args);
    assert!(
        output.status.success(),
        "leveler {:?} failed ({}):\nstdout: {}\nstderr: {}",
        args,
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "leveler {:?} did not print JSON ({error}): {}",
            args,
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

#[cfg(feature = "test-crash-barrier")]
fn gated_plain_response(content: &str, release: Arc<tokio::sync::Notify>) -> MockResponse {
    let opening = serde_json::json!({"choices": [{"delta": {"content": "working"}}]}).to_string();
    let closing =
        serde_json::json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]})
            .to_string();
    MockResponse::GatedSse {
        first: format!("data: {opening}\n\n"),
        tail: format!("data: {closing}\n\ndata: [DONE]\n\n"),
        release,
    }
}

fn create_bot(env: &Env, name: &str) -> String {
    let repo = env.repo.to_string_lossy().into_owned();
    let view = cli_json(
        env,
        &[
            "bot",
            "create",
            name,
            "--workspace",
            &repo,
            "--model",
            "mock/m",
            "--mode",
            "request-approval",
            "--json",
        ],
    );
    view["id"].as_str().expect("bot id").to_owned()
}

#[cfg(feature = "test-crash-barrier")]
fn automation_run(env: &Env, bot: &str, run_id: &str) -> Option<serde_json::Value> {
    let output = run_cli(env, &["bot", "automation", "run", bot, run_id, "--json"]);
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(&output.stdout).ok()
}

#[cfg(feature = "test-crash-barrier")]
fn wait_run_terminal(env: &Env, bot: &str, run_id: &str, timeout: Duration) -> serde_json::Value {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(run) = automation_run(env, bot, run_id) {
            let state = run["state"].as_str().unwrap_or("");
            if matches!(
                state,
                "completed" | "failed" | "cancelled" | "interrupted" | "unknown"
            ) {
                return run;
            }
        }
        assert!(
            Instant::now() < deadline,
            "automation run {run_id} did not settle within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_manual_and_scheduled_automation_run_real_provider_turns() {
    let server = MockServer::start(vec![
        text_response("MANUAL_AUTOMATION_OK"),
        text_response("SCHEDULED_AUTOMATION_OK"),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready = env.home.join("daemon-ready.json");
    let mut daemon = spawn_daemon(&env, &ready, None);
    wait_ready(&ready, &mut daemon, Duration::from_secs(30));
    let bot = create_bot(&env, "Auto E2E");

    // Manual trigger through the real CLI: creates the BotTask, runs a real
    // Runtime turn on the scripted provider, and reaches Completed.
    let automation = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "create",
            &bot,
            "--name",
            "Manual check",
            "--prompt",
            "Produce the manual deliverable.",
            "--on",
            "task_state_changed",
            "--task-state",
            "blocked",
            "--task-title",
            "Manual delivery",
            "--json",
        ],
    );
    let automation_id = automation["id"].as_str().unwrap().to_owned();
    assert_eq!(automation["state"], "active");
    let run = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "trigger",
            &bot,
            &automation_id,
            "--request-id",
            "e2e-manual-1",
            "--wait",
            "--timeout-secs",
            "30",
            "--json",
        ],
    );
    assert_eq!(run["state"], "completed", "{run}");
    assert_eq!(run["outcome"], "completed");
    let run_id = run["id"].as_str().unwrap().to_owned();
    let task_id = run["task_id"].as_str().expect("task created").to_owned();
    assert_eq!(server.request_count(), 1);
    // The same request id replays the same run without a second model call.
    let replay = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "trigger",
            &bot,
            &automation_id,
            "--request-id",
            "e2e-manual-1",
            "--json",
        ],
    );
    assert_eq!(replay["id"], run["id"]);
    assert_eq!(server.request_count(), 1);
    let tasks = cli_json(&env, &["bot", "task", "list", &bot, "--all", "--json"]);
    let task = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"] == task_id.as_str())
        .expect("task listed");
    assert_eq!(
        task["state"], "waiting",
        "run terminal never fakes task Done"
    );
    let runs = cli_json(&env, &["bot", "automation", "runs", &bot, "--json"]);
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["id"], run_id.as_str());

    // Scheduled trigger through the existing scheduler: a due occurrence is
    // claimed by `leveler schedule dispatch`, handed to the Bot Host, executed
    // by the daemon, and its result written back to the schedule run history.
    let past = (chrono::Utc::now() - chrono::Duration::seconds(5))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let scheduled = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "create",
            &bot,
            "--name",
            "Scheduled check",
            "--prompt",
            "Produce the scheduled deliverable.",
            "--once",
            &past,
            "--task-title",
            "Scheduled delivery",
            "--grant-unattended",
            "--allow-external-side-effects",
            "--json",
        ],
    );
    let scheduled_id = scheduled["id"].as_str().unwrap().to_owned();
    let schedule_id = scheduled["schedule_id"]
        .as_str()
        .expect("linked schedule id")
        .to_owned();
    assert_eq!(scheduled["grant_valid"], true);
    assert_eq!(scheduled["state"], "active");
    // An alternate home never auto-registers an OS wakeup.
    assert!(
        !env.home.join("Library/LaunchAgents").exists(),
        "auto wakeup must stay off for an alternate home"
    );
    let dispatch = cli_json(&env, &["schedule", "dispatch", "--max", "5", "--json"]);
    assert!(
        dispatch["handed_off"].as_u64().unwrap_or(0) >= 1,
        "dispatch handed the occurrence to the Bot Host: {dispatch}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let scheduled_run = loop {
        let runs = cli_json(
            &env,
            &[
                "bot",
                "automation",
                "runs",
                &bot,
                "--automation",
                &scheduled_id,
                "--json",
            ],
        );
        if let Some(run) = runs.as_array().unwrap().first()
            && run["state"] == "completed"
        {
            break run.clone();
        }
        assert!(
            Instant::now() < deadline,
            "scheduled automation run did not complete: {runs}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let scheduled_run_id = scheduled_run["id"].as_str().unwrap().to_owned();
    assert_eq!(server.request_count(), 2);
    // A second dispatch pass observes the Bot run terminal and settles the
    // schedule run.
    let dispatch2 = cli_json(&env, &["schedule", "dispatch", "--max", "5", "--json"]);
    assert_eq!(
        dispatch2["succeeded"].as_u64().unwrap_or(0),
        1,
        "{dispatch2}"
    );
    let schedule_runs = cli_json(
        &env,
        &["schedule", "runs", "--definition", &schedule_id, "--json"],
    );
    let schedule_run = schedule_runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["bot_run_id"] == scheduled_run_id.as_str())
        .expect("schedule run records the Bot run identity");
    assert_eq!(schedule_run["state"], "succeeded", "{schedule_run}");
    assert_eq!(schedule_run["task_outcome"], "completed");
    // The occurrence is settled: another pass claims nothing and calls no model.
    let dispatch3 = cli_json(&env, &["schedule", "dispatch", "--max", "5", "--json"]);
    assert_eq!(dispatch3["claimed"].as_u64().unwrap_or(0), 0, "{dispatch3}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(server.request_count(), 2);
    let scheduled_runs = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "runs",
            &bot,
            "--automation",
            &scheduled_id,
            "--json",
        ],
    );
    assert_eq!(scheduled_runs.as_array().unwrap().len(), 1);

    // Events from the real task transitions are visible in the durable inbox.
    let events = cli_json(&env, &["bot", "automation", "events", &bot, "--json"]);
    let events = events.as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["kind"] == "task_state_changed" && event["source"] == "task"),
        "event inbox holds task transitions: {events:?}"
    );

    // Disabling a rule refuses a manual trigger with a clear blocked error.
    let disabled = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "disable",
            &bot,
            &automation_id,
            "--json",
        ],
    );
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["state"], "disabled");
    let refused = run_cli(
        &env,
        &[
            "bot",
            "automation",
            "trigger",
            &bot,
            &automation_id,
            "--json",
        ],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("disabled"),
        "stderr: {}",
        String::from_utf8_lossy(&refused.stderr)
    );
    // Re-enabling succeeds and a grant refresh is idempotent.
    let enabled = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "enable",
            &bot,
            &automation_id,
            "--json",
        ],
    );
    assert_eq!(enabled["state"], "active");
    let granted = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "grant",
            &bot,
            &scheduled_id,
            "--allow-external-side-effects",
            "--json",
        ],
    );
    assert_eq!(granted["grant_valid"], true);
    assert_eq!(server.request_count(), 2);
    let _ = daemon.kill();
    let _ = daemon.wait();
}

#[cfg(feature = "test-crash-barrier")]
mod crash {
    use super::*;

    pub(super) fn crash_marker() -> PathBuf {
        PathBuf::from(format!(
            ".test-crash-barrier-{}",
            leveler_core::new_uuid_string()
        ))
    }

    pub(super) fn wait_barrier(path: &Path, daemon: &mut ManagedChild, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !path.is_file() {
            if let Some(status) = daemon.try_wait().unwrap() {
                panic!("daemon exited before reaching crash barrier: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "daemon never reached crash barrier {path:?}"
            );
            std::thread::yield_now();
        }
    }

    pub(super) fn kill_daemon(daemon: &mut ManagedChild) {
        use std::os::unix::process::ExitStatusExt;
        daemon.kill().expect("SIGKILL daemon");
        assert_eq!(daemon.wait().expect("wait for daemon").signal(), Some(9));
    }

    fn create_event_automation(env: &Env, bot: &str, name: &str) -> String {
        let automation = cli_json(
            env,
            &[
                "bot",
                "automation",
                "create",
                bot,
                "--name",
                name,
                "--prompt",
                "Execute the recovery probe.",
                "--on",
                "task_state_changed",
                "--no-task",
                "--json",
            ],
        );
        automation["id"].as_str().unwrap().to_owned()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sigkill_between_schedule_claim_and_handoff_never_redelivers() {
        for (boundary, enqueued) in [
            ("LEVELER_TEST_BEFORE_AUTOMATION_ENQUEUE_BARRIER", false),
            ("LEVELER_TEST_AFTER_AUTOMATION_ENQUEUE_BARRIER", true),
        ] {
            let server = MockServer::start(vec![text_response("Run complete.")]).await;
            let env = test_env(&server.base_url());
            let barrier = env.home.join(crash_marker());
            let ready = env.home.join("before.json");
            let mut daemon = spawn_daemon(&env, &ready, Some((boundary, &barrier)));
            wait_ready(&ready, &mut daemon, Duration::from_secs(30));
            let bot = create_bot(&env, "Schedule recovery");
            let past = (chrono::Utc::now() - chrono::Duration::seconds(5))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let rule = cli_json(
                &env,
                &[
                    "bot",
                    "automation",
                    "create",
                    &bot,
                    "--name",
                    "Due",
                    "--prompt",
                    "Report readiness.",
                    "--once",
                    &past,
                    "--grant-unattended",
                    "--allow-external-side-effects",
                    "--json",
                ],
            );
            let schedule = rule["schedule_id"].as_str().unwrap();
            let dispatch = ["schedule", "dispatch", "--max", "1", "--json"];
            let mut dispatcher = ManagedChild::spawn(
                cli_command(&env, &dispatch)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            )
            .unwrap();
            wait_barrier(&barrier, &mut daemon, Duration::from_secs(30));
            kill_daemon(&mut dispatcher);
            kill_daemon(&mut daemon);
            // Move the recovery clock past the lease. The dispatcher did
            // not observe a receipt, so only Unknown is a safe conclusion.
            let store = leveler_schedule::ScheduleStore::open(&env.home.join("state/schedules.db"))
                .await
                .unwrap();
            let expired = store
                .recover_expired(chrono::Utc::now() + chrono::Duration::minutes(5))
                .await
                .unwrap();
            assert_eq!(expired.len(), 1, "{boundary}");
            let ready = env.home.join("after.json");
            let mut restarted = spawn_daemon(&env, &ready, None);
            wait_ready(&ready, &mut restarted, Duration::from_secs(30));
            for _ in 0..2 {
                assert_eq!(cli_json(&env, &dispatch)["claimed"], 0);
            }
            let history = cli_json(
                &env,
                &["schedule", "runs", "--definition", schedule, "--json"],
            );
            assert_eq!(history.as_array().unwrap().len(), 1);
            assert_eq!(history[0]["state"], "unknown");
            let runs = cli_json(&env, &["bot", "automation", "runs", &bot, "--json"]);
            assert_eq!(runs.as_array().unwrap().len(), usize::from(enqueued));
            if enqueued {
                assert_eq!(
                    runs[0]["source"]["occurrence_id"],
                    expired[0].occurrence_id.as_str()
                );
                assert_eq!(runs[0]["source"]["schedule_run_id"], history[0]["id"]);
                let settled = wait_run_terminal(
                    &env,
                    &bot,
                    runs[0]["id"].as_str().unwrap(),
                    Duration::from_secs(30),
                );
                assert_eq!(settled["state"], "failed");
                assert_eq!(settled["outcome"], "rejected");
            }
            assert_eq!(server.request_count(), 0);
            kill_daemon(&mut restarted);
        }
    }

    fn read_tool_frame() -> String {
        serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index":0, "id":"read-file", "type":"function",
            "function":{"name":"read", "arguments":r#"{"path":"missing.txt"}"#}
        }]},"finish_reason":"tool_calls"}]})
        .to_string()
    }

    fn read_tool_response_with_usage(prompt: u64, completion: u64) -> MockResponse {
        let call = serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index":0, "id":"read-file", "type":"function",
            "function":{"name":"read", "arguments":r#"{"path":"missing.txt"}"#}
        }]}}]})
        .to_string();
        let finish = serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })
        .to_string();
        let usage = serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "total_tokens": prompt + completion
            }
        })
        .to_string();
        MockResponse::sse(&[&call, &finish, &usage])
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sigkill_while_stopping_workers_preserves_the_aggregate_budget() {
        for boundary in [
            "LEVELER_TEST_AFTER_AUTOMATION_BUDGET_INTENT_BARRIER",
            "LEVELER_TEST_AFTER_AUTOMATION_WORKERS_STOP_BARRIER",
        ] {
            let main = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let server = MockServer::start(vec![
                gated_plain_response("Main report.", main.clone()),
                MockResponse::GatedSse {
                    first: "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n".into(),
                    tail: format!("data: {}\n\ndata: [DONE]\n\n", read_tool_frame()),
                    release: release.clone(),
                },
                MockResponse::NeverResponds,
            ])
            .await;
            let env = test_env(&server.base_url());
            let barrier = env.home.join(crash_marker());
            let ready = env.home.join("before.json");
            let mut daemon = spawn_daemon(&env, &ready, Some((boundary, &barrier)));
            wait_ready(&ready, &mut daemon, Duration::from_secs(30));
            let bot = create_bot(&env, "Worker recovery");
            let rule = cli_json(
                &env,
                &[
                    "bot",
                    "automation",
                    "create",
                    &bot,
                    "--name",
                    "Budget",
                    "--prompt",
                    "Report readiness.",
                    "--max-model-requests",
                    "2",
                    "--on",
                    "task_state_changed",
                    "--task-state",
                    "blocked",
                    "--json",
                ],
            );
            let trigger = [
                "bot",
                "automation",
                "trigger",
                &bot,
                rule["id"].as_str().unwrap(),
                "--request-id",
                "stable-run",
                "--json",
            ];
            let run = cli_json(&env, &trigger);
            let id = run["id"].as_str().unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            while server.request_count() < 1 {
                assert!(Instant::now() < deadline, "parent never started");
                tokio::task::yield_now().await;
            }
            let worker = cli_json(
                &env,
                &[
                    "bot",
                    "worker",
                    "create",
                    &bot,
                    "--task",
                    run["task_id"].as_str().unwrap(),
                    "--title",
                    "Review",
                    "--brief",
                    "Report readiness.",
                    "--read-only",
                    "--request-id",
                    "stable-worker",
                    "--json",
                ],
            );
            while server.request_count() < 2 {
                assert!(Instant::now() < deadline, "Worker never started");
                tokio::task::yield_now().await;
            }
            main.notify_one();
            while automation_run(&env, &bot, id).is_none_or(|v| v["state"] != "waiting_workers") {
                assert!(Instant::now() < deadline, "run never waited for its Worker");
            }
            release.notify_one();
            wait_barrier(&barrier, &mut daemon, Duration::from_secs(30));
            kill_daemon(&mut daemon);
            let requests = server.request_count();
            let ready = env.home.join("after.json");
            let mut restarted = spawn_daemon(&env, &ready, None);
            wait_ready(&ready, &mut restarted, Duration::from_secs(30));
            let settled = wait_run_terminal(&env, &bot, id, Duration::from_secs(30));
            assert_eq!(settled["state"], "failed", "{boundary}: {settled}");
            assert_eq!(settled["outcome"], "budget_exhausted");
            let workers = cli_json(&env, &["bot", "worker", "list", &bot, "--all", "--json"]);
            assert_eq!(workers.as_array().unwrap().len(), 1);
            for key in ["id", "session_id", "attempt"] {
                assert_eq!(workers[0][key], worker[key], "{boundary}: {workers}");
            }
            let charged = workers[0]["usage"]["requests"].as_u64().unwrap();
            assert!(charged > 0);
            assert_eq!(settled["usage"]["requests"], 1 + charged);
            assert_eq!(cli_json(&env, &trigger)["id"], id);
            assert_eq!(server.request_count(), requests);
            // B20: the budget terminal run and its projected task survive a
            // further restart with the same usage, result and zero replay.
            let task_id = run["task_id"].as_str().expect("run task");
            let tasks = cli_json(&env, &["bot", "task", "list", &bot, "--all", "--json"]);
            let task_before = tasks
                .as_array()
                .unwrap()
                .iter()
                .find(|task| task["id"] == task_id)
                .expect("task listed")
                .clone();
            assert_eq!(task_before["state"], "failed", "{boundary}: {task_before}");
            kill_daemon(&mut restarted);
            let ready_second = env.home.join("after-second.json");
            let mut restarted2 = spawn_daemon(&env, &ready_second, None);
            wait_ready(&ready_second, &mut restarted2, Duration::from_secs(30));
            let again = wait_run_terminal(&env, &bot, id, Duration::from_secs(30));
            assert_eq!(again["state"], settled["state"], "{boundary}: {again}");
            assert_eq!(again["outcome"], settled["outcome"], "{boundary}");
            assert_eq!(again["usage"], settled["usage"], "{boundary}: {again}");
            assert_eq!(again["finished_at"], settled["finished_at"], "{boundary}");
            let workers2 = cli_json(&env, &["bot", "worker", "list", &bot, "--all", "--json"]);
            assert_eq!(workers2.as_array().unwrap().len(), 1);
            assert_eq!(workers2[0]["id"], worker["id"]);
            assert_eq!(workers2[0]["state"], workers[0]["state"]);
            assert_eq!(workers2[0]["usage"], workers[0]["usage"]);
            let tasks2 = cli_json(&env, &["bot", "task", "list", &bot, "--all", "--json"]);
            let task_after = tasks2
                .as_array()
                .unwrap()
                .iter()
                .find(|task| task["id"] == task_id)
                .expect("task listed")
                .clone();
            assert_eq!(task_after["state"], "failed", "{boundary}: {task_after}");
            assert_eq!(task_after["version"], task_before["version"]);
            assert_eq!(server.request_count(), requests, "{boundary}");
            let replay = cli_json(&env, &trigger);
            assert_eq!(replay["id"], id);
            assert_eq!(replay["state"], settled["state"]);
            assert_eq!(replay["usage"], settled["usage"]);
            kill_daemon(&mut restarted2);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sigkill_during_automation_cancel_replays_one_request_and_retains_usage() {
        const BEFORE_INTENT: &str = "LEVELER_TEST_BEFORE_AUTOMATION_CANCEL_INTENT_BARRIER";
        for boundary in [
            BEFORE_INTENT,
            "LEVELER_TEST_AFTER_AUTOMATION_CANCEL_INTENT_BARRIER",
            "LEVELER_TEST_AFTER_AUTOMATION_RUNTIME_CANCEL_BARRIER",
            "LEVELER_TEST_AFTER_AUTOMATION_SETTLED_BARRIER",
        ] {
            let release = Arc::new(tokio::sync::Notify::new());
            let server = MockServer::start(vec![
                MockResponse::sse(&[&read_tool_frame()]),
                gated_plain_response("Never finish.", release.clone()),
            ])
            .await;
            let env = test_env(&server.base_url());
            let barrier = env.home.join(crash_marker());
            let ready = env.home.join("before.json");
            let mut daemon = spawn_daemon(&env, &ready, Some((boundary, &barrier)));
            wait_ready(&ready, &mut daemon, Duration::from_secs(30));
            let bot = create_bot(&env, "Cancel recovery");
            let rule = create_event_automation(&env, &bot, "Cancel");
            let trigger = [
                "bot",
                "automation",
                "trigger",
                &bot,
                &rule,
                "--request-id",
                "one-trigger",
                "--json",
            ];
            let run = cli_json(&env, &trigger);
            let id = run["id"].as_str().unwrap();
            let deadline = Instant::now() + Duration::from_secs(25);
            let before = loop {
                if server.request_count() == 2
                    && let Some(status) = automation_run(&env, &bot, id)
                    && status["usage"]["requests"].as_u64().is_some_and(|n| n > 0)
                {
                    break status;
                }
                assert!(
                    Instant::now() < deadline,
                    "second request never arrived: {boundary}"
                );
                tokio::task::yield_now().await;
            };
            let cancel = [
                "bot",
                "automation",
                "cancel",
                &bot,
                id,
                "--request-id",
                "one-cancel",
                "--json",
            ];
            let mut client = ManagedChild::spawn(
                cli_command(&env, &cancel)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            )
            .unwrap();
            wait_barrier(&barrier, &mut daemon, Duration::from_secs(30));
            let _ = client.kill();
            let _ = client.wait();
            kill_daemon(&mut daemon);
            release.notify_waiters();
            let ready = env.home.join("after.json");
            let mut restarted = spawn_daemon(&env, &ready, None);
            wait_ready(&ready, &mut restarted, Duration::from_secs(30));
            let after = wait_run_terminal(&env, &bot, id, Duration::from_secs(30));
            // The request receipt alone does not prove that cancellation
            // took effect. Before the stop was recorded, only the process
            // interruption is observable.
            let expected = if boundary == BEFORE_INTENT {
                "interrupted"
            } else {
                "cancelled"
            };
            assert_eq!(after["state"], expected, "{boundary}: {after}");
            assert_eq!(after["session_id"], before["session_id"]);
            assert_eq!(after["attempt"], before["attempt"]);
            let observed = before["usage"]["requests"].as_u64().unwrap();
            let recovered = after["usage"]["requests"]
                .as_u64()
                .expect("recovered usage");
            assert!((observed..=2).contains(&recovered), "{boundary}: {after}");
            let unknown = after["usage"]["unknown_requests"]
                .as_u64()
                .expect("recovered unknown count");
            if boundary == BEFORE_INTENT
                || boundary == "LEVELER_TEST_AFTER_AUTOMATION_CANCEL_INTENT_BARRIER"
            {
                assert_eq!(
                    unknown, 1,
                    "an in-flight request lost around a cancel/crash stays unknown: {boundary}: {after}"
                );
            } else {
                assert_eq!(
                    unknown, 0,
                    "durable cancellation/usage evidence prevents a false unknown: {boundary}: {after}"
                );
            }
            for request in [&trigger[..], &cancel[..]] {
                let replay = cli_json(&env, request);
                assert_eq!(replay["id"], after["id"]);
                assert_eq!(replay["state"], after["state"]);
                assert_eq!(replay["usage"], after["usage"]);
            }
            assert_eq!(server.request_count(), 2);
            kill_daemon(&mut restarted);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sigkill_before_run_submit_redelivers_once_after_restart() {
        let server = MockServer::start(vec![text_response("RECOVERED_BEFORE_SUBMIT")]).await;
        let env = test_env(&server.base_url());
        let ready = env.home.join("daemon-ready.json");
        let barrier_path = crash_marker();
        let barrier = env.home.join(&barrier_path);
        let mut daemon = spawn_daemon(
            &env,
            &ready,
            Some((
                "LEVELER_TEST_BEFORE_AUTOMATION_RUN_SUBMIT_BARRIER",
                &barrier,
            )),
        );
        wait_ready(&ready, &mut daemon, Duration::from_secs(30));
        let bot = create_bot(&env, "Crash Bot");
        let automation_id = create_event_automation(&env, &bot, "Before submit");
        let run = cli_json(
            &env,
            &[
                "bot",
                "automation",
                "trigger",
                &bot,
                &automation_id,
                "--json",
            ],
        );
        let run_id = run["id"].as_str().unwrap().to_owned();
        wait_barrier(&barrier, &mut daemon, Duration::from_secs(20));
        kill_daemon(&mut daemon);
        assert_eq!(
            server.request_count(),
            0,
            "no request escaped before submit"
        );
        // Restart the same home without the barrier: the queued run is
        // redelivered under its stable command identity exactly once.
        let ready2 = env.home.join("daemon-ready-2.json");
        let mut daemon2 = spawn_daemon(&env, &ready2, None);
        wait_ready(&ready2, &mut daemon2, Duration::from_secs(30));
        let done = wait_run_terminal(&env, &bot, &run_id, Duration::from_secs(30));
        assert_eq!(done["state"], "completed", "{done}");
        assert_eq!(server.request_count(), 1);
        let runs = cli_json(
            &env,
            &[
                "bot",
                "automation",
                "runs",
                &bot,
                "--automation",
                &automation_id,
                "--json",
            ],
        );
        assert_eq!(runs.as_array().unwrap().len(), 1);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            server.request_count(),
            1,
            "no duplicate turn after recovery"
        );
        let _ = daemon2.kill();
        let _ = daemon2.wait();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sigkill_after_run_admission_never_duplicates_the_turn() {
        let release = Arc::new(tokio::sync::Notify::new());
        let server = MockServer::start(vec![gated_plain_response(
            "ADMITTED_BEFORE_KILL",
            release.clone(),
        )])
        .await;
        let env = test_env(&server.base_url());
        let ready = env.home.join("daemon-ready.json");
        let barrier_path = crash_marker();
        let barrier = env.home.join(&barrier_path);
        let mut daemon = spawn_daemon(
            &env,
            &ready,
            Some((
                "LEVELER_TEST_AFTER_AUTOMATION_RUN_ADMISSION_BARRIER",
                &barrier,
            )),
        );
        wait_ready(&ready, &mut daemon, Duration::from_secs(30));
        let bot = create_bot(&env, "Admitted Crash Bot");
        let automation_id = create_event_automation(&env, &bot, "After admission");
        let run = cli_json(
            &env,
            &[
                "bot",
                "automation",
                "trigger",
                &bot,
                &automation_id,
                "--json",
            ],
        );
        let run_id = run["id"].as_str().unwrap().to_owned();
        wait_barrier(&barrier, &mut daemon, Duration::from_secs(20));
        // Wait until the admitted turn actually reached the provider, then
        // SIGKILL the daemon while its streamed response is still in flight.
        let deadline = Instant::now() + Duration::from_secs(10);
        while server.request_count() == 0 {
            assert!(
                Instant::now() < deadline,
                "admitted turn never reached the provider"
            );
            std::thread::yield_now();
        }
        assert_eq!(server.request_count(), 1);
        kill_daemon(&mut daemon);
        let ready2 = env.home.join("daemon-ready-2.json");
        let mut daemon2 = spawn_daemon(&env, &ready2, None);
        wait_ready(&ready2, &mut daemon2, Duration::from_secs(30));
        release.notify_waiters();
        let done = wait_run_terminal(&env, &bot, &run_id, Duration::from_secs(30));
        assert_eq!(
            done["state"], "interrupted",
            "an admitted turn killed mid-flight is interrupted, not completed or replayed: {done}"
        );
        let usage = done["usage"].as_object().expect("interrupted run usage");
        assert_eq!(
            usage["requests"], 0,
            "no row settled before the crash: {done}"
        );
        assert_eq!(
            usage["unknown_requests"], 1,
            "the request sent before the crash is counted unknown: {done}"
        );
        assert_eq!(usage["input_tokens"], 0, "{done}");
        assert_eq!(usage["output_tokens"], 0, "{done}");
        assert_eq!(usage["estimated_tokens"], 0, "{done}");
        assert_eq!(
            server.request_count(),
            1,
            "the admitted turn was never replayed after restart"
        );
        let runs = cli_json(
            &env,
            &[
                "bot",
                "automation",
                "runs",
                &bot,
                "--automation",
                &automation_id,
                "--json",
            ],
        );
        assert_eq!(runs.as_array().unwrap().len(), 1, "{runs}");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(server.request_count(), 1);
        let _ = daemon2.kill();
        let _ = daemon2.wait();
    }

    /// P8-0 B10/B11/B12: the first provider request settled with reported
    /// usage; the second was in flight when the host was SIGKILLed. Restart
    /// recovers the first row exactly, counts the second as unknown, does not
    /// forge tokens, and never replays the interrupted request.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sigkill_mid_second_request_recovers_reported_usage_and_counts_unknown() {
        let server = MockServer::start(vec![
            read_tool_response_with_usage(100, 20),
            MockResponse::NeverResponds,
        ])
        .await;
        let env = test_env(&server.base_url());
        let ready = env.home.join("daemon-ready.json");
        let mut daemon = spawn_daemon(&env, &ready, None);
        wait_ready(&ready, &mut daemon, Duration::from_secs(30));
        let bot = create_bot(&env, "Usage recovery");
        let automation_id = create_event_automation(&env, &bot, "Usage recovery");
        let trigger = [
            "bot",
            "automation",
            "trigger",
            &bot,
            &automation_id,
            "--request-id",
            "p8-usage-run",
            "--json",
        ];
        let run = cli_json(&env, &trigger);
        let run_id = run["id"].as_str().unwrap().to_owned();
        let deadline = Instant::now() + Duration::from_secs(25);
        while server.request_count() < 2 {
            assert!(
                Instant::now() < deadline,
                "the second model request never reached the provider"
            );
            tokio::task::yield_now().await;
        }
        let active = automation_run(&env, &bot, &run_id).expect("active run record");
        let session_before = active["session_id"].clone();
        assert!(session_before.is_string(), "{active}");
        kill_daemon(&mut daemon);
        let ready2 = env.home.join("daemon-ready-2.json");
        let mut daemon2 = spawn_daemon(&env, &ready2, None);
        wait_ready(&ready2, &mut daemon2, Duration::from_secs(30));
        let done = wait_run_terminal(&env, &bot, &run_id, Duration::from_secs(30));
        assert_eq!(done["state"], "interrupted", "{done}");
        assert_eq!(done["session_id"], session_before, "{done}");
        let usage = done["usage"].as_object().expect("interrupted run usage");
        assert_eq!(usage["requests"], 1, "{done}");
        assert_eq!(usage["input_tokens"], 100, "{done}");
        assert_eq!(usage["output_tokens"], 20, "{done}");
        assert_eq!(usage["estimated_tokens"], 0, "{done}");
        assert_eq!(usage["unmeasured_requests"], 0, "{done}");
        assert_eq!(
            usage["unknown_requests"], 1,
            "the in-flight second request is unknown, never zero: {done}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            server.request_count(),
            2,
            "the interrupted request was never replayed, and no wake/dispatch ran"
        );
        let replay = cli_json(&env, &trigger);
        assert_eq!(replay["id"], run_id);
        assert_eq!(replay["state"], "interrupted");
        assert_eq!(replay["usage"], done["usage"]);
        let runs = cli_json(
            &env,
            &[
                "bot",
                "automation",
                "runs",
                &bot,
                "--automation",
                &automation_id,
                "--json",
            ],
        );
        assert_eq!(runs.as_array().unwrap().len(), 1, "{runs}");
        let _ = daemon2.kill();
        let _ = daemon2.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_task_cli_binds_home_checks_file_and_replays_creation() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let ready = env.home.join("daemon-ready.json");
    let mut daemon = spawn_daemon(&env, &ready, None);
    wait_ready(&ready, &mut daemon, Duration::from_secs(30));
    let bot = create_bot(&env, "Direct evidence");
    let create = [
        "bot",
        "task",
        "create",
        &bot,
        "--title",
        "Prepare report",
        "--accept-workspace-file",
        "report.md",
        "--min-bytes",
        "6",
        "--request-id",
        "cli-evidence",
        "--json",
    ];
    let task = cli_json(&env, &create);
    let id = task["id"].as_str().unwrap();
    assert_eq!(task["acceptance"][0]["check"]["min_bytes"], 6);
    assert_eq!(cli_json(&env, &create)["id"], id);
    let mut conflict = create;
    conflict[5] = "Changed payload";
    assert!(!run_cli(&env, &conflict).status.success());
    let start = ["bot", "task", "start", &bot, id, "--bind-home", "--json"];
    let started = cli_json(&env, &start);
    let owner = started["execution_session_id"].as_str().unwrap();
    let stale = run_cli(
        &env,
        &[
            "bot",
            "task",
            "update",
            &bot,
            id,
            "--expected-version",
            "0",
            "--title",
            "Stale write",
            "--json",
        ],
    );
    assert!(!stale.status.success());
    let error: serde_json::Value = serde_json::from_slice(&stale.stderr).unwrap();
    assert_eq!(error["code"], "conflict");
    assert_eq!(error["current_version"], started["version"]);
    assert_eq!(
        cli_json(&env, &["bot", "show", &bot, "--json"])["sessions"][0]["session_id"],
        owner
    );
    let complete = [
        "bot",
        "task",
        "complete",
        &bot,
        id,
        "--evidence",
        "workspace_file:report.md",
        "--json",
    ];
    assert!(!run_cli(&env, &complete).status.success());
    std::fs::write(env.repo.join("report.md"), "tiny").unwrap();
    assert!(!run_cli(&env, &complete).status.success());
    std::fs::write(env.repo.join("report.md"), "a report").unwrap();
    let done = cli_json(&env, &complete);
    assert_eq!(done["state"], "done");
    let evidence = &done["completion"]["evidence"][0];
    assert_eq!(evidence["verified"], true);
    assert_eq!(evidence["size_bytes"], 8);
    assert_eq!(server.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_model_and_thinking_flags_preserve_or_clear_without_touching_other_fields() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    // The Bot may store a Thinking Level the model can express; use a
    // reasoning-capable fixture so host validation does not reject `low`.
    std::fs::write(
        env.config_dir.join("models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
thinking: high
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: true
  vision: false
reasoning:
  style: open_ai_effort
  supported_efforts: [low, high]
  default_effort: low
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 4096
  max_tool_schema_bytes: 65536
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
    let ready = env.home.join("daemon-ready.json");
    let mut daemon = spawn_daemon(&env, &ready, None);
    wait_ready(&ready, &mut daemon, Duration::from_secs(30));

    let explicit = cli_json(
        &env,
        &[
            "bot",
            "create",
            "Thinking Bot",
            "--model",
            "mock/m",
            "--thinking",
            "low",
            "--json",
        ],
    );
    assert_eq!(explicit["config"]["model"]["provider"], "mock");
    assert_eq!(explicit["config"]["model"]["model"], "m");
    assert_eq!(explicit["config"]["thinking"], "low");
    let bot = explicit["id"].as_str().unwrap().to_owned();

    let inherited = cli_json(&env, &["bot", "create", "Inherited Bot", "--json"]);
    assert!(
        inherited["config"]["model"].is_null(),
        "omitted model inherits: {inherited}"
    );
    assert!(
        inherited["config"]["thinking"].is_null(),
        "omitted thinking inherits and is distinct from auto: {inherited}"
    );

    let renamed = cli_json(
        &env,
        &[
            "bot",
            "update",
            &bot,
            "--name",
            "Renamed Bot",
            "--description",
            "still keeps config",
            "--mode",
            "assisted",
            "--json",
        ],
    );
    assert_eq!(renamed["name"], "Renamed Bot");
    assert_eq!(renamed["config"]["model"], explicit["config"]["model"]);
    assert_eq!(renamed["config"]["thinking"], "low");
    assert_eq!(renamed["config"]["permission_mode"], "assisted");

    let auto = cli_json(
        &env,
        &["bot", "update", &bot, "--thinking", "auto", "--json"],
    );
    assert_eq!(auto["config"]["thinking"], "auto");
    assert_eq!(auto["config"]["model"], explicit["config"]["model"]);
    let shown = run_cli(&env, &["bot", "show", &bot]);
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let shown_text = String::from_utf8_lossy(&shown.stdout);
    assert!(shown_text.contains("auto (Bot override)"), "{shown_text}");
    assert!(
        shown_text.contains("mock/m (Bot override; effective: mock/m)"),
        "{shown_text}"
    );

    let cleared = cli_json(&env, &["bot", "update", &bot, "--clear-thinking", "--json"]);
    assert!(cleared["config"]["thinking"].is_null());
    assert_eq!(cleared["config"]["model"], explicit["config"]["model"]);
    let shown = run_cli(&env, &["bot", "show", &bot]);
    let shown_text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown_text.contains("thinking:    (inherited; configured default: high)"),
        "{shown_text}"
    );

    let high = cli_json(
        &env,
        &["bot", "update", &bot, "--thinking", "high", "--json"],
    );
    assert_eq!(high["config"]["thinking"], "high");
    let cleared_model = cli_json(&env, &["bot", "update", &bot, "--clear-model", "--json"]);
    assert!(cleared_model["config"]["model"].is_null());
    assert_eq!(
        cleared_model["config"]["thinking"], "high",
        "clearing the model must not clear thinking"
    );
    let shown = run_cli(&env, &["bot", "show", &bot]);
    let shown_text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown_text.contains(
            "model:       (inherited; no configured default; first configured model: mock/m; effective: mock/m)"
        ),
        "{shown_text}"
    );

    let conflict = run_cli(
        &env,
        &[
            "bot",
            "update",
            &bot,
            "--thinking",
            "low",
            "--clear-thinking",
        ],
    );
    assert!(!conflict.status.success());
    let error = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        error.contains("--clear-thinking cannot be combined with --thinking"),
        "{error}"
    );

    let invalid = run_cli(
        &env,
        &[
            "bot",
            "create",
            "Bad thinking",
            "--thinking",
            "xhigh",
            "--json",
        ],
    );
    assert!(!invalid.status.success());
    let error = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        error.contains("xhigh") && error.contains("auto, off, minimal, low, medium, high, max"),
        "{error}"
    );
    let stored = cli_json(&env, &["bot", "show", &bot, "--json"]);
    assert_eq!(stored["config"]["thinking"], "high");
    let _ = daemon.kill();
    let _ = daemon.wait();
}

#[cfg(feature = "test-crash-barrier")]
#[path = "bot_automation_e2e/recovery.rs"]
mod recovery;
