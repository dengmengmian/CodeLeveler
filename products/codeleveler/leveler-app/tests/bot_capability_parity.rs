//! Agent Capability Parity regression suite: an ordinary Agent and a Bot in
//! the same execution context share the same tool surface, project rules,
//! model parameters and request count, while Bot-only identity is additive.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotConfig, BotCreate, BotRequest, BotResponse, BotSessionPlacement, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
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
