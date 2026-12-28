//! Global Bot identity with optional default project, per-session execution
//! contexts, global management and cross-store delete safety.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotDefaultWorkspaceChange, BotLifecycle, BotRequest, BotResponse,
    BotSessionPlacement, BotUpdate, BotWorkspaceKind, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::SessionRepository;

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
        match tokio::time::timeout(Duration::from_secs(15), events.recv()).await {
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

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error, got {other:?}"),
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

#[tokio::test]
async fn bot_identity_is_global_with_optional_default_project_and_isolated_sessions() {
    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    std::fs::write(
        home.path().join("config.toml"),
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
    std::fs::create_dir_all(home.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.path().join("configs/models")).unwrap();
    std::fs::write(
        home.path().join("configs/providers/mock.yaml"),
        "id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9/v1\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let config_dir = Some(home.path().join("configs"));
    let environment = leveler_core::EnvSnapshot::new(
        vec![(
            std::ffi::OsString::from("LEVELER_HOME"),
            home.path().as_os_str().to_owned(),
        )],
        ws_a.path().to_path_buf(),
        home.path().to_path_buf(),
    );
    let layout_a = Layout::resolve_with_environment(
        ws_a.path().to_path_buf(),
        config_dir.clone(),
        &environment,
    );
    let layout_b = Layout::resolve_with_environment(
        ws_b.path().to_path_buf(),
        config_dir.clone(),
        &environment,
    );
    let layout_none = Layout::no_workspace(
        leveler_core::LevelerHome::from_root(home.path().to_path_buf()),
        config_dir,
    );
    let app_a = Arc::new(Application::assemble(layout_a).unwrap());
    let app_b = Arc::new(Application::assemble(layout_b.clone()).unwrap());
    let app_none = Arc::new(Application::assemble(layout_none).unwrap());
    let model = ModelRef::parse("mock/m").unwrap();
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

    // Creation on B with an explicit default project; global identity has no
    // single-project ownership beyond that convenience default.
    let bot_b = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Workspace B Bot".into(),
                    description: "Global identity".into(),
                    soul: Some("# B SOUL\n".into()),
                    model: None,
                    default_workspace: Some(ws_b.path().display().to_string()),
                    permission_mode: None,
                    allowed_tools: Some(Vec::new()),
                    allowed_skills: Some(Vec::new()),
                    allowed_mcp: Some(Vec::new()),
                    knowledge_read: Some(Vec::new()),
                    knowledge_write: Some(Vec::new()),
                },
            },
        )
        .await,
    );
    assert!(bot_b.accessible_here);
    assert_eq!(
        dunce::canonicalize(bot_b.config.default_workspace.as_deref().unwrap()).unwrap(),
        dunce::canonicalize(ws_b.path()).unwrap()
    );

    // Another runtime lists and manages the same global Bot, with no sessions
    // from other stores attached to the local execution host.
    let listed = match ask_bots(&client_a, BotRequest::List).await {
        BotResponse::List { bots } => bots,
        other => panic!("expected List, got {other:?}"),
    };
    let seen = listed.iter().find(|bot| bot.id == bot_b.id).unwrap();
    assert!(!seen.accessible_here);
    assert!(seen.sessions.is_empty());
    assert!(matches!(
        seen.runtime_state,
        leveler_client_protocol::bot::BotRuntimeState::Unknown
    ));

    // Global management: another trusted local runtime can rename, edit SOUL
    // and change the optional default project without moving existing history.
    let renamed = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Update {
                bot_ref: bot_b.id.to_string(),
                expected_version: bot_b.config_version,
                update: BotUpdate {
                    name: "Renamed Globally".into(),
                    description: "Updated from another host".into(),
                    config: bot_b.config.clone(),
                    default_workspace_change: BotDefaultWorkspaceChange::Keep,
                },
            },
        )
        .await,
    );
    assert_eq!(renamed.id, bot_b.id);
    assert_eq!(renamed.config_version, bot_b.config_version + 1);
    assert_eq!(
        renamed.config.default_workspace,
        bot_b.config.default_workspace
    );

    // Default placement resolves on the owning Host only; explicit project
    // placement creates a session in the selected project.
    let (code, _) = expect_error(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "wrong_workspace");

    let (session_a, after_a) = expect_chat(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Project {
                    path: ws_a.path().display().to_string(),
                },
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let view_a = after_a
        .sessions
        .iter()
        .find(|s| s.session_id == session_a)
        .expect("session from project A");
    assert_eq!(view_a.workspace_kind, BotWorkspaceKind::Project);
    assert_eq!(
        dunce::canonicalize(view_a.workspace.as_deref().unwrap()).unwrap(),
        dunce::canonicalize(ws_a.path()).unwrap()
    );
    assert_eq!(
        client_a
            .snapshot(&session_a)
            .await
            .unwrap()
            .identity
            .unwrap()
            .id,
        bot_b.id.as_str()
    );

    // A session in project B created on the default placement lives in B's
    // store and is visible in the global projection.
    let (session_b, _after_b) = expect_chat(
        ask_bots(
            &client_b,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    assert_ne!(session_a, session_b);
    let global = match ask_bots(&client_a, BotRequest::List).await {
        BotResponse::List { bots } => bots.into_iter().find(|b| b.id == bot_b.id).unwrap(),
        other => panic!("expected List, got {other:?}"),
    };
    assert!(
        global
            .sessions
            .iter()
            .any(|s| s.session_id == session_a && s.workspace_kind == BotWorkspaceKind::Project)
    );
    assert!(global.sessions.iter().any(|s| s.session_id == session_b
        && s.source_id == layout_b.database_path().display().to_string()));

    // Changing or clearing the default project never rewrites any session.
    let moved = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Update {
                bot_ref: bot_b.id.to_string(),
                expected_version: renamed.config_version,
                update: BotUpdate {
                    name: renamed.name.clone(),
                    description: renamed.description.clone(),
                    config: renamed.config.clone(),
                    default_workspace_change: BotDefaultWorkspaceChange::Set {
                        path: ws_a.path().display().to_string(),
                    },
                },
            },
        )
        .await,
    );
    assert_eq!(
        dunce::canonicalize(moved.config.default_workspace.as_deref().unwrap()).unwrap(),
        dunce::canonicalize(ws_a.path()).unwrap()
    );
    let cleared = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Update {
                bot_ref: bot_b.id.to_string(),
                expected_version: moved.config_version,
                update: BotUpdate {
                    name: moved.name.clone(),
                    description: moved.description.clone(),
                    config: moved.config.clone(),
                    default_workspace_change: BotDefaultWorkspaceChange::Clear,
                },
            },
        )
        .await,
    );
    assert_eq!(cleared.config.default_workspace, None);
    // Existing sessions keep their original contexts and the client session
    // still opens by its durable id on the owning host.
    let (reopened, _) = expect_chat(
        ask_bots(
            &client_b,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: Some(session_b.clone()),
                new_session: false,
                placement: BotSessionPlacement::Default,
                request_id: None,
            },
        )
        .await,
    );
    assert_eq!(reopened, session_b);
    let history_b = client_b.snapshot(&session_b).await.unwrap();
    assert_eq!(
        history_b.repository.as_deref().map(std::path::Path::new),
        Some(dunce::canonicalize(ws_b.path()).unwrap().as_path())
    );

    // With no default project the no-project Host creates a real projectless
    // session; a project Host refuses to guess a workspace.
    let (code, _) = expect_error(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "wrong_workspace");
    let (session_none, after_none) = expect_chat(
        ask_bots(
            &client_none,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Projectless,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    );
    let view_none = after_none
        .sessions
        .iter()
        .find(|s| s.session_id == session_none)
        .expect("projectless session");
    assert_eq!(view_none.workspace_kind, BotWorkspaceKind::Projectless);
    assert_eq!(view_none.workspace, None);
    assert!(
        client_none
            .snapshot(&session_none)
            .await
            .unwrap()
            .repository
            .is_none()
    );

    // Global pause blocks admission everywhere; existing history opens by id.
    let paused = expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Pause {
                bot_ref: bot_b.id.to_string(),
                cancel_active: false,
            },
        )
        .await,
    );
    assert_eq!(paused.lifecycle, BotLifecycle::Paused);
    for (client, placement) in [
        (
            &client_a,
            BotSessionPlacement::Project {
                path: ws_a.path().display().to_string(),
            },
        ),
        (&client_none, BotSessionPlacement::Projectless),
    ] {
        let (code, message) = expect_error(
            ask_bots(
                client,
                BotRequest::OpenChat {
                    bot_ref: bot_b.id.to_string(),
                    session_id: None,
                    new_session: true,
                    placement,
                    request_id: None,
                },
            )
            .await,
        );
        assert_eq!(code, "blocked", "{message}");
        assert!(message.contains("paused"), "{message}");
    }
    expect_bot(
        ask_bots(
            &client_a,
            BotRequest::Resume {
                bot_ref: bot_b.id.to_string(),
            },
        )
        .await,
    );

    // Deleting from another Host preserves all history but clears identity
    // references in every discovered store.
    let deleted = ask_bots(
        &client_a,
        BotRequest::Delete {
            bot_ref: bot_b.id.to_string(),
        },
    )
    .await;
    assert!(matches!(deleted, BotResponse::Deleted { .. }));
    for (app, session) in [
        (&app_a, &session_a),
        (&app_b, &session_b),
        (&app_none, &session_none),
    ] {
        let db = app.open_database().await.unwrap();
        let repo = SessionRepository::new(&db);
        assert!(
            repo.get(session).await.unwrap().is_some(),
            "history preserved"
        );
        assert!(
            repo.identity(session).await.unwrap().is_none(),
            "identity cleared"
        );
    }
    let gone = ask_bots(
        &client_b,
        BotRequest::Get {
            bot_ref: bot_b.id.to_string(),
        },
    )
    .await;
    assert_eq!(expect_error(gone).0, "not_found");
}
