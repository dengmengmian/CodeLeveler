//! Knowledge authority follows the ordinary Agent surface for Bots too: with
//! MindSpace disabled, session `/remember` and the Bot contribution request use
//! the same legacy global memory store, while credential-shaped content is
//! refused everywhere and never written to disk.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{BotCreate, BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;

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

async fn remember_session(
    client: &Arc<InProcessRuntimeClient>,
    session: &SessionId,
    content: &str,
) -> leveler_client_protocol::UiMemoryActionResult {
    let mut events = client.subscribe_session(session);
    let query_id = CommandId::generate();
    client
        .issue(
            session.clone(),
            ClientCommand::RememberMemory {
                session_id: session.clone(),
                query_id: Some(query_id.clone()),
                content: content.to_owned(),
            },
        )
        .await
        .expect("issue remember");
    loop {
        match tokio::time::timeout(Duration::from_secs(15), events.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished {
                query_id: answered,
                result,
            })) if answered.as_ref() == Some(&query_id) => return result,
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no memory answer: {error}"),
        }
    }
}

fn files_containing(root: &std::path::Path, needle: &str) -> Vec<std::path::PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(text) = std::fs::read_to_string(&path)
                && text.contains(needle)
            {
                hits.push(path);
            }
        }
    }
    hits
}

#[tokio::test]
async fn disabled_mindspace_bot_remember_matches_ordinary_memory_and_blocks_secrets() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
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
    std::fs::write(
        home.path().join("configs/providers/mock.yaml"),
        "id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9/v1\n",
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
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    let bot = match ask_bots(
        &client,
        BotRequest::Create {
            request_id: None,
            create: BotCreate {
                name: "No Knowledge Bot".into(),
                description: String::new(),
                soul: Some("# No Knowledge SOUL\n".into()),
                model: None,
                default_workspace: Some(workspace.path().display().to_string()),
                permission_mode: None,
            },
        },
    )
    .await
    {
        BotResponse::Bot { bot } => *bot,
        other => panic!("expected Bot, got {other:?}"),
    };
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

    // Session `/remember` for a Bot with MindSpace disabled uses the same
    // legacy global memory authority as an ordinary Agent session.
    let marker = "BOT_LEGACY_MEMORY_MARKER_4119";
    let result = remember_session(&client, &session, marker).await;
    assert!(
        result.ok,
        "Bot session remember uses the ordinary memory path without MindSpace: {}",
        result.message
    );
    assert!(
        result.message.contains("global memory"),
        "{}",
        result.message
    );
    assert!(
        !files_containing(home.path(), marker).is_empty(),
        "the Bot note reached the legacy memory store"
    );

    // The Bot contribution request follows the same ordinary authority.
    let protocol_marker = "BOT_PROTOCOL_MEMORY_MARKER_5123";
    let response = ask_bots(
        &client,
        BotRequest::Remember {
            bot_ref: bot.id.to_string(),
            content: format!("{protocol_marker}\nShared legacy memory note."),
        },
    )
    .await;
    let memory_result = match response {
        BotResponse::Memory { result, .. } => result,
        other => panic!("expected Memory, got {other:?}"),
    };
    assert!(
        memory_result.ok,
        "Bot contribution uses the ordinary memory authority: {}",
        memory_result.message
    );
    assert!(
        memory_result.message.contains("global memory"),
        "{}",
        memory_result.message
    );
    assert!(
        !files_containing(home.path(), protocol_marker).is_empty(),
        "the contribution reached the legacy memory store"
    );

    // A credential shape is refused on both Bot entry points and never stored.
    let bot_secret = "sk-TESTONLY-bot-legacy-canary-00000000000000000000";
    let secret_session = remember_session(&client, &session, bot_secret).await;
    assert!(!secret_session.ok, "credential-shaped Bot note must fail");
    assert!(
        secret_session.message.contains("credential") || secret_session.message.contains("secret"),
        "{}",
        secret_session.message
    );
    let secret_protocol = ask_bots(
        &client,
        BotRequest::Remember {
            bot_ref: bot.id.to_string(),
            content: format!("api_key = {bot_secret}"),
        },
    )
    .await;
    let secret_protocol = match secret_protocol {
        BotResponse::Memory { result, .. } => result,
        other => panic!("expected Memory, got {other:?}"),
    };
    assert!(
        !secret_protocol.ok,
        "Bot contribution must refuse a credential-shaped note"
    );
    assert!(
        files_containing(home.path(), bot_secret).is_empty(),
        "the Bot secret must not be written to any memory file"
    );

    // Ordinary legacy `/remember` with a credential shape is refused and not
    // stored anywhere; a safe note still follows the normal legacy path.
    let ordinary = app
        .create_session(&model, "ordinary remember")
        .await
        .unwrap();
    let secret = "sk-TESTONLY-legacy-canary-000000000000000000000000";
    let refused = remember_session(&client, &ordinary, secret).await;
    assert!(!refused.ok, "credential-shaped note must not be stored");
    assert!(
        refused.message.contains("credential") || refused.message.contains("secret"),
        "{}",
        refused.message
    );
    assert!(
        files_containing(home.path(), secret).is_empty(),
        "the secret must not be written to any memory file"
    );
    let safe_marker = "ORDINARY_SAFE_MEMORY_NOTE_4431";
    let saved = remember_session(&client, &ordinary, safe_marker).await;
    assert!(
        saved.ok,
        "ordinary safe note still saves: {}",
        saved.message
    );
    assert!(
        !files_containing(home.path(), safe_marker).is_empty(),
        "the ordinary note reached the normal memory store"
    );
}
