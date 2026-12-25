//! The automatic post-turn behavior policy is a generic session property:
//! ordinary Chat can narrow it without becoming a Bot, and the Runtime obeys
//! it without identifying a Bot. Existing Chat defaults stay enabled.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{SessionAutomaticBehavior, SessionRepository};
use leveler_test_support::{MockResponse, MockServer};

fn workspace_key(workspace: &std::path::Path) -> String {
    format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(workspace)
    )
}

async fn await_settled(events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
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

async fn wait_for_requests(server: &MockServer, at_least: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while server.request_count() < at_least {
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected at least {at_least} provider requests, saw {}",
            server.request_count()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn generic_session_behavior_policy_controls_idle_assists_and_memory_capture() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    leveler_test_support::git::init_repo(workspace.path());
    std::fs::write(workspace.path().join("README.md"), "ordinary workspace\n").unwrap();
    leveler_test_support::git::run(workspace.path(), &["add", "README.md"]);
    leveler_test_support::git::run(workspace.path(), &["commit", "-qm", "base"]);
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
        std::env::set_var("DEEPSEEK_API_KEY", "test-session-behavior-key");
    }
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": "ordinary-turn-done"}, "finish_reason": "stop"}]
    })
    .to_string();
    let server = MockServer::start(vec![MockResponse::sse(&[&frame])]).await;
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = true
away_summary = true

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = false
idle_secs = 180
recall_limit = 5
recall_max_bytes = 4096
"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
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
    let space = init_space(&ms_config, "Behavior policy", SpaceKind::Personal).unwrap();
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
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    // --- assists: disabled by generic policy, enabled by default ---
    let assist_session = app
        .create_session(&model, "ordinary assist policy session")
        .await
        .unwrap();
    let db = app.open_database().await.unwrap();
    SessionRepository::new(&db)
        .set_automatic_behavior(
            &assist_session,
            SessionAutomaticBehavior::disabled(),
            leveler_core::now(),
        )
        .await
        .unwrap();
    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: assist_session.clone(),
        })
        .await
        .unwrap();
    client
        .send(ClientCommand::RequestAwaySummary {
            session_id: assist_session.clone(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        server.request_count(),
        0,
        "disabled generic assist policy must make no provider request for ordinary Chat"
    );

    SessionRepository::new(&db)
        .set_automatic_behavior(
            &assist_session,
            SessionAutomaticBehavior::default(),
            leveler_core::now(),
        )
        .await
        .unwrap();
    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: assist_session.clone(),
        })
        .await
        .unwrap();
    wait_for_requests(&server, 1).await;
    assert_eq!(
        server.request_count(),
        1,
        "the ordinary default assist policy still allows the UI affordance"
    );
    let after_assist = server.request_count();

    // --- automatic memory capture: disabled by generic policy ---
    let disabled_memory = app
        .create_session(&model, "ordinary memory policy disabled")
        .await
        .unwrap();
    SessionRepository::new(&db)
        .set_automatic_behavior(
            &disabled_memory,
            SessionAutomaticBehavior::disabled(),
            leveler_core::now(),
        )
        .await
        .unwrap();
    let mut events = client.subscribe_session(&disabled_memory);
    client
        .issue(
            disabled_memory.clone(),
            ClientCommand::SubmitMessage {
                session_id: disabled_memory.clone(),
                content: "One ordinary answer with capture disabled.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
    await_settled(&mut events).await;
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(
        server.request_count(),
        after_assist + 1,
        "a turn with automatic memory disabled must make only its own model request"
    );

    // --- ordinary default capture remains active ---
    let enabled_memory = app
        .create_session(&model, "ordinary memory policy default")
        .await
        .unwrap();
    let mut events = client.subscribe_session(&enabled_memory);
    client
        .issue(
            enabled_memory.clone(),
            ClientCommand::SubmitMessage {
                session_id: enabled_memory.clone(),
                content: "One ordinary answer with default capture.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
    await_settled(&mut events).await;
    wait_for_requests(&server, after_assist + 2).await;
    assert!(
        server.request_count() >= after_assist + 2,
        "ordinary Chat keeps automatic memory capture by default"
    );
}
