//! Session-scoped `/remember` for a Bot writes through the shared MindSpace
//! under the Bot principal, a Bot shares the ordinary Agent's MindSpace read
//! scope, and the model's file tool can never write directly into the Vault
//! even under FullAccess.

use std::path::Path;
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
use serde_json::json;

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

async fn remember_session(
    client: &Arc<InProcessRuntimeClient>,
    session: &SessionId,
    content: &str,
) -> leveler_client_protocol::UiMemoryActionResult {
    let mut events = client.subscribe_session(session);
    let query_id = CommandId::generate();
    client
        .issue(
            session.clone(),
            ClientCommand::RememberMemory {
                session_id: session.clone(),
                query_id: Some(query_id.clone()),
                content: content.to_owned(),
            },
        )
        .await
        .expect("issue remember");
    loop {
        match tokio::time::timeout(Duration::from_secs(20), events.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished {
                query_id: answered,
                result,
            })) if answered.as_ref() == Some(&query_id) => return result,
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no memory answer: {error}"),
        }
    }
}

async fn create_bot(
    client: &Arc<InProcessRuntimeClient>,
    workspace: &Path,
    name: &str,
    _tools: Vec<&str>,
    _read: Vec<&str>,
    _write: Vec<&str>,
    mode: Option<PermissionProfile>,
) -> leveler_client_protocol::bot::BotView {
    expect_bot(
        ask_bots(
            client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: name.to_owned(),
                    description: String::new(),
                    soul: Some(format!("# {name} SOUL\n")),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.display().to_string()),
                    permission_mode: mode,
                },
            },
        )
        .await,
    )
}

async fn open_chat(client: &Arc<InProcessRuntimeClient>, bot_id: &str) -> SessionId {
    match ask_bots(
        client,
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

fn workspace_key(workspace: &Path) -> String {
    format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(workspace)
    )
}

async fn wait_turn_end(events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "turn did not settle");
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Ok(
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted,
            )) => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => panic!("event stream closed"),
            Err(_) => panic!("turn did not settle"),
        }
    }
}

async fn wait_for_request(server: &MockServer, count: usize) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while server.request_count() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {count} requests, got {}", server.request_count()));
}

#[tokio::test]
async fn session_remember_uses_bot_principal_and_file_tools_cannot_write_the_vault() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-session-remember-key");
    }
    let vault = home.join("mindspace/vault");
    let allowed_target = vault.join("00-Inbox/direct-attempt.md");
    let blocked_target = vault.join("03-Knowledge/other/direct-attempt.md");
    let release = Arc::new(tokio::sync::Notify::new());
    let MockResponse::Sse { body } = tool_call_response(
        "scope_revoked",
        "read",
        serde_json::json!({"path": vault.join("selected/revoked.md")}),
    ) else {
        unreachable!()
    };
    let server = MockServer::start(vec![
        tool_call_response(
            "call_direct_write_blocked",
            "write",
            serde_json::json!({
                "path": blocked_target.display().to_string(),
                "content": "DIRECT_VAULT_WRITE_SHOULD_NOT_LAND_9911"
            }),
        ),
        tool_call_response(
            "call_direct_write_allowed",
            "write",
            serde_json::json!({
                "path": "bot-workspace-write.txt",
                "content": "workspace write is allowed\n"
            }),
        ),
        text_response("write-boundary-done"),
        tool_call_response(
            "scope_positive",
            "read",
            serde_json::json!({"path": vault.join("selected/ok.md")}),
        ),
        tool_call_response(
            "scope_regular_file",
            "read",
            serde_json::json!({"path": vault.join("unrelated.md")}),
        ),
        #[cfg(unix)]
        tool_call_response(
            "scope_redirected_directory",
            "read",
            serde_json::json!({"path": vault.join("private/other.md")}),
        ),
        MockResponse::GatedSse {
            first: ": waiting for revocation\n\n".into(),
            tail: body,
            release: release.clone(),
        },
        text_response("read-boundary-done"),
    ])
    .await;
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
    let specialist = MockServer::start(Vec::new()).await;
    for (provider, model, api) in [("mock", "m", &server), ("mockw", "m2", &specialist)] {
        std::fs::write(
            home.join(format!("configs/providers/{provider}.yaml")),
            format!(
                "id: {provider}\nprotocol: openai_chat\nbase_url: {}\n",
                api.base_url()
            ),
        )
        .unwrap();
        let model_config = r#"
id: MODEL
provider: PROVIDER
model_id: MODEL
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#
        .replace("PROVIDER", provider)
        .replace("MODEL", model);
        std::fs::write(
            home.join(format!("configs/models/{model}.yaml")),
            model_config,
        )
        .unwrap();
    }
    let ms_config =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let space = init_space(&ms_config, "Bot session remember", SpaceKind::Personal).unwrap();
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
    let model = ModelRef::parse("mock/m").unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    // --- Session `/remember` writes under the Bot principal and scope ------
    let writer = create_bot(
        &client,
        workspace.path(),
        "Inbox Writer",
        vec!["read"],
        vec!["*"],
        vec!["00-Inbox/"],
        None,
    )
    .await;
    let writer_session = open_chat(&client, writer.id.as_str()).await;
    let marker = "BOT_SESSION_REMEMBER_MARKER_6612";
    let saved = remember_session(
        &client,
        &writer_session,
        &format!("{marker}\n\nRemembered through the Bot conversation."),
    )
    .await;
    assert!(
        saved.ok,
        "Bot session remember within scope succeeds: {}",
        saved.message
    );
    assert!(
        saved.message.contains("06-Memory/Bots/"),
        "MSM: Bot remember writes its private memory scope: {}",
        saved.message
    );
    let bot_dir = vault.join("06-Memory/Bots").join(writer.id.as_str());
    let written = walk_files(&bot_dir)
        .into_iter()
        .find(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(marker)))
        .expect("the note exists under the Bot private memory directory");
    assert!(written.starts_with(&bot_dir));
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
    assert_eq!(hits.results.len(), 1);
    let node = service.get_node(&hits.results[0].node_id).unwrap();
    let revision = service
        .state()
        .get_revision(&space.space_id, &node.current_revision_id)
        .unwrap()
        .expect("revision recorded");
    assert_eq!(
        revision.author.principal_id,
        format!("bot:{}", writer.id),
        "revision provenance names the trusted Bot principal"
    );

    let peer = create_bot(
        &client,
        workspace.path(),
        "Peer Writer",
        vec!["read"],
        vec!["*"],
        vec!["03-Knowledge/only/"],
        None,
    )
    .await;
    let peer_session = open_chat(&client, peer.id.as_str()).await;
    let peer_marker = "BOT_SHARED_REMEMBER_MARKER_7723";
    let peer_saved = remember_session(
        &client,
        &peer_session,
        &format!("{peer_marker}\n\nShared knowledge from a peer Bot."),
    )
    .await;
    assert!(
        peer_saved.ok,
        "every Bot shares the same MindSpace write surface: {}",
        peer_saved.message
    );
    let peer_dir = vault.join("06-Memory/Bots").join(peer.id.as_str());
    let peer_note = walk_files(&peer_dir)
        .into_iter()
        .find(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(peer_marker)))
        .expect("peer note lands under its own Bot memory directory");
    assert!(peer_note.starts_with(&peer_dir));
    let peer_hits = service
        .search(
            peer_marker,
            &SearchOptions {
                limit: 10,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(peer_hits.results.len(), 1);
    let peer_node = service.get_node(&peer_hits.results[0].node_id).unwrap();
    let peer_revision = service
        .state()
        .get_revision(&space.space_id, &peer_node.current_revision_id)
        .unwrap()
        .expect("peer revision recorded");
    assert_eq!(
        peer_revision.author.principal_id,
        format!("bot:{}", peer.id),
        "each Bot keeps its own provenance principal even on shared knowledge"
    );

    // --- Model file tools cannot write the Vault, even at FullAccess -------
    let tool_bot = create_bot(
        &client,
        workspace.path(),
        "Direct Writer",
        vec!["read", "write"],
        vec!["*"],
        vec!["00-Inbox/"],
        Some(PermissionProfile::FullAccess),
    )
    .await;
    let tool_session = open_chat(&client, tool_bot.id.as_str()).await;
    let mut events = client.subscribe_session(&tool_session);
    client
        .issue(
            tool_session.clone(),
            ClientCommand::SubmitMessage {
                session_id: tool_session.clone(),
                content: "Write into the Vault, then into the workspace.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit tool turn");
    wait_turn_end(&mut events).await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 3);
    assert!(
        bodies[1].contains("write-protected"),
        "the Vault write refusal reaches the model: {}",
        bodies[1]
    );
    assert!(
        !allowed_target.exists() && !blocked_target.exists(),
        "no direct tool write landed in the Vault"
    );
    assert!(
        workspace.path().join("bot-workspace-write.txt").exists(),
        "the same tool can still write inside the Bot workspace"
    );

    // A configured directory can be replaced after the Bot is created.
    let reader = create_bot(
        &client,
        workspace.path(),
        "Scoped Reader",
        vec!["read"],
        vec!["selected/", "replaced/", "alias/"],
        vec![],
        Some(PermissionProfile::FullAccess),
    )
    .await;
    std::fs::create_dir(vault.join("selected")).unwrap();
    std::fs::write(vault.join("selected/ok.md"), "VISIBLE_NOTE_428").unwrap();
    std::fs::write(vault.join("selected/revoked.md"), "REVOKED_NOTE_822").unwrap();
    std::fs::write(vault.join("replaced"), "ordinary file").unwrap();
    std::fs::write(vault.join("unrelated.md"), "PRIVATE_SIBLING_533").unwrap();
    #[cfg(unix)]
    {
        std::fs::create_dir(vault.join("private")).unwrap();
        std::fs::write(vault.join("private/other.md"), "PRIVATE_ALIAS_841").unwrap();
        std::os::unix::fs::symlink("private", vault.join("alias")).unwrap();
    }
    let session = open_chat(&client, reader.id.as_str()).await;
    let mut events = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session,
                content: "Read the shared notes.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
    let gated_request = if cfg!(unix) { 7 } else { 6 };
    wait_for_request(&server, gated_request).await;
    // A non-security profile edit while the turn is in flight changes nothing
    // about the shared knowledge read surface.
    let updated = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: reader.id.to_string(),
                expected_version: reader.config_version,
                update: leveler_client_protocol::bot::BotUpdate {
                    name: reader.name.clone(),
                    description: "Updated description mid-turn".into(),
                    config: reader.config.clone(),
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(updated.description, "Updated description mid-turn");
    release.notify_one();
    wait_turn_end(&mut events).await;
    let history = server.request_bodies().await;
    assert_eq!(history.len(), gated_request + 1);
    let reads = history[3..].join(" ");
    assert!(
        reads.contains("VISIBLE_NOTE_428"),
        "shared MindSpace read reaches the note: {reads}"
    );
    assert!(
        reads.contains("PRIVATE_SIBLING_533"),
        "shared MindSpace has no per-Bot subtree restriction"
    );
    assert!(reads.contains("REVOKED_NOTE_822"));
    #[cfg(unix)]
    assert!(reads.contains("PRIVATE_ALIAS_841"));
    assert!(
        !reads.contains("write-protected")
            && !reads.contains("outside this Bot")
            && !reads.contains("outside this execution's authorized read scope"),
        "shared vault reads are not refused: {reads}"
    );
    delegated_read_rechecks_recipient(&client, &server, &specialist, &vault, workspace.path())
        .await;
}

async fn delegated_read_rechecks_recipient(
    client: &Arc<InProcessRuntimeClient>,
    server: &MockServer,
    worker: &MockServer,
    vault: &Path,
    workspace: &Path,
) {
    use leveler_client_protocol::bot::{BotGroupMode, BotUpdate};
    use leveler_client_protocol::bot_work::BotTaskCreate;

    client.install_bot_orchestration();
    let sender = create_bot(
        client,
        workspace,
        "Sender",
        vec!["worker_create", "read"],
        vec!["selected/"],
        vec![],
        None,
    )
    .await;
    let member = create_bot(
        client,
        workspace,
        "Member",
        vec!["read"],
        vec!["selected/"],
        vec![],
        None,
    )
    .await;
    let mut update = BotUpdate {
        name: member.name,
        description: member.description,
        config: member.config,
        default_workspace_change: Default::default(),
        clear_thinking: false,
    };
    update.config.model = Some(ModelRef::parse("mockw/m2").unwrap());
    let set = |expected_version, update| BotRequest::Update {
        bot_ref: member.id.to_string(),
        expected_version,
        update,
    };
    let assigned = expect_bot(ask_bots(client, set(member.config_version, update.clone())).await);
    let BotResponse::Group { group } = ask_bots(
        client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Private team".into(),
            members: vec![sender.id.clone(), member.id.clone()],
        },
    )
    .await
    else {
        panic!("create group")
    };
    let changed = ask_bots(
        client,
        BotRequest::GroupUpdate {
            budget: None,
            group_id: group.id.clone(),
            expected_version: group.version,
            name: group.name,
            members: group.members,
            roles: Default::default(),
            mode: BotGroupMode::Collaborative,
            leader: None,
            clear_budget: false,
        },
    )
    .await;
    assert!(matches!(changed, BotResponse::Group { .. }), "{changed:?}");
    let BotResponse::Group { group } = ask_bots(
        client,
        BotRequest::GroupOpen {
            group_id: group.id,
            member: sender.id.clone(),
            conversation_id: None,
            placement: None,
            new_conversation: false,
        },
    )
    .await
    else {
        panic!("open group")
    };
    let session = group.sessions[&sender.id].clone();
    let BotResponse::Task { task } = ask_bots(
        client,
        BotRequest::TaskCreate {
            bot_ref: sender.id.to_string(),
            request_id: None,
            create: BotTaskCreate {
                title: "Check".into(),
                description: "Read shared notes.".into(),
                session_id: Some(session.clone()),
                acceptance: vec![],
                workspace: None,
            },
        },
    )
    .await
    else {
        panic!("create group task")
    };
    // The main fixture holds its last response for retries until cleared.
    server.clear().await;
    let offset = server.request_bodies().await.len();
    server
        .push(tool_call_response(
            "foreign",
            "group_inspect",
            json!({"group_id":"unrelated"}),
        ))
        .await;
    server
        .push(tool_call_response(
            "lookup",
            "group_inspect",
            json!({"member_id":member.id,"history":true}),
        ))
        .await;
    server
        .push(tool_call_response(
            "delegate",
            "worker_create",
            json!({
                "task_id": task.id,
                "group_member_id": member.id,
                "title": "Review",
                "brief": "Read the notes.",
                "read_only": true
            }),
        ))
        .await;
    server.push(text_response("Delegated.")).await;
    server.push(text_response("Received.")).await;
    worker
        .push(tool_call_response(
            "allowed",
            "read",
            json!({"path":vault.join("selected/ok.md")}),
        ))
        .await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let MockResponse::Sse { body } = tool_call_response(
        "revoked",
        "read",
        json!({"path":vault.join("selected/revoked.md")}),
    ) else {
        unreachable!()
    };
    worker
        .push(MockResponse::GatedSse {
            first: ": revoke recipient\n\n".into(),
            tail: body,
            release: gate.clone(),
        })
        .await;
    worker
        .push(tool_call_response(
            "done",
            "update_goal",
            json!({
                "status": "complete",
                "summary": "Finished.",
                "verification": {"status": "not_applicable", "detail": "Inspection only."}
            }),
        ))
        .await;
    worker.push(text_response("Checked.")).await;
    let mut events = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session,
                content: "Ask the team member to review.".into(),
                attachments: vec![],
            },
        )
        .await
        .unwrap();
    wait_turn_end(&mut events).await;
    wait_for_request(worker, 2).await;
    let BotResponse::Group { group: observed } = ask_bots(
        client,
        BotRequest::GroupGet {
            group_id: group.id.clone(),
        },
    )
    .await
    else {
        panic!("group query failed")
    };
    let aggregate = observed
        .task_usage
        .iter()
        .find(|u| u.task_id == task.id)
        .expect("root usage");
    assert_eq!(
        (
            aggregate.handoffs,
            aggregate.workers,
            aggregate.active_workers
        ),
        (1, 1, 1)
    );
    assert!(
        aggregate.usage.requests >= 3,
        "root and Worker calls must both count: {aggregate:?}"
    );
    assert_eq!(observed.handoffs[0].group_version, Some(group.version));
    assert!(observed.handoffs[0].request_id.is_some());
    let _ = assigned;
    gate.notify_one();
    wait_for_request(worker, 4).await;
    let bodies = worker.request_bodies().await;
    client.send(ClientCommand::Quit).await.unwrap();
    assert!(
        bodies[0].contains("# Member SOUL") && !bodies[0].contains("# Sender SOUL"),
        "the specialist must execute with the recipient's SOUL, without the sender's private brief"
    );
    let requests = server.request_bodies().await;
    let requests = &requests[offset..];
    let source = &requests[0];
    let reply = |i: usize| {
        let body: serde_json::Value = serde_json::from_str(&requests[i]).unwrap();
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
    assert!(reply(1).contains("group_id"));
    let discovery: serde_json::Value = serde_json::from_str(&reply(2)).unwrap();
    assert_eq!(discovery["group_id"], group.id);
    assert_eq!(discovery["members"].as_array().unwrap().len(), 1);
    assert_eq!(discovery["members"][0]["id"], member.id.as_str());
    assert!(discovery["history"].is_array());
    assert!(source.contains(&group.id), "missing group identity");
    assert!(!source.contains("# Member SOUL"));
    assert!(
        source.contains("permitted_worker_tools"),
        "group roster projects the shared effective capability surface"
    );
    assert!(
        source.contains("group_inspect"),
        "group discovery is missing"
    );
    assert!(
        !bodies[0].contains("group_inspect"),
        "Worker inherited group discovery"
    );
    assert!(bodies[1].contains("VISIBLE_NOTE_428"));
    assert!(
        bodies[2].contains("REVOKED_NOTE_822"),
        "the delegated Worker shares the ordinary Agent's shared MindSpace read scope"
    );
}

fn walk_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk_files(&path));
        } else {
            out.push(path);
        }
    }
    out
}
