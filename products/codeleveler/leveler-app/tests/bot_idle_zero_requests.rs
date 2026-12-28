//! An idle persistent Bot makes no model request: creation, Home chat open,
//! list/get/pending reads and ordinary waiting never reach the provider.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{BotCreate, BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::MockServer;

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
        match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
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

#[tokio::test]
async fn idle_bot_management_and_waiting_make_zero_provider_requests() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    let server = MockServer::start(Vec::new()).await;
    std::fs::write(
        home.path().join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = true
away_summary = true

[mindspace]
enabled = false
"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.path().join("configs/models")).unwrap();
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
        app,
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    let bot = match ask_bots(
        &client,
        BotRequest::Create {
            request_id: Some(CommandId::generate()),
            create: BotCreate {
                name: "Idle Bot".into(),
                description: "Does nothing until asked".into(),
                soul: Some("# Idle SOUL\n".into()),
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
    .await
    {
        BotResponse::Bot { bot } => *bot,
        other => panic!("expected Bot, got {other:?}"),
    };
    // Opening Home chat creates a session and thread, but runs no turn.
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
    for request in [
        BotRequest::List,
        BotRequest::Get {
            bot_ref: bot.id.to_string(),
        },
        BotRequest::Get {
            bot_ref: bot.id.to_string(),
        },
    ] {
        let _ = ask_bots(&client, request).await;
    }
    let _ = client.snapshot(&session).await.unwrap();
    // A client may ask for post-turn assists; a Bot session must ignore them
    // rather than starting an unlabelled model request.
    client
        .send(ClientCommand::RequestPromptSuggestion {
            session_id: session.clone(),
        })
        .await
        .expect("send prompt suggestion request");
    client
        .send(ClientCommand::RequestAwaySummary {
            session_id: session.clone(),
        })
        .await
        .expect("send away summary request");
    // Wait longer than any status refresh interval without submitting work.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        server.request_count(),
        0,
        "an idle Bot must not poll the model or start background work"
    );
}
