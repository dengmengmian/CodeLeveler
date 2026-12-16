//! Model switching is an optimistic-concurrency setting edit.
//!
//! A switch carries the event-log version the client last observed. The runtime
//! must apply it only when its observed view is current, and the switch is not
//! a success until the runtime's own row says so. This file pins the runtime
//! half of that contract while a turn is running (the client half is the TUI
//! reducer's).

#[path = "support/observed_command.rs"]
mod observed_command;
use observed_command::ObservedSettings;

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, CommandEnvelope, InteractiveRuntimeClient, RuntimeEvent, UiSessionSnapshot,
};
use leveler_core::{CommandId, SessionId};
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
    isolate_global_config();
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    std::fs::write(
        root.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n\
             retry:\n  max_attempts: 1\n  initial_backoff_ms: 10\n  max_backoff_ms: 10\n"
        ),
    )
    .unwrap();
    for (id, provider_model) in [("m", "model-m"), ("other", "model-other")] {
        std::fs::write(
            root.join(format!("configs/models/{id}.yaml")),
            format!(
                r#"
id: {id}
provider: mock
model_id: {provider_model}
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
"#
            ),
        )
        .unwrap();
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    _server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session_id: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    let server = MockServer::start(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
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
    Harness {
        _tmp: tmp,
        _server: server,
        app,
        client,
        session_id,
    }
}

async fn session_model(client: &InProcessRuntimeClient, session_id: &SessionId) -> ModelRef {
    client
        .snapshot(session_id)
        .await
        .unwrap()
        .model
        .expect("a session always names its model")
}

fn observed(snapshot: &UiSessionSnapshot) -> i64 {
    snapshot.last_sequence.unwrap_or(0)
}

/// A switch issued while the turn is streaming — with the view version the
/// client last observed — is applied, and the runtime's row is the proof.
/// The running turn keeps its own config; the switch is for the next turn.
#[tokio::test]
async fn a_switch_issued_while_a_turn_runs_is_persisted() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        MockResponse::Sse {
            body: "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
        },
    ])
    .await;
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "long task".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    // The turn is running once the first delta streams in.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::AssistantTextDelta { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the turn starts streaming");

    // The client observed this view version before issuing the switch.
    let view = observed(&harness.client.snapshot(&harness.session_id).await.unwrap());
    harness
        .client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: harness.session_id.clone(),
            expected_version: Some(view),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SelectModel {
                session_id: harness.session_id.clone(),
                model: ModelRef::new("mock", "other"),
            },
        })
        .await
        .expect("a switch from the current view is applied while the turn runs");

    // The runtime row is the switch's proof: it persisted while the turn ran.
    let db = harness.app.open_database().await.unwrap();
    let settings = leveler_storage::SessionRepository::new(&db)
        .settings_snapshot(&harness.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        settings.session.model.as_deref(),
        Some("mock/other"),
        "the switch is persisted while the turn runs"
    );

    release.notify_waiters();
}

/// After a live switch, the next turn's real provider request names the new
/// model. This is the only proof of "the switch took effect" — a UI label or a
/// command receipt is not.
#[tokio::test]
async fn the_next_turn_after_a_live_switch_uses_the_new_model() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        MockResponse::Sse {
            body: "data: {\"choices\":[{\"delta\":{\"content\":\"second\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
        },
    ])
    .await;
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "first".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::AssistantTextDelta { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the first turn starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the live switch is applied");
    release.notify_waiters();
    // Let the first turn settle before the next submission.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the first turn completes");

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "second".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the second turn completes");

    let bodies = harness._server.request_bodies().await;
    assert!(
        bodies.len() >= 2,
        "two turns mean two provider requests: {bodies:?}"
    );
    assert!(
        bodies[0].contains("\"model\":\"model-m\""),
        "the running turn keeps the model it started with: {}",
        bodies[0]
    );
    assert!(
        bodies[1].contains("\"model\":\"model-other\""),
        "the next turn uses the switched model: {}",
        bodies[1]
    );
}

/// A switch issued against a view the session has already moved past must be
/// refused without applying — the client resyncs rather than overwriting a
/// change it never saw.
#[tokio::test]
async fn a_switch_issued_against_a_stale_view_is_refused() {
    let harness = harness(vec![]).await;
    let stale = observed(&harness.client.snapshot(&harness.session_id).await.unwrap());

    // Another writer moves the settings view past the client's observation.
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionRepository::new(&db)
        .rename(
            &harness.session_id,
            "renamed elsewhere",
            leveler_core::now(),
        )
        .await
        .unwrap();

    let error = harness
        .client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: harness.session_id.clone(),
            expected_version: Some(stale),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SelectModel {
                session_id: harness.session_id.clone(),
                model: ModelRef::new("mock", "other"),
            },
        })
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("version conflict"),
        "a stale switch is a version conflict: {error}"
    );
    assert_eq!(
        session_model(&harness.client, &harness.session_id).await,
        ModelRef::new("mock", "m"),
        "the refused switch was never applied"
    );
}

/// The resynced client retries the same intent with its new observed version
/// and it succeeds; the switch itself was never invalid.
#[tokio::test]
async fn a_resynced_switch_applies() {
    let harness = harness(vec![]).await;
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionRepository::new(&db)
        .rename(
            &harness.session_id,
            "renamed elsewhere",
            leveler_core::now(),
        )
        .await
        .unwrap();

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .unwrap();
    assert_eq!(
        session_model(&harness.client, &harness.session_id).await,
        ModelRef::new("mock", "other")
    );
}
