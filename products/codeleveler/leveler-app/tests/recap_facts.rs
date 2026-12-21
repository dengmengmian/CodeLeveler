//! R2-04 regression: the away-summary (Session Recap) request must carry the
//! settled turn's executed-tool and modified-file facts, not only failed tool
//! calls. A prose-only transcript cannot tell the model that a command ran.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn sse(frames: Vec<String>) -> MockResponse {
    let mut body = String::new();
    for frame in frames {
        body.push_str("data: ");
        body.push_str(&frame);
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    MockResponse::Sse { body }
}

fn text(content: &str) -> MockResponse {
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]})
            .to_string(),
    ])
}

fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": id,
            "function": {"name": name, "arguments": arguments.to_string()}
        }]}}]})
        .to_string(),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
    ])
}

fn recap_json(content: &str) -> MockResponse {
    MockResponse::json_ok(
        &serde_json::json!({
            "id": "assist",
            "choices": [{
                "message": {"role": "assistant", "content": content},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13}
        })
        .to_string(),
    )
}

async fn client_with(
    responses: Vec<MockResponse>,
) -> (
    tempfile::TempDir,
    MockServer,
    Arc<InProcessRuntimeClient>,
    leveler_core::SessionId,
) {
    isolate_global_config();
    let server = MockServer::start(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/models")).unwrap();
    std::fs::write(
        tmp.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "goal").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app,
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    (tmp, server, client, session)
}

async fn await_turn_terminal(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(left, rx.recv())
            .await
            .expect("the turn settles")
            .expect("event stream open");
        if matches!(
            event,
            RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnPaused { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
        ) {
            return;
        }
    }
}

async fn await_away_summary(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AwaySummary { text })) => return text,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no away summary: {other:?}"),
        }
    }
}

async fn recap_body(server: &MockServer) -> String {
    let bodies = server.request_bodies().await;
    bodies
        .iter()
        .find(|body| body.contains("Write one concise"))
        .cloned()
        .expect("the recap request exists")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recap_request_states_executed_tool_calls_and_modified_files() {
    let (_tmp, server, client, session) = client_with(vec![
        tool_call(
            "call-write",
            "write",
            serde_json::json!({"path": "recap-proof.txt", "content": "RECAP-TOOL"}),
        ),
        text("RECAP-TOOL-OK"),
        recap_json("已写入 recap-proof.txt 并确认完成。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "写入 recap-proof.txt 后只回复 RECAP-TOOL-OK".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    await_turn_terminal(&mut rx).await;

    client
        .send(ClientCommand::RequestAwaySummary {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    let _ = await_away_summary(&mut rx).await;

    let recap = recap_body(&server).await;
    assert!(
        recap.contains("outcome: completed"),
        "the settled outcome is stated: {recap}"
    );
    assert!(
        recap.contains("executed tool calls: write ×1"),
        "the successful tool execution is stated by name: {recap}"
    );
    assert!(
        recap.contains("modified files: recap-proof.txt"),
        "the turn's modified files are stated: {recap}"
    );
    assert!(
        recap.contains("failed tool calls: none"),
        "the absent failures remain distinct from executed calls: {recap}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recap_request_states_no_tool_calls_for_a_plain_chat_turn() {
    let (_tmp, server, client, session) =
        client_with(vec![text("plain answer"), recap_json("纯聊天回答已给出。")]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    await_turn_terminal(&mut rx).await;

    client
        .send(ClientCommand::RequestAwaySummary {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    let _ = await_away_summary(&mut rx).await;

    let recap = recap_body(&server).await;
    assert!(
        recap.contains("executed tool calls: none"),
        "a plain chat turn reports no executed tools: {recap}"
    );
    assert!(
        recap.contains("modified files: none"),
        "a plain chat turn reports no modified files: {recap}"
    );
}
