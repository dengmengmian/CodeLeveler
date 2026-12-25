//! Multi-workspace Bot routing and lifecycle: a Bot belongs to the workspace
//! it names; another runtime can list it but cannot mutate or execute it, and
//! moving a Bot with existing session history is refused rather than silently
//! detaching that history.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotLifecycle, BotRequest, BotResponse, BotUpdate, WORKSPACE_CHANNEL,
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

#[tokio::test]
async fn bot_workspace_ownership_routes_mutations_and_protects_session_history() {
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
    let layout_a = Layout::from_parts(
        ws_a.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state-a"),
    );
    let layout_b = Layout::from_parts(
        ws_b.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state-b"),
    );
    let app_a = Arc::new(Application::assemble(layout_a).unwrap());
    let app_b = Arc::new(Application::assemble(layout_b).unwrap());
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

    let bot_b = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Workspace B Bot".into(),
                    description: "Belongs to B".into(),
                    soul: Some("# B SOUL\n".into()),
                    model: None,
                    workspace: None,
                    permission_mode: None,
                    allowed_tools: Some(vec!["read".into()]),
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
        dunce::canonicalize(&bot_b.config.workspace).unwrap(),
        dunce::canonicalize(ws_b.path()).unwrap()
    );

    // The other runtime can list the Bot but not mutate or run it.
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

    let (code, message) = expect_error(
        ask_bots(
            &client_a,
            BotRequest::Update {
                bot_ref: bot_b.id.to_string(),
                expected_version: bot_b.config_version,
                update: BotUpdate {
                    name: "Hijacked".into(),
                    description: String::new(),
                    config: bot_b.config.clone(),
                },
            },
        )
        .await,
    );
    assert_eq!(code, "wrong_workspace", "{message}");
    let (code, _) = expect_error(
        ask_bots(
            &client_a,
            BotRequest::SetSoul {
                bot_ref: bot_b.id.to_string(),
                expected_version: bot_b.config_version,
                expected_soul_sha256: Some(bot_b.soul_sha256.clone()),
                soul: "# Hijacked\n".into(),
            },
        )
        .await,
    );
    assert_eq!(code, "wrong_workspace");
    for request in [
        BotRequest::Pause {
            bot_ref: bot_b.id.to_string(),
            cancel_active: false,
        },
        BotRequest::Archive {
            bot_ref: bot_b.id.to_string(),
        },
        BotRequest::Delete {
            bot_ref: bot_b.id.to_string(),
        },
        BotRequest::OpenChat {
            bot_ref: bot_b.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: None,
        },
        BotRequest::Remember {
            bot_ref: bot_b.id.to_string(),
            content: "not my workspace".into(),
        },
    ] {
        let (code, message) = expect_error(ask_bots(&client_a, request).await);
        assert_eq!(code, "wrong_workspace", "{message}");
    }
    let unchanged = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Get {
                bot_ref: bot_b.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(unchanged.name, "Workspace B Bot");
    assert_eq!(unchanged.config_version, bot_b.config_version);
    assert_eq!(unchanged.lifecycle, BotLifecycle::Active);

    // Its own workspace runtime can open a real linked session.
    let session = match ask_bots(
        &client_b,
        BotRequest::OpenChat {
            bot_ref: bot_b.id.to_string(),
            session_id: None,
            new_session: false,
            request_id: Some(CommandId::generate()),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    };
    assert_eq!(
        client_b
            .snapshot(&session)
            .await
            .unwrap()
            .identity
            .unwrap()
            .id,
        bot_b.id.as_str()
    );

    // Moving the Bot's workspace is refused while history is bound to B.
    let mut moved = unchanged.clone();
    moved.config.workspace = ws_a.path().display().to_string();
    let (code, message) = expect_error(
        ask_bots(
            &client_b,
            BotRequest::Update {
                bot_ref: bot_b.id.to_string(),
                expected_version: unchanged.config_version,
                update: BotUpdate {
                    name: moved.name.clone(),
                    description: moved.description.clone(),
                    config: moved.config.clone(),
                },
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("workspace"), "{message}");
    let still_b = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Get {
                bot_ref: bot_b.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(still_b.config.workspace, unchanged.config.workspace);
    assert_eq!(still_b.config_version, unchanged.config_version);

    // Same-workspace update still works under CAS.
    let updated = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Update {
                bot_ref: bot_b.id.to_string(),
                expected_version: unchanged.config_version,
                update: BotUpdate {
                    name: "Workspace B Bot".into(),
                    description: "Updated responsibility".into(),
                    config: unchanged.config.clone(),
                },
            },
        )
        .await,
    );
    assert_eq!(updated.description, "Updated responsibility");
    assert_eq!(updated.config_version, unchanged.config_version + 1);

    // Pausing leaves existing history openable on the owning runtime only.
    let paused = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Pause {
                bot_ref: bot_b.id.to_string(),
                cancel_active: false,
            },
        )
        .await,
    );
    assert_eq!(paused.lifecycle, BotLifecycle::Paused);
    assert!(matches!(
        ask_bots(
            &client_b,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: Some(session.clone()),
                new_session: false,
                request_id: None,
            },
        )
        .await,
        BotResponse::Chat { .. }
    ));
    let (code, _) = expect_error(
        ask_bots(
            &client_a,
            BotRequest::OpenChat {
                bot_ref: bot_b.id.to_string(),
                session_id: Some(session.clone()),
                new_session: false,
                request_id: None,
            },
        )
        .await,
    );
    assert_eq!(code, "wrong_workspace");
    let _ = expect_bot(
        ask_bots(
            &client_b,
            BotRequest::Resume {
                bot_ref: bot_b.id.to_string(),
            },
        )
        .await,
    );

    // Deleting on the owning runtime preserves session history but removes
    // the identity association from that workspace's session store.
    let deleted = ask_bots(
        &client_b,
        BotRequest::Delete {
            bot_ref: bot_b.id.to_string(),
        },
    )
    .await;
    assert!(matches!(deleted, BotResponse::Deleted { .. }));
    let db_b = app_b.open_database().await.unwrap();
    let repo = SessionRepository::new(&db_b);
    assert!(repo.get(&session).await.unwrap().is_some());
    assert!(repo.identity(&session).await.unwrap().is_none());
    let _ = app_a;
}
