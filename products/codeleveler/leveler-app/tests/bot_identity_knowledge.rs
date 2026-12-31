//! Persistent Bot identity, shared Agent capability and shared-knowledge checks
//! against the real Application and Runtime, with a scripted OpenAI-compatible
//! provider so the exact model-visible request can be inspected. Capture and
//! Dream are disabled; MindSpace state/Vault/index, policy enforcement and the
//! commit authority are the production implementations.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{BotCreate, BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SearchOptions, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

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
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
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
        other => panic!("expected Bot response, got {other:?}"),
    }
}

async fn wait_for_turn_end(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "turn did not settle");
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(event)) => match event {
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => return,
                _ => continue,
            },
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => panic!("turn event stream closed"),
            Err(_) => panic!("turn did not settle"),
        }
    }
}

async fn submit_turn(client: &Arc<InProcessRuntimeClient>, session: &SessionId, text: &str) {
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
        .expect("admit message");
    wait_for_turn_end(&mut events).await;
}

fn workspace_key(workspace: &Path) -> String {
    format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(workspace)
    )
}

#[tokio::test]
async fn bot_identity_is_injected_with_shared_tools_and_shared_mindspace() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-knowledge-key");
    }
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
recall_limit = 5
recall_max_bytes = 4096
"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
    let server = MockServer::start(vec![
        text_response("ordinary-done"),
        text_response("bot-b-done-1"),
        text_response("bot-c-done-1"),
        text_response("bot-a-done-1"),
        text_response("bot-b-done-2"),
    ])
    .await;
    std::fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("configs/models/m.yaml"),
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

    let ms_config =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let space = init_space(
        &ms_config,
        "Bot shared knowledge fixture",
        SpaceKind::Personal,
    )
    .unwrap();
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key(workspace.path()), &space.space_id)
        .unwrap();

    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.join("configs"),
        home.join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    let bot_a = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Shared Contributor".into(),
                    description: "Contributes shared project knowledge".into(),
                    soul: Some(
                        "# Contributor SOUL\n\nRecord only verified project facts.\n".into(),
                    ),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let bot_b = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: "Authorized Reader".into(),
                    description: "Reads shared project knowledge".into(),
                    soul: Some("# Reader SOUL\n\nUse only shared project facts.\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let bot_c = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: "Restricted Reader".into(),
                    description: "Reads a different knowledge subtree".into(),
                    soul: Some(
                        "# Restricted SOUL\n\nStay inside your authorized knowledge subtree.\n"
                            .into(),
                    ),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    // Full is explicit authority for the session; the Bot's
                    // workspace and knowledge boundaries must still hold.
                    permission_mode: Some(PermissionProfile::FullAccess),
                },
            },
        )
        .await,
    );
    assert_eq!(
        bot_a.config.permission_mode,
        PermissionProfile::RequestApproval
    );
    assert_eq!(
        bot_b.config.permission_mode,
        PermissionProfile::RequestApproval
    );
    assert_eq!(bot_c.config.permission_mode, PermissionProfile::FullAccess);
    assert_ne!(bot_a.id, bot_b.id);

    // --- Bot A contributes one authoritative note via MindSpace commit ---
    let marker = "BOT_KNOWLEDGE_MARKER_9941";
    let remembered = ask_bots(
        &client,
        BotRequest::Remember {
            bot_ref: bot_a.id.to_string(),
            content: format!("{marker}\n\nThe runtime has one unified shared MindSpace."),
        },
    )
    .await;
    let memory = match remembered {
        BotResponse::Memory { result, .. } => result,
        other => panic!("expected Memory response, got {other:?}"),
    };
    assert!(memory.ok, "{}", memory.message);
    let note_path = memory.path.clone().expect("note path");
    assert!(
        note_path.starts_with(&format!("06-Memory/Bots/{}/", bot_a.id)),
        "MSM: Bot remember writes its private Bot memory scope: {note_path}"
    );
    let note_file = ms_config.vault_path.join(&note_path);
    let note_text = std::fs::read_to_string(&note_file).unwrap();
    assert!(note_text.contains(marker));
    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    let hits = service
        .search(
            marker,
            &SearchOptions {
                limit: 10,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(
        hits.results.len(),
        1,
        "one authoritative note in the shared index"
    );
    assert_eq!(hits.results[0].node_id, memory.node_id.clone().unwrap());
    let node = service.get_node(&memory.node_id.clone().unwrap()).unwrap();
    let revision = service
        .state()
        .get_revision(&space.space_id, &node.current_revision_id)
        .unwrap()
        .expect("revision recorded");
    assert_eq!(
        revision.author.principal_id,
        format!("bot:{}", bot_a.id),
        "provenance keeps the trusted Bot principal"
    );
    // Every Bot shares the same MindSpace and contributes with its own
    // principal, regardless of its permission tier.
    let peer = ask_bots(
        &client,
        BotRequest::Remember {
            bot_ref: bot_c.id.to_string(),
            content: "BOT_C_PEER_NOTE\n\nShared knowledge from a peer Bot.".into(),
        },
    )
    .await;
    let peer = match peer {
        BotResponse::Memory { result, .. } => result,
        other => panic!("expected Memory response, got {other:?}"),
    };
    assert!(peer.ok, "{}", peer.message);
    let peer_node = service.get_node(&peer.node_id.clone().unwrap()).unwrap();
    let peer_revision = service
        .state()
        .get_revision(&space.space_id, &peer_node.current_revision_id)
        .unwrap()
        .expect("peer revision recorded");
    assert_eq!(
        peer_revision.author.principal_id,
        format!("bot:{}", bot_c.id),
        "each Bot keeps its own provenance principal"
    );
    assert!(
        walk_files(&ms_config.vault_path)
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(&path).ok())
            .any(|text| text.contains("BOT_C_PEER_NOTE")),
        "peer Bot contribution reaches the shared Vault"
    );

    // Secret-shaped content is refused by the existing MindSpace secret gate.
    let secret_refused = ask_bots(
        &client,
        BotRequest::Remember {
            bot_ref: bot_a.id.to_string(),
            content:
                "Credential note with api_key = sk-TESTONLY-abcdefghijklmnopqrstuvwxyz0123456789"
                    .into(),
        },
    )
    .await;
    let secret_refused = match secret_refused {
        BotResponse::Memory { result, .. } => result,
        other => panic!("expected Memory response, got {other:?}"),
    };
    assert!(
        !secret_refused.ok,
        "secret-shaped content must not be indexed as knowledge"
    );
    assert!(
        !walk_files(&ms_config.vault_path)
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(&path).ok())
            .any(|text| text.contains("sk-TESTONLY")),
        "secret leaked into the Vault"
    );

    // --- Real sessions: ordinary Chat and each Bot receive the right context ---
    let ordinary = app.create_session(&model, "ordinary chat").await.unwrap();
    let bot_a_session = match ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: bot_a.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    };
    let bot_b_session = match ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: bot_b.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    };
    let bot_c_session = match ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: bot_c.id.to_string(),
            session_id: None,
            new_session: true,
            request_id: None,
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    };

    // A shared knowledge note in the Vault is recalled by every identity as
    // trailing query context (not a Bot-private memory note).
    let shared_marker = "SHARED_VAULT_NOTE_7744";
    std::fs::write(
        ms_config.vault_path.join("00-Inbox/shared-workspace.md"),
        format!("# Shared workspace\n\nShared knowledge note {shared_marker}.\n"),
    )
    .unwrap();
    service.reconcile().unwrap();
    service.rebuild_index().unwrap();

    // Ordinary Chat: no Bot identity enters and Bot-private memory is not
    // recalled; the shared Vault note is recalled as trailing context.
    submit_turn(&client, &ordinary, "What does the shared knowledge say?").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1);
    let ordinary_body = &bodies[0];
    assert!(
        !ordinary_body.contains(marker),
        "ordinary Chat must not recall a Bot-private memory note"
    );
    assert!(
        ordinary_body.contains(shared_marker),
        "ordinary Chat recalls the shared Vault note"
    );
    assert!(
        !ordinary_body.contains("BOT IDENTITY BRIEF"),
        "Chat must not inherit Bot identity"
    );
    assert!(
        !ordinary_body.contains("CURRENT IDENTITY REMINDER"),
        "Chat must not inherit the Bot request reminder"
    );
    assert!(!ordinary_body.contains("Contributor SOUL"));

    // Bot B: identity + shared recall + bounded tools.
    submit_turn(
        &client,
        &bot_b_session,
        "What does the shared knowledge say?",
    )
    .await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2);
    let bot_b_body = &bodies[1];
    assert!(
        !bot_b_body.contains(marker),
        "Bot B must not recall Bot A's private memory"
    );
    assert!(bot_b_body.contains("BOT IDENTITY BRIEF"));
    assert!(bot_b_body.contains("CURRENT IDENTITY REMINDER"));
    assert!(bot_b_body.contains("current SOUL version is 1"));
    assert!(bot_b_body.contains("Authorized Reader"));
    assert!(bot_b_body.contains("# Reader SOUL"));
    assert!(
        bot_b_body.contains(shared_marker),
        "authorized Bot reads the shared Vault note"
    );
    {
        let parsed: serde_json::Value = serde_json::from_str(bot_b_body).unwrap();
        let messages = parsed["messages"].as_array().expect("messages array");
        let leading_system = messages[0]["content"].as_str().unwrap_or("");
        assert!(
            !leading_system.contains(shared_marker),
            "query-specific MindSpace recall must not sit in the cached system prefix: {leading_system}"
        );
        let trailing_recall = messages.iter().skip(1).any(|message| {
            message["content"]
                .as_str()
                .is_some_and(|text| text.contains(shared_marker))
        });
        assert!(
            trailing_recall,
            "the recall brief must travel after the transcript as request-ephemeral context: {bot_b_body}"
        );
    }
    assert!(
        bot_b_body.contains("lower authority than the Runtime contract"),
        "SOUL priority is stated in the request"
    );
    // Capability parity: the Bot sees the same tool surface as an ordinary
    // Chat session in the same workspace, and no Bot-specific allowlist gate.
    let tool_names = |body: &str| -> Vec<String> {
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        let mut names: Vec<String> = parsed["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| {
                tool.pointer("/function/name")
                    .or_else(|| tool.get("name"))
                    .and_then(|name| name.as_str())
                    .map(str::to_owned)
            })
            .collect();
        names.sort();
        names
    };
    assert!(
        bot_b_body.contains("\"name\":\"command\""),
        "Bot inherits the shared command tool: {bot_b_body}"
    );
    assert!(
        bot_b_body.contains("\"name\":\"read\""),
        "Bot inherits the shared read tool"
    );
    assert_eq!(
        tool_names(bot_b_body),
        tool_names(ordinary_body),
        "equal execution conditions yield the same tool surface for Chat and Bot"
    );

    // Bot A: its own SOUL, not the other Bot's.
    submit_turn(
        &client,
        &bot_a_session,
        "What does the shared knowledge say?",
    )
    .await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 3);
    let bot_a_body = &bodies[2];
    assert!(bot_a_body.contains("# Contributor SOUL"));
    assert!(!bot_a_body.contains("# Reader SOUL"));
    assert!(bot_a_body.contains("Shared Contributor"));
    assert!(
        bot_a_body.contains(marker),
        "Bot A recalls its own private Bot memory"
    );
    assert!(bot_a_body.contains(shared_marker));

    // Bot C: shared MindSpace recall reaches every Bot in the same workspace.
    submit_turn(
        &client,
        &bot_c_session,
        "What does the shared knowledge say?",
    )
    .await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 4);
    let bot_c_body = &bodies[3];
    assert!(bot_c_body.contains("# Restricted SOUL"));
    assert!(
        !bot_c_body.contains(marker),
        "Bot C must not recall Bot A's private memory: {bot_c_body}"
    );
    assert!(
        bot_c_body.contains(shared_marker),
        "shared Vault knowledge recall is available to peer Bots: {bot_c_body}"
    );

    // --- SOUL edit takes effect on the next turn, preserving identity ---
    let updated_soul = expect_bot(
        ask_bots(
            &client,
            BotRequest::SetSoul {
                bot_ref: bot_b.id.to_string(),
                expected_version: bot_b.config_version,
                expected_soul_sha256: Some(bot_b.soul_sha256.clone()),
                soul: "# Reader SOUL v2\n\nPrefer shared project evidence over guesses.\n".into(),
            },
        )
        .await,
    );
    submit_turn(&client, &bot_b_session, "Second turn after SOUL update.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 5);
    let bot_b_second = &bodies[4];
    assert!(bot_b_second.contains("Reader SOUL v2"));
    assert!(bot_b_second.contains("current SOUL version is 2"));
    assert!(bot_b_second.contains("Current SOUL heading: # Reader SOUL v2"));
    assert!(
        !bot_b_second.contains("# Reader SOUL\n"),
        "old SOUL is replaced"
    );
    assert!(bot_b_second.contains("Authorized Reader"));
    let snapshot = client.snapshot(&bot_b_session).await.unwrap();
    assert_eq!(snapshot.identity.unwrap().id, bot_b.id.as_str());
    assert_eq!(updated_soul.id, bot_b.id);

    // --- Concurrent contributions from two Bots do not overwrite each other ---
    let bot_d = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: "Second Contributor".into(),
                    description: "Concurrent contributor".into(),
                    soul: Some("# Second Contributor SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let (one, two) = tokio::join!(
        ask_bots(
            &client,
            BotRequest::Remember {
                bot_ref: bot_a.id.to_string(),
                content: "Concurrent Alpha fact\n\nAlpha content CONCURRENT_ALPHA_77".into(),
            }
        ),
        ask_bots(
            &client,
            BotRequest::Remember {
                bot_ref: bot_d.id.to_string(),
                content: "Concurrent Beta fact\n\nBeta content CONCURRENT_BETA_88".into(),
            }
        )
    );
    let one = match one {
        BotResponse::Memory { result, .. } => result,
        other => panic!("{other:?}"),
    };
    let two = match two {
        BotResponse::Memory { result, .. } => result,
        other => panic!("{other:?}"),
    };
    assert!(one.ok, "{}", one.message);
    assert!(two.ok, "{}", two.message);
    assert_ne!(one.path, two.path);
    let alpha =
        std::fs::read_to_string(ms_config.vault_path.join(one.path.as_ref().unwrap())).unwrap();
    let beta =
        std::fs::read_to_string(ms_config.vault_path.join(two.path.as_ref().unwrap())).unwrap();
    assert!(alpha.contains("CONCURRENT_ALPHA_77"));
    assert!(beta.contains("CONCURRENT_BETA_88"));

    // --- User edit + reconcile: consumers see the latest authoritative bytes ---
    let edited = format!("{note_text}\n\nUSER_EDIT_MARKER_5522\n");
    std::fs::write(&note_file, &edited).unwrap();
    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    service.reconcile().unwrap();
    let hits = service
        .search(
            "USER_EDIT_MARKER_5522",
            &SearchOptions {
                limit: 5,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(hits.results.len(), 1);
    let fresh = service.get_node(&memory.node_id.clone().unwrap()).unwrap();
    assert!(
        fresh.content_hash != "0000000000000000000000000000000000000000000000000000000000000000"
    );
    let recalled = service
        .recall("USER_EDIT_MARKER_5522", 3, 512, 2048)
        .unwrap();
    assert!(
        recalled
            .items
            .iter()
            .any(|item| item.excerpt.contains("USER_EDIT_MARKER_5522"))
    );
    // The Bot B session is still linked after the user edit and update path.
    let view = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: bot_b.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(view.id, bot_b.id);

    // --- Bot C is FullAccess, yet the shared read tool cannot read Bot A's
    //     private memory note: identity scope is checked before the Space ACL.
    let bodies_before = server.request_bodies().await.len();
    server.clear().await;
    server
        .push(tool_call_response(
            "call_read_other_bot",
            "read",
            serde_json::json!({ "path": note_file.to_string_lossy() }),
        ))
        .await;
    server.push(text_response("read attempt finished")).await;
    submit_turn(
        &client,
        &bot_c_session,
        "Read the other Bot's private memory note.",
    )
    .await;
    let bodies = server.request_bodies().await;
    let read_followup = bodies
        .iter()
        .skip(bodies_before)
        .find(|body| body.contains("Memory read denied"))
        .unwrap_or_else(|| {
            panic!(
                "Bot C read of another Bot's memory was not denied: {:?}",
                bodies.iter().skip(bodies_before).collect::<Vec<_>>()
            )
        });
    assert!(
        !read_followup.contains("The runtime has one unified shared MindSpace.")
            && !read_followup.contains("USER_EDIT_MARKER_5522"),
        "denied tool result must not contain the private note body: {read_followup}"
    );
    assert!(note_file.is_file(), "the user-edited note stays intact");
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    out
}
