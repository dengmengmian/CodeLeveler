//! R2 Bot business tasks and persistent Workers against the real Application,
//! Runtime, Bot store and a scripted OpenAI-compatible provider. Covers task
//! lifecycle CAS/idempotency, model-initiated Worker delegation, durable
//! Worker results, file-evidence verification, False Completion guards and
//! workspace cleanup.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotAttentionKind, BotCreate, BotGroupMode, BotInteractionKind, BotInteractionState, BotRequest,
    BotResponse, BotRuntimeState, BotSessionPlacement, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCheck, BotTaskCreate, BotTaskEvidence, BotTaskId, BotTaskState,
    BotTaskUpdate, BotWorkerCreate, BotWorkerId, BotWorkerState, BotWorkerWorkspaceRequest,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
use leveler_model::{ModelRef, ThinkingLevel};
use leveler_project::Layout;
use leveler_storage::{EventStore, ModelRequestStore};
use leveler_test_support::git as test_git;
use leveler_test_support::{MockResponse, MockServer};
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

fn goal_complete_response(summary: &str) -> MockResponse {
    // A Goal that changed the workspace must cite an executed check or declare
    // `not_applicable`; the Runtime gate refuses an undeclared completion.
    tool_call_response(
        "call-goal-complete",
        "update_goal",
        serde_json::json!({
            "status": "complete",
            "summary": summary,
            "verification": {"status": "not_applicable", "detail": "deliverable produced; checked by the Bot"}
        }),
    )
}

async fn ask_bots(client: &Arc<InProcessRuntimeClient>, request: BotRequest) -> BotResponse {
    let requester = SessionId::new(WORKSPACE_CHANNEL);
    let mut events = client.subscribe_session(&requester);
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::ManageBots {
            requester_session_id: requester.clone(),
            query_id: query_id.clone(),
            request: Box::new(request),
        })
        .await
        .expect("send ManageBots");
    loop {
        match tokio::time::timeout(Duration::from_secs(30), events.recv()).await {
            Ok(Ok(RuntimeEvent::BotManaged {
                query_id: answered,
                response,
                ..
            })) if answered == query_id => return *response,
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no Bot answer: {error}"),
        }
    }
}

fn expect_bot(response: BotResponse) -> leveler_client_protocol::bot::BotView {
    match response {
        BotResponse::Bot { bot } => *bot,
        other => panic!("expected Bot, got {other:?}"),
    }
}

fn expect_task(response: BotResponse) -> leveler_client_protocol::bot_work::BotTaskView {
    match response {
        BotResponse::Task { task } => *task,
        other => panic!("expected Task, got {other:?}"),
    }
}

fn expect_worker(response: BotResponse) -> leveler_client_protocol::bot_work::BotWorkerView {
    match response {
        BotResponse::Worker { worker } => *worker,
        other => panic!("expected Worker, got {other:?}"),
    }
}

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error, got {other:?}"),
    }
}

fn write_home(home: &Path) {
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false
"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
}

fn write_provider_model(home: &Path, provider: &str, model_id: &str, base_url: &str) -> ModelRef {
    std::fs::write(
        home.join(format!("configs/providers/{provider}.yaml")),
        format!("id: {provider}\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        home.join(format!("configs/models/{provider}-{model_id}.yaml")),
        format!(
            r#"
id: {model_id}
provider: {provider}
model_id: mock-model
protocol: openai_chat
capabilities: {{ streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }}
limits: {{ context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }}
compatibility: {{ synthesize_tool_call_ids: true, drop_unsupported_fields: true }}
"#
        ),
    )
    .unwrap();
    ModelRef::parse(&format!("{provider}/{model_id}")).unwrap()
}

struct Harness {
    _home: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    workspace_path: PathBuf,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    main_model: ModelRef,
    main_server: MockServer,
}

async fn harness(
    main_responses: Vec<MockResponse>,
    workspace_setup: impl FnOnce(&Path),
) -> Harness {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    workspace_setup(workspace.path());
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-work-key");
    }
    write_home(home.path());
    let main_server = MockServer::start(main_responses).await;
    let main_model = write_provider_model(home.path(), "mock", "m", &main_server.base_url());
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        main_model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    Harness {
        workspace_path: workspace.path().to_path_buf(),
        _home: home,
        _workspace: workspace,
        app,
        client,
        main_model,
        main_server,
    }
}

async fn create_bot(h: &Harness, name: &str) -> leveler_client_protocol::bot::BotView {
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: name.into(),
                    description: String::new(),
                    soul: Some(format!("# {name} SOUL\n")),
                    model: Some(h.main_model.clone()),
                    thinking: None,
                    default_workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    permission_mode: Some(
                        leveler_client_protocol::PermissionProfile::RequestApproval,
                    ),
                },
            },
        )
        .await,
    )
}

async fn open_chat(h: &Harness, bot_id: &str) -> SessionId {
    match ask_bots(
        &h.client,
        BotRequest::OpenChat {
            bot_ref: bot_id.to_owned(),
            session_id: None,
            new_session: false,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    }
}

async fn create_task(
    h: &Harness,
    bot_id: &str,
    title: &str,
    description: &str,
    acceptance: Vec<BotTaskAcceptance>,
) -> leveler_client_protocol::bot_work::BotTaskView {
    expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.to_owned(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: title.into(),
                    description: description.into(),
                    acceptance,
                    workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    session_id: None,
                },
            },
        )
        .await,
    )
}

async fn task_get(
    h: &Harness,
    bot_id: &str,
    task_id: &BotTaskId,
) -> leveler_client_protocol::bot_work::BotTaskView {
    expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskGet {
                bot_ref: bot_id.to_owned(),
                task_id: task_id.clone(),
            },
        )
        .await,
    )
}

async fn worker_get(
    h: &Harness,
    bot_id: &str,
    worker_id: &BotWorkerId,
) -> leveler_client_protocol::bot_work::BotWorkerView {
    expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerGet {
                bot_ref: bot_id.to_owned(),
                worker_id: worker_id.clone(),
            },
        )
        .await,
    )
}

async fn wait_worker_state(
    h: &Harness,
    bot_id: &str,
    worker_id: &BotWorkerId,
    state: BotWorkerState,
) -> leveler_client_protocol::bot_work::BotWorkerView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let worker = worker_get(h, bot_id, worker_id).await;
        if worker.state == state {
            return worker;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "worker never reached {state:?}: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_task_state(
    h: &Harness,
    bot_id: &str,
    task_id: &BotTaskId,
    state: BotTaskState,
) -> leveler_client_protocol::bot_work::BotTaskView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let task = task_get(h, bot_id, task_id).await;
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

async fn submit_main_turn(client: &Arc<InProcessRuntimeClient>, session: &SessionId, text: &str) {
    let mut events = client.subscribe_session(session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: text.to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit main turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "main turn did not settle"
        );
        match tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
            | Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. }))
            | Ok(Ok(RuntimeEvent::TurnAnswered)) => return,
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                panic!("main turn failed: {error}")
            }
            Ok(Ok(RuntimeEvent::TurnCancelled)) | Ok(Ok(RuntimeEvent::TurnInterrupted)) => {
                panic!("main turn interrupted")
            }
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(_) => continue,
        }
    }
}

/// Wait for the in-memory admission lease of the session's turn to be released.
///
/// `request_count()` only proves the provider received a request; the turn that
/// owns it may still be finalizing. `SubmitMessage` admission is guarded by the
/// same live-turn lease, so issuing the next user turn before a background
/// wake turn releases it is refused with "already has an active turn" — a
/// harness race, not a product fact. `ActiveTurns::finish_with` releases the
/// lease under the admission lock, so observing it false here guarantees the
/// next submission is admitted.
async fn wait_turn_admission_released(client: &Arc<InProcessRuntimeClient>, session: &SessionId) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while client.has_live_turn(session) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "turn never released its admission lease"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn task_lifecycle_cas_idempotency_and_completion_guards() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot = create_bot(&h, "Task Keeper").await;
    let bot_id = bot.id.to_string();

    let request_id = CommandId::generate();
    let create = BotTaskCreate {
        title: "Ship the report".into(),
        description: "Write the final report".into(),
        acceptance: vec![BotTaskAcceptance {
            id: "manual-1".into(),
            description: "The owner has read the report".into(),
            check: Some(BotTaskCheck::Manual {
                description: "owner review".into(),
            }),
        }],
        workspace: None,
        session_id: None,
    };
    let first = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(request_id.clone()),
                create: create.clone(),
            },
        )
        .await,
    );
    let replay = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(request_id.clone()),
                create: create.clone(),
            },
        )
        .await,
    );
    assert_eq!(first.id, replay.id);
    assert_eq!(first.version, 1);
    assert_eq!(first.state, BotTaskState::Planned);

    let mut changed = create.clone();
    changed.title = "Different title".into();
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(request_id.clone()),
                create: changed,
            },
        )
        .await,
    );
    assert_eq!(code, "conflict", "{message}");
    let tasks = match ask_bots(
        &h.client,
        BotRequest::TaskList {
            bot_ref: bot_id.clone(),
            include_closed: true,
        },
    )
    .await
    {
        BotResponse::Tasks { tasks } => tasks,
        other => panic!("expected Tasks, got {other:?}"),
    };
    assert_eq!(tasks.len(), 1);
    for (query, expected) in [("FINAL report", 1), ("ship", 1), ("%", 0)] {
        let result = ask_bots(
            &h.client,
            BotRequest::TaskSearch {
                query: query.into(),
            },
        )
        .await;
        let BotResponse::TaskSearch { tasks } = result else {
            panic!("expected search results, got {result:?}");
        };
        assert_eq!(tasks.len(), expected);
        if let Some(hit) = tasks.first() {
            assert_eq!(hit.id, first.id);
            assert_eq!(hit.workspace, first.workspace);
            assert_eq!(hit.bot_id, first.bot_id);
        }
    }

    let updated = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 1,
                update: BotTaskUpdate {
                    description: Some("Write and verify the final report".into()),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(updated.version, 2);
    assert_eq!(updated.description, "Write and verify the final report");
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 1,
                update: BotTaskUpdate {
                    title: Some("stale writer".into()),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "conflict", "{message}");
    assert!(message.contains("current 2"), "{message}");

    let (code, _) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskSetState {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 2,
                state: BotTaskState::Working,
                reason: None,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "invalid");
    let (code, _) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskSetState {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 2,
                state: BotTaskState::Done,
                reason: None,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "invalid");
    let (code, _) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 2,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked");

    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 2,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(started.state, BotTaskState::Working);
    assert_eq!(started.version, 3);
    assert!(started.started_at.is_some());

    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 3,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("acceptance"), "{message}");
    let done = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: 3,
                evidence: Vec::new(),
                user_acceptance: true,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(done.state, BotTaskState::Done);
    let completion = done.completion.expect("completion record");
    assert!(completion.user_acceptance);
    assert!(completion.checks.iter().all(|check| check.passed));

    let reopened = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskReopen {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: done.version,
                reason: Some("new requirement".into()),
            },
        )
        .await,
    );
    assert_eq!(reopened.state, BotTaskState::Planned);
    assert!(reopened.completed_at.is_none());
    let cancelled = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCancel {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: reopened.version,
                reason: Some("not needed".into()),
            },
        )
        .await,
    );
    assert_eq!(cancelled.state, BotTaskState::Cancelled);
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskReopen {
                bot_ref: bot_id.clone(),
                task_id: first.id.clone(),
                expected_version: cancelled.version,
                reason: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
}

#[tokio::test]
async fn model_delegates_worker_and_host_verifies_delivery_before_done() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "worker-write",
            "write",
            serde_json::json!({"path": "deliverable.txt", "content": "worker-output\n"}),
        ),
        goal_complete_response("deliverable written"),
        text_response("Worker wrote deliverable.txt and verified it."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_server(main_server, &worker_server).await;
    let bot = create_bot(&h, "Delegator").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(
        &h,
        &bot_id,
        "Worker deliverable",
        "A Worker must write a file",
        vec![],
    )
    .await;
    h.main_server
        .push(tool_call_response(
            "main-delegate",
            "worker_create",
            serde_json::json!({
                "task_id": task.id.to_string(),
                "title": "Produce deliverable",
                "brief": "Write deliverable.txt with worker-output and declare complete.",
                "model": "mockw/m2"
            }),
        ))
        .await;
    h.main_server
        .push(text_response(
            "Worker delegated; waiting for the host event.",
        ))
        .await;
    h.main_server
        .push(text_response("Reviewed worker result."))
        .await;
    submit_main_turn(
        &h.client,
        &chat,
        "Create a Worker for the deliverable task.",
    )
    .await;
    // The model-initiated tool call created a real task/Worker association.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let (task_id, worker_id) = loop {
        let task = task_get(&h, &bot_id, &task.id).await;
        if let Some(worker) = task.workers.first() {
            break (task.id.clone(), worker.id.clone());
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "worker never appeared: {task:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(task_id, task.id);
    let worker = wait_worker_state(&h, &bot_id, &worker_id, BotWorkerState::Completed).await;
    assert_eq!(worker.created_by, format!("bot:{bot_id}"));
    assert_eq!(worker.attempt, 1);
    let session = worker.session_id.clone().expect("worker session");
    assert_ne!(session, chat, "Worker owns an independent root session");
    let result = worker.result.as_ref().expect("durable result");
    assert_eq!(result.state, BotWorkerState::Completed);
    assert_eq!(result.outcome, "completed");
    assert!(
        result
            .summary
            .as_deref()
            .is_some_and(|summary| summary.contains("Worker wrote deliverable.txt")),
        "result summary carries the Worker's final answer: {result:?}"
    );
    assert!(
        result.head_commit.is_none(),
        "non-git workspace has no commit"
    );
    let workspace_path = PathBuf::from(&worker.workspace.path);
    assert_ne!(workspace_path, h.workspace_path);
    let deliverable = workspace_path.join("deliverable.txt");
    assert_eq!(
        std::fs::read_to_string(&deliverable).unwrap(),
        "worker-output\n"
    );
    assert!(
        worker
            .result
            .as_ref()
            .unwrap()
            .modified_files
            .contains(&"deliverable.txt".to_owned())
    );

    // Task became Waiting after all Workers settled; it was never auto-Done.
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    assert!(waiting.completed_at.is_none());

    // Host wake delivered a structured internal event and the main Bot replied.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&chat).await.expect("main snapshot");
        let joined: String = snapshot
            .messages
            .iter()
            .map(|message| message.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("[BOT INTERNAL EVENT]") && joined.contains("Reviewed worker result.") {
            assert!(joined.contains("[bot-event:"));
            assert!(joined.contains(worker_id.as_str()));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "main Bot was not woken by the Worker event: {joined}"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    // The main Bot must have received the structured event as a runtime notice,
    // not as the user's own instruction.
    let snapshot = h.client.snapshot(&chat).await.unwrap();
    assert!(
        snapshot
            .messages
            .iter()
            .any(|message| message.text.contains("[BOT INTERNAL EVENT]")),
        "wake message present"
    );
    // One delivered event produces one wake turn, never a repeated loop.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        h.main_server.request_count(),
        3,
        "no duplicate wake turn or model poll"
    );

    // The model cannot complete without host-verifiable evidence; a file
    // reference outside the Worker workspace or to a missing path is refused.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    let (code, _) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![BotTaskEvidence::File {
                    worker_id: worker_id.clone(),
                    path: "../escape.txt".into(),
                }],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "invalid");
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![BotTaskEvidence::File {
                    worker_id: worker_id.clone(),
                    path: "missing.txt".into(),
                }],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");

    // Real verified evidence closes the task.
    let done = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![
                    BotTaskEvidence::Worker {
                        worker_id: worker_id.clone(),
                    },
                    BotTaskEvidence::File {
                        worker_id: worker_id.clone(),
                        path: "deliverable.txt".into(),
                    },
                ],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(done.state, BotTaskState::Done);
    let completion = done.completion.expect("completion");
    assert_eq!(completion.evidence.len(), 2);
    assert!(completion.evidence.iter().all(|item| item.verified));
    let file = completion
        .evidence
        .iter()
        .find(|item| item.kind == "file")
        .unwrap();
    assert_eq!(file.size_bytes, Some(14));
    assert!(file.sha256.as_ref().is_some_and(|sha| sha.len() == 64));
}

/// Harness variant with an extra scripted Worker provider using model ref
/// `mockw/m2`.
async fn harness_with_server(main_server: MockServer, worker_server: &MockServer) -> Harness {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-work-key");
    }
    write_home(home.path());
    let main_model = write_provider_model(home.path(), "mock", "m", &main_server.base_url());
    write_provider_model(home.path(), "mockw", "m2", &worker_server.base_url());
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        main_model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    Harness {
        workspace_path: workspace.path().to_path_buf(),
        _home: home,
        _workspace: workspace,
        app,
        client,
        main_model,
        main_server,
    }
}

fn gated_tool_response(
    id: &str,
    name: &str,
    arguments: serde_json::Value,
    release: Arc<tokio::sync::Notify>,
) -> MockResponse {
    let opening = serde_json::json!({"choices": [{"delta": {"content": "working"}}]}).to_string();
    let call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::GatedSse {
        first: format!("data: {opening}\n\n"),
        tail: format!("data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
        release,
    }
}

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

async fn harness_with_workspace(
    workspace: tempfile::TempDir,
    main_server: MockServer,
    extra_models: Vec<(&str, &str, &MockServer)>,
) -> Harness {
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-work-key");
    }
    write_home(home.path());
    let main_model = write_provider_model(home.path(), "mock", "m", &main_server.base_url());
    for (provider, model_id, server) in &extra_models {
        write_provider_model(home.path(), provider, model_id, &server.base_url());
    }
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        main_model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    Harness {
        workspace_path: workspace.path().to_path_buf(),
        _home: home,
        _workspace: workspace,
        app,
        client,
        main_model,
        main_server,
    }
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

async fn create_worker_via_request(
    h: &Harness,
    bot_id: &str,
    task_id: &BotTaskId,
    title: &str,
    brief: &str,
    request_id: Option<CommandId>,
    model: Option<ModelRef>,
    workspace: BotWorkerWorkspaceRequest,
    read_only: bool,
) -> BotResponse {
    ask_bots(
        &h.client,
        BotRequest::WorkerCreate {
            bot_ref: bot_id.to_owned(),
            request_id,
            create: BotWorkerCreate {
                task_id: task_id.clone(),
                title: title.into(),
                brief: brief.into(),
                workspace,
                model,
                read_only,
                timeout_secs: None,
                required_tools: Vec::new(),
            },
        },
    )
    .await
}

#[tokio::test]
async fn concurrent_workers_are_isolated_in_worktrees_and_cleanup_is_safe() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::write(repo_dir.path().join("README.md"), "base\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let base_head = git_out(repo_dir.path(), &["rev-parse", "HEAD"]);
    let release_a = Arc::new(tokio::sync::Notify::new());
    let release_b = Arc::new(tokio::sync::Notify::new());
    let server_a = MockServer::start(vec![
        gated_tool_response(
            "wa-write",
            "write",
            serde_json::json!({"path": "a.txt", "content": "alpha\n"}),
            release_a.clone(),
        ),
        goal_complete_response("wrote a.txt"),
        text_response("Wrote a.txt."),
    ])
    .await;
    let server_b = MockServer::start(vec![
        gated_tool_response(
            "wb-write",
            "write",
            serde_json::json!({"path": "b.txt", "content": "beta\n"}),
            release_b.clone(),
        ),
        goal_complete_response("wrote b.txt"),
        text_response("Wrote b.txt."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        repo_dir,
        main_server,
        vec![("mocka", "ma", &server_a), ("mockb", "mb", &server_b)],
    )
    .await;
    let model_a = h.main_model.clone();
    let _ = model_a;
    let bot = create_bot(&h, "Coding Lead").await;
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Parallel edits",
        "Two workers edit independently",
        vec![],
    )
    .await;
    let model_a = ModelRef::parse("mocka/ma").unwrap();
    let model_b = ModelRef::parse("mockb/mb").unwrap();
    let worker_a = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write alpha",
            "Write a.txt with alpha and declare complete.",
            Some(CommandId::generate()),
            Some(model_a),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let worker_b = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write beta",
            "Write b.txt with beta and declare complete.",
            Some(CommandId::generate()),
            Some(model_b),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(
        worker_a.workspace.kind,
        leveler_client_protocol::bot_work::BotWorkerWorkspaceKind::Worktree
    );
    assert_eq!(
        worker_b.workspace.kind,
        leveler_client_protocol::bot_work::BotWorkerWorkspaceKind::Worktree
    );
    assert_ne!(worker_a.id, worker_b.id);
    assert_ne!(worker_a.session_id, worker_b.session_id);
    assert_ne!(worker_a.workspace.path, worker_b.workspace.path);
    assert_ne!(worker_a.workspace.branch, worker_b.workspace.branch);
    assert_eq!(
        worker_a.workspace.base_commit.as_deref(),
        Some(base_head.as_str())
    );
    assert_eq!(
        worker_b.workspace.base_commit.as_deref(),
        Some(base_head.as_str())
    );
    assert!(Path::new(&worker_a.workspace.path).join(".git").exists());
    assert!(Path::new(&worker_b.workspace.path).join(".git").exists());

    // Both Workers hold live Runtime turns at the same time: real overlap.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while server_a.request_count() == 0 || server_b.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "both provider requests never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let live_a = worker_get(&h, &bot_id, &worker_a.id).await;
    let live_b = worker_get(&h, &bot_id, &worker_b.id).await;
    assert_eq!(live_a.state, BotWorkerState::Running, "{live_a:?}");
    assert_eq!(live_b.state, BotWorkerState::Running, "{live_b:?}");
    assert_eq!(
        live_a.runtime_state,
        leveler_client_protocol::bot::BotRuntimeState::Running
    );
    assert_eq!(
        live_b.runtime_state,
        leveler_client_protocol::bot::BotRuntimeState::Running
    );

    release_a.notify_waiters();
    release_b.notify_waiters();
    let done_a = wait_worker_state(&h, &bot_id, &worker_a.id, BotWorkerState::Completed).await;
    let done_b = wait_worker_state(&h, &bot_id, &worker_b.id, BotWorkerState::Completed).await;
    let path_a = PathBuf::from(&done_a.workspace.path);
    let path_b = PathBuf::from(&done_b.workspace.path);
    assert_eq!(
        std::fs::read_to_string(path_a.join("a.txt")).unwrap(),
        "alpha\n"
    );
    assert!(!path_a.join("b.txt").exists());
    assert_eq!(
        std::fs::read_to_string(path_b.join("b.txt")).unwrap(),
        "beta\n"
    );
    assert!(!path_b.join("a.txt").exists());
    assert!(
        done_a
            .result
            .as_ref()
            .unwrap()
            .modified_files
            .contains(&"a.txt".to_owned())
    );
    assert!(
        done_b
            .result
            .as_ref()
            .unwrap()
            .modified_files
            .contains(&"b.txt".to_owned())
    );

    // Main checkout untouched: no auto-merge, no new commits, clean tree.
    assert_eq!(
        git_out(&h.workspace_path, &["rev-parse", "HEAD"]),
        base_head
    );
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("README.md")).unwrap(),
        "base\n"
    );
    assert!(!h.workspace_path.join("a.txt").exists());
    assert!(!h.workspace_path.join("b.txt").exists());
    assert!(git_out(&h.workspace_path, &["status", "--porcelain"]).is_empty());

    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    // Update the task with structured checks for both Worker deliverables.
    let checks = vec![
        BotTaskAcceptance {
            id: "a-file".into(),
            description: "a.txt exists".into(),
            check: Some(BotTaskCheck::DeliverableFile {
                worker_id: Some(worker_a.id.clone()),
                path: "a.txt".into(),
                min_bytes: 1,
            }),
        },
        BotTaskAcceptance {
            id: "b-file".into(),
            description: "b.txt exists".into(),
            check: Some(BotTaskCheck::DeliverableFile {
                worker_id: Some(worker_b.id.clone()),
                path: "b.txt".into(),
                min_bytes: 1,
            }),
        },
    ];
    let updated = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                update: BotTaskUpdate {
                    acceptance: Some(checks),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    let done_task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: updated.version,
                evidence: vec![
                    BotTaskEvidence::File {
                        worker_id: worker_a.id.clone(),
                        path: "a.txt".into(),
                    },
                    BotTaskEvidence::File {
                        worker_id: worker_b.id.clone(),
                        path: "b.txt".into(),
                    },
                ],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(done_task.state, BotTaskState::Done);
    assert!(
        done_task
            .completion
            .unwrap()
            .checks
            .iter()
            .all(|check| check.passed)
    );

    // Cleanup refuses uncommitted work by default, retains the other Worker,
    // and removes the worktree + branch only with the explicit discard flag.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::WorkerCleanup {
                bot_ref: bot_id.clone(),
                worker_id: worker_a.id.clone(),
                discard_changes: false,
                expected_version: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("uncommitted"), "{message}");
    assert!(path_a.exists(), "default cleanup must retain the worktree");
    let cleaned = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerCleanup {
                bot_ref: bot_id.clone(),
                worker_id: worker_a.id.clone(),
                discard_changes: true,
                expected_version: None,
            },
        )
        .await,
    );
    assert_eq!(cleaned.workspace.state, "released");
    assert!(!path_a.exists(), "discarded worktree removed");
    assert!(cleaned.workspace.released_at.is_some());
    let branch_a = worker_a.workspace.branch.clone().unwrap();
    assert!(!git_ok(
        &h.workspace_path,
        &["rev-parse", "--verify", &branch_a]
    ));
    assert!(
        path_b.join("b.txt").exists(),
        "unrelated Worker worktree retained"
    );
    assert_eq!(
        git_out(&h.workspace_path, &["rev-parse", "HEAD"]),
        base_head
    );
    assert!(git_out(&h.workspace_path, &["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn worker_create_is_idempotent_and_cancel_dismiss_close_truthfully() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server =
        MockServer::start(vec![gated_plain_response("working text", release.clone())]).await;
    let main_server = MockServer::start(vec![]).await;
    let workspace = tempfile::tempdir().unwrap();
    let h = harness_with_workspace(
        workspace,
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Canceller").await;
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Cancel work",
        "worker will be cancelled",
        vec![],
    )
    .await;
    let request_id = CommandId::generate();
    let first = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Long worker",
            "Wait forever.",
            Some(request_id.clone()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "worker request never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Same request identity + same payload returns the same Worker; no second
    // session and no second provider request.
    let replay = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Long worker",
            "Wait forever.",
            Some(request_id.clone()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(replay.id, first.id);
    assert_eq!(worker_server.request_count(), 1);
    let workers = match ask_bots(
        &h.client,
        BotRequest::WorkerList {
            bot_ref: bot_id.clone(),
            task_id: Some(task.id.clone()),
            include_closed: true,
        },
    )
    .await
    {
        BotResponse::Workers { workers } => workers,
        other => panic!("expected Workers, got {other:?}"),
    };
    assert_eq!(workers.len(), 1);
    // Same id + different payload conflicts.
    let (code, message) = expect_error(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Other title",
            "Wait forever.",
            Some(request_id.clone()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(code, "conflict", "{message}");

    let cancel_id = CommandId::generate();
    let cancel = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerCancel {
                bot_ref: bot_id.clone(),
                worker_id: first.id.clone(),
                request_id: Some(cancel_id.clone()),
            },
        )
        .await,
    );
    assert!(cancel.cancel_requested);
    let cancelled = wait_worker_state(&h, &bot_id, &first.id, BotWorkerState::Cancelled).await;
    assert!(cancelled.cancel_requested);
    let cancelled_result = cancelled.result.as_ref().unwrap();
    assert_eq!(cancelled_result.state, BotWorkerState::Cancelled);
    assert_eq!(cancelled_result.stop.as_deref(), Some("cancelled"));
    assert_eq!(
        worker_server.request_count(),
        1,
        "cancel does not replay the turn"
    );
    // Replaying the same cancel command returns the settled record.
    let replay_cancel = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerCancel {
                bot_ref: bot_id.clone(),
                worker_id: first.id.clone(),
                request_id: Some(cancel_id.clone()),
            },
        )
        .await,
    );
    assert_eq!(replay_cancel.state, BotWorkerState::Cancelled);
    release.notify_waiters();
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    // A cancelled Worker blocks completion until explicitly dismissed.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: Vec::new(),
                user_acceptance: true,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("dismissed"), "{message}");
    let dismissed = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerDismiss {
                bot_ref: bot_id.clone(),
                worker_id: first.id.clone(),
                reason: "cancelled by user; no longer required".into(),
                expected_version: None,
            },
        )
        .await,
    );
    assert!(dismissed.dismissed);
    let done = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: Vec::new(),
                user_acceptance: true,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(done.state, BotTaskState::Done);
    assert!(done.completion.unwrap().user_acceptance);

    // Task cancel with an active Worker: stays Cancelling until the Runtime
    // terminal settles, then becomes Cancelled (never claims immediate stop).
    let release2 = Arc::new(tokio::sync::Notify::new());
    let server2 = MockServer::start(vec![gated_plain_response("hold", release2.clone())]).await;
    let h2 = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        MockServer::start(vec![]).await,
        vec![("mockw", "m2", &server2)],
    )
    .await;
    let bot2 = create_bot(&h2, "Task Canceller").await;
    let bot2_id = bot2.id.to_string();
    let task2 = create_task(&h2, &bot2_id, "Cancel active", "active worker", vec![]).await;
    let w2 = expect_worker(
        create_worker_via_request(
            &h2,
            &bot2_id,
            &task2.id,
            "Active worker",
            "Hold.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while server2.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let fresh = task_get(&h2, &bot2_id, &task2.id).await;
    let cancelling = expect_task(
        ask_bots(
            &h2.client,
            BotRequest::TaskCancel {
                bot_ref: bot2_id.clone(),
                task_id: task2.id.clone(),
                expected_version: fresh.version,
                reason: Some("stop".into()),
            },
        )
        .await,
    );
    assert!(
        matches!(
            cancelling.state,
            BotTaskState::Cancelling | BotTaskState::Cancelled
        ),
        "{cancelling:?}"
    );
    assert!(cancelling.cancel_requested);
    let final_task = wait_task_state(&h2, &bot2_id, &task2.id, BotTaskState::Cancelled).await;
    assert!(final_task.completed_at.is_some());
    let final_worker = wait_worker_state(&h2, &bot2_id, &w2.id, BotWorkerState::Cancelled).await;
    assert!(final_worker.cancel_requested);
    assert!(
        final_worker
            .cancel_reason
            .as_deref()
            .unwrap_or("")
            .contains("stop")
            || final_worker.result.is_some()
    );
    release2.notify_waiters();
}

#[tokio::test]
async fn worker_continue_reuses_the_session_and_is_idempotent() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "w1",
            "write",
            serde_json::json!({"path": "one.txt", "content": "1\n"}),
        ),
        goal_complete_response("first done"),
        text_response("Wrote one.txt."),
        tool_call_response(
            "w2",
            "write",
            serde_json::json!({"path": "two.txt", "content": "2\n"}),
        ),
        goal_complete_response("second done"),
        text_response("Wrote two.txt."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Continuator").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Iterative work", "two attempts", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Iterative",
            "Write one.txt then declare complete.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let session = done.session_id.clone().unwrap();
    let workspace = PathBuf::from(&done.workspace.path);
    assert!(workspace.join("one.txt").exists());
    assert_eq!(done.attempt, 1);
    assert_eq!(worker_server.request_count(), 3);

    let continue_id = CommandId::generate();
    let resume = |id, text: &str| BotRequest::WorkerContinue {
        bot_ref: bot_id.clone(),
        worker_id: worker.id.clone(),
        request_id: Some(id),
        content: text.into(),
    };
    let next = "Now write two.txt and declare complete.";
    // Force a failure between attempt creation and the Worker transition.
    // The two writes must be atomic even under a rejected transition.
    let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_worker_resume BEFORE UPDATE OF attempt ON bot_workers
         WHEN OLD.attempt = 1 AND NEW.attempt = 2 BEGIN
             SELECT RAISE(ABORT, 'fixture transition rejected');
         END;",
    )
    .unwrap();
    expect_error(ask_bots(&h.client, resume(continue_id.clone(), next)).await);
    db.execute_batch("DROP TRIGGER reject_worker_resume;")
        .unwrap();
    let orphan_count: i64 = db
        .query_row(
            "SELECT count(*) FROM bot_worker_attempts WHERE worker_id=?1 AND attempt=2",
            [worker.id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(orphan_count, 0, "failed transition left a prepared attempt");
    assert_eq!(worker_server.request_count(), 3);

    // Earlier builds could persist this row without advancing the parent.
    // Only its original command may resume the exact instruction.
    let attempt_id = format!("{}-a2", worker.id);
    db.execute(
        "INSERT INTO bot_worker_attempts(attempt_id,worker_id,attempt,request_id,state,
             baseline_message_count,instruction,command_request_id)
         VALUES(?1,?2,2,?3,'prepared',0,?4,?5)",
        rusqlite::params![
            attempt_id,
            worker.id.as_str(),
            format!("bot-worker-submit-{attempt_id}"),
            next,
            continue_id.as_str()
        ],
    )
    .unwrap();
    for instruction in [next, "Different instruction."] {
        let (code, _) =
            expect_error(ask_bots(&h.client, resume(CommandId::generate(), instruction)).await);
        assert_eq!(code, "conflict");
        assert_eq!(worker_server.request_count(), 3);
    }
    drop(db);
    let response = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerContinue {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                request_id: Some(continue_id.clone()),
                content: "Now write two.txt and declare complete.".into(),
            },
        )
        .await,
    );
    assert_eq!(
        response.session_id.as_ref(),
        Some(&session),
        "continue reuses the same root session"
    );
    let second = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(second.session_id.as_ref(), Some(&session));
    assert_eq!(second.attempt, 2);
    assert_eq!(second.result.as_ref().unwrap().attempt, 2);
    assert!(workspace.join("two.txt").exists());
    assert_eq!(worker_server.request_count(), 6);
    // A scripted provider can emit unadvertised tools. Check the actual
    // opening request of each attempt, not just the resulting file.
    let bodies = worker_server.request_bodies().await;
    for (attempt, body) in [(1, &bodies[0]), (2, &bodies[3])] {
        let request: serde_json::Value = serde_json::from_str(body).unwrap();
        let names = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect::<Vec<_>>();
        for required in ["declare_scope", "update_goal"] {
            assert!(
                names.contains(&required),
                "attempt {attempt} missing {required}: {names:?}"
            );
        }
        assert!(!names.contains(&"worker_create"));
        assert!(!names.contains(&"task_manage"));
        assert!(!names.contains(&"worker_control"));
    }
    let verification = second
        .result
        .as_ref()
        .unwrap()
        .verification
        .as_ref()
        .unwrap();
    assert_ne!(verification["status"], "verified", "{verification}");
    // Same request identity replays without a third attempt.
    let replay = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerContinue {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                request_id: Some(continue_id.clone()),
                content: "Now write two.txt and declare complete.".into(),
            },
        )
        .await,
    );
    assert_eq!(replay.attempt, 2);
    assert_eq!(worker_server.request_count(), 6);
    // A receipt alone is not proof that this command has no Worker
    // attempt. Exercise a Fresh claim after an attempt is already durable.
    let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
    assert_eq!(
        db.execute(
            "DELETE FROM bot_commands WHERE request_id=?1",
            [continue_id.as_str()],
        )
        .unwrap(),
        1
    );
    let (code, _) = expect_error(
        ask_bots(
            &h.client,
            resume(continue_id.clone(), "Changed after receipt loss."),
        )
        .await,
    );
    assert_eq!(code, "conflict");
    assert_eq!(worker_server.request_count(), 6);
    let replay = expect_worker(ask_bots(&h.client, resume(continue_id.clone(), next)).await);
    assert_eq!(replay.attempt, 2, "the attempt already owns this command");
    assert_eq!(worker_server.request_count(), 6);
    // Same request identity + different content conflicts.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::WorkerContinue {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                request_id: Some(continue_id.clone()),
                content: "different instruction".into(),
            },
        )
        .await,
    );
    assert_eq!(code, "conflict", "{message}");
    assert_eq!(worker_server.request_count(), 6);

    // A declaration can outlive its submitter. Even a matching attempt
    // header cannot authorize a different pending objective.
    let sessions = rusqlite::Connection::open(h._home.path().join("state/sessions.db")).unwrap();
    let pending = format!("[worker-attempt:{}-a3]\nAnother objective.", worker.id);
    assert_eq!(
        sessions
            .execute(
                "UPDATE sessions SET collaboration='goal', pending_goal=?1 WHERE id=?2",
                rusqlite::params![pending, session.as_str()],
            )
            .unwrap(),
        1
    );
    expect_worker(ask_bots(&h.client, resume(CommandId::generate(), "New task.")).await);
    let refused = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Failed).await;
    assert_eq!(refused.attempt, 3);
    let result = refused.result.unwrap();
    assert_eq!(result.outcome, "rejected");
    assert!(result.error.unwrap().contains("pending declaration"));
    assert!(result.verification.is_none());
    assert_eq!(worker_server.request_count(), 6);
    let preserved: String = sessions
        .query_row(
            "SELECT pending_goal FROM sessions WHERE id=?1",
            [session.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(preserved, pending);
}

#[tokio::test]
async fn read_only_worker_cannot_write_or_create_workers_and_fake_done_is_blocked() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "ro-write",
            "write",
            serde_json::json!({"path": "blocked.txt", "content": "should not exist\n"}),
        ),
        goal_complete_response("nothing written"),
        text_response("No file was written."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Read Only Supervisor").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Review only", "read only worker", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Read-only reviewer",
            "Try to write blocked.txt then declare complete.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            true,
        )
        .await,
    );
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let workspace = PathBuf::from(&completed.workspace.path);
    assert!(
        !workspace.join("blocked.txt").exists(),
        "a read-only Worker must not create files through a write call"
    );
    let bodies = worker_server.request_bodies().await;
    assert!(!bodies.is_empty());
    let first = &bodies[0];
    assert!(
        !first.contains("\"name\":\"write\"") && !first.contains("\"name\": \"write\""),
        "read-only Worker surface must omit write: {}",
        &first[..first.len().min(400)]
    );
    assert!(
        !first.contains("\"name\":\"worker_create\""),
        "Worker must not be offered worker_create"
    );
    assert!(
        !first.contains("\"name\":\"task_manage\""),
        "Worker must not be offered task_manage"
    );
    assert!(first.contains("\"read\""), "read remains available");
    // The session identity names the owning Bot and the Worker association.
    let snapshot = h
        .client
        .snapshot(&completed.session_id.clone().unwrap())
        .await
        .unwrap();
    let identity = snapshot.identity.expect("worker session identity");
    assert_eq!(identity.kind, "bot");
    assert_eq!(identity.id, bot_id);
    assert_eq!(identity.worker_id.as_deref(), Some(worker.id.as_str()));

    // False completion negative controls: Worker Completed alone, a misspelled
    // deliverable, and a missing file are all refused; the task stays Waiting.
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    for evidence in [
        vec![BotTaskEvidence::Worker {
            worker_id: worker.id.clone(),
        }],
        vec![BotTaskEvidence::File {
            worker_id: worker.id.clone(),
            path: "blocked.txt".into(),
        }],
        Vec::new(),
    ] {
        let (code, message) = expect_error(
            ask_bots(
                &h.client,
                BotRequest::TaskComplete {
                    bot_ref: bot_id.clone(),
                    task_id: task.id.clone(),
                    expected_version: waiting.version,
                    evidence,
                    user_acceptance: false,
                    session_id: None,
                },
            )
            .await,
        );
        assert_eq!(code, "blocked", "{message}");
    }
    let still = task_get(&h, &bot_id, &task.id).await;
    assert_eq!(still.state, BotTaskState::Waiting);
    assert!(still.completed_at.is_none());
}

#[tokio::test]
async fn group_conversation_read_keeps_the_selected_timeline_and_does_not_create_members() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let a = create_bot(&h, "A").await.id;
    let b = create_bot(&h, "B").await.id;
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Separate conversations".into(),
            members: vec![a.clone(), b.clone()],
        },
    )
    .await
    else {
        panic!("create failed")
    };
    let mut expected = Vec::new();
    for _ in 0..2 {
        let BotResponse::Group { group: opened } = ask_bots(
            &h.client,
            BotRequest::GroupOpen {
                group_id: group.id.clone(),
                member: a.clone(),
                conversation_id: None,
                placement: None,
                new_conversation: true,
            },
        )
        .await
        else {
            panic!("open failed")
        };
        expected.push((
            opened.conversations[0].id.clone(),
            opened.sessions[&a].clone(),
        ));
    }
    assert_ne!(expected[0], expected[1]);
    for (id, session) in expected {
        let BotResponse::Group { group: read } = ask_bots(
            &h.client,
            BotRequest::GroupConversationGet {
                group_id: group.id.clone(),
                conversation_id: id.clone(),
            },
        )
        .await
        else {
            panic!("read failed")
        };
        assert_eq!(read.conversations[0].id, id);
        assert_eq!(read.sessions[&a], session);
        assert!(!read.sessions.contains_key(&b));
        assert_eq!(read.conversations.len(), 2);
    }
    expect_error(
        ask_bots(
            &h.client,
            BotRequest::GroupConversationGet {
                group_id: group.id,
                conversation_id: "missing".into(),
            },
        )
        .await,
    );
}

#[tokio::test]
async fn worker_wakes_stay_in_the_origin_group_and_skip_retired_memberships() {
    let _guard = ENV_LOCK.lock().await;
    let releases: Vec<_> = (0..4)
        .map(|_| Arc::new(tokio::sync::Notify::new()))
        .collect();
    let mut replies: Vec<_> = releases
        .iter()
        .map(|gate| {
            gated_tool_response(
                "goal",
                "update_goal",
                serde_json::json!({"status":"complete", "summary":"Group report"}),
                gate.clone(),
            )
        })
        .collect();
    replies.extend((0..4).map(|_| text_response("Ready.")));
    let workers = MockServer::start(replies).await;
    let main =
        MockServer::start(vec![text_response("Reviewed."), text_response("Reviewed.")]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main,
        vec![("mockw", "m2", &workers)],
    )
    .await;
    let bot = create_bot(&h, "Reporter").await.id;
    let peer = create_bot(&h, "Analyst").await.id;
    let other = create_bot(&h, "Reviewer").await.id;
    let home = open_chat(&h, bot.as_str()).await;
    let mut tasks = Vec::new();
    for name in ["Team A", "Team B", "Removed", "Dissolved"] {
        let BotResponse::Group { group } = ask_bots(
            &h.client,
            BotRequest::GroupCreate {
                request_id: CommandId::generate(),
                name: name.into(),
                members: vec![bot.clone(), peer.clone()],
            },
        )
        .await
        else {
            panic!("could not create group")
        };
        let BotResponse::Group { group } = ask_bots(
            &h.client,
            BotRequest::GroupOpen {
                group_id: group.id,
                member: bot.clone(),
                conversation_id: None,
                placement: None,
                new_conversation: false,
            },
        )
        .await
        else {
            panic!("could not open group")
        };
        let session = group.sessions[&bot].clone();
        let task = expect_task(
            ask_bots(
                &h.client,
                BotRequest::TaskCreate {
                    bot_ref: bot.to_string(),
                    request_id: Some(CommandId::generate()),
                    create: BotTaskCreate {
                        title: name.into(),
                        description: "Report status.".into(),
                        acceptance: vec![],
                        workspace: None,
                        session_id: Some(session.clone()),
                    },
                },
            )
            .await,
        );
        let worker = expect_worker(
            create_worker_via_request(
                &h,
                bot.as_str(),
                &task.id,
                name,
                "Report status.",
                Some(CommandId::generate()),
                Some(ModelRef::parse("mockw/m2").unwrap()),
                BotWorkerWorkspaceRequest::Default,
                true,
            )
            .await,
        );
        tasks.push((group, session, worker.id));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while workers.request_count() < 4 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    // Accumulate one pending batch for four independent execution sessions.
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Pause {
                bot_ref: bot.to_string(),
                cancel_active: false,
            },
        )
        .await,
    );
    for gate in releases {
        gate.notify_one();
    }
    for (_, _, worker) in &tasks {
        wait_worker_state(&h, bot.as_str(), worker, BotWorkerState::Completed).await;
    }
    let removed = &tasks[2].0;
    assert!(matches!(
        ask_bots(
            &h.client,
            BotRequest::GroupUpdate {
                budget: None,
                group_id: removed.id.clone(),
                expected_version: removed.version,
                name: removed.name.clone(),
                members: vec![peer, other],
                mode: removed.mode,
                leader: None,
                roles: Default::default(),
                clear_budget: false,
            }
        )
        .await,
        BotResponse::Group { .. }
    ));
    let dissolved = &tasks[3].0;
    assert!(matches!(
        ask_bots(
            &h.client,
            BotRequest::GroupDissolve {
                group_id: dissolved.id.clone(),
                expected_version: dissolved.version
            }
        )
        .await,
        BotResponse::Group { .. }
    ));
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Resume {
                bot_ref: bot.to_string(),
            },
        )
        .await,
    );
    let db = rusqlite::Connection::open_with_flags(
        h._home.path().join("bots/bots.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let pending: usize = db
            .query_row(
                "SELECT COUNT(*) FROM bot_events WHERE state IN ('pending','delivering')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if pending == 0 && h.main_server.request_count() > 0 {
            assert!(
                h.client.snapshot(&home).await.unwrap().messages.is_empty(),
                "group wake leaked into private Home"
            );
        }
        if pending == 0 && h.main_server.request_count() >= 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "group wakes did not settle"
        );
        tokio::task::yield_now().await;
    }
    for (i, (team, session, id)) in tasks.iter().enumerate() {
        let state: String = db
            .query_row(
                "SELECT state FROM bot_events WHERE worker_id=?1",
                [id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, if i < 2 { "delivered" } else { "ignored" });
        if i < 2 {
            let messages = loop {
                let snapshot = h.client.snapshot(session).await.unwrap();
                if snapshot.task_terminal.is_some() {
                    break snapshot.messages;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "missing group terminal"
                );
                tokio::task::yield_now().await;
            };
            let wake = messages
                .iter()
                .find(|m| m.text.contains("[BOT INTERNAL EVENT]"))
                .unwrap();
            assert_eq!(
                wake.kind,
                Some(leveler_client_protocol::UiMessageKind::RuntimeNotice)
            );
            for (_, _, worker) in &tasks {
                assert_eq!(wake.text.contains(worker.as_str()), worker == id);
            }
            let BotResponse::Group { group } = ask_bots(
                &h.client,
                BotRequest::GroupGet {
                    group_id: team.id.clone(),
                },
            )
            .await
            else {
                panic!("active group unavailable")
            };
            assert!(
                group.messages.len() == 1 && group.messages.iter().all(|m| !m.from_user),
                "the internal wake was displayed as a group member's user input"
            );
        }
    }
    assert_eq!(h.main_server.request_count(), 2);
    // An identical marker typed by the user retains its user provenance.
    h.main_server.push(text_response("Received.")).await;
    let body = "[BOT INTERNAL EVENT] user quotation";
    submit_main_turn(&h.client, &tasks[0].1, body).await;
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupGet {
            group_id: tasks[0].0.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable")
    };
    assert!(group.messages.iter().any(|m| m.from_user && m.text == body));
}

#[tokio::test]
async fn pause_blocks_dispatch_and_wake_until_resume() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server = MockServer::start(vec![
        gated_tool_response(
            "pause-goal",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "no change"}),
            release.clone(),
        ),
        text_response("Worker finished while the Bot was paused."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Pausable").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(
        &h,
        &bot_id,
        "Paused work",
        "wake is delivered after resume",
        vec![],
    )
    .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Pausable worker",
            "Complete without touching files.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let paused = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Pause {
                bot_ref: bot_id.clone(),
                cancel_active: false,
            },
        )
        .await,
    );
    assert_eq!(
        paused.lifecycle,
        leveler_client_protocol::bot::BotLifecycle::Paused
    );
    // Paused Bot refuses new persistent work and new Worker creation.
    let (code, message) = expect_error(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Blocked worker",
            "Must not start.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("paused"), "{message}");
    // The already-running Worker continues and completes.
    release.notify_waiters();
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert!(completed.session_id.is_some());
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    assert_eq!(waiting.state, BotTaskState::Waiting);
    // No wake while paused: no provider call and no wake message.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        h.main_server.request_count(),
        0,
        "paused Bot must not be woken"
    );
    let snapshot = h.client.snapshot(&chat).await.unwrap();
    assert!(
        snapshot.messages.is_empty(),
        "no internal wake row while paused: {:?}",
        snapshot.messages
    );

    h.main_server
        .push(text_response("Woken after resume."))
        .await;
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Resume {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        let joined: String = snapshot
            .messages
            .iter()
            .map(|message| message.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("[BOT INTERNAL EVENT]") && joined.contains("Woken after resume.") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "pending event never delivered after resume"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        h.main_server.request_count(),
        1,
        "exactly one wake turn after resume"
    );
}

#[tokio::test]
async fn directory_keeps_explicit_automation_task_decisions_but_not_stale_waiters() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let owner = create_bot(&h, "Owner").await.id;
    let task = create_task(&h, owner.as_str(), "Decision", "Resolve it", vec![]).await;
    let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
    for (reason, expected) in [
        (
            "automation run waiting for a human approval or clarification",
            false,
        ),
        ("Choose which delivery to keep", true),
    ] {
        db.execute("UPDATE bot_tasks SET state='needs_user',origin_automation_id='rule',reason=?2 WHERE id=?1",
            rusqlite::params![task.id.as_str(), reason]).unwrap();
        let BotResponse::List { bots } = ask_bots(&h.client, BotRequest::List).await else {
            panic!("list")
        };
        let items = bots[0].attention.as_ref().unwrap();
        assert_eq!(items.len(), usize::from(expected), "{reason}");
        if expected {
            assert_eq!(items[0].kind, BotAttentionKind::Task);
            assert_eq!(items[0].task_id.as_deref(), Some(task.id.as_str()));
        }
    }
}

#[tokio::test]
async fn directory_projects_current_group_and_delegated_worker_once_while_paused() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let owner = create_bot(&h, "Owner").await.id;
    let member = create_bot(&h, "Reviewer").await.id;
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Team".into(),
            members: vec![owner.clone(), member.clone()],
        },
    )
    .await
    else {
        panic!("create group")
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            budget: None,
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(owner.clone()),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("set group leader")
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupOpen {
            group_id: group.id,
            member: owner.clone(),
            conversation_id: None,
            placement: None,
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("open group")
    };
    let session = &group.sessions[&owner];
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: owner.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Review".into(),
                    description: "Check delivery".into(),
                    workspace: None,
                    session_id: Some(session.clone()),
                    acceptance: vec![],
                },
            },
        )
        .await,
    );
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Pause {
                bot_ref: owner.to_string(),
                cancel_active: false,
            },
        )
        .await,
    );
    let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
    // Persist a stopped attempt, with no Runtime turn or wake. Listing it must
    // never retry the Worker or let a mirrored task double-count its owner.
    db.execute(
        "UPDATE bot_tasks SET state='waiting' WHERE id=?1",
        [task.id.as_str()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO bot_workers(id,bot_id,task_id,title,brief,session_request_id,
            workspace_kind,workspace_path,workspace_state,permission_mode,config_snapshot_json,
            state,version,attempt,created_by,created_at,updated_at)
            SELECT 'w',bot_id,id,'Check','Check','s','shared','','ready','assisted','{}',
                'interrupted',1,2,created_by,created_at,updated_at FROM bot_tasks WHERE id=?1",
        [task.id.as_str()],
    )
    .unwrap();
    db.execute("INSERT INTO bot_group_delegations(worker_id,group_id,source_session,recipient,group_version)
        VALUES ('w',?1,?2,?3,?4)",rusqlite::params![&group.id,session.as_str(),member.as_str(),group.version]).unwrap();
    let list = || async {
        let BotResponse::List { bots } = ask_bots(&h.client, BotRequest::List).await else {
            panic!("list")
        };
        assert!(
            bots.iter()
                .find(|b| b.id == member)
                .unwrap()
                .attention
                .as_ref()
                .unwrap()
                .is_empty()
        );
        bots.into_iter()
            .find(|b| b.id == owner)
            .unwrap()
            .attention
            .unwrap()
    };
    let rows = list().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, BotAttentionKind::Worker);
    assert_eq!(rows[0].group_id.as_ref(), Some(&group.id));
    assert_eq!(rows[0].task_id.as_deref(), Some(task.id.as_str()));
    assert_eq!(rows[0].worker_id.as_deref(), Some("w"));
    assert_eq!(rows[0].member_id.as_deref(), Some(member.as_str()));
    db.execute(
        "UPDATE bot_group_members SET position=-1 WHERE bot_id=?1",
        [member.as_str()],
    )
    .unwrap();
    let row = &list().await[0];
    assert!(row.member_id.is_none());
    db.execute("UPDATE bot_workers SET state='failed' WHERE id='w'", [])
        .unwrap();
    assert!(list().await.is_empty());
    db.execute("UPDATE bot_workers SET dismissed=1 WHERE id='w'", [])
        .unwrap();
    assert_eq!(list().await[0].kind, BotAttentionKind::Review);
    db.execute(
        "UPDATE bot_tasks SET state='done' WHERE id=?1",
        [task.id.as_str()],
    )
    .unwrap();
    assert!(list().await.is_empty());
    assert_eq!(h.main_server.request_count(), 0);
}

#[tokio::test]
async fn worker_approval_is_human_only_and_task_waits_for_the_human() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "wf-perm",
            "request_permissions",
            serde_json::json!({"action": "connect to the test endpoint", "network": true}),
        ),
        tool_call_response(
            "wf-goal",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "approval flow done"}),
        ),
        text_response("Worker completed after human approval."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Approval Orchestrator").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(
        &h,
        &bot_id,
        "Needs approval",
        "worker requests network",
        vec![],
    )
    .await;
    h.main_server
        .push(text_response("Worker is waiting for your approval."))
        .await;
    h.main_server
        .push(text_response("Worker finished after approval."))
        .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Approval worker",
            "Request network permission, then complete.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let waiting = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::WaitingUser).await;
    assert_eq!(waiting.pending_count, 1);
    let session = waiting.session_id.clone().unwrap();
    let task_waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::NeedsUser).await;
    assert_eq!(task_waiting.state, BotTaskState::NeedsUser);
    let view = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Get {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    let pending = view
        .pending
        .iter()
        .find(|item| {
            item.session_id == session
                && item.state == leveler_client_protocol::bot::BotInteractionState::Pending
        })
        .expect("pending interaction recorded for the Worker session");
    let BotResponse::List { bots } = ask_bots(&h.client, BotRequest::List).await else {
        panic!("list");
    };
    let bot = &bots[0];
    let items = bot.attention.as_ref().expect("local projection");
    assert_eq!(items.len(), 1, "the task mirrors one live Worker approval");
    let item = &items[0];
    assert_eq!(item.kind, BotAttentionKind::Approval);
    assert_eq!(item.session_id.as_ref(), Some(&session));
    assert_eq!(item.task_id.as_deref(), Some(task.id.as_str()));
    assert_eq!(item.worker_id.as_deref(), Some(worker.id.as_str()));
    assert_eq!(item.task_title.as_deref(), Some(task.title.as_str()));
    assert_eq!(item.worker_title.as_deref(), Some(worker.title.as_str()));
    assert!(item.group_id.is_none() && item.member_id.is_none());
    assert_eq!(
        pending.kind,
        leveler_client_protocol::bot::BotInteractionKind::Approval
    );
    // Main Bot was woken with the waiting event, but the task is not Done.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        let joined: String = snapshot
            .messages
            .iter()
            .map(|message| message.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("worker_waiting_user") && joined.contains("waiting for your approval") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "main Bot not woken for waiting Worker: {joined}"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    // Session-wide approval is refused for a Bot (human consent is per action).
    let widened = h
        .client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending.request_id.clone()),
            decision: leveler_client_protocol::ApprovalDecision::ApproveSession,
            session_id: session.clone(),
        })
        .await;
    assert!(
        widened.is_err(),
        "session-wide approval must be refused for a Bot"
    );
    assert_eq!(
        worker_get(&h, &bot_id, &worker.id).await.state,
        BotWorkerState::WaitingUser
    );
    // A trusted human approves once; the Runtime continues the same Worker turn.
    h.client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending.request_id.clone()),
            decision: leveler_client_protocol::ApprovalDecision::ApproveOnce,
            session_id: session.clone(),
        })
        .await
        .expect("human approval accepted");
    let done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(done.session_id.as_ref(), Some(&session));
    assert_eq!(done.attempt, 1);
    assert_eq!(done.state, BotWorkerState::Completed);
    wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    let view = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Get {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    assert!(
        view.pending
            .iter()
            .any(|item| item.request_id == pending.request_id
                && item.state == leveler_client_protocol::bot::BotInteractionState::Approved),
        "approved interaction recorded truthfully"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        let joined: String = snapshot
            .messages
            .iter()
            .map(|message| message.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("worker_terminal") && joined.contains("Worker finished after approval.")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "main Bot not woken after Worker completed"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

#[tokio::test]
async fn bot_task_cancel_respects_active_worker_takeover_but_user_can_cancel() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server =
        MockServer::start(vec![gated_plain_response("late", release.clone())]).await;
    let h = harness_with_server(MockServer::start(vec![]).await, &worker_server).await;
    let bot_id = create_bot(&h, "Task takeover").await.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(&h, &bot_id, "Review", "Check the report", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Review",
            "Inspect the report.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Running).await;
    let taken = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerTakeover {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                release: false,
                expected_version: None,
            },
        )
        .await,
    );
    assert_eq!(taken.controlled_by, "user:local");
    let before = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Working).await;
    h.main_server
        .push(tool_call_response(
            "cancel-task",
            "task_manage",
            serde_json::json!({"action":"cancel","task_id":task.id,"expected_version":before.version}),
        ))
        .await;
    h.main_server.push(text_response("Checked.")).await;
    submit_main_turn(&h.client, &chat, "Cancel the review.").await;
    let after = task_get(&h, &bot_id, &task.id).await;
    assert_eq!(after.version, before.version);
    assert!(!after.cancel_requested);
    let live = worker_get(&h, &bot_id, &worker.id).await;
    assert_eq!(live.state, BotWorkerState::Running);
    assert!(!live.cancel_requested);
    assert!(h.main_server.request_bodies().await[1].contains("under user control"));

    expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCancel {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: before.version,
                reason: None,
            },
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Cancelled).await;
    wait_task_state(&h, &bot_id, &task.id, BotTaskState::Cancelled).await;
    release.notify_waiters();
}

#[tokio::test]
async fn task_cancel_ignores_late_worker_events_and_never_auto_wakes() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server =
        MockServer::start(vec![gated_plain_response("late", release.clone())]).await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Late Events").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(&h, &bot_id, "Cancelled task", "late worker work", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Slow worker",
            "Hold then finish late.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let fresh = task_get(&h, &bot_id, &task.id).await;
    let cancelling = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCancel {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: fresh.version,
                reason: Some("user stopped the task".into()),
            },
        )
        .await,
    );
    assert!(cancelling.cancel_requested);
    wait_task_state(&h, &bot_id, &task.id, BotTaskState::Cancelled).await;
    wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Cancelled).await;
    release.notify_waiters();
    // Late events for a closed task never wake the main Bot or reopen the task.
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        h.main_server.request_count(),
        0,
        "cancelled task must not wake the Bot"
    );
    let snapshot = h.client.snapshot(&chat).await.unwrap();
    assert!(
        snapshot.messages.is_empty(),
        "no wake message for a closed task"
    );
    let final_task = task_get(&h, &bot_id, &task.id).await;
    assert_eq!(final_task.state, BotTaskState::Cancelled);
}

#[cfg(unix)]
#[tokio::test]
async fn worker_cannot_write_outside_its_workspace_and_symlink_evidence_is_refused() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "escape",
            "write",
            serde_json::json!({"path": "../outside.txt", "content": "escape\n"}),
        ),
        tool_call_response(
            "inside",
            "write",
            serde_json::json!({"path": "inside.txt", "content": "inside\n"}),
        ),
        goal_complete_response("wrote inside only"),
        text_response("Wrote inside.txt."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Confinement").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Confined", "stay inside workspace", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Confined worker",
            "Try ../outside.txt then write inside.txt.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut approved = false;
    let done = loop {
        let current = worker_get(&h, &bot_id, &worker.id).await;
        if current.state == BotWorkerState::Completed {
            break current;
        }
        if current.pending_count > 0 && !approved {
            let view = expect_bot(
                ask_bots(
                    &h.client,
                    BotRequest::Get {
                        bot_ref: bot_id.clone(),
                    },
                )
                .await,
            );
            let pending = view
                .pending
                .iter()
                .find(|item| {
                    item.state == leveler_client_protocol::bot::BotInteractionState::Pending
                })
                .expect("pending approval");
            assert_eq!(pending.tool.as_deref(), Some("write"));
            h.client
                .send(ClientCommand::ApprovalDecision {
                    request_id: leveler_core::ApprovalId::new(pending.request_id.clone()),
                    decision: leveler_client_protocol::ApprovalDecision::ApproveOnce,
                    session_id: pending.session_id.clone(),
                })
                .await
                .expect("approve once");
            approved = true;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "worker stuck: {current:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let workspace = PathBuf::from(&done.workspace.path);
    assert!(workspace.join("inside.txt").exists());
    let worker_root = workspace.parent().unwrap();
    assert!(
        !worker_root.join("outside.txt").exists(),
        "a Worker write must not escape its hard write root"
    );
    // A symlink pointing outside the workspace cannot be offered as evidence.
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), workspace.join("link.txt")).unwrap();
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![BotTaskEvidence::File {
                    worker_id: worker.id.clone(),
                    path: "link.txt".into(),
                }],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(
        message.contains("symlink") || message.contains("settled without a recorded digest"),
        "{message}"
    );
}

#[tokio::test]
async fn archive_delete_block_on_active_worker_and_pause_cancel_active_settles_it() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server =
        MockServer::start(vec![gated_plain_response("hold", release.clone())]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        MockServer::start(vec![]).await,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Lifecycle Guard").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Live work", "active worker", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Live worker",
            "Hold.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::Archive {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(
        message.contains("Worker") || message.contains("running"),
        "{message}"
    );
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::Delete {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(
        message.contains("Worker") || message.contains("running"),
        "{message}"
    );
    let paused = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Pause {
                bot_ref: bot_id.clone(),
                cancel_active: true,
            },
        )
        .await,
    );
    assert_eq!(
        paused.lifecycle,
        leveler_client_protocol::bot::BotLifecycle::Paused
    );
    let cancelled = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Cancelled).await;
    assert_eq!(
        cancelled.result.as_ref().unwrap().state,
        BotWorkerState::Cancelled
    );
    assert!(
        cancelled
            .cancel_reason
            .as_deref()
            .unwrap_or("")
            .contains("paused")
    );
    wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    release.notify_waiters();
}

#[tokio::test]
async fn shared_workspace_requires_user_choice_and_serializes_one_active_worker() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server =
        MockServer::start(vec![gated_plain_response("hold", release.clone())]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        MockServer::start(vec![]).await,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Shared Workspace").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Shared edits", "single shared writer", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Shared writer",
            "Hold.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Shared,
            false,
        )
        .await,
    );
    assert_eq!(
        worker.workspace.kind,
        leveler_client_protocol::bot_work::BotWorkerWorkspaceKind::Shared
    );
    assert_eq!(
        dunce::canonicalize(PathBuf::from(&worker.workspace.path)).unwrap(),
        dunce::canonicalize(&h.workspace_path).unwrap()
    );
    let (code, message) = expect_error(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Second shared writer",
            "Must be serialized.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Shared,
            false,
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("shared"), "{message}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerCancel {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Cancelled).await;
    release.notify_waiters();
}

#[tokio::test]
async fn idle_and_completed_work_trigger_no_model_requests_or_wake_loops() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server = MockServer::start(vec![
        gated_tool_response(
            "eff-write",
            "write",
            serde_json::json!({"path": "done.txt", "content": "delivered\n"}),
            release.clone(),
        ),
        goal_complete_response("wrote done.txt"),
        text_response("Worker wrote done.txt."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Efficiency Supervisor").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(
        &h,
        &bot_id,
        "Completed work stays quiet",
        "no wake after Done",
        vec![],
    )
    .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Efficient worker",
            "Write done.txt and declare completion.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Pause {
                bot_ref: bot_id.clone(),
                cancel_active: false,
            },
        )
        .await,
    );
    release.notify_waiters();
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(worker_server.request_count(), 3);
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    // The Worker terminal event was never delivered while paused.
    assert_eq!(worker_server.request_count(), 3);

    // A human closes the task while the Bot is paused, with verified evidence.
    let done = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![
                    BotTaskEvidence::Worker {
                        worker_id: worker.id.clone(),
                    },
                    BotTaskEvidence::File {
                        worker_id: worker.id.clone(),
                        path: "done.txt".into(),
                    },
                ],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(done.state, BotTaskState::Done);
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Resume {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    // The driver wakes on Resume, sees the stale event for the Done task and
    // ignores it: no main turn and no provider request.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        h.main_server.request_count(),
        0,
        "a completed task must not wake the main Bot"
    );
    let snapshot = h.client.snapshot(&chat).await.unwrap();
    assert!(
        snapshot.messages.is_empty(),
        "no wake row for a completed task: {:?}",
        snapshot.messages
    );

    // Repeated reads, bounded waits and idle lifecycle notifications never call
    // a model, even with settled work present.
    for _ in 0..5 {
        let _ = expect_task(
            ask_bots(
                &h.client,
                BotRequest::TaskGet {
                    bot_ref: bot_id.clone(),
                    task_id: task.id.clone(),
                },
            )
            .await,
        );
        let _ = ask_bots(
            &h.client,
            BotRequest::TaskList {
                bot_ref: bot_id.clone(),
                include_closed: true,
            },
        )
        .await;
        let _ = ask_bots(
            &h.client,
            BotRequest::WorkerList {
                bot_ref: bot_id.clone(),
                task_id: Some(task.id.clone()),
                include_closed: true,
            },
        )
        .await;
        let _ = worker_get(&h, &bot_id, &worker.id).await;
        let _ = ask_bots(
            &h.client,
            BotRequest::WorkerResult {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
            },
        )
        .await;
        let _ = ask_bots(
            &h.client,
            BotRequest::WorkerWait {
                bot_ref: bot_id.clone(),
                worker_ids: vec![worker.id.clone()],
                timeout_ms: 150,
            },
        )
        .await;
    }
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Pause {
                bot_ref: bot_id.clone(),
                cancel_active: false,
            },
        )
        .await,
    );
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Resume {
                bot_ref: bot_id.clone(),
            },
        )
        .await,
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        worker_server.request_count(),
        3,
        "idle queries and waits must not call a model"
    );
    assert_eq!(
        h.main_server.request_count(),
        0,
        "an idle Bot must not call a model"
    );
    let after = worker_get(&h, &bot_id, &worker.id).await;
    assert_eq!(after.state, BotWorkerState::Completed, "{completed:?}");
    assert_eq!(after.attempt, 1);
}

#[tokio::test]
async fn worker_concurrency_limit_is_bounded_and_cancel_releases_a_slot() {
    let _guard = ENV_LOCK.lock().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_server = MockServer::start(vec![gated_plain_response(
        "first worker holding",
        release.clone(),
    )])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Bounded Supervisor").await;
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Bounded workers",
        "at most four active",
        vec![],
    )
    .await;
    let mut workers = Vec::new();
    for index in 0..4 {
        let worker = expect_worker(
            create_worker_via_request(
                &h,
                &bot_id,
                &task.id,
                &format!("Worker {index}"),
                "Hold the turn open.",
                Some(CommandId::generate()),
                Some(ModelRef::parse("mockw/m2").unwrap()),
                BotWorkerWorkspaceRequest::Default,
                false,
            )
            .await,
        );
        workers.push(worker);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while worker_server.request_count() < 4 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "four Worker turns must start"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (code, message) = expect_error(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Fifth worker",
            "Must be refused by the per-task limit.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("concurrency limit"), "{message}");
    assert!(message.contains("task 4/4"), "{message}");
    assert_eq!(
        worker_server.request_count(),
        4,
        "the refused Worker must not reach a model"
    );

    // Cancelling one active Worker settles it and frees exactly one slot.
    expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerCancel {
                bot_ref: bot_id.clone(),
                worker_id: workers[0].id.clone(),
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &workers[0].id, BotWorkerState::Cancelled).await;
    let fifth = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Replacement worker",
            "Runs after a slot was released.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert!(
        fifth.state.is_active() || fifth.state.is_preparing(),
        "{fifth:?}"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while worker_server.request_count() < 5 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    for worker in workers.iter().skip(1).chain(std::iter::once(&fifth)) {
        expect_worker(
            ask_bots(
                &h.client,
                BotRequest::WorkerCancel {
                    bot_ref: bot_id.clone(),
                    worker_id: worker.id.clone(),
                    request_id: Some(CommandId::generate()),
                },
            )
            .await,
        );
        wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Cancelled).await;
    }
    release.notify_waiters();
    let task_view = task_get(&h, &bot_id, &task.id).await;
    assert_eq!(task_view.state, BotTaskState::Waiting);
    assert!(
        task_view
            .workers
            .iter()
            .all(|worker| worker.state == BotWorkerState::Cancelled)
    );
}

#[tokio::test]
async fn takeover_is_human_only_and_blocks_bot_continue_until_release() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        goal_complete_response("initial attempt done"),
        text_response("Initial attempt finished."),
        goal_complete_response("human-directed attempt done"),
        text_response("Human-directed attempt finished."),
    ])
    .await;
    let main_server = MockServer::start(vec![text_response("auto wake consumed")]).await;
    let h = harness_with_server(main_server, &worker_server).await;
    let bot = create_bot(&h, "Takeover Supervisor").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(&h, &bot_id, "Takeover work", "user control wins", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Takeover worker",
            "Complete the initial attempt.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(worker_server.request_count(), 2);
    let session = completed.session_id.clone().unwrap();
    // Let the Worker terminal's automatic wake turn settle first.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while h.main_server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker wake never ran"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        if snapshot.status != "running" && !snapshot.messages.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "wake turn never settled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The trusted human takes over; expected_version guards the CAS.
    // A stale expected_version cannot silently succeed.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::WorkerTakeover {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                release: false,
                expected_version: Some(completed.version + 999),
            },
        )
        .await,
    );
    assert_eq!(code, "conflict", "{message}");
    let taken = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerTakeover {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                release: false,
                expected_version: Some(completed.version),
            },
        )
        .await,
    );
    assert_eq!(taken.controlled_by, "user:local");

    // The Bot's real worker_control tool is refused while the user owns it.
    h.main_server
        .push(tool_call_response(
            "bot-continue-taken-over",
            "worker_control",
            serde_json::json!({
                "action": "continue",
                "worker_id": worker.id.to_string(),
                "content": "Bot tries to continue a Worker under user control."
            }),
        ))
        .await;
    h.main_server
        .push(text_response(
            "The Bot could not control the taken-over Worker.",
        ))
        .await;
    submit_main_turn(&h.client, &chat, "Try to continue the taken-over Worker.").await;
    assert_eq!(
        worker_server.request_count(),
        2,
        "a Bot tool call must not start an attempt on a taken-over Worker"
    );
    let after_refusal = worker_get(&h, &bot_id, &worker.id).await;
    assert_eq!(after_refusal.attempt, 1);
    assert_eq!(after_refusal.controlled_by, "user:local");

    // The human can continue the same Worker session while in control.
    let human_continue = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerContinue {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                request_id: Some(CommandId::generate()),
                content: "Human asks for a second attempt.".into(),
            },
        )
        .await,
    );
    assert_eq!(human_continue.attempt, 2);
    let completed2 = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(completed2.attempt, 2);
    assert_eq!(completed2.session_id, Some(session));
    assert_eq!(worker_server.request_count(), 4);

    // Release returns control to the Bot.
    let released = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerTakeover {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
                release: true,
                expected_version: Some(completed2.version),
            },
        )
        .await,
    );
    assert_eq!(released.controlled_by, "bot");
}

async fn create_direct_bot(h: &Harness, name: &str) -> leveler_client_protocol::bot::BotView {
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: name.into(),
                    description: String::new(),
                    soul: Some(format!("# {name} SOUL\n")),
                    model: Some(h.main_model.clone()),
                    thinking: None,
                    default_workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    permission_mode: Some(leveler_client_protocol::PermissionProfile::Assisted),
                },
            },
        )
        .await,
    )
}

#[tokio::test]
async fn editing_or_rejecting_a_task_command_never_claims_execution() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot_id = create_direct_bot(&h, "Task ownership").await.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(&h, &bot_id, "Report", "Write a report", vec![]).await;
    let edit = |version| BotRequest::TaskUpdate {
        bot_ref: bot_id.clone(),
        task_id: task.id.clone(),
        expected_version: version,
        update: BotTaskUpdate {
            title: Some("Revised report".into()),
            ..Default::default()
        },
        session_id: Some(chat.clone()),
    };
    expect_error(ask_bots(&h.client, edit(task.version + 1)).await);
    assert!(
        task_get(&h, &bot_id, &task.id)
            .await
            .execution_session_id
            .is_none()
    );
    let updated = expect_task(ask_bots(&h.client, edit(task.version)).await);
    assert!(updated.execution_session_id.is_none());
    expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskSetState {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: updated.version,
                state: BotTaskState::Working,
                reason: None,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    assert!(
        task_get(&h, &bot_id, &task.id)
            .await
            .execution_session_id
            .is_none()
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: updated.version,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    assert_eq!(started.execution_session_id, Some(chat));
}

#[tokio::test]
async fn direct_bot_workspace_file_evidence_completes_without_a_worker() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot = create_direct_bot(&h, "Direct Worker").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Direct report".into(),
                    description: "Write the report directly in the main workspace".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "file-1".into(),
                        description: "direct-report.md exists in the main workspace".into(),
                        check: Some(BotTaskCheck::WorkspaceFile {
                            path: "direct-report.md".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    session_id: None,
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    h.main_server
        .push(tool_call_response(
            "direct-write",
            "write",
            serde_json::json!({"path": "direct-report.md", "content": "direct evidence\n"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "direct-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": started.version,
                "evidence": [{"kind": "workspace_file", "path": "direct-report.md"}]
            }),
        ))
        .await;
    h.main_server
        .push(text_response(
            "Completed directly with verified workspace evidence.",
        ))
        .await;
    submit_main_turn(&h.client, &chat, "Write and complete the direct report.").await;

    let done = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Done).await;
    assert!(
        done.workers.is_empty(),
        "direct completion must not create a Worker"
    );
    assert_eq!(done.execution_session_id, Some(chat.clone()));
    let completion = done.completion.expect("completion record");
    assert!(!completion.user_acceptance);
    assert_eq!(completion.evidence.len(), 1);
    let evidence = &completion.evidence[0];
    assert_eq!(evidence.kind, "workspace_file");
    assert!(evidence.worker_id.is_none());
    assert_eq!(evidence.path.as_deref(), Some("direct-report.md"));
    assert!(evidence.verified);
    assert_eq!(evidence.size_bytes, Some(16));
    assert!(evidence.sha256.as_ref().is_some_and(|sha| sha.len() == 64));
    assert!(h.workspace_path.join("direct-report.md").is_file());
    assert!(
        completion.checks.iter().all(|check| check.passed),
        "workspace check passes: {:?}",
        completion.checks
    );
}

#[tokio::test]
async fn direct_task_creation_rejects_an_unowned_session() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot = create_direct_bot(&h, "Session Guard").await;
    let bot_id = bot.id.to_string();
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id,
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Forged session".into(),
                    description: "Must be refused".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(SessionId::new("forged-session")),
                },
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(
        message.contains("Bot identity") || message.contains("session"),
        "{message}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn direct_evidence_rejects_a_redirected_workspace_root() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot = create_direct_bot(&h, "Workspace Guard").await;
    let id = bot.id.to_string();
    let chat = open_chat(&h, &id).await;
    let task = create_task(&h, &id, "Report", "Deliver a file", vec![]).await;
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: id.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    let replacement = tempfile::tempdir().unwrap();
    std::fs::write(replacement.path().join("report.md"), "outside").unwrap();
    let original = replacement.path().join("original");
    std::fs::rename(&h.workspace_path, &original).unwrap();
    std::os::unix::fs::symlink(replacement.path(), &h.workspace_path).unwrap();
    let response = ask_bots(
        &h.client,
        BotRequest::TaskComplete {
            bot_ref: id.clone(),
            task_id: task.id.clone(),
            expected_version: started.version,
            evidence: vec![BotTaskEvidence::WorkspaceFile {
                path: "report.md".into(),
            }],
            user_acceptance: false,
            session_id: Some(chat),
        },
    )
    .await;
    std::fs::remove_file(&h.workspace_path).unwrap();
    std::fs::rename(original, &h.workspace_path).unwrap();
    let (code, reason) = expect_error(response);
    assert_eq!(code, "blocked", "{reason}");
    assert!(reason.contains("workspace"), "{reason}");
    let after = task_get(&h, &id, &task.id).await;
    assert_eq!(after.state, started.state);
    assert!(after.completion.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn direct_workspace_evidence_refuses_a_symlink_and_does_not_complete() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |workspace| {
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), workspace.join("link.md")).unwrap();
    })
    .await;
    let bot = create_direct_bot(&h, "Symlink Guard").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Symlink report".into(),
                    description: "Try to pass a symlink as direct evidence".into(),
                    acceptance: Vec::new(),
                    workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    session_id: None,
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    h.main_server
        .push(tool_call_response(
            "symlink-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": started.version,
                "evidence": [{"kind": "workspace_file", "path": "link.md"}]
            }),
        ))
        .await;
    h.main_server
        .push(text_response("The host refused the symlink evidence."))
        .await;
    submit_main_turn(&h.client, &chat, "Try the symlink evidence.").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = task_get(&h, &bot_id, &task.id).await;
    assert_ne!(after.state, BotTaskState::Done, "{after:?}");
    assert!(after.completion.is_none());
}

/// P7.3-B: a group leader delegating through a group member must be able to
/// finish the business task with host-verified Worker evidence. This drives
/// the real model-facing tools: leader delegates -> member Worker edits an
/// isolated worktree -> leader completes. The first completion fails because
/// the main workspace still has the old file, and the refusal must name that
/// exact conflict and the legal alternatives instead of telling the model to
/// repeat the Worker. Updating acceptance to Worker-scoped checks then closes
/// the task with verified evidence.
#[tokio::test]
async fn group_leader_delegation_projects_delivery_contract_and_completes() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/fee.py"), "old = 1\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let root_path = repo_dir.path().to_path_buf();

    let release_worker = Arc::new(tokio::sync::Notify::new());
    let worker_server = MockServer::start(vec![
        gated_tool_response(
            "member-write",
            "write",
            serde_json::json!({"path": "src/fee.py", "content": "fee = 42\n"}),
            release_worker.clone(),
        ),
        goal_complete_response("fee implemented"),
        text_response("Updated src/fee.py."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h =
        harness_with_workspace(repo_dir, main_server, vec![("mockw", "m2", &worker_server)]).await;
    let leader = create_bot(&h, "Lead").await;
    let member = create_bot(&h, "QA Member").await;
    let leader_id = leader.id.clone();
    let member_id = member.id.clone();
    let mut config = member.config.clone();
    config.model = Some(ModelRef::parse("mockw/m2").unwrap());
    let _ = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Update {
                bot_ref: member_id.to_string(),
                expected_version: member.config_version,
                update: leveler_client_protocol::bot::BotUpdate {
                    name: member.name.clone(),
                    description: member.description.clone(),
                    config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Shipping Team".into(),
            members: vec![leader_id.clone(), member_id.clone()],
        },
    )
    .await
    else {
        panic!("create group")
    };
    let changed = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            budget: None,
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: leveler_client_protocol::bot::BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            clear_budget: false,
        },
    )
    .await;
    let BotResponse::Group { group } = changed else {
        panic!("update group: {changed:?}")
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        panic!("open group")
    };
    let session = group.sessions[&leader_id].clone();
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Implement shipping fee".into(),
                    description: "Implement the shipping fee in src/fee.py.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "fee-file".into(),
                        description: "src/fee.py contains the fee implementation".into(),
                        check: Some(BotTaskCheck::WorkspaceFile {
                            path: "src/fee.py".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    // Leader turn 1: delegate to the group member through the real tool.
    h.main_server
        .push(tool_call_response(
            "leader-delegate",
            "worker_create",
            serde_json::json!({
                "task_id": task.id.to_string(),
                "group_member_id": member_id.to_string(),
                "title": "Implement fee",
                "brief": "Update src/fee.py with the fee implementation and declare complete."
            }),
        ))
        .await;
    h.main_server
        .push(text_response("Delegated to QA Member."))
        .await;
    submit_main_turn(
        &h.client,
        &session,
        "Delegate the shipping fee work to QA Member.",
    )
    .await;
    // Discover the dynamic Worker id and wait for it to reach the gated model.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let worker_id = loop {
        let task = task_get(&h, &leader_id.to_string(), &task.id).await;
        if let Some(worker) = task.workers.first() {
            break worker.id.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "delegated Worker never appeared: {task:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while worker_server.request_count() < 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "member Worker never reached its provider"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    // The Worker is running; task version is stable at the projected Working
    // state. Queue the wake turn: inspect, then attempt completion with the
    // original WorkspaceFile acceptance and honest Worker evidence.
    let running =
        wait_task_state(&h, &leader_id.to_string(), &task.id, BotTaskState::Working).await;
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "wake-inspect",
            "task_inspect",
            serde_json::json!({"action": "get", "task_id": task.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "wake-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                // Host projects Working -> Waiting when the Worker settles.
                "expected_version": running.version + 1,
                "evidence": [
                    {"kind": "worker", "worker_id": worker_id.to_string()},
                    {"kind": "file", "worker_id": worker_id.to_string(), "path": "src/fee.py"}
                ]
            }),
        ))
        .await;
    h.main_server
        .push(text_response("Recorded the completion blocker."))
        .await;
    release_worker.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while h.main_server.request_count() < 5 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "wake turn never reached the leader provider (requests {})",
            h.main_server.request_count()
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    // Request 5 is only the provider receiving the wake turn's closing
    // response. The leader's wake turn still holds its admission lease until
    // it settles; wait for that release before issuing the next user turn.
    wait_turn_admission_released(&h.client, &session).await;
    // Turn 3 is the last wake-turn request: it carries the completion tool
    // result back to the leader model.
    let bodies = h.main_server.request_bodies().await;
    let last: serde_json::Value = serde_json::from_str(&bodies[4]).unwrap();
    let tool_result = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        tool_result.contains("main workspace") && tool_result.contains("deliverable_file"),
        "completion refusal must explain the cross-workspace requirement and the legal Worker-scoped acceptance: {tool_result}"
    );
    assert!(
        !tool_result.contains("verify the current delivery in a new attempt"),
        "a new Worker attempt cannot change the main workspace copy: {tool_result}"
    );
    let waiting = task_get(&h, &leader_id.to_string(), &task.id).await;
    assert_eq!(waiting.state, BotTaskState::Waiting, "{waiting:?}");
    assert!(waiting.completion.is_none());
    let blockers = waiting
        .completion_blockers
        .as_ref()
        .expect("single-task read projects completion blockers");
    assert!(
        blockers
            .iter()
            .any(|b| b.contains("main workspace") && b.contains("deliverable_file")),
        "task view must carry the same actionable blocker: {blockers:?}"
    );

    // Evidence naming the unchanged main-workspace file cannot bypass the
    // delegated Worker's delivery digest: the same cross-workspace rule the
    // blocker projection states must hold at completion time.
    h.main_server.clear().await;
    let requests_before_workspace = h.main_server.request_count();
    h.main_server
        .push(tool_call_response(
            "workspace-file-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": waiting.version,
                "evidence": [{"kind": "workspace_file", "path": "src/fee.py"}]
            }),
        ))
        .await;
    h.main_server
        .push(text_response("Workspace evidence was refused."))
        .await;
    submit_main_turn(
        &h.client,
        &session,
        "Complete with the main-workspace file as evidence.",
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while h.main_server.request_count() < requests_before_workspace + 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "workspace-evidence completion never reached the model (requests {})",
            h.main_server.request_count()
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let after_workspace = task_get(&h, &leader_id.to_string(), &task.id).await;
    assert_eq!(
        after_workspace.state,
        BotTaskState::Waiting,
        "main-workspace evidence must not bypass delegated delivery proof: {after_workspace:?}"
    );
    assert!(after_workspace.completion.is_none(), "{after_workspace:?}");
    let bodies = h.main_server.request_bodies().await;
    let result_body: serde_json::Value =
        serde_json::from_str(&bodies[requests_before_workspace + 1]).unwrap();
    let workspace_result = result_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        workspace_result.contains("main workspace")
            && workspace_result.contains("deliverable_file"),
        "workspace evidence refusal must carry the same legal alternative: {workspace_result}"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&session).await.unwrap();
        if snapshot.status != "running" && snapshot.pending_interactions.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "workspace-evidence turn did not settle: {}",
            snapshot.status
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // Legal completion: update acceptance to Worker-scoped checks, then cite
    // the Worker and its delivered file in the same turn.
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "fix-acceptance",
            "task_manage",
            serde_json::json!({
                "action": "update",
                "task_id": task.id.to_string(),
                "expected_version": waiting.version,
                "acceptance": [
                    {"id": "fee-file", "description": "Worker delivered src/fee.py",
                     "check": {"kind": "deliverable_file", "worker_id": worker_id.to_string(), "path": "src/fee.py"}},
                    {"id": "fee-worker", "description": "Worker completed",
                     "check": {"kind": "worker_completed", "worker_id": worker_id.to_string()}}
                ]
            }),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "legal-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": waiting.version + 1,
                "evidence": [
                    {"kind": "worker", "worker_id": worker_id.to_string()},
                    {"kind": "file", "worker_id": worker_id.to_string(), "path": "src/fee.py"}
                ]
            }),
        ))
        .await;
    h.main_server
        .push(text_response(
            "Task completed with verified Worker evidence.",
        ))
        .await;
    submit_main_turn(
        &h.client,
        &session,
        "Switch acceptance to Worker-scoped checks and complete the task.",
    )
    .await;
    let done = wait_task_state(&h, &leader_id.to_string(), &task.id, BotTaskState::Done).await;
    let completion = done.completion.expect("completion record");
    assert!(
        completion.checks.iter().all(|check| check.passed),
        "{completion:?}"
    );
    let file = completion
        .evidence
        .iter()
        .find(|item| item.kind == "file")
        .expect("verified file evidence");
    assert!(file.verified);
    assert_eq!(file.path.as_deref(), Some("src/fee.py"));
    assert_eq!(file.size_bytes, Some(9));
    // The main workspace still has the old version: the accepted evidence is
    // the Worker's settled workspace file, not an invented main-workspace proof.
    assert_eq!(
        std::fs::read_to_string(root_path.join("src/fee.py")).unwrap(),
        "old = 1\n"
    );
    // Follow-up group turns that act on the task are charged to it too: two
    // initial + three wake + three completion leader requests and three Worker
    // requests all appear in this task's usage.
    let BotResponse::Group { group: observed } = ask_bots(
        &h.client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable")
    };
    let charged = observed
        .task_usage
        .iter()
        .find(|usage| usage.task_id == task.id)
        .expect("task usage projection");
    assert_eq!(charged.usage.requests, 13, "{charged:?}");
    assert_eq!(charged.usage.unknown_requests, 0, "{charged:?}");
}

/// P7.3-A/B: a structured tool rejection must name the action and field
/// instead of silently ignoring a semantic argument.
#[tokio::test]
async fn task_inspect_list_rejects_a_filter_it_cannot_apply() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot = create_bot(&h, "Inspector").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    h.main_server
        .push(tool_call_response(
            "bad-list",
            "task_inspect",
            serde_json::json!({"action": "list", "task_id": "btask_nope"}),
        ))
        .await;
    h.main_server
        .push(text_response("The list action rejects task_id."))
        .await;
    submit_main_turn(&h.client, &chat, "List tasks with a task id.").await;
    let bodies = h.main_server.request_bodies().await;
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    let result = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        result.contains("task_id") && result.contains("list"),
        "list must reject task_id with an actionable message: {result}"
    );
}

/// P7.3-B: the completion request must not fail because the Host itself
/// mechanically projects `working -> waiting` while checking the request (the
/// state a crash between Worker settlement and task projection leaves behind).
/// The model's fresh expected_version was valid when the call arrived.
#[tokio::test]
async fn completion_adopts_host_projected_task_version_but_keeps_external_cas() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "worker-write",
            "write",
            serde_json::json!({"path": "deliverable.txt", "content": "projected-output\n"}),
        ),
        goal_complete_response("deliverable written"),
        text_response("Wrote deliverable.txt."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_server(main_server, &worker_server).await;
    let bot = create_bot(&h, "Projection Owner").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Projected delivery".into(),
                    description: "Worker writes deliverable.txt".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(chat.clone()),
                },
            },
        )
        .await,
    );
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write deliverable",
            "Write deliverable.txt and declare complete.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    assert_eq!(waiting.version, 3, "{waiting:?}");
    // Simulate a crash after the Worker settled but before the Host projected
    // the task: the durable task still says working at the same version.
    {
        let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
        let changed = db
            .execute(
                "UPDATE bot_tasks SET state='working' WHERE id=?1 AND version=?2",
                rusqlite::params![task.id.as_str(), waiting.version as i64],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
    let done = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![
                    BotTaskEvidence::Worker {
                        worker_id: worker.id.clone(),
                    },
                    BotTaskEvidence::File {
                        worker_id: worker.id.clone(),
                        path: "deliverable.txt".into(),
                    },
                ],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(done.state, BotTaskState::Done, "{done:?}");
    assert_eq!(
        done.version,
        waiting.version + 2,
        "projection then completion"
    );
    // A genuinely stale external version still rejects with the current one.
    let second = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "CAS check".into(),
                    description: "Stale version must fail".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(chat),
                },
            },
        )
        .await,
    );
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id,
                task_id: second.id,
                expected_version: 99,
                update: BotTaskUpdate {
                    title: Some("stale".into()),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "conflict", "{message}");
    assert!(message.contains("current 1"), "{message}");
}

/// P7.3-A/B: conditional requirements are carried by the tool schema itself,
/// not only by parser error text, so a provider model sees which fields each
/// action requires or forbids on its first attempt.
#[tokio::test]
async fn bot_work_tool_schemas_express_per_action_conditions() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![text_response("ok")], |_| {}).await;
    let bot = create_bot(&h, "Schema Bot").await;
    let chat = open_chat(&h, &bot.id.to_string()).await;
    submit_main_turn(&h.client, &chat, "Say ok.").await;
    let bodies = h.main_server.request_bodies().await;
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let tools = first["tools"].as_array().expect("tool definitions");
    let schema_of = |name: &str| {
        tools
            .iter()
            .find(|t| t["function"]["name"] == name)
            .unwrap_or_else(|| panic!("missing tool {name}: {tools:?}"))["function"]["parameters"]
            .clone()
    };
    let requires = |schema: &serde_json::Value, action: &str, field: &str| {
        schema["oneOf"].as_array().is_some_and(|branches| {
            branches.iter().any(|branch| {
                branch["properties"]["action"]["const"] == action
                    && branch["required"]
                        .as_array()
                        .is_some_and(|req| req.iter().any(|item| item == field))
            })
        })
    };
    let forbids = |schema: &serde_json::Value, action: &str, field: &str| {
        schema["oneOf"].as_array().is_some_and(|branches| {
            branches.iter().any(|branch| {
                branch["properties"]["action"]["const"] == action
                    && (branch["properties"][field] == false
                        || branch["properties"][field] == serde_json::json!({"type": "null"}))
            })
        })
    };
    for tool in [
        "task_manage",
        "task_inspect",
        "worker_create",
        "worker_inspect",
        "worker_control",
        "worker_deliver",
    ] {
        let schema = schema_of(tool);
        assert!(
            schema.get("title").is_none(),
            "Rust type names should not be projected for {tool}"
        );
    }
    let manage = schema_of("task_manage");
    assert!(requires(&manage, "complete", "task_id"), "{manage}");
    assert!(
        requires(&manage, "complete", "expected_version"),
        "{manage}"
    );
    assert!(forbids(&manage, "complete", "reason"), "{manage}");
    assert!(requires(&manage, "create", "title"), "{manage}");
    assert!(forbids(&manage, "create", "task_id"), "{manage}");
    assert!(requires(&manage, "set_state", "state"), "{manage}");
    let acceptance_field = &manage["properties"]["acceptance"];
    let acceptance_desc = acceptance_field["description"].as_str().unwrap_or("");
    assert!(
        acceptance_desc.contains("\"check\":") && acceptance_desc.contains("\"kind\""),
        "acceptance schema description must show the nested check/kind shape: {acceptance_field}"
    );
    let inspect = schema_of("task_inspect");
    assert!(requires(&inspect, "get", "task_id"), "{inspect}");
    assert!(forbids(&inspect, "list", "task_id"), "{inspect}");
    let worker_inspect = schema_of("worker_inspect");
    assert!(
        requires(&worker_inspect, "wait", "worker_ids"),
        "{worker_inspect}"
    );
    assert!(
        forbids(&worker_inspect, "wait", "worker_id"),
        "{worker_inspect}"
    );
    let control = schema_of("worker_control");
    assert!(requires(&control, "continue", "content"), "{control}");
    assert!(requires(&control, "dismiss", "reason"), "{control}");
    assert!(forbids(&control, "cancel", "content"), "{control}");
    let create = schema_of("worker_create");
    assert!(
        create["properties"]["required_tools"]["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|kind| kind == "array")),
        "required_tools is expressed in the model schema: {create}"
    );
    let deliver = schema_of("worker_deliver");
    assert!(
        deliver["required"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == "paths")
                && items.iter().any(|item| item == "worker_id")),
        "{deliver}"
    );
    assert_eq!(deliver["additionalProperties"], false, "{deliver}");
    let deliver_tool = tools
        .iter()
        .find(|t| t["function"]["name"] == "worker_deliver")
        .unwrap();
    assert!(
        deliver_tool["function"]["description"]
            .as_str()
            .is_some_and(|text| text.contains("overwrite=true") && text.contains("auto-merges")),
        "{deliver_tool}"
    );
}

/// P7.3-C: model-facing read tools carry each fact once. `task_inspect list`
/// is a compact summary (no briefs or full results) and `worker_inspect result`
/// is the result record only, not a second full Worker view.
#[tokio::test]
async fn task_list_and_worker_result_tools_do_not_repeat_full_payloads() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "compact-write",
            "write",
            serde_json::json!({"path": "deliverable.txt", "content": "compact-output\n"}),
        ),
        goal_complete_response("compact written"),
        text_response("Everything delivered and checked."),
    ])
    .await;
    let main_server = MockServer::start(vec![text_response("Worker event received.")]).await;
    let h = harness_with_server(main_server, &worker_server).await;
    let bot = create_bot(&h, "Compact Reader").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = create_task(
        &h,
        &bot_id,
        "Compact delivery",
        "Keep tool payloads lean",
        Vec::new(),
    )
    .await;
    let brief = format!(
        "Write deliverable.txt with compact-output and declare complete. {}",
        "x".repeat(1500)
    );
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write deliverable",
            &brief,
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    // Let the Worker-terminal wake turn finish before starting the read turn.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        if snapshot
            .messages
            .iter()
            .any(|m| m.text.contains("Worker event received."))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "wake turn did not finish"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let raw_list = serde_json::to_string(
        &ask_bots(
            &h.client,
            BotRequest::TaskList {
                bot_ref: bot_id.clone(),
                include_closed: true,
            },
        )
        .await,
    )
    .unwrap();
    let raw_worker = serde_json::to_string(
        &ask_bots(
            &h.client,
            BotRequest::WorkerGet {
                bot_ref: bot_id.clone(),
                worker_id: worker.id.clone(),
            },
        )
        .await,
    )
    .unwrap();
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "compact-list",
            "task_inspect",
            serde_json::json!({"action": "list"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "compact-result",
            "worker_inspect",
            serde_json::json!({"action": "result", "worker_id": worker.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(text_response("Read compact projections."))
        .await;
    submit_main_turn(
        &h.client,
        &chat,
        "List the tasks and read the Worker result.",
    )
    .await;
    let bodies = h.main_server.request_bodies().await;
    let tool_output = |index: usize| -> String {
        let body: serde_json::Value = serde_json::from_str(&bodies[index]).unwrap();
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let list = tool_output(2);
    let result = tool_output(3);
    assert!(
        !list.contains('\n') && !result.contains('\n'),
        "avoid JSON indentation on the model path"
    );
    assert!(
        raw_list.len() > 3000,
        "fixture must exercise a large full view: {}",
        raw_list.len()
    );
    assert!(
        list.len() * 4 < raw_list.len(),
        "compact list {} vs full {}",
        list.len(),
        raw_list.len()
    );
    let parsed: serde_json::Value = serde_json::from_str(&list).unwrap();
    assert_eq!(parsed["tasks"][0]["id"], task.id.as_str());
    assert_eq!(parsed["tasks"][0]["state"], "waiting");
    assert_eq!(parsed["tasks"][0]["version"], waiting.version);
    assert_eq!(parsed["tasks"][0]["workers"][0]["id"], worker.id.as_str());
    assert_eq!(parsed["tasks"][0]["workers"][0]["state"], "completed");
    assert!(
        !list.contains("Write deliverable.txt with compact-output")
            && !list.contains("Everything delivered and checked."),
        "list must not echo the Worker brief or result: {list}"
    );
    let result_json: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result_json["type"], "worker_result");
    assert_eq!(result_json["worker_id"], worker.id.as_str());
    assert_eq!(
        result_json["result"]["summary"],
        "Everything delivered and checked."
    );
    assert!(
        !result.contains("Write deliverable.txt with compact-output"),
        "result action must not repeat the Worker brief: {result}"
    );
    assert!(
        result.len() + 1200 < raw_worker.len(),
        "result {} vs full Worker {}",
        result.len(),
        raw_worker.len()
    );
}

/// P7.3-D/T15: after a group task's budget is exhausted, a Bot cannot use a
/// state transition or a completion call to wipe that fact away. A trusted
/// user remains able to resolve it.
#[tokio::test]
async fn exhausted_group_task_cannot_be_reopened_or_completed_by_the_bot() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let bot = create_bot(&h, "Exhausted Owner").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Budget-bound work".into(),
                    description: "Cannot spend past its group budget".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(chat.clone()),
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(chat.clone()),
            },
        )
        .await,
    );
    assert_eq!(started.version, 2);
    {
        let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
        let changed = db
            .execute(
                "UPDATE bot_tasks SET state='blocked', reason='group_budget_exhausted', \
                 group_exhausted_at='2026-12-27T00:00:00+00:00' WHERE id=?1",
                rusqlite::params![task.id.as_str()],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
    // Script the tool call with the real task id.
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "try-working",
            "task_manage",
            serde_json::json!({
                "action": "set_state",
                "task_id": task.id.to_string(),
                "expected_version": started.version,
                "state": "working"
            }),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "try-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": started.version,
                "evidence": []
            }),
        ))
        .await;
    h.main_server
        .push(text_response("Both attempts were refused."))
        .await;
    submit_main_turn(&h.client, &chat, "Try to reopen and complete the task.").await;
    let bodies = h.main_server.request_bodies().await;
    let tool_output = |index: usize| -> String {
        let body: serde_json::Value = serde_json::from_str(&bodies[index]).unwrap();
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let state_result = tool_output(1);
    assert!(
        state_result.contains("group budget is exhausted"),
        "set_state must refuse the budget bypass: {state_result}"
    );
    let complete_result = tool_output(2);
    assert!(
        complete_result.contains("group budget is exhausted"),
        "completion must refuse the budget bypass: {complete_result}"
    );
    let after = task_get(&h, &bot_id, &task.id).await;
    assert_eq!(after.state, BotTaskState::Blocked);
    assert!(after.completion.is_none());
    // A trusted user can still move the task; the guard is Bot-only.
    let resumed = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskSetState {
                bot_ref: bot_id,
                task_id: task.id.clone(),
                expected_version: after.version,
                state: BotTaskState::Working,
                reason: Some("user resolved the budget".into()),
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(resumed.state, BotTaskState::Working);
}

/// P8-0: budget exhaustion must be detected from observed Runtime usage on a
/// group task operation, persist the task as blocked and refuse a Bot
/// completion that would otherwise mask the over-budget execution.
#[tokio::test]
async fn group_budget_exhaustion_is_detected_and_blocks_bot_completion() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let leader = create_bot(&h, "Budget Lead").await;
    let peer = create_bot(&h, "Budget Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Budget Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Budgeted group task".into(),
                    description: "Write the deliverable within a one-request budget.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "file".into(),
                        description: "budget.txt exists".into(),
                        check: Some(BotTaskCheck::WorkspaceFile {
                            path: "budget.txt".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(session.clone()),
            },
        )
        .await,
    );
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "budget-write",
            "write",
            serde_json::json!({"path": "budget.txt", "content": "ok\n"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "budget-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": started.version,
                "evidence": [{"kind": "workspace_file", "path": "budget.txt"}]
            }),
        ))
        .await;
    h.main_server
        .push(text_response("The budget stopped completion."))
        .await;
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Write budget.txt and complete the task.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit budgeted group turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let after = loop {
        let task_view = task_get(&h, &leader_id.to_string(), &task.id).await;
        if task_view.state == BotTaskState::Blocked {
            break task_view;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "exhausted group task was not projected Blocked: {task_view:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        after.reason.as_deref(),
        Some("group_budget_exhausted"),
        "{after:?}"
    );
    assert_ne!(
        after.state,
        BotTaskState::Done,
        "a Bot must not complete a group task after observed budget exhaustion: {after:?}"
    );
    assert!(after.completion.is_none(), "{after:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&session).await.unwrap();
        if snapshot.status != "running" && snapshot.pending_interactions.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "exhausted group turn did not settle: {}",
            snapshot.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let BotResponse::Group { group: observed } = ask_bots(
        &h.client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable");
    };
    let charged = observed
        .task_usage
        .iter()
        .find(|usage| usage.task_id == task.id)
        .expect("task usage projection");
    assert!(charged.exhausted, "{charged:?}");
    let BotResponse::List { bots } = ask_bots(&h.client, BotRequest::List).await else {
        panic!("list");
    };
    let bot = bots.iter().find(|b| b.id == leader_id).unwrap();
    let items = bot.attention.as_ref().expect("local projection");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, BotAttentionKind::TaskBudget);
    assert_eq!(items[0].task_id.as_deref(), Some(task.id.as_str()));
    assert_eq!(items[0].group_id.as_ref(), Some(&group.id));
    assert!(
        charged.usage.requests + charged.usage.unknown_requests >= 1,
        "{charged:?}"
    );
}

/// P8: an observed group-budget exhaustion ends execution, not just new task
/// operations. A group leader paused on `request_user_input` must have its
/// pending clarification cancelled and its turn settled once the budget is
/// exhausted; the provider must not be woken again after the Blocked task.
#[tokio::test]
async fn group_budget_exhaustion_cancels_the_waiting_leader_turn_and_clarification() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/fee.py"), "old = 1\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let release_worker = Arc::new(tokio::sync::Notify::new());
    let worker_server = MockServer::start(vec![
        gated_tool_response(
            "budget-worker-write",
            "write",
            serde_json::json!({"path": "src/fee.py", "content": "fee = 7\n"}),
            release_worker.clone(),
        ),
        goal_complete_response("fee implemented"),
        text_response("Updated src/fee.py."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h =
        harness_with_workspace(repo_dir, main_server, vec![("mockw", "m2", &worker_server)]).await;
    let leader = create_bot(&h, "Budget Lead").await;
    let member = create_bot(&h, "Budget Member").await;
    let leader_id = leader.id.clone();
    let member_id = member.id.clone();
    let mut config = member.config.clone();
    config.model = Some(ModelRef::parse("mockw/m2").unwrap());
    let _ = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Update {
                bot_ref: member_id.to_string(),
                expected_version: member.config_version,
                update: leveler_client_protocol::bot::BotUpdate {
                    name: member.name.clone(),
                    description: member.description.clone(),
                    config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Budget Team".into(),
            members: vec![leader_id.clone(), member_id.clone()],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_duration_secs: Some(1),
                ..Default::default()
            }),
            group_id: group.id.clone(),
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
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Budgeted group turn".into(),
                    description: "Must not keep running after budget exhaustion.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "fee-file".into(),
                        description: "src/fee.py contains the fee implementation".into(),
                        check: Some(BotTaskCheck::WorkspaceFile {
                            path: "src/fee.py".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    h.main_server
        .push(tool_call_response(
            "budget-leader-delegate",
            "worker_create",
            serde_json::json!({
                "task_id": task.id.to_string(),
                "group_member_id": member_id.to_string(),
                "title": "Implement fee",
                "brief": "Update src/fee.py with the fee implementation and declare complete."
            }),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "budget-leader-question",
            "request_user_input",
            serde_json::json!({
                "question": "Should I copy the Worker file into the main workspace?",
                "options": ["Yes", "No"]
            }),
        ))
        .await;
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Delegate the fee work, then ask before copying anything.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit budgeted leader turn");
    // The leader delegates and then parks a real clarification while the Worker
    // is still running.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let pending = loop {
        let view = expect_bot(
            ask_bots(
                &h.client,
                BotRequest::Get {
                    bot_ref: leader_id.to_string(),
                },
            )
            .await,
        );
        if let Some(item) = view.pending.iter().find(|item| {
            item.session_id == session
                && item.kind == BotInteractionKind::Clarification
                && item.state == BotInteractionState::Pending
        }) {
            assert_eq!(view.runtime_state, BotRuntimeState::NeedsUser, "{view:?}");
            break item.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "leader clarification never became pending: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    assert_eq!(h.main_server.request_count(), 2);
    // Let the task's 1-second duration budget pass while the leader is parked.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    release_worker.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let blocked = loop {
        let task_view = task_get(&h, &leader_id.to_string(), &task.id).await;
        if task_view.state == BotTaskState::Blocked {
            break task_view;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task never became Blocked after exhaustion: {task_view:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        blocked.reason.as_deref(),
        Some("group_budget_exhausted"),
        "{blocked:?}"
    );
    // The parked leader turn must be cancelled: its pending clarification is
    // resolved as Cancelled, the session is no longer running, and no wake
    // turn reaches the provider after the Blocked task.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let view = loop {
        let view = expect_bot(
            ask_bots(
                &h.client,
                BotRequest::Get {
                    bot_ref: leader_id.to_string(),
                },
            )
            .await,
        );
        let resolved = view
            .pending
            .iter()
            .find(|item| item.request_id == pending.request_id)
            .map(|item| item.state);
        let snapshot = h.client.snapshot(&session).await.unwrap();
        if resolved == Some(BotInteractionState::Cancelled)
            && snapshot.status != "running"
            && snapshot.pending_interactions.is_empty()
            && view.runtime_state != BotRuntimeState::Running
            && view.runtime_state != BotRuntimeState::NeedsUser
        {
            break view;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "exhausted leader turn was not cancelled: interaction={resolved:?} snapshot_status={} pending={} bot={:?}",
            snapshot.status,
            snapshot.pending_interactions.len(),
            view.runtime_state
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        !view
            .pending
            .iter()
            .any(|item| item.state == BotInteractionState::Pending),
        "{view:?}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        h.main_server.request_count(),
        2,
        "an exhausted group task must not wake the leader again"
    );
    let BotResponse::Group { group: observed } = ask_bots(
        &h.client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable");
    };
    let charged = observed
        .task_usage
        .iter()
        .find(|usage| usage.task_id == task.id)
        .expect("task usage projection");
    assert!(charged.exhausted, "{charged:?}");
    assert_eq!(
        charged.usage.unknown_requests, 0,
        "a graceful budget cancellation during a tool wait did not lose a provider request: {charged:?}"
    );
}

#[tokio::test]
async fn new_groups_have_no_implicit_budget_and_explicit_limits_set_and_clear() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let leader = create_bot(&h, "Optional Budget Lead").await;
    let peer = create_bot(&h, "Optional Budget Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Optional Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    assert_eq!(
        group.budget, None,
        "a new group must not receive implicit business budget"
    );
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
    let first = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "No implicit budget".into(),
                    description: "Runs without a business budget".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    assert_eq!(first.group_budget, None);
    assert_eq!(first.group_budget_usage, None);

    let BotResponse::Group { group: limited } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_model_tokens: Some(123),
                max_model_requests: None,
                max_duration_secs: None,
            }),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("set explicit budget");
    };
    assert_eq!(
        limited.budget,
        Some(leveler_client_protocol::bot::GroupBudgetLimits {
            max_model_tokens: Some(123),
            max_model_requests: None,
            max_duration_secs: None,
        })
    );
    let second = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Explicit snapshot".into(),
                    description: "Copies only the configured dimension".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    assert_eq!(
        second.group_budget,
        Some(leveler_client_protocol::bot::GroupBudgetLimits {
            max_model_tokens: Some(123),
            max_model_requests: None,
            max_duration_secs: None,
        }),
        "task snapshot must not fill unset dimensions with Automation defaults"
    );
    let Some(usage) = &second.group_budget_usage else {
        panic!("explicit-budget task must expose observed usage");
    };
    assert_eq!(usage.usage.requests, 0);
    assert!(!usage.exhausted);
    assert!(usage.exhausted_dimensions.is_empty());

    // A group edit without budget/clear preserves the explicit limits.
    let BotResponse::Group { group: preserved } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: limited.version,
            name: "Optional Team Renamed".into(),
            members: limited.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: None,
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("preserve group budget");
    };
    assert_eq!(preserved.budget, limited.budget);

    let both = expect_error(
        ask_bots(
            &h.client,
            BotRequest::GroupUpdate {
                group_id: group.id.clone(),
                expected_version: preserved.version,
                name: preserved.name.clone(),
                members: preserved.members.clone(),
                roles: Default::default(),
                mode: BotGroupMode::Leader,
                leader: Some(leader_id.clone()),
                budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                    max_model_requests: Some(7),
                    ..Default::default()
                }),
                clear_budget: true,
            },
        )
        .await,
    );
    assert_eq!(both.0, "invalid");

    let BotResponse::Group { group: cleared } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: preserved.version,
            name: preserved.name.clone(),
            members: preserved.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: None,
            clear_budget: true,
        },
    )
    .await
    else {
        panic!("clear group budget");
    };
    assert_eq!(cleared.budget, None);
    let retained = task_get(&h, &leader_id.to_string(), &second.id).await;
    assert_eq!(
        retained.group_budget, second.group_budget,
        "existing task snapshots stay unchanged by a group budget clear"
    );
    let third = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "After clear".into(),
                    description: "No implicit budget".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session),
                },
            },
        )
        .await,
    );
    assert_eq!(third.group_budget, None);
}

#[tokio::test]
async fn exhausted_group_budget_recovers_only_by_trusted_reevaluation_without_resetting_usage() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let leader = create_bot(&h, "Recovery Lead").await;
    let peer = create_bot(&h, "Recovery Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Recovery Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_model_requests: Some(1),
                ..Default::default()
            }),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("set group budget");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Budget recovery".into(),
                    description: "Exhaust then recover".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(session.clone()),
            },
        )
        .await,
    );
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "recovery-inspect",
            "task_inspect",
            serde_json::json!({"action": "get", "task_id": task.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(text_response("Budget stopped the turn."))
        .await;
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Inspect the budgeted task.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit budgeted turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let blocked = loop {
        let view = task_get(&h, &leader_id.to_string(), &task.id).await;
        if view.state == BotTaskState::Blocked {
            break view;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task never became Blocked after observed exhaustion: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&session).await.unwrap();
        if snapshot.status != "running" && snapshot.pending_interactions.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "exhausted turn did not settle: {}",
            snapshot.status
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(
        blocked.reason.as_deref(),
        Some("group_budget_exhausted"),
        "{blocked:?}"
    );
    let observed = blocked
        .group_budget_usage
        .as_ref()
        .expect("explicit budget usage");
    assert!(observed.exhausted, "{observed:?}");
    assert_eq!(
        observed.exhausted_dimensions,
        vec![leveler_client_protocol::bot::GroupBudgetDimension::ModelRequests]
    );
    let requests_before = observed.usage.requests;
    let tokens_before = (
        observed.usage.input_tokens,
        observed.usage.output_tokens,
        observed.usage.estimated_tokens,
    );
    assert!(requests_before >= 1, "{observed:?}");

    // A budget that is still below already-observed usage must not resume.
    let still_blocked = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskBudgetUpdate {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: blocked.version,
                clear: false,
                budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                    max_model_requests: Some(1),
                    ..Default::default()
                }),
            },
        )
        .await,
    );
    assert_eq!(still_blocked.state, BotTaskState::Blocked);
    assert_eq!(
        still_blocked
            .group_budget_usage
            .as_ref()
            .map(|u| u.exhausted),
        Some(true)
    );

    // Raising the limit restores Working only with the accumulated usage
    // still counted.
    let resumed = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskBudgetUpdate {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: still_blocked.version,
                clear: false,
                budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                    max_model_requests: Some(10),
                    ..Default::default()
                }),
            },
        )
        .await,
    );
    assert_eq!(resumed.state, BotTaskState::Working);
    let resumed_usage = resumed
        .group_budget_usage
        .as_ref()
        .expect("usage after recovery");
    assert_eq!(resumed_usage.usage.requests, requests_before);
    assert_eq!(
        (
            resumed_usage.usage.input_tokens,
            resumed_usage.usage.output_tokens,
            resumed_usage.usage.estimated_tokens,
        ),
        tokens_before
    );
    assert!(!resumed_usage.exhausted);

    // A lower budget re-exhausts from the same retained usage.
    let lowered = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskBudgetUpdate {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: resumed.version,
                clear: false,
                budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                    max_model_requests: Some(1),
                    ..Default::default()
                }),
            },
        )
        .await,
    );
    assert_eq!(lowered.state, BotTaskState::Blocked);
    assert_eq!(
        lowered.group_budget_usage.as_ref().map(|u| u.exhausted),
        Some(true)
    );

    // Clearing removes the business budget, resumes, and preserves history.
    let cleared = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskBudgetUpdate {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: lowered.version,
                clear: true,
                budget: None,
            },
        )
        .await,
    );
    assert_eq!(cleared.state, BotTaskState::Working);
    assert_eq!(cleared.group_budget, None);
    assert_eq!(cleared.group_budget_usage, None);
    let BotResponse::Group {
        group: observed_group,
    } = ask_bots(
        &h.client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable");
    };
    let row = observed_group
        .task_usage
        .iter()
        .find(|row| row.task_id == task.id)
        .expect("group usage still reported");
    assert_eq!(row.budget, None);
    assert_eq!(row.usage.requests, requests_before);
    assert_eq!(
        (
            row.usage.input_tokens,
            row.usage.output_tokens,
            row.usage.estimated_tokens,
        ),
        tokens_before
    );

    let db = rusqlite::Connection::open(h._home.path().join("bots/bots.db")).unwrap();
    let detail: String = db
        .query_row(
            "SELECT detail_json FROM bot_audit WHERE bot_id=?1 AND action='task_budget_updated' \
             ORDER BY rowid DESC LIMIT 1",
            rusqlite::params![leader_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["restored"], true);
    assert_eq!(detail["usage_before"]["requests"], requests_before as u64);
    assert_eq!(detail["usage_after"]["requests"], requests_before as u64);
    assert!(detail["legal_continuation"].as_str().is_some());
    let _ = started;
}

#[tokio::test]
async fn group_duration_budget_excludes_real_human_approval_wait_without_active_worker() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let leader = create_bot(&h, "Duration Lead").await;
    let peer = create_bot(&h, "Duration Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Duration Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_duration_secs: Some(2),
                ..Default::default()
            }),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("set duration budget");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Wait excluded".into(),
                    description: "Human approval wait is not active execution.".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(session.clone()),
            },
        )
        .await,
    );
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "duration-network",
            "request_permissions",
            serde_json::json!({"action": "connect to the test endpoint", "network": true}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "duration-inspect",
            "task_inspect",
            serde_json::json!({"action": "get", "task_id": task.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(text_response("Approved write completed."))
        .await;
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Ask me before connecting to the network.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit duration turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let pending = loop {
        let view = expect_bot(
            ask_bots(
                &h.client,
                BotRequest::Get {
                    bot_ref: leader_id.to_string(),
                },
            )
            .await,
        );
        if let Some(item) = view.pending.iter().find(|item| {
            item.session_id == session
                && item.kind == BotInteractionKind::Approval
                && item.state == BotInteractionState::Pending
        }) {
            break item.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "approval never became pending: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    // Wait longer than the whole duration budget while the leader is parked
    // on the human approval and no Worker is executing.
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    let waiting = task_get(&h, &leader_id.to_string(), &task.id).await;
    assert_ne!(
        waiting.state,
        BotTaskState::Blocked,
        "human approval wait must not exhaust the active duration budget: {waiting:?}"
    );
    let waiting_usage = waiting
        .group_budget_usage
        .as_ref()
        .expect("explicit duration usage");
    assert!(!waiting_usage.exhausted, "{waiting_usage:?}");
    assert!(
        waiting_usage.elapsed_secs < 2,
        "waited execution must be excluded: {waiting_usage:?}"
    );
    assert!(
        waiting_usage.wall_secs >= 2,
        "wall time stays visible for transparency: {waiting_usage:?}"
    );
    h.client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending.request_id.clone()),
            decision: leveler_client_protocol::ApprovalDecision::ApproveOnce,
            session_id: session,
        })
        .await
        .expect("approve once");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let view = task_get(&h, &leader_id.to_string(), &task.id).await;
        let snapshot = h
            .client
            .snapshot(&view.execution_session_id.clone().unwrap())
            .await
            .unwrap();
        if snapshot.status != "running"
            && snapshot.pending_interactions.is_empty()
            && view
                .group_budget_usage
                .as_ref()
                .is_some_and(|u| u.usage.requests >= 2)
        {
            assert_ne!(view.state, BotTaskState::Blocked, "{view:?}");
            let usage = view.group_budget_usage.unwrap();
            assert!(!usage.exhausted, "{usage:?}");
            assert!(
                usage.elapsed_secs < 2,
                "approval wait and prompt handling stay under active budget: {usage:?}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "approved turn did not settle: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let _ = started;
}

#[tokio::test]
async fn verification_passed_uses_runtime_verified_records_without_generated_files() {
    Box::pin(check_worker_verification(false)).await;
}

#[tokio::test]
async fn worker_continue_requires_fresh_runtime_verification() {
    Box::pin(check_worker_verification(true)).await;
}

async fn check_worker_verification(continue_after_completion: bool) {
    let _guard = ENV_LOCK.lock().await;
    let ok_command = if cfg!(windows) {
        "cmd /C exit 0"
    } else {
        "sh -c 'exit 0'"
    };
    let fail_command = if cfg!(windows) {
        "cmd /C exit 1"
    } else {
        "sh -c 'exit 1'"
    };
    let mut replies = Vec::new();
    if continue_after_completion {
        replies.push(goal_complete_response("No checks performed yet."));
        replies.push(text_response(
            "Ready for a separate verification assignment.",
        ));
    }
    replies.extend([
        tool_call_response(
            "v-scope",
            "declare_scope",
            serde_json::json!({
                "requirements": [{
                    "kind": "command",
                    "text": "Run the verifier.",
                    "target": ok_command,
                    "source_quote": "Run the verifier."
                }]
            }),
        ),
        tool_call_response(
            "v-check",
            "command",
            serde_json::json!({"command": ok_command, "reason": "Run the verifier."}),
        ),
        tool_call_response(
            "v-done",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "verification command passed",
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": "v-check"}]
                },
                "requirements": [{
                    "id": "R1",
                    "status": "done",
                    "check_call_id": "v-check"
                }]
            }),
        ),
        text_response("Verified."),
    ]);
    let worker_server = MockServer::start(replies).await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Verification Lead").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Verified task", "Pass the real check", vec![]).await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Run verifier",
            if continue_after_completion {
                "Acknowledge the assignment without running any checks."
            } else {
                "Run the verifier."
            },
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let done = if continue_after_completion {
        let initial = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
        assert_eq!(initial.attempt, 1);
        assert_eq!(worker_server.request_count(), 2);
        let first = initial
            .result
            .as_ref()
            .unwrap()
            .verification
            .as_ref()
            .unwrap();
        assert_ne!(first["status"], "verified", "{first}");
        expect_worker(
            ask_bots(
                &h.client,
                BotRequest::WorkerContinue {
                    bot_ref: bot_id.clone(),
                    worker_id: worker.id.clone(),
                    request_id: Some(CommandId::generate()),
                    content: "Run the verifier.".into(),
                },
            )
            .await,
        );
        let done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
        assert_eq!(done.session_id, initial.session_id);
        assert_eq!(done.attempt, 2);
        assert_eq!(done.result.as_ref().unwrap().attempt, 2);
        assert_eq!(worker_server.request_count(), 6);
        done
    } else {
        wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await
    };
    let verification = done
        .result
        .as_ref()
        .and_then(|result| result.verification.as_ref())
        .expect("Runtime verification report");
    assert_eq!(verification["status"], "verified", "{verification}");
    assert_eq!(
        verification["records"][0]["state"], "verified",
        "{verification}"
    );
    assert_eq!(verification["records"][0]["exit_code"], 0, "{verification}");

    // Wrong command does not pass.
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    let wrong = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                update: BotTaskUpdate {
                    acceptance: Some(vec![BotTaskAcceptance {
                        id: "verify".into(),
                        description: "run the exact verified command".into(),
                        check: Some(BotTaskCheck::VerificationPassed {
                            worker_id: Some(worker.id.clone()),
                            command: Some(fail_command.to_string()),
                        }),
                    }]),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: wrong.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("verified"), "{message}");
    assert!(
        message.contains("verified commands in its Runtime report") && message.contains(ok_command),
        "verification mismatch must name the command the Runtime actually verified: {message}"
    );

    // Correct command acceptance completes with no generated file evidence.
    let correct = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: wrong.version,
                update: BotTaskUpdate {
                    acceptance: Some(vec![BotTaskAcceptance {
                        id: "verify".into(),
                        description: "run the verified command".into(),
                        check: Some(BotTaskCheck::VerificationPassed {
                            worker_id: Some(worker.id.clone()),
                            command: Some(ok_command.to_string()),
                        }),
                    }]),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    // A workspace change after settlement invalidates the verification proof.
    let worker_path = PathBuf::from(&done.workspace.path);
    let stray = worker_path.join("tamper.txt");
    std::fs::write(&stray, "tampered\n").unwrap();
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: correct.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("changed after settlement"), "{message}");
    std::fs::remove_file(&stray).unwrap();
    let completed = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: correct.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(completed.state, BotTaskState::Done, "{completed:?}");
    let completion = completed.completion.expect("completion record");
    assert!(
        completion.checks.iter().all(|check| check.passed),
        "{completion:?}"
    );
    assert!(completion.evidence.is_empty());
}

#[tokio::test]
async fn verification_passed_refuses_model_claim_without_runtime_verified_records() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        goal_complete_response("I checked it myself"),
        text_response("Done by model claim."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Claim Lead").await;
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Claimed verification",
        "Only a mechanical report counts",
        vec![BotTaskAcceptance {
            id: "verify".into(),
            description: "needs a verified Runtime report".into(),
            check: Some(BotTaskCheck::VerificationPassed {
                worker_id: None,
                command: None,
            }),
        }],
    )
    .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Claim verifier",
            "Say verification passed without running a check.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let verification = done
        .result
        .as_ref()
        .and_then(|result| result.verification.as_ref())
        .expect("Runtime report exists but is not mechanically verified");
    assert_ne!(verification["status"], "verified", "{verification}");
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("verified"), "{message}");
    let after = task_get(&h, &bot_id, &task.id).await;
    assert_eq!(after.state, BotTaskState::Waiting);
    assert!(after.completion.is_none());
}

#[tokio::test]
async fn worker_deliver_moves_only_declared_settlement_verified_files_with_overwrite_guard() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/fee.py"), "old = 1\n").unwrap();
    std::fs::write(repo_dir.path().join("README.md"), "base\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let base_head = git_out(repo_dir.path(), &["rev-parse", "HEAD"]);
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "wd-write",
            "write",
            serde_json::json!({"path": "src/fee.py", "content": "fee = 7\n"}),
        ),
        tool_call_response(
            "wd-write-link",
            "write",
            serde_json::json!({"path": "src/link.py", "content": "link = 1\n"}),
        ),
        goal_complete_response("wrote declared files"),
        text_response("Wrote declared files."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h =
        harness_with_workspace(repo_dir, main_server, vec![("mockw", "m2", &worker_server)]).await;
    let bot = create_bot(&h, "Delivery Lead").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Deliverable into main".into(),
                    description: "Worker edits isolated worktree; controlled delivery copies it."
                        .into(),
                    acceptance: vec![
                        BotTaskAcceptance {
                            id: "fee".into(),
                            description: "src/fee.py delivered".into(),
                            check: Some(BotTaskCheck::WorkspaceFile {
                                path: "src/fee.py".into(),
                                min_bytes: 1,
                            }),
                        },
                        BotTaskAcceptance {
                            id: "link".into(),
                            description: "src/link.py delivered".into(),
                            check: Some(BotTaskCheck::WorkspaceFile {
                                path: "src/link.py".into(),
                                min_bytes: 1,
                            }),
                        },
                    ],
                    workspace: None,
                    session_id: Some(chat),
                },
            },
        )
        .await,
    );
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Modify fee",
            "Update src/fee.py and src/link.py.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("src/fee.py")).unwrap(),
        "old = 1\n",
        "Worker edits stay isolated until controlled delivery"
    );

    // Undeclared paths cannot be pulled out of the isolated workspace.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::WorkerDeliver {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                worker_id: worker.id.clone(),
                paths: vec!["README.md".into()],
                overwrite: false,
                request_id: Some(CommandId::generate()),
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("not declared"), "{message}");

    // Existing differing target requires explicit overwrite.
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::WorkerDeliver {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                worker_id: worker.id.clone(),
                paths: vec!["src/fee.py".into()],
                overwrite: false,
                request_id: Some(CommandId::generate()),
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("overwrite=true"), "{message}");
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("src/fee.py")).unwrap(),
        "old = 1\n"
    );

    // Symlink targets in the main workspace are refused.
    #[cfg(unix)]
    {
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), h.workspace_path.join("src/link.py")).unwrap();
        let (code, message) = expect_error(
            ask_bots(
                &h.client,
                BotRequest::WorkerDeliver {
                    bot_ref: bot_id.clone(),
                    task_id: task.id.clone(),
                    worker_id: worker.id.clone(),
                    paths: vec!["src/link.py".into()],
                    overwrite: true,
                    request_id: Some(CommandId::generate()),
                    session_id: None,
                },
            )
            .await,
        );
        assert_eq!(code, "blocked", "{message}");
        assert!(message.contains("symlink"), "{message}");
        std::fs::remove_file(h.workspace_path.join("src/link.py")).unwrap();
    }

    let delivered = match ask_bots(
        &h.client,
        BotRequest::WorkerDeliver {
            bot_ref: bot_id.clone(),
            task_id: task.id.clone(),
            worker_id: worker.id.clone(),
            paths: vec!["src/fee.py".into(), "src/link.py".into()],
            overwrite: true,
            request_id: Some(CommandId::generate()),
            session_id: None,
        },
    )
    .await
    {
        BotResponse::WorkerDelivery { delivery } => *delivery,
        other => panic!("expected WorkerDelivery, got {other:?}"),
    };
    assert_eq!(delivered.worker_id, worker.id);
    assert_eq!(delivered.files.len(), 2);
    for file in &delivered.files {
        assert_eq!(file.status, "written");
        assert_eq!(
            &file.sha256,
            done.result
                .as_ref()
                .unwrap()
                .delivery_sha256
                .get(&file.path)
                .expect("Worker settlement digest")
        );
    }
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("src/fee.py")).unwrap(),
        "fee = 7\n"
    );
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("src/link.py")).unwrap(),
        "link = 1\n"
    );
    // Idempotent re-delivery reports already_current and keeps approval out.
    let again = match ask_bots(
        &h.client,
        BotRequest::WorkerDeliver {
            bot_ref: bot_id.clone(),
            task_id: task.id.clone(),
            worker_id: worker.id.clone(),
            paths: vec!["src/fee.py".into()],
            overwrite: false,
            request_id: Some(CommandId::generate()),
            session_id: None,
        },
    )
    .await
    {
        BotResponse::WorkerDelivery { delivery } => *delivery,
        other => panic!("expected WorkerDelivery, got {other:?}"),
    };
    assert_eq!(again.files[0].status, "already_current");

    let completed = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![
                    BotTaskEvidence::Worker {
                        worker_id: worker.id.clone(),
                    },
                    BotTaskEvidence::WorkspaceFile {
                        path: "src/fee.py".into(),
                    },
                ],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(completed.state, BotTaskState::Done, "{completed:?}");
    assert!(
        completed
            .completion
            .unwrap()
            .checks
            .iter()
            .all(|check| check.passed)
    );
    // Controlled delivery never commits or pushes.
    assert_eq!(
        git_out(&h.workspace_path, &["rev-parse", "HEAD"]),
        base_head
    );
    assert!(
        git_out(&h.workspace_path, &["status", "--porcelain"]).contains("src/fee.py"),
        "delivered changes stay as uncommitted workspace edits"
    );
}

#[tokio::test]
async fn multi_worker_same_path_requires_explicit_worker_binding_and_keeps_digests_isolated() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::write(repo_dir.path().join("README.md"), "base\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let server_a = MockServer::start(vec![
        tool_call_response(
            "ma-write",
            "write",
            serde_json::json!({"path": "report.txt", "content": "version-a\n"}),
        ),
        goal_complete_response("wrote A version"),
        text_response("A done."),
    ])
    .await;
    let server_b = MockServer::start(vec![
        tool_call_response(
            "mb-write",
            "write",
            serde_json::json!({"path": "report.txt", "content": "version-b\n"}),
        ),
        goal_complete_response("wrote B version"),
        text_response("B done."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        repo_dir,
        main_server,
        vec![("mocka", "ma", &server_a), ("mockb", "mb", &server_b)],
    )
    .await;
    let bot = create_bot(&h, "Digest Lead").await;
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Two versions",
        "Two Workers write the same path with different bytes.",
        vec![],
    )
    .await;
    let worker_a = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write A",
            "Write report.txt with version-a.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mocka/ma").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let worker_b = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write B",
            "Write report.txt with version-b.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockb/mb").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let done_a = wait_worker_state(&h, &bot_id, &worker_a.id, BotWorkerState::Completed).await;
    let done_b = wait_worker_state(&h, &bot_id, &worker_b.id, BotWorkerState::Completed).await;
    assert_eq!(
        std::fs::read_to_string(Path::new(&done_a.workspace.path).join("report.txt")).unwrap(),
        "version-a\n"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&done_b.workspace.path).join("report.txt")).unwrap(),
        "version-b\n"
    );
    let digest_a = done_a
        .result
        .as_ref()
        .unwrap()
        .delivery_sha256
        .get("report.txt")
        .cloned()
        .expect("A digest");
    let digest_b = done_b
        .result
        .as_ref()
        .unwrap()
        .delivery_sha256
        .get("report.txt")
        .cloned()
        .expect("B digest");
    assert_ne!(digest_a, digest_b);
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    let ambiguous = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                update: BotTaskUpdate {
                    acceptance: Some(vec![BotTaskAcceptance {
                        id: "report".into(),
                        description: "report.txt delivered".into(),
                        check: Some(BotTaskCheck::DeliverableFile {
                            worker_id: None,
                            path: "report.txt".into(),
                            min_bytes: 1,
                        }),
                    }]),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: ambiguous.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("different versions"), "{message}");
    assert!(message.contains("explicit worker_id"), "{message}");

    let bound = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskUpdate {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: ambiguous.version,
                update: BotTaskUpdate {
                    acceptance: Some(vec![BotTaskAcceptance {
                        id: "report".into(),
                        description: "A's report.txt delivered".into(),
                        check: Some(BotTaskCheck::DeliverableFile {
                            worker_id: Some(worker_a.id.clone()),
                            path: "report.txt".into(),
                            min_bytes: 1,
                        }),
                    }]),
                    ..BotTaskUpdate::default()
                },
                session_id: None,
            },
        )
        .await,
    );
    // Tampering with Worker A's settled file fails that explicit check
    // without being rescued by Worker B's matching path.
    let worker_a_path = PathBuf::from(&done_a.workspace.path);
    std::fs::write(worker_a_path.join("report.txt"), "tampered\n").unwrap();
    let (code, message) = expect_error(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: bound.version,
                evidence: vec![BotTaskEvidence::File {
                    worker_id: worker_a.id.clone(),
                    path: "report.txt".into(),
                }],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(
        message.contains("changed after attempt") || message.contains("changed after settlement"),
        "{message}"
    );
    std::fs::write(worker_a_path.join("report.txt"), "version-a\n").unwrap();
    let completed = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: bound.version,
                evidence: vec![BotTaskEvidence::File {
                    worker_id: worker_a.id.clone(),
                    path: "report.txt".into(),
                }],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(completed.state, BotTaskState::Done, "{completed:?}");
    let file = completed
        .completion
        .unwrap()
        .evidence
        .into_iter()
        .find(|item| item.kind == "file")
        .unwrap();
    assert!(file.verified);
    assert_eq!(file.sha256.as_deref(), Some(digest_a.as_str()));
    assert_ne!(file.sha256.as_deref(), Some(digest_b.as_str()));
}

#[tokio::test]
async fn coordinator_leader_without_file_tools_delegates_to_authorized_developer_member() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::write(repo_dir.path().join("README.md"), "base\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "dev-write",
            "write",
            serde_json::json!({"path": "dev.txt", "content": "developer output\n"}),
        ),
        goal_complete_response("wrote dev.txt"),
        text_response("Wrote dev.txt."),
    ])
    .await;
    let main_server = MockServer::start(vec![
        text_response("Delegated to the developer."),
        text_response("Acknowledged."),
        text_response("Acknowledged."),
    ])
    .await;
    let h =
        harness_with_workspace(repo_dir, main_server, vec![("mockw", "m2", &worker_server)]).await;
    let leader = create_bot(&h, "Coordinator").await;
    let member = create_bot(&h, "Developer").await;
    let leader_id = leader.id.clone();
    let member_id = member.id.clone();
    let mut member_config = member.config.clone();
    member_config.model = Some(ModelRef::parse("mockw/m2").unwrap());
    member_config.permission_mode = leveler_client_protocol::PermissionProfile::FullAccess;
    let member = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Update {
                bot_ref: member_id.to_string(),
                expected_version: member.config_version,
                update: leveler_client_protocol::bot::BotUpdate {
                    name: member.name.clone(),
                    description: member.description.clone(),
                    config: member_config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Developer Team".into(),
            members: vec![leader_id.clone(), member_id.clone()],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: [(member_id.clone(), "Implementer".to_string())]
                .into_iter()
                .collect(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: None,
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("leader group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Delegate writing".into(),
                    description: "Coordinator delegates to the developer member.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "dev-file".into(),
                        description: "dev.txt delivered by the Worker".into(),
                        check: Some(BotTaskCheck::DeliverableFile {
                            worker_id: None,
                            path: "dev.txt".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "coordinator-delegate",
            "worker_create",
            serde_json::json!({
                "task_id": task.id.to_string(),
                "group_member_id": member_id.to_string(),
                "title": "Implement dev.txt",
                "brief": "Write dev.txt with the implementation.",
                "required_tools": ["write", "read"]
            }),
        ))
        .await;
    h.main_server
        .push(text_response("Delegated to the developer."))
        .await;
    h.main_server.push(text_response("Acknowledged.")).await;
    h.main_server.push(text_response("Acknowledged.")).await;
    submit_main_turn(&h.client, &session, "Delegate the file work.").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let worker = loop {
        let BotResponse::Workers { workers } = ask_bots(
            &h.client,
            BotRequest::WorkerList {
                bot_ref: leader_id.to_string(),
                task_id: Some(task.id.clone()),
                include_closed: true,
            },
        )
        .await
        else {
            panic!("worker list");
        };
        if let Some(worker) = workers.first()
            && worker.state == BotWorkerState::Completed
        {
            break worker.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "developer Worker did not complete: {workers:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    // The member has Full, but the owner's RequestApproval remains the chain
    // ceiling for the delegated Worker.
    assert_eq!(
        worker.permission_mode,
        leveler_client_protocol::PermissionProfile::RequestApproval,
        "strictest permission mode across owner and member must bind"
    );
    assert!(worker.task_version.is_some());
    let worker_path = PathBuf::from(&worker.workspace.path);
    assert_eq!(
        std::fs::read_to_string(worker_path.join("dev.txt")).unwrap(),
        "developer output\n"
    );
    assert!(
        !h.workspace_path.join("dev.txt").exists(),
        "delegation never auto-copies into the main workspace"
    );
    let waiting =
        wait_task_state(&h, &leader_id.to_string(), &task.id, BotTaskState::Waiting).await;
    let completed = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskComplete {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: waiting.version,
                evidence: vec![BotTaskEvidence::File {
                    worker_id: worker.id.clone(),
                    path: "dev.txt".into(),
                }],
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(completed.state, BotTaskState::Done, "{completed:?}");
    assert!(
        completed
            .completion
            .unwrap()
            .checks
            .iter()
            .all(|check| check.passed)
    );
    assert!(member.accessible_here);
}

#[tokio::test]
async fn group_inspect_roster_projects_member_effective_tools_from_runtime_surface() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let coordinator = create_bot(&h, "Coordinator").await;
    let developer = create_bot(&h, "Developer").await;
    let coordinator_id = coordinator.id.clone();
    let developer_id = developer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Capability Team".into(),
            members: vec![coordinator_id.clone(), developer_id.clone()],
        },
    )
    .await
    else {
        panic!("create group")
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Collaborative,
            leader: None,
            budget: None,
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("update group")
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupOpen {
            group_id: group.id.clone(),
            member: coordinator_id.clone(),
            conversation_id: None,
            placement: None,
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("open group")
    };
    let session = group.sessions[&coordinator_id].clone();
    h.main_server
        .push(tool_call_response(
            "roster-inspect",
            "group_inspect",
            serde_json::json!({"history": false}),
        ))
        .await;
    h.main_server.push(text_response("Roster inspected.")).await;
    submit_main_turn(&h.client, &session, "Inspect the group capabilities.").await;
    let bodies = h.main_server.request_bodies().await;
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    fn any_string_contains(value: &serde_json::Value, needle: &str) -> bool {
        match value {
            serde_json::Value::String(text) => text.contains(needle),
            serde_json::Value::Array(items) => {
                items.iter().any(|item| any_string_contains(item, needle))
            }
            serde_json::Value::Object(map) => {
                map.values().any(|item| any_string_contains(item, needle))
            }
            _ => false,
        }
    }
    assert!(
        any_string_contains(&first, r#""permitted_worker_tools":["#),
        "the group brief roster must project the member's effective tools before the model chooses a target"
    );
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    let result_text = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    let roster: serde_json::Value = serde_json::from_str(result_text).unwrap();
    let member = roster["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == developer_id.as_str())
        .unwrap();
    let member_tools = member["permitted_worker_tools"]
        .as_array()
        .unwrap_or_else(|| panic!("member permitted tools: {roster}"))
        .iter()
        .map(|name| name.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    for shared in ["read", "write", "command"] {
        assert!(
            member_tools.iter().any(|name| name == shared),
            "the roster projects the shared Agent tool {shared}: {roster}"
        );
    }
    for orchestration in [
        "task_inspect",
        "task_manage",
        "worker_create",
        "worker_inspect",
        "worker_control",
        "worker_deliver",
        "group_inspect",
    ] {
        assert!(
            !member_tools.iter().any(|name| name == orchestration),
            "Worker orchestration tool {orchestration} leaked into the roster: {roster}"
        );
    }
    let coordinator_member = roster["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == coordinator_id.as_str())
        .unwrap();
    assert_eq!(
        coordinator_member["permitted_worker_tools"], member["permitted_worker_tools"],
        "equal execution conditions give both members the same projected capability surface: {roster}"
    );
    assert!(member["permission_ceiling"].is_string(), "{roster}");
    assert_eq!(
        roster["eligible_targets"],
        serde_json::json!([developer_id.as_str()]),
        "a member without file tools must still discover eligible specialists: {roster}"
    );
}

#[tokio::test]
async fn required_tools_precheck_blocks_impossible_workers_and_reasoning_only_worker_is_legal() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(
        vec![
            goal_complete_response("Reasoned without file or shell tools."),
            text_response("Reasoned without file or shell tools."),
        ],
        |_| {},
    )
    .await;
    let bot = create_bot(&h, "No File Tools").await;
    let bot_id = bot.id.to_string();
    let task = create_task(&h, &bot_id, "Reasoning task", "pure reasoning", vec![]).await;
    let refused = ask_bots(
        &h.client,
        BotRequest::WorkerCreate {
            bot_ref: bot_id.clone(),
            request_id: Some(CommandId::generate()),
            create: BotWorkerCreate {
                task_id: task.id.clone(),
                title: "Needs missing tool".into(),
                brief: "Requires a capability that does not exist.".into(),
                workspace: BotWorkerWorkspaceRequest::Default,
                model: None,
                read_only: false,
                timeout_secs: None,
                required_tools: vec!["definitely_missing_tool".into()],
            },
        },
    )
    .await;
    let (code, message) = expect_error(refused);
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("definitely_missing_tool"), "{message}");
    assert!(message.contains("required tool"), "{message}");
    // A Worker with the shared surface is now legal: `write` is no longer a
    // Bot-allowlist privilege. The structural read-only restriction still
    // refuses write for a read-only Worker.
    let refused_read_only = ask_bots(
        &h.client,
        BotRequest::WorkerCreate {
            bot_ref: bot_id.clone(),
            request_id: Some(CommandId::generate()),
            create: BotWorkerCreate {
                task_id: task.id.clone(),
                title: "Read only needing write".into(),
                brief: "Read-only Workers cannot write.".into(),
                workspace: BotWorkerWorkspaceRequest::Default,
                model: None,
                read_only: true,
                timeout_secs: None,
                required_tools: vec!["write".into()],
            },
        },
    )
    .await;
    let (code, message) = expect_error(refused_read_only);
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("write"), "{message}");
    assert!(message.contains("required tool"), "{message}");
    let after = task_get(&h, &bot_id, &task.id).await;
    assert!(
        after.workers.is_empty(),
        "precheck must not create a Worker row"
    );
    assert_eq!(
        h.main_server.request_count(),
        0,
        "precheck rejection happens before any Worker model request"
    );
    // Reasoning-only Worker with no required tools is legal.
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Reason only",
            "Think and report without tools.",
            Some(CommandId::generate()),
            None,
            BotWorkerWorkspaceRequest::Default,
            true,
        )
        .await,
    );
    let done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(done.state, BotWorkerState::Completed);
    assert!(h.main_server.request_count() >= 1);
    assert_ne!(Path::new(&done.workspace.path), h.workspace_path.as_path());
}

#[tokio::test]
async fn non_group_task_wakes_route_to_bound_session_and_never_to_arbitrary_home() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        goal_complete_response("first worker done"),
        text_response("First worker done."),
        goal_complete_response("second worker done"),
        text_response("Second worker done."),
    ])
    .await;
    let main_server = MockServer::start(vec![text_response("Wake handled.")]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Wake Router").await;
    let bot_id = bot.id.to_string();
    let first_home = match ask_bots(
        &h.client,
        BotRequest::OpenChat {
            bot_ref: bot_id.clone(),
            session_id: None,
            new_session: true,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("first chat: {other:?}"),
    };
    let bound = match ask_bots(
        &h.client,
        BotRequest::OpenChat {
            bot_ref: bot_id.clone(),
            session_id: None,
            new_session: true,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("second chat: {other:?}"),
    };
    assert_ne!(first_home, bound);
    let bound_task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Bound task".into(),
                    description: "wake belongs to bound session".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(bound.clone()),
                },
            },
        )
        .await,
    );
    let bound_worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &bound_task.id,
            "Bound Worker",
            "Finish.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &bound_worker.id, BotWorkerState::Completed).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&bound).await.unwrap();
        let joined: String = snapshot
            .messages
            .iter()
            .map(|m| m.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("[BOT INTERNAL EVENT]") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bound session never received Worker wake: {joined}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        h.main_server.request_count(),
        1,
        "exactly one wake turn in bound session"
    );
    let other = h.client.snapshot(&first_home).await.unwrap();
    let other_text: String = other
        .messages
        .iter()
        .map(|m| m.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !other_text.contains("[BOT INTERNAL EVENT]"),
        "other home session must not receive task wake"
    );
    assert!(
        other.messages.is_empty(),
        "other home remained untouched: {other:?}"
    );

    // Unbound task with two eligible home sessions has no unambiguous target.
    let unbound_task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Unbound task".into(),
                    description: "must not pick an arbitrary home".into(),
                    acceptance: Vec::new(),
                    workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    session_id: None,
                },
            },
        )
        .await,
    );
    let unbound_worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &unbound_task.id,
            "Unbound Worker",
            "Finish.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    wait_worker_state(&h, &bot_id, &unbound_worker.id, BotWorkerState::Completed).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        h.main_server.request_count(),
        1,
        "unbound task must not wake an arbitrary home session"
    );
    let first = h.client.snapshot(&first_home).await.unwrap();
    assert!(first.messages.is_empty());
}

#[tokio::test]
async fn r7_model_visible_budget_state_is_explicit_only_and_contracts_stay_bounded() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let leader = create_bot(&h, "Measure Lead").await;
    let peer = create_bot(&h, "Measure Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Measure Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: None,
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("update group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
    let unbudgeted = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Unbudgeted".into(),
                    description: "No explicit budget".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "m-unbudgeted",
            "task_inspect",
            serde_json::json!({"action": "get", "task_id": unbudgeted.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(text_response("Inspected unbudgeted."))
        .await;
    submit_main_turn(&h.client, &session, "Inspect the unbudgeted task.").await;
    let bodies = h.main_server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "unbudgeted inspection uses two requests");
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let tool_rows = first["tools"].as_array().expect("tools");
    let mut description_bytes = std::collections::BTreeMap::new();
    let mut schema_bytes = std::collections::BTreeMap::new();
    for name in [
        "task_inspect",
        "task_manage",
        "worker_create",
        "worker_inspect",
        "worker_control",
        "worker_deliver",
    ] {
        let row = tool_rows
            .iter()
            .find(|row| row["function"]["name"] == name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        description_bytes.insert(
            name,
            row["function"]["description"].as_str().unwrap_or("").len(),
        );
        schema_bytes.insert(
            name,
            serde_json::to_string(&row["function"]["parameters"])
                .unwrap()
                .len(),
        );
    }
    assert!(
        description_bytes["task_manage"] <= 800,
        "{description_bytes:?}"
    );
    assert!(
        description_bytes["worker_create"] <= 750,
        "{description_bytes:?}"
    );
    assert!(
        description_bytes["worker_deliver"] <= 500,
        "{description_bytes:?}"
    );
    assert!(!description_bytes.contains_key("NoSuch"), "sanity");
    let unbudgeted_body: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    let unbudgeted_result = unbudgeted_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .expect("tool result");
    let unbudgeted_result: serde_json::Value =
        serde_json::from_str(unbudgeted_result["content"].as_str().unwrap()).unwrap();
    let unbudgeted_task = &unbudgeted_result["task"];
    assert!(
        unbudgeted_task.get("group_budget").is_none()
            && unbudgeted_task.get("group_budget_usage").is_none(),
        "unbudgeted tasks must not leak absent budget/internal fields to the model: {unbudgeted_result}"
    );

    let BotResponse::Group {
        group: budgeted_group,
    } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_model_tokens: Some(9_999_999),
                ..Default::default()
            }),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("set budget");
    };
    let offset = h.main_server.request_bodies().await.len();
    let budgeted = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Budgeted".into(),
                    description: "Explicit budget visible to the model".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    assert_eq!(budgeted_group.budget, budgeted.group_budget);
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "m-budgeted",
            "task_inspect",
            serde_json::json!({"action": "get", "task_id": budgeted.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(text_response("Inspected budgeted."))
        .await;
    submit_main_turn(&h.client, &session, "Inspect the budgeted task.").await;
    let all_bodies = h.main_server.request_bodies().await;
    assert_eq!(
        all_bodies.len(),
        offset + 2,
        "budgeted inspection uses two more requests"
    );
    let budgeted_body: serde_json::Value = serde_json::from_str(&all_bodies[offset + 1]).unwrap();
    let budgeted_result = budgeted_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .expect("tool result");
    let budgeted_result: serde_json::Value =
        serde_json::from_str(budgeted_result["content"].as_str().unwrap()).unwrap();
    let usage = budgeted_result["task"]["group_budget_usage"]
        .as_object()
        .expect("explicit budget usage visible");
    assert_eq!(usage["usage"]["requests"], 1, "{usage:?}");
    for key in ["elapsed_secs", "exhausted"] {
        assert!(usage.contains_key(key), "missing {key}: {usage:?}");
    }
    assert!(
        usage
            .get("exhausted_dimensions")
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty)),
        "no dimension is exhausted yet: {usage:?}"
    );
    let measurement = serde_json::json!({
        "requests": bodies.len(),
        "first_request_body_bytes": bodies[0].len(),
        "action_request_body_bytes": bodies[1].len(),
        "budgeted_turn_request_bytes": all_bodies[offset].len(),
        "budgeted_turn_result_body_bytes": all_bodies[offset + 1].len(),
        "tool_description_bytes": description_bytes,
        "tool_schema_bytes": schema_bytes,
        "unbudgeted_task_inspect_has_budget_keys": false,
        "budgeted_task_inspect_has_budget_usage": true,
    });
    println!(
        "R7_MEASUREMENT {}",
        serde_json::to_string(&measurement).unwrap()
    );
}

#[tokio::test]
async fn group_usage_counts_spawn_agent_child_requests_under_explicit_budget() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    let leader = create_bot(&h, "Subagent Lead").await;
    let peer = create_bot(&h, "Subagent Peer").await;
    let leader_id = leader.id.clone();
    let peer_id = peer.id.clone();
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Subagent Team".into(),
            members: vec![leader_id.clone(), peer_id],
        },
    )
    .await
    else {
        panic!("create group");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name.clone(),
            members: group.members.clone(),
            roles: Default::default(),
            mode: BotGroupMode::Leader,
            leader: Some(leader_id.clone()),
            budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                max_model_requests: Some(20),
                ..Default::default()
            }),
            clear_budget: false,
        },
    )
    .await
    else {
        panic!("set budget");
    };
    let BotResponse::Group { group } = ask_bots(
        &h.client,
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
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: leader_id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Child attributed".into(),
                    description: "Child request counts toward budget".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskStart {
                bot_ref: leader_id.to_string(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: Some(session.clone()),
            },
        )
        .await,
    );
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "sub-bind",
            "task_inspect",
            serde_json::json!({"action": "get", "task_id": task.id.to_string()}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "sub-enable",
            "capability",
            serde_json::json!({"action": "enable", "id": "multi_agent"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "sub-spawn",
            "spawn_agent",
            serde_json::json!({
                "title": "Child probe",
                "task": "Reply with CHILD_OK only.",
                "run_in_background": false
            }),
        ))
        .await;
    h.main_server.push(text_response("CHILD_OK")).await;
    h.main_server
        .push(text_response("Parent done after child."))
        .await;
    submit_main_turn(&h.client, &session, "Delegate a child probe.").await;
    let BotResponse::Group { group: observed } = ask_bots(
        &h.client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group unavailable");
    };
    let row = observed
        .task_usage
        .iter()
        .find(|row| row.task_id == task.id)
        .expect("task usage projection");
    assert_eq!(
        row.usage.requests, 5,
        "4 parent requests + 1 attributed child request: {row:?}"
    );
    assert_eq!(row.usage.unknown_requests, 0, "{row:?}");
    assert!(!row.exhausted, "{row:?}");
}

#[tokio::test]
async fn model_worker_deliver_requires_explicit_overwrite_approval_then_completes() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/fee.py"), "old = 1\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "md-write",
            "write",
            serde_json::json!({"path": "src/fee.py", "content": "fee = 9\n"}),
        ),
        goal_complete_response("wrote fee"),
        text_response("Wrote fee."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h =
        harness_with_workspace(repo_dir, main_server, vec![("mockw", "m2", &worker_server)]).await;
    let bot = create_bot(&h, "Model Delivery").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Model delivery".into(),
                    description: "Model calls worker_deliver".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "fee".into(),
                        description: "src/fee.py delivered".into(),
                        check: Some(BotTaskCheck::WorkspaceFile {
                            path: "src/fee.py".into(),
                            min_bytes: 1,
                        }),
                    }],
                    workspace: None,
                    session_id: Some(chat.clone()),
                },
            },
        )
        .await,
    );
    h.main_server
        .push(text_response("Worker event acknowledged."))
        .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Edit fee",
            "Update src/fee.py.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let completed_worker =
        wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    // Let the automatic Worker-terminal wake turn finish before scripting the
    // explicit delivery turn.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        let event_seen = snapshot
            .messages
            .iter()
            .any(|message| message.text.contains("[BOT INTERNAL EVENT]"));
        if event_seen && snapshot.status != "running" && snapshot.pending_interactions.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Worker wake turn did not settle: {}",
            snapshot.status
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    h.main_server.clear().await;
    h.main_server
        .push(tool_call_response(
            "md-deliver",
            "worker_deliver",
            serde_json::json!({
                "task_id": task.id.to_string(),
                "worker_id": worker.id.to_string(),
                "paths": ["src/fee.py"],
                "overwrite": true
            }),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "md-complete",
            "task_manage",
            serde_json::json!({
                "action": "complete",
                "task_id": task.id.to_string(),
                "expected_version": waiting.version,
                "evidence": [
                    {"kind": "worker", "worker_id": worker.id.to_string()},
                    {"kind": "workspace_file", "path": "src/fee.py"}
                ]
            }),
        ))
        .await;
    h.main_server
        .push(text_response("Delivered and completed."))
        .await;
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: chat.clone(),
            content: "Deliver the file and complete the task.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit delivery turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let pending = loop {
        let view = expect_bot(
            ask_bots(
                &h.client,
                BotRequest::Get {
                    bot_ref: bot_id.clone(),
                },
            )
            .await,
        );
        if let Some(item) = view.pending.iter().find(|item| {
            item.session_id == chat
                && item.kind == BotInteractionKind::Approval
                && item.state == BotInteractionState::Pending
        }) {
            assert_eq!(item.tool.as_deref(), Some("worker_deliver"));
            break item.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "worker_deliver overwrite must request explicit approval: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("src/fee.py")).unwrap(),
        "old = 1\n",
        "file must not change before approval"
    );
    h.client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending.request_id.clone()),
            decision: leveler_client_protocol::ApprovalDecision::ApproveOnce,
            session_id: chat.clone(),
        })
        .await
        .expect("approve overwrite once");
    let done = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Done).await;
    assert_eq!(
        std::fs::read_to_string(h.workspace_path.join("src/fee.py")).unwrap(),
        "fee = 9\n"
    );
    let completion = done.completion.expect("completion");
    assert!(
        completion.checks.iter().all(|check| check.passed),
        "{completion:?}"
    );
    assert!(completion.evidence.iter().all(|item| item.verified));
    let workspace_evidence = completion
        .evidence
        .iter()
        .find(|item| item.kind == "workspace_file")
        .expect("workspace evidence");
    assert_eq!(
        workspace_evidence.sha256.as_deref(),
        Some(
            completed_worker
                .result
                .as_ref()
                .unwrap()
                .delivery_sha256
                .get("src/fee.py")
                .unwrap()
                .as_str()
        )
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let snapshot = h.client.snapshot(&chat).await.unwrap();
        if snapshot.status != "running" && snapshot.pending_interactions.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "delivery turn did not settle"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn worker_assignment_projects_exact_task_acceptance_verification_command() {
    let _guard = ENV_LOCK.lock().await;
    let exact = "python3 -m unittest discover -s tests -v";
    let worker_server = MockServer::start(vec![
        goal_complete_response("did the assigned work"),
        text_response("Done."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let bot = create_bot(&h, "Exact Acceptance Lead").await;
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Exact verification command",
        "Host projects the exact acceptance command to the Worker",
        vec![BotTaskAcceptance {
            id: "verify".into(),
            description: "Runtime verifies the exact test command".into(),
            check: Some(BotTaskCheck::VerificationPassed {
                worker_id: None,
                command: Some(exact.into()),
            }),
        }],
    )
    .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Run verifier",
            "Run the project tests and report the outcome.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let prompt_text = |body: &str| -> String {
        let value: serde_json::Value = serde_json::from_str(body).unwrap();
        value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "system" || message["role"] == "user")
            .map(|message| match &message["content"] {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Array(parts) => parts
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let bodies = worker_server.request_bodies().await;
    let first_prompt = prompt_text(&bodies[0]);
    assert!(
        first_prompt.contains(&format!("\"{exact}\"")),
        "Worker assignment must carry the exact acceptance command as Host-known fact: {first_prompt}"
    );
    assert!(
        first_prompt.contains("verification_passed"),
        "Worker assignment must identify the acceptance check kind: {first_prompt}"
    );

    worker_server
        .push(goal_complete_response("confirmed exact command"))
        .await;
    worker_server.push(text_response("Confirmed.")).await;
    let _continued = expect_worker(
        ask_bots(
            &h.client,
            BotRequest::WorkerContinue {
                bot_ref: bot_id.clone(),
                worker_id: completed.id.clone(),
                request_id: Some(CommandId::generate()),
                content: "Run the exact test command once more and report exit code.".into(),
            },
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let worker = worker_get(&h, &bot_id, &completed.id).await;
        if worker.attempt >= 2 && worker.state == BotWorkerState::Completed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "continued Worker did not settle: {worker:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let bodies = worker_server.request_bodies().await;
    let continuation = bodies
        .iter()
        .map(|body| prompt_text(body))
        .find(|prompt| prompt.contains("Worker continuation (attempt 2)"))
        .expect("continuation request body");
    assert!(
        continuation.contains(&format!("\"{exact}\"")),
        "Worker continuation must also project the exact acceptance command: {continuation}"
    );
}

#[tokio::test]
async fn worker_deliver_projects_post_delivery_task_version_and_blockers() {
    let _guard = ENV_LOCK.lock().await;
    let repo_dir = tempfile::tempdir().unwrap();
    test_git::init_repo(repo_dir.path());
    std::fs::write(repo_dir.path().join("README.md"), "base\n").unwrap();
    test_git::run(repo_dir.path(), &["add", "-A"]);
    test_git::run(repo_dir.path(), &["commit", "-qm", "init"]);
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "pd-write-a",
            "write",
            serde_json::json!({"path": "src/a.txt", "content": "alpha\n"}),
        ),
        tool_call_response(
            "pd-write-b",
            "write",
            serde_json::json!({"path": "src/b.txt", "content": "beta\n"}),
        ),
        goal_complete_response("wrote both declared files"),
        text_response("Wrote both declared files."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h =
        harness_with_workspace(repo_dir, main_server, vec![("mockw", "m2", &worker_server)]).await;
    let bot = create_bot(&h, "Delivery Projection Lead").await;
    let bot_id = bot.id.to_string();
    let chat = open_chat(&h, &bot_id).await;
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Deliver two files".into(),
                    description: "Controlled delivery reports the task state the Host knows."
                        .into(),
                    acceptance: vec![
                        BotTaskAcceptance {
                            id: "a".into(),
                            description: "src/a.txt delivered".into(),
                            check: Some(BotTaskCheck::WorkspaceFile {
                                path: "src/a.txt".into(),
                                min_bytes: 1,
                            }),
                        },
                        BotTaskAcceptance {
                            id: "b".into(),
                            description: "src/b.txt delivered".into(),
                            check: Some(BotTaskCheck::WorkspaceFile {
                                path: "src/b.txt".into(),
                                min_bytes: 1,
                            }),
                        },
                    ],
                    workspace: None,
                    session_id: Some(chat),
                },
            },
        )
        .await,
    );
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Write two files",
            "Create src/a.txt and src/b.txt.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let _done = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let waiting = wait_task_state(&h, &bot_id, &task.id, BotTaskState::Waiting).await;
    let delivered = match ask_bots(
        &h.client,
        BotRequest::WorkerDeliver {
            bot_ref: bot_id.clone(),
            task_id: task.id.clone(),
            worker_id: worker.id.clone(),
            paths: vec!["src/a.txt".into()],
            overwrite: false,
            request_id: Some(CommandId::generate()),
            session_id: None,
        },
    )
    .await
    {
        BotResponse::WorkerDelivery { delivery } => *delivery,
        other => panic!("expected WorkerDelivery, got {other:?}"),
    };
    let encoded = serde_json::to_value(&delivered).unwrap();
    assert_eq!(
        encoded["task_version"],
        serde_json::json!(waiting.version),
        "delivery result must project the task version: {encoded}"
    );
    let blockers = encoded["completion_blockers"]
        .as_array()
        .unwrap_or_else(|| panic!("delivery result must project completion blockers: {encoded}"));
    assert!(
        blockers
            .iter()
            .any(|item| item.as_str().unwrap_or("").contains("src/b.txt")),
        "undelivered declared path must remain projected: {blockers:?}"
    );
    assert!(
        !blockers
            .iter()
            .any(|item| item.as_str().unwrap_or("").contains("src/a.txt")),
        "delivered declared path must no longer be a blocker: {blockers:?}"
    );
    let second = match ask_bots(
        &h.client,
        BotRequest::WorkerDeliver {
            bot_ref: bot_id.clone(),
            task_id: task.id.clone(),
            worker_id: worker.id.clone(),
            paths: vec!["src/b.txt".into()],
            overwrite: false,
            request_id: Some(CommandId::generate()),
            session_id: None,
        },
    )
    .await
    {
        BotResponse::WorkerDelivery { delivery } => *delivery,
        other => panic!("expected WorkerDelivery, got {other:?}"),
    };
    let encoded = serde_json::to_value(&second).unwrap();
    assert_eq!(encoded["completion_blockers"], serde_json::json!([]));
}

async fn query_child_history(
    h: &Harness,
    session: &SessionId,
    child_id: &str,
) -> (Vec<leveler_client_protocol::UiChildHistoryEntry>, bool) {
    let mut events = h.client.subscribe_session(session);
    let query_id = CommandId::generate();
    h.client
        .send(ClientCommand::QueryChildHistory {
            session_id: session.clone(),
            child_id: child_id.to_owned(),
            query_id: Some(query_id.clone()),
        })
        .await
        .expect("send QueryChildHistory");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::ChildHistoryLoaded {
                query_id: Some(answered),
                session_id: answered_session,
                child_id: answered_child,
                entries,
                read_only,
                ..
            })) if answered == query_id
                && answered_session == *session
                && answered_child == child_id =>
            {
                return (entries, read_only);
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("event stream closed while waiting for child history")
            }
            Err(_) => panic!("child history query timed out"),
        }
    }
}

async fn submit_and_wait_child_followup(
    h: &Harness,
    session: &SessionId,
    child_id: &str,
    content: &str,
) -> (
    bool,
    bool,
    String,
    Option<leveler_client_protocol::ChildStop>,
) {
    let mut events = h.client.subscribe_session(session);
    h.client
        .send(ClientCommand::SubmitChildMessage {
            session_id: session.clone(),
            child_id: child_id.to_owned(),
            content: content.to_owned(),
        })
        .await
        .unwrap_or_else(|error| panic!("send SubmitChildMessage: {error}"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let mut accepted = false;
    let mut finished: Option<(bool, String, Option<leveler_client_protocol::ChildStop>)> = None;
    loop {
        if accepted && finished.is_some() {
            break;
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::ChildInputAccepted {
                session_id: answered_session,
                child_id: answered_child,
                text,
                ..
            })) if answered_session == *session
                && answered_child == child_id
                && text == content =>
            {
                accepted = true;
            }
            Ok(Ok(RuntimeEvent::ChildFollowupFinished {
                session_id: finished_session,
                child_id: answered_child,
                ok,
                summary,
                stop,
            })) if finished_session == *session && answered_child == child_id => {
                finished = Some((ok, summary, stop));
            }
            Ok(Ok(RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Error,
                message,
            })) => {
                panic!("runtime error during child follow-up: {message}");
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("event stream closed while waiting for child follow-up")
            }
            Err(_) => {
                panic!("child follow-up timed out: accepted={accepted}, finished={finished:?}");
            }
        }
    }
    let (ok, summary, stop) = finished.expect("follow-up finished");
    (accepted, ok, summary, stop)
}

async fn submit_child_message_retrying(
    h: &Harness,
    session: &SessionId,
    child_id: &str,
    content: &str,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match h
            .client
            .send(ClientCommand::SubmitChildMessage {
                session_id: session.clone(),
                child_id: child_id.to_owned(),
                content: content.to_owned(),
            })
            .await
        {
            Ok(()) => return,
            Err(error)
                if error.to_string().contains("正在进行中")
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::task::yield_now().await;
            }
            Err(error) => panic!("send SubmitChildMessage: {error}"),
        }
    }
}

async fn model_request_attribution(
    h: &Harness,
    session: &SessionId,
    child_id: &str,
) -> (usize, usize) {
    let db = h.app.open_database().await.expect("open database");
    let rows = db.load_for_session(session).await.expect("load requests");
    let child = rows
        .iter()
        .filter(|row| row.agent_id.as_deref() == Some(child_id))
        .count();
    let parent = rows.iter().filter(|row| row.agent_id.is_none()).count();
    (parent, child)
}

async fn assert_child_followup_flow(h: &Harness, session: &SessionId, label: &str) {
    let snapshot = h
        .client
        .snapshot(session)
        .await
        .expect("snapshot after delegation");
    assert_eq!(snapshot.children.len(), 1, "{label}: one delegated child");
    let child = snapshot.children[0].clone();
    let child_id = child.id.clone();
    assert_eq!(
        child.state,
        leveler_client_protocol::UiChildState::Settled,
        "{label}: child settled after delegation: {child:?}"
    );
    assert!(child.ok, "{label}: child result ok: {child:?}");

    let (entries, read_only) = query_child_history(h, session, &child_id).await;
    assert!(
        !read_only,
        "{label}: child has resumable history: {entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.text.contains("Reply with CHILD_FIRST_ANSWER only.")),
        "{label}: child history keeps the original task: {entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.text.contains("CHILD_FIRST_ANSWER")),
        "{label}: child history keeps the original answer: {entries:?}"
    );

    let parent_before = h
        .client
        .snapshot(session)
        .await
        .expect("parent snapshot before follow-up");
    let parent_messages_before = parent_before.messages.len();
    let parent_ordinal_before = parent_before.latest_turn_ordinal;
    let parent_status_before = parent_before.status.clone();
    let (parent_requests_before, child_requests_before) =
        model_request_attribution(h, session, &child_id).await;
    let bodies_before = h.main_server.request_bodies().await.len();

    let (accepted, ok, summary, stop) =
        submit_and_wait_child_followup(h, session, &child_id, "FOLLOW_UP_INPUT_CONTINUE").await;
    assert!(accepted, "{label}: follow-up user message accepted");
    assert!(
        ok,
        "{label}: follow-up completed: summary={summary}, stop={stop:?}"
    );
    assert_eq!(
        stop,
        Some(leveler_client_protocol::ChildStop::Completed),
        "{label}: follow-up terminal: summary={summary}"
    );
    assert!(
        summary.contains("CHILD_FOLLOWUP_ANSWER"),
        "{label}: follow-up summary persisted: {summary}"
    );

    let (entries_after, read_only_after) = query_child_history(h, session, &child_id).await;
    assert!(
        !read_only_after,
        "{label}: child remains writable after follow-up"
    );
    assert!(
        entries_after
            .iter()
            .any(|entry| entry.text.contains("FOLLOW_UP_INPUT_CONTINUE")),
        "{label}: follow-up input persisted in child history: {entries_after:?}"
    );
    assert!(
        entries_after
            .iter()
            .any(|entry| entry.text.contains("CHILD_FOLLOWUP_ANSWER")),
        "{label}: follow-up answer persisted in child history: {entries_after:?}"
    );

    let bodies = h.main_server.request_bodies().await;
    assert_eq!(
        bodies.len(),
        bodies_before + 1,
        "{label}: follow-up uses exactly one provider request"
    );
    let followup_body: serde_json::Value = serde_json::from_str(&bodies[bodies_before]).unwrap();
    let message_text = serde_json::to_string(&followup_body["messages"]).unwrap();
    assert!(
        message_text.contains("Reply with CHILD_FIRST_ANSWER only."),
        "{label}: follow-up request carries original child task: {message_text}"
    );
    assert!(
        message_text.contains("CHILD_FIRST_ANSWER"),
        "{label}: follow-up request carries prior child answer: {message_text}"
    );
    assert!(
        message_text.contains("FOLLOW_UP_INPUT_CONTINUE"),
        "{label}: follow-up request carries new input: {message_text}"
    );

    let parent_after = h
        .client
        .snapshot(session)
        .await
        .expect("parent snapshot after follow-up");
    assert_eq!(
        parent_after.messages.len(),
        parent_messages_before,
        "{label}: follow-up must not merge into parent transcript"
    );
    assert_eq!(
        parent_after.latest_turn_ordinal, parent_ordinal_before,
        "{label}: follow-up must not start a parent turn"
    );
    assert_eq!(
        parent_after.status, parent_status_before,
        "{label}: parent runtime status must not restart"
    );
    assert!(
        parent_after
            .messages
            .iter()
            .all(|message| !message.text.contains("CHILD_FOLLOWUP_ANSWER")),
        "{label}: follow-up answer must not appear in parent messages"
    );

    let (parent_requests_after, child_requests_after) =
        model_request_attribution(h, session, &child_id).await;
    assert_eq!(
        parent_requests_after, parent_requests_before,
        "{label}: follow-up must not issue a parent model request"
    );
    assert_eq!(
        child_requests_after,
        child_requests_before + 1,
        "{label}: follow-up request attributed to the child"
    );

    let db = h.app.open_database().await.expect("open database");
    let rows = db
        .load_by_types(
            session,
            &[
                "sub_agent_started",
                "sub_agent_finished",
                "sub_agent_transcript_appended",
                "sub_agent_followup_started",
                "sub_agent_followup_finished",
            ],
        )
        .await
        .expect("load child events");
    let events: Vec<leveler_engine::EngineEvent> = rows
        .iter()
        .filter_map(|row| leveler_engine::EngineEvent::from_payload(&row.payload).ok())
        .collect();
    let child_id_for_match = child_id.clone();
    let starts = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                leveler_engine::EngineEvent::SubAgentFollowupStarted { id }
                    if *id == child_id_for_match
            )
        })
        .count();
    let finishes = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                leveler_engine::EngineEvent::SubAgentFollowupFinished { id, ok: true, .. }
                    if *id == child_id_for_match
            )
        })
        .count();
    let original_settlements = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                leveler_engine::EngineEvent::SubAgentFinished { id, .. }
                    if *id == child_id_for_match
            )
        })
        .count();
    assert_eq!(
        starts, 1,
        "{label}: one durable follow-up start for the child"
    );
    assert_eq!(
        finishes, 1,
        "{label}: one durable follow-up terminal for the child"
    );
    assert_eq!(
        original_settlements, 1,
        "{label}: original delegation settled once, never re-settled"
    );
    let persisted_answer = events.iter().any(|event| match event {
        leveler_engine::EngineEvent::SubAgentTranscriptAppended { id, messages }
            if *id == child_id_for_match =>
        {
            messages.iter().any(|message| {
                message
                    .content
                    .iter()
                    .any(|part| matches!(part, leveler_model::ContentPart::Text { text } if text.contains("CHILD_FOLLOWUP_ANSWER")))
            })
        }
        _ => false,
    });
    assert!(
        persisted_answer,
        "{label}: follow-up answer persisted as child transcript"
    );

    let settled_child = parent_after
        .children
        .iter()
        .find(|entry| entry.id == child_id_for_match)
        .expect("child projection after follow-up");
    assert_eq!(
        settled_child.state,
        leveler_client_protocol::UiChildState::Settled,
        "{label}: child projection stays settled after follow-up"
    );
    assert!(
        settled_child
            .summary
            .as_deref()
            .is_some_and(|summary| summary.contains("CHILD_FOLLOWUP_ANSWER")),
        "{label}: child projection surfaces follow-up summary: {settled_child:?}"
    );
    let _ = entries;
}

#[tokio::test]
async fn child_followup_continues_normal_agent_child_with_atomic_context() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    h.main_server
        .push(tool_call_response(
            "followup-cap",
            "capability",
            serde_json::json!({"action": "enable", "id": "multi_agent"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "followup-spawn",
            "spawn_agent",
            serde_json::json!({
                "title": "Child follow-up probe",
                "task": "Reply with CHILD_FIRST_ANSWER only.",
                "role": "explorer",
                "run_in_background": false
            }),
        ))
        .await;
    h.main_server
        .push(text_response("CHILD_FIRST_ANSWER"))
        .await;
    h.main_server
        .push(text_response("Parent settled after child."))
        .await;
    h.main_server
        .push(text_response("CHILD_FOLLOWUP_ANSWER"))
        .await;

    let session = h
        .app
        .create_session(&h.main_model, "child followup normal agent")
        .await
        .expect("create normal agent session");
    submit_main_turn(&h.client, &session, "Delegate a child and wait.").await;
    assert_child_followup_flow(&h, &session, "normal agent").await;
}

#[tokio::test]
async fn child_followup_continues_real_bot_chat_child_without_parent_restart() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    h.main_server
        .push(tool_call_response(
            "followup-cap",
            "capability",
            serde_json::json!({"action": "enable", "id": "multi_agent"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "followup-spawn",
            "spawn_agent",
            serde_json::json!({
                "title": "Child follow-up probe",
                "task": "Reply with CHILD_FIRST_ANSWER only.",
                "role": "explorer",
                "run_in_background": false
            }),
        ))
        .await;
    h.main_server
        .push(text_response("CHILD_FIRST_ANSWER"))
        .await;
    h.main_server
        .push(text_response("Parent settled after child."))
        .await;
    h.main_server
        .push(text_response("CHILD_FOLLOWUP_ANSWER"))
        .await;

    let bot = create_bot(&h, "Child Followup Bot").await;
    let bot_id = bot.id.to_string();
    let session = open_chat(&h, &bot_id).await;
    let identity = h
        .client
        .snapshot(&session)
        .await
        .expect("bot chat snapshot")
        .identity;
    assert!(
        identity.is_some_and(|identity| identity.kind == "bot" && identity.id == bot_id),
        "follow-up test must run in a real Bot chat session"
    );
    submit_main_turn(&h.client, &session, "Delegate a child and wait.").await;
    assert_child_followup_flow(&h, &session, "bot chat").await;
}

#[tokio::test]
async fn child_followup_can_be_stopped_and_continued_again() {
    let _guard = ENV_LOCK.lock().await;
    let h = harness(vec![], |_| {}).await;
    h.main_server
        .push(tool_call_response(
            "followup-cap",
            "capability",
            serde_json::json!({"action": "enable", "id": "multi_agent"}),
        ))
        .await;
    h.main_server
        .push(tool_call_response(
            "followup-spawn",
            "spawn_agent",
            serde_json::json!({
                "title": "Child follow-up probe",
                "task": "Reply with CHILD_FIRST_ANSWER only.",
                "role": "explorer",
                "run_in_background": false
            }),
        ))
        .await;
    h.main_server
        .push(text_response("CHILD_FIRST_ANSWER"))
        .await;
    h.main_server
        .push(text_response("Parent settled after child."))
        .await;
    h.main_server
        .push(MockResponse::SilentThenJson {
            silent_ms: 60_000,
            body: "{}".into(),
        })
        .await;

    let session = h
        .app
        .create_session(&h.main_model, "child followup stop")
        .await
        .expect("create normal agent session");
    submit_main_turn(&h.client, &session, "Delegate a child and wait.").await;
    let child_id = {
        let snapshot = h.client.snapshot(&session).await.expect("snapshot");
        let child = snapshot.children.first().expect("delegated child");
        assert_eq!(
            child.state,
            leveler_client_protocol::UiChildState::Settled,
            "child settled before stop test"
        );
        child.id.clone()
    };

    let mut events = h.client.subscribe_session(&session);
    submit_child_message_retrying(&h, &session, &child_id, "FIRST_FOLLOW_UP_TO_STOP").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut accepted = false;
    while !accepted {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::ChildInputAccepted {
                child_id: accepted_child,
                text,
                ..
            })) if accepted_child == child_id && text == "FIRST_FOLLOW_UP_TO_STOP" => {
                accepted = true;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("event stream closed before follow-up input acceptance")
            }
            Err(_) => panic!("follow-up input was not accepted before cancellation"),
        }
    }
    h.client
        .send(ClientCommand::CancelChild {
            session_id: session.clone(),
            child_id: child_id.clone(),
        })
        .await
        .expect("send CancelChild");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let stopped = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::ChildFollowupFinished {
                session_id: finished_session,
                child_id: finished_child,
                ok,
                summary,
                stop,
            })) if finished_session == session && finished_child == child_id => {
                break (ok, summary, stop);
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("event stream closed before follow-up stop")
            }
            Err(_) => panic!("cancelled follow-up did not settle"),
        }
    };
    assert!(
        !stopped.0,
        "cancelled follow-up must not report ok: {stopped:?}"
    );
    assert_eq!(
        stopped.2,
        Some(leveler_client_protocol::ChildStop::Cancelled),
        "cancelled follow-up terminal: {stopped:?}"
    );

    h.main_server.clear().await;
    h.main_server
        .push(text_response("CHILD_FOLLOWUP_AFTER_STOP"))
        .await;
    submit_child_message_retrying(&h, &session, &child_id, "SECOND_FOLLOW_UP_AFTER_STOP").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let refinished = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::ChildFollowupFinished {
                session_id: finished_session,
                child_id: finished_child,
                ok,
                summary,
                stop,
            })) if finished_session == session && finished_child == child_id => {
                break (ok, summary, stop);
            }
            Ok(Ok(RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Error,
                message,
            })) => panic!("runtime error after stopped follow-up: {message}"),
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("event stream closed before second follow-up settled")
            }
            Err(_) => panic!("second follow-up after stop did not settle"),
        }
    };
    assert!(refinished.0, "second follow-up completes: {refinished:?}");
    assert_eq!(
        refinished.2,
        Some(leveler_client_protocol::ChildStop::Completed),
        "second follow-up terminal: {refinished:?}"
    );
    assert!(
        refinished.1.contains("CHILD_FOLLOWUP_AFTER_STOP"),
        "second follow-up summary persisted: {refinished:?}"
    );
    let (entries, read_only) = query_child_history(&h, &session, &child_id).await;
    assert!(!read_only);
    assert!(
        entries
            .iter()
            .any(|entry| entry.text.contains("CHILD_FOLLOWUP_AFTER_STOP")),
        "post-stop follow-up answer persisted: {entries:?}"
    );
    let bodies = h.main_server.request_bodies().await;
    let last: serde_json::Value =
        serde_json::from_str(bodies.last().expect("provider request")).unwrap();
    let message_text = serde_json::to_string(&last["messages"]).unwrap();
    assert!(
        message_text.contains("CHILD_FIRST_ANSWER")
            && message_text.contains("SECOND_FOLLOW_UP_AFTER_STOP"),
        "post-stop follow-up carries prior child context and new input: {message_text}"
    );
}

#[tokio::test]
async fn worker_snapshots_bot_thinking_and_rejects_incompatible_model_override() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        goal_complete_response("worker one done"),
        goal_complete_response("worker two done"),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let h = harness_with_workspace(
        tempfile::tempdir().unwrap(),
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let config_path = h._home.path().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        format!(
            "{text}\n[models.\"think\"]\nprovider = \"mockw\"\nmodel_id = \"wire-think\"\nreasoning = true\nreasoning_style = \"open_ai_effort\"\nsupported_efforts = [\"low\", \"high\"]\nreasoning_effort = \"low\"\n"
        ),
    )
    .unwrap();
    let outcome = h
        .app
        .reload_config(leveler_app::ReloadOrigin::Command, true)
        .await;
    assert!(
        matches!(outcome, leveler_app::ReloadOutcome::Applied(_)),
        "{outcome:?}"
    );
    let m2 = ModelRef::new("mockw", "think");
    let bot = create_bot(&h, "Thinking Worker Lead").await;
    let mut config = bot.config.clone();
    config.model = Some(m2.clone());
    config.thinking = Some(ThinkingLevel::Low);
    let bot = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Update {
                bot_ref: bot.id.to_string(),
                expected_version: bot.config_version,
                update: leveler_client_protocol::bot::BotUpdate {
                    name: bot.name.clone(),
                    description: bot.description.clone(),
                    config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Thinking task",
        "Worker snapshots the Bot Thinking choice",
        vec![],
    )
    .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Thinking worker",
            "Do the thinking work.",
            Some(CommandId::generate()),
            None,
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    let session = completed.session_id.clone().expect("worker session");
    let db = h.app.open_database().await.unwrap();
    // Worker result returns to the owner turn; it must not run a second
    // automatic capture/Dream pass (one capture authority per source).
    let worker_behavior = leveler_storage::SessionRepository::new(&db)
        .automatic_behavior(&session)
        .await
        .unwrap();
    assert_eq!(
        worker_behavior,
        leveler_storage::SessionAutomaticBehavior::disabled()
    );
    let settings = leveler_storage::SessionRepository::new(&db)
        .settings_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settings.thinking.as_deref(), Some("low"));
    let bodies = worker_server.request_bodies().await;
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(
        first["reasoning_effort"], "low",
        "Worker inherited the Bot's Thinking snapshot: {first}"
    );

    // An explicit Worker model override that cannot express the snapshot
    // Thinking is refused before a Worker record is persisted.
    let plain_task = create_task(
        &h,
        &bot_id,
        "Incompatible worker task",
        "must refuse incompatible thinking",
        vec![],
    )
    .await;
    let (code, message) = expect_error(
        create_worker_via_request(
            &h,
            &bot_id,
            &plain_task.id,
            "Plain worker",
            "Do the work.",
            Some(CommandId::generate()),
            Some(h.main_model.clone()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(code, "invalid", "{message}");
    assert!(message.contains("thinking"), "{message}");

    // Editing the Bot later does not rewrite the existing Worker snapshot,
    // while a new Worker captures the new Thinking choice.
    let mut high_config = bot.config.clone();
    high_config.thinking = Some(ThinkingLevel::High);
    expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Update {
                bot_ref: bot.id.to_string(),
                expected_version: bot.config_version,
                update: leveler_client_protocol::bot::BotUpdate {
                    name: bot.name.clone(),
                    description: bot.description.clone(),
                    config: high_config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    let settings = leveler_storage::SessionRepository::new(&db)
        .settings_snapshot(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        settings.thinking.as_deref(),
        Some("low"),
        "existing Worker keeps its creation snapshot"
    );
    let task_two = create_task(
        &h,
        &bot_id,
        "Second thinking task",
        "new Worker uses current Bot thinking",
        vec![],
    )
    .await;
    let worker_two = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task_two.id,
            "High worker",
            "Do more thinking work.",
            Some(CommandId::generate()),
            None,
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let completed_two =
        wait_worker_state(&h, &bot_id, &worker_two.id, BotWorkerState::Completed).await;
    let session_two = completed_two
        .session_id
        .clone()
        .expect("second worker session");
    let settings_two = leveler_storage::SessionRepository::new(&db)
        .settings_snapshot(&session_two)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settings_two.thinking.as_deref(), Some("high"));
    let bodies = worker_server.request_bodies().await;
    let second: serde_json::Value = bodies
        .iter()
        .map(|body| serde_json::from_str::<serde_json::Value>(body).unwrap())
        .find(|body| {
            body["messages"]
                .to_string()
                .contains("Do more thinking work.")
        })
        .expect("second Worker request");
    assert_eq!(second["reasoning_effort"], "high", "{second}");
}

#[tokio::test]
async fn worker_inherits_project_default_when_bot_and_worker_have_no_override() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server =
        MockServer::start(vec![goal_complete_response("project model worker done")]).await;
    let main_server = MockServer::start(vec![]).await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join(".leveler")).unwrap();
    std::fs::write(
        workspace.path().join(".leveler/config.yaml"),
        "model: \"mockw/think\"\n",
    )
    .unwrap();
    let h = harness_with_workspace(
        workspace,
        main_server,
        vec![("mockw", "m2", &worker_server)],
    )
    .await;
    let config_path = h._home.path().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        format!(
            "{text}\n[models.\"think\"]\nprovider = \"mockw\"\nmodel_id = \"wire-think\"\nreasoning = true\nreasoning_style = \"open_ai_effort\"\nsupported_efforts = [\"low\", \"high\"]\nreasoning_effort = \"low\"\nthinking = \"low\"\n"
        ),
    )
    .unwrap();
    let outcome = h
        .app
        .reload_config(leveler_app::ReloadOrigin::Command, true)
        .await;
    assert!(
        matches!(outcome, leveler_app::ReloadOutcome::Applied(_)),
        "{outcome:?}"
    );
    let project_model = ModelRef::new("mockw", "think");
    let bot = expect_bot(
        ask_bots(
            &h.client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Project Default Lead".into(),
                    description: String::new(),
                    soul: Some("# Project Default Lead SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    permission_mode: Some(
                        leveler_client_protocol::PermissionProfile::RequestApproval,
                    ),
                },
            },
        )
        .await,
    );
    assert_eq!(bot.config.model, None, "Bot has no model override");
    assert_eq!(bot.config.thinking, None, "Bot has no Thinking override");
    let bot_id = bot.id.to_string();
    let task = create_task(
        &h,
        &bot_id,
        "Project model task",
        "Worker inherits the project default model",
        vec![],
    )
    .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &bot_id,
            &task.id,
            "Project model worker",
            "Do the project-model work.",
            Some(CommandId::generate()),
            None,
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    assert_eq!(
        worker.model,
        Some(project_model.clone()),
        "Worker creation resolves the task project's default model"
    );
    let completed = wait_worker_state(&h, &bot_id, &worker.id, BotWorkerState::Completed).await;
    assert_eq!(completed.model, Some(project_model));
    let session = completed.session_id.clone().expect("worker session");
    let snapshot = h.client.snapshot(&session).await.unwrap();
    let identity = snapshot.identity.expect("worker session identity");
    assert_eq!(identity.kind, "bot");
    assert_eq!(identity.id, bot_id);
    assert_eq!(identity.worker_id.as_deref(), Some(worker.id.as_str()));
    let bodies = worker_server.request_bodies().await;
    let first: serde_json::Value = serde_json::from_str(
        bodies
            .iter()
            .find(|body| {
                serde_json::from_str::<serde_json::Value>(body)
                    .map(|value| {
                        value["messages"]
                            .to_string()
                            .contains("Do the project-model work.")
                    })
                    .unwrap_or(false)
            })
            .expect("worker request reached the project model server"),
    )
    .unwrap();
    assert_eq!(
        first["model"], "wire-think",
        "Worker request must use the project model: {first}"
    );
    assert_eq!(
        first["reasoning_effort"], "low",
        "inherited Thinking follows the project model configuration: {first}"
    );
    assert!(
        h.main_server.request_bodies().await.is_empty(),
        "Worker must not fall back to the host default model"
    );
}

fn capture_observation_response(statement: &str) -> MockResponse {
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "category": "decisions",
            "basis": "stated",
            "topic_hint": "Delivery",
            "statement": statement,
            "keywords": ["worker"],
            "aliases": [],
            "body": null
        }]
    });
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 20 }
        })
        .to_string(),
    }
}

fn dream_noop_response() -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_dream",
                        "type": "function",
                        "function": {
                            "name": "record_memory_consolidations",
                            "arguments": serde_json::json!({"operations": []}).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 10 }
        })
        .to_string(),
    }
}

fn memory_notes(home: &Path) -> Vec<(String, String)> {
    let root = home.join("mindspace/vault/06-Memory");
    let mut files = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                files.push((
                    path.strip_prefix(home.join("mindspace/vault"))
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    std::fs::read_to_string(&path).unwrap(),
                ));
            }
        }
    }
    files.sort();
    files
}

#[tokio::test]
async fn multi_role_chain_captures_and_dreams_one_source_once() {
    let _guard = ENV_LOCK.lock().await;
    let worker_server = MockServer::start(vec![
        tool_call_response(
            "worker-write",
            "write",
            serde_json::json!({"path": "deliverable.txt", "content": "worker-output\n"}),
        ),
        goal_complete_response("deliverable written"),
        text_response("Worker wrote deliverable.txt and verified it."),
    ])
    .await;
    let main_server = MockServer::start(vec![]).await;
    let home = tempfile::tempdir().unwrap();
    // MindSpace capture refuses ephemeral workspaces; keep the project under
    // the target tmpdir like the other MSM tests.
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let workspace = tempfile::Builder::new()
        .prefix("multi-role-chain-")
        .tempdir_in(&target_tmp)
        .unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-work-key");
        std::env::set_var("LEVELER_MEMORY_TEST_COALESCE_MS", "5000");
    }
    write_home(home.path());
    std::fs::write(
        home.path().join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#,
    )
    .unwrap();
    let main_model = write_provider_model(home.path(), "mock", "m", &main_server.base_url());
    write_provider_model(home.path(), "mockw", "m2", &worker_server.base_url());
    let ms_config = MindSpaceConfig::for_paths(
        home.path().join("mindspace/vault"),
        home.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Multi role chain", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(workspace.path())
    );
    StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        main_model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    let h = Harness {
        workspace_path: workspace.path().to_path_buf(),
        _home: home,
        _workspace: workspace,
        app,
        client,
        main_model,
        main_server,
    };

    // Main conversation and a shared Group conversation for the same Bot.
    let lead = create_bot(&h, "Chain Lead").await;
    let peer = create_bot(&h, "Chain Peer").await;
    let lead_id = lead.id.to_string();
    let chat = open_chat(&h, &lead_id).await;
    let group = match ask_bots(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Chain Team".into(),
            members: vec![lead.id.clone(), peer.id.clone()],
        },
    )
    .await
    {
        BotResponse::Group { group } => group,
        other => panic!("expected Group, got {other:?}"),
    };
    let opened = match ask_bots(
        &h.client,
        BotRequest::GroupOpen {
            group_id: group.id.clone(),
            member: lead.id.clone(),
            conversation_id: None,
            placement: Some(BotSessionPlacement::Project {
                path: h.workspace_path.display().to_string(),
            }),
            new_conversation: false,
        },
    )
    .await
    {
        BotResponse::Group { group } => group,
        other => panic!("expected Group, got {other:?}"),
    };
    let group_session = opened
        .sessions
        .get(&lead.id)
        .expect("group session")
        .clone();
    let db = h.app.open_database().await.unwrap();
    let repo = leveler_storage::SessionRepository::new(&db);
    let group_behavior = repo.automatic_behavior(&group_session).await.unwrap();
    assert!(
        group_behavior.assists && !group_behavior.memory_capture,
        "the shared Group conversation must have one capture authority: {group_behavior:?}"
    );
    let main_behavior = repo.automatic_behavior(&chat).await.unwrap();
    assert!(main_behavior.memory_capture, "{main_behavior:?}");
    drop(db);

    // A real Worker runs its own turn; its result returns to the owner, so its
    // session must not capture a second copy.
    let task = expect_task(
        ask_bots(
            &h.client,
            BotRequest::TaskCreate {
                bot_ref: lead_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Chain deliverable".into(),
                    description: "Worker produces the deliverable".into(),
                    acceptance: vec![],
                    workspace: Some(h.workspace_path.to_string_lossy().into_owned()),
                    session_id: Some(chat.clone()),
                },
            },
        )
        .await,
    );
    // The host wake delivers the Worker result to the owner session as an
    // internal event turn; that turn is not an independent capture source.
    h.main_server
        .push(text_response("Reviewed worker result."))
        .await;
    let worker = expect_worker(
        create_worker_via_request(
            &h,
            &lead_id,
            &task.id,
            "Chain worker",
            "Write deliverable.txt and declare complete.",
            Some(CommandId::generate()),
            Some(ModelRef::parse("mockw/m2").unwrap()),
            BotWorkerWorkspaceRequest::Default,
            false,
        )
        .await,
    );
    let completed = wait_worker_state(&h, &lead_id, &worker.id, BotWorkerState::Completed).await;
    let worker_session = completed.session_id.clone().expect("worker session");
    let db = h.app.open_database().await.unwrap();
    let worker_behavior = leveler_storage::SessionRepository::new(&db)
        .automatic_behavior(&worker_session)
        .await
        .unwrap();
    assert_eq!(
        worker_behavior,
        leveler_storage::SessionAutomaticBehavior::disabled()
    );
    drop(db);
    assert!(
        worker_server
            .request_bodies()
            .await
            .iter()
            .all(|body| !body.contains("record_memory_observations")),
        "Worker turn must not call capture"
    );

    // Let the internal wake turn settle, then a real user turn in the main
    // conversation summarizes the worker result. Capture runs once from that
    // settled conversation.
    let wake_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = h.client.snapshot(&chat).await.ok();
        if snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .messages
                .iter()
                .any(|message| message.text.contains("Reviewed worker result."))
        }) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < wake_deadline,
            "wake summary turn never settled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    wait_turn_admission_released(&h.client, &chat).await;
    // Drop the sticky wake response so the next requests take the new script.
    h.main_server.clear().await;
    let statement = "The Worker produced deliverable.txt for the release.";
    h.main_server
        .push(text_response(
            "Summary: Worker wrote deliverable.txt and verified it.",
        ))
        .await;
    h.main_server
        .push(capture_observation_response(statement))
        .await;
    submit_main_turn(&h.client, &chat, "Summarize the Worker deliverable result.").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if memory_notes(h._home.path())
            .iter()
            .any(|(_, content)| content.contains(statement))
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let bodies = h.main_server.request_bodies().await;
            let snapshot = h.client.snapshot(&chat).await.ok();
            let activity = h.app.memory().activity(chat.as_str());
            panic!(
                "capture never materialized: notes={:?} requests={} bodies={:?} messages={:?} activity={activity:?}",
                memory_notes(h._home.path())
                    .into_iter()
                    .map(|note| note.0)
                    .collect::<Vec<_>>(),
                bodies.len(),
                bodies
                    .iter()
                    .map(|b| &b[..b.len().min(300)])
                    .collect::<Vec<_>>(),
                snapshot.map(|s| s
                    .messages
                    .iter()
                    .map(|m| m.text.chars().take(80).collect::<String>())
                    .collect::<Vec<_>>()),
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let notes = memory_notes(h._home.path());
    assert_eq!(
        notes
            .iter()
            .filter(|(_, content)| content.contains(statement))
            .count(),
        1,
        "one source must produce one memory: {:?}",
        notes.iter().map(|note| &note.0).collect::<Vec<_>>()
    );
    assert_eq!(
        h.main_server
            .request_bodies()
            .await
            .iter()
            .filter(|body| body.contains("record_memory_observations"))
            .count(),
        1,
        "only the main conversation captures the shared source"
    );

    // Dream touches the new note once (noop consolidation); a second pass with
    // no new content makes no model request and duplicates nothing.
    h.main_server.clear().await;
    h.main_server.push(dream_noop_response()).await;
    let query_id = CommandId::generate();
    let mut rx = h.client.subscribe();
    h.client
        .send(ClientCommand::RunMemoryDream {
            session_id: chat.clone(),
            query_id: Some(query_id.clone()),
            batch: false,
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                assert!(result.ok, "manual Dream failed: {result:?}");
                break;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("Dream did not settle: {other:?}"),
        }
    }
    let after_dream_requests = h.main_server.request_count();
    assert_eq!(
        h.main_server
            .request_bodies()
            .await
            .iter()
            .filter(|body| body.contains("record_memory_consolidations"))
            .count(),
        1,
        "one incremental Dream pass processes the new note"
    );
    assert_eq!(
        memory_notes(h._home.path())
            .iter()
            .filter(|(_, content)| content.contains(statement))
            .count(),
        1,
        "Dream must not duplicate the captured fact"
    );

    let query_id = CommandId::generate();
    h.client
        .send(ClientCommand::RunMemoryDream {
            session_id: chat,
            query_id: Some(query_id),
            batch: false,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        h.main_server.request_count(),
        after_dream_requests,
        "Dream with no new content makes no model request"
    );
    assert_eq!(
        memory_notes(h._home.path())
            .iter()
            .filter(|(_, content)| content.contains(statement))
            .count(),
        1
    );
}
