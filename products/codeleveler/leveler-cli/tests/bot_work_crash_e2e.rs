//! R2 process-level crash recovery: a real `leveler serve` daemon is built
//! with `test-crash-barrier`, SIGKILLed at exact Worker boundaries, restarted
//! on the same isolated home/workspace, and checked for duplicate sessions,
//! attempts, provider turns and Bot wake deliveries.
//!
//! Run with:
//! `cargo test -p leveler-cli --features test-crash-barrier --test bot_work_crash_e2e`
#![cfg(all(unix, feature = "test-crash-barrier"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_client_protocol::bot::{
    BotCreate, BotGroupMode, BotRequest, BotResponse, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCheck, BotTaskCreate, BotTaskId, BotTaskState, BotTaskView,
    BotWorkerCreate, BotWorkerId, BotWorkerState, BotWorkerView, BotWorkerWorkspaceRequest,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_local_transport::LocalSocketRuntimeClient;
use leveler_model::ModelRef;
use leveler_storage::{Database, ModelRequestRepository, SessionUsageTotals};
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
    std::fs::write(home.join("config.toml"), "[retry]\nmax_retries = 0\n").unwrap();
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

fn find_socket(env: &Env) -> PathBuf {
    let sock_dir = env.home.join("run/sockets");
    let sockets: Vec<PathBuf> = std::fs::read_dir(&sock_dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "sock"))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(sockets.len(), 1, "expected exactly one daemon socket");
    sockets.into_iter().next().unwrap()
}

async fn connect(env: &Env) -> Arc<LocalSocketRuntimeClient> {
    Arc::new(
        LocalSocketRuntimeClient::connect(&find_socket(env))
            .await
            .unwrap(),
    )
}

async fn bot_manage(client: &LocalSocketRuntimeClient, request: BotRequest) -> BotResponse {
    let requester = SessionId::new(WORKSPACE_CHANNEL);
    let mut events = client
        .subscribe_bots()
        .await
        .expect("subscribe to Bot workspace channel");
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::ManageBots {
            requester_session_id: requester.clone(),
            query_id: query_id.clone(),
            request: Box::new(request),
        })
        .await
        .expect("send ManageBots");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for Bot response");
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Ok(RuntimeEvent::BotManaged {
                requester_session_id,
                query_id: answered,
                response,
            })) if answered == query_id && requester_session_id == requester => {
                return *response;
            }
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(_) => panic!("timed out waiting for Bot response"),
        }
    }
}

fn expect_bot(response: BotResponse) -> leveler_client_protocol::bot::BotView {
    match response {
        BotResponse::Bot { bot } => *bot,
        other => panic!("expected Bot, got {other:?}"),
    }
}

fn expect_task(response: BotResponse) -> BotTaskView {
    match response {
        BotResponse::Task { task } => *task,
        other => panic!("expected Task, got {other:?}"),
    }
}

fn expect_worker(response: BotResponse) -> BotWorkerView {
    match response {
        BotResponse::Worker { worker } => *worker,
        other => panic!("expected Worker, got {other:?}"),
    }
}

fn expect_workers(response: BotResponse) -> Vec<BotWorkerView> {
    match response {
        BotResponse::Workers { workers } => workers,
        other => panic!("expected Workers, got {other:?}"),
    }
}

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error, got {other:?}"),
    }
}

fn expect_chat(response: BotResponse) -> SessionId {
    match response {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    }
}

async fn open_chat(client: &LocalSocketRuntimeClient, bot_ref: &str) -> SessionId {
    expect_chat(
        bot_manage(
            client,
            BotRequest::OpenChat {
                bot_ref: bot_ref.to_owned(),
                session_id: None,
                new_session: false,
                request_id: Some(CommandId::generate()),
                placement: Default::default(),
            },
        )
        .await,
    )
}

struct Setup {
    bot_ref: String,
    task_id: BotTaskId,
    chat: SessionId,
}

async fn setup_bot_and_task(env: &Env, client: &LocalSocketRuntimeClient) -> Setup {
    let (bot_ref, task_id) = create_bot_and_task(env, client).await;
    let chat = open_chat(client, &bot_ref).await;
    Setup {
        bot_ref,
        task_id,
        chat,
    }
}

async fn setup_bot_and_task_deferred_chat(env: &Env, client: &LocalSocketRuntimeClient) -> Setup {
    let (bot_ref, task_id) = create_bot_and_task(env, client).await;
    Setup {
        bot_ref,
        task_id,
        chat: SessionId::new("main-chat-opened-after-restart"),
    }
}

async fn create_bot_and_task(env: &Env, client: &LocalSocketRuntimeClient) -> (String, BotTaskId) {
    let bot = expect_bot(
        bot_manage(
            client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Crash Recovery Bot".into(),
                    description: String::new(),
                    soul: Some("# Crash Recovery Bot SOUL\n".into()),
                    model: Some(ModelRef::parse("mock/m").unwrap()),
                    thinking: None,
                    default_workspace: Some(env.repo.to_string_lossy().into_owned()),
                    permission_mode: Some(
                        leveler_client_protocol::PermissionProfile::RequestApproval,
                    ),
                },
            },
        )
        .await,
    );
    let bot_ref = bot.id.to_string();
    let task = expect_task(
        bot_manage(
            client,
            BotRequest::TaskCreate {
                bot_ref: bot_ref.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Survive Worker crash".into(),
                    description: "A Worker must run and report facts across a daemon crash.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "manual-1".into(),
                        description: "Human reviews the Worker result".into(),
                        check: None,
                    }],
                    workspace: Some(env.repo.to_string_lossy().into_owned()),
                    session_id: None,
                },
            },
        )
        .await,
    );
    (bot_ref, task.id)
}

fn worker_create_request(setup: &Setup) -> BotRequest {
    BotRequest::WorkerCreate {
        bot_ref: setup.bot_ref.clone(),
        request_id: Some(CommandId::generate()),
        create: BotWorkerCreate {
            task_id: setup.task_id.clone(),
            title: "Recovery Worker".into(),
            brief: "Complete the controlled recovery assignment and declare completion honestly."
                .into(),
            workspace: BotWorkerWorkspaceRequest::Default,
            model: None,
            read_only: false,
            timeout_secs: None,
            required_tools: Vec::new(),
        },
    }
}

async fn task_get(client: &LocalSocketRuntimeClient, setup: &Setup) -> BotTaskView {
    expect_task(
        bot_manage(
            client,
            BotRequest::TaskGet {
                bot_ref: setup.bot_ref.clone(),
                task_id: setup.task_id.clone(),
            },
        )
        .await,
    )
}

async fn worker_list(client: &LocalSocketRuntimeClient, setup: &Setup) -> Vec<BotWorkerView> {
    expect_workers(
        bot_manage(
            client,
            BotRequest::WorkerList {
                bot_ref: setup.bot_ref.clone(),
                task_id: Some(setup.task_id.clone()),
                include_closed: true,
            },
        )
        .await,
    )
}

async fn worker_get(
    client: &LocalSocketRuntimeClient,
    setup: &Setup,
    worker_id: &BotWorkerId,
) -> BotWorkerView {
    expect_worker(
        bot_manage(
            client,
            BotRequest::WorkerGet {
                bot_ref: setup.bot_ref.clone(),
                worker_id: worker_id.clone(),
            },
        )
        .await,
    )
}

async fn wait_worker_settled(
    client: &LocalSocketRuntimeClient,
    setup: &Setup,
    worker_id: &BotWorkerId,
    timeout: Duration,
) -> BotWorkerView {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let worker = worker_get(client, setup, worker_id).await;
        if worker.state.is_settled() {
            return worker;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker never settled: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn wait_worker_state(
    client: &LocalSocketRuntimeClient,
    setup: &Setup,
    worker_id: &BotWorkerId,
    expected: BotWorkerState,
    timeout: Duration,
) -> BotWorkerView {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let worker = worker_get(client, setup, worker_id).await;
        if worker.state == expected {
            return worker;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker never reached {expected:?}: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn wait_first_worker(
    client: &LocalSocketRuntimeClient,
    setup: &Setup,
    timeout: Duration,
) -> BotWorkerId {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let workers = worker_list(client, setup).await;
        if let Some(worker) = workers.first() {
            return worker.id.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker was never persisted"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn wait_wake_marker_count(
    client: &LocalSocketRuntimeClient,
    chat: &SessionId,
    expected: usize,
    timeout: Duration,
) -> usize {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let snapshot = client.snapshot(chat).await.unwrap();
        let count = snapshot
            .messages
            .iter()
            .filter(|message| {
                message.role == leveler_client_protocol::UiRole::User
                    && message.text.contains("[BOT INTERNAL EVENT]")
            })
            .count();
        if count >= expected {
            return count;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected at least {expected} Bot wake message(s), observed {count}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn wait_barrier(path: &Path, daemon: &mut ManagedChild, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.is_file() {
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!("daemon exited before reaching crash barrier: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "daemon never reached crash barrier"
        );
        std::thread::yield_now();
    }
}

fn kill_daemon(daemon: &mut ManagedChild) {
    use std::os::unix::process::ExitStatusExt;
    daemon.kill().expect("SIGKILL daemon");
    assert_eq!(daemon.wait().expect("wait for daemon").signal(), Some(9));
}

fn goal_complete_response(summary: &str) -> MockResponse {
    let call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": "call-goal-complete",
        "type": "function",
        "function": {
            "name": "update_goal",
            "arguments": serde_json::json!({
                "status": "complete",
                "summary": summary,
                "verification": {"status": "not_applicable", "detail": "Worker recorded its result"}
            }).to_string()
        }
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&call, &finish])
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn crash_marker() -> PathBuf {
    // Must stay directly under LEVELER_HOME.
    PathBuf::from(format!(
        ".test-crash-barrier-{}",
        leveler_core::new_uuid_string()
    ))
}

#[test]
fn worker_creation_sigkill_after_workspace_reuses_workspace_and_session() {
    leveler_test_support::bounded_test(
        "worker_creation_sigkill_after_workspace_reuses_workspace_and_session",
        Duration::from_secs(120),
        worker_creation_sigkill_after_workspace_reuses_workspace_and_session_body,
    );
}

async fn worker_creation_sigkill_after_workspace_reuses_workspace_and_session_body() {
    worker_creation_crash("LEVELER_TEST_AFTER_WORKER_WORKSPACE_BARRIER", false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k07_sigkill_after_worker_session_before_submission() {
    worker_creation_crash("LEVELER_TEST_AFTER_WORKER_SESSION_BARRIER", true).await;
}

async fn worker_creation_crash(boundary: &str, has_session: bool) {
    let server = MockServer::start(vec![
        goal_complete_response("worker finished after recovery"),
        text_response("Worker completed the recovered assignment."),
        text_response("Main observed the Worker result."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let barrier = env.home.join(crash_marker());
    let mut daemon = spawn_daemon(&env, &ready1, Some((boundary, &barrier)));
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let setup = setup_bot_and_task(&env, &client).await;

    // The WorkerCreate handler is parked at the barrier; send without awaiting
    // the ManageBots answer.
    let sender = client.clone();
    let request = worker_create_request(&setup);
    let _pending = tokio::spawn(async move {
        let _ = sender
            .send(ClientCommand::ManageBots {
                requester_session_id: SessionId::new(WORKSPACE_CHANNEL),
                query_id: CommandId::generate(),
                request: Box::new(request),
            })
            .await;
    });
    wait_barrier(&barrier, &mut daemon, Duration::from_secs(20));
    assert_eq!(
        server.request_count(),
        0,
        "the Worker must not reach the provider before its workspace is durable"
    );
    kill_daemon(&mut daemon);
    drop(client);
    let db = Database::connect(&sessions_db_path(&env)).await.unwrap();
    let rows = leveler_storage::SessionRepository::new(&db)
        .list()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1 + usize::from(has_session));
    let before = rows.iter().find(|row| row.id != setup.chat.as_str());
    assert_eq!(before.is_some(), has_session);
    drop(db);

    let ready2 = env.home.join("ready-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let worker_id = wait_first_worker(&client, &setup, Duration::from_secs(30)).await;
    let worker = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(45)).await;
    assert_eq!(worker.state, BotWorkerState::Completed, "{worker:?}");
    assert_eq!(
        worker.attempt, 1,
        "a crash before submission must not add attempts"
    );
    let workers = worker_list(&client, &setup).await;
    assert_eq!(
        workers.len(),
        1,
        "restart must not create a duplicate Worker"
    );
    let session = worker
        .session_id
        .clone()
        .expect("recovered Worker has a session");
    assert!(!session.as_str().is_empty(), "{session}");
    assert_ne!(session, setup.chat, "Worker session must be independent");
    if let Some(row) = before {
        assert_eq!(
            row.id,
            session.as_str(),
            "must reuse the committed Worker session"
        );
    }
    let workspace = &worker.workspace.path;
    assert!(
        Path::new(workspace).is_dir(),
        "recovered workspace must exist: {workspace}"
    );
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);
    assert_eq!(task.workers.len(), 1);
    let count = wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(30)).await;
    assert_eq!(count, 1);
    assert_eq!(
        server.request_count(),
        3,
        "one Worker goal completion, one final answer and one Bot wake"
    );

    // A second restart must stay a no-op.
    kill_daemon(&mut daemon);
    drop(client);
    let ready3 = env.home.join("ready-3.json");
    let mut daemon = spawn_daemon(&env, &ready3, None);
    wait_ready(&ready3, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        server.request_count(),
        3,
        "restart must not replay the Worker or wake"
    );
    let again = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(again.state, BotWorkerState::Completed);
    assert_eq!(again.attempt, 1);
    assert_eq!(again.session_id, Some(session));
    let snapshot = client.snapshot(&setup.chat).await.unwrap();
    let markers = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[BOT INTERNAL EVENT]"))
        .count();
    assert_eq!(markers, 1);
    drop(daemon);
}

#[test]
fn worker_sigkill_before_bot_wake_delivers_exactly_once() {
    leveler_test_support::bounded_test(
        "worker_sigkill_before_bot_wake_delivers_exactly_once",
        Duration::from_secs(120),
        worker_sigkill_before_bot_wake_delivers_exactly_once_body,
    );
}

async fn worker_sigkill_before_bot_wake_delivers_exactly_once_body() {
    let server = MockServer::start(vec![
        goal_complete_response("worker finished before wake crash"),
        text_response("Worker result is durable."),
        text_response("Main consumed the single wake."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let barrier = env.home.join(crash_marker());
    let mut daemon = spawn_daemon(
        &env,
        &ready1,
        Some(("LEVELER_TEST_BEFORE_BOT_WAKE_BARRIER", &barrier)),
    );
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let setup = setup_bot_and_task(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    assert!(
        created.state.is_preparing() || created.state.is_active(),
        "{created:?}"
    );
    let worker_id = created.id.clone();
    wait_barrier(&barrier, &mut daemon, Duration::from_secs(40));
    let worker = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(worker.state, BotWorkerState::Completed, "{worker:?}");
    assert_eq!(
        server.request_count(),
        2,
        "only the Worker ran before the wake barrier"
    );
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let count = wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(30)).await;
    assert_eq!(count, 1);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while server.request_count() < 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Bot wake never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(server.request_count(), 3);
    let worker = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(worker.state, BotWorkerState::Completed);
    assert_eq!(worker.attempt, 1);
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);
    kill_daemon(&mut daemon);
    drop(client);

    // A further restart must not deliver the already-consumed wake again.
    let ready3 = env.home.join("ready-3.json");
    let mut daemon = spawn_daemon(&env, &ready3, None);
    wait_ready(&ready3, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        server.request_count(),
        3,
        "an already delivered wake must not run a second Bot turn"
    );
    let snapshot = client.snapshot(&setup.chat).await.unwrap();
    let markers = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[BOT INTERNAL EVENT]"))
        .count();
    assert_eq!(markers, 1);
    drop(daemon);
}

#[test]
fn worker_sigkill_after_bot_wake_admitted_does_not_duplicate_the_wake_turn() {
    leveler_test_support::bounded_test(
        "worker_sigkill_after_bot_wake_admitted_does_not_duplicate_the_wake_turn",
        Duration::from_secs(120),
        worker_sigkill_after_bot_wake_admitted_does_not_duplicate_the_wake_turn_body,
    );
}

async fn worker_sigkill_after_bot_wake_admitted_does_not_duplicate_the_wake_turn_body() {
    let server = MockServer::start(vec![
        goal_complete_response("worker finished before admitted wake crash"),
        text_response("Worker result is durable."),
        text_response("Main was processing the wake when the host crashed."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let barrier = env.home.join(crash_marker());
    let mut daemon = spawn_daemon(
        &env,
        &ready1,
        Some(("LEVELER_TEST_AFTER_BOT_WAKE_ADMITTED_BARRIER", &barrier)),
    );
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let setup = setup_bot_and_task(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker_id = created.id;
    wait_barrier(&barrier, &mut daemon, Duration::from_secs(40));
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    // Recovery may project the admitted wake as interrupted, but it must not
    // admit a second wake turn with the same event.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = client.snapshot(&setup.chat).await.unwrap();
        let markers = snapshot
            .messages
            .iter()
            .filter(|message| message.text.contains("[BOT INTERNAL EVENT]"))
            .count();
        if markers == 1 && snapshot.status != "running" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "wake transcript did not settle to one marker: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let requests_after_recovery = server.request_count();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        server.request_count(),
        requests_after_recovery,
        "recovery must not run an extra Bot wake turn"
    );
    let snapshot = client.snapshot(&setup.chat).await.unwrap();
    let markers = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[BOT INTERNAL EVENT]"))
        .count();
    assert_eq!(markers, 1, "exactly one wake message in the Bot transcript");
    let worker = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(worker.state, BotWorkerState::Completed);
    assert_eq!(worker.attempt, 1);
    kill_daemon(&mut daemon);
    drop(client);

    let ready3 = env.home.join("ready-3.json");
    let mut daemon = spawn_daemon(&env, &ready3, None);
    wait_ready(&ready3, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let snapshot = client.snapshot(&setup.chat).await.unwrap();
    let markers = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[BOT INTERNAL EVENT]"))
        .count();
    assert_eq!(markers, 1, "another restart must not duplicate the wake");
    assert_eq!(server.request_count(), requests_after_recovery);
    drop(daemon);
}
#[test]
fn worker_continue_sigkill_before_submit_resumes_attempt_and_retry_is_idempotent() {
    leveler_test_support::bounded_test(
        "worker_continue_sigkill_before_submit_resumes_attempt_and_retry_is_idempotent",
        Duration::from_secs(150),
        worker_continue_sigkill_before_submit_resumes_attempt_and_retry_is_idempotent_body,
    );
}

async fn worker_continue_sigkill_before_submit_resumes_attempt_and_retry_is_idempotent_body() {
    let server = MockServer::start(vec![
        goal_complete_response("first attempt done"),
        text_response("First attempt finished."),
        text_response("Main observed first attempt."),
        goal_complete_response("second attempt done after crash"),
        text_response("Second attempt finished after crash."),
        text_response("Main observed second attempt."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let setup = setup_bot_and_task(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker_id = created.id.clone();
    let first = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(40)).await;
    assert_eq!(first.state, BotWorkerState::Completed, "{first:?}");
    assert_eq!(first.attempt, 1);
    let session = first.session_id.clone().expect("worker session");
    wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(30)).await;
    assert_eq!(server.request_count(), 3);
    kill_daemon(&mut daemon);
    drop(client);

    // Restart with a barrier before the continuation's turn is submitted.
    let ready2 = env.home.join("ready-2.json");
    let barrier = env.home.join(crash_marker());
    let mut daemon = spawn_daemon(
        &env,
        &ready2,
        Some(("LEVELER_TEST_BEFORE_WORKER_SUBMIT_BARRIER", &barrier)),
    );
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let continue_request_id = CommandId::generate();
    let continue_request = BotRequest::WorkerContinue {
        bot_ref: setup.bot_ref.clone(),
        worker_id: worker_id.clone(),
        request_id: Some(continue_request_id.clone()),
        content: "Continue after the host crash and finish the remaining work.".into(),
    };
    let sender = client.clone();
    let spawned_request = continue_request.clone();
    let _pending = tokio::spawn(async move {
        let _ = sender
            .send(ClientCommand::ManageBots {
                requester_session_id: SessionId::new(WORKSPACE_CHANNEL),
                query_id: CommandId::generate(),
                request: Box::new(spawned_request),
            })
            .await;
    });
    wait_barrier(&barrier, &mut daemon, Duration::from_secs(25));
    assert_eq!(
        server.request_count(),
        3,
        "the continuation must be durable before its provider call"
    );
    kill_daemon(&mut daemon);
    drop(client);

    // Restart without the barrier: the durable attempt resumes on its own.
    let ready3 = env.home.join("ready-3.json");
    let mut daemon = spawn_daemon(&env, &ready3, None);
    wait_ready(&ready3, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let second = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(45)).await;
    assert_eq!(second.state, BotWorkerState::Completed, "{second:?}");
    assert_eq!(
        second.attempt, 2,
        "recovery must resume the recorded attempt"
    );
    assert_eq!(second.session_id, Some(session.clone()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 6 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "resumed continuation and Bot wake never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(server.request_count(), 6);
    wait_wake_marker_count(&client, &setup.chat, 2, Duration::from_secs(20)).await;

    // Retry the same continuation command id: it must finish the pending
    // receipt and return attempt 2, without creating attempt 3 or another turn.
    let response = bot_manage(&client, continue_request).await;
    let retried = expect_worker(response);
    assert_eq!(retried.state, BotWorkerState::Completed, "{retried:?}");
    assert_eq!(retried.attempt, 2, "{retried:?}");
    assert_eq!(retried.session_id, Some(session.clone()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.request_count(),
        6,
        "a retried continuation must not produce another turn"
    );
    let workers = worker_list(&client, &setup).await;
    assert_eq!(workers.len(), 1);
    assert_eq!(workers[0].attempt, 2);
    let snapshot = client.snapshot(&session).await.unwrap();
    let attempt_markers: Vec<&str> = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[worker-attempt:"))
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(
        attempt_markers.len(),
        2,
        "one assignment and one continuation"
    );
    assert_eq!(
        attempt_markers
            .iter()
            .filter(|text| text.contains(&format!("{}-a1]", worker_id)))
            .count(),
        1
    );
    assert_eq!(
        attempt_markers
            .iter()
            .filter(|text| text.contains(&format!("{}-a2]", worker_id)))
            .count(),
        1
    );
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);
    drop(daemon);
}

#[test]
fn running_worker_sigkill_settles_interrupted_and_continue_uses_a_new_attempt() {
    leveler_test_support::bounded_test(
        "running_worker_sigkill_settles_interrupted_and_continue_uses_a_new_attempt",
        Duration::from_secs(150),
        running_worker_sigkill_settles_interrupted_and_continue_uses_a_new_attempt_body,
    );
}

async fn running_worker_sigkill_settles_interrupted_and_continue_uses_a_new_attempt_body() {
    let release = Arc::new(tokio::sync::Notify::new());
    let opening = serde_json::json!({"choices": [{"delta": {"content": "working"}}]}).to_string();
    let held = MockResponse::GatedSse {
        first: format!("data: {opening}\n\n"),
        tail: "data: [DONE]\n\n".to_owned(),
        release: release.clone(),
    };
    let server = MockServer::start(vec![
        held,
        text_response("Main observed the interrupted Worker."),
        goal_complete_response("continued after the host crash"),
        text_response("Worker continued after the host crash."),
        text_response("Main observed the continued Worker."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let setup = setup_bot_and_task(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker_id = created.id.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while server.request_count() < 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker turn never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let running = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(running.state, BotWorkerState::Running, "{running:?}");
    assert_eq!(running.attempt, 1);
    let session = running.session_id.clone().expect("worker session");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.request_count(),
        1,
        "the provider request is still in flight at the crash"
    );
    kill_daemon(&mut daemon);
    release.notify_one();
    drop(client);

    let ready2 = env.home.join("ready-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let recovered = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(30)).await;
    assert_eq!(
        recovered.state,
        BotWorkerState::Interrupted,
        "{recovered:?}"
    );
    assert_eq!(
        recovered.attempt, 1,
        "a crash must not add an attempt by itself"
    );
    assert_eq!(recovered.session_id, Some(session.clone()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the interrupted Worker never produced its Bot wake"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        server.request_count(),
        2,
        "exactly one Bot wake after the interrupted Worker"
    );
    wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(30)).await;

    let continued = expect_worker(
        bot_manage(
            &client,
            BotRequest::WorkerContinue {
                bot_ref: setup.bot_ref.clone(),
                worker_id: worker_id.clone(),
                request_id: Some(CommandId::generate()),
                content: "Continue after the host crash and finish the assignment.".into(),
            },
        )
        .await,
    );
    assert_eq!(continued.attempt, 2, "{continued:?}");
    let finished = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(40)).await;
    assert_eq!(finished.state, BotWorkerState::Completed, "{finished:?}");
    assert_eq!(finished.attempt, 2);
    assert_eq!(finished.session_id, Some(session.clone()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 5 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "continuation and wake never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        server.request_count(),
        5,
        "the interrupted turn was not replayed; only the new attempt and its wake ran"
    );
    wait_wake_marker_count(&client, &setup.chat, 2, Duration::from_secs(20)).await;
    let snapshot = client.snapshot(&session).await.unwrap();
    let attempt_markers: Vec<&str> = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[worker-attempt:"))
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(
        attempt_markers.len(),
        2,
        "one assignment and one continuation"
    );
    assert_eq!(
        attempt_markers
            .iter()
            .filter(|text| text.contains(&format!("{}-a1]", worker_id)))
            .count(),
        1,
        "attempt 1 must not be submitted twice"
    );
    assert_eq!(
        attempt_markers
            .iter()
            .filter(|text| text.contains(&format!("{}-a2]", worker_id)))
            .count(),
        1
    );
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);
    drop(daemon);
}

#[test]
fn worker_waiting_for_approval_sigkill_settles_interrupted_and_can_be_continued() {
    leveler_test_support::bounded_test(
        "worker_waiting_for_approval_sigkill_settles_interrupted_and_can_be_continued",
        Duration::from_secs(150),
        worker_waiting_for_approval_sigkill_settles_interrupted_and_can_be_continued_body,
    );
}

async fn worker_waiting_for_approval_sigkill_settles_interrupted_and_can_be_continued_body() {
    let permission_call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": "crash-permission",
        "type": "function",
        "function": {
            "name": "request_permissions",
            "arguments": serde_json::json!({"action": "connect to the test endpoint", "network": true}).to_string()
        }
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    let server = MockServer::start(vec![
        MockResponse::sse(&[&permission_call, &finish]),
        text_response("Main observed the interrupted Worker after the approval crash."),
        goal_complete_response("continued after the approval crash"),
        text_response("Worker completed the continuation after the approval crash."),
        text_response("Main observed the continued Worker."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let mut setup = setup_bot_and_task_deferred_chat(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker_id = created.id.clone();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let waiting = loop {
        let worker = worker_get(&client, &setup, &worker_id).await;
        if worker.state == BotWorkerState::WaitingUser && worker.pending_count == 1 {
            break worker;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker never waited for approval: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let session = waiting.session_id.clone().expect("Worker session");
    assert_eq!(
        server.request_count(),
        1,
        "the provider stopped at the approval request"
    );
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    // The main conversation is opened only after recovery, so pre-crash
    // waiting-user notifications remain pending instead of racing the kill.
    setup.chat = open_chat(&client, &setup.bot_ref).await;
    // The runtime contract is that an approval asked by a dead turn is never
    // resurrected: the interrupted turn settles truthfully and can be
    // continued deliberately instead of answering a dead prompt.
    let interrupted =
        wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(30)).await;
    assert_eq!(
        interrupted.state,
        BotWorkerState::Interrupted,
        "{interrupted:?}"
    );
    assert_eq!(interrupted.pending_count, 0);
    assert_eq!(interrupted.attempt, 1);
    assert_eq!(interrupted.session_id, Some(session.clone()));
    let snapshot = client.snapshot(&session).await.unwrap();
    assert!(
        snapshot.pending_interactions.is_empty(),
        "a dead approval prompt must not be resurrected: {:?}",
        snapshot.pending_interactions
    );
    let bot = expect_bot(
        bot_manage(
            &client,
            BotRequest::Get {
                bot_ref: setup.bot_ref.clone(),
            },
        )
        .await,
    );
    assert!(
        bot.pending.iter().all(|item| {
            item.session_id != session
                || item.state != leveler_client_protocol::bot::BotInteractionState::Pending
        }),
        "the Bot must not present a dead Worker approval as pending: {:?}",
        bot.pending
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the interrupted Worker never woke the main Bot"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        server.request_count(),
        2,
        "restart must not replay the Worker turn; only one combined wake runs"
    );
    wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(20)).await;
    let wake_snapshot = client.snapshot(&setup.chat).await.unwrap();
    let wake_text = wake_snapshot
        .messages
        .iter()
        .find(|message| message.text.contains("[BOT INTERNAL EVENT]"))
        .map(|message| message.text.clone())
        .expect("one wake message");
    assert!(
        wake_text.contains("worker_waiting_user") || wake_text.contains("worker_terminal"),
        "{wake_text}"
    );
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);

    let continued = expect_worker(
        bot_manage(
            &client,
            BotRequest::WorkerContinue {
                bot_ref: setup.bot_ref.clone(),
                worker_id: worker_id.clone(),
                request_id: Some(CommandId::generate()),
                content: "Continue after the Host restart interrupted the approval request.".into(),
            },
        )
        .await,
    );
    assert_eq!(continued.attempt, 2, "{continued:?}");
    let completed = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(40)).await;
    assert_eq!(completed.state, BotWorkerState::Completed, "{completed:?}");
    assert_eq!(completed.attempt, 2);
    assert_eq!(completed.session_id, Some(session));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 5 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "continued Worker and wake never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(server.request_count(), 5);
    wait_wake_marker_count(&client, &setup.chat, 2, Duration::from_secs(20)).await;
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);
    drop(daemon);
}

#[test]
fn worker_waiting_for_clarification_sigkill_keeps_durable_pending_and_never_fabricates_completion()
{
    leveler_test_support::bounded_test(
        "worker_waiting_for_clarification_sigkill_keeps_durable_pending_and_never_fabricates_completion",
        Duration::from_secs(150),
        worker_waiting_for_clarification_sigkill_keeps_durable_pending_and_never_fabricates_completion_body,
    );
}

async fn worker_waiting_for_clarification_sigkill_keeps_durable_pending_and_never_fabricates_completion_body()
 {
    let question_call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": "crash-question",
        "type": "function",
        "function": {
            "name": "request_user_input",
            "arguments": serde_json::json!({"question": "Pick a branch", "options": ["Alpha", "Beta"]}).to_string()
        }
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    let server = MockServer::start(vec![
        MockResponse::sse(&[&question_call, &finish]),
        text_response("Main observed the interrupted Worker after the approval crash."),
        goal_complete_response("continued after the approval crash"),
        text_response("Worker completed the continuation after the approval crash."),
        text_response("Main observed the continued Worker."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let mut setup = setup_bot_and_task_deferred_chat(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker_id = created.id.clone();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let waiting = loop {
        let worker = worker_get(&client, &setup, &worker_id).await;
        if worker.state == BotWorkerState::WaitingUser && worker.pending_count == 1 {
            break worker;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker never waited for clarification: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let session = waiting.session_id.clone().expect("Worker session");
    assert_eq!(
        server.request_count(),
        1,
        "the provider stopped at the clarification request"
    );
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    // The main conversation is opened only after recovery, so pre-crash
    // waiting-user notifications remain pending instead of racing the kill.
    setup.chat = open_chat(&client, &setup.bot_ref).await;
    // A durable clarification is not a process-local waiter: the same pending
    // question survives the SIGKILL, the Worker stays WaitingUser (never a
    // fabricated terminal), and answering that exact request resumes a
    // continuation turn without creating a duplicate attempt. That continuation
    // turn is newer than the lost attempt turn, so the Host settles the attempt
    // Unknown with its usage accounted instead of fabricating Completed/Done.
    let waiting_after = wait_worker_state(
        &client,
        &setup,
        &worker_id,
        BotWorkerState::WaitingUser,
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(waiting_after.pending_count, 1, "{waiting_after:?}");
    assert_eq!(waiting_after.attempt, 1);
    assert_eq!(waiting_after.session_id, Some(session.clone()));
    let request_id = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = client.snapshot(&session).await.unwrap();
            let found = snapshot
                .pending_interactions
                .iter()
                .find_map(|item| match item {
                    leveler_client_protocol::UiPendingInteraction::Clarification(question) => {
                        Some(question.id.clone())
                    }
                    _ => None,
                });
            if let Some(id) = found {
                break id;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the durable clarification was not projected after restart"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let bot = expect_bot(
        bot_manage(
            &client,
            BotRequest::Get {
                bot_ref: setup.bot_ref.clone(),
            },
        )
        .await,
    );
    assert!(
        bot.pending.iter().any(|item| {
            item.session_id == session
                && item.request_id == request_id.as_str()
                && item.kind == leveler_client_protocol::bot::BotInteractionKind::Clarification
                && item.state == leveler_client_protocol::bot::BotInteractionState::Pending
        }),
        "the Bot projects the same durable Worker clarification as pending: {:?}",
        bot.pending
    );
    let BotResponse::List { bots } = bot_manage(&client, BotRequest::List).await else {
        panic!("expected Bot directory");
    };
    let item = bots
        .iter()
        .find(|b| b.id == bot.id)
        .unwrap()
        .attention
        .as_ref()
        .unwrap()
        .iter()
        .find(|item| item.session_id.as_ref() == Some(&session))
        .unwrap();
    assert_eq!(item.worker_id.as_deref(), Some(worker_id.as_str()));
    let source = bot
        .sessions
        .iter()
        .find(|s| s.session_id == session)
        .unwrap();
    assert_eq!(item.source_id.as_deref(), Some(source.source_id.as_str()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the waiting Worker never woke the main Bot"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        server.request_count(),
        2,
        "restart must not replay the Worker turn; only one wake runs"
    );
    wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(20)).await;

    client
        .send(ClientCommand::AnswerClarification {
            request_id: request_id.clone(),
            answer: "Alpha".into(),
            attachments: Vec::new(),
            session_id: Some(session.clone()),
        })
        .await
        .expect("answer durable clarification");
    let settled = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(40)).await;
    assert_eq!(
        settled.state,
        BotWorkerState::Unknown,
        "post-restart clarification continuation must not fabricate completion: {settled:?}"
    );
    assert_eq!(settled.attempt, 1, "no duplicate attempt is created");
    assert_eq!(settled.pending_count, 0);
    assert_eq!(settled.session_id, Some(session.clone()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the clarification continuation never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        wait_wake_marker_count(&client, &setup.chat, 2, Duration::from_secs(20)).await,
        2
    );
    wait_snapshot_settled(&client, &session, Duration::from_secs(20)).await;
    wait_snapshot_settled(&client, &setup.chat, Duration::from_secs(20)).await;
    let db = Database::connect(&sessions_db_path(&env)).await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db);
    let bodies = server.request_bodies().await;
    // The scripted update_goal call requires a second request in the
    // clarification continuation. Account for that result and both wakes
    // after settlement, independent of the timing of the fifth request.
    assert_eq!(bodies.len(), 5);
    let worker_requests = bodies
        .iter()
        .filter(|body| body.contains("[worker-attempt:"))
        .collect::<Vec<_>>();
    assert_eq!(worker_requests.len(), 3);
    assert!(!worker_requests[0].contains("crash-question"));
    assert!(worker_requests[1].contains("crash-question"));
    assert!(!worker_requests[1].contains("call-goal-complete"));
    assert!(worker_requests[2].contains("call-goal-complete"));
    assert_eq!(
        bodies
            .iter()
            .filter(|body| body.contains("[BOT INTERNAL EVENT]"))
            .count(),
        2
    );
    assert_eq!(turns.list(&session).await.unwrap().len(), 2);
    assert_eq!(turns.list(&setup.chat).await.unwrap().len(), 2);
    assert_eq!(session_totals(&env, &session).await.requests, 3);
    assert_eq!(session_totals(&env, &setup.chat).await.requests, 2);
    let task = task_get(&client, &setup).await;
    assert_ne!(
        task.state,
        BotTaskState::Done,
        "an unknown attempt must not complete the root task"
    );
    let bot = expect_bot(
        bot_manage(
            &client,
            BotRequest::Get {
                bot_ref: setup.bot_ref.clone(),
            },
        )
        .await,
    );
    assert!(
        bot.pending.iter().all(|item| {
            item.session_id != session
                || item.state != leveler_client_protocol::bot::BotInteractionState::Pending
        }),
        "the answered clarification must not remain pending: {:?}",
        bot.pending
    );
    drop(daemon);
}

// ── P8-0: trusted completion, usage recovery and terminal-state restart ─────

fn tool_call_with_usage(
    id: &str,
    name: &str,
    arguments: serde_json::Value,
    prompt: u64,
    completion: u64,
) -> MockResponse {
    let call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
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

fn text_with_usage(content: &str, prompt: u64, completion: u64) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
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
    MockResponse::sse(&[&frame, &usage])
}

fn sessions_db_path(env: &Env) -> PathBuf {
    let projects = env.home.join("state/projects");
    let entries = std::fs::read_dir(&projects)
        .unwrap_or_else(|error| panic!("read {}: {error}", projects.display()));
    for entry in entries.flatten() {
        let candidate = entry.path().join("sessions.db");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("no sessions.db under {}", projects.display());
}

async fn session_totals(env: &Env, session: &SessionId) -> SessionUsageTotals {
    let db = Database::connect(&sessions_db_path(env))
        .await
        .expect("open sessions database");
    ModelRequestRepository::new(&db)
        .reconcile_session(session)
        .await
        .expect("reconcile session usage")
        .total
}

async fn wait_task_state(
    client: &LocalSocketRuntimeClient,
    bot_ref: &str,
    task_id: &BotTaskId,
    state: BotTaskState,
    timeout: Duration,
) -> BotTaskView {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let task = expect_task(
            bot_manage(
                client,
                BotRequest::TaskGet {
                    bot_ref: bot_ref.to_owned(),
                    task_id: task_id.clone(),
                },
            )
            .await,
        );
        if task.state == state {
            return task;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task never reached {state:?}: {task:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_snapshot_settled(
    client: &LocalSocketRuntimeClient,
    session: &SessionId,
    timeout: Duration,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let snapshot = client.snapshot(session).await.unwrap();
        if snapshot.status != "running" {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "session never settled: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn trusted_done_task_restart_preserves_evidence_session_usage_and_no_replay() {
    leveler_test_support::bounded_test(
        "trusted_done_task_restart_preserves_evidence_session_usage_and_no_replay",
        Duration::from_secs(120),
        trusted_done_task_restart_preserves_evidence_session_usage_and_no_replay_body,
    );
}

async fn trusted_done_task_restart_preserves_evidence_session_usage_and_no_replay_body() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-p8-done-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let bot = expect_bot(
        bot_manage(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "P8 Trusted Done".into(),
                    description: String::new(),
                    soul: Some("# P8 Trusted Done SOUL\n".into()),
                    model: Some(ModelRef::parse("mock/m").unwrap()),
                    thinking: None,
                    default_workspace: Some(env.repo.to_string_lossy().into_owned()),
                    permission_mode: Some(leveler_client_protocol::PermissionProfile::Assisted),
                },
            },
        )
        .await,
    );
    let bot_ref = bot.id.to_string();
    let chat = open_chat(&client, &bot_ref).await;
    let task = expect_task(
        bot_manage(
            &client,
            BotRequest::TaskCreate {
                bot_ref: bot_ref.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "P8 trusted completion".into(),
                    description: "Write the evidence file and complete through the Host.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "done-file".into(),
                        description: "p8-done.txt exists in the main workspace".into(),
                        check: Some(BotTaskCheck::WorkspaceFile {
                            path: "p8-done.txt".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: Some(env.repo.to_string_lossy().into_owned()),
                    session_id: None,
                },
            },
        )
        .await,
    );
    let started = expect_task(
        bot_manage(
            &client,
            BotRequest::TaskStart {
                bot_ref: bot_ref.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    server
        .push(tool_call_with_usage(
            "p8-write",
            "write",
            serde_json::json!({"path": "p8-done.txt", "content": "p8 trusted done\n"}),
            100,
            10,
        ))
        .await;
    server
        .push(tool_call_with_usage(
            "p8-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": started.version,
                "evidence": [{"kind": "workspace_file", "path": "p8-done.txt"}]
            }),
            120,
            15,
        ))
        .await;
    server
        .push(text_with_usage("The trusted task is complete.", 60, 5))
        .await;
    client
        .send(ClientCommand::SubmitMessage {
            session_id: chat.clone(),
            content: "Write p8-done.txt and complete the task with verified evidence.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit direct task turn");
    let done = wait_task_state(
        &client,
        &bot_ref,
        &task.id,
        BotTaskState::Done,
        Duration::from_secs(30),
    )
    .await;
    wait_snapshot_settled(&client, &chat, Duration::from_secs(20)).await;
    assert_eq!(server.request_count(), 3);
    let completion = done.completion.clone().expect("completion record");
    assert!(completion.evidence.iter().all(|evidence| evidence.verified));
    let evidence = completion
        .evidence
        .iter()
        .find(|evidence| evidence.kind == "workspace_file")
        .expect("workspace file evidence");
    assert_eq!(evidence.path.as_deref(), Some("p8-done.txt"));
    assert_eq!(evidence.size_bytes, Some(16));
    assert!(
        evidence
            .sha256
            .as_deref()
            .is_some_and(|sha| sha.len() == 64)
    );
    assert_eq!(done.execution_session_id, Some(chat.clone()));
    assert!(done.workers.is_empty());
    assert!(env.repo.join("p8-done.txt").is_file());
    let before_snapshot = client.snapshot(&chat).await.unwrap();
    let before_messages = before_snapshot.messages.len();
    let before_sequence = before_snapshot.last_sequence;
    assert_eq!(done.state, BotTaskState::Done);

    kill_daemon(&mut daemon);
    drop(client);
    let before_usage = session_totals(&env, &chat).await;
    assert_eq!(before_usage.requests, 3, "{before_usage:?}");
    assert_eq!(before_usage.input_tokens, 280, "{before_usage:?}");
    assert_eq!(before_usage.output_tokens, 30, "{before_usage:?}");
    assert_eq!(before_usage.estimated_tokens, 0, "{before_usage:?}");
    assert_eq!(before_usage.unmeasured_requests, 0, "{before_usage:?}");

    let ready2 = env.home.join("ready-p8-done-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let after = expect_task(
        bot_manage(
            &client,
            BotRequest::TaskGet {
                bot_ref: bot_ref.clone(),
                task_id: task.id.clone(),
            },
        )
        .await,
    );
    assert_eq!(after.state, BotTaskState::Done);
    assert_eq!(after.version, done.version);
    assert_eq!(after.completed_at, done.completed_at);
    assert_eq!(after.execution_session_id, Some(chat.clone()));
    assert_eq!(after.completion, done.completion);
    assert!(after.workers.is_empty());
    let after_snapshot = client.snapshot(&chat).await.unwrap();
    assert_eq!(after_snapshot.messages.len(), before_messages);
    assert_eq!(after_snapshot.last_sequence, before_sequence);
    assert_eq!(after_snapshot.status, before_snapshot.status);
    let after_usage = session_totals(&env, &chat).await;
    assert_eq!(
        after_usage, before_usage,
        "usage must survive restart intact"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        server.request_count(),
        3,
        "restarting a trusted Done task must not dispatch, settle or request again"
    );
    kill_daemon(&mut daemon);
}

#[test]
fn worker_crash_mid_second_request_recovers_reported_usage_and_counts_unknown() {
    leveler_test_support::bounded_test(
        "worker_crash_mid_second_request_recovers_reported_usage_and_counts_unknown",
        Duration::from_secs(150),
        worker_crash_mid_second_request_recovers_reported_usage_and_counts_unknown_body,
    );
}

async fn worker_crash_mid_second_request_recovers_reported_usage_and_counts_unknown_body() {
    let server = MockServer::start(vec![
        // First request completes with provider-reported usage; its row is
        // durable before the second request starts.
        tool_call_with_usage(
            "p8-read",
            "read",
            serde_json::json!({"path": "missing.txt"}),
            100,
            20,
        ),
        // Second request is sent and never answers before the Host is killed.
        MockResponse::NeverResponds,
        // The interrupted Worker's Bot wake after restart.
        text_response("Main observed the interrupted Worker."),
        // WorkerContinue attempt 2: goal completion then final answer.
        goal_complete_response("recovered worker finished"),
        text_with_usage("Worker completed after recovery.", 50, 5),
        // The completed Worker's Bot wake.
        text_response("Main observed the completed Worker."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-p8-usage-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let setup = setup_bot_and_task(&env, &client).await;
    let created = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker_id = created.id.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker second request never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let running = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(running.state, BotWorkerState::Running, "{running:?}");
    assert_eq!(running.attempt, 1);
    let session = running.session_id.clone().expect("worker session");
    // Let the first usage row settle and the second request enter flight.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.request_count(), 2);
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-p8-usage-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let recovered = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(30)).await;
    assert_eq!(
        recovered.state,
        BotWorkerState::Interrupted,
        "{recovered:?}"
    );
    assert_eq!(recovered.attempt, 1);
    assert_eq!(recovered.session_id, Some(session.clone()));
    let usage = recovered.usage.clone().expect("recovered Worker usage");
    assert_eq!(
        usage.requests, 1,
        "reported first request recovered: {usage:?}"
    );
    assert_eq!(usage.input_tokens, 100, "{usage:?}");
    assert_eq!(usage.output_tokens, 20, "{usage:?}");
    assert_eq!(usage.estimated_tokens, 0, "{usage:?}");
    assert_eq!(usage.unmeasured_requests, 0, "{usage:?}");
    assert_eq!(
        usage.unknown_requests, 1,
        "the in-flight second request is unknown, never zero: {usage:?}"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "interrupted Worker never woke the main Bot"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(30)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        server.request_count(),
        3,
        "only the Bot wake may call the provider; the interrupted Worker request is not replayed"
    );
    assert_eq!(
        worker_get(&client, &setup, &worker_id)
            .await
            .usage
            .as_ref()
            .map(|u| u.requests),
        Some(1),
        "recovery must not add a Worker request row"
    );

    // Continue in a new attempt; the historical unknown stays in the Worker
    // usage while the new requests append their own measured/estimated rows.
    let continued = expect_worker(
        bot_manage(
            &client,
            BotRequest::WorkerContinue {
                bot_ref: setup.bot_ref.clone(),
                worker_id: worker_id.clone(),
                request_id: Some(CommandId::generate()),
                content: "Continue after the crashed request and finish.".into(),
            },
        )
        .await,
    );
    assert_eq!(continued.attempt, 2, "{continued:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while server.request_count() < 6 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "continuation requests and wake never reached the provider"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let completed = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(40)).await;
    assert_eq!(completed.state, BotWorkerState::Completed, "{completed:?}");
    assert_eq!(completed.attempt, 2);
    assert_eq!(completed.session_id, Some(session));
    let usage = completed.usage.clone().expect("completed Worker usage");
    assert_eq!(usage.requests, 3, "{usage:?}");
    assert_eq!(usage.input_tokens, 150, "{usage:?}");
    assert_eq!(usage.output_tokens, 25, "{usage:?}");
    assert!(
        usage.estimated_tokens > 0,
        "the goal response omitted provider usage and keeps its admission estimate: {usage:?}"
    );
    assert_eq!(usage.unmeasured_requests, 1, "{usage:?}");
    assert_eq!(usage.unknown_requests, 1, "{usage:?}");
    wait_wake_marker_count(&client, &setup.chat, 2, Duration::from_secs(30)).await;
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting);

    // Restarting a terminal Worker keeps its result, attempt and usage.
    kill_daemon(&mut daemon);
    drop(client);
    let ready3 = env.home.join("ready-p8-usage-3.json");
    let mut daemon = spawn_daemon(&env, &ready3, None);
    wait_ready(&ready3, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let again = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(again.state, BotWorkerState::Completed);
    assert_eq!(again.attempt, 2);
    assert_eq!(again.usage, completed.usage);
    assert_eq!(again.session_id, completed.session_id);
    assert_eq!(worker_list(&client, &setup).await.len(), 1);
    assert_eq!(
        server.request_count(),
        6,
        "terminal Worker restart must not replay requests or dispatch"
    );
    kill_daemon(&mut daemon);
}

async fn create_p8_bot(
    env: &Env,
    client: &LocalSocketRuntimeClient,
    name: &str,
) -> leveler_client_protocol::bot::BotView {
    expect_bot(
        bot_manage(
            client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: name.into(),
                    description: String::new(),
                    soul: Some(format!("# {name} SOUL\n")),
                    model: Some(ModelRef::parse("mock/m").unwrap()),
                    thinking: None,
                    default_workspace: Some(env.repo.to_string_lossy().into_owned()),
                    permission_mode: Some(leveler_client_protocol::PermissionProfile::Assisted),
                },
            },
        )
        .await,
    )
}

#[test]
fn crashed_worker_unknown_usage_counts_toward_group_budget_across_restart() {
    leveler_test_support::bounded_test(
        "crashed_worker_unknown_usage_counts_toward_group_budget_across_restart",
        Duration::from_secs(150),
        crashed_worker_unknown_usage_counts_toward_group_budget_across_restart_body,
    );
}

async fn crashed_worker_unknown_usage_counts_toward_group_budget_across_restart_body() {
    let server = MockServer::start(vec![MockResponse::NeverResponds]).await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-p8-budget-1.json");
    let mut daemon = spawn_daemon(&env, &ready1, None);
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let leader = create_p8_bot(&env, &client, "P8 Budget Lead").await;
    let peer = create_p8_bot(&env, &client, "P8 Budget Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "P8 Budget Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_model_requests: Some(1),
                ..Default::default()
            }),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("update group budget");
    };
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupOpen {
            group_id: group.id.clone(),
            member: leader_id.clone(),
            conversation_id: None,
            placement: None,
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("open group");
    };
    let session = group.sessions[&leader_id].clone();
    let task = expect_task(
        bot_manage(
            &client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "P8 budget-bounded group task".into(),
                    description: "A Worker request is sent and lost at the crash.".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    let setup = Setup {
        bot_ref: leader_id.to_string(),
        task_id: task.id.clone(),
        chat: session,
    };
    let created = expect_worker(
        bot_manage(
            &client,
            BotRequest::WorkerCreate {
                bot_ref: setup.bot_ref.clone(),
                request_id: Some(CommandId::generate()),
                create: BotWorkerCreate {
                    task_id: task.id.clone(),
                    title: "Budget Worker".into(),
                    brief: "Send one request, then be interrupted by the host crash.".into(),
                    workspace: BotWorkerWorkspaceRequest::Default,
                    model: None,
                    read_only: true,
                    timeout_secs: None,
                    required_tools: Vec::new(),
                },
            },
        )
        .await,
    );
    let worker_id = created.id.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let worker = worker_get(&client, &setup, &worker_id).await;
        if worker.state == BotWorkerState::Running && server.request_count() >= 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker never sent its request: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(server.request_count(), 1);
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-p8-budget-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let recovered = wait_worker_settled(&client, &setup, &worker_id, Duration::from_secs(30)).await;
    assert_eq!(
        recovered.state,
        BotWorkerState::Interrupted,
        "{recovered:?}"
    );
    let worker_usage = recovered.usage.clone().expect("Worker usage");
    assert_eq!(worker_usage.requests, 0, "{worker_usage:?}");
    assert_eq!(worker_usage.input_tokens, 0, "{worker_usage:?}");
    assert_eq!(worker_usage.estimated_tokens, 0, "{worker_usage:?}");
    assert_eq!(
        worker_usage.unknown_requests, 1,
        "the crashed in-flight request must be counted unknown: {worker_usage:?}"
    );
    if let Some(worker_session) = recovered.session_id.as_ref() {
        let totals = session_totals(&env, worker_session).await;
        assert_eq!(totals.requests, 0, "no row was written before the crash");
    }
    // The unknown request consumes the group's one-request budget; the
    // observed failure is persisted as Blocked instead of resetting to zero.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let (task, charged) = loop {
        let task = task_get(&client, &setup).await;
        let BotResponse::Group { group } = bot_manage(
            &client,
            BotRequest::GroupGet {
                group_id: group.id.clone(),
            },
        )
        .await
        else {
            panic!("group unavailable");
        };
        let charged = group
            .task_usage
            .iter()
            .find(|usage| usage.task_id == task.id)
            .cloned()
            .expect("task usage projection");
        if task.state == BotTaskState::Blocked && charged.exhausted {
            break (task, charged);
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "exhausted group task was not projected after restart: {task:?} {charged:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        charged.usage.unknown_requests, 1,
        "unknown usage must still count after restart: {charged:?}"
    );
    assert_eq!(charged.usage.requests, 0, "{charged:?}");
    assert!(charged.exhausted, "{charged:?}");
    assert_eq!(
        server.request_count(),
        1,
        "an exhausted group must not wake the Bot or replay the request"
    );
    // New dispatch is refused against the same durable budget.
    let refused = expect_error(
        bot_manage(
            &client,
            BotRequest::WorkerCreate {
                bot_ref: setup.bot_ref.clone(),
                request_id: Some(CommandId::generate()),
                create: BotWorkerCreate {
                    task_id: task.id.clone(),
                    title: "Post-crash Worker".into(),
                    brief: "Must be refused by the exhausted budget.".into(),
                    workspace: BotWorkerWorkspaceRequest::Default,
                    model: None,
                    read_only: true,
                    timeout_secs: None,
                    required_tools: Vec::new(),
                },
            },
        )
        .await,
    );
    assert_eq!(refused.0, "blocked", "{refused:?}");
    assert!(
        refused.1.contains("budget exhausted") || refused.1.contains("blocked and cannot accept"),
        "refusal must name the blocked task or exhausted budget: {refused:?}"
    );
    kill_daemon(&mut daemon);
    drop(client);

    // A second restart keeps both the task/budget terminal state and usage.
    let ready3 = env.home.join("ready-p8-budget-3.json");
    let mut daemon = spawn_daemon(&env, &ready3, None);
    wait_ready(&ready3, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let blocked = task_get(&client, &setup).await;
    assert_eq!(blocked.state, BotTaskState::Blocked, "{blocked:?}");
    assert_eq!(
        blocked.reason.as_deref(),
        Some("group_budget_exhausted"),
        "{blocked:?}"
    );
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable");
    };
    let charged = group
        .task_usage
        .iter()
        .find(|usage| usage.task_id == task.id)
        .expect("task usage projection");
    assert_eq!(charged.usage.unknown_requests, 1, "{charged:?}");
    assert!(charged.exhausted, "{charged:?}");
    let again = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(again.state, BotWorkerState::Interrupted);
    assert_eq!(again.usage, recovered.usage);
    assert_eq!(server.request_count(), 1);
    // A trusted local user can still perform the recovery transition.
    let resumed = expect_task(
        bot_manage(
            &client,
            BotRequest::TaskSetState {
                bot_ref: setup.bot_ref.clone(),
                task_id: task.id.clone(),
                expected_version: blocked.version,
                state: BotTaskState::Working,
                reason: Some("user resolved the budget".into()),
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(resumed.state, BotTaskState::Working);
    kill_daemon(&mut daemon);
}

#[test]
fn group_wake_sigkill_after_admission_recovers_delivery_and_task_usage_once() {
    leveler_test_support::bounded_test(
        "group_wake_sigkill_after_admission_recovers_delivery_and_task_usage_once",
        Duration::from_secs(150),
        group_wake_sigkill_after_admission_recovers_delivery_and_task_usage_once_body,
    );
}

async fn group_wake_sigkill_after_admission_recovers_delivery_and_task_usage_once_body() {
    let server = MockServer::start(vec![
        goal_complete_response("group worker finished"),
        text_response("Worker finished for the group wake."),
        MockResponse::NeverResponds,
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-p8-group-wake-1.json");
    let barrier = env.home.join(crash_marker());
    let mut daemon = spawn_daemon(
        &env,
        &ready1,
        Some(("LEVELER_TEST_AFTER_BOT_WAKE_ADMITTED_BARRIER", &barrier)),
    );
    wait_ready(&ready1, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    let leader = create_p8_bot(&env, &client, "P8 Group Wake Lead").await;
    let peer = create_p8_bot(&env, &client, "P8 Group Wake Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "P8 Group Wake Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            budget: None,
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("update group");
    };
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupOpen {
            group_id: group.id.clone(),
            member: leader_id.clone(),
            conversation_id: None,
            placement: None,
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("open group");
    };
    let session = group.sessions[&leader_id].clone();
    let task = expect_task(
        bot_manage(
            &client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "P8 group wake recovery".into(),
                    description: "A Worker terminal wake is admitted before the crash.".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    let setup = Setup {
        bot_ref: leader_id.to_string(),
        task_id: task.id.clone(),
        chat: session.clone(),
    };
    let created = expect_worker(
        bot_manage(
            &client,
            BotRequest::WorkerCreate {
                bot_ref: setup.bot_ref.clone(),
                request_id: Some(CommandId::generate()),
                create: BotWorkerCreate {
                    task_id: task.id.clone(),
                    title: "Wake Worker".into(),
                    brief: "Finish and report the worker terminal event.".into(),
                    workspace: BotWorkerWorkspaceRequest::Default,
                    model: None,
                    read_only: true,
                    timeout_secs: None,
                    required_tools: Vec::new(),
                },
            },
        )
        .await,
    );
    let worker_id = created.id;
    wait_barrier(&barrier, &mut daemon, Duration::from_secs(40));
    let worker = worker_get(&client, &setup, &worker_id).await;
    assert_eq!(worker.state, BotWorkerState::Completed, "{worker:?}");
    let requests_at_barrier = server.request_count();
    kill_daemon(&mut daemon);
    drop(client);

    let ready2 = env.home.join("ready-p8-group-wake-2.json");
    let mut daemon = spawn_daemon(&env, &ready2, None);
    wait_ready(&ready2, &mut daemon, Duration::from_secs(30));
    let client = connect(&env).await;
    wait_wake_marker_count(&client, &setup.chat, 1, Duration::from_secs(30)).await;
    wait_snapshot_settled(&client, &setup.chat, Duration::from_secs(20)).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let snapshot = client.snapshot(&setup.chat).await.unwrap();
    let markers = snapshot
        .messages
        .iter()
        .filter(|message| message.text.contains("[BOT INTERNAL EVENT]"))
        .count();
    assert_eq!(
        markers, 1,
        "recovering the group wake must not duplicate its turn or transcript marker"
    );
    assert_eq!(
        server.request_count(),
        requests_at_barrier,
        "the admitted group wake turn must not be replayed after restart"
    );
    let task = task_get(&client, &setup).await;
    assert_eq!(task.state, BotTaskState::Waiting, "{task:?}");
    let BotResponse::Group { group } = bot_manage(
        &client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable");
    };
    let charged = group
        .task_usage
        .iter()
        .find(|usage| usage.task_id == task.id)
        .expect("task usage projection");
    assert_eq!(
        charged.usage.unknown_requests, 1,
        "recovering the admitted wake turn must bind it to the task and count its lost in-flight request: {charged:?}"
    );
    assert!(
        charged.usage.requests >= 2,
        "the completed Worker's reported requests remain charged: {charged:?}"
    );
    kill_daemon(&mut daemon);
}

#[path = "bot_work_crash_e2e/workspace.rs"]
mod workspace;

#[path = "bot_work_crash_e2e/client_races.rs"]
mod client_races;

#[path = "bot_work_crash_e2e/parity.rs"]
mod parity;
