#![cfg(unix)]
//! Real-process crash injection at the promotion boundaries.
//!
//! Each case runs the production runtime in a child process of this test
//! binary, with a real SQLite store and a scripted provider. One closed-set
//! failpoint (debug builds only) writes a marker and SIGKILLs the child while
//! it is inside the promotion, claim or seed-consume path. The parent proves
//! the cut from the marker and the signal, then reopens the same database and
//! runs the documented recovery. The assertions are about durable facts:
//! exactly one journal row, exactly one transcript row for that identity, and
//! at most one turn opened from the carried input.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use leveler_agent::CollaborationMode;
use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, MessageId, RuntimeEvent, SteerAction, UiInputState,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{
    Database, MessageRepository, SessionInputRepository, SessionInputState, SessionMediaRepository,
    TurnRepository,
};
use leveler_test_support::{MockResponse, MockServer};

use std::os::unix::process::ExitStatusExt;

const PROMOTE_ID: &str = "promote-me";
const CARRY: &str = "carry this into the next turn";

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

fn tool_call(name: &str, arguments: serde_json::Value) -> MockResponse {
    let (name, arguments) = leveler_test_support::normalize_tool_call(name, arguments);
    let name = name.as_str();
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": "call-tool",
            "function": {"name": name, "arguments": arguments.to_string()}
        }]}}]})
        .to_string(),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
    ])
}

fn text(content: &str) -> MockResponse {
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]})
            .to_string(),
    ])
}

fn write_configs(root: &Path, base_url: &str) {
    fs::create_dir_all(root.join("configs/providers")).unwrap();
    fs::create_dir_all(root.join("configs/models")).unwrap();
    fs::write(
        root.join("configs/providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    fs::write(
        root.join("configs/models/m.yaml"),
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
}

/// The attachment recovery scenario needs a model that can read the picture it
/// is asked to submit; every other scenario in this file stays text-only.
fn write_configs_vision(root: &Path, base_url: &str) {
    write_configs(root, base_url);
    fs::write(
        root.join("configs/models/m.yaml"),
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
}

/// A 1×1 transparent PNG, the same fixture the multimodal app tests use.
const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn app_for(root: &Path) -> Arc<Application> {
    let layout = Layout::from_parts(root.to_path_buf(), root.join("configs"), root.join("state"));
    Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(CollaborationMode::Chat),
    )
}

fn write_session_id(root: &Path, session: &leveler_core::SessionId) {
    fs::write(root.join("session-id"), session.as_str()).unwrap();
}

fn read_session_id(root: &Path) -> leveler_core::SessionId {
    let raw = fs::read_to_string(root.join("session-id")).unwrap();
    leveler_core::SessionId::new(raw.trim())
}

async fn wait_for_tool_start(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>, tool: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::ToolCallStarted { name, .. })) if name == tool => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no {tool} start: {other:?}"),
        }
    }
}

async fn wait_for_admission(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    seek: &MessageId,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::InputAdmitted { message })) if &message.id == seek => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no admission for {seek:?}: {other:?}"),
        }
    }
}

async fn wait_for_settlement(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    seek: &MessageId,
    want: UiInputState,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::InputSettled {
                message_id, state, ..
            })) if &message_id == seek => {
                assert_eq!(state, want);
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no {want:?} settlement for {seek:?}: {other:?}"),
        }
    }
}

fn is_turn_terminal(event: &RuntimeEvent) -> bool {
    matches!(
        event,
        RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnCompletedWithWarnings { .. }
            | RuntimeEvent::TurnAnswered
            | RuntimeEvent::TurnPaused { .. }
            | RuntimeEvent::TurnTruncated { .. }
            | RuntimeEvent::TurnIncomplete { .. }
            | RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::TurnCancelled
    )
}

async fn wait_for_crash_ack(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::CrashWindowAcknowledged { .. })) => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no crash-window acknowledgement: {other:?}"),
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
        if is_turn_terminal(&event) {
            return;
        }
    }
}

// ── child entry point ───────────────────────────────────────────────────────

async fn child_normal(root: &Path) {
    let _server = MockServer::start(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
        text("the carried input reached the model"),
    ])
    .await;
    write_configs_vision(root, &_server.base_url());
    let app = app_for(root);
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "promotion crash").await.unwrap();
    write_session_id(root, &session);
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    let mut events = client.subscribe();
    // The carried input is a real user message: text plus a picture. Every
    // promotion cut must preserve both halves of that identity.
    client
        .send(ClientCommand::AddAttachmentData {
            session_id: session.clone(),
            name: "carried.png".into(),
            data_base64: PNG_1X1.into(),
        })
        .await
        .unwrap();
    let carried_picture = wait_for_attachment(&mut events).await;
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;
    let id = MessageId::new(PROMOTE_ID);
    let mut admission = client.subscribe();
    client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: session.clone(),
            content: CARRY.into(),
            message_id: Some(id.clone()),

            attachments: vec![carried_picture.clone()],
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;
    client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: session.clone(),
            start_next: true,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    panic!("the promotion failpoint did not fire");
}

async fn child_claim(root: &Path) {
    let _server = MockServer::start(vec![text("claimed input reached the model")]).await;
    write_configs_vision(root, &_server.base_url());
    let app = app_for(root);
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "claim crash").await.unwrap();
    write_session_id(root, &session);
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    let mut events = client.subscribe();
    client
        .send(ClientCommand::AddAttachmentData {
            session_id: session.clone(),
            name: "carried.png".into(),
            data_base64: PNG_1X1.into(),
        })
        .await
        .unwrap();
    let carried_picture = wait_for_attachment(&mut events).await;
    let attachments = serde_json::to_string(&vec![carried_picture]).unwrap();
    let db = app.open_database().await.unwrap();
    SessionInputRepository::new(&db)
        .admit_with_attachments(
            PROMOTE_ID,
            &session,
            None,
            CARRY,
            &attachments,
            leveler_core::now(),
        )
        .await
        .unwrap();
    SessionInputRepository::new(&db)
        .promote_scoped(&session, &[PROMOTE_ID])
        .await
        .unwrap();
    drop(db);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "start a turn that claims the carried input".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    panic!("the claim failpoint did not fire");
}

/// Import one picture and die after ownership is durable, before the client
/// can be told the import succeeded.
async fn child_attachment_import(root: &Path) {
    let _server = MockServer::start(vec![text("unused")]).await;
    write_configs_vision(root, &_server.base_url());
    let app = app_for(root);
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session(&model, "attachment ack crash")
        .await
        .unwrap();
    write_session_id(root, &session);
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    let _events = client.subscribe();
    client
        .send(ClientCommand::AddAttachmentData {
            session_id: session,
            name: "reference.png".into(),
            data_base64: PNG_1X1.into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    panic!("the attachment acknowledgement failpoint did not fire");
}

/// Inert in a normal run; the parent invokes it with `--exact` and a scenario.
#[test]
fn promotion_crash_child() {
    let Ok(scenario) = std::env::var("CL_PROMOTION_SCENARIO") else {
        return;
    };
    let root: PathBuf = std::env::var("CL_PROMOTION_ROOT").unwrap().into();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async move {
        match scenario.as_str() {
            "during_promotion_claim" => child_claim(&root).await,
            "after_attachment_ownership_recorded" => child_attachment_import(&root).await,
            _ => child_normal(&root).await,
        }
    });
}

// ── parent side ─────────────────────────────────────────────────────────────

struct Crashed {
    _root: tempfile::TempDir,
    root: PathBuf,
    session: leveler_core::SessionId,
    marker: PathBuf,
}

async fn spawn_child(point: &str) -> Crashed {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_path_buf();
    fs::create_dir_all(path.join("state")).unwrap();
    let marker = path.join("crash-marker");
    let log = path.join("child.log");
    let out = fs::File::create(&log).unwrap();
    let err = out.try_clone().unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .args(["--exact", "promotion_crash_child", "--nocapture"])
        .env("CL_PROMOTION_SCENARIO", point)
        .env("CL_PROMOTION_ROOT", &path)
        .env("LEVELER_HOME", path.join("home"))
        .env("LEVELER_TEST_CRASH_POINT", point)
        .env("LEVELER_TEST_CRASH_MARKER", &marker)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{point} never cut the child; log:\n{}",
                fs::read_to_string(&log).unwrap_or_default()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        marker.is_file(),
        "{point} did not reach its failpoint; log:\n{}",
        fs::read_to_string(&log).unwrap_or_default()
    );
    let text = fs::read_to_string(&marker).unwrap();
    assert!(
        text.contains(point),
        "the marker must name the exact cut: {text:?}"
    );
    assert_eq!(
        status.signal(),
        Some(9),
        "{point} must die by SIGKILL, not a normal exit: {status:?}"
    );
    let session = read_session_id(&path);
    Crashed {
        _root: root,
        root: path,
        session,
        marker,
    }
}

async fn transcript_rows(
    db: &Database,
    session: &leveler_core::SessionId,
) -> Vec<(String, Option<String>)> {
    MessageRepository::new(db)
        .load_with_input_ids(session)
        .await
        .unwrap()
}

fn rows_for(rows: &[(String, Option<String>)]) -> Vec<&(String, Option<String>)> {
    rows.iter()
        .filter(|(_, id)| id.as_deref() == Some(PROMOTE_ID))
        .collect()
}

async fn assert_durable_before_recovery(
    crashed: &Crashed,
    expected: SessionInputState,
    expected_rows: usize,
) {
    let db = Database::connect(&crashed.root.join("state/sessions.db"))
        .await
        .unwrap();
    let row = SessionInputRepository::new(&db)
        .load(&crashed.session, PROMOTE_ID)
        .await
        .unwrap()
        .expect("the accepted input keeps its journal row");
    assert_eq!(row.state, expected, "before recovery: {row:?}");
    let rows = transcript_rows(&db, &crashed.session).await;
    assert_eq!(
        rows_for(&rows).len(),
        expected_rows,
        "the crash cut must leave the expected transcript state: {rows:?}"
    );
    assert!(
        rows_for(&rows)
            .iter()
            .all(|(_, id)| id.as_deref() == Some(PROMOTE_ID)),
        "a transcript row for this input must carry its identity: {rows:?}"
    );
}

async fn recover_and_assert(crashed: Crashed, mode: Recovery) {
    let session = crashed.session.clone();
    let server = MockServer::start(vec![
        text("recovered answer"),
        text("a second answer must not be requested"),
    ])
    .await;
    write_configs_vision(&crashed.root, &server.base_url());
    let app = app_for(&crashed.root);
    let db = app.open_database().await.unwrap();
    app.reap_zombie_turns(&db, Some(&session))
        .await
        .expect("the dead boot's running turns are reaped");
    let model = ModelRef::new("mock", "m");
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    let mut events = client.subscribe();
    // The child died inside a tool call. The runtime deliberately refuses to
    // resume the same workspace until the person acknowledges that window;
    // this is the documented client action, not a test shortcut.
    client
        .send(ClientCommand::AcknowledgeCrashWindow {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    wait_for_crash_ack(&mut events).await;
    match mode {
        Recovery::ResumePromoted => {
            client
                .send(ClientCommand::ManageSteer {
                    session_id: session.clone(),
                    action: SteerAction::ResumePromoted,
                })
                .await
                .unwrap();
            wait_for_settlement(
                &mut events,
                &MessageId::new(PROMOTE_ID),
                UiInputState::Delivered,
            )
            .await;
            wait_for_terminal(&mut events).await;
        }
        Recovery::NormalSubmit => {
            client
                .send(ClientCommand::SubmitMessage {
                    session_id: session.clone(),
                    content: "continue after the crash".into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
            wait_for_terminal(&mut events).await;
        }
    }

    let db = app.open_database().await.unwrap();
    let row = SessionInputRepository::new(&db)
        .load(&session, PROMOTE_ID)
        .await
        .unwrap()
        .expect("the input survives recovery");
    assert_eq!(
        row.state,
        SessionInputState::Consumed,
        "the carried input must be delivered exactly once: {row:?}"
    );
    assert!(
        row.ordinal.is_some(),
        "delivery writes its ordinal: {row:?}"
    );
    // The carried picture is not merely a journal field: the recovered turn
    // sends it to the model once, in the same message as the carried text.
    let bodies = server.request_bodies().await;
    assert!(
        bodies.iter().any(|body| {
            body.contains(CARRY) && body.matches("data:image/png;base64,").count() == 1
        }),
        "the carried picture must reach the model exactly once: {bodies:#?}"
    );
    let rows = transcript_rows(&db, &session).await;
    assert_eq!(
        rows_for(&rows).len(),
        1,
        "one input identity, one transcript row: {rows:?}"
    );
    let turns = TurnRepository::new(&db).list(&session).await.unwrap();
    let carried = turns
        .iter()
        .filter(|turn| {
            turn.payload
                .as_deref()
                .is_some_and(|payload| payload.contains(CARRY))
        })
        .count();
    assert_eq!(
        carried, 1,
        "the carried input opens at most one turn: {turns:?}"
    );
    assert!(
        !turns.iter().any(|turn| turn.status == "running"),
        "recovery must not leave a phantom running turn: {turns:?}"
    );
    drop(crashed.marker);
}

enum Recovery {
    ResumePromoted,
    NormalSubmit,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_before_the_promotion_transaction_keeps_the_input_pending() {
    let crashed = spawn_child("before_promotion_transaction").await;
    assert_durable_before_recovery(&crashed, SessionInputState::Pending, 0).await;
    recover_and_assert(crashed, Recovery::ResumePromoted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_during_the_promotion_transaction_rolls_back_to_pending() {
    let crashed = spawn_child("during_promotion_transaction").await;
    assert_durable_before_recovery(&crashed, SessionInputState::Pending, 0).await;
    recover_and_assert(crashed, Recovery::ResumePromoted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_after_the_promotion_commit_keeps_one_promoted_row() {
    let crashed = spawn_child("after_promotion_committed").await;
    assert_durable_before_recovery(&crashed, SessionInputState::Promoted, 0).await;
    recover_and_assert(crashed, Recovery::ResumePromoted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_inside_the_claim_transaction_reclaims_the_same_row() {
    let crashed = spawn_child("during_promotion_claim").await;
    assert_durable_before_recovery(&crashed, SessionInputState::Promoted, 0).await;
    recover_and_assert(crashed, Recovery::ResumePromoted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_before_the_promoted_turn_starts_keeps_one_promoted_row() {
    let crashed = spawn_child("before_promoted_turn_start").await;
    assert_durable_before_recovery(&crashed, SessionInputState::Promoted, 0).await;
    recover_and_assert(crashed, Recovery::ResumePromoted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_after_the_seed_is_consumed_never_delivers_it_twice() {
    let crashed = spawn_child("after_seed_input_consumed").await;
    assert_durable_before_recovery(&crashed, SessionInputState::Consumed, 1).await;
    recover_and_assert(crashed, Recovery::NormalSubmit).await;
}

async fn wait_for_attachment(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
) -> leveler_client_protocol::AttachmentRef {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AttachmentAdded { attachment, .. })) => return attachment,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no attachment acknowledgement: {other:?}"),
        }
    }
}

/// ACK01/ACK05: the bytes were stored and their session ownership committed,
/// then the client lost the acknowledgement. The picture must still be
/// recoverable by the same session, re-importing it must keep one object, and
/// the submit that follows must reach the model with the picture exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_import_interrupted_before_its_ack_stays_owned_and_is_delivered_once() {
    let crashed = spawn_child("after_attachment_ownership_recorded").await;
    let session = crashed.session.clone();
    {
        let db = Database::connect(&crashed.root.join("state/sessions.db"))
            .await
            .unwrap();
        let hashes = SessionMediaRepository::new(&db)
            .hashes(&session)
            .await
            .unwrap();
        assert_eq!(
            hashes.len(),
            1,
            "the ownership row is durable before the ack"
        );
        let rows = transcript_rows(&db, &session).await;
        assert!(
            rows.is_empty(),
            "no message was submitted before the cut: {rows:?}"
        );
        // The object itself is intact and readable: the import did not depend
        // on the acknowledgement having been delivered.
        let (_, bytes) = leveler_media::MediaStore::new(crashed.root.join("state/media"))
            .load_bytes(&hashes[0])
            .expect("the stored object survives the crash");
        assert!(!bytes.is_empty());
    }

    let server = MockServer::start(vec![text("the picture arrived")]).await;
    write_configs_vision(&crashed.root, &server.base_url());
    let app = app_for(&crashed.root);
    let db = app.open_database().await.unwrap();
    app.reap_zombie_turns(&db, Some(&session))
        .await
        .expect("the dead boot's work is reaped");
    let model = ModelRef::new("mock", "m");
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    let mut events = client.subscribe();
    // The client retries the import it never saw acknowledged. The store is
    // content-addressed, so this must yield the same object and one owner row.
    client
        .send(ClientCommand::AddAttachmentData {
            session_id: session.clone(),
            name: "reference.png".into(),
            data_base64: PNG_1X1.into(),
        })
        .await
        .unwrap();
    let attachment = wait_for_attachment(&mut events).await;
    {
        let hashes = SessionMediaRepository::new(&db)
            .hashes(&session)
            .await
            .unwrap();
        assert_eq!(
            hashes,
            vec![attachment.sha256.clone()],
            "a retry must not create a second object"
        );
    }
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "use this picture".into(),
            attachments: vec![attachment.clone()],
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1, "one message, one model request");
    assert!(
        bodies[0].contains("\"image_url\"") && bodies[0].contains("use this picture"),
        "the retried import reaches the model as the same message: {}",
        bodies[0]
    );
    assert_eq!(
        bodies[0].matches("data:image/png;base64,").count(),
        1,
        "the picture is delivered once, not once per retry"
    );
    let db = app.open_database().await.unwrap();
    let rows = transcript_rows(&db, &session).await;
    assert_eq!(rows.len(), 2, "one user row and one answer: {rows:?}");
    assert!(
        rows.iter()
            .any(|(payload, _)| payload.contains("use this picture")),
        "the submitted text is durable: {rows:?}"
    );
    drop(crashed.marker);
}
