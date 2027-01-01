//! F3: a prompt suggestion describes one conversation state. Requesting the
//! suggestion again for the unchanged conversation replays the cached text
//! without another model request; a new message changes the state and asks
//! the model again.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn json_text(text: &str) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": text},
                "finish_reason": "stop"
            }]
        })
        .to_string(),
    }
}

fn stream_text(text: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

async fn wait_suggestion(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    expected: &str,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "suggestion {expected} never arrived");
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Ok(RuntimeEvent::PromptSuggestion { text })) => {
                assert_eq!(text, expected);
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => panic!("event stream closed"),
            Err(_) => panic!("suggestion {expected} never arrived"),
        }
    }
}

async fn wait_turn_end(events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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

#[tokio::test]
async fn unchanged_conversation_replays_the_cached_suggestion_without_a_model_call() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    leveler_test_support::git::init_repo(workspace.path());
    std::fs::write(workspace.path().join("README.md"), "workspace\n").unwrap();
    leveler_test_support::git::run(workspace.path(), &["add", "README.md"]);
    leveler_test_support::git::run(workspace.path(), &["commit", "-qm", "base"]);
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
        std::env::set_var("DEEPSEEK_API_KEY", "test-assist-cache-key");
    }
    let server = MockServer::start(vec![
        json_text("SUG-1 check status"),
        stream_text("turn answer"),
        json_text("SUG-2 run tests"),
    ])
    .await;
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = true
away_summary = false

[memory]
rollout = "off"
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
    let session = app.create_session(&model, "assist cache").await.unwrap();
    let mut events = client.subscribe_session(&session);

    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    wait_suggestion(&mut events, "SUG-1 check status").await;
    assert_eq!(server.request_count(), 1, "first suggestion uses the model");

    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    wait_suggestion(&mut events, "SUG-1 check status").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.request_count(),
        1,
        "reopening the unchanged conversation replays the cached suggestion without a model call"
    );

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "first question".to_owned(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_turn_end(&mut events).await;
    assert_eq!(server.request_count(), 2, "the turn made its own request");

    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    wait_suggestion(&mut events, "SUG-2 run tests").await;
    assert_eq!(
        server.request_count(),
        3,
        "a changed conversation asks the model for a new suggestion"
    );

    // Exit while an independent suggestion is waiting for the provider.
    // A successful Quit must leave either real usage or a cancelled estimate.
    let other = app.create_session(&model, "pending assist").await.unwrap();
    server.clear().await;
    server
        .push(MockResponse::SilentThenJson {
            silent_ms: 10_000,
            body: "{}".into(),
        })
        .await;
    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: other.clone(),
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while server.request_count() < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("suggestion request was not dispatched");
    client.send(ClientCommand::Quit).await.unwrap();
    let db = app.open_database().await.unwrap();
    let rows = leveler_storage::ModelRequestRepository::new(&db)
        .load_for_session(&other)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "Quit lost a dispatched suggestion");
    assert_eq!(
        rows[0].kind,
        leveler_storage::ModelCallKind::PromptSuggestion
    );
    assert!(rows[0].provider_request_id.is_some());
    assert!(rows[0].estimated_tokens.is_some_and(|n| n > 0));
    assert!(rows[0].error_kind.is_some());
    assert_eq!(server.request_count(), 4);
}
