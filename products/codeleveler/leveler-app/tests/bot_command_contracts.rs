//! R1.1 command authority and idempotency contracts for trusted-local Bot
//! management. These tests run the real Application, Bot store and Session
//! database; no provider call is involved in management commands.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotRequest, BotResponse, BotUpdate, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_model::{ModelRef, ThinkingLevel};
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
        BotResponse::List { bots } => bots.into_iter().next().expect("one Bot"),
        other => panic!("expected Bot response, got {other:?}"),
    }
}

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error response, got {other:?}"),
    }
}

fn create_payload(workspace: &Path, name: &str, soul: &str) -> BotCreate {
    BotCreate {
        name: name.into(),
        description: format!("tightly scoped {name}"),
        soul: Some(soul.into()),
        model: None,
        thinking: None,
        default_workspace: Some(workspace.display().to_string()),
        permission_mode: None,
    }
}

#[tokio::test]
async fn bot_management_commands_are_idempotent_and_retry_safe() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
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
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("configs"),
        home.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::parse("mock/m").unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bots_db = home.path().join("bots/bots.db");

    // --- V-C01 / V-C02: Create retries reuse the receipt only for identical intent ---
    let create_id = CommandId::new("create-maintainer");
    let first = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(create_id.clone()),
                create: create_payload(
                    workspace.path(),
                    "Maintainer",
                    "# Maintainer\n\nAudit only.\n",
                ),
            },
        )
        .await,
    );
    let retried = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(create_id.clone()),
                create: create_payload(
                    workspace.path(),
                    "Maintainer",
                    "# Maintainer\n\nAudit only.\n",
                ),
            },
        )
        .await,
    );
    assert_eq!(
        retried.id, first.id,
        "identical Create retry returns the same Bot"
    );
    let list = ask_bots(&client, BotRequest::List).await;
    let count = match list {
        BotResponse::List { bots } => bots.len(),
        other => panic!("expected list, got {other:?}"),
    };
    assert_eq!(count, 1, "identical Create retry creates no second Bot");

    let drift = ask_bots(
        &client,
        BotRequest::Create {
            request_id: Some(create_id.clone()),
            create: create_payload(workspace.path(), "Different intent", "# Different\n"),
        },
    )
    .await;
    let (code, message) = expect_error(drift);
    assert_eq!(
        code, "conflict",
        "same command identity with different Create payload must conflict: {message}"
    );

    // --- V-C02 / V-C07: OpenChat receipt is bound to action, Bot and payload ---
    let second_bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::new("create-scout")),
                create: create_payload(workspace.path(), "Scout", "# Scout\n\nRead only.\n"),
            },
        )
        .await,
    );
    let open_id = CommandId::new("open-maintainer-new");
    let first_open = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: first.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(open_id.clone()),
            placement: Default::default(),
        },
    )
    .await;
    let first_session = match first_open {
        BotResponse::Chat {
            session_id,
            created,
            ..
        } => {
            assert!(created);
            session_id
        }
        other => panic!("expected Chat, got {other:?}"),
    };
    let open_retry = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: first.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(open_id.clone()),
            placement: Default::default(),
        },
    )
    .await;
    match open_retry {
        BotResponse::Chat {
            session_id,
            created,
            ..
        } => {
            assert_eq!(
                session_id, first_session,
                "identical OpenChat retry reuses the session"
            );
            assert!(!created, "retry reports that no second session was created");
        }
        other => panic!("expected Chat, got {other:?}"),
    }
    let session_count = |response: BotResponse| match response {
        BotResponse::Bot { bot } => bot.sessions.len(),
        other => panic!("expected Bot, got {other:?}"),
    };
    assert_eq!(
        session_count(
            ask_bots(
                &client,
                BotRequest::Get {
                    bot_ref: first.id.to_string(),
                },
            )
            .await
        ),
        1
    );

    let wrong_bot = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: second_bot.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(open_id.clone()),
            placement: Default::default(),
        },
    )
    .await;
    let (code, message) = expect_error(wrong_bot);
    assert_eq!(
        code, "conflict",
        "reusing an OpenChat command identity for another Bot must conflict: {message}"
    );
    assert_eq!(
        session_count(
            ask_bots(
                &client,
                BotRequest::Get {
                    bot_ref: second_bot.id.to_string(),
                },
            )
            .await
        ),
        0,
        "a rejected OpenChat must not create a session for the other Bot"
    );
    assert_eq!(
        session_count(
            ask_bots(
                &client,
                BotRequest::Get {
                    bot_ref: first.id.to_string(),
                },
            )
            .await
        ),
        1,
        "a rejected cross-Bot retry must not add sessions to the original Bot"
    );

    let action_collision = ask_bots(
        &client,
        BotRequest::Create {
            request_id: Some(open_id.clone()),
            create: create_payload(workspace.path(), "Collision", "# Collision\n"),
        },
    )
    .await;
    let (code, message) = expect_error(action_collision);
    assert_eq!(
        code, "conflict",
        "reusing an OpenChat command identity for Create must conflict: {message}"
    );
    let list2 = ask_bots(&client, BotRequest::List).await;
    let count2 = match list2 {
        BotResponse::List { bots } => bots.len(),
        other => panic!("expected list, got {other:?}"),
    };
    assert_eq!(count2, 2, "conflicting Create must not add a Bot");

    // --- V-C04 / V-C07: response loss after session creation and identity attach ---
    // Simulate a crash after the runtime session + identity existed but before
    // the Bot-level receipt was written: the retry must recover the same
    // session instead of creating a second one.
    {
        let conn = rusqlite::Connection::open(&bots_db).unwrap();
        conn.execute(
            "DELETE FROM bot_commands WHERE request_id = ?1",
            rusqlite::params![open_id.as_str()],
        )
        .unwrap();
    }
    let db = app.open_database().await.unwrap();
    assert!(
        SessionRepository::new(&db)
            .clear_identity(&first_session)
            .await
            .unwrap()
    );
    let recovered = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: first.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(open_id.clone()),
            placement: Default::default(),
        },
    )
    .await;
    let recovered_session = match recovered {
        BotResponse::Chat {
            session_id,
            created,
            ..
        } => {
            assert!(
                !created,
                "crash recovery must not claim it created a session that already existed"
            );
            session_id
        }
        other => panic!("expected Chat after recovery, got {other:?}"),
    };
    assert_eq!(
        recovered_session, first_session,
        "retry after lost Bot receipt recovers the existing Runtime session"
    );
    assert_eq!(
        session_count(
            ask_bots(
                &client,
                BotRequest::Get {
                    bot_ref: first.id.to_string(),
                },
            )
            .await
        ),
        1,
        "lost receipt recovery creates no duplicate session"
    );

    // --- V-C06: a failed receipt write must roll back Create atomically ---
    let fail_id = CommandId::new("create-rollback");
    {
        let conn = rusqlite::Connection::open(&bots_db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_bot_receipt BEFORE INSERT ON bot_commands \
             BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END;",
        )
        .unwrap();
    }
    let failed = ask_bots(
        &client,
        BotRequest::Create {
            request_id: Some(fail_id.clone()),
            create: create_payload(workspace.path(), "Rollback", "# Rollback\n"),
        },
    )
    .await;
    let (_, _) = expect_error(failed);
    {
        let conn = rusqlite::Connection::open(&bots_db).unwrap();
        conn.execute("DROP TRIGGER reject_bot_receipt", []).unwrap();
    }
    let after_failure = match ask_bots(&client, BotRequest::List).await {
        BotResponse::List { bots } => bots,
        other => panic!("expected list, got {other:?}"),
    };
    assert_eq!(
        after_failure.len(),
        2,
        "a failed Create receipt must roll back the Bot row and files"
    );
    assert!(
        after_failure.iter().all(|bot| bot.name != "Rollback"),
        "rolled-back Bot must not be visible"
    );
    let retried_after_failure = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(fail_id.clone()),
                create: create_payload(workspace.path(), "Rollback", "# Rollback\n"),
            },
        )
        .await,
    );
    assert_eq!(retried_after_failure.name, "Rollback");
    assert_eq!(
        match ask_bots(&client, BotRequest::List).await {
            BotResponse::List { bots } => bots.len(),
            other => panic!("expected list, got {other:?}"),
        },
        3,
        "retry after a rolled-back Create produces exactly one Bot"
    );

    // --- V-C04 / V-C06: failed OpenChat receipt write must not leave a session ---
    let open_fail = CommandId::new("open-rollback");
    {
        let conn = rusqlite::Connection::open(&bots_db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_bot_open_receipt BEFORE INSERT ON bot_commands \
             BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END;",
        )
        .unwrap();
    }
    let failed_open = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: second_bot.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(open_fail.clone()),
            placement: Default::default(),
        },
    )
    .await;
    let _ = expect_error(failed_open);
    {
        let conn = rusqlite::Connection::open(&bots_db).unwrap();
        conn.execute("DROP TRIGGER reject_bot_open_receipt", [])
            .unwrap();
    }
    assert_eq!(
        session_count(
            ask_bots(
                &client,
                BotRequest::Get {
                    bot_ref: second_bot.id.to_string(),
                },
            )
            .await
        ),
        0,
        "a failed OpenChat receipt must roll back the session it would have associated"
    );
    let retried_open = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: second_bot.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(open_fail),
            placement: Default::default(),
        },
    )
    .await;
    match retried_open {
        BotResponse::Chat { created, .. } => assert!(created),
        other => panic!("expected Chat, got {other:?}"),
    }
    assert_eq!(
        session_count(
            ask_bots(
                &client,
                BotRequest::Get {
                    bot_ref: second_bot.id.to_string(),
                },
            )
            .await
        ),
        1,
        "retry after a rolled-back OpenChat creates exactly one session"
    );

    // --- V-C05: concurrent updates from two clients (CLI/TUI shape) keep one CAS winner ---
    let race_bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::new("create-race")),
                create: create_payload(workspace.path(), "Race", "# Race\n"),
            },
        )
        .await,
    );
    let mut update_a = race_bot.clone();
    update_a.name = "Race CLI".into();
    update_a.description = "from CLI".into();
    let mut update_b = race_bot.clone();
    update_b.name = "Race TUI".into();
    update_b.description = "from TUI".into();
    let (result_a, result_b) = tokio::join!(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: race_bot.id.to_string(),
                expected_version: 1,
                update: BotUpdate {
                    name: update_a.name,
                    description: update_a.description,
                    config: update_a.config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        ),
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: race_bot.id.to_string(),
                expected_version: 1,
                update: BotUpdate {
                    name: update_b.name,
                    description: update_b.description,
                    config: update_b.config,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
    );
    let (winner_name, conflict_code) = match (result_a, result_b) {
        (BotResponse::Bot { bot }, BotResponse::Error { code, .. }) => (bot.name, code),
        (BotResponse::Error { code, .. }, BotResponse::Bot { bot }) => (bot.name, code),
        (left, right) => panic!("expected exactly one CAS winner, got {left:?} / {right:?}"),
    };
    assert_eq!(conflict_code, "conflict");
    assert!(
        winner_name == "Race CLI" || winner_name == "Race TUI",
        "the final Bot must be exactly one submitted update"
    );
    let final_race = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: race_bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(final_race.name, winner_name);
    assert_eq!(final_race.config_version, 2);
    let listed = match ask_bots(&client, BotRequest::List).await {
        BotResponse::List { bots } => bots,
        other => panic!("expected list, got {other:?}"),
    };
    assert_eq!(
        listed
            .iter()
            .filter(|bot| bot.name.starts_with("Race "))
            .count(),
        1,
        "two concurrent updates never create a second authority"
    );

    // --- Thinking override preservation and explicit clear semantics ---
    // No launch model here: the legacy update must preserve the override
    // even before a compatible model has been configured.
    let client = Arc::new(InProcessRuntimeClient::new_without_model(
        app.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
        false,
    ));
    let thinking_bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: "Thinking Bot".into(),
                    description: "Keeps its thinking override".into(),
                    soul: Some("# Thinking\n".into()),
                    model: None,
                    thinking: Some(ThinkingLevel::Off),
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    assert_eq!(thinking_bot.config.thinking, Some(ThinkingLevel::Off));

    // An older client that renames without knowing `thinking` omits both
    // `config.thinking` and `clear_thinking`; the saved override must survive.
    let legacy_update: BotUpdate = serde_json::from_value(serde_json::json!({
        "name": "Renamed by old client",
        "description": thinking_bot.description.clone(),
        "config": {
            "default_workspace": thinking_bot.config.default_workspace.clone(),
            "permission_mode": "request_approval"
        }
    }))
    .unwrap();
    assert!(!legacy_update.clear_thinking);
    let renamed = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: thinking_bot.id.to_string(),
                expected_version: thinking_bot.config_version,
                update: legacy_update,
            },
        )
        .await,
    );
    assert_eq!(renamed.name, "Renamed by old client");
    assert_eq!(
        renamed.config.thinking,
        Some(ThinkingLevel::Off),
        "an update that omits thinking must keep the existing override"
    );

    // An explicit value sets the override; Auto stays distinct from inherit.
    let mut set_auto = renamed.config.clone();
    set_auto.thinking = Some(ThinkingLevel::Auto);
    let auto = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: renamed.id.to_string(),
                expected_version: renamed.config_version,
                update: BotUpdate {
                    name: renamed.name.clone(),
                    description: renamed.description.clone(),
                    config: set_auto,
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(auto.config.thinking, Some(ThinkingLevel::Auto));

    // Setting a value and clearing it in the same update is rejected rather
    // than silently ordered.
    let mut conflicting = auto.config.clone();
    conflicting.thinking = Some(ThinkingLevel::Off);
    let (code, message) = expect_error(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: auto.id.to_string(),
                expected_version: auto.config_version,
                update: BotUpdate {
                    name: auto.name.clone(),
                    description: auto.description.clone(),
                    config: conflicting,
                    default_workspace_change: Default::default(),
                    clear_thinking: true,
                },
            },
        )
        .await,
    );
    assert_eq!(
        code, "invalid",
        "explicit set and clear must conflict: {message}"
    );
    assert!(message.to_lowercase().contains("thinking"), "{message}");

    // No thinking value plus clear_thinking=true restores inheritance.
    let mut cleared_config = auto.config.clone();
    cleared_config.thinking = None;
    let cleared = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: auto.id.to_string(),
                expected_version: auto.config_version,
                update: BotUpdate {
                    name: auto.name.clone(),
                    description: auto.description.clone(),
                    config: cleared_config,
                    default_workspace_change: Default::default(),
                    clear_thinking: true,
                },
            },
        )
        .await,
    );
    assert_eq!(cleared.config.thinking, None);
}
