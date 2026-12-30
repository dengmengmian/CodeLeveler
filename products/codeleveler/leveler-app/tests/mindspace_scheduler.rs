//! MindSpace scheduling gates: idle trigger below the count threshold and
//! persisted daily/weekly maintenance markers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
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
idle_secs = 10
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

fn memory_dream_response(operations: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_memory_dream",
                        "type": "function",
                        "function": {
                            "name": "record_memory_consolidations",
                            "arguments": serde_json::json!({ "operations": operations }).to_string()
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
async fn idle_scheduler_runs_incremental_memory_dream_below_count_threshold() {
    let fact = "The idle scheduler consolidates captured observations.";
    let harness = harness(vec![text_response("answer"), capture_response(fact)]).await;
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
    // Drain capture now so the idle scheduler has a real memory note to see.
    harness
        .client
        .send(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await
        .unwrap();
    // Wait for the authoritative flush completion (which includes the
    // post-capture followups) before driving the idle tick, so a still-running
    // automatic Dream slot cannot race the scheduler.
    let flush_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let left = flush_deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                assert!(result.ok, "flush failed: {result:?}");
                break;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("flush did not settle: {other:?}"),
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let note_path = loop {
        if let Ok(entries) = std::fs::read_dir(harness.ms_config.vault_path.join("06-Memory")) {
            let mut found = None;
            for entry in entries.flatten() {
                for path in walk_files(&entry.path()) {
                    if std::fs::read_to_string(&path).is_ok_and(|text| text.contains(fact)) {
                        found = Some(
                            path.strip_prefix(&harness.ms_config.vault_path)
                                .unwrap()
                                .to_string_lossy()
                                .replace('\\', "/"),
                        );
                    }
                }
            }
            if let Some(path) = found {
                break path;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "capture never materialized the memory note"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };

    // The count threshold (99) is deliberately unmet, and automatic Dream
    // after capture already skipped without a model call.
    let dream_requests = |bodies: Vec<String>| -> usize {
        bodies
            .iter()
            .filter(|body| body.contains("record_memory_consolidations"))
            .count()
    };
    assert_eq!(dream_requests(harness.server.request_bodies().await), 0);

    // The idle scheduler (idle_secs=10) runs one incremental memory Dream.
    // Drive the same tick the background scheduler uses with a deterministic
    // idle timestamp instead of racing it.
    harness.server.clear().await;
    harness
        .server
        .push(memory_dream_response(serde_json::json!([{"op": "noop"}])))
        .await;
    let idle_now = leveler_core::now().timestamp().saturating_add(11);
    let actions = harness
        .app
        .run_mindspace_schedule_tick(idle_now)
        .await
        .expect("scheduled tick");
    assert!(
        actions.iter().any(|action| action == "memory-dream"),
        "the idle tick runs the incremental memory Dream: {actions:?}"
    );
    let bodies = harness.server.request_bodies().await;
    assert_eq!(dream_requests(bodies.clone()), 1);
    let dream = bodies
        .iter()
        .find(|body| body.contains("record_memory_consolidations"))
        .unwrap();
    assert!(
        dream.contains(&note_path),
        "the Dream payload carries the new memory note {note_path}: {dream}"
    );

    // No new content: further idle ticks make no additional Dream request.
    let actions = harness
        .app
        .run_mindspace_schedule_tick(idle_now + 1)
        .await
        .expect("scheduled tick");
    assert!(
        !actions.iter().any(|action| action == "memory-dream"),
        "a second idle tick without new content skips Dream: {actions:?}"
    );
    assert_eq!(
        dream_requests(harness.server.request_bodies().await),
        1,
        "the Dream cursor prevents repeated processing"
    );
    // The retired legacy observation Dream never ran.
    assert!(
        !harness
            .server
            .request_bodies()
            .await
            .iter()
            .any(|body| body.contains("record_mindspace_proposals")),
        "only the unified memory Dream runs"
    );
}

fn walk_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "md")
            && !path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.'))
        {
            out.push(path);
        }
    }
    out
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
