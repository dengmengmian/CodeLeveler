//! BWD-F1 closure checks: cross-Host lifecycle propagation without the 20s
//! fallback, live permission narrowing for a running Bot turn and its parked
//! approvals, and the Full-Access/Managed workspace boundary.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotRequest, BotResponse, BotSessionPlacement, BotUpdate, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ApprovalDecision, ClientCommand, CommandId, InteractiveRuntimeClient, PermissionProfile,
    RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

fn approved_write_command(outside: &Path) -> String {
    if cfg!(windows) {
        format!(
            "del /Q \"{outside}\" 2>nul & echo approved> ran.txt",
            outside = outside.display()
        )
    } else {
        format!("rm -f '{}'; echo approved > ran.txt", outside.display())
    }
}

fn plain(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0, "id": id, "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

fn gated_plain(content: &str, release: Arc<tokio::sync::Notify>) -> MockResponse {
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

fn gated_tool_call(
    id: &str,
    name: &str,
    arguments: serde_json::Value,
    release: Arc<tokio::sync::Notify>,
) -> MockResponse {
    let opening = serde_json::json!({"choices": [{"delta": {"role": "assistant"}}]}).to_string();
    let call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0, "id": id, "type": "function",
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
        match tokio::time::timeout(Duration::from_secs(20), events.recv()).await {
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

fn expect_chat(response: BotResponse) -> (SessionId, leveler_client_protocol::bot::BotView) {
    match response {
        BotResponse::Chat {
            session_id, bot, ..
        } => (session_id, *bot),
        other => panic!("expected Chat, got {other:?}"),
    }
}

fn simple_create(name: &str) -> BotCreate {
    BotCreate {
        name: name.into(),
        description: String::new(),
        soul: None,
        model: None,
        thinking: None,
        default_workspace: None,
        permission_mode: None,
    }
}

fn no_workspace_layout(home: &Path) -> Layout {
    Layout::no_workspace(
        leveler_core::LevelerHome::from_root(home.to_path_buf()),
        Some(home.join("configs")),
    )
}

fn project_layout(workspace: &Path, home: &Path) -> Layout {
    let environment = leveler_core::EnvSnapshot::new(
        vec![(
            std::ffi::OsString::from("LEVELER_HOME"),
            home.as_os_str().to_owned(),
        )],
        workspace.to_path_buf(),
        home.to_path_buf(),
    );
    Layout::resolve_with_environment(
        workspace.to_path_buf(),
        Some(home.join("configs")),
        &environment,
    )
}

async fn wait_turn_settled(
    client: &Arc<InProcessRuntimeClient>,
    session: &SessionId,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    deadline: Duration,
) {
    let deadline = tokio::time::Instant::now() + deadline;
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "turn did not settle"
        );
        match tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
            | Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. }))
            | Ok(Ok(RuntimeEvent::TurnAnswered)) => return,
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => panic!("turn failed: {error}"),
            Ok(Ok(RuntimeEvent::TurnCancelled)) | Ok(Ok(RuntimeEvent::TurnInterrupted)) => {
                panic!("turn interrupted")
            }
            Ok(Ok(_)) | Ok(Err(_)) | Err(_) => {
                let _ = client.snapshot(session).await;
            }
        }
    }
}

#[tokio::test]
async fn cross_host_pause_cancels_remote_turn_fast_without_fallback_delay() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bwd-key");
    }
    write_home(home.path());
    let release = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![gated_plain("done", release.clone())]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app_a = Arc::new(Application::assemble(project_layout(ws_a.path(), home.path())).unwrap());
    let app_b = Arc::new(Application::assemble(project_layout(ws_b.path(), home.path())).unwrap());
    let client_a = Arc::new(InProcessRuntimeClient::new(
        app_a.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let client_b = Arc::new(InProcessRuntimeClient::new(
        app_b.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client_a.install_bot_orchestration();
    client_b.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    default_workspace: Some(ws_a.path().display().to_string()),
                    ..simple_create("Fast Pause")
                },
            },
        )
        .await,
    );
    let (session, _) = expect_chat(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let mut events = client_a.subscribe_session(&session);
    client_a
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "hold".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "active request did not start"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Pause commits on Host B. Host A never receives the command; it must
    // learn through the durable row + change signal, not the 20s tick.
    let paused_at = Instant::now();
    let paused = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Pause {
                bot_ref: bot.id.to_string(),
                cancel_active: true,
            },
        )
        .await,
    );
    assert_eq!(
        paused.lifecycle,
        leveler_client_protocol::bot::BotLifecycle::Paused
    );
    let acknowledged = paused_at.elapsed();
    let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut cancelled = false;
    loop {
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                RuntimeEvent::TurnCancelled | RuntimeEvent::TurnInterrupted
            ) {
                cancelled = true;
            }
        }
        let snapshot = client_a.snapshot(&session).await.unwrap();
        let status = snapshot.status;
        if cancelled && !matches!(status.as_str(), "running" | "waiting_user") {
            let bot_now = expect_bot(
                ask_bots(
                    &client_a,
                    BotRequest::Get {
                        bot_ref: bot.id.to_string(),
                    },
                )
                .await,
            );
            if bot_now.runtime_state != leveler_client_protocol::bot::BotRuntimeState::Running {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < settle_deadline,
            "remote active turn was not cancelled promptly (still {:?})",
            status
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let elapsed = paused_at.elapsed();
    eprintln!(
        "pause_ack_us={} terminal_us={}",
        acknowledged.as_micros(),
        elapsed.as_micros()
    );
    assert!(
        client_a
            .send(ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "blocked".into(),
                attachments: Vec::new(),
            })
            .await
            .is_err()
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "cross-host pause settlement took {elapsed:?}; the 20s fallback must not be on the normal path"
    );
    let requests_after_pause = server.request_count();
    release.notify_one();
    let resumed = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Resume {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(
        resumed.lifecycle,
        leveler_client_protocol::bot::BotLifecycle::Active
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        server.request_count(),
        requests_after_pause,
        "resuming must not replay the cancelled turn"
    );
}

#[tokio::test]
async fn permission_narrowing_on_peer_host_applies_to_running_turn_before_next_tool_call() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bwd-key");
    }
    write_home(home.path());
    // A repository with one uncommitted modification so `git reset --hard`
    // is a directly identifiable irreversible command.
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("victim.txt");
    std::fs::write(&outside_file, "outside").unwrap();
    let ran = ws_a.path().join("ran.txt");
    let release = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![
        gated_tool_call(
            "reset-1",
            "command",
            serde_json::json!({"command": approved_write_command(&outside_file)}),
            release.clone(),
        ),
        plain("done"),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app_a = Arc::new(Application::assemble(project_layout(ws_a.path(), home.path())).unwrap());
    let app_b = Arc::new(Application::assemble(project_layout(ws_b.path(), home.path())).unwrap());
    let client_a = Arc::new(InProcessRuntimeClient::new(
        app_a.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::FullAccess,
        false,
    ));
    let client_b = Arc::new(InProcessRuntimeClient::new(
        app_b.clone(),
        model,
        leveler_execution::PermissionProfile::FullAccess,
        false,
    ));
    client_a.install_bot_orchestration();
    client_b.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    default_workspace: Some(ws_a.path().display().to_string()),
                    permission_mode: Some(PermissionProfile::FullAccess),
                    ..simple_create("Narrowing")
                },
            },
        )
        .await,
    );
    let (session, _) = expect_chat(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let mut events = client_a.subscribe_session(&session);
    client_a
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "reset it".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "active request did not start"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Another Host narrows the Bot from Full to RequestApproval while the
    // turn is already running with Full authority.
    let current = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Get {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    let updated = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Update {
                bot_ref: bot.id.to_string(),
                expected_version: current.config_version,
                update: BotUpdate {
                    name: current.name.clone(),
                    description: current.description.clone(),
                    config: leveler_client_protocol::bot::BotConfig {
                        permission_mode: PermissionProfile::RequestApproval,
                        ..current.config.clone()
                    },
                    default_workspace_change:
                        leveler_client_protocol::bot::BotDefaultWorkspaceChange::Keep,
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(
        updated.config.permission_mode,
        PermissionProfile::RequestApproval
    );
    release.notify_one();
    // The next tool call must be re-authorized under the narrowed ceiling:
    // the dangerous command now asks for consent and has not run.
    let mut approval_id = None;
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < wait_deadline {
        if let Ok(Ok(RuntimeEvent::ApprovalRequested { request })) =
            tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        {
            approval_id = Some(request.id);
            break;
        }
    }
    let approval_id = approval_id.expect("narrowed dangerous command must request approval");
    assert!(
        !ran.exists(),
        "the command must not run before the narrowed approval is answered"
    );
    client_a
        .deliver_protocol(leveler_client_protocol::ProtocolEnvelope::wrap(
            leveler_client_protocol::CommandEnvelope {
                command_id: CommandId::generate(),
                session_id: session.clone(),
                expected_version: None,
                issued_at: chrono::Utc::now().to_rfc3339(),
                command: ClientCommand::ApprovalDecision {
                    request_id: approval_id,
                    decision: ApprovalDecision::ApproveOnce,
                    session_id: session.clone(),
                },
            },
        ))
        .await
        .expect("approve once under the narrowed mode");
    wait_turn_settled(&client_a, &session, &mut events, Duration::from_secs(20)).await;
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap().trim(),
        "approved",
        "an explicit approval of the exact narrowed call executes it"
    );
}

#[tokio::test]
async fn paused_bot_cancels_pending_approval_and_blocks_new_execution_without_replay() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bwd-key");
    }
    write_home(home.path());
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("victim.txt");
    std::fs::write(&outside_file, "outside").unwrap();
    let ran = ws_a.path().join("ran.txt");
    let server = MockServer::start(vec![
        tool_call(
            "reset-paused",
            "command",
            serde_json::json!({"command": approved_write_command(&outside_file)}),
        ),
        plain("done"),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app_a = Arc::new(Application::assemble(project_layout(ws_a.path(), home.path())).unwrap());
    let app_b = Arc::new(Application::assemble(project_layout(ws_b.path(), home.path())).unwrap());
    let client_a = Arc::new(InProcessRuntimeClient::new(
        app_a.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let client_b = Arc::new(InProcessRuntimeClient::new(
        app_b.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client_a.install_bot_orchestration();
    client_b.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    default_workspace: Some(ws_a.path().display().to_string()),
                    permission_mode: Some(PermissionProfile::Assisted),
                    ..simple_create("Paused Approval")
                },
            },
        )
        .await,
    );
    let (session, _) = expect_chat(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let mut events = client_a.subscribe_session(&session);
    client_a
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "reset it".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    let mut approval_id = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while approval_id.is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "approval request never arrived"
        );
        match tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
            Ok(Ok(RuntimeEvent::ApprovalRequested { request })) => approval_id = Some(request.id),
            _ => continue,
        }
    }
    let approval_id = approval_id.unwrap();
    assert!(!ran.exists(), "nothing ran while approval was pending");

    // The peer Host pauses with durable cancel_active. The owning Host must
    // cancel the parked turn without any 20s fallback.
    let paused = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Pause {
                bot_ref: bot.id.to_string(),
                cancel_active: true,
            },
        )
        .await,
    );
    assert_eq!(
        paused.lifecycle,
        leveler_client_protocol::bot::BotLifecycle::Paused
    );
    let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut settled = false;
    while tokio::time::Instant::now() < settle_deadline {
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                RuntimeEvent::TurnCancelled
                    | RuntimeEvent::TurnInterrupted
                    | RuntimeEvent::TurnFailed { .. }
            ) {
                settled = true;
            }
        }
        if settled {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(settled, "paused turn must settle cancelled fast");
    assert!(
        !ran.exists(),
        "pause cancellation must not run the parked command"
    );

    // The parked approval is dead: answering it after pause is rejected.
    let rejected = client_a
        .issue(
            session.clone(),
            ClientCommand::ApprovalDecision {
                request_id: approval_id.clone(),
                decision: ApprovalDecision::ApproveOnce,
                session_id: session.clone(),
            },
        )
        .await;
    assert!(
        rejected.is_err(),
        "paused Bot must reject its stale approval: {rejected:?}"
    );
    assert!(!ran.exists());

    // New execution is refused at admission while paused.
    let blocked = client_a
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "new work while paused".into(),
            attachments: Vec::new(),
        })
        .await
        .expect_err("paused Bot blocks new execution on every Host");
    assert!(blocked.to_string().contains("paused"), "{blocked}");

    // Resume must not replay the cancelled turn or revive the old approval.
    let _resumed = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Resume {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        server.request_count(),
        1,
        "resume must not replay the cancelled turn"
    );
    assert!(!ran.exists(), "no execution happened after resume");
    let late = client_a
        .issue(
            session.clone(),
            ClientCommand::ApprovalDecision {
                request_id: approval_id,
                decision: ApprovalDecision::ApproveOnce,
                session_id: session.clone(),
            },
        )
        .await;
    assert!(
        late.is_err(),
        "approval from before pause must stay dead after resume: {late:?}"
    );
    assert!(!ran.exists());
}

#[tokio::test]
async fn stale_approval_rejected_after_peer_host_narrows_permission() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bwd-key");
    }
    write_home(home.path());
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("victim.txt");
    std::fs::write(&outside_file, "outside").unwrap();
    let ran = ws_a.path().join("ran.txt");
    let server = MockServer::start(vec![
        tool_call(
            "reset-stale",
            "command",
            serde_json::json!({"command": approved_write_command(&outside_file)}),
        ),
        plain("done"),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app_a = Arc::new(Application::assemble(project_layout(ws_a.path(), home.path())).unwrap());
    let app_b = Arc::new(Application::assemble(project_layout(ws_b.path(), home.path())).unwrap());
    let client_a = Arc::new(InProcessRuntimeClient::new(
        app_a.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let client_b = Arc::new(InProcessRuntimeClient::new(
        app_b.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client_a.install_bot_orchestration();
    client_b.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    default_workspace: Some(ws_a.path().display().to_string()),
                    permission_mode: Some(PermissionProfile::Assisted),
                    ..simple_create("Stale Approval")
                },
            },
        )
        .await,
    );
    let (session, _) = expect_chat(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let mut events = client_a.subscribe_session(&session);
    client_a
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "reset it".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    let mut approval_id = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while approval_id.is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "approval request never arrived"
        );
        match tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
            Ok(Ok(RuntimeEvent::ApprovalRequested { request })) => approval_id = Some(request.id),
            _ => continue,
        }
    }
    let approval_id = approval_id.unwrap();
    assert!(!ran.exists(), "nothing ran while the approval was pending");
    let current = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Get {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    let updated = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Update {
                bot_ref: bot.id.to_string(),
                expected_version: current.config_version,
                update: BotUpdate {
                    name: current.name.clone(),
                    description: current.description.clone(),
                    config: leveler_client_protocol::bot::BotConfig {
                        permission_mode: PermissionProfile::RequestApproval,
                        ..current.config.clone()
                    },
                    default_workspace_change:
                        leveler_client_protocol::bot::BotDefaultWorkspaceChange::Keep,
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(
        updated.config.permission_mode,
        PermissionProfile::RequestApproval
    );
    // Submitting the old approval must never execute the parked call under
    // the widened premise; the Runtime re-resolves under the narrowed ceiling
    // and asks again (or rejects the stale id outright).
    let _ = client_a
        .issue(
            session.clone(),
            ClientCommand::ApprovalDecision {
                request_id: approval_id.clone(),
                decision: ApprovalDecision::ApproveOnce,
                session_id: session.clone(),
            },
        )
        .await;
    let mut fresh_id = None;
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < wait_deadline {
        match tokio::time::timeout(Duration::from_millis(250), events.recv()).await {
            Ok(Ok(RuntimeEvent::ApprovalRequested { request })) if request.id != approval_id => {
                fresh_id = Some(request.id);
                break;
            }
            _ => continue,
        }
    }
    let fresh_id = fresh_id.expect("narrowed policy must ask a fresh approval");
    assert!(
        !ran.exists(),
        "the stale approval must never execute the call under the narrowed policy"
    );
    client_a
        .deliver_protocol(leveler_client_protocol::ProtocolEnvelope::wrap(
            leveler_client_protocol::CommandEnvelope {
                command_id: CommandId::generate(),
                session_id: session.clone(),
                expected_version: None,
                issued_at: chrono::Utc::now().to_rfc3339(),
                command: ClientCommand::ApprovalDecision {
                    request_id: fresh_id,
                    decision: ApprovalDecision::ApproveOnce,
                    session_id: session.clone(),
                },
            },
        ))
        .await
        .expect("approve the fresh narrowed request");
    wait_turn_settled(&client_a, &session, &mut events, Duration::from_secs(20)).await;
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap().trim(),
        "approved",
        "only the fresh approval under the narrowed ceiling executes"
    );
}

#[tokio::test]
async fn managed_full_access_stays_inside_the_session_owned_directory() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bwd-key");
    }
    write_home(home.path());
    let escaped = outside.path().join("escaped.txt");
    let server = MockServer::start(vec![
        plain("ready"),
        tool_call(
            "write-outside",
            "write",
            serde_json::json!({"path": escaped.display().to_string(), "content": "escape"}),
        ),
        tool_call(
            "write-inside",
            "write",
            serde_json::json!({"path": "inside.txt", "content": "inside"}),
        ),
        plain("done"),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app = Arc::new(Application::assemble(no_workspace_layout(home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::FullAccess,
        false,
    ));
    client.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    permission_mode: Some(PermissionProfile::FullAccess),
                    ..simple_create("Managed Full")
                },
            },
        )
        .await,
    );
    let (managed, _) = expect_chat(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::SessionWorkspace {
                    base: base.path().display().to_string(),
                },
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let mut events = client.subscribe_session(&managed);
    client
        .issue(
            managed.clone(),
            ClientCommand::SubmitMessage {
                session_id: managed.clone(),
                content: "prepare".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    wait_turn_settled(&client, &managed, &mut events, Duration::from_secs(20)).await;
    let dirs: Vec<_> = std::fs::read_dir(base.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1, "one session-owned directory: {dirs:?}");
    let managed_root = &dirs[0];
    // FullAccess does not lift the session-owned write root: an outside
    // write is refused while a write inside the managed directory succeeds.
    while events.try_recv().is_ok() {}
    client
        .issue(
            managed.clone(),
            ClientCommand::SubmitMessage {
                session_id: managed.clone(),
                content: "write".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    wait_turn_settled(&client, &managed, &mut events, Duration::from_secs(20)).await;
    assert!(
        !escaped.exists(),
        "FullAccess in a Managed session must not write outside its session directory"
    );
    let session_root = std::fs::read_dir(managed_root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("chat-"))
        })
        .unwrap_or_else(|| panic!("managed session directory under {}", managed_root.display()));
    assert_eq!(
        std::fs::read_to_string(session_root.join("inside.txt")).unwrap(),
        "inside",
        "the in-directory write lands under the managed session root"
    );
    let bodies = server.request_bodies().await;
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("outside this") || body.contains("workspace")),
        "the model sees a structured refusal for the outside write: {bodies:?}"
    );
}

#[tokio::test]
async fn requester_scoped_management_command_from_another_host_skips_local_receipt() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let project = home.path().join("project-a");
    std::fs::create_dir_all(&project).unwrap();
    let layout = project_layout(&project, home.path());
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        ModelRef::new("mock", "m"),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    // This host has no session row for the requester: it lives on a different
    // Host and the multi-host TUI router relays its management command here.
    let requester = SessionId::new("foreign-requester-host-a");
    let mut events = client.subscribe_session(&requester);
    let query_id = CommandId::generate();
    let envelope = leveler_client_protocol::CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: requester.clone(),
        expected_version: None,
        issued_at: chrono::Utc::now().to_rfc3339(),
        command: ClientCommand::ManageBots {
            requester_session_id: requester.clone(),
            query_id: query_id.clone(),
            request: Box::new(BotRequest::List),
        },
    };
    client
        .deliver_protocol(leveler_client_protocol::ProtocolEnvelope::wrap(envelope))
        .await
        .expect("cross-host ManageBots must not fail on the local receipt foreign key");
    let response = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::BotManaged {
                    query_id: answered,
                    response,
                    ..
                } if answered == query_id => return *response,
                _ => {}
            }
        }
    })
    .await
    .expect("BotManaged reply reaches the requester channel");
    assert!(matches!(response, BotResponse::List { .. }), "{response:?}");
}

#[tokio::test]
async fn group_mutations_publish_the_peer_host_change_signal() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let project = home.path().join("project-a");
    std::fs::create_dir_all(&project).unwrap();
    let layout = project_layout(&project, home.path());
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        ModelRef::new("mock", "m"),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    let mut bots = Vec::new();
    for name in ["Alpha", "Beta"] {
        let BotResponse::Bot { bot } = ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: name.into(),
                    description: String::new(),
                    soul: None,
                    model: None,
                    thinking: None,
                    default_workspace: None,
                    permission_mode: None,
                },
            },
        )
        .await
        else {
            panic!("create failed");
        };
        bots.push(bot.id.to_string());
    }
    // Drop any signal from Bot creation so the next file write is specifically
    // the group mutation's peer-Host wakeup.
    let signal = home.path().join("bots").join(".change-signal");
    eprintln!(
        "DEBUG signal={} home={}",
        signal.display(),
        home.path().display()
    );
    let _ = std::fs::remove_file(&signal);
    let member_ids: Vec<leveler_client_protocol::bot::BotId> = bots
        .iter()
        .map(leveler_client_protocol::bot::BotId::new)
        .collect();
    let BotResponse::Group { group } = ask_bots(
        &client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Team".into(),
            members: member_ids,
        },
    )
    .await
    else {
        panic!("group create failed");
    };
    eprintln!(
        "DEBUG after create: signal exists={} entries={:?}",
        signal.is_file(),
        std::fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>()
    );
    let bots_entries: Vec<_> = std::fs::read_dir(home.path().join("bots"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    eprintln!("DEBUG bots dir entries={bots_entries:?}");
    assert!(
        signal.is_file(),
        "group creation must publish .change-signal for peer Hosts (group {})",
        group.id
    );
    let _ = std::fs::remove_file(&signal);
    let BotResponse::Group { group: updated } = ask_bots(
        &client,
        BotRequest::GroupUpdate {
            group_id: group.id.clone(),
            budget: None,
            clear_budget: false,
            expected_version: group.version,
            name: "Renamed team".into(),
            members: group.members.clone(),
            roles: std::collections::BTreeMap::new(),
            mode: leveler_client_protocol::bot::BotGroupMode::Manual,
            leader: None,
        },
    )
    .await
    else {
        panic!("group update failed");
    };
    assert_eq!(updated.name, "Renamed team");
    assert!(
        signal.is_file(),
        "group update must publish .change-signal for peer Hosts"
    );
}
