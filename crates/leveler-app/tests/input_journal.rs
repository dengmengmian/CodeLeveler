//! Accepted input has one identity from admission to transcript.
//!
//! A steer is journaled before its command answers, survives cancellation as a
//! settled row instead of resurfacing in a later turn, and reaches the
//! transcript under the SAME id the client was answered with.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, MessageId, RuntimeEvent, UiInputState, UiMessageKind,
    UiSessionSnapshot,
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

struct Harness {
    _tmp: tempfile::TempDir,
    _server: MockServer,
    app: Arc<Application>,
    model: ModelRef,
    client: Arc<InProcessRuntimeClient>,
    session: leveler_core::SessionId,
}

async fn client_with(
    responses: Vec<MockResponse>,
) -> (
    tempfile::TempDir,
    MockServer,
    Arc<InProcessRuntimeClient>,
    leveler_core::SessionId,
) {
    let harness = harness(responses).await;
    (
        harness._tmp,
        harness._server,
        harness.client,
        harness.session,
    )
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    harness_in(responses, leveler_agent::CollaborationMode::Chat).await
}

async fn harness_in(
    responses: Vec<MockResponse>,
    collaboration: leveler_agent::CollaborationMode,
) -> Harness {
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
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(collaboration),
    );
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
        model,
        client,
        session,
    }
}

/// Collect the events whose message id matches until the requested
/// settlement, or fail the test with what was observed.
async fn settle_event(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    seek: &MessageId,
    want: UiInputState,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let mut seen = Vec::new();
    let mut admitted = false;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::InputSettled {
                message_id, state, ..
            })) if &message_id == seek => {
                assert!(admitted, "settlement must follow admission: {seen:?}");
                assert_eq!(state, want);
                return;
            }
            Ok(Ok(RuntimeEvent::InputAdmitted { message })) => {
                admitted |= &message.id == seek;
                seen.push(("admitted", message.id.as_str().to_string()));
            }
            Ok(Ok(RuntimeEvent::InputSettled {
                message_id, state, ..
            })) => {
                seen.push(("settled", format!("{}={state:?}", message_id.as_str())));
            }
            Ok(Ok(other)) => {
                let kind = serde_json::to_value(&other).unwrap()["type"]
                    .as_str()
                    .unwrap_or("?")
                    .to_string();
                seen.push(("event", kind));
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no {want:?} settlement for {seek:?}; saw {seen:?}: {other:?}"),
        }
    }
}

/// Wait until the runtime has journaled this append. The cancellation below
/// must target a pending append; sending it first lets the runtime's
/// documented "the turn ended before the steer arrived" fallback deliver the
/// text as the next turn, which is correct behavior but not this scenario.
async fn wait_for_admission(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    seek: &MessageId,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::InputAdmitted { message })) if &message.id == seek => return,
            Ok(Ok(_)) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no admission for {seek:?}: {other:?}"),
        }
    }
}

async fn snapshot(
    client: &InProcessRuntimeClient,
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    session: &leveler_core::SessionId,
) -> UiSessionSnapshot {
    client
        .send(ClientCommand::OpenSession {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    // The reply shares the stream with turn events, and this loop discards
    // them. A test that must see a settlement keeps a second receiver so a
    // snapshot cannot swallow it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::SessionOpened { session })) => return session,
            Ok(Ok(_)) => continue,
            other => panic!("no snapshot: {other:?}"),
        }
    }
}

/// Events that close a turn. `turn_finalizing` is not one of them: it is
/// emitted while the turn still owns its admission slot, so a test that
/// treats it as the end can submit into a session the runtime still considers
/// busy.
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

async fn wait_for_terminal(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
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

async fn wait_for_running_turn(app: &Application, session: &leveler_core::SessionId) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let db = app.open_database().await.unwrap();
        let turns = leveler_storage::TurnRepository::new(&db)
            .list(session)
            .await
            .unwrap();
        if turns.iter().any(|turn| turn.status == "running") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no turn started in time: {turns:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_tool_completion(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    tool: &str,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut wanted: Option<leveler_core::ToolCallId> = None;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::ToolCallStarted { id, name, .. })) if name == tool => {
                wanted = Some(id);
            }
            Ok(Ok(RuntimeEvent::ToolCallCompleted { id, .. })) if wanted.as_ref() == Some(&id) => {
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no {tool} completion: {other:?}"),
        }
    }
}

async fn wait_for_assistant_text(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    needle: &str,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AssistantTextDelta { delta, .. })) if delta.contains(needle) => {
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("no assistant text {needle:?}: {other:?}"),
        }
    }
}

/// The first model response has been turned into a running tool call. Only
/// then is the turn genuinely "inside" the long command this test stops.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_during_the_last_answer_is_consumed_in_the_original_turn() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"initial answer\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        text("revised answer"),
    ])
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
    tokio::time::timeout(Duration::from_secs(10), async {
        while !matches!(
            events.recv().await.unwrap(),
            RuntimeEvent::AssistantTextDelta { .. }
        ) {}
    })
    .await
    .expect("the final answer started streaming");
    let id = MessageId::new("steer-during-stream");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "include this detail in the same answer".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    release.notify_one();
    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;
    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session)
        .await
        .unwrap();
    let input = leveler_storage::SessionInputRepository::new(&db)
        .load(&harness.session, id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(turns.len(), 1, "a steer must not open an unrelated turn");
    assert_eq!(input.turn_id.as_ref().unwrap().as_str(), turns[0].id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_with_a_registered_secret_is_delivered_redacted() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"initial answer\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        text("revised answer"),
    ])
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
    tokio::time::timeout(Duration::from_secs(10), async {
        while !matches!(
            events.recv().await.unwrap(),
            RuntimeEvent::AssistantTextDelta { .. }
        ) {}
    })
    .await
    .expect("the final answer started streaming");

    let canary = "canary-7f3a9c2e5b8d4f6a1c0e8b7d";
    leveler_core::register_session_secrets(
        harness.session.as_str(),
        &[leveler_core::DetectedSecret {
            value: canary.to_string(),
            key: "token".to_string(),
        }],
    );
    let id = MessageId::new("steer-with-registered-secret");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: format!("请继续，并使用 {canary}"),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    release.notify_one();
    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    let requests = harness._server.request_bodies().await;
    assert!(
        requests.iter().all(|body| !body.contains(canary)),
        "a registered secret must not reach the provider: {requests:#?}"
    );
    assert!(
        requests
            .iter()
            .any(|body| body.contains("[REDACTED]") || body.contains("请继续")),
        "the steer itself must reach the provider: {requests:#?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let input = leveler_storage::SessionInputRepository::new(&db)
        .load(&harness.session, id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(input.state, leveler_storage::SessionInputState::Consumed);
    let messages = leveler_storage::MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap();
    assert!(
        messages.iter().all(|payload| !payload.contains(canary)),
        "the transcript must not persist the secret: {messages:#?}"
    );
    leveler_core::clear_session_secrets(harness.session.as_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_turn_does_not_consume_a_steer_bound_to_another_turn() {
    let harness = harness(vec![text("first answer"), text("second answer")]).await;
    let mut events = harness.client.subscribe();
    let submit = |content: &str| ClientCommand::SubmitMessage {
        session_id: harness.session.clone(),
        content: content.into(),
        attachments: vec![],
    };
    harness.client.send(submit("first question")).await.unwrap();
    wait_for_terminal(&mut events).await;
    let db = harness.app.open_database().await.unwrap();
    let original = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session)
        .await
        .unwrap()
        .remove(0);
    let inputs = leveler_storage::SessionInputRepository::new(&db);
    inputs
        .admit(
            "from-previous-turn",
            &harness.session,
            Some(&leveler_core::TurnId::new(original.id)),
            "steer from the previous turn",
            leveler_core::now(),
        )
        .await
        .unwrap();
    harness
        .client
        .send(submit("unrelated question"))
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    let input = inputs
        .load(&harness.session, "from-previous-turn")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(input.state, leveler_storage::SessionInputState::Pending);
    let requests = harness._server.request_bodies().await;
    assert!(
        requests
            .iter()
            .all(|body| !body.contains("steer from the previous turn")),
        "a different lineage must not receive the instruction"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_edit_replaces_the_steer_and_a_withdrawn_steer_stays_out() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"initial answer\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
            release: release.clone(),
        },
        text("revised answer"),
    ])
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
    tokio::time::timeout(Duration::from_secs(10), async {
        while !matches!(
            events.recv().await.unwrap(),
            RuntimeEvent::AssistantTextDelta { .. }
        ) {}
    })
    .await
    .unwrap();
    for (id, text) in [
        ("edited", "stale-draft-marker"),
        ("withdrawn", "withdrawn-marker"),
    ] {
        harness
            .client
            .send(ClientCommand::SteerCurrentTurn {
                session_id: harness.session.clone(),
                content: text.into(),
                message_id: Some(MessageId::new(id)),

                attachments: Vec::new(),
            })
            .await
            .unwrap();
    }
    let command = |action: serde_json::Value| {
        serde_json::from_value(serde_json::json!({
            "type": "manage_steer", "session_id": harness.session, "action": action,
        }))
        .expect("Runtime supports structured steer management")
    };
    let lease = "b606db24-c8d0-486e-a1c7-be3f65b69d66";
    let begin = |id: &str| {
        command(serde_json::json!({
            "type": "begin_edit", "message_id": "edited", "revision": 0, "lease_id": id,
        }))
    };
    harness.client.send(begin(lease)).await.unwrap();
    assert!(
        harness
            .client
            .send(begin("726cbd12-8acb-4959-b0af-d316b229d4fb"))
            .await
            .is_err()
    );
    let save = command(serde_json::json!({
        "type": "save_edit", "message_id": "edited", "revision": 1, "lease_id": lease,
        "content": "final-draft-marker"
    }));
    harness.client.send(save.clone()).await.unwrap();
    assert!(
        harness.client.send(save).await.is_err(),
        "a stale save must fail"
    );
    harness
        .client
        .send(command(serde_json::json!({
            "type": "withdraw", "message_id": "withdrawn", "revision": 0,
        })))
        .await
        .unwrap();
    release.notify_one();
    settle_event(
        &mut events,
        &MessageId::new("edited"),
        UiInputState::Delivered,
    )
    .await;
    wait_for_terminal(&mut events).await;
    let requests = harness._server.request_bodies().await;
    assert!(
        requests
            .iter()
            .any(|body| body.contains("final-draft-marker"))
    );
    assert!(
        requests
            .iter()
            .all(|body| !body.contains("stale-draft-marker") && !body.contains("withdrawn-marker"))
    );
    let db = harness.app.open_database().await.unwrap();
    let inputs = leveler_storage::SessionInputRepository::new(&db);
    let edited = inputs
        .load(&harness.session, "edited")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(edited.content, "final-draft-marker");
    assert_eq!(edited.revision, 2);
    let withdrawn = inputs
        .load(&harness.session, "withdrawn")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        withdrawn.state,
        leveler_storage::SessionInputState::Cancelled
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn immediate_steer_supersedes_an_in_flight_attempt_before_tool_dispatch() {
    let release = Arc::new(tokio::sync::Notify::new());
    let partial = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0, "id": "incomplete",
        "function": {"name": "shell_command", "arguments": "{\"cmd\":"}
    }]}}]});
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: format!("data: {partial}\n\n"),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n".into(),
            release: release.clone(),
        },
        text("answer with the correction"),
    ]).await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "original".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while harness._server.request_count() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let id = MessageId::new("expedite");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "priority-marker".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    let action = leveler_client_protocol::SteerAction::Prioritize {
        message_id: id.clone(),
        revision: 0,
    };
    let command = ClientCommand::ManageSteer {
        session_id: harness.session.clone(),
        action,
    };
    harness.client.send(command.clone()).await.unwrap();
    harness.client.send(command).await.unwrap();
    let before_tail = tokio::time::timeout(Duration::from_secs(4), async {
        while harness._server.request_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    release.notify_one();
    assert!(
        before_tail.is_ok(),
        "the first attempt must not hold up the prioritized input"
    );
    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;
    let requests = harness._server.request_bodies().await;
    assert!(!requests[0].contains("priority-marker"));
    assert_eq!(requests[1].matches("priority-marker").count(), 1);
    let db = harness.app.open_database().await.unwrap();
    assert_eq!(
        leveler_storage::TurnRepository::new(&db)
            .list(&harness.session)
            .await
            .unwrap()
            .len(),
        1
    );
}

/// A stale busy client may submit a steer after the runtime became idle.
/// Admission still has to precede every execution event for that identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_subscriber_sees_admission_before_an_idle_steer_starts() {
    let harness = harness(vec![text("done"), text("done")]).await;
    // This observer has no optimistic input row. The admission must announce
    // its identity before task startup can expose it to an executor.
    let mut observer = harness.client.subscribe();
    let id = MessageId::new("idle-steer-order");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "answer briefly".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();

    let mut admitted = false;
    let mut started = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(left, observer.recv())
            .await
            .expect("the input must settle")
            .expect("the observer must receive every event");
        match event {
            RuntimeEvent::InputAdmitted { message } if message.id == id => {
                assert!(!admitted, "one admission before execution");
                admitted = true;
            }
            RuntimeEvent::UserMessageAdded { message } if message.id == id => {
                assert!(admitted, "task startup exposed the input before admission");
                started = true;
            }
            RuntimeEvent::InputSettled {
                message_id, state, ..
            } if message_id == id => {
                assert!(admitted, "settlement arrived before the observer had a row");
                assert!(started, "the seed input belongs to the started turn");
                assert_eq!(state, UiInputState::Delivered);
                break;
            }
            _ => {}
        }
    }
    wait_for_terminal(&mut observer).await;
}

/// The append is durable before the command answers, and its admission,
/// settlement and transcript row all carry the client's own id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_admitted_append_keeps_its_id_from_ack_to_transcript() {
    let (_tmp, _server, client, session) = client_with(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 2"})),
        text("done"),
        text("done"),
    ])
    .await;
    let mut events = client.subscribe();
    let mut replies = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let id = MessageId::new("append-identity");
    client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: session.clone(),
            content: "also cover the admin page".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();

    // The command has answered; the row it answered for must already be part
    // of the session's durable state (the snapshot reads the journal).
    let at_ack = snapshot(&client, &mut replies, &session).await;
    let admitted: Vec<_> = at_ack
        .messages
        .iter()
        .filter(|message| message.id == id)
        .collect();
    assert_eq!(admitted.len(), 1, "{at_ack:?}");
    assert!(
        matches!(
            admitted[0].kind,
            Some(UiMessageKind::PendingInput) | Some(UiMessageKind::DeliveredInput)
        ),
        "{:?}",
        admitted[0]
    );

    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;
    let after = snapshot(&client, &mut replies, &session).await;
    let rows: Vec<_> = after
        .messages
        .iter()
        .filter(|message| message.text == "also cover the admin page")
        .collect();
    assert_eq!(rows.len(), 1, "one row, one identity: {after:?}");
    assert_eq!(rows[0].id, id, "the transcript reused the client's id");
    assert_eq!(rows[0].kind, Some(UiMessageKind::DeliveredInput));
    assert!(rows[0].ordinal.is_some());
}

/// The Goal path shares the runtime's one input lifecycle: the turn profile
/// changes how the opening message is executed, not how an append is
/// admitted, identified, or consumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_goal_turn_delivers_an_append_under_the_same_identity() {
    let harness = harness_in(
        vec![
            tool_call("shell_command", serde_json::json!({"cmd": "sleep 2"})),
            text("done"),
            text("done"),
        ],
        leveler_agent::CollaborationMode::Goal,
    )
    .await;
    let mut events = harness.client.subscribe();
    let mut replies = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let id = MessageId::new("goal-append");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "also cover the admin page".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    let after = snapshot(&harness.client, &mut replies, &harness.session).await;
    let rows: Vec<_> = after
        .messages
        .iter()
        .filter(|message| message.id == id)
        .collect();
    assert_eq!(rows.len(), 1, "{after:?}");
    assert_eq!(rows[0].kind, Some(UiMessageKind::DeliveredInput));
    assert_eq!(rows[0].text, "also cover the admin page");
}

/// A journal row admitted by an earlier process is part of the snapshot a new
/// client opens. Nothing in this process saw the admission event; the durable
/// journal is the only place the accepted text survives.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_input_from_a_previous_process_is_in_the_snapshot() {
    let harness = harness(vec![text("done")]).await;
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionInputRepository::new(&db)
        .admit(
            "recovered-append",
            &harness.session,
            None,
            "also cover the admin page",
            leveler_core::now(),
        )
        .await
        .unwrap();

    let mut replies = harness.client.subscribe();
    let session = snapshot(&harness.client, &mut replies, &harness.session).await;
    let rows: Vec<_> = session
        .messages
        .iter()
        .filter(|message| message.id == MessageId::new("recovered-append"))
        .collect();
    assert_eq!(rows.len(), 1, "{session:?}");
    assert_eq!(rows[0].kind, Some(UiMessageKind::PendingInput));
    assert_eq!(rows[0].text, "also cover the admin page");
}

/// Resume rebuilds the conversation from history, not from the snapshot's
/// message list. That replay must keep the identity and delivery state of an
/// accepted input, or the reopened client paints it as a fresh plain message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delivered_append_reopens_under_its_own_identity() {
    let harness = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 2"})),
        text("done"),
        text("done"),
        text("done"),
    ])
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let id = MessageId::new("reopen-identity");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "also cover the admin page".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    let db = harness.app.open_database().await.unwrap();
    let (entries, _) = leveler_app::session_history::load_session_history(&db, &harness.session)
        .await
        .unwrap();
    let row = entries
        .iter()
        .find_map(|entry| match &entry.event {
            RuntimeEvent::UserMessageAdded { message }
                if message.text == "also cover the admin page" =>
            {
                Some(message)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("the append is in history: {entries:?}"));
    assert_eq!(row.id, id, "history reuses the client's identity");
    assert_eq!(row.kind, Some(UiMessageKind::DeliveredInput));
}

/// An ordinary submission has no append journal row: its write-ahead turn
/// record is the durable acceptance. The command answers only after that row
/// exists, so a crash at the acknowledgement cannot lose the text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ordinary_submit_is_durable_when_the_command_answers() {
    let harness = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 2"})),
        text("done"),
    ])
    .await;
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();

    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session)
        .await
        .unwrap();
    let row = turns
        .iter()
        .find(|turn| {
            turn.payload
                .as_deref()
                .is_some_and(|payload| payload.contains("run the slow command"))
        })
        .unwrap_or_else(|| panic!("the initiating message is in a turn row: {turns:?}"));
    assert_eq!(
        row.status, "running",
        "the acknowledgement waits for this row"
    );
    assert!(
        leveler_storage::SessionInputRepository::new(&db)
            .all(&harness.session)
            .await
            .unwrap()
            .is_empty(),
        "a turn input is not an accepted append"
    );
}

/// A second client that never saw the first client's optimistic paint reads
/// the same input state from the runtime's durable projection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_client_reads_the_same_input_state_from_the_runtime() {
    let harness = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 2"})),
        text("done"),
        text("done"),
    ])
    .await;
    let mut events = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let id = MessageId::new("shared-append");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: "also cover the admin page".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();

    let second = InProcessRuntimeClient::new(
        harness.app.clone(),
        harness.model.clone(),
        PermissionProfile::FullAccess,
        false,
    );
    let mut second_replies = second.subscribe();
    let from_second = snapshot(&second, &mut second_replies, &harness.session).await;
    let rows: Vec<_> = from_second
        .messages
        .iter()
        .filter(|message| message.id == id)
        .collect();
    assert_eq!(rows.len(), 1, "{from_second:?}");
    assert!(
        matches!(
            rows[0].kind,
            Some(UiMessageKind::PendingInput) | Some(UiMessageKind::DeliveredInput)
        ),
        "{:?}",
        rows[0]
    );

    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;
    let after = snapshot(&second, &mut second_replies, &harness.session).await;
    let rows: Vec<_> = after
        .messages
        .iter()
        .filter(|message| message.id == id)
        .collect();
    assert_eq!(rows.len(), 1, "{after:?}");
    assert_eq!(rows[0].kind, Some(UiMessageKind::DeliveredInput));
    assert!(rows[0].ordinal.is_some());
    assert_eq!(
        after
            .messages
            .iter()
            .filter(|message| message.text == "also cover the admin page")
            .count(),
        1,
        "one message, one row: {after:?}"
    );
}

/// Esc is "stop this execution", not "throw away what I just typed": the
/// accepted append is carried into a new turn with the same durable identity,
/// and that turn starts without another user action.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_turn_promotes_its_pending_append_into_the_next_turn() {
    let h = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
        text("found it"),
    ])
    .await;
    let mut events = h.client.subscribe();
    let mut replies = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;
    let id = MessageId::new("promote-me");
    let mut admission = h.client.subscribe();
    h.client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "有一个快速发版的 skill".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;

    h.client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: h.session.clone(),
            start_next: true,
        })
        .await
        .unwrap();

    // The SAME identity reaches the model in the next turn. No second
    // submission is made by the test or by the client.
    settle_event(&mut events, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    // The next turn's model request carries the durable stop fact, so the
    // model cannot fill the gap with an invented cause.
    let bodies = h._server.request_bodies().await;
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("Previous turn stopped")),
        "the interrupted turn's terminal must reach the next request: {bodies:?}"
    );
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("A person stopped the previous turn")),
        "the recorded user stop is stated as it happened: {bodies:?}"
    );

    let db = h.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        2,
        "one interrupted turn and one continuation: {turns:?}"
    );
    assert_eq!(turns[0].status, "interrupted");
    assert_eq!(turns[1].status, "completed");
    assert!(
        turns[1]
            .payload
            .as_deref()
            .is_some_and(|payload| payload.contains("有一个快速发版的 skill")),
        "the next turn must open with the carried message: {:?}",
        turns[1].payload
    );
    let row = leveler_storage::SessionInputRepository::new(&db)
        .load(&h.session, id.as_str())
        .await
        .unwrap()
        .expect("the promoted input keeps its journal row");
    assert_eq!(row.state, leveler_storage::SessionInputState::Consumed);
    assert!(
        row.ordinal.is_some(),
        "delivery writes its transcript ordinal"
    );
    assert_eq!(
        row.origin_turn_id
            .as_ref()
            .map(leveler_core::TurnId::as_str),
        Some(turns[0].id.as_str()),
        "admission lineage stays auditable"
    );

    let after = snapshot(&h.client, &mut replies, &h.session).await;
    let delivered: Vec<_> = after
        .messages
        .iter()
        .filter(|message| message.id == id)
        .collect();
    assert_eq!(delivered.len(), 1, "{after:?}");
    assert_eq!(delivered[0].kind, Some(UiMessageKind::DeliveredInput));
    assert_eq!(delivered[0].ordinal, row.ordinal);
}

/// Two clients share the session authority. Concurrent appends are admitted
/// once each, and two simultaneous stops produce ONE next turn: the journal is
/// the single queue, and the in-process starter is single-flight.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_clients_promote_once_into_one_next_turn() {
    let h = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
        text("done"),
    ])
    .await;
    // Two client handles to the SAME runtime, which is how two UIs attach to
    // one daemon. A second runtime instance would have its own admission map.
    let other = h.client.clone();
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;

    let first = MessageId::new("client-a-append");
    let second = MessageId::new("client-b-append");
    let mut admissions = h.client.subscribe();
    let mut first_events = h.client.subscribe();
    let mut second_events = other.subscribe();
    h.client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "来自客户端 A".into(),
            message_id: Some(first.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admissions, &first).await;
    other
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "来自客户端 B".into(),
            message_id: Some(second.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admissions, &second).await;

    let a = h.client.send(ClientCommand::InterruptCurrentTurn {
        session_id: h.session.clone(),
        start_next: true,
    });
    let b = other.send(ClientCommand::InterruptCurrentTurn {
        session_id: h.session.clone(),
        start_next: true,
    });
    let (a, b) = tokio::join!(a, b);
    a.unwrap();
    b.unwrap();

    settle_event(&mut first_events, &first, UiInputState::Delivered).await;
    settle_event(&mut second_events, &second, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;
    // Let a late duplicate stop land before asserting absence of a third turn.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while h.client.has_live_turn(&h.session) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;

    let db = h.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        2,
        "two clients stopping the same turn produce one continuation: {turns:?}"
    );
    let repo = leveler_storage::SessionInputRepository::new(&db);
    for id in [&first, &second] {
        let row = repo.load(&h.session, id.as_str()).await.unwrap().unwrap();
        assert_eq!(row.state, leveler_storage::SessionInputState::Consumed);
    }
}

/// A normal Enter append must not cancel the model attempt that is already
/// streaming. It waits for the next safe boundary, then the same turn carries
/// both messages; a prioritized "send now" is the only append that supersedes
/// an in-flight attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_normal_append_does_not_cancel_an_in_flight_model_attempt() {
    let release = Arc::new(tokio::sync::Notify::new());
    let gated = MockResponse::GatedSse {
        first: "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"THINKING\"}}]}\n\n"
            .to_string(),
        tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            .to_string(),
        release: release.clone(),
    };
    let h = harness(vec![gated, text("CONTINUED-WITH-APPEND")]).await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "编译一份 TUI 覆盖本地".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_assistant_text(&mut events, "THINKING").await;

    let id = MessageId::new("normal-append-continuity");
    let mut admission = h.client.subscribe();
    let mut delivered = h.client.subscribe();
    h.client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "完事之后，启动桌面端".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;
    // The attempt is still streaming: release it only after the append was
    // accepted. A normal append must not have cancelled this stream.
    release.notify_one();
    settle_event(&mut delivered, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    let db = h.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        1,
        "a normal append continues the same turn: {turns:?}"
    );
    let row = leveler_storage::SessionInputRepository::new(&db)
        .load(&h.session, id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, leveler_storage::SessionInputState::Consumed);
    let bodies = h._server.request_bodies().await;
    assert!(
        bodies.len() >= 2,
        "the turn must reach another round after the append: {bodies:?}"
    );
    assert!(
        bodies[1].contains("编译一份 TUI 覆盖本地"),
        "the next request keeps the prior user intent"
    );
    assert!(
        bodies[1].contains("完事之后，启动桌面端"),
        "the append must be in the next request of the SAME turn"
    );
    assert!(
        !bodies[1].contains("Previous turn stopped"),
        "a normal append injects no stop notice"
    );
    let attempts = leveler_storage::ModelRequestRepository::new(&db)
        .load_for_session(&h.session)
        .await
        .unwrap();
    assert!(
        attempts
            .iter()
            .all(|attempt| attempt.error_kind.as_deref() != Some("superseded_by_steer")),
        "a normal append must not supersede the stream: {:?}",
        attempts
            .iter()
            .map(|attempt| (&attempt.error_kind, &attempt.finish_reason))
            .collect::<Vec<_>>()
    );
    assert!(
        attempts
            .iter()
            .all(|attempt| attempt.error_kind.as_deref() != Some("cancelled")),
        "a normal append must not cancel the attempt: {:?}",
        attempts
            .iter()
            .map(|attempt| (&attempt.error_kind, &attempt.finish_reason))
            .collect::<Vec<_>>()
    );
}

/// Two normal appends during one in-flight attempt are delivered in order in
/// the SAME turn; neither cancels the stream, and the second request carries
/// both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiple_normal_appends_share_the_same_turn() {
    let release = Arc::new(tokio::sync::Notify::new());
    let gated = MockResponse::GatedSse {
        first: "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"THINKING\"}}]}\n\n"
            .to_string(),
        tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            .to_string(),
        release: release.clone(),
    };
    let h = harness(vec![gated, text("MULTI-APPEND-ANSWER")]).await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "先做第一步".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_assistant_text(&mut events, "THINKING").await;

    let first = MessageId::new("append-one");
    let second = MessageId::new("append-two");
    let mut admission = h.client.subscribe();
    let mut first_delivery = h.client.subscribe();
    let mut second_delivery = h.client.subscribe();
    for (id, text) in [(&first, "再做第二步"), (&second, "并确认第二步结果")] {
        h.client
            .send(ClientCommand::SteerCurrentTurn {
                session_id: h.session.clone(),
                content: text.into(),
                message_id: Some(id.clone()),

                attachments: Vec::new(),
            })
            .await
            .unwrap();
        wait_for_admission(&mut admission, id).await;
    }
    release.notify_one();
    settle_event(&mut first_delivery, &first, UiInputState::Delivered).await;
    settle_event(&mut second_delivery, &second, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    let db = h.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1, "both appends stay in one turn: {turns:?}");
    let repo = leveler_storage::SessionInputRepository::new(&db);
    let one = repo
        .load(&h.session, first.as_str())
        .await
        .unwrap()
        .unwrap();
    let two = repo
        .load(&h.session, second.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(one.state, leveler_storage::SessionInputState::Consumed);
    assert_eq!(two.state, leveler_storage::SessionInputState::Consumed);
    assert!(
        one.ordinal < two.ordinal,
        "admission order is delivery order"
    );
    let bodies = h._server.request_bodies().await;
    assert!(
        bodies.len() >= 2
            && bodies[1].contains("再做第二步")
            && bodies[1].contains("并确认第二步结果"),
        "both appends reach the same turn's next request: {bodies:?}"
    );
    assert!(!bodies[1].contains("Previous turn stopped"));
}

/// A message the person withdrew before Esc is their decision to delete it,
/// not pending text waiting for a next turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_withdrawn_append_is_not_promoted() {
    let h = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
        text("should not run"),
    ])
    .await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;
    let id = MessageId::new("withdraw-me");
    let mut admission = h.client.subscribe();
    h.client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "remove this again".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;
    let db = h.app.open_database().await.unwrap();
    let revision = leveler_storage::SessionInputRepository::new(&db)
        .load(&h.session, id.as_str())
        .await
        .unwrap()
        .unwrap()
        .revision;
    h.client
        .send(ClientCommand::ManageSteer {
            session_id: h.session.clone(),
            action: leveler_client_protocol::SteerAction::Withdraw {
                message_id: id.clone(),
                revision,
            },
        })
        .await
        .unwrap();
    h.client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: h.session.clone(),
            start_next: true,
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        1,
        "a withdrawn message starts no next turn: {turns:?}"
    );
    let row = leveler_storage::SessionInputRepository::new(&db)
        .load(&h.session, id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, leveler_storage::SessionInputState::Cancelled);
}

/// A scope requirement may quote an older user message that was delivered in
/// the same turn. The runtime checks the quote is real text in this execution
/// scope; it does not force the model to quote only whichever message arrived
/// last.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_requirement_may_quote_an_older_message_delivered_in_the_same_turn() {
    let h = harness_in(
        vec![
            tool_call("shell_command", serde_json::json!({"cmd": "true"})),
            tool_call(
                "declare_scope",
                serde_json::json!({
                    "requirements": [{
                        "kind": "named",
                        "text": "使用快速发版 skill",
                        "source_quote": "有一个快速发版的 skill"
                    }]
                }),
            ),
            text("done"),
        ],
        leveler_agent::CollaborationMode::Goal,
    )
    .await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "提交并推送然后发布".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;

    let id = MessageId::new("release-skill-append");
    let mut admission = h.client.subscribe();
    let mut delivery = h.client.subscribe();
    h.client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "有一个快速发版的 skill".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;
    settle_event(&mut delivery, &id, UiInputState::Delivered).await;
    wait_for_tool_completion(&mut events, "declare_scope").await;

    let db = h.app.open_database().await.unwrap();
    let stores = leveler_storage::EngineStores::from_database(&db);
    let task = stores
        .tasks
        .task_for_session(&h.session)
        .await
        .unwrap()
        .expect("the session has a task");
    let goals = stores.goals.for_task(&task).await.unwrap();
    assert_eq!(goals.len(), 1, "the Goal turn owns one goal: {goals:?}");
    let requirements = stores.goals.requirements(&goals[0].id).await.unwrap();
    assert!(
        requirements
            .iter()
            .any(|item| item.text.contains("快速发版")),
        "the scope change that quoted the older in-scope message must be accepted: \
         {requirements:?}"
    );

    h.client
        .send(ClientCommand::CancelCurrentTurn {
            session_id: h.session.clone(),
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
}

/// A goal outlives a turn: a scope operation in the second window may quote
/// the person's requirement from the first one. The turn boundary is a runtime
/// fact, not the user withdrawing the objective they set a minute earlier.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_goal_scope_change_quotes_the_objective_from_an_earlier_turn() {
    let h = harness_in(
        vec![
            // Turn 1 stops mid-command, so the goal is still owed when the
            // second turn starts. The command is what the stop interrupts.
            tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
            // Turn 2: the scope operation cites turn 1's objective verbatim.
            tool_call(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "add",
                        "kind": "named",
                        "text": "保留 0.1.0 小节",
                        "source_quote": "准备发布 0.2.0 并更新 README"
                    }]
                }),
            ),
            text("recorded"),
            text("still recorded"),
        ],
        leveler_agent::CollaborationMode::Goal,
    )
    .await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "准备发布 0.2.0 并更新 README".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;
    h.client
        .send(ClientCommand::CancelCurrentTurn {
            session_id: h.session.clone(),
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;

    let db = h.app.open_database().await.unwrap();
    let stores = leveler_storage::EngineStores::from_database(&db);
    let task = stores
        .tasks
        .task_for_session(&h.session)
        .await
        .unwrap()
        .expect("the session has a task");
    let goals = stores.goals.for_task(&task).await.unwrap();
    assert_eq!(goals.len(), 1, "turn 1 opened one goal: {goals:?}");
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "an interrupted window leaves the goal owed"
    );

    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "补充：发布说明要写明通道".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_completion(&mut events, "declare_scope").await;

    let goals = stores.goals.for_task(&task).await.unwrap();
    assert_eq!(
        goals.len(),
        1,
        "the second turn continues the same goal, not a new one: {goals:?}"
    );
    let log = stores.goals.requirement_log(&goals[0].id).await.unwrap();
    assert!(
        log.iter()
            .any(|record| record.event.source_quote == "准备发布 0.2.0 并更新 README"),
        "the cross-turn quote must be accepted exactly as the user wrote it: {log:?}"
    );

    h.client
        .send(ClientCommand::CancelCurrentTurn {
            session_id: h.session.clone(),
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
}

/// Several accepted appends keep the user's order across the stop: the oldest
/// opens the next turn and the rest are delivered at its first round, each
/// under its original identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiple_appends_are_promoted_in_admission_order() {
    let h = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
        text("done"),
    ])
    .await;
    let mut events = h.client.subscribe();
    let mut replies = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;
    let first = MessageId::new("first-append");
    let second = MessageId::new("second-append");
    let mut admission = h.client.subscribe();
    let mut first_events = h.client.subscribe();
    let mut second_events = h.client.subscribe();
    for (id, text) in [(&first, "先做这一步"), (&second, "再做这一步")] {
        h.client
            .send(ClientCommand::SteerCurrentTurn {
                session_id: h.session.clone(),
                content: text.into(),
                message_id: Some(id.clone()),

                attachments: Vec::new(),
            })
            .await
            .unwrap();
        wait_for_admission(&mut admission, id).await;
    }
    h.client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: h.session.clone(),
            start_next: true,
        })
        .await
        .unwrap();
    settle_event(&mut first_events, &first, UiInputState::Delivered).await;
    settle_event(&mut second_events, &second, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;

    let db = h.app.open_database().await.unwrap();
    let repo = leveler_storage::SessionInputRepository::new(&db);
    let first_row = repo
        .load(&h.session, first.as_str())
        .await
        .unwrap()
        .unwrap();
    let second_row = repo
        .load(&h.session, second.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        first_row.state,
        leveler_storage::SessionInputState::Consumed
    );
    assert_eq!(
        second_row.state,
        leveler_storage::SessionInputState::Consumed
    );
    assert!(
        first_row.ordinal < second_row.ordinal,
        "admission order is the delivery order: {first_row:?} {second_row:?}"
    );
    let after = snapshot(&h.client, &mut replies, &h.session).await;
    let texts: Vec<_> = after
        .messages
        .iter()
        .filter(|message| message.id == first || message.id == second)
        .map(|message| (message.id.clone(), message.text.clone()))
        .collect();
    assert_eq!(texts.len(), 2, "{after:?}");
    assert_eq!(texts[0].0, first, "the oldest opens the turn: {texts:?}");
    assert_eq!(texts[1].0, second, "{texts:?}");
}

/// A client exit reserves the accepted append without opening a task. The
/// next user-initiated turn in that session delivers it, so nothing had to be
/// retyped; the row keeps its original identity and stays promoted meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_interrupt_keeps_the_append_for_the_next_turn() {
    let h = harness(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 30"})),
        text("next session answer"),
    ])
    .await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_tool_start(&mut events, "command").await;
    let id = MessageId::new("exit-kept-append");
    let mut admission = h.client.subscribe();
    let mut delivered = h.client.subscribe();
    h.client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: h.session.clone(),
            content: "保留到下次会话".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;

    h.client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: h.session.clone(),
            start_next: false,
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    let db = h.app.open_database().await.unwrap();
    let repo = leveler_storage::SessionInputRepository::new(&db);
    let row = repo.load(&h.session, id.as_str()).await.unwrap().unwrap();
    assert_eq!(
        row.state,
        leveler_storage::SessionInputState::Promoted,
        "exit keeps the accepted text without delivering it"
    );
    assert!(row.turn_id.is_none(), "{row:?}");
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1, "exit starts no next task: {turns:?}");

    // The next user-initiated turn (a later session) delivers the kept text.
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "继续做".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    settle_event(&mut delivered, &id, UiInputState::Delivered).await;
    wait_for_terminal(&mut events).await;
    let row = repo.load(&h.session, id.as_str()).await.unwrap().unwrap();
    assert_eq!(row.state, leveler_storage::SessionInputState::Consumed);
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 2, "{turns:?}");
}

/// With no accepted input waiting, an interrupt is a plain stop: no next turn
/// is invented.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupt_without_pending_input_starts_no_next_turn() {
    let h = harness(vec![tool_call(
        "shell_command",
        serde_json::json!({"cmd": "sleep 2"}),
    )])
    .await;
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::SubmitMessage {
            session_id: h.session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_running_turn(&h.app, &h.session).await;
    h.client
        .send(ClientCommand::InterruptCurrentTurn {
            session_id: h.session.clone(),
            start_next: true,
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while h.client.has_live_turn(&h.session) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Observe absence over a bounded window: a second turn would have to
    // appear here, and nothing but the stopped turn was ever accepted.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let db = h.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&h.session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].status, "interrupted");
}

/// Cancel settles the pending append under its own id. A later, unrelated turn
/// must not run it or resurrect it as a fresh message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_append_is_settled_and_never_resurrects() {
    let (_tmp, _server, client, session) = client_with(vec![
        tool_call("shell_command", serde_json::json!({"cmd": "sleep 2"})),
        text("done"),
        text("later"),
    ])
    .await;
    let mut events = client.subscribe();
    let mut replies = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "run the slow command".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let id = MessageId::new("append-cancelled");
    let mut admission = client.subscribe();
    client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: session.clone(),
            content: "also cover the admin page".into(),
            message_id: Some(id.clone()),

            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_for_admission(&mut admission, &id).await;
    client
        .send(ClientCommand::CancelCurrentTurn {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    settle_event(&mut events, &id, UiInputState::Cancelled).await;
    wait_for_terminal(&mut events).await;

    let after_cancel = snapshot(&client, &mut replies, &session).await;
    let rows: Vec<_> = after_cancel
        .messages
        .iter()
        .filter(|message| message.id == id)
        .collect();
    assert_eq!(rows.len(), 1, "{after_cancel:?}");
    assert_eq!(rows[0].kind, Some(UiMessageKind::CancelledInput));

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "unrelated later work".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for_terminal(&mut events).await;
    let after_later = snapshot(&client, &mut replies, &session).await;
    let cancelled: Vec<_> = after_later
        .messages
        .iter()
        .filter(|message| message.text == "also cover the admin page")
        .collect();
    assert_eq!(cancelled.len(), 1, "{after_later:?}");
    assert_eq!(cancelled[0].id, id);
    assert_eq!(cancelled[0].kind, Some(UiMessageKind::CancelledInput));
}

/// A project skill whose exact package bytes the human approved. Approving
/// needs the same store root the app resolves, which `isolate_global_config`
/// pins to `LEVELER_HOME`.
fn approve_project_skill(project: &std::path::Path, name: &str) {
    let dir = project.join(".leveler/skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: {name} procedure.\n---\n\n{name}-procedure-body-marker\n"
        ),
    )
    .unwrap();
    let store = std::path::PathBuf::from(std::env::var("LEVELER_HOME").unwrap());
    let package = leveler_definition_trust::read_skill_package(&dir.join("SKILL.md")).unwrap();
    let identity = leveler_definition_trust::DefinitionIdentity::project(
        leveler_definition_trust::DefinitionKind::Skill,
        &format!(".leveler/skills/{name}"),
    )
    .unwrap();
    leveler_definition_trust::approve(
        &store,
        project,
        &[leveler_definition_trust::ApprovalRequest::skill_package(
            identity, &package,
        )],
        leveler_definition_trust::ApprovalSurface::Tui,
    )
    .unwrap();
}

async fn steer_mid_turn(
    harness: &Harness,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    content: &str,
    id: &MessageId,
) -> Result<(), leveler_client_protocol::ClientError> {
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "ordinary question".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !matches!(
            events.recv().await.unwrap(),
            RuntimeEvent::AssistantTextDelta { .. }
        ) {}
    })
    .await
    .expect("the answer started streaming");
    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session.clone(),
            content: content.into(),
            message_id: Some(id.clone()),
            attachments: Vec::new(),
        })
        .await
}

async fn assert_not_journaled(harness: &Harness, id: &MessageId) {
    let db = harness.app.open_database().await.unwrap();
    let row = leveler_storage::SessionInputRepository::new(&db)
        .load(&harness.session, id.as_str())
        .await
        .unwrap();
    assert!(
        row.is_none(),
        "a refused skill request must not be journaled: {row:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mid_turn_slash_skill_request_is_refused_before_it_is_journaled() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"initial answer\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        text("revised answer"),
    ])
    .await;
    approve_project_skill(harness._tmp.path(), "deploy");
    let mut events = harness.client.subscribe();
    let id = MessageId::new("mid-turn-slash-skill");
    let error = steer_mid_turn(&harness, &mut events, "/deploy staging", &id)
        .await
        .unwrap_err();
    let shown = error.to_string();
    assert!(
        shown.contains("/deploy") && shown.contains("任务运行中"),
        "the refusal must name the request and the reason: {shown}"
    );
    assert_not_journaled(&harness, &id).await;
    release.notify_one();
    wait_for_terminal(&mut events).await;
    let requests = harness._server.request_bodies().await;
    assert!(
        requests
            .iter()
            .all(|body| !body.contains("deploy-procedure-body-marker")),
        "the skill body must never be delivered as a plain append"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mid_turn_dollar_token_is_journaled_as_plain_text() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"initial answer\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        text("revised answer"),
    ])
    .await;
    approve_project_skill(harness._tmp.path(), "deploy");
    let mut events = harness.client.subscribe();
    let id = MessageId::new("mid-turn-dollar-skill");
    steer_mid_turn(&harness, &mut events, "please apply $deploy now", &id)
        .await
        .unwrap();
    let db = harness.app.open_database().await.unwrap();
    let row = leveler_storage::SessionInputRepository::new(&db)
        .load(&harness.session, id.as_str())
        .await
        .unwrap()
        .expect("the literal input is journaled");
    assert_eq!(row.content, "please apply $deploy now");
    release.notify_one();
    wait_for_terminal(&mut events).await;
    let requests = harness._server.request_bodies().await;
    assert!(
        requests
            .iter()
            .all(|body| !body.contains("deploy-procedure-body-marker")),
        "the skill body must never be delivered as a plain append"
    );
}
