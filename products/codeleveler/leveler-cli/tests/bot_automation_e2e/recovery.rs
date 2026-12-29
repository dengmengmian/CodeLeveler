//! Scheduler, event-only and Worker-continuation process death tests.
use super::crash::{crash_marker, kill_daemon, wait_barrier};
use super::*;
use leveler_client_protocol::SessionId;
use leveler_storage::{Database, SessionRepository};
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(30);

fn start(env: &Env, projectless: bool, barrier: Option<(&str, &Path)>) -> ManagedChild {
    let ready = env.home.join(leveler_core::new_uuid_string());
    let mut daemon = if projectless {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_leveler"));
        cmd.arg("--config-dir")
            .arg(&env.config_dir)
            .args(["serve", "--no-workspace", "--ready-json"])
            .arg(&ready)
            .env("LEVELER_HOME", &env.home)
            .env("HOME", &env.home)
            .env("LEVELER_CONFIG_DIR", &env.config_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some((variable, path)) = barrier {
            cmd.env(variable, path);
        }
        ManagedChild::spawn(&mut cmd).unwrap()
    } else {
        spawn_daemon(env, &ready, barrier)
    };
    assert_eq!(wait_ready(&ready, &mut daemon, WAIT)["pid"], daemon.id());
    daemon
}

fn only_run(env: &Env, bot: &str) -> Value {
    let runs = cli_json(env, &["bot", "automation", "runs", bot, "--json"]);
    assert_eq!(runs.as_array().unwrap().len(), 1, "{runs}");
    runs[0].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k17_sigkill_projectless_schedule_after_claim_before_submission() {
    projectless(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k18_sigkill_event_only_after_dispatch_before_submission() {
    projectless(false).await;
}

async fn projectless(schedule: bool) {
    let server = MockServer::start(vec![text_response("One projectless delivery.")]).await;
    let env = test_env(&server.base_url());
    let marker = env.home.join(crash_marker());
    let mut control = start(&env, false, None);
    let mut daemon = start(
        &env,
        true,
        Some(("LEVELER_TEST_BEFORE_AUTOMATION_RUN_SUBMIT_BARRIER", &marker)),
    );
    let view = cli_json(
        &env,
        &[
            "bot",
            "create",
            "Projectless",
            "--no-project",
            "--model",
            "mock/m",
            "--json",
        ],
    );
    let bot = view["id"].as_str().unwrap();
    let past = (chrono::Utc::now() - chrono::Duration::seconds(5))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut create = vec![
        "bot",
        "automation",
        "create",
        bot,
        "--name",
        "Recovery",
        "--prompt",
        "Report readiness.",
        "--no-project",
        "--no-task",
    ];
    if schedule {
        create.extend([
            "--once",
            &past,
            "--grant-unattended",
            "--allow-external-side-effects",
        ]);
    } else {
        create.extend(["--on", "task_state_changed", "--task-state", "waiting"]);
    }
    create.push("--json");
    let rule = cli_json(&env, &create);
    assert_eq!(rule["target"]["kind"], "projectless");
    let dispatch = ["schedule", "dispatch", "--max", "1", "--json"];
    if schedule {
        assert_eq!(cli_json(&env, &dispatch)["handed_off"], 1);
    } else {
        assert!(rule["schedule_id"].is_null());
        let trigger = cli_json(
            &env,
            &[
                "bot",
                "task",
                "create",
                bot,
                "--title",
                "Event",
                "--description",
                "Needs review",
                "--no-project",
                "--json",
            ],
        );
        let tid = trigger["id"].as_str().unwrap();
        let started = cli_json(
            &env,
            &[
                "bot",
                "task",
                "start",
                bot,
                tid,
                "--expected-version",
                &trigger["version"].to_string(),
                "--json",
            ],
        );
        let waiting = cli_json(
            &env,
            &[
                "bot",
                "task",
                "set-state",
                bot,
                tid,
                "--state",
                "waiting",
                "--reason",
                "review",
                "--expected-version",
                &started["version"].to_string(),
                "--json",
            ],
        );
        assert_eq!(waiting["state"], "waiting");
    }
    let deadline = Instant::now() + WAIT;
    while !marker.is_file() {
        let runs = cli_json(&env, &["bot", "automation", "runs", bot, "--json"]);
        assert!(
            Instant::now() < deadline && runs[0]["finished_at"].is_null(),
            "expected projectless submission barrier, requests={}, runs={runs}",
            server.request_count()
        );
    }
    kill_daemon(&mut daemon);
    assert_eq!(server.request_count(), 0);
    let before = only_run(&env, bot);
    assert_eq!(before["automation_id"], rule["id"]);
    assert_eq!(before["target"]["kind"], "projectless");
    assert_eq!(
        before["source"]["kind"],
        if schedule { "schedule" } else { "event" }
    );
    assert!(before["task_id"].is_null());
    let sid = SessionId::new(before["session_id"].as_str().unwrap());
    let file = env.home.join("state/no-workspace/sessions.db");
    assert!(file.is_file());
    let db = Database::connect(&file).await.unwrap();
    let repo = SessionRepository::new(&db);
    assert_eq!(repo.identity(&sid).await.unwrap().unwrap().id, bot);
    let id = before["id"].as_str().unwrap();
    let mut daemon = start(&env, true, None);
    let done = wait_run_terminal(&env, bot, id, WAIT);
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["session_id"], before["session_id"]);
    assert_eq!(done["usage"]["requests"], 1);
    if schedule {
        assert_eq!(cli_json(&env, &dispatch)["succeeded"], 1);
        let history = cli_json(
            &env,
            &[
                "schedule",
                "runs",
                "--definition",
                rule["schedule_id"].as_str().unwrap(),
                "--json",
            ],
        );
        assert_eq!(history.as_array().unwrap().len(), 1);
        assert_eq!(history[0]["bot_run_id"], id);
        assert_eq!(history[0]["state"], "succeeded");
    }
    kill_daemon(&mut daemon);
    let mut daemon = start(&env, true, None);
    assert_eq!(cli_json(&env, &dispatch)["claimed"], 0);
    let again = only_run(&env, bot);
    for field in [
        "id",
        "session_id",
        "source",
        "target",
        "finished_at",
        "usage",
        "state",
    ] {
        assert_eq!(again[field], done[field], "{field}");
    }
    assert_eq!(repo.identity(&sid).await.unwrap().unwrap().id, bot);
    assert!(repo.get(&sid).await.unwrap().unwrap().repository.is_none());
    assert_eq!(server.request_count(), 1);
    kill_daemon(&mut daemon);
    kill_daemon(&mut control);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    BeforeDecision,
    BeforeSubmit,
    AfterSubmit,
    DuringWake,
    SecondWorker,
    AfterDone,
}

impl Cut {
    fn barrier(self) -> Option<&'static str> {
        match self {
            Self::BeforeDecision => Some("LEVELER_TEST_BEFORE_WAKE_DECISION_BARRIER"),
            Self::BeforeSubmit => Some("LEVELER_TEST_BEFORE_WAKE_SUBMIT_BARRIER"),
            Self::AfterSubmit => Some("LEVELER_TEST_AFTER_WAKE_SUBMIT_BARRIER"),
            Self::AfterDone => Some("LEVELER_TEST_BEFORE_DONE_SETTLEMENT_BARRIER"),
            Self::DuringWake | Self::SecondWorker => None,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k25_sigkill_worker_done_before_wake_decision() {
    continuation(Cut::BeforeDecision).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k26_sigkill_after_claim_before_wake_admission() {
    continuation(Cut::BeforeSubmit).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k27_sigkill_after_wake_admission_before_confirmation() {
    continuation(Cut::AfterSubmit).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k28_sigkill_running_wake() {
    continuation(Cut::DuringWake).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k29_sigkill_second_worker_in_flight() {
    continuation(Cut::SecondWorker).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k30_sigkill_after_task_done_before_run_settlement() {
    continuation(Cut::AfterDone).await;
}

fn worker_response(release: Arc<tokio::sync::Notify>) -> MockResponse {
    let args = serde_json::json!({"status":"complete","summary":"Worker review completed","verification":{"status":"not_applicable","detail":"read-only review"}});
    let call = serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"done","type":"function","function":{"name":"update_goal","arguments":args.to_string()}}]}}]});
    let finish = serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]});
    MockResponse::GatedSse {
        first: "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n".into(),
        tail: format!("data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
        release,
    }
}

async fn requests(server: &MockServer, n: usize) {
    tokio::time::timeout(WAIT, async {
        while server.request_count() < n {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected request {n}, got {}", server.request_count()));
    assert_eq!(server.request_count(), n);
}

fn wait_state(env: &Env, bot: &str, state: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let run = only_run(env, bot);
        if run["state"] == state {
            return run;
        }
        assert!(
            Instant::now() < deadline && run["finished_at"].is_null(),
            "expected {state}: {run}"
        );
    }
}

fn create_worker(env: &Env, bot: &str, task: &str, name: &str) -> Value {
    cli_json(
        env,
        &[
            "bot",
            "worker",
            "create",
            bot,
            "--task",
            task,
            "--title",
            name,
            "--brief",
            "Report readiness.",
            "--read-only",
            "--request-id",
            name,
            "--json",
        ],
    )
}

fn accept(env: &Env, bot: &str, task: &str, worker: &str) {
    let accepted = cli_json(
        env,
        &[
            "bot",
            "task",
            "complete",
            bot,
            task,
            "--user-accept",
            "--evidence",
            &format!("worker:{worker}"),
            "--json",
        ],
    );
    assert_eq!(accepted["state"], "done", "{accepted}");
    assert!(accepted["completion"].is_object());
}

async fn continuation(cut: Cut) {
    let initial = Arc::new(tokio::sync::Notify::new());
    let worker = Arc::new(tokio::sync::Notify::new());
    let wake = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![
        gated_plain_response("Waiting for review.", initial.clone()),
        worker_response(worker.clone()),
        text_response("Worker reviewed."),
        gated_plain_response("Review received.", wake.clone()),
        MockResponse::NeverResponds,
    ])
    .await;
    let env = test_env(&server.base_url());
    let marker = env.home.join(crash_marker());
    let mut d = start(&env, false, cut.barrier().map(|b| (b, marker.as_path())));
    let bot = create_bot(&env, "Continuation");
    let rule = cli_json(
        &env,
        &[
            "bot",
            "automation",
            "create",
            &bot,
            "--name",
            "Recovery",
            "--prompt",
            "Review the task.",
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
        "one-run",
        "--json",
    ];
    let run = cli_json(&env, &trigger);
    let id = run["id"].as_str().unwrap();
    let task = run["task_id"].as_str().unwrap();
    requests(&server, 1).await;
    let first = create_worker(&env, &bot, task, "review");
    let first_id = first["id"].as_str().unwrap();
    requests(&server, 2).await;
    initial.notify_one();
    let waiting = wait_state(&env, &bot, "waiting_workers");
    let sid = SessionId::new(waiting["session_id"].as_str().unwrap());
    worker.notify_one();
    let mut ids = vec![first_id.to_owned()];
    let pre_submit = matches!(cut, Cut::BeforeDecision | Cut::BeforeSubmit);
    if !pre_submit {
        requests(&server, 4).await;
        if cut != Cut::AfterSubmit {
            wait_state(&env, &bot, "running");
        }
        if cut == Cut::SecondWorker {
            let second = create_worker(&env, &bot, task, "repair");
            ids.push(second["id"].as_str().unwrap().to_owned());
            requests(&server, 5).await;
            wake.notify_one();
            wait_state(&env, &bot, "waiting_workers");
        } else if cut == Cut::AfterDone {
            accept(&env, &bot, task, first_id);
            wake.notify_one();
        }
    }
    if cut.barrier().is_some() {
        wait_barrier(&marker, &mut d, WAIT);
    }
    kill_daemon(&mut d);
    let requests_at_crash = server.request_count();
    assert_eq!(
        requests_at_crash,
        if pre_submit {
            3
        } else if cut == Cut::SecondWorker {
            5
        } else {
            4
        }
    );
    let path = std::fs::read_dir(env.home.join("state/projects"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path().join("sessions.db"))
        .find(|p| p.is_file())
        .unwrap();
    let db = Database::connect(&path).await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db);
    let before = turns.list(&sid).await.unwrap();
    assert_eq!(before.len(), if pre_submit { 1 } else { 2 });
    let mut d = start(&env, false, None);
    if pre_submit {
        requests(&server, 4).await;
        wait_state(&env, &bot, "running");
        accept(&env, &bot, task, first_id);
        wake.notify_one();
    }
    let done = wait_run_terminal(&env, &bot, id, WAIT);
    assert_eq!(done["session_id"], waiting["session_id"]);
    assert_eq!(done["task_id"], task);
    let root = cli_json(&env, &["bot", "task", "show", &bot, task, "--json"]);
    let interrupted = matches!(cut, Cut::AfterSubmit | Cut::DuringWake | Cut::SecondWorker);
    if interrupted {
        let state = if cut == Cut::SecondWorker {
            "unknown"
        } else {
            "interrupted"
        };
        assert_eq!(done["state"], state, "{cut:?} {done}");
        assert_ne!(root["state"], "done");
        assert!(root["completion"].is_null());
    } else {
        assert_eq!(done["state"], "completed", "{cut:?} {done}");
        assert_eq!(root["state"], "done");
        assert!(root["completion"].is_object());
    }
    let sent = if cut == Cut::SecondWorker { 5 } else { 4 };
    assert_eq!(server.request_count(), sent);
    assert_eq!(
        done["usage"]["requests"],
        sent - usize::from(interrupted),
        "{cut:?} {done}"
    );
    assert_eq!(
        done["usage"]["unknown_requests"],
        usize::from(interrupted),
        "{cut:?} {done}"
    );
    let workers = cli_json(&env, &["bot", "worker", "list", &bot, "--all", "--json"]);
    assert_eq!(workers.as_array().unwrap().len(), ids.len());
    for worker in workers.as_array().unwrap() {
        assert!(ids.contains(&worker["id"].as_str().unwrap().to_owned()));
        assert_eq!(worker["attempt"], 1);
        assert_eq!(worker["task_id"], task);
        assert_eq!(
            worker["state"],
            if worker["id"] == first_id {
                "completed"
            } else {
                "interrupted"
            }
        );
    }
    let after = turns.list(&sid).await.unwrap();
    assert_eq!(after.len(), 2);
    if !pre_submit {
        assert_eq!(before[1].id, after[1].id);
    }
    let payload = after[1].payload.as_deref().unwrap();
    assert!(
        payload.contains("codeleveler.automation_worker")
            && payload.contains(&format!("[automation-wake:{id}]"))
            && payload.contains(&format!("[worker-result:{first_id}]"))
    );
    let bodies = server.request_bodies().await;
    assert!(bodies[3].contains(&format!("[worker-result:{first_id}]")));
    kill_daemon(&mut d);
    let mut d = start(&env, false, None);
    assert_eq!(cli_json(&env, &trigger)["id"], id);
    let again = only_run(&env, &bot);
    for field in [
        "state",
        "outcome",
        "finished_at",
        "session_id",
        "task_id",
        "usage",
        "target",
        "attempt",
    ] {
        assert_eq!(again[field], done[field], "{cut:?} {field}");
    }
    assert_eq!(turns.list(&sid).await.unwrap(), after);
    assert_eq!(server.request_count(), sent);
    kill_daemon(&mut d);
}
