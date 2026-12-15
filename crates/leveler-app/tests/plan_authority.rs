//! Explicit Plan collaboration authority contract.
//!
//! Plan is a structural read-only phase: only Safe tools run, an ordinary
//! clarification answer never authorizes implementation, and implementation
//! starts only through a structured Plan -> Chat transition that validates the
//! session axis and the declared plan. Chat and Goal never accept a plan
//! confirmation, and Plan -> Goal is only the user's explicit axis choice.

#[path = "support/observed_command.rs"]
mod observed_command;
use observed_command::ObservedSettings;

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ApprovalPolicy, ClientCommand, InteractiveRuntimeClient, PermissionProfile as WirePermission,
    RuntimeEvent,
};
use leveler_core::SessionId;
use leveler_local_transport::LocalRuntimeService;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{EngineStores, SessionRepository, TurnRepository};
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() {
    static EMPTY_HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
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
            "index": 0,
            "id": id,
            "type": "function",
            "function": {
                "name": name,
                "arguments": arguments.to_string()
            }
        }]}}]})
        .to_string(),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
    ])
}

fn write_plan_file() -> MockResponse {
    tool_call(
        "c-write",
        "write",
        serde_json::json!({"path": "plan-wrote.txt", "content": "must not exist"}),
    )
}

fn declare_plan() -> MockResponse {
    tool_call(
        "c-plan",
        "update_plan",
        serde_json::json!({"plan": [
            {"step": "inspect the repository", "status": "pending"},
            {"step": "run the checks", "status": "pending"}
        ]}),
    )
}

fn ask_question() -> MockResponse {
    tool_call(
        "c-question",
        "request_user_input",
        serde_json::json!({"question": "Which target?", "options": ["A", "B"]}),
    )
}

async fn harness(
    responses: Vec<MockResponse>,
) -> (
    tempfile::TempDir,
    MockServer,
    Arc<Application>,
    Arc<InProcessRuntimeClient>,
) {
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
    let app = Arc::new(Application::assemble(layout).unwrap());
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        ModelRef::new("mock", "m"),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    (tmp, server, app, client)
}

fn request(
    goal: &str,
    collaboration: leveler_local_transport::CollaborationMode,
    approval: ApprovalPolicy,
) -> leveler_local_transport::CreateSessionRequest {
    leveler_local_transport::CreateSessionRequest {
        request_id: None,
        workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
        goal: goal.to_string(),
        model: None,
        mode: WirePermission::Assisted,
        permission_contract: None,
        approval_policy: approval,
        collaboration,
    }
}

async fn collaboration_of(app: &Application, session: &SessionId) -> String {
    let db = app.open_database().await.unwrap();
    SessionRepository::new(&db)
        .get(session)
        .await
        .unwrap()
        .unwrap()
        .collaboration
}

async fn wait_terminal(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(event)) => match event {
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted
                | RuntimeEvent::TaskCancelled => return,
                _ => continue,
            },
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("the turn never settled"),
        }
    }
}

async fn wait_clarification(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
) -> leveler_client_protocol::UiClarificationRequest {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::ClarificationRequested { request })) => return request,
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                panic!("the plan turn failed before asking: {error}")
            }
            Ok(Ok(_)) => {}
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            _ => panic!("the plan clarification never arrived"),
        }
    }
}

async fn assert_no_goals(stores: &EngineStores, session: &SessionId) {
    if let Some(task) = stores.tasks.task_for_session(session).await.unwrap() {
        assert!(
            stores.goals.for_task(&task).await.unwrap().is_empty(),
            "Plan mode and plan confirmation never create a Goal"
        );
    }
}

async fn turn_count(app: &Application, session: &SessionId) -> usize {
    let db = app.open_database().await.unwrap();
    TurnRepository::new(&db).list(session).await.unwrap().len()
}

/// A Plan session cannot write even under an auto-approving permission
/// policy: implementation needs the user's explicit transition to Chat.
#[tokio::test]
async fn plan_write_is_denied_even_with_auto_approve() {
    use leveler_local_transport::CollaborationMode;

    let (tmp, server, app, client) = harness(vec![write_plan_file(), text("planned")]).await;
    let session = client
        .create_session(request(
            "plan the change",
            CollaborationMode::Plan,
            ApprovalPolicy::AutoApprove,
        ))
        .await
        .unwrap()
        .session
        .id;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "plan the change".to_string(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    assert!(
        !tmp.path().join("plan-wrote.txt").exists(),
        "Plan mode must not write before the user authorizes implementation"
    );
    assert_eq!(collaboration_of(&app, &session).await, "plan");
    let bodies = server.request_bodies().await;
    assert!(
        bodies[0].contains("update_plan"),
        "plan keeps the plan control"
    );
    assert!(
        !bodies[0].contains("\"update_goal\""),
        "plan has no goal executor"
    );
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    let event_types = stores
        .events
        .load(&session)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.event_type)
        .collect::<Vec<_>>();
    assert!(
        !event_types.iter().any(|kind| kind == "approval_requested"),
        "Plan read-only refusals are not approval prompts: {event_types:?}"
    );
    assert_no_goals(&stores, &session).await;
}

/// Answering an ordinary clarification question stays inside the same
/// read-only Plan turn: it cannot authorize a write or change the axis.
#[tokio::test]
async fn plan_clarification_answer_never_authorizes_implementation() {
    use leveler_local_transport::CollaborationMode;

    let (tmp, _server, app, client) =
        harness(vec![ask_question(), write_plan_file(), text("plan ready")]).await;
    let session = client
        .create_session(request(
            "plan the change",
            CollaborationMode::Plan,
            ApprovalPolicy::AutoApprove,
        ))
        .await
        .unwrap()
        .session
        .id;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "plan the change".to_string(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    let asked = wait_clarification(&mut events).await;
    client
        .send(ClientCommand::AnswerClarification {
            request_id: asked.id,
            answer: "A".to_string(),
            attachments: Vec::new(),
            session_id: Some(session.clone()),
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    assert!(
        !tmp.path().join("plan-wrote.txt").exists(),
        "a clarification answer is data, not implementation authorization"
    );
    assert_eq!(collaboration_of(&app, &session).await, "plan");
    assert_eq!(
        turn_count(&app, &session).await,
        1,
        "the answer continues the same turn"
    );
}

/// Confirming a plan requires the explicit Plan axis and the exact current
/// declared plan; success is the structured Plan -> Chat transition.
#[tokio::test]
async fn plan_confirmation_requires_plan_axis_and_current_declaration() {
    use leveler_local_transport::CollaborationMode;

    let (tmp, server, app, client) = harness(vec![
        declare_plan(),
        text("plan ready"),
        text("implemented"),
    ])
    .await;
    let session = client
        .create_session(request(
            "plan the change",
            CollaborationMode::Plan,
            ApprovalPolicy::Interactive,
        ))
        .await
        .unwrap()
        .session
        .id;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "plan the change".to_string(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;
    assert_eq!(collaboration_of(&app, &session).await, "plan");
    let snapshot = client.snapshot(&session).await.unwrap();
    let plan = snapshot.plan.expect("the declared plan is the proposal");
    let content = plan
        .steps
        .iter()
        .map(|step| format!("{}. {}", step.index, step.description))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(content.contains("inspect the repository"), "{content}");

    let stale = client
        .send(ClientCommand::ConfirmPlan {
            session_id: session.clone(),
            content: "0. something else".to_string(),
        })
        .await;
    assert!(
        stale.is_err(),
        "a body that does not match the declared plan is refused"
    );
    assert_eq!(collaboration_of(&app, &session).await, "plan");

    client
        .send(ClientCommand::ConfirmPlan {
            session_id: session.clone(),
            content: content.clone(),
        })
        .await
        .unwrap();
    wait_terminal(&mut events).await;

    assert_eq!(collaboration_of(&app, &session).await, "chat");
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    assert_no_goals(&stores, &session).await;
    let bodies = server.request_bodies().await;
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("Execute the confirmed plan")
                && body.contains("inspect the repository")
                && body.contains("run the checks")),
        "the Chat implementation turn carries the authoritative plan: {bodies:?}"
    );
    assert!(
        bodies.iter().all(|body| !body.contains("\"update_goal\"")),
        "the confirmed plan runs Chat, not Goal"
    );
    assert!(!tmp.path().join("plan-wrote.txt").exists());

    // The durable transition survives a new process reading the same state.
    let reopened = Application::assemble(Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    ))
    .unwrap();
    assert_eq!(collaboration_of(&reopened, &session).await, "chat");
}

/// Chat and Goal refuse a plan confirmation; Goal is never downgraded to Chat
/// by a Plan command, and only explicit axis choice enters Goal from Plan.
#[tokio::test]
async fn confirm_plan_is_refused_outside_plan_and_goal_is_explicit() {
    use leveler_local_transport::CollaborationMode;

    let (_tmp, _server, app, client) = harness(vec![]).await;
    let chat = client
        .create_session(request(
            "chat",
            CollaborationMode::Chat,
            ApprovalPolicy::Interactive,
        ))
        .await
        .unwrap()
        .session
        .id;
    let error = client
        .send(ClientCommand::ConfirmPlan {
            session_id: chat.clone(),
            content: "0. anything".to_string(),
        })
        .await
        .expect_err("Chat is not a Plan session");
    assert!(error.to_string().contains("Plan mode"), "{error}");
    assert_eq!(collaboration_of(&app, &chat).await, "chat");
    assert_eq!(turn_count(&app, &chat).await, 0);

    let goal = client
        .create_session(request(
            "goal",
            CollaborationMode::Goal,
            ApprovalPolicy::Interactive,
        ))
        .await
        .unwrap()
        .session
        .id;
    let error = client
        .send(ClientCommand::ConfirmPlan {
            session_id: goal.clone(),
            content: "0. anything".to_string(),
        })
        .await
        .expect_err("Goal is not a Plan session");
    assert!(error.to_string().contains("Plan mode"), "{error}");
    assert_eq!(collaboration_of(&app, &goal).await, "goal");
    assert_eq!(turn_count(&app, &goal).await, 0);

    // Plan -> Goal is only the user's explicit axis selection; it creates no
    // Goal row by itself and no implementation turn.
    let plan = client
        .create_session(request(
            "plan",
            CollaborationMode::Plan,
            ApprovalPolicy::Interactive,
        ))
        .await
        .unwrap()
        .session
        .id;
    client
        .send_observed(ClientCommand::SetProductAxes {
            session_id: plan.clone(),
            work_profile: "single".to_string(),
            collaboration: "goal".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(collaboration_of(&app, &plan).await, "goal");
    assert_eq!(turn_count(&app, &plan).await, 0);
}
