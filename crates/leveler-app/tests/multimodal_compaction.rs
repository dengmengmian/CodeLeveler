//! Pictures must survive compaction the way text does: the task's own picture
//! stays visible, elided picture messages keep a traceable identity, and a
//! summarization pass does not pay to re-send every historical image.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    AttachmentId, AttachmentKind, AttachmentRef, ClientCommand, InteractiveRuntimeClient,
    RuntimeEvent,
};
use leveler_execution::PermissionProfile;
use leveler_model::{ContentPart, Message, ModelRef, Role};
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

const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn sse_text(content: &str) -> MockResponse {
    MockResponse::Sse {
        body: format!(
            "data: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({
                "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
            })
        ),
    }
}

fn summary_response(summary: &str) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "id": "compact",
            "choices": [{
                "message": {"role": "assistant", "content": summary},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 100, "completion_tokens": 20}
        })
        .to_string(),
    }
}

fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    MockResponse::Sse {
        body: format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": id,
                "function": {"name": name, "arguments": arguments.to_string()}
            }]}}]}),
            serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
        ),
    }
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
    let server = MockServer::start(vec![sse_text("answer")]).await;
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
        server,
        app,
        client,
        session,
        media_root,
    }
}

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

fn stored_uri(harness: &Harness, sha256: &str) -> String {
    let store = leveler_media::MediaStore::new(&harness.media_root);
    let (media_type, data) = store.load_base64(sha256).unwrap();
    format!("data:{media_type};base64,{data}")
}

/// A distinct picture (the 1×1 PNG constant above is one fixed image).
async fn distinct_image_ref(
    harness: &Harness,
    name: &str,
    rgba: [u8; 4],
) -> (AttachmentRef, String) {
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

async fn wait_terminal(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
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

async fn wait_compacted(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut compacted = false;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::ContextCompacted { .. })) => compacted = true,
            // The compact command releases its admission before the terminal
            // event; a submit sent on ContextCompacted alone races that
            // release and is reported as "busy".
            Ok(Ok(
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCancelled,
            )) if compacted => return,
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) if compacted => {
                panic!("compaction failed after commit: {error}")
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("compaction never completed: {other:?}"),
        }
    }
}

fn request_with_image(body: &str, text: &str) -> bool {
    body.contains(text) && body.contains("\"image_url\"")
}

/// `/compact` is a fold, not a wipe. The task's opening message — including a
/// picture that is still the visual authority — survives, and the elided
/// middle keeps the user's own words plus a picture identity. The summary call
/// itself is text-only: it must not re-upload the same bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_compaction_keeps_the_task_picture_and_a_text_only_briefing() {
    let harness = harness().await;
    let mut events = harness.client.subscribe();
    let image = image_ref(&harness, "reference.png").await;
    let image_uri = stored_uri(&harness, &image.sha256);
    let (middle_image, middle_uri) =
        distinct_image_ref(&harness, "middle.png", [10, 20, 30, 255]).await;
    let middle_sha = middle_image.sha256.clone();

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "look at this reference".into(),
            attachments: vec![image],
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "second instruction".into(),
            attachments: vec![middle_image],
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    // The next auxiliary call is the compaction summary; no queued main-turn
    // response may be mistaken for it.
    harness.server.clear().await;
    harness
        .server
        .push(summary_response("the task was to inspect the reference"))
        .await;
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut events).await;

    let db = harness.app.open_database().await.unwrap();
    let payloads = leveler_storage::MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap();
    let messages: Vec<Message> = payloads
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    assert!(
        messages.iter().any(|message| {
            message.role == Role::User
                && message.text_content().contains("look at this reference")
                && message
                    .content
                    .iter()
                    .any(|part| matches!(part, ContentPart::Image { .. }))
        }),
        "the task anchor and its picture must survive /compact: {messages:#?}"
    );
    assert!(
        messages.iter().any(|message| {
            message
                .text_content()
                .starts_with(leveler_context::compaction::CARRIED_USER_MESSAGES_MARKER)
                && message.text_content().contains("second instruction")
                && message.text_content().contains("picture 1")
        }),
        "the elided user message and its picture identity must be traceable: {messages:#?}"
    );

    let bodies = harness.server.request_bodies().await;
    let summary_body = bodies
        .iter()
        .find(|body| body.contains("Summarize the conversation so far"))
        .expect("the compaction summary request is recorded");
    assert!(
        !summary_body.contains(&image_uri) && !summary_body.contains(&middle_uri),
        "the briefing must not re-upload historical pictures: {summary_body}"
    );

    harness.server.clear().await;
    harness.server.push(sse_text("after compact")).await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "which reference did I show you?".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    let bodies = harness.server.request_bodies().await;
    let after = bodies
        .iter()
        .find(|body| body.contains("which reference did I show you?"))
        .expect("the follow-up request is recorded");
    assert!(
        request_with_image(after, "look at this reference"),
        "the retained task picture is still visible after /compact: {after}"
    );
    assert!(
        after.contains(&image_uri),
        "the retained picture's real bytes are sent, not a summary claim: {after}"
    );
    assert!(
        !after.contains(&middle_uri),
        "an elided picture must not be replayed as if it were still visible: {after}"
    );
    assert!(
        after.contains("second instruction") && after.contains("picture 1"),
        "the elided picture's message identity stays traceable: {after}"
    );

    // The elided middle picture's bytes are no longer in the transcript after
    // the destructive /compact. The carry ref (and the durable attachment
    // index) must still let the model reopen it on demand.
    assert!(
        !payloads.iter().any(|payload| payload.contains(&middle_uri)),
        "the manual fold removed the middle picture's message row: this turn \
         proves reference recovery, not a retained row"
    );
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
            serde_json::json!({"ref": middle_sha}),
        ))
        .await;
    harness.server.push(sse_text("reopened")).await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "reopen the second picture".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    let bodies = harness.server.request_bodies().await;
    let recovered = bodies
        .iter()
        .find(|body| body.contains("已重新读取本会话的图片"))
        .expect("the view_image result reached a provider request");
    assert!(
        recovered.contains(&middle_uri),
        "the elided picture's original bytes reached the model again: {recovered}"
    );
}

async fn compaction_ledgers(
    app: &Arc<Application>,
    session: &leveler_core::SessionId,
) -> Vec<leveler_model::CompactionLedger> {
    let db = app.open_database().await.unwrap();
    leveler_storage::EventRepository::new(&db)
        .load(session)
        .await
        .unwrap()
        .into_iter()
        .filter_map(
            |row| match leveler_engine::EngineEvent::from_payload(&row.payload) {
                Ok(leveler_engine::EngineEvent::ContextCompaction { ledger }) => Some(ledger),
                _ => None,
            },
        )
        .collect()
}

async fn wait_manual_ledger(
    app: &Arc<Application>,
    session: &leveler_core::SessionId,
    detail: &str,
) -> leveler_model::CompactionLedger {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(ledger) = compaction_ledgers(app, session)
            .await
            .into_iter()
            .find(|ledger| ledger.detail.as_deref() == Some(detail))
        {
            return ledger;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "manual compaction ledger with detail {detail} was never persisted: {:?}",
            compaction_ledgers(app, session)
                .await
                .iter()
                .map(|ledger| ledger.detail.clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A manual `/compact` that has nothing to fold still leaves a durable ledger
/// fact: attempts, skips and failures are part of the same accounting as the
/// committed folds (never an invisible early return).
#[tokio::test]
async fn manual_compact_short_history_persists_a_skipped_ledger_fact() {
    let harness = harness().await;
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    let ledger = wait_manual_ledger(&harness.app, &harness.session, "history_too_short").await;
    assert_eq!(ledger.trigger, leveler_model::CompactionTrigger::Manual);
    assert_eq!(ledger.outcome, leveler_model::CompactionOutcome::Skipped);
    assert_eq!(
        ledger.estimate_scope,
        leveler_model::CompactionEstimateScope::MessageTranscript
    );
    assert_eq!(ledger.provider.as_deref(), Some("mock"));
    assert_eq!(ledger.model.as_deref(), Some("m"));
    assert!(
        ledger.config_generation.is_some(),
        "the resolved configuration generation is recorded: {ledger:?}"
    );
    assert!(ledger.messages_before.is_some());
}

/// A manual `/compact` whose summary is rejected is a Failed ledger row with
/// the request id and measured usage preserved — not an unrecorded error.
#[tokio::test]
async fn manual_compact_summary_failure_persists_a_failed_ledger_fact() {
    let harness = harness().await;
    let db = harness.app.open_database().await.unwrap();
    let history: Vec<String> = [
        Message::text(Role::User, "first request"),
        Message::text(Role::Assistant, "first reply"),
        Message::text(Role::User, "second request"),
        Message::text(Role::Assistant, "second reply"),
    ]
    .iter()
    .map(|message| serde_json::to_string(message).unwrap())
    .collect();
    leveler_storage::MessageRepository::new(&db)
        .append(&harness.session, &history, leveler_core::now())
        .await
        .unwrap();
    harness.server.clear().await;
    harness
        .server
        .push(MockResponse::SilentThenJson {
            silent_ms: 0,
            body: serde_json::json!({
                "id": "compact-length",
                "choices": [{
                    "message": {"role": "assistant", "content": "partial summary"},
                    "finish_reason": "length"
                }],
                "usage": {"prompt_tokens": 100, "completion_tokens": 20}
            })
            .to_string(),
        })
        .await;
    let mut events = harness.client.subscribe_session(&harness.session);
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;
    let ledger = wait_manual_ledger(&harness.app, &harness.session, "summary_rejected").await;
    assert_eq!(ledger.trigger, leveler_model::CompactionTrigger::Manual);
    assert_eq!(ledger.outcome, leveler_model::CompactionOutcome::Failed);
    assert!(ledger.compaction_request_id.is_some());
    assert_eq!(ledger.compaction_input_tokens, Some(100));
    assert_eq!(ledger.compaction_output_tokens, Some(20));
    assert!(ledger.soft_threshold_tokens > 0);
    assert!(ledger.hard_capacity_tokens.is_some());
}
