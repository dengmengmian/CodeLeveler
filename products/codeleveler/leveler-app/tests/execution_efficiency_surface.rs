//! AEO deterministic execution-efficiency surface measurement.
//!
//! One production turn is run through `Application` + `InProcessRuntimeClient`
//! against a scripted OpenAI-compatible provider. The provider-visible request
//! body is then measured by the shared estimator (`leveler_model`). Numbers
//! describe the real wire surface: first-request fixed input (system control
//! blocks and tool definitions), and the stability of that prefix across a
//! tool round in the same turn.
//!
//! This is a regression gate, not a benchmark: no paid provider is called, and
//! the ceilings below carry slack so prose edits do not fail the gate while
//! real growth does.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotRequest, BotResponse, BotSessionPlacement, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_model::{ModelRef, ToolDefinition, estimate_text, estimate_tool_definitions};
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

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "type": "function",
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

fn project_layout(workspace: &Path, home: &Path) -> Layout {
    let environment = leveler_core::EnvSnapshot::new(
        [
            (
                std::ffi::OsString::from("LEVELER_HOME"),
                home.as_os_str().to_owned(),
            ),
            (
                std::ffi::OsString::from("HOME"),
                home.as_os_str().to_owned(),
            ),
            (
                std::ffi::OsString::from("USERPROFILE"),
                home.as_os_str().to_owned(),
            ),
            (
                std::ffi::OsString::from("PATH"),
                std::env::var_os("PATH").unwrap_or_default(),
            ),
        ],
        workspace.to_path_buf(),
        home.to_path_buf(),
    );
    Layout::resolve_with_environment(
        workspace.to_path_buf(),
        Some(home.join("configs")),
        &environment,
    )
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

fn expect_chat(response: BotResponse) -> SessionId {
    match response {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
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
            Ok(Err(_)) => panic!("turn event stream closed"),
            Err(_) => panic!("turn did not settle"),
        }
    }
}

fn message_text(message: &serde_json::Value) -> String {
    match &message["content"] {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn tool_sizes(tools: &serde_json::Value) -> serde_json::Value {
    let items: Vec<serde_json::Value> = tools
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| {
            let function = tool.get("function").unwrap_or(tool);
            let name = function["name"].as_str().unwrap_or_default().to_string();
            let description = function["description"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let schema = function
                .get("parameters")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let definition = ToolDefinition {
                name: name.clone(),
                description: description.clone(),
                input_schema: schema.clone(),
            };
            let bytes = serde_json::to_string(tool).map(|s| s.len()).unwrap_or(0);
            serde_json::json!({
                "name": name,
                "bytes": bytes,
                "estimated_tokens": estimate_tool_definitions(std::slice::from_ref(&definition)),
            })
        })
        .collect();
    let bytes: usize = items
        .iter()
        .map(|item| item["bytes"].as_u64().unwrap_or(0) as usize)
        .sum();
    let estimated: u64 = items
        .iter()
        .map(|item| item["estimated_tokens"].as_u64().unwrap_or(0))
        .sum();
    serde_json::json!({
        "count": items.len(),
        "bytes": bytes,
        "estimated_tokens": estimated,
        "items": items,
    })
}

/// Measure one provider-visible request body.
fn analyze(body: &str) -> serde_json::Value {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("request body JSON");
    let tools = tool_sizes(&parsed["tools"]);
    let messages: Vec<serde_json::Value> = parsed["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, message)| {
            let text = message_text(message);
            let role = message["role"].as_str().unwrap_or_default().to_string();
            let kind = if index == 0 && role == "system" {
                "control_prefix"
            } else if role == "system" {
                "request_ephemeral"
            } else {
                role.as_str()
            };
            serde_json::json!({
                "index": index,
                "role": role,
                "kind": kind,
                "bytes": text.len(),
                "estimated_tokens": estimate_text(&text),
            })
        })
        .collect();
    let message_tokens: u64 = messages
        .iter()
        .map(|message| message["estimated_tokens"].as_u64().unwrap_or(0))
        .sum();
    let message_bytes: usize = messages
        .iter()
        .map(|message| message["bytes"].as_u64().unwrap_or(0) as usize)
        .sum();
    let tool_tokens = tools["estimated_tokens"].as_u64().unwrap_or(0);
    serde_json::json!({
        "body_bytes": body.len(),
        "estimated_input_tokens": message_tokens + tool_tokens,
        "messages": messages,
        "message_bytes": message_bytes,
        "message_tokens": message_tokens,
        "tools": tools,
        "total_tokens": message_tokens + tool_tokens,
    })
}

fn top_level_summary(name: &str, analysis: &serde_json::Value) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "CASE {name}\n  body_bytes {}\n  total_tokens {}\n  message_bytes {} message_tokens {}\n  tools_count {} tools_bytes {} tools_tokens {}\n",
        analysis["body_bytes"],
        analysis["total_tokens"],
        analysis["message_bytes"],
        analysis["message_tokens"],
        analysis["tools"]["count"],
        analysis["tools"]["bytes"],
        analysis["tools"]["estimated_tokens"],
    ));
    for message in analysis["messages"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  MSG {} {:<12} bytes {} tokens {}\n",
            message["index"], message["kind"], message["bytes"], message["estimated_tokens"]
        ));
    }
    let mut items: Vec<&serde_json::Value> = analysis["tools"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item["bytes"].as_u64().unwrap_or(0)));
    for item in items {
        out.push_str(&format!(
            "  TOOL {:<24} bytes {:5} tokens {:4}\n",
            item["name"].as_str().unwrap_or_default(),
            item["bytes"],
            item["estimated_tokens"]
        ));
    }
    out
}

struct Fixture {
    _home: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    workspace_path: std::path::PathBuf,
    client: Arc<InProcessRuntimeClient>,
    model: ModelRef,
    app: Arc<Application>,
    server: MockServer,
    profile: leveler_execution::PermissionProfile,
}

async fn fixture(
    responses: Vec<MockResponse>,
    with_bot_orchestration: bool,
    profile: leveler_execution::PermissionProfile,
) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("HOME", home.path());
        std::env::set_var("USERPROFILE", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-aeo-key");
    }
    write_home(home.path());
    std::fs::write(
        workspace.path().join("AGENTS.md"),
        "# Project rules\n\nKeep edits scoped and run the relevant check.\n",
    )
    .unwrap();
    std::fs::write(workspace.path().join("note.txt"), "AEO_SURFACE_NOTE\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "aeo@example.invalid"],
        &["config", "user.name", "AEO"],
        &["add", "AGENTS.md", "note.txt"],
        &["commit", "-q", "-m", "fixture"],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(workspace.path())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    let server = MockServer::start(responses).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        profile,
        false,
    ));
    if with_bot_orchestration {
        client.install_bot_orchestration();
    }
    Fixture {
        workspace_path: workspace.path().to_path_buf(),
        _home: home,
        _workspace: workspace,
        client,
        model,
        app,
        server,
        profile,
    }
}

async fn create_bot(f: &Fixture) -> SessionId {
    let bot = expect_bot(
        ask_bots(
            &f.client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "AEO Bot".into(),
                    description: "Efficiency fixture".into(),
                    soul: Some("# AEO SOUL\n\nBe brief.\n".into()),
                    model: Some(f.model.clone()),
                    thinking: None,
                    default_workspace: Some(f.workspace_path.to_string_lossy().into_owned()),
                    permission_mode: Some(match f.profile {
                        leveler_execution::PermissionProfile::FullAccess => {
                            leveler_client_protocol::PermissionProfile::FullAccess
                        }
                        leveler_execution::PermissionProfile::Assisted => {
                            leveler_client_protocol::PermissionProfile::Assisted
                        }
                        leveler_execution::PermissionProfile::RequestApproval => {
                            leveler_client_protocol::PermissionProfile::RequestApproval
                        }
                    }),
                },
            },
        )
        .await,
    );
    expect_chat(
        ask_bots(
            &f.client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                placement: BotSessionPlacement::Default,
                request_id: Some(CommandId::generate()),
            },
        )
        .await,
    )
}

#[tokio::test]
async fn fixed_input_surface_baseline() {
    let _guard = ENV_LOCK.lock().await;
    let f = fixture(
        vec![plain("ordinary done"), plain("bot done")],
        true,
        leveler_execution::PermissionProfile::Assisted,
    )
    .await;
    let ordinary = f
        .app
        .create_session_with_mode(&f.model, "aeo ordinary", f.profile)
        .await
        .unwrap();
    submit_turn(&f.client, &ordinary, "Hello.").await;
    let bot_session = create_bot(&f).await;
    submit_turn(&f.client, &bot_session, "Hello.").await;
    let bodies = f.server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one model request per simple turn");
    let ordinary = analyze(&bodies[0]);
    let bot = analyze(&bodies[1]);

    let report = serde_json::json!({
        "ordinary": ordinary,
        "bot": bot,
        "bot_minus_ordinary_tokens": bot["total_tokens"].as_u64().unwrap_or(0)
            .saturating_sub(ordinary["total_tokens"].as_u64().unwrap_or(0)),
        "bot_minus_ordinary_tools_tokens": bot["tools"]["estimated_tokens"].as_u64().unwrap_or(0)
            .saturating_sub(ordinary["tools"]["estimated_tokens"].as_u64().unwrap_or(0)),
    });
    let text = top_level_summary("ordinary_chat", &ordinary) + &top_level_summary("bot_chat", &bot);
    eprintln!("{text}");
    if let Some(out) = std::env::var_os("LEVELER_EFFICIENCY_OUT") {
        let out = std::path::PathBuf::from(out);
        std::fs::create_dir_all(&out).ok();
        let path = out.join("fixed-input-assisted.json");
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
        if std::env::var_os("LEVELER_EFFICIENCY_DUMP").is_some() {
            std::fs::write(out.join("ordinary-request.json"), &bodies[0]).unwrap();
            std::fs::write(out.join("bot-request.json"), &bodies[1]).unwrap();
        }
        eprintln!("WROTE {}", path.display());
    }
}

#[tokio::test]
async fn fixed_input_surface_full_access() {
    let _guard = ENV_LOCK.lock().await;
    let f = fixture(
        vec![plain("ordinary done"), plain("bot done")],
        true,
        leveler_execution::PermissionProfile::FullAccess,
    )
    .await;
    let ordinary = f
        .app
        .create_session_with_mode(&f.model, "aeo ordinary full", f.profile)
        .await
        .unwrap();
    submit_turn(&f.client, &ordinary, "Hello.").await;
    let bot_session = create_bot(&f).await;
    submit_turn(&f.client, &bot_session, "Hello.").await;
    let bodies = f.server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one model request per simple turn");
    let ordinary = analyze(&bodies[0]);
    let bot = analyze(&bodies[1]);
    let report = serde_json::json!({
        "ordinary": ordinary,
        "bot": bot,
        "bot_minus_ordinary_tokens": bot["total_tokens"].as_u64().unwrap_or(0)
            .saturating_sub(ordinary["total_tokens"].as_u64().unwrap_or(0)),
        "bot_minus_ordinary_tools_tokens": bot["tools"]["estimated_tokens"].as_u64().unwrap_or(0)
            .saturating_sub(ordinary["tools"]["estimated_tokens"].as_u64().unwrap_or(0)),
    });
    let text = top_level_summary("ordinary_chat_full_access", &ordinary)
        + &top_level_summary("bot_chat_full_access", &bot);
    eprintln!("{text}");
    if let Some(out) = std::env::var_os("LEVELER_EFFICIENCY_OUT") {
        let out = std::path::PathBuf::from(out);
        std::fs::create_dir_all(&out).ok();
        let path = out.join("fixed-input-full-access.json");
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
        eprintln!("WROTE {}", path.display());
    }
}

#[tokio::test]
async fn prefix_is_byte_stable_across_an_in_turn_tool_round() {
    let _guard = ENV_LOCK.lock().await;
    let f = fixture(
        vec![
            tool_call_response("call-read", "read", serde_json::json!({"path": "note.txt"})),
            plain("the note says AEO_SURFACE_NOTE."),
        ],
        false,
        leveler_execution::PermissionProfile::Assisted,
    )
    .await;
    let session = f.app.create_session(&f.model, "aeo prefix").await.unwrap();
    submit_turn(&f.client, &session, "What does note.txt say?").await;
    let bodies = f.server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "tool round makes a second request");
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(
        first["tools"], second["tools"],
        "tool definitions must be byte-identical across rounds"
    );
    let first_messages = first["messages"].as_array().unwrap();
    let second_messages = second["messages"].as_array().unwrap();
    assert!(
        second_messages.len() > first_messages.len(),
        "second round carries the transcript"
    );
    // The first request's stable prefix — the control system message and the
    // user turn before any per-request trailing system message — must be an
    // exact prefix of the second request.
    let prefix = first_messages
        .iter()
        .skip(1)
        .position(|message| message["role"] == "system")
        .map(|offset| offset + 1)
        .unwrap_or(first_messages.len());
    assert!(
        prefix >= 2,
        "stable control and user message form the prefix"
    );
    assert_eq!(
        &first_messages[..prefix],
        &second_messages[..prefix],
        "the stable prefix changed between rounds"
    );
    assert_eq!(
        second_messages.last().unwrap()["role"],
        "system",
        "the per-request execution state trails the transcript"
    );
}
