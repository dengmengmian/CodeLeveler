//! MSM single authority across the MindSpace switch: MindSpace Vault Markdown
//! is the only long-term memory store. Disabling MindSpace turns memory off
//! with no hidden fallback store and no backfill; re-enabling resumes capture
//! from the next eligible turn and keeps existing Vault notes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient, ReloadOrigin};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn write_global_config(home: &Path, enabled: bool) {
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
auto_dream = false
dream_min_pending = 99
idle_secs = 60
"#
    );
    std::fs::write(home.join("config.toml"), text).unwrap();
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

async fn flush(client: &InProcessRuntimeClient, session: &leveler_core::SessionId) {
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: None,
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                assert!(result.ok, "flush failed: {result:?}");
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("flush did not settle: {other:?}"),
        }
    }
}

fn vault_memory_files(home: &Path) -> Vec<PathBuf> {
    let root = home.join("mindspace/vault/06-Memory");
    let mut files = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

async fn wait_for_notes(
    home: &Path,
    contains: &str,
    server: &MockServer,
    app: &Application,
    session: &leveler_core::SessionId,
) -> Vec<PathBuf> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let files = vault_memory_files(home);
        if files
            .iter()
            .any(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(contains)))
        {
            return files;
        }
        if tokio::time::Instant::now() >= deadline {
            let bodies = server.request_bodies().await;
            let mut listing = Vec::new();
            let mut stack = vec![home.to_path_buf()];
            while let Some(dir) = stack.pop() {
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.is_dir() {
                            stack.push(path);
                        } else if path.to_string_lossy().contains("mindspace") {
                            listing.push(path.display().to_string());
                        }
                    }
                }
            }
            let status = app.memory().ui_status(Some(session)).await;
            panic!(
                "capture never materialized `{contains}`; requests={} files={:?} route={} status={:?}",
                bodies.len(),
                listing,
                app.knowledge_route_detail(),
                status
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn capture_requests(bodies: &[String]) -> usize {
    bodies
        .iter()
        .filter(|body| body.contains("record_memory_observations"))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_mindspace_captures_nothing_and_enabling_does_not_backfill() {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("mindspace-msm-switch-")
        .tempdir_in(&target_tmp)
        .unwrap();
    let home = root.path();
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
    }
    write_global_config(home, false);
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
    let workspace = home.join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    let server = MockServer::start(vec![]).await;
    std::fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("configs/models/m.yaml"),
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
    // Model a configured, initialized Space (explicit `enabled = true` never
    // auto-initializes an unconfigured user Vault).
    let ms_config =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let space = init_space(&ms_config, "Switch", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(workspace, home.join("configs"), home.join("state"));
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

    // Turn 1 while MindSpace is disabled: no memory request, no hidden store.
    server.push(text_response("off one")).await;
    submit(&client, &session, "alpha disabled turn").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1, "disabled turn must not start capture");
    assert_eq!(capture_requests(&bodies), 0);
    assert!(
        vault_memory_files(home).is_empty(),
        "disabled turn writes no memory"
    );
    assert!(!home.join("memory").exists());

    // Enable MindSpace: capture materializes into the Vault immediately.
    server.clear().await;
    write_global_config(home, true);
    app.reload_config(ReloadOrigin::Watch, true).await;
    server.push(text_response("on two")).await;
    server
        .push(capture_response("bravo captured fact two."))
        .await;
    submit(&client, &session, "bravo enabled turn").await;
    flush(&client, &session).await;
    let files = wait_for_notes(home, "bravo captured fact two.", &server, &app, &session).await;
    assert_eq!(files.len(), 1, "one Vault note expected: {files:?}");
    assert!(
        files[0].starts_with(home.join("mindspace/vault/06-Memory/Projects")),
        "project session memory stays in project scope: {files:?}"
    );
    let bodies = server.request_bodies().await;
    assert_eq!(capture_requests(&bodies), 1);
    let capture_body = bodies
        .iter()
        .find(|body| body.contains("record_memory_observations"))
        .unwrap();
    assert!(
        capture_body.contains("bravo enabled turn"),
        "capture receives the enabled turn"
    );
    assert!(
        !capture_body.contains("alpha disabled turn"),
        "a turn settled while memory was off must not be backfilled"
    );

    // Disable again: memory turns off, the Vault keeps what was captured, and
    // the disabled turn is neither captured nor backfilled.
    write_global_config(home, false);
    app.reload_config(ReloadOrigin::Watch, true).await;
    let before = server.request_bodies().await.len();
    server.clear().await;
    server.push(text_response("off three")).await;
    submit(&client, &session, "charlie disabled again").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), before + 1, "no capture request while off");
    assert_eq!(capture_requests(&bodies), 1);
    let files = vault_memory_files(home);
    assert_eq!(files.len(), 1);
    assert!(
        !files.iter().any(|path| std::fs::read_to_string(path)
            .is_ok_and(|text| text.contains("charlie disabled again"))),
        "a disabled turn never creates Vault memory"
    );
    assert!(
        !home.join("memory").exists(),
        "no legacy hidden store exists"
    );

    // Re-enable and start a new session: the Vault fact is recalled, and the
    // disabled turn is still absent.
    write_global_config(home, true);
    app.reload_config(ReloadOrigin::Watch, true).await;
    let fresh = app.create_session(&model, "fresh").await.unwrap();
    server.clear().await;
    server.push(text_response("new session")).await;
    submit(&client, &fresh, "what about bravo captured fact two?").await;
    let bodies = server.request_bodies().await;
    let last = bodies.last().unwrap();
    assert!(
        last.contains("bravo captured fact two."),
        "Vault memory is recalled after re-enable in a new session"
    );
    assert!(
        !last.contains("charlie disabled again"),
        "the disabled turn is not recalled"
    );
}
