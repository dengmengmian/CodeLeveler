//! Bot knowledge contributions never fall back to legacy memory when the
//! shared MindSpace is disabled, and the legacy `/remember` path refuses
//! credential-shaped content instead of storing it as ordinary knowledge.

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
async fn disabled_mindspace_refuses_bot_knowledge_and_legacy_remember_blocks_secrets() {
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
                allowed_tools: Some(vec!["read".into()]),
                allowed_skills: Some(Vec::new()),
                allowed_mcp: Some(Vec::new()),
                knowledge_read: Some(vec!["*".into()]),
                knowledge_write: Some(vec!["00-Inbox/".into()]),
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

    // Session `/remember` for a Bot with MindSpace disabled: explicit refusal.
    let marker = "BOT_LEGACY_FALLBACK_MARKER_4119";
    let result = remember_session(&client, &session, marker).await;
    assert!(
        !result.ok,
        "Bot remember must fail closed without MindSpace"
    );
    assert!(result.message.contains("MindSpace"), "{}", result.message);

    // Protocol contribution with MindSpace disabled: explicit refusal too.
    let response = ask_bots(
        &client,
        BotRequest::Remember {
            bot_ref: bot.id.to_string(),
            content: format!("{marker}\nMust not enter legacy memory."),
        },
    )
    .await;
    let memory_result = match response {
        BotResponse::Memory { result, .. } => result,
        other => panic!("expected Memory, got {other:?}"),
    };
    assert!(
        !memory_result.ok,
        "Bot contribution refused without MindSpace"
    );
    assert!(
        memory_result.message.contains("MindSpace"),
        "{}",
        memory_result.message
    );
    let escaped = files_containing(home.path(), marker);
    assert!(
        escaped.is_empty(),
        "a Bot contribution must never fall back to legacy memory: {escaped:?}"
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
