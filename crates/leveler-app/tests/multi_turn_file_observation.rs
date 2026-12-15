//! A read in one turn is an observation for the next turn of the same session.
//!
//! Every turn builds its own engine and tool context, so the file-state
//! tracker must be process/session-lived. Otherwise the read-before-write
//! guard treats an ordinary multi-turn continuation as an unobserved file and
//! refuses a write the model already prepared from an earlier read.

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

fn write_config(root: &std::path::Path, base_url: &str) {
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    std::fs::write(
        root.join("configs/providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        root.join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
}

fn text_response(text: &str) -> MockResponse {
    MockResponse::sse(&[
        &format!(r#"{{"choices":[{{"delta":{{"content":{text:?}}}}}]}}"#),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let (name, arguments) = leveler_test_support::normalize_tool_call(name, arguments);
    let name = name.as_str();
    MockResponse::sse(&[
        &serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": id,
                "function": {"name": name, "arguments": arguments.to_string()}
            }]}}]
        })
        .to_string(),
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])
}

async fn wait_turn_settled(app: &Application, session: &leveler_core::SessionId, turns: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let db = app.open_database().await.unwrap();
        let rows = leveler_storage::TurnRepository::new(&db)
            .list(session)
            .await
            .unwrap();
        if rows.len() >= turns && rows.iter().all(|row| row.status != "running") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "turn did not settle: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn next_terminal(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    deadline: tokio::time::Instant,
) -> Vec<(String, bool, String)> {
    let mut completed = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("runtime keeps reporting")
            .expect("event stream open");
        match event {
            RuntimeEvent::ToolCallCompleted {
                id, ok, preview, ..
            } => completed.push((id.as_str().to_string(), ok, preview)),
            RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted => return completed,
            RuntimeEvent::TurnFailed { error, .. } => panic!("turn failed: {error}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_read_in_one_turn_allows_a_write_to_that_file_in_the_next_turn() {
    isolate_global_config();
    let server = MockServer::start(vec![
        tool_call_response("c-read-1", "read", serde_json::json!({"path": "notes.py"})),
        text_response("read done"),
        tool_call_response(
            "c-write-2",
            "write",
            serde_json::json!({"path": "notes.py", "content": "updated\n"}),
        ),
        text_response("write done"),
    ])
    .await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("notes.py"), "original\n").unwrap();
    write_config(tmp.path(), &server.base_url());
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session_with_collaboration(
            &model,
            "two-turn file edit",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    let client = InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        false,
    );
    let mut events = client.subscribe_session(&session);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "read notes.py first".into(),
            attachments: vec![],
        })
        .await
        .expect("first turn admitted");
    let first = next_terminal(&mut events, deadline).await;
    wait_turn_settled(&app, &session, 1).await;
    assert_eq!(first.len(), 1);
    assert!(first[0].1, "read failed: {}", first[0].2);

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "now replace notes.py with updated".into(),
            attachments: vec![],
        })
        .await
        .expect("second turn admitted");
    let second = next_terminal(&mut events, deadline).await;
    wait_turn_settled(&app, &session, 2).await;
    assert_eq!(second.len(), 1, "write tool did not run: {second:?}");
    assert!(
        second[0].1,
        "write in the next turn was refused: {}",
        second[0].2
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("notes.py")).unwrap(),
        "updated\n"
    );
}

#[tokio::test]
async fn a_new_process_requires_a_fresh_read_before_overwriting_an_existing_file() {
    isolate_global_config();
    let server = MockServer::start(vec![
        tool_call_response(
            "c-read-old-process",
            "read",
            serde_json::json!({"path": "notes.py"}),
        ),
        text_response("read done"),
        tool_call_response(
            "c-write-new-process",
            "write",
            serde_json::json!({"path": "notes.py", "content": "updated\n"}),
        ),
        text_response("write done"),
    ])
    .await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("notes.py"), "original\n").unwrap();
    write_config(tmp.path(), &server.base_url());
    let model = ModelRef::new("mock", "m");

    let layout1 = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app1 = Arc::new(Application::assemble(layout1).unwrap());
    let session = app1
        .create_session_with_collaboration(
            &model,
            "restart file edit",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    let client1 = InProcessRuntimeClient::new_with_options(
        app1.clone(),
        model.clone(),
        PermissionProfile::FullAccess,
        false,
        false,
    );
    let mut events1 = client1.subscribe_session(&session);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    client1
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "read notes.py first".into(),
            attachments: vec![],
        })
        .await
        .expect("first turn admitted");
    let _ = next_terminal(&mut events1, deadline).await;
    wait_turn_settled(&app1, &session, 1).await;
    drop(client1);
    drop(app1);

    let layout2 = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app2 = Arc::new(Application::assemble(layout2).unwrap());
    let client2 = InProcessRuntimeClient::new_with_options(
        app2.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        false,
    );
    let mut events2 = client2.subscribe_session(&session);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    client2
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "now replace notes.py with updated".into(),
            attachments: vec![],
        })
        .await
        .expect("second turn admitted");
    let second = next_terminal(&mut events2, deadline).await;
    wait_turn_settled(&app2, &session, 2).await;
    assert_eq!(second.len(), 1, "write tool did not run: {second:?}");
    assert!(
        !second[0].1,
        "a new process must not overwrite an unobserved file: {}",
        second[0].2
    );
    assert!(
        second[0]
            .2
            .contains("has not been read in this session window"),
        "unexpected refusal: {}",
        second[0].2
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("notes.py")).unwrap(),
        "original\n"
    );
}
