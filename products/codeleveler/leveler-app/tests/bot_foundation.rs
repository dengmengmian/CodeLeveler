//! Persistent Bot foundation through the trusted-local runtime protocol:
//! durable identity, SOUL authority, CAS updates, linked sessions, lifecycle
//! gates and delete safety. No model call runs here; real-provider behavior is
//! covered separately.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotInteractionState, BotLifecycle, BotRequest, BotResponse, BotUpdate,
    WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::SessionRepository;

fn write_config(home: &std::path::Path) {
    std::fs::write(
        home.join("config.toml"),
        r#"
default_model = "deepseek/m"

[providers.deepseek]
base_url = "http://127.0.0.1:9/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."m"]
provider = "deepseek"
"#,
    )
    .unwrap();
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
        other => panic!("expected Bot response, got {other:?}"),
    }
}

fn expect_error(response: BotResponse) -> (String, String, Option<u64>) {
    match response {
        BotResponse::Error {
            code,
            message,
            current_version,
            ..
        } => (code, message, current_version),
        other => panic!("expected error response, got {other:?}"),
    }
}

#[tokio::test]
async fn persistent_bot_identity_lifecycle_sessions_and_delete_are_authoritative() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let other_workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-foundation-key");
    }
    write_config(home.path());
    let state_dir = home.path().join("state-a");
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        workspace.path().join("configs"),
        state_dir,
    );
    let app = Arc::new(Application::assemble(layout.clone()).unwrap());
    let model = ModelRef::parse("deepseek/m").unwrap();
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
        // Even an auto-approving daemon must not auto-approve Bot sessions.
        true,
    ));

    // --- Create two distinct persistent Bots with independent identity/SOUL ---
    let mut changes = client.subscribe_session(&SessionId::new(WORKSPACE_CHANNEL));
    let created_a = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "CodeLeveler Maintainer".into(),
                    description: "Keeps the runtime architecture honest".into(),
                    soul: Some(
                        "# Maintainer\n\nAudit architecture and propose minimal changes.\n".into(),
                    ),
                    model: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                    allowed_tools: None,
                    allowed_skills: None,
                    allowed_mcp: None,
                    knowledge_read: None,
                    knowledge_write: None,
                },
            },
        )
        .await,
    );
    assert_ne!(created_a.id.as_str(), "");
    let mut invalidations = 0;
    while let Ok(event) = changes.try_recv() {
        if let RuntimeEvent::BotProjectionChanged { session_id } = event {
            assert_eq!(session_id, SessionId::new(WORKSPACE_CHANNEL));
            invalidations += 1;
        }
    }
    assert_eq!(invalidations, 1);
    let BotResponse::List { bots } = ask_bots(&client, BotRequest::List).await else {
        panic!("expected list");
    };
    let wire = serde_json::to_value(&bots[0]).unwrap();
    assert_eq!(wire["attention"], serde_json::json!([]));
    let previous_wire = serde_json::to_value(&created_a).unwrap();
    assert!(previous_wire.get("attention").is_none());
    assert_eq!(
        serde_json::from_value::<leveler_client_protocol::bot::BotView>(previous_wire).unwrap(),
        created_a
    );
    while let Ok(event) = changes.try_recv() {
        assert!(!matches!(event, RuntimeEvent::BotProjectionChanged { .. }));
    }
    assert_eq!(created_a.lifecycle, BotLifecycle::Active);
    assert_eq!(
        created_a.config.permission_mode,
        PermissionProfile::RequestApproval
    );
    assert!(
        created_a
            .config
            .default_workspace
            .as_deref()
            .unwrap()
            .ends_with(workspace.path().file_name().unwrap().to_str().unwrap())
    );
    assert!(
        created_a
            .config
            .allowed_tools
            .iter()
            .any(|tool| tool == "read")
    );
    assert!(created_a.config.allowed_skills.is_empty());
    assert!(created_a.config.allowed_mcp.is_empty());
    assert!(created_a.config.knowledge_read.is_empty());
    assert!(created_a.config.knowledge_write.is_empty());
    assert_eq!(created_a.config_version, 1);
    assert_eq!(created_a.soul_version, 1);
    assert!(created_a.soul.contains("Audit architecture"));
    assert!(created_a.accessible_here);

    let created_b = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: "MuxLayer Maintainer".into(),
                    description: "Maintains MuxLayer".into(),
                    soul: Some("# MuxLayer Maintainer\n\nOwn the MuxLayer surface.\n".into()),
                    model: None,
                    default_workspace: Some(other_workspace.path().display().to_string()),
                    permission_mode: Some(PermissionProfile::Assisted),
                    allowed_tools: Some(vec!["read".into(), "command".into()]),
                    allowed_skills: Some(vec!["release-notes".into()]),
                    allowed_mcp: Some(vec!["docs".into()]),
                    knowledge_read: Some(vec!["01-Projects/muxlayer".into()]),
                    knowledge_write: Some(vec!["01-Projects/muxlayer".into()]),
                },
            },
        )
        .await,
    );
    assert_ne!(
        created_a.id, created_b.id,
        "Bot IDs are independent of names"
    );
    assert_eq!(created_b.lifecycle, BotLifecycle::Active);
    assert_eq!(
        created_b.config.permission_mode,
        PermissionProfile::Assisted
    );
    assert_ne!(created_a.soul, created_b.soul);
    assert!(
        !created_b.accessible_here,
        "another workspace belongs to another runtime host"
    );

    // --- Rename leaves identity stable; CAS conflicts are explicit ---
    let renamed = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: created_a.id.to_string(),
                expected_version: 1,
                update: BotUpdate {
                    name: "CodeLeveler Core Maintainer".into(),
                    description: created_a.description.clone(),
                    config: created_a.config.clone(),
                    default_workspace_change: Default::default(),
                },
            },
        )
        .await,
    );
    assert_eq!(renamed.id, created_a.id);
    assert_eq!(renamed.name, "CodeLeveler Core Maintainer");
    assert_eq!(renamed.config_version, 2);
    let (code, message, current) = expect_error(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: created_a.id.to_string(),
                expected_version: 1,
                update: BotUpdate {
                    name: "Stale".into(),
                    description: String::new(),
                    config: created_a.config.clone(),
                    default_workspace_change: Default::default(),
                },
            },
        )
        .await,
    );
    assert_eq!(code, "conflict");
    assert_eq!(current, Some(2));
    assert!(message.contains("concurrent"));

    // --- SOUL edits require the observed hash/version and are verified on read ---
    let (code, _, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::SetSoul {
                bot_ref: created_a.id.to_string(),
                expected_version: 2,
                expected_soul_sha256: Some("0".repeat(64)),
                soul: "# Hacked\n".into(),
            },
        )
        .await,
    );
    assert_eq!(code, "conflict");
    let fake = "testfixtureonly".repeat(2);
    let (code, message, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::SetSoul {
                bot_ref: created_a.id.to_string(),
                expected_version: 2,
                expected_soul_sha256: Some(created_a.soul_sha256.clone()),
                soul: format!("API_KEY=sk-{fake}"),
            },
        )
        .await,
    );
    assert_eq!(code, "invalid");
    assert!(!message.contains(&fake));
    let soul_updated = expect_bot(
        ask_bots(
            &client,
            BotRequest::SetSoul {
                bot_ref: created_a.id.to_string(),
                expected_version: 2,
                expected_soul_sha256: Some(created_a.soul_sha256.clone()),
                soul: "# Maintainer v2\n\nPrefer smallest sufficient changes.\n".into(),
            },
        )
        .await,
    );
    assert_eq!(soul_updated.id, created_a.id);
    assert_eq!(soul_updated.soul_version, 2);
    assert_eq!(soul_updated.config_version, 3);
    let soul_path = home
        .path()
        .join("bots")
        .join(created_a.id.as_str())
        .join("SOUL.md");
    let stored = std::fs::read_to_string(&soul_path).unwrap();
    assert_eq!(stored, soul_updated.soul);

    // External tampering fails closed: the observed identity is not trusted.
    std::fs::write(&soul_path, "# tampered\n").unwrap();
    let tampered = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: created_a.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await;
    let (code, message, _) = expect_error(tampered);
    assert_eq!(code, "blocked");
    assert!(message.contains("SOUL"), "{message}");
    // Projection stays visible for repair, but never presents the tampered
    // bytes as the authoritative SOUL.
    let tampered_view = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: created_a.id.to_string(),
            },
        )
        .await,
    );
    assert!(tampered_view.soul.is_empty());
    assert!(
        tampered_view
            .soul_error
            .as_deref()
            .is_some_and(|error| error.contains("SOUL")),
        "{:?}",
        tampered_view.soul_error
    );
    let (code, message, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::Remember {
                bot_ref: created_a.id.to_string(),
                content: "tampered contribution must not enter shared knowledge".into(),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("SOUL"), "{message}");
    // Restore the verified bytes (the explicit CAS repair path).
    std::fs::write(&soul_path, &soul_updated.soul).unwrap();

    // --- One Bot links many independent Runtime sessions; retries are idempotent ---
    let first_request = CommandId::generate();
    let opened = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: created_a.id.to_string(),
            session_id: None,
            new_session: false,
            request_id: Some(first_request.clone()),
            placement: Default::default(),
        },
    )
    .await;
    let (home_session, created) = match opened {
        BotResponse::Chat {
            session_id,
            created,
            bot,
            ..
        } => {
            assert_eq!(bot.sessions.len(), 1);
            assert_eq!(bot.sessions[0].session_id, session_id);
            (session_id, created)
        }
        other => panic!("expected Chat, got {other:?}"),
    };
    assert!(created, "the first Home chat is created when none exists");
    let retried = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: created_a.id.to_string(),
            session_id: None,
            new_session: false,
            request_id: Some(first_request),
            placement: Default::default(),
        },
    )
    .await;
    let retried_session = match retried {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    };
    assert_eq!(
        retried_session, home_session,
        "retried OpenChat reuses the durable receipt"
    );
    let independent = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: created_a.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: None,
            placement: Default::default(),
        },
    )
    .await;
    let second = match independent {
        BotResponse::Chat {
            session_id, bot, ..
        } => {
            assert_eq!(
                bot.sessions.len(),
                2,
                "a Bot owns multiple independent sessions"
            );
            session_id
        }
        other => panic!("expected Chat, got {other:?}"),
    };
    assert_ne!(home_session, second);

    let snapshot = client.snapshot(&home_session).await.unwrap();
    let identity = snapshot
        .identity
        .expect("snapshot carries the Bot identity");
    assert_eq!(identity.kind, "bot");
    assert_eq!(identity.id, created_a.id.as_str());
    assert_eq!(identity.name, "CodeLeveler Core Maintainer");
    let app_db = app.open_database().await.unwrap();
    let stored_identity = SessionRepository::new(&app_db)
        .identity(&home_session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored_identity.kind, "bot");
    assert_eq!(stored_identity.id, created_a.id.as_str());

    // A tampered SOUL refuses new turns on an existing session too.
    std::fs::write(&soul_path, "# tampered again\n").unwrap();
    let rejected = client
        .send(ClientCommand::SubmitMessage {
            session_id: home_session.clone(),
            content: "hello".into(),
            attachments: Vec::new(),
        })
        .await
        .expect_err("tampered SOUL must refuse a Bot turn");
    assert!(rejected.to_string().contains("SOUL"), "{rejected}");
    std::fs::write(&soul_path, &soul_updated.soul).unwrap();

    // A session of Bot B cannot be opened through Bot A.
    let second_bot_session = {
        // Create a Bot B session on its own host later; meanwhile prove a plain
        // session never becomes a Bot session.
        let ordinary = app.create_session(&model, "ordinary chat").await.unwrap();
        let (code, _, _) = expect_error(
            ask_bots(
                &client,
                BotRequest::OpenChat {
                    bot_ref: created_a.id.to_string(),
                    session_id: Some(ordinary.clone()),
                    new_session: false,
                    request_id: None,
                    placement: Default::default(),
                },
            )
            .await,
        );
        assert_eq!(code, "not_found");
        assert!(
            SessionRepository::new(&app_db)
                .identity(&ordinary)
                .await
                .unwrap()
                .is_none()
        );
        ordinary
    };
    assert_ne!(second_bot_session, home_session);

    // --- Lifecycle gates: pause blocks new execution; active stays readable ---
    let paused = expect_bot(
        ask_bots(
            &client,
            BotRequest::Pause {
                bot_ref: created_a.id.to_string(),
                cancel_active: false,
            },
        )
        .await,
    );
    assert_eq!(paused.lifecycle, BotLifecycle::Paused);
    let (code, message, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: created_a.id.to_string(),
                session_id: None,
                new_session: true,
                request_id: None,
                placement: Default::default(),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked");
    assert!(message.contains("paused"));
    let blocked = client
        .send(ClientCommand::SubmitMessage {
            session_id: home_session.clone(),
            content: "continue".into(),
            attachments: Vec::new(),
        })
        .await
        .expect_err("paused Bot refuses new submissions");
    assert!(blocked.to_string().contains("paused"), "{blocked}");
    // Opening existing history while paused remains possible.
    assert!(matches!(
        ask_bots(
            &client,
            BotRequest::OpenChat {
                bot_ref: created_a.id.to_string(),
                session_id: Some(home_session.clone()),
                new_session: false,
                request_id: None,
                placement: Default::default(),
            },
        )
        .await,
        BotResponse::Chat { .. }
    ));
    let resumed = expect_bot(
        ask_bots(
            &client,
            BotRequest::Resume {
                bot_ref: created_a.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(resumed.lifecycle, BotLifecycle::Active);
    let archived = expect_bot(
        ask_bots(
            &client,
            BotRequest::Archive {
                bot_ref: created_a.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(archived.lifecycle, BotLifecycle::Archived);
    let blocked = client
        .send(ClientCommand::SubmitMessage {
            session_id: home_session.clone(),
            content: "after archive".into(),
            attachments: Vec::new(),
        })
        .await
        .expect_err("archived Bot refuses new submissions");
    assert!(blocked.to_string().contains("archived"), "{blocked}");
    let _ = expect_bot(
        ask_bots(
            &client,
            BotRequest::Resume {
                bot_ref: created_a.id.to_string(),
            },
        )
        .await,
    );

    // --- Pending interaction projection: missing live waiter becomes invalidated ---
    // No live Runtime waiter owns this row: the protocol must project it as
    // invalidated rather than pending or approved.
    let bot_path = home.path().join("bots").join("bots.db");
    let conn = rusqlite::Connection::open(&bot_path).unwrap();
    conn.execute(
        "INSERT INTO bot_interactions(interaction_id, bot_id, session_id, workspace_key, workspace_kind, source_id, kind, request_id, tool, summary, state, created_at, updated_at) \
         VALUES ('int_test_1', ?1, ?2, ?3, 'project', ?4, 'approval', 'appr_test_1', 'command', 'Run a risky command', 'pending', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        rusqlite::params![
            created_a.id.as_str(),
            home_session.as_str(),
            layout.database_path().parent().map(|p| p.to_string_lossy().into_owned()),
            layout.database_path().display().to_string(),
        ],
    )
    .unwrap();
    let view = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: created_a.id.to_string(),
            },
        )
        .await,
    );
    let item = view
        .pending
        .iter()
        .find(|item| item.request_id == "appr_test_1")
        .unwrap();
    let BotResponse::List { bots } = ask_bots(&client, BotRequest::List).await else {
        panic!("list");
    };
    let foreign = bots.iter().find(|b| b.id == created_b.id).unwrap();
    assert!(
        foreign
            .attention
            .as_ref()
            .is_some_and(|items| items.is_empty())
            && foreign.pending.is_empty()
    );
    let local = bots.iter().find(|b| b.id == created_a.id).unwrap();
    assert!(local.attention.as_ref().unwrap().is_empty());
    // A query can race the registration or settlement of a waiter. It must
    // never consume the durable pending row on the basis of an older view.
    let stored: String = conn
        .query_row(
            "SELECT state FROM bot_interactions WHERE interaction_id = 'int_test_1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "pending");
    assert_eq!(item.state, BotInteractionState::Invalidated);
    assert!(item.state.is_terminal());
    assert!(
        !item.state.as_str().contains("approved"),
        "an unreachable approval is never reported as approved"
    );

    // --- Settings ceiling: a Bot session cannot widen past its Bot policy ---
    let before = client.snapshot(&home_session).await.unwrap();
    let edit = ClientCommand::SetPermissionProfile {
        session_id: home_session.clone(),
        mode: PermissionProfile::FullAccess,
        contract: None,
    };
    let envelope = leveler_client_protocol::CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: home_session.clone(),
        expected_version: Some(before.last_sequence.unwrap_or(0)),
        issued_at: leveler_core::now().to_rfc3339(),
        command: edit,
    };
    let rejected = client
        .deliver(envelope)
        .await
        .expect_err("widening past Bot RequestApproval ceiling must be refused");
    assert!(rejected.to_string().contains("caps"), "{rejected}");

    // --- `/new` and `/fork` cannot drop Bot identity into an ordinary chat ---
    let mut events = client.subscribe_session(&home_session);
    client
        .send(ClientCommand::NewSessionFor {
            requester_session_id: home_session.clone(),
        })
        .await
        .expect("deliver NewSessionFor");
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(RuntimeEvent::Notification {
                    level: leveler_client_protocol::NotificationLevel::Error,
                    message,
                }) if message.contains("Bot 会话") => return message,
                Ok(_) | Err(_) => continue,
            }
        }
    })
    .await
    .expect("NewSessionFor on a Bot session is refused visibly");
    assert!(refused.contains("/bots"), "{refused}");
    let mut events = client.subscribe_session(&home_session);
    client
        .send(ClientCommand::ForkSession {
            session_id: home_session.clone(),
        })
        .await
        .expect("deliver ForkSession");
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(RuntimeEvent::Notification {
                    level: leveler_client_protocol::NotificationLevel::Error,
                    message,
                }) if message.contains("Bot 会话") => return message,
                Ok(_) | Err(_) => continue,
            }
        }
    })
    .await
    .expect("ForkSession on a Bot session is refused visibly");
    assert!(refused.contains("Bot 会话"), "{refused}");
    let view = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: created_a.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(
        view.sessions.len(),
        2,
        "no ordinary sibling or fork was created"
    );
    assert_eq!(
        client
            .snapshot(&home_session)
            .await
            .unwrap()
            .identity
            .unwrap()
            .id,
        created_a.id.as_str()
    );

    // --- Delete preserves session history and clears identity; SOUL removed ---
    let custom_soul_path = soul_path.clone();
    let deleted = ask_bots(
        &client,
        BotRequest::Delete {
            bot_ref: created_a.id.to_string(),
        },
    )
    .await;
    assert!(matches!(deleted, BotResponse::Deleted { .. }));
    assert!(!custom_soul_path.exists());
    let db = app.open_database().await.unwrap();
    let repo = SessionRepository::new(&db);
    assert!(
        repo.get(&home_session).await.unwrap().is_some(),
        "session history survives Bot delete"
    );
    assert!(
        repo.identity(&home_session).await.unwrap().is_none(),
        "identity reference is cleared"
    );
    assert!(repo.get(&second).await.unwrap().is_some());
    let gone = ask_bots(
        &client,
        BotRequest::Get {
            bot_ref: created_a.id.to_string(),
        },
    )
    .await;
    assert_eq!(expect_error(gone).0, "not_found");
    let listed = ask_bots(&client, BotRequest::List).await;
    let bots = match listed {
        BotResponse::List { bots } => bots,
        other => panic!("expected List, got {other:?}"),
    };
    assert!(bots.iter().any(|bot| bot.id == created_b.id));
    assert!(!bots.iter().any(|bot| bot.id == created_a.id));

    // --- Persistence across a fresh Application (restart) ---
    drop(client);
    drop(app);
    let app2 = Arc::new(Application::assemble(layout).unwrap());
    let client2 = Arc::new(InProcessRuntimeClient::new(
        app2.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let listed = ask_bots(&client2, BotRequest::List).await;
    let bots = match listed {
        BotResponse::List { bots } => bots,
        other => panic!("expected List, got {other:?}"),
    };
    let persisted = bots
        .iter()
        .find(|bot| bot.id == created_b.id)
        .expect("Bot B survived restart");
    assert_eq!(persisted.name, "MuxLayer Maintainer");
    assert_eq!(persisted.soul, created_b.soul);
    assert_eq!(persisted.config_version, created_b.config_version);
    assert_eq!(
        persisted.config.default_workspace,
        created_b.config.default_workspace
    );
}
