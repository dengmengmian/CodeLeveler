//! R8: one session handed between clients (convergence plan phase 7).
//!
//! The runtime contract says task facts come only from canonical events and
//! snapshots: closing one client must not change them, a second client must
//! see the same session state, and handing the session over must not
//! re-execute anything. These tests drive the real transport (a Unix socket
//! server standing in for a detached TUI/daemon) plus the in-process client
//! the Web layer uses, over ONE session.

#![cfg(unix)]

use std::sync::Arc;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, CommandEnvelope, InteractiveRuntimeClient, MessageId,
    PermissionProfile as WirePermissionProfile, RuntimeEvent, UiMessage, UiMessageKind,
};
use leveler_core::{CommandId, SessionId};
use leveler_execution::PermissionProfile;
use leveler_local_transport::{CreateSessionRequest, LocalSocketRuntimeClient, LocalSocketServer};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{MessageRepository, SessionRepository, TurnRepository};
use tokio_util::sync::CancellationToken;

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

struct Harness {
    _tmp: tempfile::TempDir,
    app: Arc<Application>,
    runtime: Arc<InProcessRuntimeClient>,
    socket: std::path::PathBuf,
}

async fn harness() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    // Unreachable model endpoint: these tests assert transport/relay facts
    // (messages, snapshots, event routing), never model output.
    write_config(tmp.path(), "http://127.0.0.1:9");
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let runtime = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        ModelRef::new("mock", "m"),
        PermissionProfile::Assisted,
        false,
    ));
    let socket = tmp.path().join("relay.sock");
    Harness {
        _tmp: tmp,
        app,
        runtime,
        socket,
    }
}

/// Cancel the in-flight turn on `session` and wait until none are running.
///
/// These tests use an unreachable model on purpose: they assert transport
/// and relay facts, never model output. A `Safe` connect failure retries with
/// backoff before it emits `TurnFailed`, so waiting for a terminal event would
/// take the whole retry budget. Cancel is the way a test that does not own the
/// model round drains it.
async fn cancel_inflight_turn(h: &Harness, session: &SessionId) {
    let db = h.app.open_database().await.unwrap();
    let repo = TurnRepository::new(&db);
    for _ in 0..400 {
        if !repo.list(session).await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    h.runtime
        .send(ClientCommand::CancelCurrentTurn {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    for _ in 0..400 {
        if repo.list_running(None).await.unwrap().is_empty() && !h.runtime.has_live_turn(session) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("a background turn never reached a terminal state after cancellation");
}

async fn wait_for_message(app: &Application, session: &SessionId, needle: &str, label: &str) {
    let db = app.open_database().await.unwrap();
    for _ in 0..100 {
        let payloads = MessageRepository::new(&db).load(session).await.unwrap();
        if payloads.iter().any(|p| p.contains(needle)) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("{label}: {needle:?} never reached the transcript");
}

/// Wait until the session row itself carries `status`.
///
/// The two snapshots below are two reads at two instants, so comparing them
/// across a transition in flight reports a fork that never happened. The
/// `created → running` write is the turn's own first act (`engine.start_task`),
/// which lands *after* the `UserMessageAdded` both clients wait for — so the
/// turn has to be observed as started before the comparison means anything.
async fn wait_for_session_status(h: &Harness, session: &SessionId, status: &str) {
    let db = h.app.open_database().await.unwrap();
    let repo = SessionRepository::new(&db);
    for _ in 0..400 {
        let reached = repo
            .get(session)
            .await
            .unwrap()
            .is_some_and(|record| record.status.as_str() == status);
        if reached {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("session {session} never reached status {status:?}");
}

/// The core relay property: client A creates a session and speaks, A goes
/// away entirely (socket closed, server shut down), then client B attaches to
/// the SAME session and sees A's work from the snapshot — no replay, no loss,
/// and B can carry the session forward.
#[tokio::test]
async fn a_session_survives_its_first_client_and_carries_to_the_next() {
    let h = harness().await;

    // ── client A: a detached TUI over the socket transport ───────────────
    let server_a = LocalSocketServer::bind(&h.socket, h.runtime.clone())
        .await
        .unwrap();
    let shutdown_a = CancellationToken::new();
    let task_a = tokio::spawn(server_a.serve(shutdown_a.clone()));
    let client_a = LocalSocketRuntimeClient::connect(&h.socket).await.unwrap();

    let bootstrap = client_a
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "relay across clients".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let session = bootstrap.session.id.clone();

    client_a
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "FROM_CLIENT_A".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_message(&h.app, &session, "FROM_CLIENT_A", "client A").await;

    let snapshot_a = client_a.snapshot(&session).await.unwrap();
    let a_message_count = snapshot_a.messages.len();
    assert!(
        snapshot_a
            .messages
            .iter()
            .any(|m| m.text.contains("FROM_CLIENT_A")),
        "client A must see its own message: {:?}",
        snapshot_a.messages
    );

    // ── A disappears mid-turn: connection dropped AND server torn down ───
    drop(client_a);
    shutdown_a.cancel();
    let _ = task_a.await;

    // The task fact outlives the client that created it. The unreachable
    // model retries with backoff rather than failing the turn immediately;
    // cancel that retry so B can start a new turn on the same session.
    let db = h.app.open_database().await.unwrap();
    let after_disconnect = MessageRepository::new(&db).load(&session).await.unwrap();
    assert!(
        after_disconnect.iter().any(|p| p.contains("FROM_CLIENT_A")),
        "closing a client must not erase the session's messages"
    );
    cancel_inflight_turn(&h, &session).await;

    // ── client B: a fresh socket server + connection, same runtime ───────
    let socket_b = h.socket.with_extension("b");
    let server_b = LocalSocketServer::bind(&socket_b, h.runtime.clone())
        .await
        .unwrap();
    let shutdown_b = CancellationToken::new();
    let task_b = tokio::spawn(server_b.serve(shutdown_b.clone()));
    let client_b = LocalSocketRuntimeClient::connect(&socket_b).await.unwrap();

    let snapshot_b = client_b.snapshot(&session).await.unwrap();
    assert_eq!(
        snapshot_b.messages.len(),
        a_message_count,
        "the handover snapshot must match what A had — no loss, no duplication"
    );
    assert!(
        snapshot_b
            .messages
            .iter()
            .any(|m| m.text.contains("FROM_CLIENT_A")),
        "client B must inherit A's transcript from the snapshot"
    );
    assert_eq!(
        snapshot_b.id, session,
        "the handover must land on the same session"
    );

    // B carries the session forward; A's message is not re-executed.
    client_b
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "FROM_CLIENT_B".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_message(&h.app, &session, "FROM_CLIENT_B", "client B").await;

    let final_messages = MessageRepository::new(&db).load(&session).await.unwrap();
    let a_copies = final_messages
        .iter()
        .filter(|p| p.contains("FROM_CLIENT_A"))
        .count();
    assert_eq!(
        a_copies, 1,
        "handing the session over must not replay client A's message"
    );
    assert!(
        final_messages.iter().any(|p| p.contains("FROM_CLIENT_B")),
        "client B's message must land in the same transcript"
    );

    shutdown_b.cancel();
    let _ = task_b.await;
}

/// Two clients attached at once (a TUI and the Web layer's in-process client)
/// observe the same session facts, and a command from either reaches both —
/// one runtime, one event stream, no per-client state machine.
#[tokio::test]
async fn concurrent_clients_share_one_event_stream_for_the_same_session() {
    let h = harness().await;

    let server = LocalSocketServer::bind(&h.socket, h.runtime.clone())
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(server.serve(shutdown.clone()));
    let socket_client = LocalSocketRuntimeClient::connect(&h.socket).await.unwrap();

    let bootstrap = socket_client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "two clients".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let session = bootstrap.session.id.clone();

    // The Web-side client subscribes to the very same session.
    let mut in_process_events = h.runtime.subscribe_session(&session);
    let mut socket_events = socket_client.subscribe_session(&session);

    // A command issued over the socket must be observable by BOTH clients.
    socket_client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "SHARED_FACT".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();

    async fn wait_for_user_message(
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        needle: &str,
        who: &str,
    ) {
        let deadline = std::time::Duration::from_secs(5);
        let found = tokio::time::timeout(deadline, async {
            loop {
                match rx.recv().await {
                    Ok(RuntimeEvent::UserMessageAdded { message })
                        if message.text.contains(needle) =>
                    {
                        return true;
                    }
                    Ok(_) => continue,
                    Err(_) => return false,
                }
            }
        })
        .await;
        assert!(
            matches!(found, Ok(true)),
            "{who} never observed {needle:?} on the shared session stream"
        );
    }

    wait_for_user_message(&mut socket_events, "SHARED_FACT", "the socket client").await;
    wait_for_user_message(
        &mut in_process_events,
        "SHARED_FACT",
        "the in-process client",
    )
    .await;

    // Both facts the comparison below rests on are written by the SPAWNED turn,
    // not by the staging that emitted the UserMessageAdded both clients just
    // saw: the message row lands when the turn records its initiation, and
    // `running` when it starts the task. The snapshots are two reads at two
    // instants, so without waiting for them to settle the comparison can
    // straddle a write and report a fork that never happened — macOS CI run
    // 35234103251 read 0 messages through the socket and 1 in process, after
    // ubuntu CI run 35229563806 read the same two snapshots across
    // created→running.
    //
    // Do not wait for a terminal: the unreachable model retries with backoff,
    // so the live turn parks in running until the test cancels it.
    wait_for_message(
        &h.app,
        &session,
        "SHARED_FACT",
        "the shared session transcript",
    )
    .await;
    wait_for_session_status(&h, &session, "running").await;

    // Both clients' snapshots agree on the same facts.
    let via_socket = socket_client.snapshot(&session).await.unwrap();
    let via_in_process = h.runtime.snapshot(&session).await.unwrap();
    assert_eq!(
        via_socket.messages.len(),
        via_in_process.messages.len(),
        "the two clients disagree on the transcript length — state has forked"
    );
    assert_eq!(via_socket.id, via_in_process.id);
    assert_eq!(
        via_socket.status, via_in_process.status,
        "the two clients disagree on session status — state has forked"
    );

    cancel_inflight_turn(&h, &session).await;
    shutdown.cancel();
    let _ = task.await;
}

/// A steer accepted by the runtime is one identity and one state for every
/// client. One client must not paint a local optimistic row and sell it as the
/// session's truth while another client is shown a different one.
#[tokio::test]
async fn a_steer_has_one_identity_and_state_for_both_clients() {
    let h = harness().await;

    let server = LocalSocketServer::bind(&h.socket, h.runtime.clone())
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(server.serve(shutdown.clone()));
    let socket_client = LocalSocketRuntimeClient::connect(&h.socket).await.unwrap();

    let bootstrap = socket_client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            goal: "shared steer".to_string(),
            model: None,
            mode: WirePermissionProfile::RequestApproval,
            permission_contract: None,
        })
        .await
        .unwrap();
    let session = bootstrap.session.id.clone();

    // Both clients subscribe before the command, so neither can miss it.
    let mut in_process_events = h.runtime.subscribe_session(&session);
    let mut socket_events = socket_client.subscribe_session(&session);

    // Start a turn that stays running: the model endpoint is unreachable, so
    // the turn parks in its retry loop until this test cancels it.
    socket_client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "LONG_TASK".to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_session_status(&h, &session, "running").await;
    wait_for_message(&h.app, &session, "LONG_TASK", "the opening message").await;

    let id = MessageId::new("steer-identity-1");
    socket_client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: session.clone(),
            content: "ADD_ADMIN".to_string(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();

    async fn wait_for_admitted(
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        id: &MessageId,
        who: &str,
    ) -> UiMessage {
        let found = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match rx.recv().await {
                    Ok(RuntimeEvent::InputAdmitted { message }) if message.id == *id => {
                        return message;
                    }
                    Ok(_) => continue,
                    Err(error) => panic!("{who} stream closed before InputAdmitted: {error}"),
                }
            }
        })
        .await;
        match found {
            Ok(message) => message,
            Err(_) => panic!("{who} never observed InputAdmitted for {id}"),
        }
    }

    let via_socket_event = wait_for_admitted(&mut socket_events, &id, "the socket client").await;
    let via_process_event =
        wait_for_admitted(&mut in_process_events, &id, "the runtime client").await;
    assert_eq!(via_socket_event.id, via_process_event.id);
    assert_eq!(via_socket_event.text, "ADD_ADMIN");
    assert_eq!(via_socket_event.kind, Some(UiMessageKind::PendingInput));

    // The snapshot is the second read path. It must carry the same identity
    // and the same text for both clients. The delivery state is a real
    // lifecycle fact, not a frozen one: the model's round may consume the
    // steer between the two reads, so Pending and Delivered are both truthful
    // projections of ONE input. A Cancelled state or a duplicate row would be
    // the defect this asserts against.
    let via_socket = socket_client.snapshot(&session).await.unwrap();
    let via_in_process = h.runtime.snapshot(&session).await.unwrap();
    for (who, snapshot) in [
        ("the socket client", &via_socket),
        ("the runtime client", &via_in_process),
    ] {
        let rows: Vec<_> = snapshot
            .messages
            .iter()
            .filter(|message| message.id == id)
            .collect();
        assert_eq!(
            rows.len(),
            1,
            "{who} projects one row for {id}: {snapshot:?}"
        );
        let row = rows[0];
        assert_eq!(row.text, "ADD_ADMIN");
        assert!(
            matches!(
                row.kind,
                Some(UiMessageKind::PendingInput | UiMessageKind::DeliveredInput)
            ),
            "{who} must project a real input state, got {:?}",
            row.kind
        );
    }
    // The durable journal is the single identity: one row, never cancelled,
    // and delivered exactly once when the transcript carries it.
    let journal_db = h.app.open_database().await.unwrap();
    let journal = leveler_storage::SessionInputRepository::new(&journal_db)
        .load(&session, id.as_str())
        .await
        .unwrap()
        .expect("the steer's journal row exists");
    assert_ne!(journal.state, leveler_storage::SessionInputState::Cancelled);
    if journal.state == leveler_storage::SessionInputState::Consumed {
        assert!(
            journal.ordinal.is_some(),
            "a delivered row records its ordinal"
        );
    }

    cancel_inflight_turn(&h, &session).await;
    shutdown.cancel();
    let _ = task.await;
}

/// An at-least-once retry that crosses the handover (client B re-sends the
/// command id client A already delivered) must not execute twice: idempotency
/// is a runtime fact, not a per-connection one.
#[tokio::test]
async fn a_command_retried_by_the_next_client_is_not_executed_twice() {
    let h = harness().await;
    let session = h
        .app
        .create_session(&ModelRef::new("mock", "m"), "idempotent handover")
        .await
        .unwrap();

    let envelope = CommandEnvelope {
        command_id: CommandId::new("cmd-relay"),
        session_id: session.clone(),
        expected_version: None,
        issued_at: "2026-08-06T00:00:00Z".to_string(),
        command: ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "RETRIED_ACROSS_CLIENTS".to_string(),
            attachments: vec![],
        },
    };

    // Client A delivers it…
    h.runtime.deliver(envelope.clone()).await.unwrap();
    wait_for_message(&h.app, &session, "RETRIED_ACROSS_CLIENTS", "first delivery").await;

    // …the connection drops before A sees the ack, and client B retries the
    // same envelope after taking over.
    let server = LocalSocketServer::bind(&h.socket, h.runtime.clone())
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(server.serve(shutdown.clone()));
    let client_b = LocalSocketRuntimeClient::connect(&h.socket).await.unwrap();
    client_b.deliver(envelope).await.unwrap();

    // Give a duplicate dispatch a chance to land before asserting it did not.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let db = h.app.open_database().await.unwrap();
    let copies = MessageRepository::new(&db)
        .load(&session)
        .await
        .unwrap()
        .iter()
        .filter(|p| p.contains("RETRIED_ACROSS_CLIENTS"))
        .count();
    assert_eq!(
        copies, 1,
        "a command retried after handover must dispatch exactly once"
    );

    // Drain the wait-for-network loop before tearing the runtime down: a
    // background task still driving a turn against a dying Tokio runtime
    // panics on the way out, which reads as a product crash in the test
    // output.
    cancel_inflight_turn(&h, &session).await;
    shutdown.cancel();
    let _ = task.await;
}
