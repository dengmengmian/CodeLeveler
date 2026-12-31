//! M5: command delivery goes through the idempotency/versioning envelope.
//!
//! `InProcessRuntimeClient::deliver` must dedup at-least-once delivery by
//! `command_id` (a duplicate never re-dispatches its action) and reject a
//! command issued against a stale `expected_version` (optimistic concurrency).

#[path = "support/observed_command.rs"]
mod observed_command;
use observed_command::ObservedSettings;

use std::sync::Arc;

use leveler_app::runtime_boot::RuntimeBootLease;
use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    AttachmentId, AttachmentKind, AttachmentRef, ClientCommand, ClientError, CommandEnvelope,
    InteractiveRuntimeClient, PermissionProfile as WirePermissionProfile, RuntimeEvent,
};
use leveler_core::{CommandId, SessionId};
use leveler_execution::PermissionProfile;
use leveler_local_transport::{CreateSessionRequest, LocalRuntimeService};
#[cfg(unix)]
use leveler_local_transport::{LocalSocketRuntimeClient, LocalSocketServer};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{SessionRepository, TaskStore, TurnRepository};
#[cfg(unix)]
use tokio_util::sync::CancellationToken;

/// Point `LEVELER_HOME` at an empty dir so `GlobalConfig::load()` yields the
/// default. Tests must not depend on the developer's `~/.leveler/config.toml`.
fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn write_config(root: &std::path::Path, base_url: &str) {
    isolate_global_config();
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    // The tests that use an unreachable `base_url` need the model call to
    // FAIL, not to spend the production retry schedule doing it. Windows takes
    // about two seconds to refuse a connection to a closed local port where
    // Unix takes none, so four attempts plus backoff is the difference between
    // a turn settling in a second and a turn outliving the test's patience.
    std::fs::write(
        root.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n\
             timeouts:\n  connect_seconds: 5\n  request_seconds: 30\n  \
             idle_stream_seconds: 30\nretry:\n  max_attempts: 1\n  \
             initial_backoff_ms: 10\n  max_backoff_ms: 10\n"
        ),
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

async fn build_client() -> (
    tempfile::TempDir,
    Arc<Application>,
    Arc<InProcessRuntimeClient>,
    SessionId,
) {
    let tmp = tempfile::tempdir().unwrap();
    // An unreachable base_url is fine: these tests observe the synchronous
    // dispatch effect (a UserMessageAdded event), not the background turn.
    write_config(tmp.path(), "http://127.0.0.1:9");
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session_id = app.create_session(&model, "goal").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    (tmp, app, client, session_id)
}

#[test]
fn duplicate_command_id_dispatches_once() {
    leveler_test_support::bounded_test(
        "duplicate_command_id_dispatches_once",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        duplicate_command_id_dispatches_once_body,
    );
}

async fn duplicate_command_id_dispatches_once_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let mut rx = client.subscribe();
    let envelope = CommandEnvelope {
        command_id: CommandId::new("cmd-dup"),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: "2026-07-12T00:00:00Z".to_string(),
        command: ClientCommand::SubmitMessage {
            session_id: session_id.clone(),
            content: "hi".to_string(),
            attachments: vec![],
        },
    };
    client.deliver(envelope.clone()).await.unwrap();
    client.deliver(envelope).await.unwrap(); // same command_id, at-least-once retry

    let mut user_messages = 0;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, RuntimeEvent::UserMessageAdded { .. }) {
            user_messages += 1;
        }
    }
    assert_eq!(
        user_messages, 1,
        "a duplicate command_id must not dispatch the action twice"
    );
    settle_background_turns(&app, &client, &[&session_id]).await;
}

/// D15: asking to open a session that no longer exists is an answer, not a
/// silent success. The client must be able to tell the user why nothing
/// happened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_missing_session_reports_an_error() {
    let (_tmp, _app, client, session_id) = build_client().await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::OpenSessionFor {
            requester_session_id: session_id.clone(),
            session_id: SessionId::new("missing-session"),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await {
            Ok(Ok(RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Error,
                message,
            })) if message.contains("不存在") => break,
            Ok(Ok(_)) | Err(_) if tokio::time::Instant::now() < deadline => continue,
            other => panic!("no missing-session error notification: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_title_changes_from_one_snapshot_have_only_one_winner() {
    let (_tmp, app, client, session) = build_client().await;
    let version = client
        .snapshot(&session)
        .await
        .unwrap()
        .last_sequence
        .unwrap_or(0);
    let rename = |id: &str, name: &str| CommandEnvelope {
        command_id: CommandId::new(id),
        session_id: session.clone(),
        expected_version: Some(version),
        issued_at: leveler_core::now().to_rfc3339(),
        command: ClientCommand::RenameSession {
            session_id: session.clone(),
            name: name.into(),
        },
    };
    let (left, right) = tokio::join!(
        client.deliver(rename("rename-left", "left")),
        client.deliver(rename("rename-right", "right"))
    );
    assert_eq!(
        usize::from(left.is_ok()) + usize::from(right.is_ok()),
        1,
        "two clients editing the same snapshot must not silently overwrite: left={left:?}, right={right:?}"
    );
    let error = left.as_ref().err().or(right.as_ref().err()).unwrap();
    assert!(error.to_string().contains("version conflict"));
    let db = app.open_database().await.unwrap();
    let row = leveler_storage::SessionRepository::new(&db)
        .get(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.title.as_deref(),
        Some(if left.is_ok() { "left" } else { "right" })
    );
    assert_eq!(
        row.goal, "goal",
        "rename must not rewrite the original request"
    );
    let fresh = client.snapshot(&session).await.unwrap();
    assert!(
        fresh.last_sequence.unwrap_or(0) > version,
        "successful mutation advances its authoritative version"
    );
}

#[tokio::test]
async fn permission_switch_accepts_answer_progress_after_observed_snapshot() {
    let (_tmp, app, client, session) = build_client().await;
    let observed = client.snapshot(&session).await.unwrap();
    let db = app.open_database().await.unwrap();
    leveler_storage::EventRepository::new(&db)
        .append(
            &session,
            None,
            "token_usage",
            r#"{"type":"token_usage","payload":{"input_tokens":10,"output_tokens":1,"cached_tokens":0,"cost_usd":0.0}}"#,
            leveler_core::now(),
        )
        .await
        .unwrap();
    let mut events = client.subscribe();
    client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: session.clone(),
            expected_version: Some(observed.last_sequence.unwrap_or(0)),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SetPermissionProfile {
                session_id: session.clone(),
                mode: WirePermissionProfile::FullAccess,
                contract: None,
            },
        })
        .await
        .unwrap();
    let updated = client.snapshot(&session).await.unwrap();
    assert_eq!(updated.mode, WirePermissionProfile::FullAccess);
    assert!(updated.last_sequence.unwrap_or(0) > observed.last_sequence.unwrap_or(0));
    assert!(matches!(
        events.try_recv().unwrap(),
        RuntimeEvent::SessionUpdated { session } if session.mode == WirePermissionProfile::FullAccess
    ));
}

#[test]
fn stale_expected_version_is_rejected() {
    leveler_test_support::bounded_test(
        "stale_expected_version_is_rejected",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        stale_expected_version_is_rejected_body,
    );
}

async fn stale_expected_version_is_rejected_body() {
    let (_tmp, _app, client, session_id) = build_client().await;
    // The fresh session's log is at 0; a command expecting version 999 was
    // issued against a stale view and must be rejected (resync required).
    let envelope = CommandEnvelope {
        command_id: CommandId::new("cmd-ver"),
        session_id: session_id.clone(),
        expected_version: Some(999),
        issued_at: "2026-07-12T00:00:00Z".to_string(),
        command: ClientCommand::RequestDiff {
            session_id: session_id.clone(),
            query_id: None,
        },
    };
    let err = client.deliver(envelope).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Coded { code, .. } if code == "version_conflict"),
        "stale version must carry the structured version_conflict code, got {err:?}"
    );
}

#[test]
fn envelope_command_session_mismatch_is_rejected() {
    leveler_test_support::bounded_test(
        "envelope_command_session_mismatch_is_rejected",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        envelope_command_session_mismatch_is_rejected_body,
    );
}

async fn envelope_command_session_mismatch_is_rejected_body() {
    let (_tmp, _app, client, session_id) = build_client().await;
    // The envelope targets the real session, but the command payload targets a
    // different one — version/receipt checks would key off A while B is acted on.
    let envelope = CommandEnvelope {
        command_id: CommandId::new("cmd-mismatch"),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: "2026-07-12T00:00:00Z".to_string(),
        command: ClientCommand::RequestDiff {
            session_id: SessionId::new("some-other-session"),
            query_id: None,
        },
    };
    let err = client.deliver(envelope).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Runtime(message) if message.contains("mismatch")),
        "a cross-session envelope must be rejected up front, got {err:?}"
    );
}

#[test]
fn reused_command_id_with_different_payload_is_rejected() {
    leveler_test_support::bounded_test(
        "reused_command_id_with_different_payload_is_rejected",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        reused_command_id_with_different_payload_is_rejected_body,
    );
}

async fn reused_command_id_with_different_payload_is_rejected_body() {
    let (_tmp, _app, client, session_id) = build_client().await;
    let first = CommandEnvelope {
        command_id: CommandId::new("cmd-payload-conflict"),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: "2026-07-12T00:00:00Z".to_string(),
        command: ClientCommand::RequestDiff {
            session_id: session_id.clone(),
            query_id: None,
        },
    };
    client.deliver(first.clone()).await.unwrap();
    let mut conflicting = first;
    conflicting.command = ClientCommand::ClearConversation {
        session_id: session_id.clone(),
    };
    let err = client.deliver(conflicting).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Runtime(message) if message.contains("different session or payload")),
        "id reuse with another payload must be a clear conflict, got {err:?}"
    );
}

/// A retry that reuses the command id but swaps the picture is a DIFFERENT
/// user message. It must be refused as a payload conflict before any of its
/// bytes reach an admission or a turn.
#[test]
fn a_retried_submission_cannot_swap_its_picture_under_the_same_command_id() {
    leveler_test_support::bounded_test(
        "a_retried_submission_cannot_swap_its_picture_under_the_same_command_id",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_retried_submission_cannot_swap_its_picture_under_the_same_command_id_body,
    );
}

async fn a_retried_submission_cannot_swap_its_picture_under_the_same_command_id_body() {
    let (_tmp, _app, client, session_id) = build_client().await;
    let image = |sha: &str| AttachmentRef {
        id: AttachmentId::new(format!("att-{sha}")),
        kind: AttachmentKind::Image,
        name: "reference.png".into(),
        mime_type: "image/png".into(),
        size_bytes: 68,
        sha256: sha.into(),
        width: Some(1),
        height: Some(1),
        source_path: None,
        preview_path: None,
    };
    let envelope = |sha: &str| CommandEnvelope {
        command_id: CommandId::new("cmd-image-retry"),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: "2026-12-09T00:00:00Z".to_string(),
        command: ClientCommand::SubmitMessage {
            session_id: session_id.clone(),
            content: "use the picture".to_string(),
            attachments: vec![image(sha)],
        },
    };
    let first = envelope("18bb460c795f6233ba52708123baecaa8e12d5eac4b16ae2c09a75cf4705314e");
    let swapped = envelope("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    // Neither payload can be admitted in this fixture (the pictures are not
    // owned by the session), so the first delivery fails at admission. The
    // identity conflict is decided before that failure could matter: the same
    // command id with different bytes is refused as a conflict.
    let _ = client.deliver(first.clone()).await;
    let err = client.deliver(swapped).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Runtime(message) if message.contains("different session or payload")),
        "a retry may not replace the admitted picture: {err:?}"
    );
}

fn submission(command_id: &str, session_id: &SessionId, content: &str) -> CommandEnvelope {
    CommandEnvelope {
        command_id: CommandId::new(command_id),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: "2026-09-15T00:00:00Z".to_string(),
        command: ClientCommand::SubmitMessage {
            session_id: session_id.clone(),
            content: content.to_string(),
            attachments: vec![],
        },
    }
}

/// The client retries a submission whose ACK it never saw with the SAME
/// envelope. After the runtime that admitted it is gone and a new one reads the
/// same state, that retry must be answered from the durable receipt — delivered —
/// and must not start a second turn.
#[test]
fn a_submission_redelivered_after_a_runtime_restart_starts_no_second_turn() {
    leveler_test_support::bounded_test(
        "a_submission_redelivered_after_a_runtime_restart_starts_no_second_turn",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_submission_redelivered_after_a_runtime_restart_starts_no_second_turn_body,
    );
}

async fn a_submission_redelivered_after_a_runtime_restart_starts_no_second_turn_body() {
    let (tmp, app, client, session_id) = build_client().await;
    let envelope = submission("cmd-restart", &session_id, "survive a restart");
    client.deliver(envelope.clone()).await.unwrap();
    settle_background_turns(&app, &client, &[&session_id]).await;
    let db = app.open_database().await.unwrap();
    assert_eq!(
        TurnRepository::new(&db)
            .list(&session_id)
            .await
            .unwrap()
            .len(),
        1
    );
    drop(db);
    drop(client);
    drop(app);

    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let restarted = Arc::new(Application::assemble(layout).unwrap());
    let client = InProcessRuntimeClient::new_with_options(
        restarted.clone(),
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
        false,
    );
    let mut events = client.subscribe_session(&session_id);

    client
        .deliver(envelope)
        .await
        .expect("an admitted command is answered as delivered after a restart");

    let db = restarted.open_database().await.unwrap();
    assert_eq!(
        TurnRepository::new(&db)
            .list(&session_id)
            .await
            .unwrap()
            .len(),
        1,
        "the retry must not start a second turn"
    );
    assert!(
        matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ),
        "the retry must not dispatch anything"
    );
}

/// Write the `dispatching` receipt a boot leaves when it admits `envelope` and
/// then never settles it.
async fn leave_dispatching(
    app: &Application,
    envelope: &CommandEnvelope,
    boot: &leveler_core::BootId,
) {
    use sha2::{Digest, Sha256};
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&envelope.command).unwrap())
    );
    let db = app.open_database().await.unwrap();
    assert_eq!(
        leveler_storage::CommandReceiptRepository::new(&db)
            .admit(
                &envelope.command_id,
                &envelope.session_id,
                &fingerprint,
                &envelope.issued_at,
                boot,
                leveler_core::now(),
            )
            .await
            .unwrap(),
        leveler_storage::Admission::Dispatch
    );
}

async fn turns(app: &Application, session_id: &SessionId) -> usize {
    let db = app.open_database().await.unwrap();
    TurnRepository::new(&db)
        .list(session_id)
        .await
        .unwrap()
        .len()
}

/// Another boot admitted the command and still holds its lease: it may yet
/// settle the receipt. A retry learns nothing new — no answer, and no rerun.
#[test]
fn a_dispatching_receipt_of_a_live_boot_stays_unknown_and_is_not_rerun() {
    leveler_test_support::bounded_test(
        "a_dispatching_receipt_of_a_live_boot_stays_unknown_and_is_not_rerun",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_dispatching_receipt_of_a_live_boot_stays_unknown_and_is_not_rerun_body,
    );
}

async fn a_dispatching_receipt_of_a_live_boot_stays_unknown_and_is_not_rerun_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let other_boot = RuntimeBootLease::acquire(&app.layout.state_dir).unwrap();
    let envelope = submission("cmd-live-elsewhere", &session_id, "still running there");
    leave_dispatching(&app, &envelope, other_boot.id()).await;
    let mut events = client.subscribe_session(&session_id);

    let error = client.deliver(envelope.clone()).await.unwrap_err();

    assert!(
        matches!(error, ClientError::OutcomeUnknown(_)),
        "a live boot's dispatch is not orphaned: {error:?}"
    );
    assert_eq!(turns(&app, &session_id).await, 0);
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    drop(other_boot);
}

/// The boot that admitted the command is gone — its lease released, as the OS
/// does for a killed process — and the receipt is still `dispatching`. Nothing
/// can settle it any more: an authoritative unresolvable answer, the same on
/// every later delivery, and the command never runs again.
#[test]
fn a_dispatching_receipt_of_an_ended_boot_is_unresolvable_and_not_rerun() {
    leveler_test_support::bounded_test(
        "a_dispatching_receipt_of_an_ended_boot_is_unresolvable_and_not_rerun",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_dispatching_receipt_of_an_ended_boot_is_unresolvable_and_not_rerun_body,
    );
}

async fn a_dispatching_receipt_of_an_ended_boot_is_unresolvable_and_not_rerun_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let crashed_boot = RuntimeBootLease::acquire(&app.layout.state_dir).unwrap();
    let envelope = submission("cmd-orphaned", &session_id, "died mid-dispatch");
    leave_dispatching(&app, &envelope, crashed_boot.id()).await;
    drop(crashed_boot);
    let mut events = client.subscribe_session(&session_id);

    for attempt in 0..2 {
        let error = client.deliver(envelope.clone()).await.unwrap_err();
        assert!(
            matches!(error, ClientError::Unresolvable(_)),
            "attempt {attempt}: {error:?}"
        );
    }
    assert_eq!(turns(&app, &session_id).await, 0, "never rerun");
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

/// T12/T20: command delivery and task ownership are one boot. A receipt the
/// application's boot admitted — the boot its turns are owned by — is judged
/// as this boot's own: not in flight here means abandoned, with no probe that
/// would find the application's own lease held and answer "still alive".
#[test]
fn a_receipt_of_the_applications_boot_is_judged_as_this_boots_own() {
    leveler_test_support::bounded_test(
        "a_receipt_of_the_applications_boot_is_judged_as_this_boots_own",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_receipt_of_the_applications_boot_is_judged_as_this_boots_own_body,
    );
}

async fn a_receipt_of_the_applications_boot_is_judged_as_this_boots_own_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let envelope = submission("cmd-own-boot", &session_id, "admitted by this boot");
    leave_dispatching(&app, &envelope, &app.boot_id().unwrap()).await;

    let error = client.deliver(envelope).await.unwrap_err();

    assert!(
        matches!(error, ClientError::Unresolvable(_)),
        "delivery must recognise the application's boot as its own: {error:?}"
    );
    assert_eq!(turns(&app, &session_id).await, 0, "never rerun");
}

/// This boot admitted the command, and the path that was handling it has
/// ended without settling the receipt (its dispatch returned an error, which
/// cannot prove nothing happened). A later delivery of the same id — the
/// client never saw that answer — is unresolvable, not a second dispatch.
#[test]
fn a_command_whose_dispatch_ended_in_this_boot_is_unresolvable_on_redelivery() {
    leveler_test_support::bounded_test(
        "a_command_whose_dispatch_ended_in_this_boot_is_unresolvable_on_redelivery",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_command_whose_dispatch_ended_in_this_boot_is_unresolvable_on_redelivery_body,
    );
}

async fn a_command_whose_dispatch_ended_in_this_boot_is_unresolvable_on_redelivery_body() {
    let (_tmp, _app, client, session_id) = build_client().await;
    let envelope = CommandEnvelope {
        command_id: CommandId::new("cmd-ended-here"),
        session_id: session_id.clone(),
        expected_version: Some(
            client
                .snapshot(&session_id)
                .await
                .unwrap()
                .last_sequence
                .unwrap_or(0),
        ),
        issued_at: "2026-09-15T00:00:00Z".to_string(),
        command: ClientCommand::SelectModel {
            session_id: session_id.clone(),
            model: ModelRef::new("mock", "not-configured"),
        },
    };

    let first = client.deliver(envelope.clone()).await.unwrap_err();
    assert!(matches!(first, ClientError::Runtime(_)), "{first:?}");

    let again = client.deliver(envelope).await.unwrap_err();
    assert!(matches!(again, ClientError::Unresolvable(_)), "{again:?}");
}

/// Model selection is a session action. A repository-local model may not exist
/// anywhere else, so selecting it must never rewrite the user's global default
/// and make another repository unable to start.
#[test]
fn selecting_a_model_does_not_rewrite_the_global_default() {
    leveler_test_support::bounded_test(
        "selecting_a_model_does_not_rewrite_the_global_default",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        selecting_a_model_does_not_rewrite_the_global_default_body,
    );
}

async fn selecting_a_model_does_not_rewrite_the_global_default_body() {
    let (_tmp, _app, client, session_id) = build_client().await;
    let path = leveler_app::GlobalConfig::path().expect("isolated global config path");
    let original = "default_model = \"global/keep\"\n";
    std::fs::write(&path, original).unwrap();

    client
        .send_observed(ClientCommand::SelectModel {
            session_id,
            model: ModelRef::new("mock", "m"),
        })
        .await
        .unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn runtime_reports_the_config_generation_loaded_at_boot() {
    leveler_test_support::bounded_test(
        "runtime_reports_the_config_generation_loaded_at_boot",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        runtime_reports_the_config_generation_loaded_at_boot_body,
    );
}

async fn runtime_reports_the_config_generation_loaded_at_boot_body() {
    let (tmp, app, client, _session_id) = build_client().await;
    let before = client
        .runtime_info()
        .await
        .unwrap()
        .config_fingerprint
        .expect("runtime config fingerprint");

    let model_path = tmp.path().join("configs/models/m.yaml");
    let mut model = std::fs::read_to_string(&model_path).unwrap();
    model.push_str("\n# changed after boot\n");
    std::fs::write(model_path, model).unwrap();

    let current = leveler_app::runtime_config_fingerprint(&app.layout).unwrap();
    let still_loaded = client
        .runtime_info()
        .await
        .unwrap()
        .config_fingerprint
        .expect("runtime config fingerprint");
    assert_ne!(before, current);
    assert_eq!(still_loaded, before);
}

/// The hard gate on the local window: a duplicate that lands while this boot
/// is still admitting or dispatching the command must never be judged
/// orphaned. Delivered concurrently many times, the answers are only
/// "delivered" or "no answer yet", and each command makes one turn.
#[test]
fn concurrent_duplicates_of_a_live_dispatch_are_never_unresolvable() {
    leveler_test_support::bounded_test(
        "concurrent_duplicates_of_a_live_dispatch_are_never_unresolvable",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        concurrent_duplicates_of_a_live_dispatch_are_never_unresolvable_body,
    );
}

async fn concurrent_duplicates_of_a_live_dispatch_are_never_unresolvable_body() {
    let (_tmp, app, _client, _session) = build_client().await;
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
        false,
    ));
    for round in 0..5 {
        let session_id = app
            .create_session(&ModelRef::new("mock", "m"), "race")
            .await
            .unwrap();
        let envelope = submission(&format!("cmd-race-{round}"), &session_id, "race");
        let (a, b, c) = tokio::join!(
            client.deliver(envelope.clone()),
            client.deliver(envelope.clone()),
            client.deliver(envelope.clone()),
        );
        for answer in [&a, &b, &c] {
            assert!(
                matches!(answer, Ok(()) | Err(ClientError::OutcomeUnknown(_))),
                "round {round}: {answer:?}"
            );
        }
        assert!(
            [&a, &b, &c].iter().any(|answer| answer.is_ok()),
            "round {round}: one delivery dispatched"
        );
        settle_background_turns(&app, &client, &[&session_id]).await;
        assert_eq!(turns(&app, &session_id).await, 1, "round {round}");
        client
            .deliver(envelope)
            .await
            .expect("a settled command is answered delivered");
    }
}

/// M-3 — a trusted-local AutoApprove session keeps its policy per-session, and a
/// session known only from the DB (a restore) is fail-closed to Interactive: an
/// AutoApprove policy is never persisted and re-granted on restore.
#[test]
fn auto_approve_is_per_session_and_restore_is_fail_closed() {
    leveler_test_support::bounded_test(
        "auto_approve_is_per_session_and_restore_is_fail_closed",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        auto_approve_is_per_session_and_restore_is_fail_closed_body,
    );
}

async fn auto_approve_is_per_session_and_restore_is_fail_closed_body() {
    use leveler_client_protocol::ApprovalPolicy;
    let (_tmp, _app, client, restored_session) = build_client().await;

    // `restored_session` was created via the Application (a DB record) and is not
    // in this client's live config map → it resolves through the DB-restore path.
    assert_eq!(
        client.effective_approval_policy(&restored_session).await,
        ApprovalPolicy::Interactive,
        "a restored session must never auto-approve — the policy is not persisted"
    );

    // A trusted-local create with AutoApprove is honored and stored per-session.
    let approving = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: ApprovalPolicy::AutoApprove,
            goal: "unattended".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    assert_eq!(
        client
            .effective_approval_policy(&approving.session.id)
            .await,
        ApprovalPolicy::AutoApprove
    );

    // The other session is unaffected — policy is per-session, not global.
    assert_eq!(
        client.effective_approval_policy(&restored_session).await,
        ApprovalPolicy::Interactive
    );
}

#[cfg(any(unix, windows))]
#[test]
fn transport_trust_controls_real_session_approval_policy() {
    leveler_test_support::bounded_test(
        "transport_trust_controls_real_session_approval_policy",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        transport_trust_controls_real_session_approval_policy_body,
    );
}

#[cfg(any(unix, windows))]
async fn transport_trust_controls_real_session_approval_policy_body() {
    use leveler_client_protocol::ApprovalPolicy;
    use leveler_local_transport::{
        ClientKind, LocalSocketRuntimeClient, LocalSocketServer, TcpRuntimeServer,
    };
    use tokio_util::sync::CancellationToken;

    let (tmp, _app, runtime, restored_session) = build_client().await;
    let path = tmp.path().join("permission-runtime.sock");
    let local = LocalSocketServer::bind(&path, runtime.clone())
        .await
        .unwrap();
    let tcp = TcpRuntimeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        "permission-test-token".to_string(),
        runtime.clone(),
    )
    .await
    .unwrap();
    let addr = tcp.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let local_task = tokio::spawn(local.serve(shutdown.clone()));
    let tcp_task = tokio::spawn(tcp.serve(shutdown.clone()));
    let trusted = LocalSocketRuntimeClient::connect(&path).await.unwrap();
    let forged = LocalSocketRuntimeClient::connect_tcp_as(
        addr,
        "permission-test-token".to_string(),
        ClientKind::LocalInteractive,
    )
    .await
    .unwrap();
    let request = || CreateSessionRequest {
        request_id: None,
        collaboration: leveler_local_transport::CollaborationMode::Chat,
        workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
        approval_policy: ApprovalPolicy::AutoApprove,
        goal: "transport approval contract".to_string(),
        model: None,
        mode: WirePermissionProfile::FullAccess,
        permission_contract: None,
    };
    let created = trusted.create_session(request()).await.unwrap();
    assert_eq!(
        runtime.effective_approval_policy(&created.session.id).await,
        ApprovalPolicy::AutoApprove
    );
    assert_eq!(
        trusted.snapshot(&created.session.id).await.unwrap().mode,
        WirePermissionProfile::FullAccess
    );
    assert!(forged.create_session(request()).await.is_err());
    assert_eq!(
        runtime.effective_approval_policy(&restored_session).await,
        ApprovalPolicy::Interactive
    );
    assert!(
        forged
            .attach_session_policy(&restored_session, ApprovalPolicy::AutoApprove)
            .await
            .is_err()
    );
    assert_eq!(
        runtime.effective_approval_policy(&restored_session).await,
        ApprovalPolicy::Interactive
    );
    trusted
        .attach_session_policy(&restored_session, ApprovalPolicy::AutoApprove)
        .await
        .unwrap();
    assert_eq!(
        runtime.effective_approval_policy(&restored_session).await,
        ApprovalPolicy::AutoApprove
    );
    assert_eq!(
        trusted.snapshot(&restored_session).await.unwrap().mode,
        WirePermissionProfile::Assisted
    );
    drop(trusted);
    drop(forged);
    shutdown.cancel();
    local_task.await.unwrap().unwrap();
    tcp_task.await.unwrap().unwrap();
}

#[test]
fn daemon_session_runtime_options_are_isolated_per_session() {
    leveler_test_support::bounded_test(
        "daemon_session_runtime_options_are_isolated_per_session",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        daemon_session_runtime_options_are_isolated_per_session_body,
    );
}

async fn daemon_session_runtime_options_are_isolated_per_session_body() {
    let (_tmp, app, client, _existing_session) = build_client().await;
    let first = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "first".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let second = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "second".to_string(),
            model: None,
            mode: WirePermissionProfile::FullAccess,
            permission_contract: None,
        })
        .await
        .unwrap();

    let db = app.open_database().await.unwrap();
    for session in [&first.session.id, &second.session.id] {
        assert_eq!(
            TaskStore::task_for_session(&db, session).await.unwrap(),
            Some(leveler_core::TaskId::new(session.as_str())),
            "daemon creation must return only after the engine has created its task"
        );
    }

    let first_after_second = client.snapshot(&first.session.id).await.unwrap();
    assert_eq!(
        first_after_second.mode,
        WirePermissionProfile::RequestApproval
    );
    assert_eq!(second.session.mode, WirePermissionProfile::FullAccess);

    drop(client);
    let restored = InProcessRuntimeClient::new(
        app,
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
    );
    assert_eq!(
        restored.snapshot(&first.session.id).await.unwrap().mode,
        WirePermissionProfile::RequestApproval,
        "daemon restart must restore the session's persisted runtime options"
    );
}

#[test]
fn creating_a_daemon_session_does_not_reap_another_live_turn() {
    leveler_test_support::bounded_test(
        "creating_a_daemon_session_does_not_reap_another_live_turn",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        creating_a_daemon_session_does_not_reap_another_live_turn_body,
    );
}

async fn creating_a_daemon_session_does_not_reap_another_live_turn_body() {
    let (_tmp, app, client, live_session) = build_client().await;
    let db = app.open_database().await.unwrap();
    TurnRepository::new(&db)
        .start(&live_session, "chat", None, leveler_core::now())
        .await
        .unwrap();

    client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "another session".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();

    let turns = TurnRepository::new(&db).list(&live_session).await.unwrap();
    assert_eq!(turns[0].status, "running");
    assert!(
        turns[0].finished_at.is_none(),
        "a live daemon turn belongs to the daemon and must not be treated as a zombie"
    );
}

#[test]
fn daemon_snapshots_keep_checkpoints_scoped_to_their_session() {
    leveler_test_support::bounded_test(
        "daemon_snapshots_keep_checkpoints_scoped_to_their_session",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        daemon_snapshots_keep_checkpoints_scoped_to_their_session_body,
    );
}

async fn daemon_snapshots_keep_checkpoints_scoped_to_their_session_body() {
    let (_tmp, app, client, _existing_session) = build_client().await;
    let first = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "first".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    let second = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "second".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();

    client
        .send(ClientCommand::SubmitMessage {
            session_id: first.session.id.clone(),
            content: "first checkpoint".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: second.session.id.clone(),
            content: "second checkpoint".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();

    let first_snapshot = client.snapshot(&first.session.id).await.unwrap();
    let second_snapshot = client.snapshot(&second.session.id).await.unwrap();
    assert_eq!(first_snapshot.checkpoints.len(), 1);
    assert_eq!(first_snapshot.checkpoints[0].label, "first checkpoint");
    assert_eq!(second_snapshot.checkpoints.len(), 1);
    assert_eq!(second_snapshot.checkpoints[0].label, "second checkpoint");

    settle_background_turns(&app, &client, &[&first.session.id, &second.session.id]).await;
}

#[test]
fn daemon_event_subscriptions_are_isolated_per_session() {
    leveler_test_support::bounded_test(
        "daemon_event_subscriptions_are_isolated_per_session",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        daemon_event_subscriptions_are_isolated_per_session_body,
    );
}

async fn daemon_event_subscriptions_are_isolated_per_session_body() {
    let (_tmp, _app, client, _existing_session) = build_client().await;
    let first = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "first".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let second = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "second".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let mut first_events = client.subscribe_session(&first.session.id);
    let mut second_events = client.subscribe_session(&second.session.id);

    client
        .send_observed(ClientCommand::SetPermissionProfile {
            session_id: first.session.id.clone(),
            mode: WirePermissionProfile::FullAccess,
            contract: None,
        })
        .await
        .unwrap();

    assert!(matches!(
        first_events.recv().await.unwrap(),
        RuntimeEvent::SessionUpdated { .. }
    ));
    assert!(matches!(
        second_events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

#[cfg(unix)]
#[test]
fn socket_clients_receive_only_their_session_events() {
    leveler_test_support::bounded_test(
        "socket_clients_receive_only_their_session_events",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        socket_clients_receive_only_their_session_events_body,
    );
}

#[cfg(unix)]
async fn socket_clients_receive_only_their_session_events_body() {
    let (tmp, _app, runtime, _existing_session) = build_client().await;
    let path = tmp.path().join("runtime.sock");
    let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(server.serve(shutdown.clone()));
    let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();

    let first = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "first over socket".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let second = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "second over socket".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let mut first_events = client.subscribe_session(&first.session.id);
    let mut second_events = client.subscribe_session(&second.session.id);

    client
        .send_observed(ClientCommand::SetPermissionProfile {
            session_id: first.session.id,
            mode: WirePermissionProfile::FullAccess,
            contract: None,
        })
        .await
        .unwrap();

    // Each subscription reports the connection-level facts of its own stream
    // (which build serves it) on establishment. Those belong to this
    // subscriber's connection, not to another session, so they are not
    // cross-session delivery and must not fail the isolation check below.
    let first_session_event = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(1), first_events.recv()).await {
            Ok(Ok(
                RuntimeEvent::RuntimeBuildObserved { .. } | RuntimeEvent::RuntimeReconnected { .. },
            )) => {}
            Ok(Ok(event)) => break event,
            Ok(Err(error)) => panic!("the first subscription closed: {error}"),
            Err(_) => panic!("the first subscription was never served"),
        }
    };
    assert!(matches!(
        first_session_event,
        RuntimeEvent::SessionUpdated { .. }
    ));

    // Nothing session-scoped may reach the second subscriber; only the facts
    // its own stream establishes for its own connection are allowed.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(50);
    loop {
        match tokio::time::timeout_at(deadline, second_events.recv()).await {
            Ok(Ok(
                RuntimeEvent::RuntimeBuildObserved { .. } | RuntimeEvent::RuntimeReconnected { .. },
            )) => {}
            Ok(Ok(event)) => {
                panic!("a socket subscriber received another session's event: {event:?}")
            }
            Ok(Err(error)) => panic!("the second subscription closed: {error}"),
            Err(_) => break,
        }
    }

    shutdown.cancel();
    task.await.unwrap().unwrap();
}

/// Drive every background turn to a terminal state before the test returns.
///
/// `SubmitMessage` asserts on a synchronous dispatch effect, but it also spawns
/// a real turn. Returning while one is still running drops the test runtime out
/// from under it, and tokio's timer panics on the way down with "A Tokio 1.x
/// context was found, but it is being shutdown". The test still reports
/// success, so the panic reads as harmless noise instead of the leak it is —
/// and a test that leaks a task is a test whose next failure is unexplainable.
///
/// Cancel is a request, not a completion, so this waits on the turn's terminal
/// row rather than on the send returning. It also waits for the in-memory
/// admit lease: EventBridge releases that lease after the terminal client
/// event is enqueued, so the durable row can commit while `has_live_turn`
/// is still true. Windows CI loses that race — a follow-up `RestoreCheckpoint`
/// then fails with "already has an active turn".
async fn settle_background_turns(
    app: &Arc<Application>,
    client: &Arc<InProcessRuntimeClient>,
    submitted_to: &[&SessionId],
) {
    let db = app.open_database().await.unwrap();
    let repo = TurnRepository::new(&db);
    for session in submitted_to {
        // The turn is spawned, so its row may not exist the instant dispatch
        // returns. Waiting for it to appear is what makes the drain below mean
        // something: polling "nothing is running" too early passes instantly
        // and leaks exactly the task this helper exists to collect.
        for _ in 0..400 {
            if !repo.list(session).await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        client
            .send(ClientCommand::CancelCurrentTurn {
                session_id: (*session).clone(),
            })
            .await
            .unwrap();
    }
    for _ in 0..400 {
        let durable_idle = repo.list_running(None).await.unwrap().is_empty();
        let lease_idle = submitted_to
            .iter()
            .all(|session| !client.has_live_turn(session));
        if durable_idle && lease_idle {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let stuck = repo.list_running(None).await.unwrap();
    let live: Vec<&str> = submitted_to
        .iter()
        .filter(|session| client.has_live_turn(session))
        .map(|session| session.as_str())
        .collect();
    let mut diag = String::new();
    for turn in &stuck {
        let session = SessionId::new(turn.session_id.clone());
        let task = leveler_storage::TaskStore::task_for_session(&db, &session)
            .await
            .unwrap();
        let owner = match &task {
            Some(task) => leveler_storage::OwnershipStore::current(&db, task)
                .await
                .unwrap(),
            None => None,
        };
        diag.push_str(&format!(
            "\n  turn {} session {} status {} task {task:?} owner {owner:?}",
            turn.id, turn.session_id, turn.status
        ));
    }
    panic!(
        "a background turn never reached a terminal state after cancellation:\
         live leases {live:?}{diag}"
    );
}

/// Collect `Notification` events until one contains `needle`, or the deadline.
async fn wait_for_notification(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    needle: &str,
) -> Vec<String> {
    let mut said = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Ok(RuntimeEvent::Notification { message, .. })) => {
                said.push(message);
                if said.iter().any(|m| m.contains(needle)) {
                    return said;
                }
            }
            Ok(Ok(_)) => {}
            _ => return said,
        }
    }
}

/// The first real message names a placeholder interactive session: the goal
/// column (what the web/TUI sidebars show) becomes the message's first
/// sentence. A session created with a real goal keeps it.
///
/// Retitling is a dispatch effect in `stage_turn`, before the model is
/// called. Each session is submitted once: a follow-up `SubmitMessage` on
/// the same session races the in-memory admit lease, which is released on
/// a `spawn_blocking` thread after the durable turn row — Windows CI loses
/// that race. The "do not overwrite a real goal" guard is the same branch
/// as "do not overwrite an already-retitled placeholder", so a second
/// session with a real goal covers it. Cancel the spawned wait-for-network
/// loops at the end so the Tokio runtime is not torn down under them.
#[test]
fn first_message_retitles_a_placeholder_session() {
    leveler_test_support::bounded_test(
        "first_message_retitles_a_placeholder_session",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        first_message_retitles_a_placeholder_session_body,
    );
}

async fn first_message_retitles_a_placeholder_session_body() {
    let (_tmp, app, client, _existing) = build_client().await;
    let bootstrap = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "interactive session".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    let session_id = bootstrap.session.id.clone();

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session_id.clone(),
            content: "帮我修复登录超时的 bug。另外顺便看下日志轮转。".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();

    {
        let db = app.open_database().await.unwrap();
        let record = leveler_storage::SessionRepository::new(&db)
            .get(&session_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            record.title.as_deref(),
            Some("帮我修复登录超时的 bug"),
            "a placeholder session is named from the first sentence"
        );
        assert_eq!(
            record.goal, "interactive session",
            "the original request column is untouched by the derived title"
        );
    }

    let named = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "已有正式目标".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: named.session.id.clone(),
            content: "随便聊聊。".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
    {
        let db = app.open_database().await.unwrap();
        let record = leveler_storage::SessionRepository::new(&db)
            .get(&named.session.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.goal, "已有正式目标");
    }

    settle_background_turns(&app, &client, &[&session_id, &named.session.id]).await;
}

/// The session-menu commands: rename overwrites the title, archive hides the
/// session from the default list (transcript intact), fork clones record +
/// transcript into a fresh session leaving the original untouched.
#[test]
fn session_menu_rename_archive_fork_roundtrip() {
    leveler_test_support::bounded_test(
        "session_menu_rename_archive_fork_roundtrip",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        session_menu_rename_archive_fork_roundtrip_body,
    );
}

async fn session_menu_rename_archive_fork_roundtrip_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let db = app.open_database().await.unwrap();
    let sessions = leveler_storage::SessionRepository::new(&db);
    let messages = leveler_storage::MessageRepository::new(&db);

    // Seed a transcript so fork has something to copy.
    messages
        .append(
            &session_id,
            &[
                r#"{"role":"user","content":[{"type":"text","text":"修复登录"}]}"#.into(),
                r#"{"role":"assistant","content":[{"type":"text","text":"好的"}]}"#.into(),
            ],
            leveler_core::now(),
        )
        .await
        .unwrap();

    // Rename.
    client
        .send_observed(ClientCommand::RenameSession {
            session_id: session_id.clone(),
            name: "  登录修复方案  ".to_string(),
        })
        .await
        .unwrap();
    let renamed = sessions.get(&session_id).await.unwrap().unwrap();
    assert_eq!(
        renamed.title.as_deref(),
        Some("登录修复方案"),
        "rename trims and writes the display title"
    );
    assert_eq!(
        renamed.goal, "goal",
        "rename keeps the verbatim original request"
    );

    // Fork: a new session appears with the transcript copied.
    client
        .send(ClientCommand::ForkSession {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();
    let all = sessions.list().await.unwrap();
    assert_eq!(all.len(), 2, "fork adds one session: {all:?}");
    let fork = all
        .iter()
        .find(|r| r.id != session_id.as_str())
        .expect("forked session listed");
    assert_eq!(
        fork.title.as_deref(),
        Some("登录修复方案 (分叉)"),
        "the fork is named after the display title"
    );
    assert_eq!(fork.goal, "goal", "the fork keeps the verbatim request");
    let fork_id = SessionId::new(fork.id.clone());
    assert!(
        leveler_storage::TaskStore::task_for_session(&db, &fork_id)
            .await
            .unwrap()
            .is_some(),
        "fork creates its task association atomically with the session"
    );
    assert_eq!(
        messages.load(&fork_id).await.unwrap().len(),
        2,
        "fork copies the transcript"
    );
    assert_eq!(
        messages.load(&session_id).await.unwrap().len(),
        2,
        "original transcript untouched"
    );

    // Archive: leaves the default list, transcript intact.
    client
        .send(ClientCommand::ArchiveSession {
            session_id: fork_id.clone(),
        })
        .await
        .unwrap();
    let listed = sessions.list().await.unwrap();
    assert_eq!(listed.len(), 1, "archived fork left the list");
    assert!(
        sessions.get(&fork_id).await.unwrap().is_some(),
        "archive is not delete"
    );
}

/// Fork and `/clear` are internal callers that copy a session's axis from the
/// source row. With an explicit Chat source they must stay Chat: neither may
/// fall back to `CollaborationMode::default()`, which is Goal.
#[test]
fn internal_session_copies_inherit_an_explicit_chat_axis() {
    leveler_test_support::bounded_test(
        "internal_session_copies_inherit_an_explicit_chat_axis",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        internal_session_copies_inherit_an_explicit_chat_axis_body,
    );
}

async fn internal_session_copies_inherit_an_explicit_chat_axis_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let db = app.open_database().await.unwrap();
    let sessions = leveler_storage::SessionRepository::new(&db);

    // Make the axis an explicit chat choice, not the product default.
    client
        .send_observed(ClientCommand::SetProductAxes {
            session_id: session_id.clone(),
            work_profile: "single".to_string(),
            collaboration: "chat".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(
        sessions
            .get(&session_id)
            .await
            .unwrap()
            .unwrap()
            .collaboration,
        "chat"
    );

    // Fork reads the source row.
    client
        .send(ClientCommand::ForkSession {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();
    let all = sessions.list().await.unwrap();
    let fork = all
        .iter()
        .find(|r| r.id != session_id.as_str())
        .expect("forked session listed");
    assert_eq!(
        fork.collaboration, "chat",
        "fork must inherit the source axis, not the CollaborationMode default"
    );
    let fork_id = fork.id.clone();

    // `/clear` opens a sibling under the requester's axis.
    client
        .send(ClientCommand::NewSessionFor {
            requester_session_id: session_id.clone(),
        })
        .await
        .unwrap();
    let all = sessions.list().await.unwrap();
    let cleared = all
        .iter()
        .find(|r| r.id != session_id.as_str() && r.id != fork_id)
        .expect("sibling session listed");
    assert_eq!(
        cleared.collaboration, "chat",
        "`/clear` must inherit the requester's axis, not the enum default"
    );
}

/// `/clear` must be a fresh start, not a wipe: the previous session keeps its
/// transcript and stays listed, so the move is reversible by reopening it.
#[test]
fn a_new_session_leaves_the_previous_one_intact() {
    leveler_test_support::bounded_test(
        "a_new_session_leaves_the_previous_one_intact",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_new_session_leaves_the_previous_one_intact_body,
    );
}

async fn a_new_session_leaves_the_previous_one_intact_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session_id.clone(),
            content: "SURVIVES_THE_CLEAR".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();

    let db = app.open_database().await.unwrap();
    for _ in 0..100 {
        let payloads = leveler_storage::MessageRepository::new(&db)
            .load(&session_id)
            .await
            .unwrap();
        if payloads.iter().any(|p| p.contains("SURVIVES_THE_CLEAR")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let mut events = client.subscribe_session(&session_id);
    client
        .send(ClientCommand::NewSessionFor {
            requester_session_id: session_id.clone(),
        })
        .await
        .unwrap();

    // The requester is switched to a different, empty session.
    let opened = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(RuntimeEvent::SessionOpened { session }) = events.recv().await {
                return session;
            }
        }
    })
    .await
    .expect("the new session must be opened for the requester");
    assert_ne!(
        opened.id, session_id,
        "/clear must switch to a NEW session, not reuse the old id"
    );
    assert!(
        opened.messages.is_empty(),
        "the new session starts empty: {:?}",
        opened.messages
    );

    // …and the old one is untouched, so reopening it gets the work back.
    let old = leveler_storage::MessageRepository::new(&db)
        .load(&session_id)
        .await
        .unwrap();
    assert!(
        old.iter().any(|p| p.contains("SURVIVES_THE_CLEAR")),
        "the previous session's transcript must survive /clear"
    );

    settle_background_turns(&app, &client, &[&session_id]).await;
}

/// `/clear` opens a new session for the tab that asked, and only for that tab.
///
/// The web serves every tab from one process. Its client adopts "the next
/// snapshot with a different id" while waiting for its own new session, so if
/// another tab's `NewSessionFor` reached this tab's stream, the two would swap
/// conversations mid-click. The routing that prevents it is the requester's
/// own event channel — this pins that, since the client-side rule has no
/// correlation of its own to fall back on.
#[test]
fn a_new_session_reaches_only_the_tab_that_asked_for_it() {
    leveler_test_support::bounded_test(
        "a_new_session_reaches_only_the_tab_that_asked_for_it",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_new_session_reaches_only_the_tab_that_asked_for_it_body,
    );
}

async fn a_new_session_reaches_only_the_tab_that_asked_for_it_body() {
    let (_tmp, app, client, _existing) = build_client().await;
    let onlooker = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "onlooker".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    let requester = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "requester".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();

    let mut onlooker_events = client.subscribe_session(&onlooker.session.id);
    let mut requester_events = client.subscribe_session(&requester.session.id);

    client
        .send(ClientCommand::NewSessionFor {
            requester_session_id: requester.session.id.clone(),
        })
        .await
        .unwrap();

    let opened = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(RuntimeEvent::SessionOpened { session }) = requester_events.recv().await {
                return session;
            }
        }
    })
    .await
    .expect("the requester must be handed its new session");
    assert_ne!(opened.id, requester.session.id);

    // The onlooker may see cross-session facts (a refreshed session list); what
    // it must never see is somebody else's new session, because that is the one
    // event its client would switch to.
    while let Ok(event) = onlooker_events.try_recv() {
        if let RuntimeEvent::SessionOpened { session } = event {
            assert_ne!(
                session.id, opened.id,
                "another tab's /clear reached this session's stream; the two \
                 tabs would swap conversations"
            );
        }
    }

    settle_background_turns(&app, &client, &[]).await;
}

/// R006 R6-P2 accident regression — resuming a session must be able to
/// re-assert its effective auto-approve policy on a fresh runtime (the daemon
/// that originally held it in memory died between windows), while:
/// restore stays fail-closed, other sessions never leak the policy, and a
/// resume WITHOUT the flag upgrades nothing.
#[test]
fn resume_reasserts_the_sessions_auto_approve_policy_on_a_fresh_runtime() {
    leveler_test_support::bounded_test(
        "resume_reasserts_the_sessions_auto_approve_policy_on_a_fresh_runtime",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        resume_reasserts_the_sessions_auto_approve_policy_on_a_fresh_runtime_body,
    );
}

async fn resume_reasserts_the_sessions_auto_approve_policy_on_a_fresh_runtime_body() {
    use leveler_client_protocol::ApprovalPolicy;
    use leveler_local_transport::LocalRuntimeService as _;
    let (_tmp, _app, client, resumed_session) = build_client().await;

    // Fresh runtime hydrates the restored session fail-closed.
    assert_eq!(
        client.effective_approval_policy(&resumed_session).await,
        ApprovalPolicy::Interactive,
        "restore alone must stay fail-closed"
    );

    // A second, untouched session for the leak check.
    let other = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: ApprovalPolicy::Interactive,
            goal: "bystander".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();

    // The resuming client re-asserts the policy it was launched with
    // (`leveler tui --session <id> --auto-approve`).
    client
        .attach_session_policy(&resumed_session, ApprovalPolicy::AutoApprove)
        .await
        .unwrap();
    assert_eq!(
        client.effective_approval_policy(&resumed_session).await,
        ApprovalPolicy::AutoApprove,
        "the resumed session must run under its re-asserted policy"
    );

    // No cross-session leakage; no blanket upgrade of other sessions.
    assert_eq!(
        client.effective_approval_policy(&other.session.id).await,
        ApprovalPolicy::Interactive,
        "policy re-assert is strictly per-session"
    );

    // And a later downgrade back to Interactive also sticks (client without
    // the flag re-attaching does not carry auto-approve forward implicitly —
    // it simply asserts nothing; explicit downgrade is also honored).
    client
        .attach_session_policy(&resumed_session, ApprovalPolicy::Interactive)
        .await
        .unwrap();
    assert_eq!(
        client.effective_approval_policy(&resumed_session).await,
        ApprovalPolicy::Interactive
    );
}

/// Restoring a checkpoint rolls the conversation AND the workspace back, and
/// then said nothing at all: the screen went blank, and every way the user
/// could learn what happened — which checkpoint, whether files moved — was a
/// notification that only existed on the failure paths.
#[test]
fn a_restored_checkpoint_says_where_it_landed() {
    leveler_test_support::bounded_test(
        "a_restored_checkpoint_says_where_it_landed",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_restored_checkpoint_says_where_it_landed_body,
    );
}

async fn a_restored_checkpoint_says_where_it_landed_body() {
    let (_tmp, app, client, _existing) = build_client().await;
    let opened = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "restore".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    let session_id = opened.session.id.clone();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session_id.clone(),
            content: "第一步".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
    settle_background_turns(&app, &client, &[&session_id]).await;
    let checkpoint = client
        .snapshot(&session_id)
        .await
        .unwrap()
        .checkpoints
        .first()
        .expect("a checkpoint for the submitted turn")
        .id
        .clone();

    let mut events = client.subscribe_session(&session_id);
    client
        .send(ClientCommand::RestoreCheckpoint {
            session_id: session_id.clone(),
            checkpoint_id: checkpoint,
        })
        .await
        .expect("restore after the previous turn has settled");

    let said = wait_for_notification(&mut events, "已回退到检查点").await;
    assert!(
        said.iter().any(|m| m.contains("已回退到检查点")),
        "a completed restore names where it landed: {said:?}"
    );
}

/// `/fork` copies the session and told nobody: the success notification went to
/// the compatibility stream that carries every session, which no session-scoped
/// client subscribes to. The failure path used the session's own stream, so a
/// fork that worked was silent and only a fork that broke was visible.
#[test]
fn a_forked_session_tells_the_session_it_was_forked_from() {
    leveler_test_support::bounded_test(
        "a_forked_session_tells_the_session_it_was_forked_from",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        a_forked_session_tells_the_session_it_was_forked_from_body,
    );
}

async fn a_forked_session_tells_the_session_it_was_forked_from_body() {
    let (_tmp, app, client, _existing) = build_client().await;
    let opened = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "fork me".to_string(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    let session_id = opened.session.id.clone();
    let mut events = client.subscribe_session(&session_id);

    client
        .send(ClientCommand::ForkSession {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();

    let said = wait_for_notification(&mut events, "分叉").await;
    assert!(
        said.iter().any(|m| m.contains("分叉")),
        "the session that was forked hears about it: {said:?}"
    );

    settle_background_turns(&app, &client, &[&session_id]).await;
}

#[tokio::test]
async fn no_workspace_session_persists_none_and_cannot_start_a_user_shell() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), "http://127.0.0.1:9");
    let home = leveler_core::LevelerHome::from_root(tmp.path().join("home"));
    let make_layout = || Layout::no_workspace(home.clone(), Some(tmp.path().join("configs")));
    let id = {
        let app = Arc::new(Application::assemble(make_layout()).unwrap());
        let runtime = InProcessRuntimeClient::new(
            app.clone(),
            ModelRef::new("mock", "m"),
            PermissionProfile::Assisted,
            false,
        );
        let bootstrap = runtime
            .create_session(CreateSessionRequest {
                request_id: None,
                collaboration: leveler_local_transport::CollaborationMode::Chat,
                workspace: leveler_local_transport::CreateWorkspaceSelection::None,
                goal: "polish this sentence".into(),
                model: None,
                mode: WirePermissionProfile::Assisted,
                permission_contract: None,
                approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            })
            .await
            .unwrap();
        assert!(bootstrap.session.repository.is_none());
        assert!(!runtime.has_primary_workspace());
        let db = app.open_database().await.unwrap();
        assert!(
            leveler_storage::SessionRepository::new(&db)
                .get(&bootstrap.session.id)
                .await
                .unwrap()
                .unwrap()
                .repository
                .is_none()
        );
        let mut events = runtime.subscribe_session(&bootstrap.session.id);
        runtime
            .send(ClientCommand::RunUserShell {
                session_id: bootstrap.session.id.clone(),
                command: "printf forbidden".into(),
            })
            .await
            .unwrap();
        let mut denied = false;
        while let Ok(event) = events.try_recv() {
            if let RuntimeEvent::TurnFailed { .. } | RuntimeEvent::Notification { .. } = event {
                denied = true;
            }
            assert!(!matches!(event, RuntimeEvent::UserShellStarted { .. }));
        }
        assert!(
            denied,
            "workspace-less direct user shell must report refusal"
        );
        bootstrap.session.id
    };
    let app = Arc::new(Application::assemble(make_layout()).unwrap());
    let runtime = InProcessRuntimeClient::new(
        app,
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
    );
    let restored = runtime.snapshot(&id).await.unwrap();
    assert!(restored.repository.is_none());
    assert!(restored.branch.is_none());
}

#[tokio::test]
async fn managed_workspace_is_created_by_first_turn_and_restored_by_session_id() {
    use leveler_test_support::{MockResponse, MockServer};
    let invocation = |id: &str, command: &str, background: bool| {
        let arguments =
            serde_json::json!({"command": command, "background": background}).to_string();
        let call = serde_json::json!({
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "id": id, "type": "function",
                "function": {"name": "command", "arguments": arguments},
            }]}}]
        })
        .to_string();
        let finish = serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}).to_string();
        MockResponse::sse(&[&call, &finish])
    };
    let command = if cfg!(windows) {
        r"echo managed-output>outputs\result.txt"
    } else {
        "echo managed-output > outputs/result.txt"
    };
    let chunk =
        serde_json::json!({"choices":[{"index":0,"delta":{"content":"done"} }]}).to_string();
    let finish =
        serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}).to_string();
    let server = MockServer::start(vec![
        invocation("call_background", command, true),
        invocation("call_foreground", command, false),
        MockResponse::sse(&[&chunk, &finish]),
    ])
    .await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
    let home = leveler_core::LevelerHome::from_root(tmp.path().join("home"));
    let open = || {
        InProcessRuntimeClient::new(
            Arc::new(
                Application::assemble(Layout::no_workspace(
                    home.clone(),
                    Some(tmp.path().join("configs")),
                ))
                .unwrap(),
            ),
            ModelRef::new("mock", "m"),
            PermissionProfile::Assisted,
            false,
        )
    };
    let documents = tmp.path().join("Documents");
    let base = documents.join("Leveler");
    let runtime = open();
    let request = CreateSessionRequest {
        request_id: Some(CommandId::new("managed-chat-create")),
        collaboration: leveler_local_transport::CollaborationMode::Chat,
        workspace: serde_json::from_value(serde_json::json!({"kind": "managed", "base": base}))
            .unwrap(),
        goal: "managed chat".into(),
        model: None,
        mode: WirePermissionProfile::Assisted,
        permission_contract: None,
        approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
    };
    let first = runtime.create_session(request.clone()).await.unwrap();
    let id = first.session.id;
    assert!(first.session.repository.is_none());
    assert!(!documents.exists());
    let mut retry = request;
    retry.workspace = serde_json::from_value(serde_json::json!({
        "kind": "managed",
        "base": tmp.path().join("changed-preference"),
    }))
    .unwrap();
    let retry = runtime.create_session(retry).await.unwrap();
    assert_eq!(retry.session.id, id);
    assert!(
        !base.exists(),
        "blank drafts leave no visible workspace directory"
    );

    let mut events = runtime.subscribe_session(&id);
    runtime
        .deliver(submission("managed-chat-input", &id, "Hello"))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { error, .. } => panic!("managed chat failed: {error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let state = serde_json::to_value(runtime.snapshot(&id).await.unwrap()).unwrap();
    let workspace = std::path::PathBuf::from(state["execution_workspace"].as_str().unwrap());
    assert!(workspace.starts_with(std::fs::canonicalize(&base).unwrap()));
    assert_eq!(
        workspace.file_name().unwrap().to_str().unwrap(),
        format!("chat-{id}")
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("outputs/result.txt"))
            .unwrap()
            .trim(),
        "managed-output",
    );
    let requests = server.request_bodies().await;
    assert!(requests[0].contains("deliverables under outputs/"));
    assert!(
        requests[1].contains("supports foreground commands"),
        "{requests:?}"
    );
    assert!(!tmp.path().join("changed-preference").exists());
    drop(runtime);
    let restored = open().snapshot(&id).await.unwrap();
    assert!(restored.repository.is_none());
    assert_eq!(
        serde_json::to_value(restored).unwrap()["execution_workspace"],
        state["execution_workspace"]
    );
}

#[tokio::test]
async fn no_workspace_chat_uses_the_existing_runtime_and_restores_answer_and_terminal() {
    use leveler_test_support::{MockResponse, MockServer};
    let chunk = serde_json::json!({"choices":[{"index":0,"delta":{"content":"这段文字已润色。"}}]})
        .to_string();
    let finish =
        serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}).to_string();
    let server = MockServer::start_one(MockResponse::sse(&[&chunk, &finish])).await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
    let home = leveler_core::LevelerHome::from_root(tmp.path().join("home"));
    let make_layout = || Layout::no_workspace(home.clone(), Some(tmp.path().join("configs")));
    let id = {
        let app = Arc::new(
            Application::assemble(make_layout())
                .unwrap()
                // This test's contract is the chat terminal (`TurnAnswered`),
                // so the session is explicitly a chat session.
                .with_collaboration(leveler_agent::CollaborationMode::Chat),
        );
        let runtime = InProcessRuntimeClient::new(
            app.clone(),
            ModelRef::new("mock", "m"),
            PermissionProfile::Assisted,
            false,
        );
        let id = app
            .create_session(&ModelRef::new("mock", "m"), "润色")
            .await
            .unwrap();
        let mut events = runtime.subscribe_session(&id);
        runtime
            .deliver(submission("no-workspace-chat", &id, "帮我润色这段文字"))
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match events.recv().await.unwrap() {
                    RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted => break,
                    RuntimeEvent::TurnFailed { error, .. } => {
                        panic!("no-workspace chat failed: {error}")
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("existing runtime must publish its terminal");
        let snapshot = runtime.snapshot(&id).await.unwrap();
        assert!(snapshot.repository.is_none());
        assert!(snapshot.task_terminal.is_some());
        id
    };
    let app = Arc::new(Application::assemble(make_layout()).unwrap());
    let runtime = InProcessRuntimeClient::new(
        app,
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
    );
    let restored = runtime.snapshot(&id).await.unwrap();
    assert!(restored.repository.is_none());
    assert_eq!(
        restored.task_status,
        Some(leveler_client_protocol::UiTaskStatus::Answered)
    );
    assert!(restored.task_terminal.is_some());
    assert!(restored.messages.iter().any(|message| {
        serde_json::to_string(message)
            .unwrap()
            .contains("这段文字已润色")
    }));
}

#[tokio::test]
async fn a_repository_source_refuses_explicit_no_workspace_creation() {
    let (_tmp, app, runtime, _) = build_client().await;
    let result = runtime
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::None,
            goal: "must not inherit repository".into(),
            model: None,
            mode: WirePermissionProfile::FullAccess,
            permission_contract: None,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
        })
        .await;
    assert!(
        matches!(result, Err(ClientError::Runtime(message)) if message.contains("no-workspace runtime source"))
    );
    let bootstrap = runtime
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            goal: "legacy repository task".into(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
        })
        .await
        .unwrap();
    assert_eq!(
        bootstrap.session.repository.as_deref(),
        app.layout
            .primary_workspace()
            .map(|path| path.to_str().unwrap())
    );
}

#[tokio::test]
async fn no_workspace_global_query_does_not_create_an_empty_source_store() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), "http://127.0.0.1:9");
    let home = leveler_core::LevelerHome::from_root(tmp.path().join("home"));
    let layout = Layout::no_workspace(home, Some(tmp.path().join("configs")));
    let database_path = layout.database_path();
    let app = Arc::new(Application::assemble(layout).unwrap());
    let runtime = InProcessRuntimeClient::new(
        app,
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
    );
    let requester = SessionId::new("global-discovery");
    let mut events = runtime.subscribe_session(&requester);
    assert!(!database_path.exists());
    assert!(
        runtime
            .task_statuses(std::slice::from_ref(&requester))
            .await
            .is_err()
    );
    assert!(!database_path.exists());
    runtime
        .send(ClientCommand::QueryGlobalTasks {
            requester_session_id: requester,
            query_id: "empty".into(),
            include_archived: false,
        })
        .await
        .unwrap();
    let index = match events.recv().await.unwrap() {
        RuntimeEvent::GlobalTasksLoaded { index, .. } => index,
        other => panic!("unexpected discovery event: {other:?}"),
    };
    assert!(index.tasks.is_empty());
    assert!(index.source_errors.is_empty());
    assert!(!database_path.exists());
}

#[tokio::test]
async fn task_statuses_return_only_requested_rows_in_batch_order() {
    let (_tmp, app, client, _unrequested) = build_client().await;
    let db = app.open_database().await.unwrap();
    let sessions = SessionRepository::new(&db);
    let mut ids = Vec::new();
    for _ in 0..leveler_local_transport::MAX_TASK_STATUS_IDS {
        let row = leveler_storage::SessionRecord::without_workspace(
            "idle",
            "mock/m",
            leveler_core::now(),
        );
        sessions.create(&row).await.unwrap();
        ids.push(SessionId::new(row.id));
    }
    ids.reverse();
    let rows = client.task_statuses(&ids).await.unwrap();
    assert_eq!(
        rows,
        ids.into_iter()
            .map(|id| (id, leveler_client_protocol::UiTaskStatus::Idle))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn diagnostics_query_answers_with_typed_findings_and_no_provider_call() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), "http://127.0.0.1:9");
    let home = leveler_core::LevelerHome::from_root(tmp.path().join("home"));
    let layout = Layout::no_workspace(home, Some(tmp.path().join("configs")));
    let app = Arc::new(Application::assemble(layout).unwrap());
    let runtime = InProcessRuntimeClient::new(
        app,
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
    );
    let requester = SessionId::new("diagnostics");
    let mut events = runtime.subscribe_session(&requester);
    let query = CommandId::generate();
    runtime
        .send(ClientCommand::QueryDiagnostics {
            requester_session_id: requester.clone(),
            query_id: query.clone(),
            locale: None,
        })
        .await
        .unwrap();
    let report = match events.recv().await.unwrap() {
        RuntimeEvent::DiagnosticsLoaded {
            requester_session_id,
            query_id,
            report,
        } => {
            assert_eq!(requester_session_id, requester);
            assert_eq!(query_id, query);
            report
        }
        other => panic!("unexpected diagnostics event: {other:?}"),
    };
    assert!(!report.generated_at.is_empty());
    // The shared check core ran: config, provider credentials, sandbox and
    // MCP presence are all typed findings, not prose.
    for id in [
        leveler_client_protocol::finding_id::CONFIG_PROVIDERS,
        leveler_client_protocol::finding_id::CONFIG_MODELS,
        leveler_client_protocol::finding_id::PROVIDER_API_KEY,
        leveler_client_protocol::finding_id::SANDBOX_CAPABILITY,
        leveler_client_protocol::finding_id::MCP_CONNECTION,
    ] {
        assert!(
            report.findings.iter().any(|finding| finding.id == id),
            "missing {id}: {:?}",
            report.findings
        );
    }
    for finding in &report.findings {
        assert!(!finding.id.contains(' '), "ids are stable machine keys");
        assert!(!finding.checked_at.is_empty());
        assert!(
            !finding.evidence.join(" ").contains("sk-live"),
            "no secret may appear in diagnostics"
        );
    }
}

#[tokio::test]
async fn settings_require_observed_versions_and_completed_retries_remain_idempotent() {
    let (_tmp, app, client, session_id) = build_client().await;
    let command = ClientCommand::RenameSession {
        session_id: session_id.clone(),
        name: "accepted title".into(),
    };
    let original = client.snapshot(&session_id).await.unwrap();
    let mut envelope = CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command: command.clone(),
    };
    assert!(
        client
            .send(command)
            .await
            .unwrap_err()
            .to_string()
            .contains("snapshot version required")
    );
    assert!(
        client
            .deliver(envelope.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("snapshot version required")
    );
    assert_eq!(
        client.snapshot(&session_id).await.unwrap().goal,
        original.goal
    );
    envelope.expected_version = Some(original.last_sequence.unwrap_or(0));
    client.deliver(envelope.clone()).await.unwrap();
    let accepted = client.snapshot(&session_id).await.unwrap();
    assert_eq!(accepted.title.as_deref(), Some("accepted title"));
    assert_eq!(accepted.goal, original.goal);
    client.deliver(envelope.clone()).await.unwrap();
    assert_eq!(
        client.snapshot(&session_id).await.unwrap().last_sequence,
        accepted.last_sequence
    );
    let stale = CommandEnvelope {
        command_id: CommandId::generate(),
        command: ClientCommand::SetThinkingLevel {
            session_id: session_id.clone(),
            level: Some(leveler_model::ThinkingLevel::High),
        },
        ..envelope
    };
    assert!(
        client
            .deliver(stale)
            .await
            .unwrap_err()
            .to_string()
            .contains("version conflict")
    );
    let final_snapshot = client.snapshot(&session_id).await.unwrap();
    assert_eq!(final_snapshot.last_sequence, accepted.last_sequence);
    let db = app.open_database().await.unwrap();
    assert_eq!(
        leveler_storage::SessionRepository::new(&db)
            .thinking(&session_id)
            .await
            .unwrap(),
        None
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_socket_clients_cannot_replace_settings_from_one_snapshot() {
    let (tmp, app, runtime, session_id) = build_client().await;
    let path = tmp.path().join("versioned-runtime.sock");
    let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(server.serve(shutdown.clone()));
    let left = LocalSocketRuntimeClient::connect(&path).await.unwrap();
    let right = LocalSocketRuntimeClient::connect(&path).await.unwrap();
    let observed = left.snapshot(&session_id).await.unwrap();
    let missing = CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command: ClientCommand::RenameSession {
            session_id: session_id.clone(),
            name: "missing-version-must-not-apply".into(),
        },
    };
    assert!(left.deliver(missing).await.is_err());
    assert_eq!(
        right.snapshot(&session_id).await.unwrap().goal,
        observed.goal
    );
    let envelope = |name: &str| CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: session_id.clone(),
        expected_version: Some(observed.last_sequence.unwrap_or(0)),
        issued_at: leveler_core::now().to_rfc3339(),
        command: ClientCommand::RenameSession {
            session_id: session_id.clone(),
            name: name.into(),
        },
    };
    let a = envelope("socket-left");
    let b = envelope("socket-right");
    let (a_result, b_result) = tokio::join!(left.deliver(a.clone()), right.deliver(b.clone()));
    assert_eq!(
        usize::from(a_result.is_ok()) + usize::from(b_result.is_ok()),
        1
    );
    let (winner, loser) = if a_result.is_ok() {
        (&a, b_result.unwrap_err())
    } else {
        (&b, a_result.unwrap_err())
    };
    assert!(loser.to_string().contains("version conflict"), "{loser:?}");
    let fresh = right.snapshot(&session_id).await.unwrap();
    let ClientCommand::RenameSession { name, .. } = &winner.command else {
        unreachable!()
    };
    assert_eq!(fresh.title.as_deref(), Some(name.as_str()));
    assert!(fresh.last_sequence.unwrap_or(0) > observed.last_sequence.unwrap_or(0));
    left.deliver(winner.clone()).await.unwrap();
    assert_eq!(
        right.snapshot(&session_id).await.unwrap().last_sequence,
        fresh.last_sequence
    );
    let db = app.open_database().await.unwrap();
    assert_eq!(
        leveler_storage::SessionRepository::new(&db)
            .get(&session_id)
            .await
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some(name.as_str())
    );
    drop(left);
    drop(right);
    shutdown.cancel();
    task.await.unwrap().unwrap();
}

/// A production delivery envelope for a session-management command must bind
/// to the session the command targets, not to the client's current session.
/// The Sessions view manages stored sessions; the runtime rejects a mismatch
/// before dispatch, which previously made archive/unarchive of any other
/// session a silent no-op.
#[test]
fn delivered_unarchive_restores_a_stored_session() {
    leveler_test_support::bounded_test(
        "delivered_unarchive_restores_a_stored_session",
        leveler_test_support::DEFAULT_TEST_TIMEOUT,
        delivered_unarchive_restores_a_stored_session_body,
    );
}

async fn delivered_unarchive_restores_a_stored_session_body() {
    let (_tmp, app, client, session_id) = build_client().await;
    let db = app.open_database().await.unwrap();
    let sessions = SessionRepository::new(&db);
    let envelope = |command: ClientCommand| CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: session_id.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command,
    };

    client
        .deliver(envelope(ClientCommand::ArchiveSession {
            session_id: session_id.clone(),
        }))
        .await
        .unwrap();
    assert!(
        sessions.list().await.unwrap().is_empty(),
        "the archived session left the default list"
    );
    assert!(
        sessions.get(&session_id).await.unwrap().is_some(),
        "archive did not delete the session"
    );

    client
        .deliver(envelope(ClientCommand::UnarchiveSession {
            session_id: session_id.clone(),
        }))
        .await
        .unwrap();
    assert!(
        sessions
            .list()
            .await
            .unwrap()
            .iter()
            .any(|record| record.id == session_id.as_str()),
        "unarchive restored the session to the default list"
    );
}

/// A checkpoint must cut both the active messages and the history replayed
/// over them. Then a new turn and a new client both see that same prefix.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_restore_keeps_one_conversation_through_resync_and_resume() {
    use leveler_client_protocol::UiSessionSnapshot;
    use leveler_test_support::{MockResponse, MockServer};

    fn answer(content: &str) -> MockResponse {
        let chunk = serde_json::json!({
            "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
        });
        MockResponse::sse(&[&chunk.to_string()])
    }

    fn texts(snapshot: &UiSessionSnapshot) -> Vec<&str> {
        snapshot
            .messages
            .iter()
            .map(|msg| msg.text.as_str())
            .collect()
    }

    fn replies(entries: &[leveler_client_protocol::UiHistoryEntry]) -> Vec<&str> {
        entries
            .iter()
            .filter_map(|entry| match &entry.event {
                RuntimeEvent::AssistantTextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect()
    }

    async fn next(
        events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        accepts: impl Fn(&RuntimeEvent) -> bool,
    ) -> RuntimeEvent {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                if accepts(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("expected runtime event")
    }

    let second_answer = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![
        answer("retained answer"),
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"abandoned answer\"}}]}\n\n"
                .into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: second_answer.clone(),
        },
        answer("replacement answer"),
    ])
    .await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
    let layout = || {
        Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        )
    };
    let runtime = |app| {
        InProcessRuntimeClient::new(
            app,
            ModelRef::new("mock", "m"),
            PermissionProfile::Assisted,
            false,
        )
    };
    let app = Arc::new(Application::assemble(layout()).unwrap());
    let client = runtime(app.clone());
    let opened = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "restore history".into(),
            model: None,
            mode: WirePermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap();
    let id = opened.session.id;
    let mut events = client.subscribe_session(&id);
    let submit = |content: &str| ClientCommand::SubmitMessage {
        session_id: id.clone(),
        content: content.into(),
        attachments: vec![],
    };
    client.send(submit("retained question")).await.unwrap();
    next(&mut events, |event| {
        matches!(event, RuntimeEvent::TurnAnswered)
    })
    .await;
    let early_checkpoint = client.snapshot(&id).await.unwrap().checkpoints[0]
        .id
        .clone();
    client.send(submit("abandoned question")).await.unwrap();
    next(&mut events, |event| {
        matches!(event, RuntimeEvent::AssistantTextDelta { delta, .. } if delta == "abandoned answer")
    }).await;
    let busy_restore = client
        .send(ClientCommand::RestoreCheckpoint {
            session_id: id.clone(),
            checkpoint_id: early_checkpoint,
        })
        .await;
    second_answer.notify_one();
    assert!(
        busy_restore.is_err(),
        "a live turn must keep its transcript lease"
    );
    next(&mut events, |event| {
        matches!(event, RuntimeEvent::TurnAnswered)
    })
    .await;
    let before = client.snapshot(&id).await.unwrap();
    assert_eq!(
        texts(&before),
        [
            "retained question",
            "retained answer",
            "abandoned question",
            "abandoned answer"
        ]
    );
    let checkpoint = before.checkpoints.last().unwrap();
    assert_eq!(checkpoint.ordinal, 2);
    let db = app.open_database().await.unwrap();
    // Model the durable side of a turn interrupted after a tool result was
    // recorded in the event log, but before its message exchange was saved.
    // Ordinary continuation repairs this gap. A checkpoint abandons the turn.
    let interrupted = TurnRepository::new(&db)
        .start(&id, "chat", None, leveler_core::now())
        .await
        .unwrap();
    let interrupted = leveler_core::TurnId::new(interrupted.id);
    let event_repo = leveler_storage::EventRepository::new(&db);
    for event in [
        leveler_engine::EngineEvent::TurnStarted {
            turn_id: interrupted.clone(),
            kind: leveler_engine::TurnKind::Chat,
        },
        leveler_engine::EngineEvent::ToolCallStarted {
            call_id: "abandoned-tool".into(),
            name: "read".into(),
            arguments: r#"{"path":"ignored-fixture.txt"}"#.into(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: Some(1),
        },
        leveler_engine::EngineEvent::ToolCallFinished {
            call_id: "abandoned-tool".into(),
            name: "read".into(),
            is_error: false,
            preview: "abandoned tool result".into(),
            agent_id: None,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
    ] {
        let (tag, payload) = event.to_row().unwrap();
        event_repo
            .append(&id, Some(&interrupted), &tag, &payload, leveler_core::now())
            .await
            .unwrap();
    }
    TurnRepository::new(&db)
        .finish(&interrupted, "interrupted", leveler_core::now())
        .await
        .unwrap();
    client
        .send(ClientCommand::RestoreCheckpoint {
            session_id: id.clone(),
            checkpoint_id: checkpoint.id.clone(),
        })
        .await
        .unwrap();
    let RuntimeEvent::SessionOpened { session: restored } = next(&mut events, |event| {
        matches!(event, RuntimeEvent::SessionOpened { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(restored.id, id);
    assert_eq!(texts(&restored), ["retained question", "retained answer"]);
    assert_eq!(
        restored
            .messages
            .iter()
            .map(|msg| msg.ordinal)
            .collect::<Vec<_>>(),
        [Some(0), Some(1)]
    );
    let rows = leveler_storage::MessageRepository::new(&db)
        .load(&id)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "durable transcript after restore: {rows:?}");
    let history = restored.history.expect("restored runtime history");
    assert_eq!(
        replies(&history.entries),
        ["retained answer"],
        "history must honor the checkpoint"
    );
    let replay = app
        .resume_session(
            &id,
            Arc::new(leveler_execution::AutoApprove),
            &mut |_| {},
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(replay.final_text, "retained answer");
    assert_eq!(
        server.request_count(),
        2,
        "a committed answer never drives the model again"
    );

    // A delayed event recording for the old turn is still a journal fact.
    // Its association with that abandoned turn must survive sequence advance.
    let (tag, payload) = (leveler_engine::EngineEvent::AssistantMessage {
        text: "abandoned late answer".into(),
        reasoning: Vec::new(),
    })
    .to_row()
    .unwrap();
    event_repo
        .append(&id, Some(&interrupted), &tag, &payload, leveler_core::now())
        .await
        .unwrap();
    client.send(submit("replacement question")).await.unwrap();
    next(&mut events, |event| {
        matches!(event, RuntimeEvent::TurnAnswered)
    })
    .await;
    let requests = server.request_bodies().await;
    let request: serde_json::Value = serde_json::from_str(requests.last().unwrap()).unwrap();
    assert!(
        !request["messages"].to_string().contains("abandoned-tool"),
        "crash repair must not reappend an exchange from a rolled-back turn"
    );
    let messages = request["messages"].as_array().unwrap();
    let context: Vec<_> = messages
        .iter()
        .filter(|msg| msg["role"] != "system")
        .filter_map(|msg| msg["content"].as_str())
        .collect();
    assert!(context.contains(&"retained question"), "{context:?}");
    assert!(context.contains(&"retained answer"), "{context:?}");
    assert!(context.contains(&"replacement question"), "{context:?}");
    assert!(
        !context.iter().any(|text| text.contains("abandoned")),
        "{context:?}"
    );

    drop(events);
    drop(client);
    drop(db);
    drop(app);
    let resumed = runtime(Arc::new(Application::assemble(layout()).unwrap()));
    let snapshot = resumed.snapshot(&id).await.unwrap();
    assert_eq!(
        texts(&snapshot),
        [
            "retained question",
            "retained answer",
            "replacement question",
            "replacement answer"
        ]
    );
    let mut events = resumed.subscribe_session(&id);
    let query = CommandId::generate();
    resumed
        .send(ClientCommand::QuerySessionHistory {
            session_id: id.clone(),
            query_id: Some(query.clone()),
        })
        .await
        .unwrap();
    let RuntimeEvent::SessionHistoryLoaded { entries, .. } = next(&mut events, |event| {
        matches!(event, RuntimeEvent::SessionHistoryLoaded { query_id: Some(actual), .. } if actual == &query)
    }).await else {
        unreachable!()
    };
    assert_eq!(replies(&entries), ["retained answer", "replacement answer"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_restore_failure_keeps_messages_and_can_retry() {
    let (tmp, app, client, id) = build_client().await;
    client
        .send(ClientCommand::SubmitMessage {
            session_id: id.clone(),
            content: "input to retain on failure".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    settle_background_turns(&app, &client, &[&id]).await;
    let db = app.open_database().await.unwrap();
    let messages = leveler_storage::MessageRepository::new(&db);
    let before = messages.load(&id).await.unwrap();
    assert!(!before.is_empty());
    let snapshot = client.snapshot(&id).await.unwrap();
    let checkpoint_id = snapshot.checkpoints.first().unwrap().id.clone();
    assert_eq!(snapshot.checkpoints[0].ordinal, 0);

    let fault = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(
            Layout::from_parts(
                tmp.path().to_path_buf(),
                tmp.path().join("configs"),
                tmp.path().join("state"),
            )
            .database_path(),
        ),
    )
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER restore_fault BEFORE INSERT ON events \
         WHEN NEW.type = 'context_snapshot' \
         BEGIN SELECT RAISE(ABORT, 'restore fixture failure'); END",
    )
    .execute(&fault)
    .await
    .unwrap();
    let restore = || ClientCommand::RestoreCheckpoint {
        session_id: id.clone(),
        checkpoint_id: checkpoint_id.clone(),
    };
    let mut events = client.subscribe_session(&id);
    client.send(restore()).await.unwrap();
    assert_eq!(
        messages.load(&id).await.unwrap(),
        before,
        "the transcript must survive a failed epoch write"
    );
    let failed: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(
        failed.iter().any(|event| matches!(
            event,
            RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Error,
                ..
            }
        )),
        "{failed:?}"
    );
    assert!(
        !failed
            .iter()
            .any(|event| matches!(event, RuntimeEvent::SessionOpened { .. })),
        "{failed:?}"
    );
    sqlx::query("DROP TRIGGER restore_fault")
        .execute(&fault)
        .await
        .unwrap();
    client.send(restore()).await.unwrap();
    assert!(messages.load(&id).await.unwrap().is_empty());
    assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
        matches!(event, RuntimeEvent::SessionOpened { session } if session.messages.is_empty())
    }));
}
