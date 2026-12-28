//! Bot lifecycle against a genuinely running turn: archive/delete refuse to
//! orphan live work, Pause blocks new submissions while an in-flight turn
//! continues, `cancel_active` settles it through the Runtime cancel path, and
//! Resume allows a fresh turn to complete.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotLifecycle, BotRequest, BotResponse, BotRuntimeState, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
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

async fn ask_bots(client: &Arc<InProcessRuntimeClient>, request: BotRequest) -> BotResponse {
    let requester = SessionId::new(WORKSPACE_CHANNEL);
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
        match tokio::time::timeout(Duration::from_secs(15), events.recv()).await {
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
        other => panic!("expected Bot, got {other:?}"),
    }
}

fn expect_error(response: BotResponse) -> (String, String) {
    match response {
        BotResponse::Error { code, message, .. } => (code, message),
        other => panic!("expected Error, got {other:?}"),
    }
}

async fn wait_bot_state(
    client: &Arc<InProcessRuntimeClient>,
    bot_id: &str,
    state: BotRuntimeState,
) -> leveler_client_protocol::bot::BotView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let view = expect_bot(
            ask_bots(
                client,
                BotRequest::Get {
                    bot_ref: bot_id.to_owned(),
                },
            )
            .await,
        );
        if view.runtime_state == state {
            return view;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Bot never reached {state:?}: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[tokio::test]
async fn running_bot_protects_archive_delete_and_pause_cancel_active_settles_the_turn() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-background-key");
    }
    std::fs::write(
        home.path().join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = false
"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.path().join("configs/models")).unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![
        // First turn streams a chunk and then stays in flight until cancelled.
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"working\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        text_response("after-resume-done"),
    ])
    .await;
    std::fs::write(
        home.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.path().join("configs/models/m.yaml"),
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
        home.path().join("configs"),
        home.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::parse("mock/m").unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = expect_bot(
        ask_bots(
            &client,
            BotRequest::Create {
                request_id: None,
                create: BotCreate {
                    name: "Long Running Bot".into(),
                    description: String::new(),
                    soul: Some("# Long Running SOUL\n".into()),
                    model: None,
                    default_workspace: Some(workspace.path().display().to_string()),
                    permission_mode: None,
                    allowed_tools: Some(vec!["read".into()]),
                    allowed_skills: Some(Vec::new()),
                    allowed_mcp: Some(Vec::new()),
                    knowledge_read: Some(Vec::new()),
                    knowledge_write: Some(Vec::new()),
                },
            },
        )
        .await,
    );
    let session = match ask_bots(
        &client,
        BotRequest::OpenChat {
            bot_ref: bot.id.to_string(),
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
    };
    let mut events = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "Start long work.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit long turn");
    let running = wait_bot_state(&client, bot.id.as_str(), BotRuntimeState::Running).await;
    // Ensure the scripted provider request was actually read and its gated
    // response consumed before we cancel this turn.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "provider request never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(running.sessions.len(), 1);
    assert_eq!(
        running.sessions[0].runtime_state,
        BotRuntimeState::Running,
        "the Bot view reports the live Runtime turn"
    );

    // Archive/Delete must not orphan a live turn.
    let (code, message) = expect_error(
        ask_bots(
            &client,
            BotRequest::Archive {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("running"), "{message}");
    let (code, message) = expect_error(
        ask_bots(
            &client,
            BotRequest::Delete {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(code, "blocked", "{message}");
    assert!(message.contains("running"), "{message}");

    // Pause without cancel stops new submissions but leaves the turn running.
    let paused = expect_bot(
        ask_bots(
            &client,
            BotRequest::Pause {
                bot_ref: bot.id.to_string(),
                cancel_active: false,
            },
        )
        .await,
    );
    assert_eq!(paused.lifecycle, BotLifecycle::Paused);
    assert_eq!(paused.runtime_state, BotRuntimeState::Running);
    let refused = client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "blocked while paused".into(),
            attachments: Vec::new(),
        })
        .await
        .expect_err("paused Bot blocks new work");
    assert!(refused.to_string().contains("paused"), "{refused}");

    // Explicit cancel_active settles the live turn through Runtime cancellation.
    let cancelled = expect_bot(
        ask_bots(
            &client,
            BotRequest::Pause {
                bot_ref: bot.id.to_string(),
                cancel_active: true,
            },
        )
        .await,
    );
    assert_eq!(cancelled.lifecycle, BotLifecycle::Paused);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await {
                Ok(RuntimeEvent::TurnCancelled)
                | Ok(RuntimeEvent::TaskCancelled)
                | Ok(RuntimeEvent::TurnInterrupted)
                | Ok(RuntimeEvent::TurnFailed { .. }) => break,
                Ok(_) | Err(_) => continue,
            }
        }
    })
    .await
    .expect("cancel_active settles the turn");
    release.notify_waiters();
    wait_bot_state(&client, bot.id.as_str(), BotRuntimeState::Idle).await;

    // Resume permits a fresh turn, which completes and records its response.
    let resumed = expect_bot(
        ask_bots(
            &client,
            BotRequest::Resume {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(resumed.lifecycle, BotLifecycle::Active);
    let mut events = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "Work after resume.".into(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit after resume");
    let outcome = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await {
                Ok(RuntimeEvent::TurnCompleted)
                | Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })
                | Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. })
                | Ok(RuntimeEvent::TurnAnswered)
                | Ok(RuntimeEvent::TurnTruncated { .. })
                | Ok(RuntimeEvent::TurnIncomplete { .. }) => break Ok(()),
                Ok(RuntimeEvent::TurnFailed { error, .. }) => {
                    break Err(format!("resumed Bot turn failed: {error}"));
                }
                Ok(RuntimeEvent::TurnCancelled) | Ok(RuntimeEvent::TurnInterrupted) => {
                    break Err("resumed Bot turn was cancelled".to_owned());
                }
                Ok(_) | Err(_) => continue,
            }
        }
    })
    .await
    .expect("resumed turn settles");
    if let Err(error) = outcome {
        panic!("{error}");
    }
    let view = wait_bot_state(&client, bot.id.as_str(), BotRuntimeState::Idle).await;
    assert_eq!(view.sessions.len(), 1);
    assert_eq!(
        server.request_bodies().await.len(),
        2,
        "both the cancelled and resumed turns reached the provider exactly once"
    );
}
