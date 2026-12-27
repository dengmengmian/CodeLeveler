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

use leveler_client_protocol::bot::{BotCreate, BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCreate, BotTaskId, BotTaskState, BotTaskView, BotWorkerCreate,
    BotWorkerId, BotWorkerState, BotWorkerView, BotWorkerWorkspaceRequest,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_local_transport::LocalSocketRuntimeClient;
use leveler_model::ModelRef;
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
                    workspace: Some(env.repo.to_string_lossy().into_owned()),
                    permission_mode: Some(
                        leveler_client_protocol::PermissionProfile::RequestApproval,
                    ),
                    allowed_tools: None,
                    allowed_skills: Some(Vec::new()),
                    allowed_mcp: Some(Vec::new()),
                    knowledge_read: Some(Vec::new()),
                    knowledge_write: Some(Vec::new()),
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
                    workspace: None,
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
    daemon.kill().expect("SIGKILL daemon");
    let _ = daemon.wait();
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
    let server = MockServer::start(vec![
        goal_complete_response("worker finished after recovery"),
        text_response("Worker completed the recovered assignment."),
        text_response("Main observed the Worker result."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let ready1 = env.home.join("ready-1.json");
    let barrier = env.home.join(crash_marker());
    let mut daemon = spawn_daemon(
        &env,
        &ready1,
        Some(("LEVELER_TEST_AFTER_WORKER_WORKSPACE_BARRIER", &barrier)),
    );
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
