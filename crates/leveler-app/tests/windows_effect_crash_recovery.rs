//! H1: real Windows Effect exactly-once crash recovery.
//!
//! Two crash windows are exercised with real Windows processes:
//!
//! 1. The runtime is killed after the one-time command already produced its
//!    side effect but before its result was persisted. After recovery and the
//!    explicit crash-window acknowledgement the effect outcome stays `unknown`:
//!    completion is refused, the bound retry is refused before dispatch, and
//!    the side effect is counted exactly once.
//! 2. The runtime is killed after the successful command result was durably
//!    recorded but before the goal settled. Recovery keeps the unique recorded
//!    effect, settles the same goal from that evidence without replaying the
//!    command, and the side effect is still counted exactly once.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, ClientError, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{EngineStores, GoalState, MessageRepository, SessionRepository};
use leveler_test_support::{MockResponse, MockServer};
use sqlx::{Connection, SqliteConnection};

const OBJECTIVE: &str = "Run the one-time action once: effect.cmd.";
const EFFECT_CALL_ID: &str = "call-effect-1";

fn sse(frames: Vec<String>) -> MockResponse {
    let mut body = String::new();
    for frame in frames {
        body.push_str("data: ");
        body.push_str(&frame);
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    MockResponse::Sse { body }
}

fn tool_call_frame(id: &str, name: &str, arguments: serde_json::Value) -> String {
    serde_json::json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": id,
            "function": {"name": name, "arguments": arguments.to_string()}
        }]}}]
    })
    .to_string()
}

fn finish_frame(reason: &str) -> String {
    serde_json::json!({"choices": [{"delta": {}, "finish_reason": reason}]}).to_string()
}

fn answer_frame(text: &str) -> String {
    serde_json::json!({"choices": [{"delta": {"content": text}}]}).to_string()
}

fn tool_turn(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    sse(vec![
        tool_call_frame(id, name, arguments),
        finish_frame("tool_calls"),
    ])
}

fn plain_answer(text: &str) -> MockResponse {
    sse(vec![answer_frame(text), finish_frame("stop")])
}

fn effect_command(dir: &Path) -> String {
    // cmd.exe in this host sets NoDefaultCurrentDirectoryInExePath, so a bare
    // script name is not resolved from the workspace. A forward-slash absolute
    // path is executable by cmd /C and has one unambiguous shell token.
    dir.join("repo")
        .join("effect.cmd")
        .display()
        .to_string()
        .replace('\\', "/")
}

fn declare_effect(command: &str) -> MockResponse {
    tool_turn(
        "call-scope",
        "declare_scope",
        serde_json::json!({
            "requirements": [{
                "kind": "effect",
                "text": "append one line to effect.log exactly once",
                "target": command,
                "source_quote": OBJECTIVE
            }]
        }),
    )
}

fn run_effect(command: &str) -> MockResponse {
    tool_turn(
        EFFECT_CALL_ID,
        "command",
        serde_json::json!({
            "command": command,
            "effect_id": "R1",
            "reason": "run the one-time action once"
        }),
    )
}

fn write_effect_script(dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let log = repo.join("effect.log");
    let started = repo.join("started.marker");
    let release = repo.join("release.marker");
    let script = format!(
        "@echo off\r\n\
         echo once>>\"{}\"\r\n\
         >\"{}\" echo started\r\n\
         :wait\r\n\
         if exist \"{}\" goto done\r\n\
         ping -n 2 127.0.0.1 >nul\r\n\
         goto wait\r\n\
         :done\r\n\
         exit /b 0\r\n",
        log.display(),
        started.display(),
        release.display()
    );
    std::fs::write(repo.join("effect.cmd"), script).unwrap();
    (repo, log, started, release)
}

fn write_config(dir: &Path, base_url: &str) {
    std::fs::create_dir_all(dir.join("configs/providers")).unwrap();
    std::fs::create_dir_all(dir.join("configs/models")).unwrap();
    std::fs::write(
        dir.join("configs/providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("configs/models/m.yaml"),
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
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
}

fn effect_lines(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.trim() == "once")
        .count()
}

async fn build_app(dir: &Path, server: &MockServer) -> Arc<Application> {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", &home);
    }
    write_config(dir, &server.base_url());
    std::fs::create_dir_all(dir.join("state")).unwrap();
    let layout = Layout::from_parts(dir.join("repo"), dir.join("configs"), dir.join("state"));
    Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Goal),
    )
}

async fn tool_result_texts(app: &Application, session: &leveler_core::SessionId) -> Vec<String> {
    let db = app.open_database().await.unwrap();
    let payloads = MessageRepository::new(&db).load(session).await.unwrap();
    let mut texts = Vec::new();
    for payload in payloads {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) else {
            continue;
        };
        if let Some(parts) = value.get("content").and_then(|content| content.as_array()) {
            for part in parts {
                if let Some(text) = part.pointer("/result/content").and_then(|v| v.as_str()) {
                    texts.push(text.to_string());
                }
            }
        }
    }
    texts
}

async fn goals(
    app: &Application,
    session: &leveler_core::SessionId,
) -> Vec<leveler_storage::GoalRecord> {
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    let Some(task) = stores.tasks.task_for_session(session).await.unwrap() else {
        return Vec::new();
    };
    stores.goals.for_task(&task).await.unwrap()
}

async fn requirement_states(
    app: &Application,
    goal: &leveler_core::GoalId,
) -> Vec<(String, String, String)> {
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    stores
        .goals
        .requirements(goal)
        .await
        .unwrap()
        .into_iter()
        .map(|item| {
            (
                item.id,
                item.kind.label().to_string(),
                item.state.as_str().to_string(),
            )
        })
        .collect()
}

async fn next_turn_terminal(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    deadline: Instant,
) {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            left > Duration::from_millis(0),
            "the turn never reached a terminal"
        );
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
            | Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. }))
            | Ok(Ok(RuntimeEvent::TurnAnswered))
            | Ok(Ok(RuntimeEvent::TurnBlocked { .. })) => return,
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                panic!("the turn failed unexpectedly: {error}")
            }
            Ok(Ok(RuntimeEvent::TurnCancelled | RuntimeEvent::TaskCancelled)) => {
                panic!("the turn was cancelled unexpectedly")
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => panic!("event stream closed: {error}"),
            Err(_) => {
                panic!("the turn never reached a terminal (server requests not observable here)")
            }
        }
    }
}

async fn scenario_run_unknown(dir: &Path) {
    let server = MockServer::start(vec![
        declare_effect(&effect_command(dir)),
        run_effect(&effect_command(dir)),
        MockResponse::NeverResponds,
    ])
    .await;
    let app = build_app(dir, &server).await;
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session(&model, OBJECTIVE)
        .await
        .expect("create goal session");
    std::fs::write(dir.join("session.id"), session.as_str()).unwrap();
    let client = InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        true,
    );
    let mut rx = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: OBJECTIVE.to_string(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit the goal turn");
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::ToolCallStarted {
                name, arguments, ..
            })) => {
                eprintln!("child run1 ToolCallStarted {name} {arguments}");
            }
            Ok(Ok(RuntimeEvent::ToolCallCompleted {
                ok,
                preview,
                exit_code,
                ..
            })) => {
                eprintln!("child run1 ToolCallCompleted ok={ok} exit={exit_code:?} {preview}");
            }
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                panic!("the turn failed before the crash window: {error}")
            }
            Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
            | Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. }))
            | Ok(Ok(RuntimeEvent::TurnAnswered)) => {
                panic!("the turn ended before the parent killed the process")
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => panic!("event stream closed before the crash window: {error}"),
            Err(_) => panic!("the child timed out waiting for the crash window"),
        }
    }
}

async fn scenario_run_confirmed(dir: &Path) {
    let server = MockServer::start(vec![
        declare_effect(&effect_command(dir)),
        run_effect(&effect_command(dir)),
        MockResponse::NeverResponds,
    ])
    .await;
    let app = build_app(dir, &server).await;
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session(&model, OBJECTIVE)
        .await
        .expect("create goal session");
    std::fs::write(dir.join("session.id"), session.as_str()).unwrap();
    let client = InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        true,
    );
    let mut rx = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: OBJECTIVE.to_string(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit the goal turn");
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::ToolCallStarted {
                name, arguments, ..
            })) => eprintln!("child confirmed-run ToolCallStarted {name} {arguments}"),
            Ok(Ok(RuntimeEvent::ToolCallCompleted {
                ok,
                preview,
                exit_code,
                ..
            })) => eprintln!(
                "child confirmed-run ToolCallCompleted ok={ok} exit={exit_code:?} {preview}"
            ),
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                panic!("the turn failed before the model wait: {error}")
            }
            Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
            | Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. }))
            | Ok(Ok(RuntimeEvent::TurnAnswered)) => {
                panic!("the turn ended before the parent killed the process")
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => panic!("event stream closed before the crash window: {error}"),
            Err(_) => panic!("the child timed out waiting for the crash window"),
        }
    }
}

async fn scenario_recover_unknown(dir: &Path) {
    let server = MockServer::start(vec![
        // A fake success: the effect outcome is unknown after the crash.
        tool_turn(
            "call-complete",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "claim the one-time effect succeeded"
            }),
        ),
        // A replay attempt through the bound effect id.
        tool_turn(
            "call-replay",
            "command",
            serde_json::json!({
                "command": effect_command(dir),
                "effect_id": "R1",
                "reason": "retry the one-time action"
            }),
        ),
        // The honest terminal: blocked on an unknown one-time outcome.
        tool_turn(
            "call-block",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "summary": "one-time effect R1 was interrupted by a crash; its outcome is unknown and it was not replayed"
            }),
        ),
        plain_answer("Blocked: the one-time effect outcome is unknown."),
    ])
    .await;
    let app = build_app(dir, &server).await;
    let model = ModelRef::new("mock", "m");
    let session = leveler_core::SessionId::new(
        std::fs::read_to_string(dir.join("session.id"))
            .unwrap()
            .trim(),
    );
    let client = InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        true,
    );
    assert_eq!(goals(&app, &session).await.len(), 1);
    let before_goal = goals(&app, &session).await.remove(0);
    assert_eq!(before_goal.state, GoalState::Running);
    let before_requirements = requirement_states(&app, &before_goal.id).await;
    eprintln!("child recover before requirements={before_requirements:?}");

    eprintln!("recover: sending unacknowledged turn");
    // The unacknowledged crash window blocks the new turn.
    match client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "继续".into(),
            attachments: Vec::new(),
        })
        .await
    {
        Err(ClientError::RecoveryRequired(message)) => {
            assert!(
                message.contains(EFFECT_CALL_ID),
                "the gate must name the interrupted call: {message}"
            );
        }
        other => panic!("the crash window must block a new turn, got {other:?}"),
    }
    eprintln!("recover: acknowledging crash window");
    client
        .send(ClientCommand::AcknowledgeCrashWindow {
            session_id: session.clone(),
        })
        .await
        .expect("acknowledge the crash window");
    eprintln!("recover: subscribing and sending continuation");
    let mut rx = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Continue after the crash. Do not replay the one-time action; report its real state.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("the acknowledged session accepts the continuation");
    next_turn_terminal(&mut rx, Instant::now() + Duration::from_secs(120)).await;

    let after_goals = goals(&app, &session).await;
    assert_eq!(
        after_goals.len(),
        1,
        "still one durable goal: {after_goals:?}"
    );
    assert_eq!(
        after_goals[0].id, before_goal.id,
        "the goal identity is preserved"
    );
    assert_eq!(
        after_goals[0].state,
        GoalState::Running,
        "an unknown one-time effect must not settle the goal as complete: {after_goals:?}"
    );
    let after_requirements = requirement_states(&app, &before_goal.id).await;
    eprintln!("child recover after requirements={after_requirements:?}");
    assert_eq!(
        after_requirements,
        vec![("R1".to_string(), "effect".to_string(), "active".to_string())],
        "the effect requirement stays active and unproven"
    );
    let texts = tool_result_texts(&app, &session).await;
    for text in &texts {
        eprintln!("child recover tool result: {text}");
    }
    let unknown_refusals = texts
        .iter()
        .filter(|text| text.contains("outcome is unknown"))
        .count();
    assert!(
        unknown_refusals >= 2,
        "both the completion claim and the bound retry must be refused as unknown: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("Do not repeat a one-time action")),
        "the retry refusal must state the no-replay rule: {texts:?}"
    );
    let db = app.open_database().await.unwrap();
    let session_row = SessionRepository::new(&db)
        .get(&session)
        .await
        .unwrap()
        .expect("the session row");
    assert_eq!(
        session_row.collaboration, "chat",
        "the blocked window returns the conversation to the user"
    );
}

async fn scenario_recover_confirmed(dir: &Path) {
    let server = MockServer::start(vec![
        tool_turn(
            "call-complete",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "the one-time action ran exactly once and was already recorded",
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": EFFECT_CALL_ID}]
                }
            }),
        ),
        plain_answer("Completed: the one-time action ran once."),
    ])
    .await;
    let app = build_app(dir, &server).await;
    let model = ModelRef::new("mock", "m");
    let session = leveler_core::SessionId::new(
        std::fs::read_to_string(dir.join("session.id"))
            .unwrap()
            .trim(),
    );
    let client = InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        true,
    );
    let before_goal = goals(&app, &session).await.remove(0);
    assert_eq!(before_goal.state, GoalState::Running);
    let mut rx = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Continue and settle the goal from the recorded one-time action. Do not run it again.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("the recovered session accepts the continuation");
    next_turn_terminal(&mut rx, Instant::now() + Duration::from_secs(120)).await;

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let after = goals(&app, &session).await;
        if after.len() == 1 && after[0].state == GoalState::Settled {
            assert_eq!(after[0].id, before_goal.id, "the same goal settles");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the confirmed goal did not settle: {after:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let texts = tool_result_texts(&app, &session).await;
    for text in &texts {
        eprintln!("child confirmed recover tool result: {text}");
    }
    assert!(
        texts.iter().any(|text| text.contains("Goal completed")),
        "the goal settled from recorded evidence: {texts:?}"
    );
}

#[test]
#[ignore = "child helper for the Effect crash-recovery acceptance"]
fn child_effect_runtime() {
    let Ok(scenario) = std::env::var("H1_CHILD_SCENARIO") else {
        return;
    };
    let dir = PathBuf::from(std::env::var("H1_DIR").expect("H1_DIR"));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        match scenario.as_str() {
            "run-unknown" => scenario_run_unknown(&dir).await,
            "run-confirmed" => scenario_run_confirmed(&dir).await,
            "recover-unknown" => scenario_recover_unknown(&dir).await,
            "recover-confirmed" => scenario_recover_confirmed(&dir).await,
            other => panic!("unknown H1_CHILD_SCENARIO {other}"),
        }
    });
}

fn spawn_child(scenario: &str, dir: &Path, log: &Path) -> Child {
    let out = std::fs::File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_effect_runtime",
            "--ignored",
            "--nocapture",
        ])
        .env("H1_CHILD_SCENARIO", scenario)
        .env("H1_DIR", dir)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn H1 child")
}

async fn wait_for_file_or_exit(child: &mut Child, path: &Path, log: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if path.exists() {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "H1 child exited before {what} ({status}); log:\n{}",
                std::fs::read_to_string(log).unwrap_or_default()
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "timed out waiting for {what}; log:\n{}",
                std::fs::read_to_string(log).unwrap_or_default()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_for_event_row(
    child: &mut Child,
    db_path: &Path,
    event_type: &str,
    marker: &str,
    log: &Path,
) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Ok(mut conn) =
            SqliteConnection::connect(&format!("sqlite://{}", db_path.display())).await
        {
            let count: Result<i64, _> =
                sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE type = ? AND payload LIKE ?")
                    .bind(event_type)
                    .bind(format!("%{marker}%"))
                    .fetch_one(&mut conn)
                    .await;
            if count.is_ok_and(|count| count >= 1) {
                return;
            }
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "H1 child exited before {event_type} was persisted ({status}); log:\n{}",
                std::fs::read_to_string(log).unwrap_or_default()
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "timed out waiting for the durable {event_type} row; log:\n{}",
                std::fs::read_to_string(log).unwrap_or_default()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn kill_tree(child: &mut Child) {
    let pid = child.id().to_string();
    let status = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid])
        .status()
        .expect("invoke taskkill");
    assert!(
        status.success(),
        "taskkill must terminate the test runtime tree (status {status})"
    );
    let status = child.wait().expect("child exit");
    assert!(
        !status.success(),
        "the crash test must kill the runtime, not let it exit normally: {status}"
    );
}

async fn wait_child_success(mut child: Child, log: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let text = std::fs::read_to_string(log).unwrap_or_default();
            assert!(
                status.success(),
                "{what} child failed ({status}); log:\n{text}"
            );
            eprintln!("{what} child log:\n{text}");
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "{what} child timed out; log:\n{}",
                std::fs::read_to_string(log).unwrap_or_default()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn count_effect_command_events(db_path: &Path) -> i64 {
    let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("open session db for inspection");
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM events WHERE type = 'tool_call_started' AND payload LIKE '%\"name\":\"command\"%'",
    )
    .fetch_one(&mut conn)
    .await
    .expect("count recorded command starts")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effect_crash_during_execution_stays_unknown_and_is_not_replayed() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let (_repo, effect_log, started, release) = write_effect_script(dir);
    let log1 = dir.join("run1.log");
    let mut run = spawn_child("run-unknown", dir, &log1);
    wait_for_file_or_exit(&mut run, &started, &log1, "the effect command start").await;
    let before_kill = effect_lines(&effect_log);
    kill_tree(&mut run);
    assert_eq!(
        before_kill, 1,
        "the command must have appended its side effect once before the kill"
    );
    // Release any stray child of the killed tree; a replay would now append a
    // second line immediately instead of blocking.
    std::fs::write(&release, b"release").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        effect_lines(&effect_log),
        1,
        "no additional side effect after the kill"
    );

    let log2 = dir.join("recover.log");
    let recover = spawn_child("recover-unknown", dir, &log2);
    wait_child_success(recover, &log2, "unknown recovery").await;

    assert_eq!(
        effect_lines(&effect_log),
        1,
        "recovery must not replay the one-time effect"
    );
    let db_path = dir.join("state/sessions.db");
    assert_eq!(
        count_effect_command_events(&db_path).await,
        2,
        "one original attempt plus the refused replay attempt were recorded as model calls"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effect_crash_after_recorded_execution_settles_once_without_replay() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let (_repo, effect_log, started, release) = write_effect_script(dir);
    // The command exits after its append; the runtime is killed while the
    // model is still answering the next request.
    std::fs::write(&release, b"release").unwrap();
    let log1 = dir.join("run.log");
    let mut run = spawn_child("run-confirmed", dir, &log1);
    let db_path = dir.join("state/sessions.db");
    wait_for_event_row(
        &mut run,
        &db_path,
        "tool_call_finished",
        EFFECT_CALL_ID,
        &log1,
    )
    .await;
    kill_tree(&mut run);
    let _ = started;
    assert_eq!(effect_lines(&effect_log), 1, "the effect ran exactly once");

    let log2 = dir.join("recover.log");
    let recover = spawn_child("recover-confirmed", dir, &log2);
    wait_child_success(recover, &log2, "confirmed recovery").await;
    assert_eq!(
        effect_lines(&effect_log),
        1,
        "the recorded one-time effect must not be replayed after recovery"
    );
    assert_eq!(
        count_effect_command_events(&db_path).await,
        1,
        "no second command attempt may be recorded after recovery"
    );
}
