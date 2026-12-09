//! The interactive recovery gate, end to end.
//!
//! Production shape: a session's last turn failed while a `shell_command` was
//! running, so the event log holds a call with no result. The next submission
//! must be refused, the refusal must leave the session's durable state alone,
//! and the client's very next snapshot must carry the evidence needed to
//! acknowledge and continue.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, ClientError, CommandEnvelope, CommandId, InteractiveRuntimeClient, RuntimeEvent,
};
use leveler_core::SessionId as CoreSessionId;
use leveler_engine::{EngineEvent, EventLog};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{OwnershipStore, SessionRepository, TurnRepository};
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn write_config(root: &Path, base_url: &str) {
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
    std::fs::write(
        root.join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: false, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
}

fn layout(root: &Path) -> Layout {
    Layout::from_parts(root.to_path_buf(), root.join("configs"), root.join("state"))
}

fn text_response(content: &str) -> MockResponse {
    MockResponse::Sse {
        body: format!(
            "data: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]})
        ),
    }
}

fn envelope(session: &CoreSessionId, command: ClientCommand) -> CommandEnvelope {
    CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: session.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command,
    }
}

/// Seed the production shape: a failed turn holding a started
/// `shell_command` with no result.
async fn seed_failed_turn_with_dangling_shell(
    app: &Application,
    session: &CoreSessionId,
) -> leveler_core::ToolCallId {
    let db = app.open_database().await.unwrap();
    let turn = TurnRepository::new(&db)
        .start(session, "user", None, leveler_core::now())
        .await
        .unwrap();
    let turn_id = leveler_core::TurnId::new(turn.id);
    let call_id = leveler_core::ToolCallId::new("call-production-dangling");
    EventLog::new(&db, session.clone())
        .append(
            Some(&turn_id),
            EngineEvent::ToolCallStarted {
                call_id: call_id.as_str().to_string(),
                name: "shell_command".into(),
                arguments: serde_json::json!({"cmd": "du -sh ."}).to_string(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();
    TurnRepository::new(&db)
        .finish(&turn_id, "failed", leveler_core::now())
        .await
        .unwrap();
    call_id
}

#[tokio::test]
async fn a_refused_submission_leaves_the_session_clean_and_its_evidence_visible() {
    isolate_global_config();
    let gate = MockServer::start(vec![text_response("done")]).await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &gate.base_url());
    let model = ModelRef::new("mock", "m");
    let app = Arc::new(
        Application::assemble(layout(tmp.path()))
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let session = app
        .create_session_with_mode(&model, "recovery gate", PermissionProfile::Assisted)
        .await
        .unwrap();
    let call_id = seed_failed_turn_with_dangling_shell(&app, &session).await;
    let client = InProcessRuntimeClient::new_with_options(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
        false,
    );

    let db = app.open_database().await.unwrap();
    let task_id = leveler_core::TaskId::new(session.as_str());
    let epoch_before = OwnershipStore::current(&db, &task_id)
        .await
        .unwrap()
        .expect("task exists")
        .epoch;

    let rejected = envelope(
        &session,
        ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "继续".into(),
            attachments: vec![],
        },
    );
    let rejected_id = rejected.command_id.clone();
    let err = client
        .deliver(rejected)
        .await
        .expect_err("the dangling side effect must gate the turn");
    assert!(
        matches!(err, ClientError::RecoveryRequired(_)),
        "unexpected error: {err:?}"
    );

    // The refusal provably executed nothing, so its receipt must not be left
    // looking like an unknown outcome: the same command id could safely retry.
    let receipt = leveler_storage::CommandReceiptRepository::new(&db)
        .dispatching_boot(&rejected_id)
        .await
        .unwrap();
    assert!(
        matches!(receipt, leveler_storage::DispatchingBoot::NotDispatching),
        "a pre-admission refusal left a phantom in-flight receipt: {receipt:?}"
    );

    // A redelivery carrying the same command id is a safe retry: nothing ran,
    // so it must reach the gate again instead of being consumed or reported as
    // an unknown outcome — and it must not create work.
    let turns_before = TurnRepository::new(&db).list(&session).await.unwrap().len();
    let retried = CommandEnvelope {
        command_id: rejected_id.clone(),
        session_id: session.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command: ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "继续".into(),
            attachments: vec![],
        },
    };
    let err = client
        .deliver(retried)
        .await
        .expect_err("the same refusal must repeat for a redelivery");
    assert!(matches!(err, ClientError::RecoveryRequired(_)));
    assert_eq!(
        TurnRepository::new(&db).list(&session).await.unwrap().len(),
        turns_before,
        "a refused redelivery must not open a turn"
    );

    // The refused attempt must not have published Running or advanced ownership.
    let epoch_after = OwnershipStore::current(&app.open_database().await.unwrap(), &task_id)
        .await
        .unwrap()
        .expect("task exists")
        .epoch;
    assert_eq!(epoch_before, epoch_after, "the refusal acquired ownership");
    let row = SessionRepository::new(&db)
        .get(&session)
        .await
        .unwrap()
        .expect("session exists");
    assert_ne!(
        row.status,
        leveler_lifecycle::SessionStatus::Running,
        "the refusal published Running"
    );

    // The client's next answer is the runtime's own truth, and it carries the
    // interrupted call: this is what makes `/recover` possible.
    let snapshot = client
        .snapshot(&session)
        .await
        .expect("the runtime answers a snapshot");
    assert!(
        snapshot
            .interrupted_tool_calls
            .iter()
            .any(|call| call.call_id == call_id.as_str()),
        "the refusal snapshot must carry the interrupted call: {:?}",
        snapshot.interrupted_tool_calls
    );

    // Acknowledging closes exactly that call; the next submission runs.
    client
        .send(ClientCommand::AcknowledgeCrashWindow {
            session_id: session.clone(),
        })
        .await
        .expect("acknowledgement is accepted");

    let mut events = client.subscribe();
    client
        .deliver(envelope(
            &session,
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "继续".into(),
                attachments: vec![],
            },
        ))
        .await
        .expect("the acknowledged session accepts the continued task");

    let completed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await {
                Ok(RuntimeEvent::TurnCompleted) | Ok(RuntimeEvent::TurnAnswered) => break true,
                Ok(_) => {}
                Err(_) => break false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(completed, "the continued turn did not finish");

    let log = EventLog::new(&db, session.clone());
    assert!(
        log.dangling_tool_calls().await.unwrap().is_empty(),
        "acknowledgement must close the dangling call"
    );
    let snapshot = client.snapshot(&session).await.unwrap();
    assert!(
        snapshot.interrupted_tool_calls.is_empty(),
        "a closed window must not keep reporting evidence"
    );
}
