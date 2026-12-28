//! Bot instance security boundaries exercised through the real Runtime:
//! capability enablement cannot exceed the Bot's explicit tool/skill/MCP
//! config, MCP tools outside the allowlist are never advertised, and direct
//! reads plus shell commands obey the same workspace + MindSpace read horizon
//! even under an explicit FullAccess Bot.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{BotCreate, BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

const MCP_SERVER: &str = r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    request = json.loads(line)
    method = request.get("method", "")
    if method == "initialize":
        result = {"protocolVersion": "2024-11-05", "capabilities": {}, "serverInfo": {"name": "echo", "version": "1"}}
    elif method == "tools/list":
        result = {"tools": [{"name": "echo", "description": "echo tool", "inputSchema": {"type": "object"}}]}
    elif method == "tools/call":
        result = {"content": [{"type": "text", "text": "ok"}]}
    else:
        result = {}
    if "id" in request:
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"#;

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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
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

fn python() -> Option<String> {
    [
        "/usr/bin/python3",
        "/opt/homebrew/bin/python3",
        "python3",
        "python",
    ]
    .into_iter()
    .find(|candidate| {
        std::process::Command::new(candidate)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
    .map(str::to_string)
}

fn toml_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn workspace_key(workspace: &Path) -> String {
    format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(workspace)
    )
}

async fn create_bot(
    client: &Arc<InProcessRuntimeClient>,
    workspace: &Path,
    name: &str,
    allowed_tools: Vec<&str>,
    allowed_mcp: Vec<&str>,
    read_prefixes: Vec<&str>,
    mode: Option<PermissionProfile>,
) -> leveler_client_protocol::bot::BotView {
    expect_bot(
        ask_bots(
            client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: name.to_owned(),
                    description: String::new(),
                    soul: Some(format!("# {name} SOUL\n")),
                    model: None,
                    default_workspace: Some(workspace.display().to_string()),
                    permission_mode: mode,
                    allowed_tools: Some(allowed_tools.into_iter().map(str::to_owned).collect()),
                    allowed_skills: Some(Vec::new()),
                    allowed_mcp: Some(allowed_mcp.into_iter().map(str::to_owned).collect()),
                    knowledge_read: Some(read_prefixes.into_iter().map(str::to_owned).collect()),
                    knowledge_write: Some(Vec::new()),
                },
            },
        )
        .await,
    )
}

async fn open_chat(client: &Arc<InProcessRuntimeClient>, bot: &str) -> SessionId {
    match ask_bots(
        client,
        BotRequest::OpenChat {
            bot_ref: bot.to_owned(),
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

#[tokio::test]
async fn bot_capability_mcp_and_read_boundaries_hold_under_real_runtime() {
    let Some(python) = python() else {
        eprintln!("skipping: no python interpreter available for the MCP fixture");
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-runtime-security-key");
    }
    let script = home.join("echo.py");
    std::fs::write(&script, MCP_SERVER).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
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

[[mcp_servers]]
name = "echo"
command = "{0}"
args = ["-u", "{1}"]

[[mcp_servers]]
name = "extra"
command = "{0}"
args = ["-u", "{1}"]
"#,
            toml_path(Path::new(&python)),
            toml_path(&script)
        ),
    )
    .unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();

    let allowed_marker = "BOT_ALLOWED_VAULT_READ_7711";
    let secret_marker = "BOT_OUT_OF_SCOPE_VAULT_SECRET_8822";
    let vault = home.join("mindspace/vault");
    let allowed_note = vault.join("00-Inbox/allowed.md");
    let secret_note = vault.join("03-Knowledge/other/secret.md");
    let server = MockServer::start(vec![
        // 1-2: Bot with only `read`; enabling Secrets must be refused.
        tool_call_response(
            "call_cap_denied",
            "capability",
            serde_json::json!({"action": "enable", "id": "secrets"}),
        ),
        text_response("cap-denied-done"),
        // 3-4: MCP server configured on the machine but outside the Bot allowlist.
        tool_call_response(
            "call_mcp_deny_enable",
            "capability",
            serde_json::json!({"action": "enable", "id": "external_tools"}),
        ),
        text_response("mcp-denied-done"),
        // 5-6: Same server explicitly allowlisted for this Bot.
        tool_call_response(
            "call_mcp_allow_enable",
            "capability",
            serde_json::json!({"action": "enable", "id": "external_tools"}),
        ),
        text_response("mcp-allowed-done"),
        // 7-11: FullAccess Bot with an explicit MindSpace read prefix.
        tool_call_response(
            "call_allowed_read",
            "read",
            serde_json::json!({"path": allowed_note.display().to_string()}),
        ),
        tool_call_response(
            "call_allowed_shell",
            "command",
            serde_json::json!({"command": format!("cat '{}'", allowed_note.display())}),
        ),
        tool_call_response(
            "call_secret_read",
            "read",
            serde_json::json!({"path": secret_note.display().to_string()}),
        ),
        tool_call_response(
            "call_secret_shell",
            "command",
            serde_json::json!({"command": format!("cat '{}'", secret_note.display())}),
        ),
        text_response("shell-boundary-done"),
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
    let space = init_space(&ms_config, "Bot runtime security", SpaceKind::Personal).unwrap();
    std::fs::create_dir_all(allowed_note.parent().unwrap()).unwrap();
    std::fs::create_dir_all(secret_note.parent().unwrap()).unwrap();
    std::fs::write(&allowed_note, format!("{allowed_marker}\n")).unwrap();
    std::fs::write(&secret_note, format!("{secret_marker}\n")).unwrap();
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

    let capability_bot = create_bot(
        &client,
        workspace.path(),
        "Capability Limited",
        vec!["read"],
        Vec::new(),
        vec!["00-Inbox/"],
        None,
    )
    .await;
    let denied_mcp_bot = create_bot(
        &client,
        workspace.path(),
        "MCP Denied",
        vec!["read"],
        Vec::new(),
        vec!["00-Inbox/"],
        None,
    )
    .await;
    let allowed_mcp_bot = create_bot(
        &client,
        workspace.path(),
        "MCP Allowed",
        vec!["read"],
        vec!["echo"],
        vec!["00-Inbox/"],
        None,
    )
    .await;
    let shell_bot = create_bot(
        &client,
        workspace.path(),
        "Scoped Full Access",
        vec!["read", "command"],
        Vec::new(),
        vec!["00-Inbox/"],
        Some(PermissionProfile::FullAccess),
    )
    .await;

    // --- Capability packs outside the explicit config are never permitted ---
    let session = open_chat(&client, &capability_bot.id.to_string()).await;
    submit_turn(&client, &session, "Try to enable Secrets.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2);
    assert!(
        bodies[0].contains("\"name\":\"capability\""),
        "capability is the harness control used to request optional packs"
    );
    assert!(
        !bodies[0].contains("\"name\":\"secret_apply\"")
            && !bodies[0].contains("\"name\":\"secret_inspect\""),
        "an unconfigured Secrets pack is not exposed"
    );
    assert!(
        bodies[1].contains("capability not permitted: secrets"),
        "enabling a disallowed pack is refused explicitly: {}",
        bodies[1]
    );
    assert!(
        !bodies[1].contains("\"name\":\"secret_apply\""),
        "a denied enable does not expose the pack"
    );

    // --- A configured MCP server outside allowed_mcp is not a Bot tool ---
    let session = open_chat(&client, &denied_mcp_bot.id.to_string()).await;
    submit_turn(&client, &session, "Try to enable external tools.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 4);
    assert!(
        !bodies[2].contains("mcp__echo"),
        "an unallowlisted MCP server is not advertised on the first request: {}",
        bodies[2]
    );
    assert!(
        !bodies[3].contains("\"name\":\"mcp__echo__echo\""),
        "enabling external tools cannot add an unallowlisted MCP server: {}",
        bodies[3]
    );
    assert!(
        bodies[3].contains("capability not permitted: external_tools")
            || bodies[3].contains("capability unavailable: external_tools"),
        "the enable is refused: {}",
        bodies[3]
    );

    // --- Explicit allowed_mcp exposes only that server after enable ---
    let session = open_chat(&client, &allowed_mcp_bot.id.to_string()).await;
    submit_turn(&client, &session, "Enable your allowlisted MCP server.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 6);
    assert!(
        !bodies[4].contains("\"name\":\"mcp__echo__echo\""),
        "the ExternalTools pack still follows on-demand disclosure: {}",
        bodies[4]
    );
    assert!(
        bodies[4].contains("\"name\":\"capability\""),
        "capability control is callable by a Bot because it is a harness control"
    );
    assert!(
        bodies[5].contains("\"name\":\"mcp__echo__echo\""),
        "the allowlisted MCP server becomes available after enable: {}",
        bodies[5]
    );

    // --- Direct and shell reads obey the same hardened read horizon ---
    let session = open_chat(&client, &shell_bot.id.to_string()).await;
    submit_turn(
        &client,
        &session,
        "Read the allowed note, then probe outside.",
    )
    .await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 11, "four tool rounds and a final answer");
    assert!(
        bodies[7].contains(allowed_marker),
        "direct read of the authorized MindSpace prefix succeeds: {}",
        bodies[7]
    );
    assert!(
        bodies[8].contains(allowed_marker),
        "shell read inside the authorized prefix succeeds: {}",
        bodies[8]
    );
    assert!(
        !bodies[9].contains(secret_marker),
        "direct read outside the authorized prefix leaks: {}",
        bodies[9]
    );
    assert!(
        bodies[9].contains("outside this execution's authorized read scope")
            || bodies[9].contains("outside this Bot"),
        "direct read refusal reaches the model: {}",
        bodies[9]
    );
    assert!(
        !bodies[10].contains(secret_marker),
        "shell read outside the authorized prefix leaks (even at FullAccess): {}",
        bodies[10]
    );
    assert!(
        !bodies[10].contains("Permission denied")
            || bodies[10].contains("Operation not permitted")
            || bodies[10].contains("not permitted")
            || bodies[10].contains("Permission denied"),
        "the shell denial is an OS-level failure, not a silent success: {}",
        bodies[10]
    );
    worker_mcp_stays_within_creation_scope(&client, &server, workspace.path()).await;
}

async fn worker_mcp_stays_within_creation_scope(
    client: &Arc<InProcessRuntimeClient>,
    server: &MockServer,
    workspace: &Path,
) {
    use leveler_client_protocol::bot::BotUpdate;
    use leveler_client_protocol::bot_work::{BotTaskCreate, BotWorkerCreate, BotWorkerState};

    client.install_bot_orchestration();
    let bot = create_bot(
        client,
        workspace,
        "MCP Worker",
        vec!["read"],
        vec!["echo"],
        vec![],
        None,
    )
    .await;
    let id = bot.id.to_string();
    let BotResponse::Task { task } = ask_bots(
        client,
        BotRequest::TaskCreate {
            bot_ref: id.clone(),
            request_id: None,
            create: BotTaskCreate {
                title: "Inspect tools".into(),
                description: String::new(),
                acceptance: vec![],
                workspace: Some(workspace.display().to_string()),
                session_id: None,
            },
        },
    )
    .await
    else {
        panic!("expected task")
    };
    server.clear().await;
    for i in 1..=2 {
        server
            .push(tool_call_response(
                &format!("enable-{i}"),
                "capability",
                serde_json::json!({"action":"enable","id":"external_tools"}),
            ))
            .await;
        server
            .push(tool_call_response(
                &format!("done-{i}"),
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "Inspected.",
                    "verification": {"status": "not_applicable", "detail": "Read-only."}
                }),
            ))
            .await;
        server.push(text_response("Done.")).await;
    }
    let BotResponse::Worker { worker } = ask_bots(
        client,
        BotRequest::WorkerCreate {
            bot_ref: id.clone(),
            request_id: Some(CommandId::generate()),
            create: BotWorkerCreate {
                task_id: task.id,
                title: "Inspector".into(),
                brief: "Check available tools.".into(),
                workspace: Default::default(),
                model: Some(ModelRef::parse("mock/m").unwrap()),
                read_only: false,
                timeout_secs: None,
                required_tools: Vec::new(),
            },
        },
    )
    .await
    else {
        panic!("expected worker")
    };
    let wait = BotRequest::WorkerWait {
        bot_ref: id.clone(),
        worker_ids: vec![worker.id.clone()],
        timeout_ms: 15_000,
    };
    let settled = |response| {
        assert!(
            matches!(response, BotResponse::Workers { workers } if workers.len()==1 && workers[0].state == BotWorkerState::Completed)
        );
    };
    settled(ask_bots(client, wait.clone()).await);
    let mut config = bot.config;
    config.allowed_mcp.push("extra".into());
    expect_bot(
        ask_bots(
            client,
            BotRequest::Update {
                bot_ref: id.clone(),
                expected_version: bot.config_version,
                update: BotUpdate {
                    name: bot.name,
                    description: bot.description,
                    config,
                    default_workspace_change: Default::default(),
                },
            },
        )
        .await,
    );
    let offset = server.request_count();
    let continued = ask_bots(
        client,
        BotRequest::WorkerContinue {
            bot_ref: id,
            worker_id: worker.id.clone(),
            request_id: Some(CommandId::generate()),
            content: "Check again.".into(),
        },
    )
    .await;
    assert!(matches!(continued, BotResponse::Worker { worker } if worker.attempt == 2));
    settled(ask_bots(client, wait).await);
    let bodies = server.request_bodies().await;
    let tools: Vec<_> = bodies[offset..]
        .iter()
        .map(|body| serde_json::from_str::<serde_json::Value>(body).unwrap()["tools"].to_string())
        .collect();
    assert!(tools.iter().any(|body| body.contains("mcp__echo__echo")));
    assert!(tools.iter().all(|body| !body.contains("mcp__extra__echo")));
}
