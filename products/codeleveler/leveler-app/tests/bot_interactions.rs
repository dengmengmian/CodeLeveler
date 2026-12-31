//! Bot approvals and clarifications through the real Runtime: a Bot never
//! auto-approves, a pending request survives client disconnect, approval
//! decisions remain authoritative, and the durable Bot projection records
//! only what the Runtime actually asks and settles.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotAttentionKind, BotCreate, BotInteractionKind, BotInteractionState, BotRequest, BotResponse,
    BotRuntimeState, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ApprovalDecision, ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent,
    UiPendingInteraction, UiTaskStatus,
};
use leveler_local_transport::LocalRuntimeService;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

async fn ask_bots(client: &Arc<InProcessRuntimeClient>, request: BotRequest) -> BotResponse {
    let requester = leveler_client_protocol::SessionId::new(WORKSPACE_CHANNEL);
    let mut events = client.subscribe_session(&requester);
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::ManageBots {
            requester_session_id: requester.clone(),
            query_id: query_id.clone(),
            request: Box::new(request),
        })
        .await
        .expect("send ManageBots");
    loop {
        match tokio::time::timeout(Duration::from_secs(30), events.recv()).await {
            Ok(Ok(RuntimeEvent::BotManaged {
                query_id: answered,
                response,
                ..
            })) if answered == query_id => return *response,
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no Bot answer: {error}"),
        }
    }
}

fn expect_bot(response: BotResponse) -> leveler_client_protocol::bot::BotView {
    match response {
        BotResponse::Bot { bot } => *bot,
        other => panic!("expected Bot response, got {other:?}"),
    }
}

async fn get_bot(
    client: &Arc<InProcessRuntimeClient>,
    bot_id: &str,
) -> leveler_client_protocol::bot::BotView {
    expect_bot(
        ask_bots(
            client,
            BotRequest::Get {
                bot_ref: bot_id.to_owned(),
            },
        )
        .await,
    )
}

async fn open_chat(
    client: &Arc<InProcessRuntimeClient>,
    bot_id: &str,
) -> leveler_client_protocol::SessionId {
    match ask_bots(
        client,
        BotRequest::OpenChat {
            bot_ref: bot_id.to_owned(),
            session_id: None,
            new_session: false,
            request_id: Some(CommandId::generate()),
            placement: Default::default(),
        },
    )
    .await
    {
        BotResponse::Chat { session_id, .. } => session_id,
        other => panic!("expected Chat, got {other:?}"),
    }
}

async fn wait_for_event<T>(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    mut filter: impl FnMut(&RuntimeEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "expected Runtime event did not arrive"
        );
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Ok(event)) => {
                if let Some(value) = filter(&event) {
                    return value;
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => panic!("event stream closed"),
            Err(_) => panic!("expected Runtime event did not arrive"),
        }
    }
}

async fn wait_for_turn_end(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "turn did not settle");
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(event)) => match event {
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => return,
                _ => continue,
            },
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => panic!("turn event stream closed"),
            Err(_) => panic!("turn did not settle"),
        }
    }
}

async fn wait_for_pending(
    client: &Arc<InProcessRuntimeClient>,
    bot_id: &str,
    request_id: &str,
) -> leveler_client_protocol::bot::BotInteractionView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let view = get_bot(client, bot_id).await;
        if let Some(item) = view.pending.iter().find(|item| {
            item.request_id == request_id && item.state == BotInteractionState::Pending
        }) {
            assert_eq!(view.runtime_state, BotRuntimeState::NeedsUser);
            return item.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Bot pending interaction never became visible: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn bot_approvals_and_clarifications_are_real_persisted_and_human_settled() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-interactions-key");
    }
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false
"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();

    let server = MockServer::start(vec![
        // Turn 1: approval arrives with no client subscribed; later approved.
        tool_call_response(
            "call_perm_no_client",
            "request_permissions",
            serde_json::json!({"action": "connect to the test endpoint", "network": true}),
        ),
        text_response("turn-one-done"),
        // Turn 2: approval requested while a client is attached, then denied.
        tool_call_response(
            "call_perm_disconnect",
            "request_permissions",
            serde_json::json!({"action": "connect to the test endpoint", "network": true}),
        ),
        text_response("turn-two-done"),
        // Turn 3: clarification answered by the user.
        tool_call_response(
            "call_question",
            "request_user_input",
            serde_json::json!({"question": "Pick a branch", "options": ["Alpha", "Beta"]}),
        ),
        text_response("turn-three-done"),
    ])
    .await;
    std::fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();

    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        home.join("configs"),
        home.join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::parse("mock/m").unwrap();
    // Even a daemon started with auto-approve must never auto-approve a Bot.
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
        true,
    ));
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: "Interaction Bot".into(),
                    description: "Exercises human approvals".into(),
                    soul: Some("# Interaction SOUL\n".into()),
                    model: None,
                    thinking: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                },
            },
        )
        .await,
    );
    let session = open_chat(&client, bot.id.as_str()).await;

    // --- Turn 1: no client subscribed when the approval is raised ----------
    // Submit without holding a receiver: the approval must remain parked and
    // answerable, not be auto-denied or auto-approved by process flags.
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Ask for network permission.".into(),
            attachments: Vec::new(),
        })
        .await
        .expect("submit bot turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let pending_request = loop {
        let view = get_bot(&client, bot.id.as_str()).await;
        if let Some(item) = view.pending.iter().find(|item| {
            item.kind == BotInteractionKind::Approval
                && item.state == BotInteractionState::Pending
                && item.session_id == session
        }) {
            assert_eq!(view.runtime_state, BotRuntimeState::NeedsUser);
            break item.request_id.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a Bot approval was not left pending without a client: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let detached_approval = client.task_statuses(std::slice::from_ref(&session)).await;
    // Reconnect: the Runtime snapshot, not a Bot fabrication, owns the waiter.
    let mut events = client.subscribe_session(&session);
    let snapshot = client.snapshot(&session).await.unwrap();
    let approval_request = snapshot
        .pending_interactions
        .iter()
        .find_map(|item| match item {
            UiPendingInteraction::Approval(approval) if approval.id.as_str() == pending_request => {
                Some(approval.clone())
            }
            _ => None,
        })
        .expect("approval is live in the Runtime snapshot");
    assert!(
        approval_request.requires_human_consent,
        "a Bot approval is human-only consent"
    );
    // A standing/session-wide grant is refused: Bot consent binds this action.
    let widened = client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending_request.clone()),
            decision: ApprovalDecision::ApproveSession,
            session_id: session.clone(),
        })
        .await;
    assert!(
        widened.is_err(),
        "session-wide approval must not be available for a Bot: {widened:?}"
    );
    let still_pending = get_bot(&client, bot.id.as_str()).await;
    assert_eq!(
        still_pending
            .pending
            .iter()
            .find(|item| item.request_id == pending_request)
            .map(|item| item.state),
        Some(BotInteractionState::Pending)
    );
    client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending_request.clone()),
            decision: ApprovalDecision::ApproveOnce,
            session_id: session.clone(),
        })
        .await
        .expect("send approval decision");
    wait_for_turn_end(&mut events).await;
    let view = get_bot(&client, bot.id.as_str()).await;
    let approved = view
        .pending
        .iter()
        .find(|item| item.request_id == pending_request)
        .expect("approved interaction is recorded");
    assert_eq!(approved.kind, BotInteractionKind::Approval);
    assert_eq!(approved.state, BotInteractionState::Approved);
    assert!(approved.resolved_at.is_some());
    assert_eq!(view.runtime_state, BotRuntimeState::Idle);
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2);
    assert!(
        bodies[1].contains("ApproveOnce")
            || bodies[1].contains("approved")
            || bodies[1].contains("Granted")
            || bodies[1].contains("grant"),
        "the approved outcome reaches the model's tool result: {}",
        bodies[1]
    );

    // A second client may still hold the old approval after settlement.
    // Replaying the same decision cannot append a grant, turn or interaction.
    let settled = client.snapshot(&session).await.unwrap();
    let replay = client
        .send(ClientCommand::ApprovalDecision {
            request_id: leveler_core::ApprovalId::new(pending_request.clone()),
            decision: ApprovalDecision::ApproveOnce,
            session_id: session.clone(),
        })
        .await
        .expect_err("a settled approval cannot be replayed");
    assert!(replay.to_string().contains("already resolved"), "{replay}");
    let after = client.snapshot(&session).await.unwrap();
    assert_eq!(after.last_sequence, settled.last_sequence);
    assert!(after.pending_interactions.is_empty());
    assert_eq!(server.request_count(), 2);
    let BotResponse::List { bots } = ask_bots(&client, BotRequest::List).await else {
        panic!("list")
    };
    assert_eq!(bots[0].pending, view.pending);
    assert!(bots[0].attention.as_ref().unwrap().is_empty());

    // --- Turn 2: approval requested while attached, then denied -----------
    let mut events = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "Ask for network permission again.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit second turn");
    let request = wait_for_event(&mut events, |event| match event {
        RuntimeEvent::ApprovalRequested { request } => Some(request.id.clone()),
        _ => None,
    })
    .await;
    let pending = wait_for_pending(&client, bot.id.as_str(), request.as_str()).await;
    assert_eq!(pending.kind, BotInteractionKind::Approval);
    let BotResponse::List { bots } = ask_bots(&client, BotRequest::List).await else {
        panic!("list");
    };
    let listed = &bots[0];
    let items = listed.attention.as_ref().expect("local projection");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, BotAttentionKind::Approval);
    assert_eq!(items[0].session_id.as_ref(), Some(&session));
    assert_eq!(
        items[0].key,
        format!("interaction:{}", pending.interaction_id)
    );
    // Archive/Delete must not orphan a live pending interaction.
    let archive = ask_bots(
        &client,
        BotRequest::Archive {
            bot_ref: bot.id.to_string(),
        },
    )
    .await;
    assert!(
        matches!(
            archive,
            BotResponse::Error { ref code, .. } if code == "blocked"
        ),
        "archive with pending work must be refused: {archive:?}"
    );
    let delete = ask_bots(
        &client,
        BotRequest::Delete {
            bot_ref: bot.id.to_string(),
        },
    )
    .await;
    assert!(
        matches!(
            delete,
            BotResponse::Error { ref code, .. } if code == "blocked"
        ),
        "delete with pending work must be refused: {delete:?}"
    );
    // Disconnect the only client. A Bot approval stays live/re-answerable.
    drop(events);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let after_disconnect = get_bot(&client, bot.id.as_str()).await;
    assert_eq!(
        after_disconnect
            .pending
            .iter()
            .find(|item| item.request_id == request.as_str())
            .map(|item| item.state),
        Some(BotInteractionState::Pending),
        "client exit must not decide or cancel a Bot approval"
    );
    // A different session cannot answer this approval, even with a valid id.
    let other = app
        .create_session(&ModelRef::parse("mock/m").unwrap(), "other session")
        .await
        .unwrap();
    let _ = client
        .send(ClientCommand::ApprovalDecision {
            request_id: request.clone(),
            decision: ApprovalDecision::ApproveOnce,
            session_id: other,
        })
        .await;
    let cross_session = get_bot(&client, bot.id.as_str()).await;
    assert_eq!(
        cross_session
            .pending
            .iter()
            .find(|item| item.request_id == request.as_str())
            .map(|item| item.state),
        Some(BotInteractionState::Pending),
        "an approval is bound to its own session"
    );
    let mut events = client.subscribe_session(&session);
    let snapshot = client.snapshot(&session).await.unwrap();
    assert!(snapshot.pending_interactions.iter().any(|item| matches!(
        item,
        UiPendingInteraction::Approval(approval) if approval.id == request
    )));
    client
        .send(ClientCommand::ApprovalDecision {
            request_id: request.clone(),
            decision: ApprovalDecision::Deny,
            session_id: session.clone(),
        })
        .await
        .expect("deny approval");
    wait_for_turn_end(&mut events).await;
    let view = get_bot(&client, bot.id.as_str()).await;
    let denied = view
        .pending
        .iter()
        .find(|item| item.request_id == request.as_str())
        .unwrap();
    assert_eq!(denied.state, BotInteractionState::Denied);
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 4);
    assert!(
        bodies[3].contains("denied") || bodies[3].contains("Denied"),
        "the denied outcome reaches the model as denial: {}",
        bodies[3]
    );

    // --- Turn 3: clarification is answered, not silently skipped ----------
    let mut events = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "Ask me which branch.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit third turn");
    let clar_request = wait_for_event(&mut events, |event| match event {
        RuntimeEvent::ClarificationRequested { request } => Some(request.id.clone()),
        _ => None,
    })
    .await;
    let pending = wait_for_pending(&client, bot.id.as_str(), clar_request.as_str()).await;
    assert_eq!(pending.kind, BotInteractionKind::Clarification);
    let BotResponse::List { bots } = ask_bots(&client, BotRequest::List).await else {
        panic!("list");
    };
    let listed = &bots[0];
    let items = listed.attention.as_ref().expect("local projection");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, BotAttentionKind::Clarification);
    assert_eq!(items[0].session_id.as_ref(), Some(&session));
    assert_eq!(
        items[0].key,
        format!("interaction:{}", pending.interaction_id)
    );
    drop(events);
    let detached_question = client.task_statuses(std::slice::from_ref(&session)).await;
    let snapshot = client.snapshot(&session).await.unwrap();
    assert!(snapshot.pending_interactions.iter().any(|item| matches!(
        item,
        UiPendingInteraction::Clarification(question) if question.id == clar_request
    )));
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::AnswerClarification {
            request_id: clar_request.clone(),
            answer: "Alpha".into(),
            attachments: Vec::new(),
            session_id: Some(session.clone()),
        })
        .await
        .expect("answer clarification");
    wait_for_turn_end(&mut events).await;
    let view = get_bot(&client, bot.id.as_str()).await;
    for detached in [detached_approval, detached_question] {
        assert_eq!(
            detached.unwrap(),
            vec![(session.clone(), UiTaskStatus::WaitingUser)]
        );
    }
    let answered = view
        .pending
        .iter()
        .find(|item| item.request_id == clar_request.as_str())
        .unwrap();
    assert_eq!(answered.kind, BotInteractionKind::Clarification);
    assert_eq!(answered.state, BotInteractionState::Answered);
    let BotResponse::List { bots } = ask_bots(&client, BotRequest::List).await else {
        panic!("list");
    };
    let listed = &bots[0];
    let items = listed.attention.as_ref().expect("local projection");
    assert!(items.is_empty());
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 6);
    assert!(
        bodies[5].contains("Alpha"),
        "the human answer reaches the model rather than a fabricated skip: {}",
        bodies[5]
    );
}
