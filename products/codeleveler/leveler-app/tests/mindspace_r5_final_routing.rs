//! MSM: MindSpace Vault Markdown is the single long-term memory authority.
//!
//! Enabled but uninitialized MindSpace fails closed: memory commands return a
//! typed failure, create no hidden legacy store, and never auto-create a
//! Space. After the Space is initialized and bound, the same commands read,
//! write and forget real `06-Memory/` Vault notes and spend no model call.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, UiMemoryActionResult,
    UiMemoryFileContent, UiMemoryStatus,
};
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::MockServer;

fn config_home() -> &'static Path {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            r#"
[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    })
    .path()
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r5-final-routing-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

async fn wait_event<F>(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    mut predicate: F,
) -> RuntimeEvent
where
    F: FnMut(&RuntimeEvent) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(event)) => {
                if predicate(&event) {
                    return event;
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("expected runtime event did not arrive: {other:?}"),
        }
    }
}

async fn memory_action(
    client: &InProcessRuntimeClient,
    command: ClientCommand,
) -> UiMemoryActionResult {
    let query_id = match &command {
        ClientCommand::RunMemoryDream { query_id, .. }
        | ClientCommand::FlushMemory { query_id, .. }
        | ClientCommand::ToggleMemory { query_id, .. }
        | ClientCommand::ForgetMemory { query_id, .. }
        | ClientCommand::RememberMemory { query_id, .. } => query_id.clone(),
        _ => None,
    };
    let mut rx = client.subscribe();
    client.send(command).await.unwrap();
    let event = wait_event(&mut rx, |event| {
        matches!(
            event,
            RuntimeEvent::MemoryActionFinished { query_id: Some(id), .. }
                if Some(id) == query_id.as_ref()
        )
    })
    .await;
    let RuntimeEvent::MemoryActionFinished { result, .. } = event else {
        unreachable!()
    };
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_commands_fail_closed_until_mindspace_is_initialized_then_use_vault() {
    config_home();
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(vec![]).await;
    std::fs::write(
        root.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/m.yaml"),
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
        workspace.clone(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "routing").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));

    // --- Enabled but uninitialized: fail closed, never fall back to a hidden
    //     legacy memory store and never create the Space on memory commands.
    assert_eq!(app.knowledge_backend(), "disabled");
    let legacy_dir = root.path().join("memory");
    let mindspace_dir = root.path().join("mindspace");

    let query_id = CommandId::generate();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::QueryMemory {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
        })
        .await
        .unwrap();
    let event = wait_event(&mut rx, |event| {
        matches!(
            event,
            RuntimeEvent::MemoryLoaded { query_id: Some(id), .. } if id == &query_id
        )
    })
    .await;
    let RuntimeEvent::MemoryLoaded { status, .. } = event else {
        unreachable!()
    };
    let status: UiMemoryStatus = *status;
    assert_eq!(status.rollout, "active", "{status:?}");
    assert!(
        !status.enabled,
        "uninitialized memory is not usable: {status:?}"
    );
    assert!(
        status
            .global
            .error
            .as_deref()
            .is_some_and(|error| error.contains("not initialized")),
        "status reports why memory is unavailable: {status:?}"
    );

    let remembered = memory_action(
        &client,
        ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            content: "The deploy uses blue-green switches.".to_owned(),
        },
    )
    .await;
    assert!(!remembered.ok, "remember must fail closed: {remembered:?}");
    assert!(
        remembered.message.contains("not initialized"),
        "failure names the missing initialization: {remembered:?}"
    );

    let read_id = CommandId::generate();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::ReadMemoryFile {
            session_id: session.clone(),
            query_id: Some(read_id.clone()),
            scope: "global".to_owned(),
            path: "06-Memory/Preferences/anything.md".to_owned(),
        })
        .await
        .unwrap();
    let event = wait_event(&mut rx, |event| {
        matches!(
            event,
            RuntimeEvent::MemoryFileLoaded { query_id: Some(id), .. } if id == &read_id
        )
    })
    .await;
    let RuntimeEvent::MemoryFileLoaded { file, .. } = event else {
        unreachable!()
    };
    let file: UiMemoryFileContent = file;
    assert!(file.error.is_some(), "read fails closed: {file:?}");

    let forgotten = memory_action(
        &client,
        ClientCommand::ForgetMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            scope: "global".to_owned(),
            path: "06-Memory/Preferences/anything.md".to_owned(),
            content_hash: "0000000000000000000000000000000000000000000000000000000000000000"
                .to_owned(),
        },
    )
    .await;
    assert!(!forgotten.ok, "forget fails closed: {forgotten:?}");
    assert!(
        !legacy_dir.exists(),
        "no hidden legacy memory store is created"
    );
    assert!(
        !mindspace_dir.exists(),
        "memory commands never auto-create an uninitialized MindSpace Space"
    );

    // --- Initialize the Space and bind this workspace: the same commands
    //     now operate on real Vault Markdown under `06-Memory/`.
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "R5 Final Routing", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    assert_eq!(app.knowledge_backend(), "mindspace");

    let remembered = memory_action(
        &client,
        ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            content: "Remember that the deploy uses blue-green switches.".to_owned(),
        },
    )
    .await;
    assert!(remembered.ok, "{remembered:?}");
    let note_path = remembered
        .message
        .strip_prefix("Saved to memory: ")
        .unwrap_or_else(|| panic!("unexpected message: {remembered:?}"))
        .trim()
        .to_owned();
    assert!(
        note_path.starts_with("06-Memory/Preferences/") && note_path.ends_with(".md"),
        "explicit remember writes a unified Vault memory note: {note_path}"
    );
    let note_file = ms_config.vault_path.join(&note_path);
    let note_text = std::fs::read_to_string(&note_file).unwrap();
    assert!(note_text.contains("mkp_type: memory"), "{note_text}");
    assert!(note_text.contains("mkp_status: active"), "{note_text}");
    assert!(note_text.contains("blue-green switches"), "{note_text}");

    let read_id = CommandId::generate();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::ReadMemoryFile {
            session_id: session.clone(),
            query_id: Some(read_id.clone()),
            scope: "global".to_owned(),
            path: note_path.clone(),
        })
        .await
        .unwrap();
    let event = wait_event(&mut rx, |event| {
        matches!(
            event,
            RuntimeEvent::MemoryFileLoaded { query_id: Some(id), .. } if id == &read_id
        )
    })
    .await;
    let RuntimeEvent::MemoryFileLoaded { file, .. } = event else {
        unreachable!()
    };
    let file: UiMemoryFileContent = file;
    assert!(file.error.is_none(), "{file:?}");
    assert!(file.content.contains("blue-green switches"));

    let forgotten = memory_action(
        &client,
        ClientCommand::ForgetMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            scope: "global".to_owned(),
            path: note_path,
            content_hash: file.content_hash.clone(),
        },
    )
    .await;
    assert!(forgotten.ok, "forget failed: {forgotten:?}");
    assert!(!note_file.exists(), "the forgotten Vault note is gone");
    assert_eq!(
        server.request_count(),
        0,
        "memory commands never spend a model call on their own"
    );
}
