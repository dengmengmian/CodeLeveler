//! Memory facts stay active while MindSpace knowledge governance is enabled.
//!
//! The former exclusive single-route contract was superseded by the product
//! decision that Memory owns durable facts (remember/forget/recall) and
//! MindSpace owns user-visible Markdown knowledge. This test pins the new
//! contract through the real in-process runtime: memory commands always act
//! on the Memory store, an uninitialized MindSpace space is never created by
//! memory commands, and the MindSpace backend still reports its own route.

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
async fn memory_commands_act_on_memory_while_mindspace_enabled_and_uninitialized() {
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

    // --- Enabled but uninitialized: the MindSpace knowledge route is still
    // disabled, but Memory facts remain fully available and never create a
    // MindSpace Space by themselves.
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
    assert!(status.enabled && status.capture_enabled, "{status:?}");

    let remembered = memory_action(
        &client,
        ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            content: "The deploy uses blue-green switches.".to_owned(),
        },
    )
    .await;
    assert!(remembered.ok, "remember failed: {remembered:?}");
    assert!(
        remembered.message.contains("Saved to global memory"),
        "{remembered:?}"
    );
    assert!(
        !mindspace_dir.exists(),
        "remembering a Memory fact must not initialize a MindSpace Space"
    );
    let global_inbox = legacy_dir.join("global/observations/_inbox");
    let notes: Vec<_> = std::fs::read_dir(&global_inbox)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(notes.len(), 1, "one explicit Memory observation");
    let note_text = std::fs::read_to_string(&notes[0]).unwrap();
    assert!(note_text.contains("The deploy uses blue-green switches."));

    // Read and forget target the Memory store even with MindSpace enabled.
    let read_id = CommandId::generate();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::ReadMemoryFile {
            session_id: session.clone(),
            query_id: Some(read_id.clone()),
            scope: "global".to_owned(),
            path: notes[0]
                .strip_prefix(legacy_dir.join("global"))
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/"),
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
    assert!(
        file.content
            .contains("The deploy uses blue-green switches.")
    );

    let relative = notes[0]
        .strip_prefix(legacy_dir.join("global"))
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let forgotten = memory_action(
        &client,
        ClientCommand::ForgetMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            scope: "global".to_owned(),
            path: relative,
            content_hash: file.content_hash.clone(),
        },
    )
    .await;
    assert!(forgotten.ok, "forget failed: {forgotten:?}");
    assert!(!notes[0].exists(), "the forgotten Memory file is gone");

    // Robotic maintenance commands are Memory operations, not MindSpace ones.
    let dream = memory_action(
        &client,
        ClientCommand::RunMemoryDream {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            batch: false,
        },
    )
    .await;
    assert!(
        dream.ok,
        "manual dream with nothing pending is a clean no-op: {dream:?}"
    );
    let flush = memory_action(
        &client,
        ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
        },
    )
    .await;
    assert!(flush.ok, "flush of an empty queue drains: {flush:?}");
    let toggle = memory_action(
        &client,
        ClientCommand::ToggleMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            enabled: false,
        },
    )
    .await;
    assert!(toggle.ok, "toggle is a session preference: {toggle:?}");
    assert!(
        !mindspace_dir.exists(),
        "no memory command may create MindSpace state"
    );

    // --- Initialize the Space and bind this workspace: MindSpace knowledge
    // route activates, while the same Memory facts keep working.
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "R5 Final Routing", SpaceKind::Personal).unwrap();
    let home_path = ms_config.vault_path.join("Home.md");
    if home_path.exists() {
        std::fs::remove_file(&home_path).unwrap();
    }
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    assert_eq!(app.knowledge_backend(), "mindspace");

    let vault_before: Vec<_> = std::fs::read_dir(&ms_config.vault_path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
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
    assert!(
        remembered.message.contains("Saved to global memory"),
        "remember stays a Memory fact: {remembered:?}"
    );
    let vault_after: Vec<_> = std::fs::read_dir(&ms_config.vault_path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let mut before = vault_before;
    let mut after = vault_after;
    before.sort();
    after.sort();
    assert_eq!(
        before, after,
        "remembering a Memory fact must not create a Vault note"
    );
    assert_eq!(
        server.request_count(),
        0,
        "memory commands never spend a model call on their own"
    );
}
