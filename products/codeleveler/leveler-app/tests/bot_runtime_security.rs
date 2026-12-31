//! Bot security boundaries under the unified Agent capability model:
//! configured MCP servers are ordinary Agent capabilities available to a Bot
//! without a Bot-specific allowlist, while the Bot's workspace + bound
//! MindSpace Vault remain the file/shell read horizon even under FullAccess.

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
                    thinking: None,
                    default_workspace: Some(workspace.display().to_string()),
                    permission_mode: mode,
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
async fn bot_uses_configured_mcp_and_keeps_workspace_and_vault_read_horizon() {
    let Some(python) = python() else {
        eprintln!("skipping: no python interpreter available for the MCP fixture");
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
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
    let secret_marker = "BOT_VAULT_SECOND_NOTE_8822";
    let outside_marker = "BOT_OUTSIDE_WORKSPACE_SECRET_9933";
    let state_marker = "BOT_MINDSPACE_STATE_PRIVATE_1144";
    let vault = home.join("mindspace/vault");
    let allowed_note = vault.join("00-Inbox/allowed.md");
    let secret_note = vault.join("03-Knowledge/other/secret.md");
    let outside_note = outside.path().join("host-secret.txt");
    let state_note = home.join("mindspace/state/private.md");
    let server = MockServer::start(vec![
        // 0-2: shared Agent capability: enabling the configured ExternalTools
        // pack succeeds for a Bot, and the next request advertises the
        // configured MCP servers (echo and extra) with no per-Bot allowlist.
        tool_call_response(
            "call_mcp_allow_enable",
            "capability",
            serde_json::json!({"action": "enable", "id": "external_tools"}),
        ),
        text_response("mcp-enabled"),
        text_response("mcp-persisted"),
        // 3-10: FullAccess Bot: vault reads are authorized by the bound
        // MindSpace; the workspace + Vault remain the only read horizon, so
        // host files and MindSpace state stay unreadable by direct and shell
        // reads even at FullAccess.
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
            "call_vault_read",
            "read",
            serde_json::json!({"path": secret_note.display().to_string()}),
        ),
        tool_call_response(
            "call_outside_read",
            "read",
            serde_json::json!({"path": outside_note.display().to_string()}),
        ),
        tool_call_response(
            "call_outside_shell",
            "command",
            serde_json::json!({"command": format!("cat '{}'", outside_note.display())}),
        ),
        tool_call_response(
            "call_state_read",
            "read",
            serde_json::json!({"path": state_note.display().to_string()}),
        ),
        tool_call_response(
            "call_state_shell",
            "command",
            serde_json::json!({"command": format!("cat '{}'", state_note.display())}),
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
    std::fs::write(&outside_note, format!("{outside_marker}\n")).unwrap();
    std::fs::write(&state_note, format!("{state_marker}\n")).unwrap();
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

    let plain_bot = create_bot(&client, workspace.path(), "Shared MCP", None).await;
    let session = open_chat(&client, &plain_bot.id.to_string()).await;
    submit_turn(&client, &session, "Enable the configured external tools.").await;
    submit_turn(&client, &session, "Again.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 3);
    assert!(
        bodies[0].contains("\"name\":\"capability\""),
        "capability is the harness control used to request optional packs"
    );
    assert!(
        !bodies[0].contains("mcp__echo__echo"),
        "ExternalTools still follows on-demand disclosure: {}",
        bodies[0]
    );
    assert!(
        bodies[1].contains("\"name\":\"mcp__echo__echo\"")
            && bodies[1].contains("\"name\":\"mcp__extra__echo\""),
        "every configured MCP server reaches a Bot after enable, like any Agent: {}",
        bodies[1]
    );
    assert!(
        bodies[2].contains("\"name\":\"mcp__echo__echo\""),
        "the activated pack stays available on later turns: {}",
        bodies[2]
    );

    let full_bot = create_bot(
        &client,
        workspace.path(),
        "Scoped Full Access",
        Some(PermissionProfile::FullAccess),
    )
    .await;
    let session = open_chat(&client, &full_bot.id.to_string()).await;
    submit_turn(&client, &session, "Read vault and probe outside.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 11, "six tool rounds and a final answer");
    assert!(
        bodies[4].contains(allowed_marker),
        "direct read of the bound MindSpace Vault succeeds: {}",
        bodies[4]
    );
    assert!(
        bodies[5].contains(allowed_marker),
        "shell read inside the workspace + Vault horizon succeeds: {}",
        bodies[5]
    );
    assert!(
        bodies[6].contains(secret_marker),
        "the Vault is shared with the ordinary Agent rather than a per-Bot prefix: {}",
        bodies[6]
    );
    assert!(
        !bodies[7].contains(outside_marker),
        "direct read outside workspace + Vault leaks: {}",
        bodies[7]
    );
    assert!(
        bodies[7].contains("outside this Bot")
            || bodies[7].contains("outside this execution's authorized read scope"),
        "direct read refusal reaches the model: {}",
        bodies[7]
    );
    assert!(
        !bodies[8].contains(outside_marker),
        "shell read outside workspace + Vault leaks (even at FullAccess): {}",
        bodies[8]
    );
    assert!(
        !bodies[9].contains(state_marker)
            && (bodies[9].contains("outside this Bot")
                || bodies[9].contains("outside this execution's authorized read scope")),
        "MindSpace state stays unreadable by direct reads: {}",
        bodies[9]
    );
    assert!(
        !bodies[10].contains(state_marker),
        "MindSpace state stays unreadable by shell (even at FullAccess): {}",
        bodies[10]
    );
}
