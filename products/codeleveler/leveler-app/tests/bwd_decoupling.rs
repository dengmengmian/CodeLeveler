//! Bot Workspace Decoupling integration checks: legacy store protection,
//! zero-input projectless execution and tool surface, managed sessions,
//! multi-project global Groups and projectless automation/schedule targets.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotDefaultWorkspaceChange, BotExecutionTarget, BotRequest, BotResponse,
    BotSessionPlacement, BotUpdate, BotWorkspaceKind, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::bot_automation::{
    BotAutomationBudget, BotAutomationCreate, BotAutomationTrigger,
};
use leveler_client_protocol::bot_work::{BotTaskCreate, BotWorkerCreate};
use leveler_client_protocol::schedule::{ScheduleRequest, ScheduleResponse, ScheduleTriggerWire};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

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

fn expect_task(response: BotResponse) -> leveler_client_protocol::bot_work::BotTaskView {
    match response {
        BotResponse::Task { task } => *task,
        other => panic!("expected Task, got {other:?}"),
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

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error, got {other:?}"),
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

async fn submit(client: &Arc<InProcessRuntimeClient>, session: &SessionId, text: &str) {
    let mut events = client.subscribe_session(session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: text.into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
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
            Ok(Ok(_)) | Ok(Err(_)) | Err(_) => continue,
        }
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

#[tokio::test]
async fn legacy_bot_store_is_rejected_without_modification_and_chat_still_works() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let server = MockServer::start(vec![]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    std::fs::create_dir_all(home.path().join("bots")).unwrap();
    let legacy_path = home.path().join("bots/bots.db");
    {
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY, name TEXT NOT NULL);
             INSERT INTO bots(id,name) VALUES('legacy','Old Bot');",
        )
        .unwrap();
    }
    let before = std::fs::read(&legacy_path).unwrap();
    let layout = no_workspace_layout(home.path());
    let app = Arc::new(Application::assemble(layout.clone()).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let (code, message) = expect_error(ask_bots(&client, BotRequest::List).await);
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("legacy Bot store"), "{message}");
    assert!(message.contains("not migrated automatically"), "{message}");
    assert_eq!(
        std::fs::read(&legacy_path).unwrap(),
        before,
        "legacy bytes untouched"
    );
    // Ordinary non-Bot Chat still works on the same home.
    let session = app.create_session(&model, "ordinary chat").await.unwrap();
    assert!(matches!(
        client.snapshot(&session).await,
        Ok(snapshot) if snapshot.identity.is_none()
    ));
    assert_eq!(std::fs::read(&legacy_path).unwrap(), before);
}

#[tokio::test]
async fn zero_input_projectless_chat_hides_file_tools_and_full_access_cannot_write() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bwd-key");
    }
    write_home(home.path());
    let escape = tempfile::tempdir().unwrap();
    let target = escape.path().join("escaped.txt");
    let server = MockServer::start(vec![
        plain("Hello from a projectless Bot."),
        tool_call(
            "try-write",
            "write",
            serde_json::json!({"path": target.display().to_string(), "content": "no"}),
        ),
        plain("I cannot write files without a project or session workspace."),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let layout = no_workspace_layout(home.path());
    let app = Arc::new(Application::assemble(layout.clone()).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();

    // Zero required input: no name beyond the host default? Name is always
    // required by the wire, but no project, default, tools or model fields.
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: simple_create("Helper"),
            },
        )
        .await,
    );
    assert_eq!(bot.config.default_workspace, None);
    assert_eq!(
        bot.config.permission_mode,
        PermissionProfile::RequestApproval
    );
    // Capability parity: Bots carry no separate tool allowlist; capabilities
    // come from the shared Agent surface.
    assert!(
        bot.accessible_here,
        "the no-project Host serves no-default Bots"
    );

    let (session, _) = expect_chat(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: false,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let snapshot = client.snapshot(&session).await.unwrap();
    assert_eq!(snapshot.repository, None);
    assert_eq!(snapshot.identity.unwrap().id, bot.id.as_str());
    submit(&client, &session, "Hello").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1);
    assert!(
        !bodies[0].contains("\"name\":\"write\""),
        "write hidden from projectless model surface"
    );
    assert!(
        !bodies[0].contains("\"name\":\"command\""),
        "shell hidden from projectless model surface"
    );
    assert!(
        !bodies[0].contains("\"name\":\"read\""),
        "file read hidden from projectless model surface"
    );
    assert!(
        !home.path().join("projects").exists()
            || std::fs::read_dir(home.path().join("projects"))
                .unwrap()
                .next()
                .is_none()
    );

    // A projectless Bot explicitly granted Full-Access still has no project
    // file tools and cannot escape through a forged tool call.
    let full = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    permission_mode: Some(PermissionProfile::FullAccess),
                    ..simple_create("Full Projectless")
                },
            },
        )
        .await,
    );
    let (full_session, _) = expect_chat(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: full.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Projectless,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    submit(&client, &full_session, "Write a file.").await;
    assert!(
        !target.exists(),
        "Full-Access projectless Bot cannot write a project file"
    );
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 3);
    assert!(
        !bodies[1].contains("\"name\":\"write\""),
        "Full-Access does not bypass missing workspace"
    );

    // A projectless Task is first-class; file/command Workers are refused
    // before creating a Worker or making a provider request.
    let task_response = ask_bots(
        &client,
        BotRequest::TaskCreate {
            bot_ref: bot.id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotTaskCreate {
                title: "Projectless task".into(),
                description: "Think and report".into(),
                acceptance: Vec::new(),
                workspace: None,
                session_id: None,
            },
        },
    )
    .await;
    let BotResponse::Task { task } = task_response else {
        panic!("expected Task, got {task_response:?}");
    };
    assert_eq!(task.workspace_kind, BotWorkspaceKind::Projectless);
    assert_eq!(task.workspace, None);
    let requests_before = server.request_count();
    let (code, message) = expect_error(
        ask_bots(
            &client,
            BotRequest::WorkerCreate {
                bot_ref: bot.id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotWorkerCreate {
                    task_id: task.id.clone(),
                    title: "Worker".into(),
                    brief: "Write a file".into(),
                    workspace: Default::default(),
                    model: None,
                    read_only: false,
                    timeout_secs: None,
                    required_tools: Vec::new(),
                },
            },
        )
        .await,
    );
    assert!(
        matches!(code.as_str(), "blocked" | "invalid"),
        "{code}: {message}"
    );
    assert_eq!(
        server.request_count(),
        requests_before,
        "no provider request for refused Worker"
    );
    let (code, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::TaskComplete {
                bot_ref: bot.id.to_string(),
                task_id: task.id.clone(),
                expected_version: task.version,
                evidence: Vec::new(),
                user_acceptance: false,
                session_id: None,
            },
        )
        .await,
    );
    assert_eq!(
        code, "blocked",
        "model/userless completion cannot claim Done"
    );
}

#[tokio::test]
async fn managed_session_workspace_is_distinct_from_projects_and_stays_session_owned() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let server = MockServer::start(vec![plain("ready")]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let base = tempfile::tempdir().unwrap();
    let layout = no_workspace_layout(home.path());
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: simple_create("Managed Helper"),
            },
        )
        .await,
    );
    let base_path = base.path().to_string_lossy().into_owned();
    let (managed, view) = expect_chat(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::SessionWorkspace {
                    base: base_path.clone(),
                },
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let session = view
        .sessions
        .iter()
        .find(|s| s.session_id == managed)
        .unwrap();
    assert_eq!(session.workspace_kind, BotWorkspaceKind::Managed);
    assert_eq!(session.workspace, None);
    let snapshot = client.snapshot(&managed).await.unwrap();
    assert_eq!(snapshot.repository, None);
    // Managed directories are prepared on the first turn, not earlier.
    submit(&client, &managed, "hello").await;
    // A managed session owns a session-specific directory under the chosen
    // base, rather than becoming a formal project or the base itself.
    let entries: Vec<_> = std::fs::read_dir(base.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "exactly one session-owned directory: {entries:?}"
    );
    assert_ne!(entries[0], std::ffi::OsString::from(managed.as_str()));
    assert!(
        !home.path().join("state/projects").exists()
            || std::fs::read_dir(home.path().join("state/projects"))
                .unwrap()
                .next()
                .is_none(),
        "managed session does not register a project store"
    );
    // A projectless session with the same bot remains a separate context.
    let (plain, _) = expect_chat(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Projectless,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    assert_ne!(plain, managed);
    // Reopening the managed session by id works with its durable context and
    // no new session is created.
    let (reopened, view) = expect_chat(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: Some(managed.clone()),
                new_session: false,
                placement: BotSessionPlacement::Default,
                request_id: None,
            },
        )
        .await,
    );
    assert_eq!(reopened, managed);
    assert_eq!(view.sessions.len(), 2);
}

#[tokio::test]
async fn global_group_owns_isolated_conversations_across_projects_and_projectless() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let server = MockServer::start(vec![]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let configs = Some(home.path().join("configs"));
    let layout_a = Layout::resolve(ws_a.path().to_path_buf(), configs.clone());
    let layout_b = Layout::resolve(ws_b.path().to_path_buf(), configs.clone());
    let layout_none = Layout::no_workspace(
        leveler_core::LevelerHome::resolve(leveler_core::environment()),
        configs,
    );
    let app_a = Arc::new(Application::assemble(layout_a.clone()).unwrap());
    let app_b = Arc::new(Application::assemble(layout_b.clone()).unwrap());
    let app_none = Arc::new(Application::assemble(layout_none).unwrap());
    let client_a = Arc::new(InProcessRuntimeClient::new(
        app_a.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let client_b = Arc::new(InProcessRuntimeClient::new(
        app_b.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let client_none = Arc::new(InProcessRuntimeClient::new(
        app_none.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    let mut bots = Vec::new();
    for (client, name, default) in [
        (&client_a, "Alpha", Some(ws_a.path().display().to_string())),
        (&client_b, "Beta", Some(ws_b.path().display().to_string())),
        (&client_none, "Gamma", None),
    ] {
        let mut create = simple_create(name);
        create.default_workspace = default;
        bots.push(expect_bot(
            ask_bots(
                client,
                BotRequest::Create {
                    request_id: Some(CommandId::generate()),
                    create,
                },
            )
            .await,
        ));
    }
    let ids: Vec<_> = bots.iter().map(|b| b.id.clone()).collect();
    // Global Group creation: default projects differ and Gamma has none.
    let BotResponse::Group { group } = ask_bots(
        &client_a,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Cross Project Team".into(),
            members: ids.clone(),
        },
    )
    .await
    else {
        panic!("group create");
    };
    assert_eq!(group.members.len(), 3);
    let place_a = BotSessionPlacement::Project {
        path: ws_a.path().display().to_string(),
    };
    let place_b = BotSessionPlacement::Project {
        path: ws_b.path().display().to_string(),
    };
    let open =
        |group_id: &str, member: &str, placement: BotSessionPlacement| BotRequest::GroupOpen {
            group_id: group_id.into(),
            member: member.into(),
            conversation_id: None,
            placement: Some(placement),
            new_conversation: false,
        };
    let BotResponse::Group { group: group_a } =
        ask_bots(&client_a, open(&group.id, ids[0].as_str(), place_a.clone())).await
    else {
        panic!("open A")
    };
    let BotResponse::Group { group: group_b } =
        ask_bots(&client_b, open(&group.id, ids[1].as_str(), place_b.clone())).await
    else {
        panic!("open B")
    };
    let BotResponse::Group { group: group_none } = ask_bots(
        &client_none,
        open(&group.id, ids[2].as_str(), BotSessionPlacement::Projectless),
    )
    .await
    else {
        panic!("open none")
    };
    let session_a = group_a.sessions[&ids[0]].clone();
    let session_b = group_b.sessions[&ids[1]].clone();
    let session_none = group_none.sessions[&ids[2]].clone();
    assert_ne!(session_a, session_b);
    assert_ne!(session_a, session_none);
    assert_ne!(session_b, session_none);
    let conv_a = group_a
        .conversations
        .iter()
        .find(|c| c.member_sessions.get(&ids[0]) == Some(&session_a))
        .expect("conv A");
    let conv_b = group_b
        .conversations
        .iter()
        .find(|c| c.member_sessions.get(&ids[1]) == Some(&session_b))
        .expect("conv B");
    assert_ne!(conv_a.id, conv_b.id);
    assert_eq!(
        conv_a.source_id,
        layout_a.database_path().display().to_string()
    );
    assert_eq!(
        conv_b.source_id,
        layout_b.database_path().display().to_string()
    );

    // A conversation cannot be opened through a Host that does not own its
    // fixed execution context, even with explicit placement mismatching it.
    let (code, message) = expect_error(
        ask_bots(
            &client_b,
            BotRequest::GroupOpen {
                group_id: group.id.clone(),
                member: ids[1].clone(),
                conversation_id: Some(conv_a.id.clone()),
                placement: Some(place_b.clone()),
                new_conversation: false,
            },
        )
        .await,
    );
    assert!(
        matches!(code.as_str(), "wrong_workspace" | "invalid"),
        "{code}: {message}"
    );
    // Opening the exact B conversation from its owning Host replays it.
    let BotResponse::Group { group: replay_b } = ask_bots(
        &client_b,
        BotRequest::GroupOpen {
            group_id: group.id.clone(),
            member: ids[1].clone(),
            conversation_id: Some(conv_b.id.clone()),
            placement: Some(place_b.clone()),
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("replay B")
    };
    assert_eq!(replay_b.sessions[&ids[1]], session_b);

    // Global default change does not move the existing group conversation or
    // its session.
    let beta = bots[1].clone();
    let updated = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Update {
                bot_ref: beta.id.to_string(),
                expected_version: beta.config_version,
                update: BotUpdate {
                    name: beta.name.clone(),
                    description: beta.description.clone(),
                    config: beta.config.clone(),
                    default_workspace_change: BotDefaultWorkspaceChange::Clear,
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(updated.config.default_workspace, None);
    let BotResponse::Group { group: still_b } = ask_bots(
        &client_b,
        BotRequest::GroupOpen {
            group_id: group.id.clone(),
            member: ids[1].clone(),
            conversation_id: Some(conv_b.id.clone()),
            placement: Some(place_b),
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("still B")
    };
    assert_eq!(still_b.sessions[&ids[1]], session_b);
    let listed = ask_bots(&client_b, BotRequest::GroupList).await;
    let BotResponse::Groups { groups } = listed else {
        panic!("group list")
    };
    assert_eq!(groups.len(), 1);
    assert_eq!(
        groups[0].conversations.len(),
        3,
        "one conversation per execution context"
    );
}

#[tokio::test]
async fn projectless_automation_schedule_links_fixed_target_and_survives_default_change() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let server = MockServer::start(vec![plain("projectless automation ran")]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let layout = no_workspace_layout(home.path());
    let app = Arc::new(Application::assemble(layout).unwrap());
    let manager = app.schedule_manager().await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: simple_create("Scheduler Helper"),
            },
        )
        .await,
    );
    let target = BotExecutionTarget::Projectless;
    let created = ask_bots(
        &client,
        BotRequest::AutomationCreate {
            bot_ref: bot.id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotAutomationCreate {
                expected_bot_version: Some(bot.config_version),
                name: "Projectless digest".into(),
                description: String::new(),
                trigger: BotAutomationTrigger::Schedule {
                    trigger: ScheduleTriggerWire::Every {
                        every_secs: 3600,
                        anchor: None,
                    },
                },
                prompt: "Summarize the authorized knowledge.".into(),
                task_title: None,
                create_task: false,
                budget: BotAutomationBudget::default(),
                enabled: true,
                grant_unattended: true,
                allow_external_side_effects: true,
                target: target.clone(),
            },
        },
    )
    .await;
    let BotResponse::Automation { automation } = created else {
        panic!("automation create: {created:?}")
    };
    assert_eq!(automation.target, BotExecutionTarget::Projectless);
    assert_eq!(automation.grant_valid, Some(true));
    let schedule_id = automation.schedule_id.clone().expect("linked schedule");
    let view = match manager
        .handle(ScheduleRequest::Show {
            id: schedule_id.clone(),
        })
        .await
    {
        ScheduleResponse::Show { schedule } => schedule,
        other => panic!("schedule show: {other:?}"),
    };
    assert!(
        view.projectless,
        "the existing Scheduler stores a first-class projectless target"
    );
    assert!(view.workspace.is_empty());
    assert!(view.grant.granted && !view.grant.requires_regrant);
    // Changing the Bot's optional default project (to a real project path)
    // must not retarget the rule or invalidate its grant.
    let ws = tempfile::tempdir().unwrap();
    let retarget_default = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: bot.id.to_string(),
                expected_version: bot.config_version,
                update: BotUpdate {
                    name: bot.name.clone(),
                    description: bot.description.clone(),
                    config: bot.config.clone(),
                    default_workspace_change: BotDefaultWorkspaceChange::Set {
                        path: ws.path().display().to_string(),
                    },
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(
        dunce::canonicalize(
            retarget_default
                .config
                .default_workspace
                .as_deref()
                .unwrap()
        )
        .unwrap(),
        dunce::canonicalize(ws.path()).unwrap()
    );
    let listed = ask_bots(
        &client,
        BotRequest::AutomationList {
            bot_ref: bot.id.to_string(),
        },
    )
    .await;
    let BotResponse::Automations { automations } = listed else {
        panic!("list")
    };
    assert_eq!(automations.len(), 1);
    assert_eq!(automations[0].target, BotExecutionTarget::Projectless);
    assert_eq!(automations[0].grant_valid, Some(true));
    // Rule target is immutable; an update that tries a different target is
    // refused rather than silently retargeting existing grants.
    let (code, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::AutomationUpdate {
                bot_ref: bot.id.to_string(),
                automation_id: automation.id.clone(),
                expected_version: automation.version,
                update: leveler_client_protocol::bot_automation::BotAutomationUpdate {
                    target: Some(BotExecutionTarget::Project {
                        path: ws.path().display().to_string(),
                    }),
                    ..Default::default()
                },
            },
        )
        .await,
    );
    assert_eq!(code, "invalid");
    // Manual trigger routes on the no-project Host and completes without
    // falling back to the Bot's newly assigned default project.
    let BotResponse::AutomationRun { run } = ask_bots(
        &client,
        BotRequest::AutomationTrigger {
            bot_ref: bot.id.to_string(),
            automation_id: automation.id.clone(),
            request_id: CommandId::generate(),
            origin: leveler_client_protocol::bot_automation::BotAutomationTriggerInput::Manual,
        },
    )
    .await
    else {
        panic!("trigger")
    };
    assert_eq!(run.target, BotExecutionTarget::Projectless);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let current = ask_bots(
            &client,
            BotRequest::AutomationRunGet {
                bot_ref: bot.id.to_string(),
                run_id: run.id.clone(),
            },
        )
        .await;
        let BotResponse::AutomationRun { run: current } = current else {
            panic!("run get")
        };
        if current.state.is_terminal() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "run did not settle");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[tokio::test]
async fn cross_host_pause_blocks_admission_and_cancels_remote_active_turn_after_reconcile() {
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
    let layout_a = project_layout(ws_a.path(), home.path());
    let layout_b = project_layout(ws_b.path(), home.path());
    assert_eq!(layout_a.home().root(), home.path());
    assert_eq!(layout_b.home().root(), home.path());
    let app_a = Arc::new(Application::assemble(layout_a.clone()).unwrap());
    let app_b = Arc::new(Application::assemble(layout_b.clone()).unwrap());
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
                    ..simple_create("Cross Host")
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
    // Another Host cannot archive/delete while the owning Host reports a
    // running session in its store.
    for request in [
        BotRequest::Archive {
            bot_ref: bot.id.to_string(),
        },
        BotRequest::Delete {
            bot_ref: bot.id.to_string(),
        },
    ] {
        let (code, message) = expect_error(ask_bots(&client_b, request).await);
        assert_eq!(code, "blocked", "{message}");
        assert!(
            message.contains("running") || message.contains("another"),
            "{message}"
        );
    }
    // Pause is a global durable lifecycle fact: new admission is blocked
    // immediately even on the Host that did not receive the Pause command.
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
    let rejected = client_a
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "second".into(),
            attachments: Vec::new(),
        })
        .await
        .expect_err("paused Bot refuses new turns on every Host");
    assert!(rejected.to_string().contains("paused"), "{rejected}");
    // The owning Host reconciles the durable cancel intent and settles the
    // real cancellation of its in-flight turn.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let mut cancelled = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                RuntimeEvent::TurnCancelled | RuntimeEvent::TurnInterrupted
            ) {
                cancelled = true;
            }
        }
        let snapshot = client_a.snapshot(&session).await.unwrap();
        let status = format!("{:?}", snapshot.status);
        if cancelled || (!status.contains("Running") && !status.contains("Waiting")) {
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
            tokio::time::Instant::now() < deadline,
            "remote active turn was not cancelled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    release.notify_waiters();
    // Resume restores admission only; the cancelled turn is not re-run.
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
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.request_count(),
        1,
        "resume must not replay the cancelled turn"
    );
    // With no active work, the other Host may delete the global identity and
    // its owning store loses the Bot identity while session history remains.
    let deleted = ask_bots(
        &client_b,
        BotRequest::Delete {
            bot_ref: bot.id.to_string(),
        },
    )
    .await;
    assert!(
        matches!(deleted, BotResponse::Deleted { .. }),
        "{deleted:?}"
    );
    let db = app_a.open_database().await.unwrap();
    assert!(
        leveler_storage::SessionRepository::new(&db)
            .get(&session)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        leveler_storage::SessionRepository::new(&db)
            .identity(&session)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn project_a_same_named_file_cannot_satisfy_project_b_task_delivery() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let server = MockServer::start(vec![]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let layout_b = project_layout(ws_b.path(), home.path());
    let app_b = Arc::new(Application::assemble(layout_b).unwrap());
    let client_b = Arc::new(InProcessRuntimeClient::new(
        app_b.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    default_workspace: Some(ws_b.path().display().to_string()),
                    ..simple_create("Delivery Scope")
                },
            },
        )
        .await,
    );
    let (session_b, _) = expect_chat(
        ask_bots(
            &client_b,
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
    let task = match ask_bots(
        &client_b,
        BotRequest::TaskCreate {
            bot_ref: bot.id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotTaskCreate {
                title: "Deliver shared.txt".into(),
                description: "Only project B files count".into(),
                acceptance: vec![leveler_client_protocol::bot_work::BotTaskAcceptance {
                    id: "file".into(),
                    description: "shared.txt delivered".into(),
                    check: Some(
                        leveler_client_protocol::bot_work::BotTaskCheck::WorkspaceFile {
                            path: "shared.txt".into(),
                            min_bytes: 1,
                        },
                    ),
                }],
                workspace: Some(ws_b.path().display().to_string()),
                session_id: None,
            },
        },
    )
    .await
    {
        BotResponse::Task { task } => *task,
        other => panic!("task create: {other:?}"),
    };
    let started = match ask_bots(
        &client_b,
        BotRequest::TaskStart {
            bot_ref: bot.id.to_string(),
            task_id: task.id.clone(),
            expected_version: task.version,
            session_id: Some(session_b.clone()),
        },
    )
    .await
    {
        BotResponse::Task { task } => *task,
        other => panic!("task start: {other:?}"),
    };
    // The same relative path exists only in project A; it must not satisfy the
    // task fixed to project B.
    std::fs::write(ws_a.path().join("shared.txt"), "from project A").unwrap();
    let evidence = vec![
        leveler_client_protocol::bot_work::BotTaskEvidence::WorkspaceFile {
            path: "shared.txt".into(),
        },
    ];
    let (code, message) = expect_error(
        ask_bots(
            &client_b,
            BotRequest::TaskComplete {
                bot_ref: bot.id.to_string(),
                task_id: task.id.clone(),
                expected_version: started.version,
                evidence: evidence.clone(),
                user_acceptance: false,
                session_id: Some(session_b.clone()),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    let still = match ask_bots(
        &client_b,
        BotRequest::TaskGet {
            bot_ref: bot.id.to_string(),
            task_id: task.id.clone(),
        },
    )
    .await
    {
        BotResponse::Task { task } => *task,
        other => panic!("task get: {other:?}"),
    };
    assert_ne!(
        still.state,
        leveler_client_protocol::bot_work::BotTaskState::Done
    );
    assert!(still.completion.is_none());
    // The file in the task's own frozen project target satisfies it.
    std::fs::write(ws_b.path().join("shared.txt"), "from project B").unwrap();
    let done = match ask_bots(
        &client_b,
        BotRequest::TaskComplete {
            bot_ref: bot.id.to_string(),
            task_id: task.id.clone(),
            expected_version: still.version,
            evidence,
            user_acceptance: false,
            session_id: Some(session_b),
        },
    )
    .await
    {
        BotResponse::Task { task } => *task,
        other => panic!("task complete: {other:?}"),
    };
    assert_eq!(
        done.state,
        leveler_client_protocol::bot_work::BotTaskState::Done
    );
    assert!(done.completion.is_some());
}

#[tokio::test]
async fn projectless_event_only_automation_triggers_real_event_and_stays_idempotent() {
    use leveler_client_protocol::bot_automation::{
        BotAutomationEventView, BotAutomationRunState, BotAutomationSource, BotEventKind,
        BotEventRule,
    };
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_home(home.path());
    let server = MockServer::start(vec![plain("PROJECTLESS_EVENT_HANDLED")]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let layout = no_workspace_layout(home.path());
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: simple_create("Projectless Watcher"),
            },
        )
        .await,
    );
    let bot_id = bot.id.to_string();
    let rule = BotEventRule {
        kinds: vec![BotEventKind::TaskStateChanged],
        task_states: vec![leveler_client_protocol::bot_work::BotTaskState::Waiting],
        ..BotEventRule::default()
    };
    let created = ask_bots(
        &client,
        BotRequest::AutomationCreate {
            bot_ref: bot_id.clone(),
            request_id: Some(CommandId::generate()),
            create: BotAutomationCreate {
                expected_bot_version: None,
                name: "Projectless event watcher".into(),
                description: String::new(),
                trigger: BotAutomationTrigger::Event { rule },
                prompt: "Summarize why the projectless task is waiting.".into(),
                task_title: None,
                create_task: false,
                budget: BotAutomationBudget::default(),
                enabled: true,
                grant_unattended: false,
                allow_external_side_effects: false,
                target: BotExecutionTarget::Projectless,
            },
        },
    )
    .await;
    let BotResponse::Automation { automation } = created else {
        panic!("automation create: {created:?}")
    };
    assert_eq!(automation.target, BotExecutionTarget::Projectless);
    let task = expect_task(
        ask_bots(
            &client,
            BotRequest::TaskCreate {
                bot_ref: bot_id.clone(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Projectless waiting work".into(),
                    description: "needs review".into(),
                    acceptance: Vec::new(),
                    workspace: None,
                    session_id: None,
                },
            },
        )
        .await,
    );
    let started = expect_task(
        ask_bots(
            &client,
            BotRequest::TaskStart {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: None,
            },
        )
        .await,
    );
    let _waiting = expect_task(
        ask_bots(
            &client,
            BotRequest::TaskSetState {
                bot_ref: bot_id.clone(),
                task_id: task.id.clone(),
                expected_version: started.version,
                state: leveler_client_protocol::bot_work::BotTaskState::Waiting,
                reason: Some("waiting for review".into()),
                session_id: None,
            },
        )
        .await,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let run = loop {
        let BotResponse::AutomationRuns { runs } = ask_bots(
            &client,
            BotRequest::AutomationRuns {
                bot_ref: bot_id.clone(),
                automation_id: Some(automation.id.clone()),
                limit: Some(20),
            },
        )
        .await
        else {
            panic!("runs")
        };
        if let Some(found) = runs.into_iter().next()
            && found.state.is_terminal()
        {
            break found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "projectless event run never appeared/settled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        matches!(run.source, BotAutomationSource::Event { .. }),
        "{run:?}"
    );
    assert_eq!(run.state, BotAutomationRunState::Completed, "{run:?}");
    assert_eq!(run.target, BotExecutionTarget::Projectless);
    assert!(run.task_id.is_none());
    assert_eq!(server.request_count(), 1);
    // One event, one run; idle driver ticks do not duplicate it.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let BotResponse::AutomationEvents { events, .. } = ask_bots(
        &client,
        BotRequest::AutomationEvents {
            bot_ref: bot_id.clone(),
            limit: Some(50),
        },
    )
    .await
    else {
        panic!("events")
    };
    let events: Vec<BotAutomationEventView> = events;
    let matched: Vec<_> = events
        .iter()
        .filter(|event| event.kind == BotEventKind::TaskStateChanged && event.matched_runs >= 1)
        .collect();
    assert_eq!(matched.len(), 1, "one matching event only: {events:?}");
    assert_eq!(server.request_count(), 1, "no duplicate model request");
    let BotResponse::AutomationRuns { runs } = ask_bots(
        &client,
        BotRequest::AutomationRuns {
            bot_ref: bot_id.clone(),
            automation_id: None,
            limit: Some(20),
        },
    )
    .await
    else {
        panic!("runs")
    };
    assert_eq!(runs.len(), 1);
}
