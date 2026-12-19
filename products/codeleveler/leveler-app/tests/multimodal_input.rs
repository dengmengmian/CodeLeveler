//! Multimodal user input: pictures are part of the message, not a special
//! operation. These tests lock the two product-critical lanes:
//!
//! 1. An image appended while a turn runs reaches the SAME running turn's next
//!    model request, in the same user message as the text it belongs to.
//! 2. An image attached to a clarification answer reaches the model in the
//!    round where the answer is settled, attached to the question's tool
//!    result row.
//!
//! The provider request is the evidence: a transcript row or a UI chip that
//! never reaches the request is not delivery.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    AttachmentId, AttachmentKind, AttachmentRef, ClientCommand, InteractiveRuntimeClient,
    MessageId, RuntimeEvent, UiInputState,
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

fn tool_call(name: &str, arguments: serde_json::Value) -> MockResponse {
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": "call-ask",
            "function": {"name": name, "arguments": arguments.to_string()}
        }]}}]})
        .to_string(),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
    ])
}

/// A 1×1 transparent PNG. The media store re-derives its real type and
/// re-encodes it, so the attachment ref's hash is the stored object's key.
const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";

struct Harness {
    _tmp: tempfile::TempDir,
    _server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: leveler_core::SessionId,
    media_root: std::path::PathBuf,
}

async fn harness(responses: Vec<MockResponse>, vision: bool) -> Harness {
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
        format!(
            r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: {{ streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: {vision} }}
limits: {{ context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }}
compatibility: {{ synthesize_tool_call_ids: true, drop_unsupported_fields: true }}
"#
        ),
    )
    .unwrap();
    let media_root = tmp.path().join("state").join("media");
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "goal").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::FullAccess,
        false,
    ));
    Harness {
        _tmp: tmp,
        _server: server,
        app,
        client,
        session,
        media_root,
    }
}

/// Store the test picture through the same store the runtime reads.
async fn image_ref(harness: &Harness, name: &str) -> AttachmentRef {
    let store = leveler_media::MediaStore::new(&harness.media_root);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(PNG_1X1)
        .unwrap();
    let stored = store.import_bytes(&bytes).expect("the test PNG imports");
    // The runtime records imports; this direct-store test helper is the same
    // product fact, not a bypass of the session ownership boundary.
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionMediaRepository::new(&db)
        .record(&harness.session, &stored.sha256, leveler_core::now())
        .await
        .unwrap();
    AttachmentRef {
        id: AttachmentId::new(format!("att-{name}")),
        kind: AttachmentKind::Image,
        name: name.to_string(),
        mime_type: stored.mime_type.clone(),
        size_bytes: stored.size_bytes,
        sha256: stored.sha256.clone(),
        width: Some(stored.width),
        height: Some(stored.height),
        source_path: None,
        preview_path: Some(stored.path.to_string_lossy().into_owned()),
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

async fn settle_event(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>, seek: &MessageId) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::InputSettled {
                message_id, state, ..
            })) if &message_id == seek => {
                assert_eq!(state, UiInputState::Delivered);
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no delivery for {seek:?}: {other:?}"),
        }
    }
}

/// Both appends settle, in whichever order the runtime delivers them. The
/// contract is delivery of each identity, not an ordering between two
/// concurrent clients.
async fn settle_both(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    left: &MessageId,
    right: &MessageId,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let (mut left_seen, mut right_seen) = (false, false);
    while !(left_seen && right_seen) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(RuntimeEvent::InputSettled {
                message_id, state, ..
            })) if message_id == *left || message_id == *right => {
                assert_eq!(state, UiInputState::Delivered);
                if message_id == *left {
                    left_seen = true;
                } else {
                    right_seen = true;
                }
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("missing settlement for a concurrent append: {other:?}"),
        }
    }
}

async fn wait_for_text_delta(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AssistantTextDelta { .. })) => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no streaming text: {other:?}"),
        }
    }
}

/// A gated final answer: the first chunk streams, then the model waits until
/// the test appends the steer.
fn gated_answer(release: Arc<tokio::sync::Notify>) -> MockResponse {
    MockResponse::GatedSse {
        first: "data: {\"choices\":[{\"delta\":{\"content\":\"initial answer\"}}]}\n\n".into(),
        tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            .into(),
        release,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_steer_reaches_the_running_turn() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(
        vec![gated_answer(release.clone()), text("revised answer")],
        true,
    )
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_text_delta(&mut events).await;

    let image = image_ref(&harness, "layout.png").await;
    let id = MessageId::new("steer-with-image");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "[图片 #1] 按这个布局改".into(),
            attachments: vec![image.clone()],
            message_id: Some(id.clone()),
        })
        .await
        .unwrap();
    release.notify_one();
    settle_event(&mut events, &id).await;
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests
            .iter()
            .any(|body| { body.contains("按这个布局改") && body.contains("\"image_url\"") }),
        "the steer's picture must reach the provider in the running turn: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let input = leveler_storage::SessionInputRepository::new(&db)
        .load(&harness.session, id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(input.state, leveler_storage::SessionInputState::Consumed);
    assert!(
        input.attachments.contains(&image.sha256),
        "the journal row keeps the picture identity: {}",
        input.attachments
    );
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1, "an image steer must not open a new turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_only_steer_is_a_real_message() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(
        vec![gated_answer(release.clone()), text("revised answer")],
        true,
    )
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_text_delta(&mut events).await;

    let image = image_ref(&harness, "only.png").await;
    let id = MessageId::new("image-only-steer");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: String::new(),
            attachments: vec![image],
            message_id: Some(id.clone()),
        })
        .await
        .unwrap();
    release.notify_one();
    settle_event(&mut events, &id).await;
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests.iter().any(|body| body.contains("\"image_url\"")),
        "an image-only steer is delivered, not treated as empty: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let messages = leveler_storage::MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap();
    assert!(
        messages.iter().any(|payload| {
            let message: leveler_model::Message = serde_json::from_str(payload).unwrap();
            message.role == leveler_model::Role::User
                && message
                    .content
                    .iter()
                    .any(|part| matches!(part, leveler_model::ContentPart::Image { .. }))
        }),
        "the transcript keeps the image row: {messages:#?}"
    );
}

/// Esc promotes an accepted, undelivered message into the next turn. The
/// picture is promoted with it: the next turn's first request carries it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_escalated_image_steer_starts_the_next_turn_with_its_picture() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(
        vec![gated_answer(release.clone()), text("promoted answer")],
        true,
    )
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_text_delta(&mut events).await;

    let image = image_ref(&harness, "promoted.png").await;
    let id = MessageId::new("promoted-image");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "[图片 #1] 下一轮按这个做".into(),
            attachments: vec![image.clone()],
            message_id: Some(id.clone()),
        })
        .await
        .unwrap();
    // The row is durable before admission is acknowledged.
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(RuntimeEvent::InputAdmitted { message }) = events.recv().await
                && message.id == id
            {
                return;
            }
        }
    })
    .await
    .expect("the steer is admitted");
    harness
        .client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: harness.session.clone(),
            start_next: true,
        })
        .await
        .unwrap();
    release.notify_one();

    // Two turns: the stopped one and the promoted one driven from its row.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let db = harness.app.open_database().await.unwrap();
        let turns = leveler_storage::TurnRepository::new(&db)
            .list(&harness.session)
            .await
            .unwrap();
        if turns.len() >= 2 && turns.iter().all(|turn| turn.status != "running") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the promoted turn did not start and stop: {turns:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let requests = harness._server.request_bodies().await;
    assert!(
        requests
            .iter()
            .any(|body| body.contains("下一轮按这个做") && body.contains("\"image_url\"")),
        "the promoted message's picture must reach the next turn: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let input = leveler_storage::SessionInputRepository::new(&db)
        .load(&harness.session, id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        input.state,
        leveler_storage::SessionInputState::Consumed,
        "the promoted row is delivered exactly once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_steer_to_a_non_vision_model_is_refused_before_admission() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(
        vec![gated_answer(release.clone()), text("revised answer")],
        false,
    )
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_text_delta(&mut events).await;

    let image = image_ref(&harness, "unsupported.png").await;
    let error = harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "[图片 #1]".into(),
            attachments: vec![image],
            message_id: Some(MessageId::new("refused-image")),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("不支持图片"), "{error}");
    let db = harness.app.open_database().await.unwrap();
    assert!(
        leveler_storage::SessionInputRepository::new(&db)
            .load(&harness.session, "refused-image")
            .await
            .unwrap()
            .is_none(),
        "a refused steer must not leave an admitted row"
    );
    release.notify_one();
    wait_for_terminal(&mut events).await;
}

/// A distinct 1×1 RGBA picture through the same store the runtime reads.
async fn rgba_image_ref(harness: &Harness, name: &str, rgba: [u8; 4]) -> (AttachmentRef, String) {
    let store = leveler_media::MediaStore::new(&harness.media_root);
    let stored = store
        .import_rgba(1, 1, &rgba)
        .expect("the test picture imports");
    let (media_type, data) = store.load_base64(&stored.sha256).unwrap();
    // The runtime records imports; this direct-store test helper is the same
    // product fact, not a bypass of the session ownership boundary.
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionMediaRepository::new(&db)
        .record(&harness.session, &stored.sha256, leveler_core::now())
        .await
        .unwrap();
    (
        AttachmentRef {
            id: AttachmentId::new(format!("att-{name}")),
            kind: AttachmentKind::Image,
            name: name.to_string(),
            mime_type: stored.mime_type.clone(),
            size_bytes: stored.size_bytes,
            sha256: stored.sha256.clone(),
            width: Some(stored.width),
            height: Some(stored.height),
            source_path: None,
            preview_path: Some(stored.path.to_string_lossy().into_owned()),
        },
        format!("data:{media_type};base64,{data}"),
    )
}

/// Two clients appending at the same time are two messages, not one. The
/// runtime admits both under distinct journal identities and the running
/// turn's next request carries both pictures and both texts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_clients_concurrent_image_steers_keep_distinct_identities() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(
        vec![
            gated_answer(release.clone()),
            text("both appends delivered"),
        ],
        true,
    )
    .await;
    let second = harness.client.clone();
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_text_delta(&mut events).await;

    let (left_image, left_uri) = rgba_image_ref(&harness, "left.png", [11, 22, 33, 255]).await;
    let (right_image, right_uri) = rgba_image_ref(&harness, "right.png", [44, 55, 66, 255]).await;
    let left_id = MessageId::new("concurrent-left");
    let right_id = MessageId::new("concurrent-right");
    let (left, right) = tokio::join!(
        harness.client.send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "LEFT append".into(),
            attachments: vec![left_image.clone()],
            message_id: Some(left_id.clone()),
        }),
        second.send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "RIGHT append".into(),
            attachments: vec![right_image.clone()],
            message_id: Some(right_id.clone()),
        })
    );
    left.expect("the first concurrent steer is admitted");
    right.expect("the second concurrent steer is admitted");
    release.notify_one();
    settle_both(&mut events, &left_id, &right_id).await;
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    let delivered = requests
        .iter()
        .find(|body| body.contains("LEFT append") && body.contains("RIGHT append"))
        .expect("both concurrent appends reach one model request");
    assert!(
        delivered.contains(&left_uri) && delivered.contains(&right_uri),
        "both pictures are in the request: {delivered}"
    );
    assert_eq!(
        delivered
            .matches("\"url\":\"data:image/png;base64,")
            .count(),
        2,
        "one picture per message, not a duplicate: {delivered}"
    );
    let db = harness.app.open_database().await.unwrap();
    let inputs = leveler_storage::SessionInputRepository::new(&db);
    let left_row = inputs
        .load(&harness.session, left_id.as_str())
        .await
        .unwrap()
        .expect("left journal row");
    let right_row = inputs
        .load(&harness.session, right_id.as_str())
        .await
        .unwrap()
        .expect("right journal row");
    assert_eq!(left_row.state, leveler_storage::SessionInputState::Consumed);
    assert_eq!(
        right_row.state,
        leveler_storage::SessionInputState::Consumed
    );
    assert_ne!(left_row.id, right_row.id);
    assert!(left_row.attachments.contains(&left_image.sha256));
    assert!(right_row.attachments.contains(&right_image.sha256));
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1, "concurrent appends do not open a new turn");
}

/// A retry with the same message id cannot replace the pictures the journal
/// already accepted. The durable row is the authority: a raced steer that
/// falls through to the next turn must deliver the FIRST admission's picture.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_retry_with_a_different_picture_keeps_the_first_admission() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(
        vec![gated_answer(release.clone()), text("promoted answer")],
        true,
    )
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_text_delta(&mut events).await;

    let (first, first_uri) = rgba_image_ref(&harness, "first.png", [10, 20, 30, 255]).await;
    let (second, second_uri) = rgba_image_ref(&harness, "second.png", [40, 50, 60, 255]).await;
    let id = MessageId::new("steer-retry");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "keep this picture".into(),
            attachments: vec![first.clone()],
            message_id: Some(id.clone()),
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(RuntimeEvent::InputAdmitted { message }) = events.recv().await
                && message.id == id
            {
                return;
            }
        }
    })
    .await
    .expect("the first steer is admitted");

    // Stop without starting the next turn: the admitted row is promoted and
    // stays the only authority for this message id.
    harness
        .client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: harness.session.clone(),
            start_next: false,
        })
        .await
        .unwrap();
    release.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let db = harness.app.open_database().await.unwrap();
        let turns = leveler_storage::TurnRepository::new(&db)
            .list(&harness.session)
            .await
            .unwrap();
        if turns.iter().all(|turn| turn.status != "running") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the stopped turn never settled: {turns:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Drain the stopped turn's terminal before starting the retry, so the
    // wait below observes the retry's own turn rather than this one.
    wait_for_terminal(&mut events).await;

    // The retry is the same client message id; only its attachment differs.
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "keep this picture".into(),
            attachments: vec![second],
            message_id: Some(id.clone()),
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    let delivered = requests
        .iter()
        .find(|body| body.contains("keep this picture"))
        .expect("the promoted message reaches a model request");
    assert!(
        delivered.contains(&first_uri),
        "the journaled first picture is delivered: {delivered}"
    );
    assert!(
        !delivered.contains(&second_uri),
        "a retry cannot swap the picture under an accepted id: {delivered}"
    );
}

/// Idle submission: a pure picture is a message, and several pictures keep
/// the order the person staged them in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idle_submit_keeps_several_pictures_in_order() {
    let harness = harness(vec![text("ok"), text("ok again")], true).await;
    let mut events = harness.client.subscribe();
    let (red, red_uri) = rgba_image_ref(&harness, "red.png", [255, 0, 0, 255]).await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "compare these".into(),
            attachments: vec![red],
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    let (blue, blue_uri) = rgba_image_ref(&harness, "blue.png", [0, 0, 255, 255]).await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: String::new(),
            attachments: vec![blue.clone()],
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests.iter().any(|body| body.contains(&red_uri)),
        "the first picture reaches the provider: {requests:#?}"
    );
    assert!(
        requests.iter().any(|body| body.contains(&blue_uri)),
        "an image-only message reaches the provider as user content: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let messages = leveler_storage::MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap();
    let image_rows: Vec<leveler_model::Message> = messages
        .iter()
        .filter_map(|payload| serde_json::from_str::<leveler_model::Message>(payload).ok())
        .filter(|message| {
            message
                .content
                .iter()
                .any(|part| matches!(part, leveler_model::ContentPart::Image { .. }))
        })
        .collect();
    assert_eq!(image_rows.len(), 2, "one transcript row per message");
}

/// Two pictures in ONE message keep their staged order in the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_pictures_in_one_message_keep_their_order() {
    let harness = harness(vec![text("ok")], true).await;
    let mut events = harness.client.subscribe();
    let (first, first_uri) = rgba_image_ref(&harness, "first.png", [10, 20, 30, 255]).await;
    let (second, second_uri) = rgba_image_ref(&harness, "second.png", [40, 50, 60, 255]).await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "in this order".into(),
            attachments: vec![first, second],
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    let requests = harness._server.request_bodies().await;
    let body = requests
        .iter()
        .find(|body| body.contains("in this order"))
        .expect("the request is recorded");
    let first_at = body.find(&first_uri).expect("first picture");
    let second_at = body.find(&second_uri).expect("second picture");
    assert!(first_at < second_at, "the staged order is the sent order");
}

fn goal_complete() -> MockResponse {
    tool_call(
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "layout applied"}),
    )
}

/// A goal may OPEN with a picture. The command keeps the goal axis and runs
/// the same session-owned goal profile; it must not degrade into a chat turn
/// that merely starts with the word `/goal`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_goal_can_open_with_a_picture() {
    let harness = harness(vec![goal_complete(), text("done")], true).await;
    let mut events = harness.client.subscribe();
    let image = image_ref(&harness, "goal.png").await;
    harness
        .client
        .send(ClientCommand::RunGoal {
            session_id: harness.session.clone(),
            content: "按这张图修正布局".into(),
            attachments: vec![image],
            require_new_turn: false,
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests.iter().any(|body| {
            body.contains("按这张图修正布局") && body.contains("\"image_url\"")
        }),
        "the goal's opening request carries its picture: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    // A completed Goal returns the session to Chat by design. The evidence
    // that this ran as a goal is the durable goal row: a Chat turn cannot
    // accept update_goal at all.
    let stores = leveler_storage::EngineStores::from_database(&db);
    let task = stores
        .tasks
        .task_for_session(&harness.session)
        .await
        .unwrap()
        .expect("the goal session owns a task");
    let goals = stores.goals.for_task(&task).await.unwrap();
    assert_eq!(goals.len(), 1, "one goal, not a chat turn plus a goal");
    assert!(goals[0].objective.contains("按这张图修正布局"));
}

/// The same request written as a `/goal` message keeps every attachment
/// instead of being parsed as ordinary text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_goal_slash_message_with_a_picture_keeps_the_goal_route() {
    let harness = harness(vec![goal_complete(), text("done")], true).await;
    let mut events = harness.client.subscribe();
    let image = image_ref(&harness, "slash-goal.png").await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "/goal 按图实现登录页".into(),
            attachments: vec![image],
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests.iter().any(|body| {
            body.contains("按图实现登录页") && body.contains("\"image_url\"")
        }),
        "the goal message's picture reaches the provider: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let stores = leveler_storage::EngineStores::from_database(&db);
    let task = stores
        .tasks
        .task_for_session(&harness.session)
        .await
        .unwrap()
        .expect("the slash goal owns a task");
    let goals = stores.goals.for_task(&task).await.unwrap();
    assert_eq!(goals.len(), 1);
    assert!(goals[0].objective.contains("按图实现登录页"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_answer_reaches_the_model_with_its_clarification() {
    let harness = harness(
        vec![
            tool_call(
                "request_user_input",
                serde_json::json!({"question": "which layout should I use?"}),
            ),
            text("done"),
        ],
        true,
    )
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "build the screen".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let request_id = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let RuntimeEvent::ClarificationRequested { request } = events.recv().await.unwrap() {
                return request.id;
            }
        }
    })
    .await
    .expect("the agent asks its question");

    let image = image_ref(&harness, "answer.png").await;
    harness
        .client
        .send(ClientCommand::AnswerClarification {
            request_id,
            answer: "use this one".into(),
            attachments: vec![image.clone()],
            session_id: Some(harness.session.clone()),
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests.iter().any(|body| {
            body.contains("use this one")
                && body.contains("\"role\":\"tool\"")
                && body.contains("\"image_url\"")
        }),
        "the answer's picture must reach the provider with the answer: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let messages = leveler_storage::MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap();
    assert!(
        messages.iter().any(|payload| {
            let message: leveler_model::Message = serde_json::from_str(payload).unwrap();
            message.role == leveler_model::Role::Tool
                && message.content.iter().any(|part| {
                    matches!(
                        part,
                        leveler_model::ContentPart::ToolResult { result }
                            if result.content.contains("use this one")
                    )
                })
                && message
                    .content
                    .iter()
                    .any(|part| matches!(part, leveler_model::ContentPart::Image { .. }))
        }),
        "the answer and its picture are one durable row: {messages:#?}"
    );
}
