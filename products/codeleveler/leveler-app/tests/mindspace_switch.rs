//! Single-backend routing switch: legacy -> mindspace -> legacy captures each
//! turn with exactly one backend and never backfills the other backend's turn.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient, ReloadOrigin};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn config_home() -> &'static std::path::Path {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    })
    .path()
}

fn write_global_config(enabled: bool) {
    let text = format!(
        r#"
[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = {enabled}
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
dream_min_pending = 99
idle_secs = 60
"#
    );
    std::fs::write(config_home().join("config.toml"), text).unwrap();
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn capture_response(statement: &str) -> MockResponse {
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": "Switch",
            "statement": statement,
            "keywords": ["switch"],
            "aliases": [],
            "body": null
        }]
    });
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_switch_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 60, "completion_tokens": 20}
        })
        .to_string(),
    }
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r2-switch-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

async fn submit(client: &InProcessRuntimeClient, session: &leveler_core::SessionId, content: &str) {
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: content.to_owned(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::TurnCompleted)) | Ok(Ok(RuntimeEvent::TurnAnswered)) => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("turn did not settle"),
        }
    }
}

fn legacy_notes(root: &std::path::Path) -> Vec<PathBuf> {
    let workspaces = root.join("memory/workspaces");
    let mut notes = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&workspaces) {
        for ws in entries.flatten() {
            let inbox = ws.path().join("observations/_inbox");
            if let Ok(files) = std::fs::read_dir(inbox) {
                for file in files.flatten() {
                    notes.push(file.path());
                }
            }
        }
    }
    notes.sort();
    notes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backend_switch_keeps_memory_facts_and_mirrors_only_while_mindspace_enabled() {
    write_global_config(false);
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
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Switch", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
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
    let session = app.create_session(&model, "switch").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    assert_eq!(app.knowledge_backend(), "legacy_memory");

    // Turn 1: MindSpace disabled. Capture is a Memory fact and nothing is
    // mirrored into MindSpace knowledge.
    server.push(text_response("legacy one")).await;
    server
        .push(capture_response("Legacy captured fact one."))
        .await;
    submit(&client, &session, "first").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if legacy_notes(root.path()).len() == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "turn 1 not captured into Memory"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Enable MindSpace and run turn 2: the same single extraction commits the
    // Memory fact and mirrors the observation into MindSpace governance.
    write_global_config(true);
    app.reload_config(ReloadOrigin::Watch, true).await;
    assert_eq!(app.knowledge_backend(), "mindspace");
    server.push(text_response("mindspace two")).await;
    server
        .push(capture_response("MindSpace captured fact two."))
        .await;
    submit(&client, &session, "second").await;
    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let observations = service
            .state()
            .list_observations(&space.space_id, None)
            .unwrap();
        if observations.len() == 1 && legacy_notes(root.path()).len() == 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "turn 2 was not both a Memory fact and a MindSpace observation"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        legacy_notes(root.path())
            .iter()
            .any(|path| std::fs::read_to_string(path)
                .is_ok_and(|text| text.contains("MindSpace captured fact two."))),
        "a MindSpace-enabled turn still commits its Memory fact"
    );

    // Disable MindSpace again and run turn 3: Memory facts continue, and the
    // MindSpace store receives nothing while the knowledge route is off.
    write_global_config(false);
    app.reload_config(ReloadOrigin::Watch, true).await;
    assert_eq!(app.knowledge_backend(), "legacy_memory");
    server.push(text_response("legacy three")).await;
    server
        .push(capture_response("Legacy captured fact three."))
        .await;
    submit(&client, &session, "third").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if legacy_notes(root.path()).len() == 3 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "turn 3 not captured into Memory"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let images: Vec<String> = legacy_notes(root.path())
        .iter()
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    for fact in [
        "Legacy captured fact one.",
        "MindSpace captured fact two.",
        "Legacy captured fact three.",
    ] {
        assert!(
            images.iter().any(|text| text.contains(fact)),
            "Memory facts accumulate across the switch: {images:?}"
        );
    }
    let observations = service
        .state()
        .list_observations(&space.space_id, None)
        .unwrap();
    assert_eq!(
        observations.len(),
        1,
        "only the MindSpace-enabled turn was mirrored into knowledge governance"
    );
    assert!(
        !observations
            .iter()
            .any(|o| o.statement.contains("fact three")),
        "a turn settled while MindSpace is disabled must not be backfilled"
    );
}
