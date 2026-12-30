//! MSM capture gating: no fixed per-turn capture and no idle model request.
//!
//! A lone tool-less turn (greeting, plain chat) stays pending without a timer
//! extraction; the next turn merges it so nothing is dropped. A turn whose
//! assistant already succeeded a typed memory write is not re-extracted.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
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
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
            // Debug-only test override: shrink the 25 s quiet window for a
            // deterministic gating test (release ignores this variable).
            std::env::set_var("LEVELER_MEMORY_TEST_COALESCE_MS", "5000");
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

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

fn capture_response(statement: &str) -> MockResponse {
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": "Testing",
            "statement": statement,
            "keywords": ["rust"],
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
                        "id": "call_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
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

struct Harness {
    _root: tempfile::TempDir,
    ms_config: MindSpaceConfig,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    install_config();
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("msm-capture-gating-")
        .tempdir_in(&target_tmp)
        .unwrap();
    let workspace = root.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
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
    let space = init_space(&ms_config, "Gating", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    StateStore::open_existing(&ms_config.state_db_path())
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
    let session = app.create_session(&model, "gating").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _root: root,
        ms_config,
        server,
        app,
        client,
        session,
    }
}

impl Harness {
    fn memory_files(&self) -> Vec<(String, String)> {
        let root = self.ms_config.vault_path.join("06-Memory");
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
                    files.push((
                        path.strip_prefix(&self.ms_config.vault_path)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                        std::fs::read_to_string(&path).unwrap(),
                    ));
                }
            }
        }
        files.sort();
        files
    }

    async fn submit(&self, content: &str) {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: self.session.clone(),
                content: content.to_owned(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::TurnAnswered))
                | Ok(Ok(RuntimeEvent::TurnCompleted))
                | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return,
                Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                    panic!("turn failed: {error}")
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("turn did not settle: {other:?}"),
            }
        }
    }

    async fn capture_requests(&self) -> usize {
        self.server
            .request_bodies()
            .await
            .iter()
            .filter(|body| body.contains("record_memory_observations"))
            .count()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn greeting_defers_idle_then_merges_with_the_next_turn() {
    let harness = harness(vec![text_response("hi")]).await;
    harness.submit("hello").await;
    // Past the quiet window: a lone tool-less turn is deferred, no request.
    tokio::time::sleep(Duration::from_millis(5_200)).await;
    assert_eq!(
        harness.capture_requests().await,
        0,
        "greeting spent no capture"
    );
    assert_eq!(harness.server.request_count(), 1, "only the greeting turn");
    assert!(harness.memory_files().is_empty());

    // A later turn arrives: the durable queue merges both turns into one
    // extraction, so the greeting was deferred rather than dropped.
    harness.server.clear().await;
    harness.server.push(text_response("Noted.")).await;
    harness
        .server
        .push(capture_response("User builds services in Rust."))
        .await;
    harness.submit("I build services in Rust.").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if harness
            .memory_files()
            .iter()
            .any(|(_, content)| content.contains("User builds services in Rust."))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "merged capture never materialized: {:?}",
            harness.memory_files()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let bodies = harness.server.request_bodies().await;
    let captures: Vec<_> = bodies
        .iter()
        .filter(|body| body.contains("record_memory_observations"))
        .collect();
    assert_eq!(captures.len(), 1, "two settled turns cost one extraction");
    assert!(
        captures[0].contains("hello") && captures[0].contains("I build services in Rust."),
        "the deferred greeting turn is included, not dropped: {}",
        captures[0]
    );

    // No new messages: idle produces no additional memory request.
    let requests_at_idle = harness.server.request_count();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        harness.server.request_count(),
        requests_at_idle,
        "idle after capture produces no memory model request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_memory_tool_turn_skips_background_capture() {
    let harness = harness(vec![
        tool_call_response(
            "call_remember",
            "memory_remember",
            serde_json::json!({
                "content": "Reply in Chinese by default.",
                "scope": "global"
            }),
        ),
        text_response("记住了。"),
    ])
    .await;
    harness.submit("请记住：以后默认用中文回复。").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if harness
            .memory_files()
            .iter()
            .any(|(_, content)| content.contains("Reply in Chinese by default."))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "explicit remember note missing: {:?}",
            harness.memory_files()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        harness.capture_requests().await,
        0,
        "an explicitly saved turn is not extracted again"
    );
    assert_eq!(
        harness.server.request_count(),
        2,
        "only the tool call and its follow-up answer"
    );
    assert_eq!(harness.memory_files().len(), 1, "no duplicate note");
    assert_eq!(
        harness
            .app
            .memory()
            .activity(harness.session.as_str())
            .last_captured_range,
        None,
        "automatic capture never claimed the handled turn"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn twenty_low_value_turns_use_five_batch_extractions_not_twenty() {
    let harness = harness(vec![]).await;
    for batch in 0..5u32 {
        harness.server.clear().await;
        for i in 0..4u32 {
            harness
                .server
                .push(text_response(&format!("ack {}", batch * 4 + i)))
                .await;
        }
        harness
            .server
            .push(capture_response(&format!(
                "Batch {batch} low-value conversation summarized."
            )))
            .await;
        for i in 0..4u32 {
            harness
                .submit(&format!("ok continue {}", batch * 4 + i))
                .await;
        }
        let range = (batch * 4 + 1, batch * 4 + 4);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let activity = harness.app.memory().activity(harness.session.as_str());
            if activity.last_captured_range == Some(range) && !activity.active {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "batch {batch} capture did not settle {range:?}: {activity:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert_eq!(
        harness.capture_requests().await,
        5,
        "20 low-value turns use five batch extractions, never twenty per-turn captures"
    );
    assert_eq!(
        harness.server.request_count(),
        25,
        "20 foreground requests + 5 capture requests"
    );
}
