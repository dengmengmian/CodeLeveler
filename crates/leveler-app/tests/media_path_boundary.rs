//! The media boundary has layers that are not interchangeable:
//!
//! | Layer | Boundary |
//! | --- | --- |
//! | Managed media `ref` | Session-owned: the ref must be in this session's durable transcript, an admitted index, or a harness carry row. |
//! | Client protocol submission | A picture must be owned by the submitting session; learning another session's sha is not authority. |
//! | Ordinary path read | A file the OS user can read. Full/Assisted keep the absolute-read contract; SECURITY.md excludes same-OS-user file access from the isolation claim. |
//! | OS / sandbox | The host permission model; outside this claim. |
//!
//! This test pins the first and third layers together so a future change cannot
//! quietly claim that a path read is session-isolated (it is not), or treat the
//! managed ref as a plain file (it is not).

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    AttachmentRef, ClientCommand, InteractiveRuntimeClient, RuntimeEvent,
};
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

/// A valid 2×2 PNG produced by a standard encoder.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR4nGP8z8Dwn4GBgYEJRIAwAB8X\
AgICR7MUAAAAAElFTkSuQmCC";

struct Harness {
    _tmp: tempfile::TempDir,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: leveler_core::SessionId,
    media_root: std::path::PathBuf,
}

async fn harness() -> Harness {
    isolate_global_config();
    let server = MockServer::start(Vec::new()).await;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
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
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: true }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let layout = Layout::from_parts(
        repo,
        tmp.path().join("configs"),
        tmp.path().join("home/state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "media boundary").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    Harness {
        media_root: tmp.path().join("home/state/media"),
        _tmp: tmp,
        server,
        app,
        client,
        session,
    }
}

async fn wait_attached(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) -> AttachmentRef {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AttachmentAdded { attachment, .. })) => return attachment,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            other => panic!("no attachment event: {other:?}"),
        }
    }
}

async fn wait_for_terminal(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(left, rx.recv())
            .await
            .expect("the turn ends")
            .expect("event stream open");
        if matches!(
            event,
            RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnPaused { .. }
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
        ) {
            return;
        }
    }
}

async fn run_tool_turn(harness: &Harness, session: &leveler_core::SessionId, prompt: &str) {
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: prompt.to_string(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_managed_ref_is_session_owned_while_a_path_is_an_ordinary_file_read() {
    let harness = harness().await;
    // Session A imports the picture through the real client path.
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::AddAttachmentData {
            session_id: harness.session.clone(),
            name: "layout.png".to_string(),
            data_base64: PNG.to_string(),
        })
        .await
        .unwrap();
    let picture = wait_attached(&mut events).await;

    // 1. A second session cannot use the managed ref, even knowing the sha.
    let model = ModelRef::new("mock", "m");
    let other_session = harness
        .app
        .create_session(&model, "other session")
        .await
        .unwrap();
    harness
        .server
        .push(tool_call(
            "call-cap",
            "capability",
            serde_json::json!({"action": "enable", "id": "media"}),
        ))
        .await;
    harness
        .server
        .push(tool_call(
            "call-foreign-ref",
            "view_image",
            serde_json::json!({"ref": picture.sha256}),
        ))
        .await;
    harness.server.push(text("done")).await;
    run_tool_turn(&harness, &other_session, "read the foreign ref").await;
    let bodies = harness.server.request_bodies().await;
    let refusal = bodies
        .iter()
        .find(|body| body.contains("没有这个图片引用"))
        .unwrap_or_else(|| panic!("a foreign ref must be refused: {bodies:#?}"));
    assert!(
        !refusal.contains("image_url"),
        "a refused ref must not reach the provider as an image: {refusal}"
    );

    // 2. The path mode is an ordinary file read. The media root is outside the
    //    workspace, but Full/Assisted deliberately keep the OS user's absolute
    //    read contract; SECURITY.md excludes this layer from the session
    //    isolation claim. Pinning it here keeps that limit explicit.
    let media_path = harness.media_root.join(format!("{}.png", picture.sha256));
    assert!(media_path.is_file(), "the media object exists");
    harness.server.clear().await;
    harness
        .server
        .push(tool_call(
            "call-cap-path",
            "capability",
            serde_json::json!({"action": "enable", "id": "media"}),
        ))
        .await;
    harness
        .server
        .push(tool_call(
            "call-path",
            "view_image",
            serde_json::json!({"path": media_path.to_string_lossy()}),
        ))
        .await;
    harness.server.push(text("done")).await;
    run_tool_turn(&harness, &harness.session, "read the media path").await;
    let bodies = harness.server.request_bodies().await;
    assert!(
        bodies.iter().any(|body| body.contains("\"image_url\"")),
        "the ordinary path read is allowed by the file contract: {bodies:#?}"
    );
}
