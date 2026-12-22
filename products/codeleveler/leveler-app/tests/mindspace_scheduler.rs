//! MindSpace scheduling gates: idle trigger below the count threshold and
//! persisted daily/weekly maintenance markers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn install_config() {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
dream_min_pending = 99
idle_secs = 1
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    });
    let _ = dir;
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
            "topic_hint": "Scheduling",
            "statement": statement,
            "keywords": ["schedule"],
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
                        "id": "call_schedule_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 80, "completion_tokens": 20}
        })
        .to_string(),
    }
}

fn dream_response(evidence: String) -> MockResponse {
    let arguments = serde_json::json!({"items": [{
        "decision": "create_new",
        "category": "inbox",
        "title": "Idle scheduled knowledge",
        "filename": "idle-scheduled",
        "content": "The idle scheduler consolidates pending observations.",
        "evidence": [evidence]
    }]});
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_schedule_dream",
                        "type": "function",
                        "function": {
                            "name": "record_mindspace_proposals",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
        .to_string(),
    }
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r2-scheduler-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

struct Harness {
    root: tempfile::TempDir,
    space_id: String,
    ms_config: MindSpaceConfig,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    model: ModelRef,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    install_config();
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(responses).await;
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
    let space = init_space(&ms_config, "Scheduler", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(
        workspace,
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "scheduler test").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        root,
        space_id: space.space_id,
        ms_config,
        server,
        app,
        client,
        session,
        model,
    }
}

async fn wait_turn(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnAnswered))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
            | Ok(Ok(RuntimeEvent::TurnFailed { .. }))
            | Ok(Ok(RuntimeEvent::TurnCancelled)) => return,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("turn did not settle"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_scheduler_triggers_dream_below_count_threshold() {
    let harness = harness(vec![]).await;
    let evidence =
        "observations/_inbox/00000000-0000-0000-0000-000000000000__t000001-000001__n000.md";
    // The real session id is fixed after create_session; rebuild the expected
    // capture file path now that it is known.
    let evidence = evidence.replace(
        "00000000-0000-0000-0000-000000000000",
        &harness.session.as_str().to_ascii_lowercase(),
    );
    harness.server.push(text_response("answer")).await;
    harness
        .server
        .push(capture_response(
            "The idle scheduler consolidates pending observations.",
        ))
        .await;
    harness.server.push(dream_response(evidence)).await;
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session.clone(),
            content: "remember scheduling behavior".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn(&mut rx).await;

    // Capture must complete while the count threshold (99) is still unmet.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let activity = harness
            .app
            .mindspace_activity_json(harness.session.as_str());
        if activity
            .get("last_captured_range")
            .is_some_and(|value| !value.is_null())
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "capture never finished: {activity}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let service =
        MindSpaceService::open_existing(&harness.ms_config, Some(&harness.space_id)).unwrap();
    assert!(
        service
            .state()
            .list_proposals(&harness.space_id, None)
            .unwrap()
            .is_empty(),
        "count threshold is intentionally unmet; only idle may trigger Dream"
    );

    // The background scheduler ticks at ~1s. Wait for its idle Dream.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let proposals = service
            .state()
            .list_proposals(&harness.space_id, None)
            .unwrap();
        if !proposals.is_empty() {
            return;
        }
        let activity = harness
            .app
            .mindspace_activity_json(harness.session.as_str());
        let failed = activity.get("kind").and_then(|v| v.as_str()) == Some("failed");
        if failed {
            panic!("idle scheduler dream failed: {activity}");
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "idle scheduler never triggered Dream: {activity}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daily_and_weekly_maintenance_are_persisted_and_idempotent() {
    let harness = harness(vec![]).await;
    let state =
        leveler_mindspace::StateStore::open_existing(&harness.ms_config.state_db_path()).unwrap();
    let daily_key = format!("schedule_daily_at.{}", harness.space_id);
    let weekly_key = format!("schedule_weekly_at.{}", harness.space_id);
    state.set_meta(&daily_key, "0").unwrap();
    state.set_meta(&weekly_key, "0").unwrap();
    let now = leveler_core::now().timestamp();
    let actions = harness.app.run_mindspace_schedule_tick(now).await.unwrap();
    assert!(
        actions.iter().any(|action| action == "daily"),
        "{actions:?}"
    );
    assert!(
        actions.iter().any(|action| action == "weekly"),
        "{actions:?}"
    );
    let state =
        leveler_mindspace::StateStore::open_existing(&harness.ms_config.state_db_path()).unwrap();
    assert_eq!(
        state.get_meta(&daily_key).unwrap().as_deref(),
        Some(now.to_string().as_str())
    );
    assert_eq!(
        state.get_meta(&weekly_key).unwrap().as_deref(),
        Some(now.to_string().as_str())
    );
    let again = harness.app.run_mindspace_schedule_tick(now).await.unwrap();
    assert!(
        !again
            .iter()
            .any(|action| action == "daily" || action == "weekly"),
        "same tick must not repeat maintenance: {again:?}"
    );
    let _ = &harness.root;
    let _ = &harness.model;
}
