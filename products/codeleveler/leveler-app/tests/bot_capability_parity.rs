//! Agent Capability Parity regression suite: an ordinary Agent and a Bot in
//! the same execution context share the same tool surface, project rules,
//! model parameters and request count, while Bot-only identity is additive.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, GlobalConfig, InProcessRuntimeClient, ReloadOrigin};
use leveler_client_protocol::bot::{
    BotConfig, BotCreate, BotGroup, BotRequest, BotResponse, BotSessionPlacement, BotUpdate,
    BotView, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ApprovalPolicy, ClientCommand, CommandEnvelope, CommandId, InteractiveRuntimeClient,
    PermissionContract, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_local_transport::{
    CollaborationMode, CreateSessionRequest, CreateWorkspaceSelection, LocalRuntimeService,
};
use leveler_model::{ModelRef, ThinkingLevel};
use leveler_project::Layout;
use leveler_storage::{SessionIdentity, SessionRepository};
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

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error, got {other:?}"),
    }
}

fn expect_group(response: BotResponse) -> BotGroup {
    match response {
        BotResponse::Group { group } => group,
        other => panic!("expected Group, got {other:?}"),
    }
}

fn write_thinking_home(home: &Path, toml: &str) {
    std::fs::write(home.join("config.toml"), toml).unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
}

async fn create_bot_with(
    client: &Arc<InProcessRuntimeClient>,
    name: &str,
    model: Option<ModelRef>,
    thinking: Option<ThinkingLevel>,
    workspace: Option<String>,
) -> BotResponse {
    ask_bots(
        client,
        BotRequest::Create {
            request_id: Some(CommandId::generate()),
            create: BotCreate {
                name: name.into(),
                description: String::new(),
                soul: Some(format!("# {name} SOUL\n")),
                model,
                thinking,
                default_workspace: workspace,
                permission_mode: None,
            },
        },
    )
    .await
}

async fn open_new_chat(client: &Arc<InProcessRuntimeClient>, bot_id: &str) -> BotResponse {
    ask_bots(
        client,
        BotRequest::OpenChat {
            bot_ref: bot_id.to_owned(),
            session_id: None,
            new_session: true,
            placement: BotSessionPlacement::Default,
            request_id: Some(CommandId::generate()),
        },
    )
    .await
}

async fn update_bot_config(
    client: &Arc<InProcessRuntimeClient>,
    bot: &BotView,
    config: BotConfig,
) -> BotResponse {
    // Test callers express "no Thinking" as a full replacement, which now
    // means an explicit clear rather than keeping the stored override.
    let clear_thinking = config.thinking.is_none();
    ask_bots(
        client,
        BotRequest::Update {
            bot_ref: bot.id.to_string(),
            expected_version: bot.config_version,
            update: BotUpdate {
                name: bot.name.clone(),
                description: bot.description.clone(),
                config,
                default_workspace_change: Default::default(),
                clear_thinking,
            },
        },
    )
    .await
}

async fn session_thinking(app: &Application, session: &SessionId) -> Option<String> {
    let db = app.open_database().await.unwrap();
    SessionRepository::new(&db)
        .settings_snapshot(session)
        .await
        .unwrap()
        .unwrap()
        .thinking
}

async fn session_model_snapshot(app: &Application, session: &SessionId) -> Option<String> {
    let db = app.open_database().await.unwrap();
    SessionRepository::new(&db)
        .settings_snapshot(session)
        .await
        .unwrap()
        .unwrap()
        .session
        .model
}

fn parsed_bodies(bodies: &[String]) -> Vec<serde_json::Value> {
    bodies
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .collect()
}

fn body_for_marker<'a>(bodies: &'a [serde_json::Value], marker: &str) -> &'a serde_json::Value {
    bodies
        .iter()
        .find(|body| body["messages"].to_string().contains(marker))
        .unwrap_or_else(|| panic!("no request body contained marker `{marker}`: {bodies:?}"))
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

async fn run_command(
    client: &Arc<InProcessRuntimeClient>,
    session: &SessionId,
    command: ClientCommand,
) -> Result<(), leveler_client_protocol::ClientError> {
    let snapshot = client.snapshot(session).await.unwrap();
    client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: session.clone(),
            expected_version: Some(snapshot.last_sequence.unwrap_or(0)),
            issued_at: leveler_core::now().to_rfc3339(),
            command,
        })
        .await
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

fn no_workspace_layout(home: &Path) -> Layout {
    Layout::no_workspace(
        leveler_core::LevelerHome::from_root(home.to_path_buf()),
        Some(home.join("configs")),
    )
}

fn tool_names(body: &str) -> Vec<String> {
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
}

fn tool_definitions(body: &str) -> serde_json::Value {
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
    parsed["tools"].clone()
}

const MCP_ECHO_SERVER: &str = r#"import json, sys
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
        result = {"content": [{"type": "text", "text": "MCP_ECHO_OK"}]}
    else:
        result = {}
    if "id" in request:
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"#;

fn tool_call_plain(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0, "id": id, "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

fn python_binary() -> Option<String> {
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

#[tokio::test]
async fn bot_thinking_config_validates_against_model_and_survives_restart() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_thinking_home(
        home.path(),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "http://127.0.0.1:9"
api_key = "sk-test"

[models."m"]
provider = "mock"
model_id = "wire-m"

[models."m2"]
provider = "mock"
model_id = "wire-m2"
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high"]
reasoning_effort = "low"
"#,
    );
    let plain = ModelRef::new("mock", "m");
    let thinking = ModelRef::new("mock", "m2");
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        plain.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let workspace_path = workspace.path().display().to_string();

    // Incompatible explicit Thinking is rejected with the model's real limits.
    let (code, message) = expect_error(
        create_bot_with(
            &client,
            "Bad Off",
            Some(plain.clone()),
            Some(ThinkingLevel::Off),
            Some(workspace_path.clone()),
        )
        .await,
    );
    assert_eq!(code, "invalid", "{message}");
    assert!(
        message.contains("thinking") && message.contains("off"),
        "{message}"
    );

    // A launch-only model is still the effective default for ordinary sessions.
    let (code, message) = expect_error(
        create_bot_with(
            &client,
            "Inherited Off",
            None,
            Some(ThinkingLevel::Off),
            None,
        )
        .await,
    );
    assert_eq!(code, "invalid", "{message}");
    assert!(
        message.contains("mock/m") && message.contains("off"),
        "{message}"
    );

    // Inheriting with no default model at all is still saveable (E01).
    let without_model = Arc::new(InProcessRuntimeClient::new_without_model(
        app.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
        false,
    ));
    let no_default = expect_bot(
        create_bot_with(
            &without_model,
            "No Default",
            None,
            Some(ThinkingLevel::Off),
            None,
        )
        .await,
    );
    assert_eq!(no_default.config.thinking, Some(ThinkingLevel::Off));

    // A compatible model accepts explicit Off and persists the field.
    let bot = expect_bot(
        create_bot_with(
            &client,
            "Thinking",
            Some(thinking.clone()),
            Some(ThinkingLevel::Off),
            Some(workspace_path.clone()),
        )
        .await,
    );
    assert_eq!(bot.config.thinking, Some(ThinkingLevel::Off));

    // Switching to a model that cannot express Off is refused and keeps config.
    let mut incompatible = bot.config.clone();
    incompatible.model = Some(plain.clone());
    let (code, message) = expect_error(update_bot_config(&client, &bot, incompatible).await);
    assert_eq!(code, "invalid", "{message}");
    assert!(
        message.contains("thinking") && message.contains("off"),
        "{message}"
    );
    let unchanged = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(unchanged.config.model, Some(thinking.clone()));
    assert_eq!(unchanged.config.thinking, Some(ThinkingLevel::Off));

    // Auto works on the plain model. Low uses the reasoning model. Clearing restores inheritance.
    let mut auto_config = unchanged.config.clone();
    auto_config.model = Some(plain.clone());
    auto_config.thinking = Some(ThinkingLevel::Auto);
    let auto_bot = expect_bot(update_bot_config(&client, &unchanged, auto_config).await);
    assert_eq!(auto_bot.config.model, Some(plain.clone()));
    assert_eq!(auto_bot.config.thinking, Some(ThinkingLevel::Auto));
    let mut low_config = auto_bot.config.clone();
    low_config.model = Some(thinking.clone());
    low_config.thinking = Some(ThinkingLevel::Low);
    let low_bot = expect_bot(update_bot_config(&client, &auto_bot, low_config).await);
    assert_eq!(low_bot.config.thinking, Some(ThinkingLevel::Low));
    let mut cleared_config = low_bot.config.clone();
    cleared_config.thinking = None;
    let cleared = expect_bot(update_bot_config(&client, &low_bot, cleared_config).await);
    assert_eq!(cleared.config.thinking, None);
    let mut persisted_config = cleared.config.clone();
    persisted_config.thinking = Some(ThinkingLevel::Low);
    let persisted = expect_bot(update_bot_config(&client, &cleared, persisted_config).await);
    assert_eq!(persisted.config.thinking, Some(ThinkingLevel::Low));

    // A restart reads the committed configuration back unchanged.
    drop(client);
    drop(app);
    let restarted_app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let restarted = Arc::new(InProcessRuntimeClient::new(
        restarted_app,
        plain.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let loaded = expect_bot(
        ask_bots(
            &restarted,
            BotRequest::Get {
                bot_ref: persisted.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(loaded.config.model, Some(thinking));
    assert_eq!(loaded.config.thinking, Some(ThinkingLevel::Low));
}

#[tokio::test]
async fn bot_update_preserves_thinking_for_legacy_clients_and_clears_explicitly() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_thinking_home(
        home.path(),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "http://127.0.0.1:9"
api_key = "sk-test"

[models."m2"]
provider = "mock"
model_id = "wire-m2"
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high"]
reasoning_effort = "low"
"#,
    );
    let m2 = ModelRef::new("mock", "m2");
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app,
        m2.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    let bot = expect_bot(
        create_bot_with(
            &client,
            "Legacy Update",
            Some(m2.clone()),
            Some(ThinkingLevel::Off),
            None,
        )
        .await,
    );
    assert_eq!(bot.config.thinking, Some(ThinkingLevel::Off));

    // An older client sends the full config without `thinking` or
    // `clear_thinking`; the stored Off override must not be cleared.
    let legacy = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: bot.id.to_string(),
                expected_version: bot.config_version,
                update: BotUpdate {
                    name: "Renamed by Old Client".into(),
                    description: bot.description.clone(),
                    config: BotConfig {
                        thinking: None,
                        ..bot.config.clone()
                    },
                    default_workspace_change: Default::default(),
                    clear_thinking: false,
                },
            },
        )
        .await,
    );
    assert_eq!(legacy.name, "Renamed by Old Client");
    assert_eq!(legacy.config.thinking, Some(ThinkingLevel::Off));

    // Setting a value keeps Auto distinct from inheritance.
    let auto = expect_bot(
        update_bot_config(
            &client,
            &legacy,
            BotConfig {
                thinking: Some(ThinkingLevel::Auto),
                ..legacy.config.clone()
            },
        )
        .await,
    );
    assert_eq!(auto.config.thinking, Some(ThinkingLevel::Auto));

    // clear_thinking=true without a value restores inheritance.
    let cleared = expect_bot(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: auto.id.to_string(),
                expected_version: auto.config_version,
                update: BotUpdate {
                    name: auto.name.clone(),
                    description: auto.description.clone(),
                    config: BotConfig {
                        thinking: None,
                        ..auto.config.clone()
                    },
                    default_workspace_change: Default::default(),
                    clear_thinking: true,
                },
            },
        )
        .await,
    );
    assert_eq!(cleared.config.thinking, None);

    // A conflicting update that both sets and clears Thinking is rejected
    // without changing the committed Bot or its CAS version.
    let conflict = expect_error(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: cleared.id.to_string(),
                expected_version: cleared.config_version,
                update: BotUpdate {
                    name: "Must Not Apply".into(),
                    description: cleared.description.clone(),
                    config: BotConfig {
                        thinking: Some(ThinkingLevel::Off),
                        ..cleared.config.clone()
                    },
                    default_workspace_change: Default::default(),
                    clear_thinking: true,
                },
            },
        )
        .await,
    );
    assert_eq!(conflict.0, "invalid", "{}", conflict.1);
    let unchanged = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: cleared.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(unchanged.config_version, cleared.config_version);
    assert_eq!(unchanged.name, cleared.name);
    assert_eq!(unchanged.config.thinking, None);

    // A stale expected version is still rejected as a CAS conflict even when
    // requesting an explicit clear.
    let stale_version = cleared.config_version.saturating_sub(1);
    let (code, _) = expect_error(
        ask_bots(
            &client,
            BotRequest::Update {
                bot_ref: cleared.id.to_string(),
                expected_version: stale_version,
                update: BotUpdate {
                    name: cleared.name.clone(),
                    description: cleared.description.clone(),
                    config: BotConfig {
                        thinking: None,
                        ..cleared.config.clone()
                    },
                    default_workspace_change: Default::default(),
                    clear_thinking: true,
                },
            },
        )
        .await,
    );
    assert_eq!(code, "conflict");
}

#[tokio::test]
async fn bot_sessions_apply_thinking_per_session_and_do_not_pollute_defaults() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    let server = MockServer::start(vec![
        plain("inherit-done"),
        plain("auto-done"),
        plain("off-done"),
        plain("high-done"),
        plain("old-config-done"),
        plain("new-config-done"),
    ])
    .await;
    let base_url = server.base_url();
    write_thinking_home(
        home.path(),
        &format!(
            r#"
lang = "en"
default_model = "mock/m"
thinking = "low"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "{base_url}"
api_key = "sk-test"

[models."m"]
provider = "mock"
model_id = "wire-m"
reasoning = true
reasoning_style = "open_ai_effort"
supported_efforts = ["low", "high"]
reasoning_effort = "low"

[models."m2"]
provider = "mock"
model_id = "wire-m2"
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high"]
reasoning_effort = "low"
"#
        ),
    );
    let m = ModelRef::new("mock", "m");
    let m2 = ModelRef::new("mock", "m2");
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        m.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let workspace_path = workspace.path().display().to_string();
    let bot_inherit = expect_bot(
        create_bot_with(&client, "Inherit", None, None, Some(workspace_path.clone())).await,
    );
    let bot_auto = expect_bot(
        create_bot_with(
            &client,
            "Auto",
            Some(m.clone()),
            Some(ThinkingLevel::Auto),
            Some(workspace_path.clone()),
        )
        .await,
    );
    let bot_off = expect_bot(
        create_bot_with(
            &client,
            "Off",
            Some(m2.clone()),
            Some(ThinkingLevel::Off),
            Some(workspace_path.clone()),
        )
        .await,
    );
    let bot_high = expect_bot(
        create_bot_with(
            &client,
            "High",
            None,
            Some(ThinkingLevel::High),
            Some(workspace_path.clone()),
        )
        .await,
    );
    let s_inherit = expect_chat(open_new_chat(&client, bot_inherit.id.as_str()).await);
    let s_auto = expect_chat(open_new_chat(&client, bot_auto.id.as_str()).await);
    let s_off = expect_chat(open_new_chat(&client, bot_off.id.as_str()).await);
    let s_high = expect_chat(open_new_chat(&client, bot_high.id.as_str()).await);

    assert_eq!(session_thinking(&app, &s_inherit).await, None);
    assert_eq!(
        session_thinking(&app, &s_auto).await.as_deref(),
        Some("auto")
    );
    assert_eq!(session_thinking(&app, &s_off).await.as_deref(), Some("off"));
    assert_eq!(
        session_thinking(&app, &s_high).await.as_deref(),
        Some("high")
    );

    submit_turn(&client, &s_inherit, "inherit marker").await;
    submit_turn(&client, &s_auto, "auto marker").await;
    submit_turn(&client, &s_off, "off marker").await;
    submit_turn(&client, &s_high, "high marker").await;
    let bodies = parsed_bodies(&server.request_bodies().await);
    assert_eq!(bodies.len(), 4, "{bodies:?}");
    let inherit = body_for_marker(&bodies, "inherit marker");
    assert_eq!(inherit["model"], "wire-m", "{inherit}");
    assert_eq!(
        inherit["reasoning_effort"], "low",
        "inherited Thinking follows the configured default: {inherit}"
    );
    let auto = body_for_marker(&bodies, "auto marker");
    assert_eq!(auto["model"], "wire-m", "{auto}");
    assert!(
        auto.get("reasoning_effort").is_none(),
        "explicit auto projects to no reasoning override: {auto}"
    );
    let off = body_for_marker(&bodies, "off marker");
    assert_eq!(off["model"], "wire-m2", "{off}");
    assert_eq!(
        off["thinking"]["type"], "disabled",
        "explicit off reaches the wire: {off}"
    );
    let high = body_for_marker(&bodies, "high marker");
    assert_eq!(high["model"], "wire-m", "{high}");
    assert_eq!(high["reasoning_effort"], "high", "{high}");

    // Editing the Bot updates new sessions only; existing session snapshots
    // keep their model and Thinking choice.
    let mut updated = bot_high.config.clone();
    updated.model = Some(m2.clone());
    updated.thinking = Some(ThinkingLevel::Off);
    let bot_high = expect_bot(update_bot_config(&client, &bot_high, updated).await);
    assert_eq!(
        session_thinking(&app, &s_high).await.as_deref(),
        Some("high")
    );
    let s_high_new = expect_chat(open_new_chat(&client, bot_high.id.as_str()).await);
    assert_eq!(
        session_thinking(&app, &s_high_new).await.as_deref(),
        Some("off")
    );
    assert_eq!(
        session_model_snapshot(&app, &s_high).await,
        Some(m.to_string())
    );
    assert_eq!(
        session_model_snapshot(&app, &s_high_new).await,
        Some(m2.to_string())
    );
    submit_turn(&client, &s_high, "old-config marker").await;
    submit_turn(&client, &s_high_new, "new-config marker").await;
    let bodies = parsed_bodies(&server.request_bodies().await);
    let old_config = body_for_marker(&bodies, "old-config marker");
    assert_eq!(old_config["model"], "wire-m", "{old_config}");
    assert_eq!(old_config["reasoning_effort"], "high", "{old_config}");
    let new_config = body_for_marker(&bodies, "new-config marker");
    assert_eq!(new_config["model"], "wire-m2", "{new_config}");
    assert_eq!(new_config["thinking"]["type"], "disabled", "{new_config}");

    // SetDefaultModel on a Bot session is session-scoped: it must never rewrite
    // the user's global default model or the Bot configuration.
    let snapshot = client.snapshot(&s_auto).await.unwrap();
    client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: s_auto.clone(),
            expected_version: Some(snapshot.last_sequence.unwrap_or(0)),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SetDefaultModel {
                session_id: s_auto.clone(),
                model: m2.clone(),
            },
        })
        .await
        .expect("Bot session model switch");
    assert_eq!(
        client.snapshot(&s_auto).await.unwrap().model,
        Some(m2.clone()),
        "the Bot session itself switched"
    );
    assert_eq!(
        GlobalConfig::load().unwrap().default_model.as_deref(),
        Some("mock/m"),
        "a Bot session model picker must not rewrite the global default"
    );
    let bot_auto_now = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: bot_auto.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(bot_auto_now.config.model, Some(m.clone()));
    assert_eq!(bot_auto_now.config.thinking, Some(ThinkingLevel::Auto));

    // An existing session created under the previous Bot configuration keeps
    // its own Thinking when the user switches its model. The switch stays
    // session-scoped: neither the global default nor the current Bot config
    // moves.
    run_command(
        &client,
        &s_high,
        ClientCommand::SetDefaultModel {
            session_id: s_high.clone(),
            model: m2.clone(),
        },
    )
    .await
    .expect("old-config Bot session model switch");
    let s_high_after = client.snapshot(&s_high).await.unwrap();
    assert_eq!(s_high_after.model, Some(m2.clone()));
    assert_eq!(
        session_thinking(&app, &s_high).await.as_deref(),
        Some("high"),
        "the session keeps the Thinking choice it was created with"
    );
    assert_eq!(
        GlobalConfig::load().unwrap().default_model.as_deref(),
        Some("mock/m"),
        "an update-aware Bot session switch must not rewrite the global default"
    );
    let bot_high_now = expect_bot(
        ask_bots(
            &client,
            BotRequest::Get {
                bot_ref: bot_high.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(bot_high_now.config.model, Some(m2.clone()));
    assert_eq!(bot_high_now.config.thinking, Some(ThinkingLevel::Off));
    assert_eq!(
        session_thinking(&app, &s_high_new).await.as_deref(),
        Some("off"),
        "the newer session keeps its own copied Bot configuration"
    );
}

#[tokio::test]
async fn chat_and_bot_share_tool_schema_project_rules_and_one_request_per_turn() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_home(home.path());
    let rule_marker = "PROJECT_RULE_PARITY_MARKER_8831";
    std::fs::write(
        workspace.path().join("AGENTS.md"),
        format!("# Project rules\n\n{rule_marker}\n"),
    )
    .unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(workspace.path())
        .status()
        .unwrap();
    assert!(status.success());
    let git_runs: [&[&str]; 4] = [
        &["config", "user.email", "parity@example.invalid"],
        &["config", "user.name", "Parity"],
        &["add", "AGENTS.md"],
        &["commit", "-q", "-m", "rules"],
    ];
    for args in git_runs {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(workspace.path())
            .status()
            .unwrap();
        assert!(ok.success(), "git {args:?}");
    }
    let server = MockServer::start(vec![plain("ordinary-done"), plain("bot-done")]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let ordinary = app.create_session(&model, "ordinary parity").await.unwrap();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Parity Bot".into(),
                    description: "Shares the Agent surface".into(),
                    soul: Some("# Parity SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let bot_session = expect_chat(
        ask_bots(
            &client,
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

    submit_turn(&client, &ordinary, "Say ordinary.").await;
    submit_turn(&client, &bot_session, "Say bot.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one provider request per turn for both");
    let ordinary_body = &bodies[0];
    let bot_body = &bodies[1];

    assert_eq!(
        tool_names(bot_body),
        tool_names(ordinary_body),
        "equal execution conditions yield the same discoverable tool surface"
    );
    assert_eq!(
        tool_definitions(bot_body),
        tool_definitions(ordinary_body),
        "tool schemas travel unchanged to both Agent kinds"
    );
    assert_eq!(
        ordinary_body.matches(rule_marker).count(),
        1,
        "ordinary chat receives project rules exactly once"
    );
    assert_eq!(
        bot_body.matches(rule_marker).count(),
        1,
        "the Bot receives the same project rules exactly once"
    );
    assert!(
        bot_body.contains("BOT IDENTITY BRIEF") && !ordinary_body.contains("BOT IDENTITY BRIEF"),
        "identity is additive on the Bot request only"
    );
    let ordinary_json: serde_json::Value = serde_json::from_str(ordinary_body).unwrap();
    let bot_json: serde_json::Value = serde_json::from_str(bot_body).unwrap();
    assert_eq!(ordinary_json["max_tokens"], bot_json["max_tokens"]);
    assert_eq!(ordinary_json["temperature"], bot_json["temperature"]);
    assert_eq!(ordinary_json["stream"], bot_json["stream"]);
    assert_eq!(
        ordinary_json["messages"][0]["role"], bot_json["messages"][0]["role"],
        "both requests start with the same system role"
    );
}

#[tokio::test]
async fn projectless_chat_and_bot_share_the_workspace_independent_surface() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_home(home.path());
    let server = MockServer::start(vec![
        plain("ordinary-projectless"),
        plain("bot-projectless"),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app = Arc::new(Application::assemble(no_workspace_layout(home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let ordinary = app
        .create_session(&model, "ordinary projectless")
        .await
        .unwrap();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Projectless Parity".into(),
                    description: String::new(),
                    soul: Some("# Projectless SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: None,
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let bot_session = expect_chat(
        ask_bots(
            &client,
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
    submit_turn(&client, &ordinary, "Say ordinary.").await;
    submit_turn(&client, &bot_session, "Say bot.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2);
    let names = tool_names(&bodies[0]);
    assert_eq!(
        tool_names(&bodies[1]),
        names,
        "the no-project surface is identical for Chat and Bot"
    );
    for workspace_bound in ["read", "write", "edit", "command"] {
        assert!(
            !names.iter().any(|name| name == workspace_bound),
            "workspace-bound tool {workspace_bound} must stay absent: {names:?}"
        );
    }
    assert!(bodies[1].contains("BOT IDENTITY BRIEF") && !bodies[0].contains("BOT IDENTITY BRIEF"));
}

#[test]
fn bot_config_schema_contains_only_model_default_workspace_and_permission() {
    let config = BotConfig {
        model: None,
        thinking: None,
        default_workspace: Some("/tmp/parity-workspace".into()),
        permission_mode: PermissionProfile::RequestApproval,
    };
    let value = serde_json::to_value(&config).unwrap();
    let object = value.as_object().unwrap();
    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["default_workspace", "model", "permission_mode"]);
    for retired in [
        "allowed_tools",
        "allowed_skills",
        "allowed_mcp",
        "knowledge_read",
        "knowledge_write",
    ] {
        let mut raw = value.clone();
        raw[retired] = serde_json::json!(["read"]);
        assert!(
            serde_json::from_value::<BotConfig>(raw).is_err(),
            "retired field {retired} must be rejected, never ignored"
        );
    }
    let create = serde_json::json!({
        "name": "Legacy",
        "allowed_tools": ["read"],
    });
    assert!(
        serde_json::from_value::<BotCreate>(create).is_err(),
        "legacy BotCreate restrictions are rejected instead of widening a Bot"
    );
}

#[tokio::test]
async fn a_new_mcp_capability_is_discovered_and_executed_by_chat_and_bot_without_bot_config() {
    let _guard = ENV_LOCK.lock().await;
    let Some(python) = python_binary() else {
        eprintln!("skipping MCP inheritance test: no python available");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_home(home.path());
    let script = home.path().join("echo.py");
    std::fs::write(&script, MCP_ECHO_SERVER).unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[[mcp_servers]]
name = "echo"
command = "{}"
args = ["-u", "{}"]
"#,
            python,
            script.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    let server = MockServer::start(vec![
        tool_call_plain(
            "ord-enable",
            "capability",
            serde_json::json!({"action": "enable", "id": "external_tools"}),
        ),
        plain("ord-enabled"),
        tool_call_plain("ord-mcp", "mcp__echo__echo", serde_json::json!({})),
        plain("ord-called"),
        tool_call_plain(
            "bot-enable",
            "capability",
            serde_json::json!({"action": "enable", "id": "external_tools"}),
        ),
        plain("bot-enabled"),
        tool_call_plain("bot-mcp", "mcp__echo__echo", serde_json::json!({})),
        plain("bot-called"),
    ])
    .await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let ordinary = app
        .create_session(&model, "ordinary mcp parity")
        .await
        .unwrap();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "MCP Parity Bot".into(),
                    description: String::new(),
                    soul: Some("# MCP Parity SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: Some(PermissionProfile::Assisted),
                },
            },
        )
        .await,
    );
    let bot_session = expect_chat(
        ask_bots(
            &client,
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
    submit_turn(&client, &ordinary, "Enable MCP and call echo.").await;
    submit_turn(&client, &ordinary, "Call echo again.").await;
    submit_turn(&client, &bot_session, "Enable MCP and call echo.").await;
    submit_turn(&client, &bot_session, "Call echo again.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 8, "two tool rounds per context");
    assert!(
        bodies[1].contains("\"name\":\"mcp__echo__echo\"")
            && bodies[5].contains("\"name\":\"mcp__echo__echo\""),
        "a newly configured MCP tool becomes discoverable to both Chat and Bot"
    );
    assert!(
        bodies[3].contains("MCP_ECHO_OK") && bodies[7].contains("MCP_ECHO_OK"),
        "both dispatch the MCP tool through the same shared path"
    );
    assert_eq!(
        tool_names(&bodies[0]),
        tool_names(&bodies[4]),
        "initial generic surface before MCP activation matches"
    );
    assert_eq!(
        tool_names(&bodies[1]),
        tool_names(&bodies[5]),
        "activated MCP surface matches without any Bot-specific list"
    );
}

#[tokio::test]
async fn bot_keeps_domain_orchestration_tools_while_ordinary_chat_never_receives_them() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_home(home.path());
    let server = MockServer::start(vec![plain("ordinary-answer"), plain("bot-answer")]).await;
    let model = write_provider_model(home.path(), "mock", "m", &server.base_url());
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    let ordinary = app
        .create_session(&model, "ordinary no orchestration")
        .await
        .unwrap();
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Orchestration Bot".into(),
                    description: String::new(),
                    soul: Some("# Orchestration SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let bot_session = expect_chat(
        ask_bots(
            &client,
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
    submit_turn(&client, &ordinary, "Hello.").await;
    submit_turn(&client, &bot_session, "Hello.").await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2);
    let ordinary_tools = tool_names(&bodies[0]);
    let bot_tools = tool_names(&bodies[1]);
    let orchestration = [
        "task_inspect",
        "task_manage",
        "worker_create",
        "worker_inspect",
        "worker_control",
        "worker_deliver",
    ];
    for name in orchestration {
        assert!(
            !ordinary_tools.iter().any(|tool| tool == name),
            "ordinary Chat must not gain Bot orchestration privilege: {name}"
        );
    }
    let filtered_bot: Vec<String> = bot_tools
        .iter()
        .filter(|name| !orchestration.contains(&name.as_str()))
        .cloned()
        .collect();
    assert_eq!(
        filtered_bot, ordinary_tools,
        "Bot domain tools are additive; the generic surface stays identical"
    );
    // A simple answer stays a simple answer: no task row is invented.
    let BotResponse::Tasks { tasks } = ask_bots(
        &client,
        BotRequest::TaskList {
            bot_ref: bot.id.to_string(),
            include_closed: true,
        },
    )
    .await
    else {
        panic!("task list failed");
    };
    assert!(
        tasks.is_empty(),
        "ordinary Bot chat must not force a BotTask"
    );
}

#[tokio::test]
async fn incompatible_inherited_model_change_blocks_bot_execution_until_fixed() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    let server = MockServer::start(vec![plain("off-ok"), plain("recovered-ok")]).await;
    let base_url = server.base_url();
    write_thinking_home(
        home.path(),
        &format!(
            r#"
lang = "en"
default_model = "mock/m2"
thinking = "low"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "{base_url}"
api_key = "sk-test"

[models."m2"]
provider = "mock"
model_id = "wire-m2"
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high"]
reasoning_effort = "low"

[models."m3"]
provider = "mock"
model_id = "wire-m3"
reasoning = true
reasoning_style = "open_ai_effort"
supported_efforts = ["low", "high"]
reasoning_effort = "low"
"#
        ),
    );
    let m2 = ModelRef::new("mock", "m2");
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        m2.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = expect_bot(
        create_bot_with(
            &client,
            "Inherited Off",
            None,
            Some(ThinkingLevel::Off),
            Some(workspace.path().display().to_string()),
        )
        .await,
    );
    let session = expect_chat(open_new_chat(&client, bot.id.as_str()).await);
    assert_eq!(
        session_thinking(&app, &session).await.as_deref(),
        Some("off")
    );
    submit_turn(&client, &session, "first off marker").await;
    let bodies = parsed_bodies(&server.request_bodies().await);
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["model"], "wire-m2");
    assert_eq!(bodies[0]["thinking"]["type"], "disabled");

    // External default-model change: the saved explicit `off` is preserved,
    // but the new model cannot express it.
    let config_path = home.path().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        text.replace("default_model = \"mock/m2\"", "default_model = \"mock/m3\""),
    )
    .unwrap();
    let outcome = app.reload_config(ReloadOrigin::Command, true).await;
    assert!(
        matches!(outcome, leveler_app::ReloadOutcome::Applied(_)),
        "{outcome:?}"
    );
    // Existing session: refused before any provider request, config kept.
    let refused = client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "blocked marker".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect_err("incompatible inherited thinking must block the turn");
    assert!(
        refused.to_string().contains("thinking"),
        "clear thinking incompatibility: {refused}"
    );
    assert_eq!(
        server.request_count(),
        1,
        "no invalid provider request was sent"
    );
    assert_eq!(
        session_thinking(&app, &session).await.as_deref(),
        Some("off")
    );
    // New session creation is refused too, with the real reason, and no
    // silent fallback model is chosen.
    let (code, message) = expect_error(open_new_chat(&client, bot.id.as_str()).await);
    assert_eq!(code, "invalid", "{message}");
    assert!(message.contains("thinking"), "{message}");

    // Recover by clearing the explicit Thinking choice: the session and new
    // sessions run again on the inherited default.
    let mut recovered_config = bot.config.clone();
    recovered_config.thinking = Some(ThinkingLevel::Auto);
    let bot = expect_bot(update_bot_config(&client, &bot, recovered_config).await);
    let recovered = expect_chat(open_new_chat(&client, bot.id.as_str()).await);
    assert_eq!(
        session_thinking(&app, &recovered).await.as_deref(),
        Some("auto")
    );
    submit_turn(&client, &recovered, "recovered marker").await;
    let bodies = parsed_bodies(&server.request_bodies().await);
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let recovered = body_for_marker(&bodies, "recovered marker");
    assert_eq!(recovered["model"], "wire-m3", "{recovered}");
    assert!(
        recovered.get("reasoning_effort").is_none(),
        "explicit auto sends no reasoning override: {recovered}"
    );
}

#[tokio::test]
async fn group_participants_keep_their_own_model_and_thinking_when_parallel() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    let server = MockServer::start(vec![
        plain("group-alpha"),
        plain("group-beta"),
        plain("group-gamma"),
    ])
    .await;
    let base_url = server.base_url();
    write_thinking_home(
        home.path(),
        &format!(
            r#"
lang = "en"
default_model = "mock/m"
thinking = "low"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "{base_url}"
api_key = "sk-test"

[models."m"]
provider = "mock"
model_id = "wire-m"
reasoning = true
reasoning_style = "open_ai_effort"
supported_efforts = ["low", "high"]
reasoning_effort = "low"

[models."m2"]
provider = "mock"
model_id = "wire-m2"
reasoning = true
reasoning_style = "open_ai_effort"
supported_efforts = ["low", "high"]
reasoning_effort = "low"
"#
        ),
    );
    let m = ModelRef::new("mock", "m");
    let m2 = ModelRef::new("mock", "m2");
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        m.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let workspace_path = workspace.path().display().to_string();
    let bot_a = expect_bot(
        create_bot_with(
            &client,
            "Group Default",
            None,
            None,
            Some(workspace_path.clone()),
        )
        .await,
    );
    let bot_b = expect_bot(
        create_bot_with(
            &client,
            "Group Low",
            Some(m2.clone()),
            Some(ThinkingLevel::Low),
            Some(workspace_path.clone()),
        )
        .await,
    );
    let bot_c = expect_bot(
        create_bot_with(
            &client,
            "Group High",
            Some(m2.clone()),
            Some(ThinkingLevel::High),
            Some(workspace_path.clone()),
        )
        .await,
    );
    let group = expect_group(
        ask_bots(
            &client,
            BotRequest::GroupCreate {
                request_id: CommandId::generate(),
                name: "Thinking Team".into(),
                members: vec![bot_a.id.clone(), bot_b.id.clone(), bot_c.id.clone()],
            },
        )
        .await,
    );
    let placement = BotSessionPlacement::Project {
        path: workspace_path.clone(),
    };
    let mut group = group;
    for member in [bot_a.id.clone(), bot_b.id.clone(), bot_c.id.clone()] {
        group = expect_group(
            ask_bots(
                &client,
                BotRequest::GroupOpen {
                    group_id: group.id.clone(),
                    member,
                    conversation_id: None,
                    placement: Some(placement.clone()),
                    new_conversation: false,
                },
            )
            .await,
        );
    }
    let s_a = group.sessions.get(&bot_a.id).expect("A session").clone();
    let s_b = group.sessions.get(&bot_b.id).expect("B session").clone();
    let s_c = group.sessions.get(&bot_c.id).expect("C session").clone();
    assert_ne!(s_a, s_b);
    assert_ne!(s_b, s_c);
    assert_eq!(session_thinking(&app, &s_a).await, None);
    assert_eq!(session_thinking(&app, &s_b).await.as_deref(), Some("low"));
    assert_eq!(session_thinking(&app, &s_c).await.as_deref(), Some("high"));
    assert_eq!(
        session_model_snapshot(&app, &s_a).await,
        Some(m.to_string())
    );
    assert_eq!(
        session_model_snapshot(&app, &s_b).await,
        Some(m2.to_string())
    );
    assert_eq!(
        session_model_snapshot(&app, &s_c).await,
        Some(m2.to_string())
    );

    tokio::join!(
        submit_turn(&client, &s_a, "group alpha marker"),
        submit_turn(&client, &s_b, "group beta marker"),
        submit_turn(&client, &s_c, "group gamma marker"),
    );
    let bodies = parsed_bodies(&server.request_bodies().await);
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    let alpha = body_for_marker(&bodies, "group alpha marker");
    assert_eq!(alpha["model"], "wire-m", "{alpha}");
    assert_eq!(
        alpha["reasoning_effort"], "low",
        "inherited global Thinking: {alpha}"
    );
    let beta = body_for_marker(&bodies, "group beta marker");
    assert_eq!(beta["model"], "wire-m2", "{beta}");
    assert_eq!(beta["reasoning_effort"], "low", "{beta}");
    let gamma = body_for_marker(&bodies, "group gamma marker");
    assert_eq!(gamma["model"], "wire-m2", "{gamma}");
    assert_eq!(
        gamma["reasoning_effort"], "high",
        "same model, different Thinking, no cross-talk: {gamma}"
    );
}

#[tokio::test]
async fn dangling_bot_identity_refuses_set_default_model_without_writing_global_default() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_thinking_home(
        home.path(),
        r#"
lang = "en"
default_model = "mock/m"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "http://127.0.0.1:9"
api_key = "sk-test"

[models."m"]
provider = "mock"
model_id = "wire-m"

[models."m2"]
provider = "mock"
model_id = "wire-m2"
"#,
    );
    let m = ModelRef::new("mock", "m");
    let m2 = ModelRef::new("mock", "m2");
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        m.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    // A durable Bot identity whose Bot record no longer exists must fail
    // closed instead of being read as an ordinary Chat session.
    let orphan = app
        .create_session(&m, "orphaned bot session")
        .await
        .unwrap();
    let db = app.open_database().await.unwrap();
    SessionRepository::new(&db)
        .set_identity(
            &orphan,
            &SessionIdentity {
                kind: "bot".to_owned(),
                id: "bot_missing".to_owned(),
            },
            leveler_core::now(),
        )
        .await
        .unwrap();
    let before = client.snapshot(&orphan).await.unwrap();
    let error = client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: orphan.clone(),
            expected_version: Some(before.last_sequence.unwrap_or(0)),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SetDefaultModel {
                session_id: orphan.clone(),
                model: m2.clone(),
            },
        })
        .await
        .expect_err("a dangling Bot identity must refuse SetDefaultModel");
    assert!(
        error.to_string().contains("no longer exists"),
        "identity failure stays visible: {error}"
    );
    assert_eq!(
        client.snapshot(&orphan).await.unwrap().model,
        Some(m.clone()),
        "the refused command does not change the session model"
    );
    assert_eq!(
        GlobalConfig::load().unwrap().default_model.as_deref(),
        Some("mock/m"),
        "the refused command must not rewrite the global default"
    );

    // Ordinary Chat keeps its existing semantics: SetDefaultModel persists
    // both the session model and the global default.
    let ordinary = app.create_session(&m, "ordinary chat").await.unwrap();
    run_command(
        &client,
        &ordinary,
        ClientCommand::SetDefaultModel {
            session_id: ordinary.clone(),
            model: m2.clone(),
        },
    )
    .await
    .expect("ordinary Chat model switch");
    assert_eq!(
        client.snapshot(&ordinary).await.unwrap().model,
        Some(m2.clone())
    );
    assert_eq!(
        GlobalConfig::load().unwrap().default_model.as_deref(),
        Some("mock/m2")
    );
}

#[tokio::test]
async fn bot_session_creation_receipt_replay_does_not_reinject_thinking_after_reset() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    let server = MockServer::start(vec![plain("replay-done")]).await;
    let base_url = server.base_url();
    write_thinking_home(
        home.path(),
        &format!(
            r#"
lang = "en"
default_model = "mock/m"
thinking = "low"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "{base_url}"
api_key = "sk-test"

[models."m"]
provider = "mock"
model_id = "wire-m"
reasoning = true
reasoning_style = "open_ai_effort"
supported_efforts = ["low", "high"]
reasoning_effort = "low"
"#
        ),
    );
    let m = ModelRef::new("mock", "m");
    let workspace_path = std::fs::canonicalize(workspace.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        m.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = expect_bot(
        create_bot_with(
            &client,
            "Replay",
            None,
            Some(ThinkingLevel::High),
            Some(workspace_path.clone()),
        )
        .await,
    );

    // Simulate a crash after the session row committed but before the Bot
    // creation receipt finished: the runtime holds a creation receipt for this
    // request id and the exact Bot session-creation fingerprint.
    let request_id = CommandId::generate();
    let bootstrap = LocalRuntimeService::create_session(
        client.as_ref(),
        CreateSessionRequest {
            request_id: Some(request_id.clone()),
            workspace: CreateWorkspaceSelection::Workspace {
                path: workspace_path.clone(),
            },
            goal: "interactive session".to_owned(),
            model: None,
            mode: PermissionProfile::RequestApproval,
            permission_contract: Some(PermissionContract::V2),
            approval_policy: ApprovalPolicy::Interactive,
            collaboration: CollaborationMode::Chat,
        },
    )
    .await
    .expect("create durable session row");
    let session = bootstrap.session.id;
    assert_eq!(bootstrap.session.model, Some(m.clone()));
    assert_eq!(session_thinking(&app, &session).await, None);

    // The user chooses a level and then resets Thinking to inherit.
    run_command(
        &client,
        &session,
        ClientCommand::SetThinkingLevel {
            session_id: session.clone(),
            level: Some(ThinkingLevel::Auto),
        },
    )
    .await
    .expect("set session thinking");
    run_command(
        &client,
        &session,
        ClientCommand::SetThinkingLevel {
            session_id: session.clone(),
            level: None,
        },
    )
    .await
    .expect("reset session thinking to inherit");
    assert_eq!(session_thinking(&app, &session).await, None);

    // Replaying the same creation request id returns the existing session and
    // must not re-apply the Bot's configured Thinking.
    let response = ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: bot.id.to_string(),
            session_id: None,
            new_session: true,
            placement: BotSessionPlacement::Project {
                path: workspace_path.clone(),
            },
            request_id: Some(request_id),
        },
    )
    .await;
    let (returned, created) = match response {
        BotResponse::Chat {
            session_id,
            created,
            ..
        } => (session_id, created),
        other => panic!("expected Chat, got {other:?}"),
    };
    assert_eq!(returned, session);
    assert!(
        !created,
        "a replayed creation must not report a new session"
    );
    assert_eq!(
        session_thinking(&app, &session).await,
        None,
        "replay must not re-inject Bot Thinking after the user reset it"
    );
    assert_eq!(
        session_model_snapshot(&app, &session).await,
        Some(m.to_string())
    );
}

#[tokio::test]
async fn bot_new_sessions_follow_global_default_change_while_explicit_model_stays() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    let server = MockServer::start(vec![plain("follow-b"), plain("explicit-a")]).await;
    let base_url = server.base_url();
    write_thinking_home(
        home.path(),
        &format!(
            r#"
lang = "en"
default_model = "mock/a"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "{base_url}"
api_key = "sk-test"

[models."a"]
provider = "mock"
model_id = "wire-a"

[models."b"]
provider = "mock"
model_id = "wire-b"
"#
        ),
    );
    let a = ModelRef::new("mock", "a");
    let b = ModelRef::new("mock", "b");
    let workspace_path = workspace.path().display().to_string();
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        a.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let follow = expect_bot(
        create_bot_with(
            &client,
            "Follow Default",
            None,
            None,
            Some(workspace_path.clone()),
        )
        .await,
    );
    let explicit = expect_bot(
        create_bot_with(
            &client,
            "Explicit",
            Some(a.clone()),
            None,
            Some(workspace_path.clone()),
        )
        .await,
    );
    let follow_before = expect_chat(open_new_chat(&client, follow.id.as_str()).await);
    let explicit_before = expect_chat(open_new_chat(&client, explicit.id.as_str()).await);
    assert_eq!(
        session_model_snapshot(&app, &follow_before).await,
        Some(a.to_string())
    );
    assert_eq!(
        session_model_snapshot(&app, &explicit_before).await,
        Some(a.to_string())
    );

    // Move the configured global default from A to B through the same
    // generation reload the running host uses.
    let config_path = home.path().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        text.replace("default_model = \"mock/a\"", "default_model = \"mock/b\""),
    )
    .unwrap();
    let outcome = app.reload_config(ReloadOrigin::Command, true).await;
    assert!(
        matches!(outcome, leveler_app::ReloadOutcome::Applied(_)),
        "{outcome:?}"
    );

    let follow_after = expect_chat(open_new_chat(&client, follow.id.as_str()).await);
    let explicit_after = expect_chat(open_new_chat(&client, explicit.id.as_str()).await);
    assert_eq!(
        session_model_snapshot(&app, &follow_after).await,
        Some(b.to_string()),
        "a Bot with no configured model follows the current global default"
    );
    assert_eq!(
        session_model_snapshot(&app, &explicit_after).await,
        Some(a.to_string()),
        "an explicit Bot model stays when the global default moves"
    );

    submit_turn(&client, &follow_after, "follow marker").await;
    submit_turn(&client, &explicit_after, "explicit marker").await;
    let bodies = parsed_bodies(&server.request_bodies().await);
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let followed = body_for_marker(&bodies, "follow marker");
    assert_eq!(followed["model"], "wire-b", "{followed}");
    let pinned = body_for_marker(&bodies, "explicit marker");
    assert_eq!(pinned["model"], "wire-a", "{pinned}");
}

#[tokio::test]
async fn unusable_project_default_model_is_refused_instead_of_falling_back() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-parity-key");
    }
    write_thinking_home(
        home.path(),
        r#"
lang = "en"
default_model = "mock/a"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false

[providers.mock]
protocol = "open_ai_chat"
base_url = "http://127.0.0.1:9"
api_key = "sk-test"

[models."a"]
provider = "mock"
model_id = "wire-a"
"#,
    );
    std::fs::create_dir_all(workspace.path().join(".leveler")).unwrap();
    std::fs::write(
        workspace.path().join(".leveler/config.yaml"),
        "model: \"not-a-model-reference\"\n",
    )
    .unwrap();
    let a = ModelRef::new("mock", "a");
    let workspace_path = workspace.path().display().to_string();
    let app =
        Arc::new(Application::assemble(project_layout(workspace.path(), home.path())).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        a.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = expect_bot(
        create_bot_with(
            &client,
            "Project Default",
            None,
            None,
            Some(workspace_path.clone()),
        )
        .await,
    );
    let (code, message) = expect_error(open_new_chat(&client, bot.id.as_str()).await);
    assert_eq!(code, "invalid", "{message}");
    assert!(
        message.contains("project default model") && message.contains("not-a-model-reference"),
        "the unusable project reference is reported, not replaced by the global default: {message}"
    );

    // With no configured global default, the launch model must not replace the
    // unusable project reference either.
    let config_path = home.path().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        text.replace("default_model = \"mock/a\"\n", ""),
    )
    .unwrap();
    let outcome = app.reload_config(ReloadOrigin::Command, true).await;
    assert!(
        matches!(outcome, leveler_app::ReloadOutcome::Applied(_)),
        "{outcome:?}"
    );
    let (code, message) = expect_error(open_new_chat(&client, bot.id.as_str()).await);
    assert_eq!(code, "invalid", "{message}");
    assert!(
        message.contains("project default model") && message.contains("not-a-model-reference"),
        "the launch model is not a silent substitute: {message}"
    );

    // A project file that cannot be parsed cannot prove it has no default
    // model, so it fails closed instead of selecting a global/launch model.
    std::fs::write(
        workspace.path().join(".leveler/config.yaml"),
        "model: [unclosed\n",
    )
    .unwrap();
    let (code, message) = expect_error(open_new_chat(&client, bot.id.as_str()).await);
    assert_eq!(code, "invalid", "{message}");
    assert!(
        message.contains("project configuration") && message.contains("invalid"),
        "the unreadable project configuration is reported: {message}"
    );
}
