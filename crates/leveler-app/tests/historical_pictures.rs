//! Historical pictures are real session evidence, not a claim in a carry row.
//!
//! These tests drive the REAL runtime through the client protocol:
//!
//! 1. A picture admitted in a session can be reopened later by the content ref
//!    a fold would carry, and the model actually receives the image again.
//! 2. The ref is scoped to the session: another session that knows the same
//!    sha256 cannot read the picture, and cannot submit it as its own input.
//! 3. `list` enumerates the session's pictures, so a ref that fell out of the
//!    bounded carry row is still discoverable.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    AttachmentRef, ClientCommand, InteractiveRuntimeClient, RuntimeEvent,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";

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
    // The provider script is pushed only after facts the runtime produces
    // (the real content ref); an up-front queue would force prediction.
    let server = MockServer::start(Vec::new()).await;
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
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: true }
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
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    Harness {
        media_root: tmp.path().join("state").join("media"),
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

async fn add_picture(harness: &Harness, session: &leveler_core::SessionId) -> AttachmentRef {
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::AddAttachmentData {
            session_id: session.clone(),
            name: "layout.png".to_string(),
            data_base64: PNG_1X1.to_string(),
        })
        .await
        .unwrap();
    wait_attached(&mut events).await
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

async fn submit(
    harness: &Harness,
    session: &leveler_core::SessionId,
    content: &str,
    attachments: Vec<AttachmentRef>,
) {
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: content.to_string(),
            attachments,
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
}

/// The stored bytes, base64 — exactly what a provider request must carry.
fn stored_base64(harness: &Harness, sha256: &str) -> String {
    let path = harness.media_root.join(format!("{sha256}.png"));
    base64::engine::general_purpose::STANDARD.encode(std::fs::read(path).unwrap())
}

fn request_has_image(bodies: &[String], base64_png: &str) -> bool {
    bodies
        .iter()
        .any(|body| body.contains("image_url") && body.contains(base64_png))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_model_receives_a_reopened_picture_again() {
    let harness = harness().await;
    let picture = add_picture(&harness, &harness.session).await;
    let stored = stored_base64(&harness, &picture.sha256);

    harness.server.push(text("first answer")).await;
    submit(
        &harness,
        &harness.session,
        "build the page",
        vec![picture.clone()],
    )
    .await;
    // A queue of one repeats its last response; clear the spent script before
    // the next turn or the capability call is never reached.
    harness.server.clear().await;

    harness
        .server
        .push(tool_call(
            "call-media",
            "capability",
            serde_json::json!({"action": "enable", "id": "media"}),
        ))
        .await;
    harness
        .server
        .push(tool_call(
            "call-view",
            "view_image",
            serde_json::json!({"ref": picture.sha256}),
        ))
        .await;
    harness.server.push(text("recovered")).await;
    submit(
        &harness,
        &harness.session,
        "look at the earlier reference again",
        Vec::new(),
    )
    .await;

    let bodies = harness.server.request_bodies().await;
    // The ORIGINAL delivery also carried the picture. Recovery is proven only
    // by the request that follows the view_image tool result.
    let recovered = bodies
        .iter()
        .find(|body| body.contains("已重新读取本会话的图片"))
        .unwrap_or_else(|| panic!("no recovery result; bodies={bodies:#?}"));
    assert!(
        recovered.contains("image_url") && recovered.contains(&stored),
        "the reopened picture must reach the provider request: {recovered}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn list_names_every_admitted_picture_and_its_ref() {
    let harness = harness().await;
    let picture = add_picture(&harness, &harness.session).await;

    harness.server.push(text("admitted")).await;
    submit(
        &harness,
        &harness.session,
        "here is the reference",
        vec![picture.clone()],
    )
    .await;
    harness.server.clear().await;

    harness
        .server
        .push(tool_call(
            "call-media",
            "capability",
            serde_json::json!({"action": "enable", "id": "media"}),
        ))
        .await;
    harness
        .server
        .push(tool_call(
            "call-list",
            "view_image",
            serde_json::json!({"list": true}),
        ))
        .await;
    harness.server.push(text("listed")).await;
    submit(
        &harness,
        &harness.session,
        "which pictures do you have?",
        Vec::new(),
    )
    .await;

    let bodies = harness.server.request_bodies().await;
    let listed = bodies
        .iter()
        .find(|body| body.contains("本会话的历史图片"))
        .expect("the list result reached a provider request");
    assert!(listed.contains(&picture.sha256), "{listed}");
    assert!(listed.contains("message 0"), "{listed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_session_cannot_read_the_picture_by_sha() {
    let harness = harness().await;
    let picture = add_picture(&harness, &harness.session).await;
    let stored = stored_base64(&harness, &picture.sha256);
    let other = harness
        .app
        .create_session(&ModelRef::new("mock", "m"), "goal")
        .await
        .unwrap();

    harness.server.push(text("first answer")).await;
    submit(
        &harness,
        &harness.session,
        "build the page",
        vec![picture.clone()],
    )
    .await;
    // A queue of one repeats its last response; clear the spent script before
    // the next turn or the capability call is never reached.
    harness.server.clear().await;
    let before_b = harness.server.request_bodies().await.len();

    harness
        .server
        .push(tool_call(
            "call-media",
            "capability",
            serde_json::json!({"action": "enable", "id": "media"}),
        ))
        .await;
    harness
        .server
        .push(tool_call(
            "call-view",
            "view_image",
            serde_json::json!({"ref": picture.sha256}),
        ))
        .await;
    harness.server.push(text("cannot read it")).await;
    submit(
        &harness,
        &other,
        "show me that picture from the other session",
        Vec::new(),
    )
    .await;

    let bodies = harness.server.request_bodies().await;
    let foreign = &bodies[before_b..];
    assert!(
        !request_has_image(foreign, &stored),
        "a foreign sha must not resolve to image bytes: {foreign:#?}"
    );
    assert!(
        foreign.iter().any(|body| body.contains("没有这个图片引用")),
        "the tool must refuse, not silently answer from another session: {bodies:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_foreign_picture_cannot_be_submitted_as_this_sessions_input() {
    let harness = harness().await;
    let picture = add_picture(&harness, &harness.session).await;
    let other = harness
        .app
        .create_session(&ModelRef::new("mock", "m"), "goal")
        .await
        .unwrap();

    let error = harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: other.clone(),
            content: "use this picture".to_string(),
            attachments: vec![picture.clone()],
        })
        .await
        .expect_err("a sha learned from another session is not authorization");
    let message = error.to_string();
    assert!(message.contains("不属于当前会话"), "{message}");

    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&other)
        .await
        .unwrap();
    assert!(turns.is_empty(), "a refused submission starts no turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reimporting_the_same_bytes_into_another_session_is_legitimate() {
    let harness = harness().await;
    let other = harness
        .app
        .create_session(&ModelRef::new("mock", "m"), "goal")
        .await
        .unwrap();
    let first = add_picture(&harness, &harness.session).await;
    let second = add_picture(&harness, &other).await;
    assert_eq!(
        first.sha256, second.sha256,
        "identical bytes are one stored object"
    );

    harness.server.push(text("accepted")).await;
    submit(&harness, &other, "use my own copy", vec![second.clone()]).await;
    let stored = stored_base64(&harness, &first.sha256);
    let bodies = harness.server.request_bodies().await;
    assert!(
        request_has_image(&bodies, &stored),
        "a real import by this session makes the same bytes its own: {bodies:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fork_can_use_a_picture_its_transcript_inherited() {
    let harness = harness().await;
    let picture = add_picture(&harness, &harness.session).await;
    harness.server.push(text("first answer")).await;
    submit(
        &harness,
        &harness.session,
        "here is the reference",
        vec![picture.clone()],
    )
    .await;

    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::ForkSession {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    let forked = loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("the fork answers")
            .expect("event stream open");
        if let RuntimeEvent::Notification { message, .. } = event
            && let Some(id) = message
                .split("已分叉会话: ")
                .nth(1)
                .and_then(|rest| rest.split('（').next())
        {
            break leveler_core::SessionId::new(id.trim().to_string());
        }
    };

    // The fork inherited the transcript, so the picture is part of its own
    // history. No re-import is required, and the source's draft rows were not
    // copied (they are not part of the conversation).
    harness.server.push(text("forked answer")).await;
    submit(
        &harness,
        &forked,
        "use the reference I already sent",
        vec![picture.clone()],
    )
    .await;
    let stored = stored_base64(&harness, &picture.sha256);
    assert!(
        request_has_image(&harness.server.request_bodies().await, &stored),
        "the fork's inherited picture must reach its provider request"
    );
}
