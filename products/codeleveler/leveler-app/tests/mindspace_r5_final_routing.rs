//! R5 Final single-route contract: enabling MindSpace owns every memory
//! command and fail-closed states never fall back to Legacy Memory writes.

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
async fn mindspace_owns_memory_commands_and_fails_closed_without_legacy_fallback() {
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

    // --- Enabled but uninitialized: fail closed, never touch Legacy Memory.
    assert_eq!(app.knowledge_backend(), "disabled");
    let legacy_dir = root.path().join("memory");
    assert!(!legacy_dir.exists());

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
    assert_eq!(status.rollout, "mindspace", "{status:?}");
    assert!(!status.enabled && !status.capture_enabled, "{status:?}");
    assert!(
        !legacy_dir.exists(),
        "status projection must not open the legacy store"
    );

    let remembered = memory_action(
        &client,
        ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            content: "Must not write legacy while MindSpace is enabled but unavailable.".to_owned(),
        },
    )
    .await;
    assert!(
        !remembered.ok && remembered.message.contains("MindSpace"),
        "'/remember' must fail closed instead of writing legacy: {remembered:?}"
    );
    assert!(
        !legacy_dir.exists(),
        "fail-closed /remember must not create Legacy Memory"
    );
    assert!(
        !root.path().join("mindspace").exists(),
        "fail-closed /remember must not create MindSpace state"
    );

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
        !dream.ok && dream.message.contains("MindSpace"),
        "legacy dream must be rejected: {dream:?}"
    );
    let flush = memory_action(
        &client,
        ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
        },
    )
    .await;
    assert!(
        !flush.ok && flush.message.contains("MindSpace"),
        "legacy flush must be rejected: {flush:?}"
    );
    let toggle = memory_action(
        &client,
        ClientCommand::ToggleMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            enabled: true,
        },
    )
    .await;
    assert!(
        !toggle.ok && toggle.message.contains("MindSpace"),
        "legacy toggle must be rejected: {toggle:?}"
    );
    let forget = memory_action(
        &client,
        ClientCommand::ForgetMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            scope: "global".to_owned(),
            path: "topics/sentinel.md".to_owned(),
            content_hash: "0".repeat(64),
        },
    )
    .await;
    assert!(
        !forget.ok && forget.message.contains("MindSpace"),
        "legacy forget must be rejected: {forget:?}"
    );
    let read_id = CommandId::generate();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::ReadMemoryFile {
            session_id: session.clone(),
            query_id: Some(read_id.clone()),
            scope: "global".to_owned(),
            path: "topics/sentinel.md".to_owned(),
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
    assert!(
        file.error
            .as_deref()
            .is_some_and(|error| error.contains("MindSpace")),
        "legacy read must be rejected: {file:?}"
    );
    assert!(file.content.is_empty());
    assert!(!legacy_dir.exists());

    // --- Initialize the Space and bind this workspace: MindSpace owns writes.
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

    // Pre-existing legacy bytes must stay untouched by every command.
    let sentinel = legacy_dir.join("global/topics/sentinel.md");
    std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    let sentinel_bytes = b"LEGACY_SENTINEL_MUST_SURVIVE";
    std::fs::write(&sentinel, sentinel_bytes).unwrap();
    let sentinel_hash = blake3::hash(sentinel_bytes).to_hex().to_string();

    let remembered = memory_action(
        &client,
        ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            content: "Route this explicit note into the MindSpace inbox.".to_owned(),
        },
    )
    .await;
    assert!(
        remembered.ok && remembered.message.contains("MindSpace"),
        "'/remember' must route to MindSpace: {remembered:?}"
    );
    let inbox_notes: Vec<_> = std::fs::read_dir(ms_config.vault_path.join("00-Inbox"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        inbox_notes
            .iter()
            .any(|path| std::fs::read_to_string(path)
                .is_ok_and(|text| text.contains("MindSpace inbox"))),
        "MindSpace inbox note missing: {inbox_notes:?}"
    );

    for command in [
        ClientCommand::RunMemoryDream {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            batch: false,
        },
        ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
        },
        ClientCommand::ToggleMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            enabled: false,
        },
        ClientCommand::ForgetMemory {
            session_id: session.clone(),
            query_id: Some(CommandId::generate()),
            scope: "global".to_owned(),
            path: "topics/sentinel.md".to_owned(),
            content_hash: sentinel_hash,
        },
    ] {
        let result = memory_action(&client, command).await;
        assert!(
            !result.ok && result.message.contains("MindSpace"),
            "legacy command must be rejected while MindSpace is active: {result:?}"
        );
    }
    assert_eq!(
        std::fs::read(&sentinel).unwrap(),
        sentinel_bytes,
        "legacy bytes must not be modified or deleted while MindSpace is active"
    );
    let read_id = CommandId::generate();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::ReadMemoryFile {
            session_id: session.clone(),
            query_id: Some(read_id.clone()),
            scope: "global".to_owned(),
            path: "topics/sentinel.md".to_owned(),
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
    assert!(
        file.error
            .as_deref()
            .is_some_and(|error| error.contains("MindSpace")),
        "legacy file content must not be projected while MindSpace is active: {file:?}"
    );
    assert_eq!(server.request_count(), 0, "no legacy model call may run");
}
