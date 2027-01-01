//! MSM capture gating: no fixed per-turn capture and no idle model request.
//!
//! A lone tool-less turn (greeting, plain chat) stays pending without a timer
//! extraction; the next turn merges it so nothing is dropped. A successful
//! explicit memory write excludes only the fact it stored; other facts in the
//! same turn stay eligible for extraction.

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

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn install_config() {
    use std::sync::OnceLock;
    static HOME: OnceLock<()> = OnceLock::new();
    HOME.get_or_init(|| {
        let env = isolated_env::IsolatedTestEnv::init_process("msm-capture-gating");
        std::fs::write(
            env.leveler_home().join("config.toml"),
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
        // Debug-only test override: shrink the 25 s quiet window for a
        // deterministic gating test (release ignores this variable).
        unsafe {
            std::env::set_var("LEVELER_MEMORY_TEST_COALESCE_MS", "5000");
        }
    });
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
    capture_response_with_relation(statement, None, None)
}

/// Capture extraction output where the extraction model itself judged the
/// semantic relation to an existing candidate note. The host applies only a
/// validated path/scope/lifecycle; no program-side similarity rule exists.
fn capture_response_with_relation(
    statement: &str,
    relation: Option<&str>,
    existing_path: Option<&str>,
) -> MockResponse {
    let mut observation = serde_json::json!({
        "type": "project",
        "topic_hint": "Testing",
        "statement": statement,
        "keywords": ["rust"],
        "aliases": [],
        "body": null
    });
    if let Some(relation) = relation {
        observation["relation"] = serde_json::json!(relation);
    }
    if let Some(path) = existing_path {
        observation["existing_path"] = serde_json::json!(path);
    }
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [observation]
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

/// Capture extraction output referencing a host-generated candidate ref.
fn capture_response_with_ref(statement: &str, relation: &str, existing_ref: &str) -> MockResponse {
    let observation = serde_json::json!({
        "type": "user",
        "topic_hint": "Testing",
        "statement": statement,
        "keywords": ["rust"],
        "aliases": [],
        "body": null,
        "relation": relation,
        "existing_ref": existing_ref
    });
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [observation]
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

fn capture_noop_response() -> MockResponse {
    let arguments = serde_json::json!({"outcome": "noop", "observations": []});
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
async fn explicit_memory_write_does_not_hide_other_facts_in_the_same_turn() {
    let harness = harness(vec![
        tool_call_response(
            "call_remember",
            "memory_remember",
            serde_json::json!({
                "content": "User prefers English replies.",
                "scope": "global"
            }),
        ),
        text_response("Saved."),
        capture_response("The user's monthly budget is 1000 yuan."),
    ])
    .await;
    harness
        .submit("Remember I prefer English replies. Also my monthly budget is 1000 yuan.")
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if harness
            .memory_files()
            .iter()
            .any(|(_, content)| content.contains("User prefers English replies."))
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
    // The turn is still eligible: the explicit write covered only one fact,
    // and the remaining fact must reach extraction instead of being skipped
    // with the whole turn.
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (1, 1)).await;
    assert_eq!(
        harness.capture_requests().await,
        1,
        "a partially handled turn is still captured"
    );
    let files = harness.memory_files();
    assert_eq!(
        files
            .iter()
            .filter(|(_, content)| content.contains("User prefers English replies."))
            .count(),
        1,
        "the explicitly saved fact is not duplicated: {files:?}"
    );
    assert!(
        files
            .iter()
            .any(|(_, content)| content.contains("monthly budget is 1000 yuan")),
        "the fact the main Agent did not save was lost: {files:?}"
    );
    let bodies = harness.server.request_bodies().await;
    let capture = bodies
        .iter()
        .find(|body| body.contains("record_memory_observations"))
        .expect("capture request");
    assert!(
        capture.contains("memory_remember"),
        "capture sees the explicit tool result so the model can exclude the handled fact"
    );
    assert!(
        capture.contains("[cand-1]") && capture.contains("existing_memory_candidates"),
        "candidate list advertises host references: {capture}"
    );
    assert!(
        capture.contains("User prefers English replies."),
        "the explicit note is an active candidate for duplicate judgment: {capture}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn twenty_low_value_turns_wait_for_the_quiet_boundary_and_cost_one_extraction() {
    let harness = harness(vec![]).await;
    for i in 0..20u32 {
        harness
            .server
            .push(text_response(&format!("ack {i}")))
            .await;
    }
    harness
        .server
        .push(capture_response(
            "The low-value conversation summarized once.",
        ))
        .await;
    for i in 0..20u32 {
        harness.submit(&format!("ok continue {i}")).await;
    }
    // No settled-turn count triggers extraction; turns merge at the 5 s test
    // quiet boundary into one request covering all twenty turns.
    assert_eq!(
        harness.capture_requests().await,
        0,
        "no capture request before the scheduling boundary"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let activity = harness.app.memory().activity(harness.session.as_str());
        if activity.last_captured_range == Some((1, 20)) && !activity.active {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "merged capture did not settle (1,20): {activity:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        harness.capture_requests().await,
        1,
        "twenty rapid turns merge into one quiet-boundary extraction"
    );
    assert_eq!(
        harness.server.request_count(),
        21,
        "20 foreground requests + 1 extraction request"
    );
}

async fn submit_on_session(client: &InProcessRuntimeClient, session: &SessionId, content: &str) {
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
            Ok(Ok(RuntimeEvent::TurnAnswered))
            | Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return,
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => panic!("turn failed: {error}"),
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("turn did not settle: {other:?}"),
        }
    }
}

async fn flush_session(client: &InProcessRuntimeClient, session: &SessionId) {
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
                assert!(result.ok, "{result:?}");
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("flush did not settle: {other:?}"),
        }
    }
}

async fn wait_captured_range(app: &Application, session: &SessionId, range: (u32, u32)) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let activity = app.memory().activity(session.as_str());
        if activity.last_captured_range == Some(range) && !activity.active {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "capture did not settle {range:?}: {activity:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_fact_from_another_session_is_deduplicated_but_distinct_facts_saved() {
    let harness = harness(vec![]).await;
    let model = ModelRef::new("mock", "m");
    let second = harness.app.create_session(&model, "second").await.unwrap();

    harness.server.push(text_response("a1")).await;
    harness.server.push(text_response("a2")).await;
    harness
        .server
        .push(capture_response("The user prefers dark mode."))
        .await;
    harness.submit("turn one").await;
    harness.submit("turn two").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (1, 2)).await;
    assert_eq!(
        harness
            .memory_files()
            .iter()
            .filter(|(_, content)| content.contains("dark mode"))
            .count(),
        1
    );

    // A second session repeats the same fact with different punctuation: the
    // extraction model (which received the active note as a candidate) judges
    // it a duplicate and the host validates the path before skipping it.
    let dark_path = harness
        .memory_files()
        .into_iter()
        .find(|(_, content)| content.contains("dark mode"))
        .expect("first dark mode note")
        .0;
    harness.server.clear().await;
    harness.server.push(text_response("b1")).await;
    harness.server.push(text_response("b2")).await;
    harness
        .server
        .push(capture_response_with_relation(
            "The user prefers dark mode!",
            Some("duplicate"),
            Some(&dark_path),
        ))
        .await;
    submit_on_session(&harness.client, &second, "turn one").await;
    submit_on_session(&harness.client, &second, "turn two").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (1, 2)).await;
    assert_eq!(
        harness
            .memory_files()
            .iter()
            .filter(|(_, content)| content.contains("dark mode"))
            .count(),
        1,
        "a model-judged duplicate from another session must not create a second note: {:?}",
        harness.memory_files()
    );

    // A distinct fact is still saved: dedup is not over-broad.
    harness.server.clear().await;
    harness.server.push(text_response("c1")).await;
    harness.server.push(text_response("c2")).await;
    harness
        .server
        .push(capture_response(
            "The user prefers Go for backend services.",
        ))
        .await;
    submit_on_session(&harness.client, &second, "turn three").await;
    submit_on_session(&harness.client, &second, "turn four").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (3, 4)).await;
    assert!(
        harness
            .memory_files()
            .iter()
            .any(|(_, content)| content.contains("Go for backend services")),
        "distinct fact was dropped: {:?}",
        harness.memory_files()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn numeric_and_negation_changes_are_not_silently_deduplicated_by_capture() {
    let harness = harness(vec![]).await;
    let model = ModelRef::new("mock", "m");
    let second = harness.app.create_session(&model, "second").await.unwrap();

    harness.server.push(text_response("a1")).await;
    harness.server.push(text_response("a2")).await;
    harness
        .server
        .push(capture_response("预算为 1000 元。"))
        .await;
    harness.submit("turn one").await;
    harness.submit("turn two").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (1, 2)).await;

    // A numeric change is a different fact. The host has no similarity or
    // keyword rule that could drop it; the extraction model owns the semantic
    // judgment and returns `new` here.
    harness.server.clear().await;
    harness.server.push(text_response("b1")).await;
    harness.server.push(text_response("b2")).await;
    harness
        .server
        .push(capture_response("预算为 10000 元。"))
        .await;
    submit_on_session(&harness.client, &second, "turn one").await;
    submit_on_session(&harness.client, &second, "turn two").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (1, 2)).await;
    let files = harness.memory_files();
    assert!(
        files.iter().any(|(_, content)| content.contains("1000 元")),
        "old numeric fact missing: {files:?}"
    );
    assert!(
        files
            .iter()
            .any(|(_, content)| content.contains("10000 元")),
        "new numeric fact was silently merged: {files:?}"
    );

    // Negation is also a different fact.
    harness.server.clear().await;
    harness.server.push(text_response("c1")).await;
    harness.server.push(text_response("c2")).await;
    harness
        .server
        .push(capture_response("允许自动执行测试。"))
        .await;
    submit_on_session(&harness.client, &second, "turn three").await;
    submit_on_session(&harness.client, &second, "turn four").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (3, 4)).await;

    harness.server.clear().await;
    harness.server.push(text_response("d1")).await;
    harness.server.push(text_response("d2")).await;
    harness
        .server
        .push(capture_response("不允许自动执行测试。"))
        .await;
    submit_on_session(&harness.client, &second, "turn five").await;
    submit_on_session(&harness.client, &second, "turn six").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (5, 6)).await;
    let files = harness.memory_files();
    assert!(
        files.iter().any(|(_, content)| content.contains("允许自动执行测试") && !content.contains("不允许")),
        "positive permission fact missing: {files:?}"
    );
    assert!(
        files
            .iter()
            .any(|(_, content)| content.contains("不允许自动执行测试")),
        "negated permission fact was silently merged: {files:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_relation_is_applied_only_after_host_path_scope_and_lifecycle_validation() {
    let harness = harness(vec![]).await;
    let model = ModelRef::new("mock", "m");
    let second = harness.app.create_session(&model, "second").await.unwrap();

    // 1. Capture the initial fact.
    harness.server.push(text_response("a1")).await;
    harness.server.push(text_response("a2")).await;
    harness
        .server
        .push(capture_response("The release budget is 1000 yuan."))
        .await;
    harness.submit("turn one").await;
    harness.submit("turn two").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (1, 2)).await;
    let first_path = harness
        .memory_files()
        .into_iter()
        .find(|(_, content)| content.contains("1000 yuan"))
        .expect("first note")
        .0;

    // 2. The extraction model judges the new fact replaces the old one: the
    // host validates the in-scope target and lets create_memory_note persist
    // the supersedes transition.
    harness.server.clear().await;
    harness.server.push(text_response("b1")).await;
    harness.server.push(text_response("b2")).await;
    harness
        .server
        .push(capture_response_with_relation(
            "The release budget is 10000 yuan.",
            Some("supersedes"),
            Some(&first_path),
        ))
        .await;
    submit_on_session(&harness.client, &second, "turn one").await;
    submit_on_session(&harness.client, &second, "turn two").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (1, 2)).await;
    let files = harness.memory_files();
    let first_content = files
        .iter()
        .find(|(path, _)| path == &first_path)
        .map(|(_, content)| content.clone())
        .expect("old note kept as history");
    assert!(
        first_content.contains("mkp_status: superseded"),
        "supersedes relation was not applied: {first_content}"
    );
    let second_path = files
        .iter()
        .find(|(_, content)| content.contains("10000 yuan"))
        .expect("new note")
        .0
        .clone();
    assert!(
        files
            .iter()
            .any(|(path, content)| path == &second_path && content.contains("mkp_status: active")),
        "new fact must be active: {files:?}"
    );

    // 3. The model reports a conflict: the claim is preserved as a pending
    // draft beside the existing active fact, never silently dropped.
    harness.server.clear().await;
    harness.server.push(text_response("c1")).await;
    harness.server.push(text_response("c2")).await;
    harness
        .server
        .push(capture_response_with_relation(
            "The release budget is 5000 yuan.",
            Some("conflict"),
            Some(&second_path),
        ))
        .await;
    submit_on_session(&harness.client, &second, "turn three").await;
    submit_on_session(&harness.client, &second, "turn four").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (3, 4)).await;
    let files = harness.memory_files();
    let conflict_note = files
        .iter()
        .find(|(_, content)| content.contains("5000 yuan"))
        .expect("conflicting claim preserved");
    assert!(
        conflict_note.1.contains("mkp_status: draft"),
        "conflict must stay a pending draft: {}",
        conflict_note.1
    );
    assert!(
        files
            .iter()
            .any(|(path, content)| path == &second_path && content.contains("mkp_status: active")),
        "existing active fact must remain active"
    );

    // 4. A duplicate relation naming a path outside this scope is not trusted:
    // the host keeps the claim as a pending Draft candidate (content is never
    // dropped and never becomes an active duplicate).
    harness.server.clear().await;
    harness.server.push(text_response("d1")).await;
    harness.server.push(text_response("d2")).await;
    harness
        .server
        .push(capture_response_with_relation(
            "An unverifiable duplicate target must be kept.",
            Some("duplicate"),
            Some("06-Memory/Projects/not-this-scope/Preferences/missing.md"),
        ))
        .await;
    submit_on_session(&harness.client, &second, "turn five").await;
    submit_on_session(&harness.client, &second, "turn six").await;
    flush_session(&harness.client, &second).await;
    wait_captured_range(&harness.app, &second, (5, 6)).await;
    let files = harness.memory_files();
    let pending = files
        .iter()
        .find(|(_, content)| content.contains("unverifiable duplicate target"))
        .expect("an unvalidated relation must never silently drop content");
    assert!(
        pending.1.contains("mkp_status: draft"),
        "an invalid relation target must stay a pending draft, not active: {}",
        pending.1
    );
}

/// Create one active multi-fact note through explicit memory_remember, flush
/// the turn with a no-op capture, and return the note path.
async fn seed_multi_fact_note(harness: &Harness) -> String {
    harness
        .server
        .push(tool_call_response(
            "call_remember",
            "memory_remember",
            serde_json::json!({
                "content": "User lives in Changsha.\nUser prefers dark mode.",
                "scope": "global"
            }),
        ))
        .await;
    harness.server.push(text_response("Saved.")).await;
    harness.server.push(capture_noop_response()).await;
    harness.submit("Remember my city and theme.").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if harness
            .memory_files()
            .iter()
            .any(|(_, content)| content.contains("Changsha") && content.contains("dark mode"))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "multi-fact note missing: {:?}",
            harness.memory_files()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (1, 1)).await;
    harness
        .memory_files()
        .into_iter()
        .find(|(_, content)| content.contains("Changsha") && content.contains("dark mode"))
        .expect("seeded note")
        .0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fact_level_reference_supersedes_only_one_fact_in_a_multi_fact_note() {
    let harness = harness(vec![]).await;
    let note_path = seed_multi_fact_note(&harness).await;
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    harness
        .server
        .push(capture_response_with_ref(
            "User lives in Shanghai.",
            "supersedes",
            "cand-1.1",
        ))
        .await;
    harness.submit("I moved to Shanghai.").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (2, 2)).await;
    let files = harness.memory_files();
    let note = files
        .iter()
        .find(|(path, _)| path == &note_path)
        .expect("the same note keeps its identity");
    assert!(
        note.1.contains("User lives in Shanghai."),
        "the referenced fact was replaced: {}",
        note.1
    );
    assert!(
        !note.1.contains("User lives in Changsha."),
        "the replaced fact is gone from the active line: {}",
        note.1
    );
    assert!(
        note.1.contains("User prefers dark mode."),
        "the unrelated fact in the same note must stay active: {}",
        note.1
    );
    assert!(note.1.contains("mkp_status: active"), "{}", note.1);
    assert_eq!(
        files
            .iter()
            .filter(|(_, content)| content.contains("Shanghai"))
            .count(),
        1,
        "fact-level supersede must not create a second active note: {files:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whole_note_supersede_on_a_multi_fact_note_stays_pending() {
    let harness = harness(vec![]).await;
    let note_path = seed_multi_fact_note(&harness).await;
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    harness
        .server
        .push(capture_response_with_ref(
            "User lives in Shanghai.",
            "supersedes",
            "cand-1",
        ))
        .await;
    harness.submit("I moved to Shanghai.").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (2, 2)).await;
    let files = harness.memory_files();
    let note = files
        .iter()
        .find(|(path, _)| path == &note_path)
        .expect("seeded note");
    assert!(
        note.1.contains("User lives in Changsha.") && note.1.contains("User prefers dark mode."),
        "a whole-note supersede must not archive unrelated facts: {}",
        note.1
    );
    assert!(note.1.contains("mkp_status: active"), "{}", note.1);
    let pending = files
        .iter()
        .find(|(_, content)| content.contains("User lives in Shanghai."))
        .expect("the unapplied supersede is preserved");
    assert!(
        pending.1.contains("mkp_status: draft"),
        "an ambiguous whole-note supersede stays pending: {}",
        pending.1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_with_fact_reference_creates_no_new_note() {
    let harness = harness(vec![]).await;
    let note_path = seed_multi_fact_note(&harness).await;
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    harness
        .server
        .push(capture_response_with_ref(
            "User lives in Changsha.",
            "duplicate",
            "cand-1.1",
        ))
        .await;
    harness.submit("I still live in Changsha.").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (2, 2)).await;
    let files = harness.memory_files();
    assert_eq!(
        files.len(),
        1,
        "a validated duplicate fact reference creates nothing new: {files:?}"
    );
    assert!(files[0].0 == note_path);
    assert!(files[0].1.contains("User lives in Changsha."));
    assert!(files[0].1.contains("User prefers dark mode."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_reference_keeps_the_observation_pending_instead_of_active() {
    let harness = harness(vec![]).await;
    let note_path = seed_multi_fact_note(&harness).await;
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    harness
        .server
        .push(capture_response_with_ref(
            "User lives in Shanghai.",
            "supersedes",
            "cand-99",
        ))
        .await;
    harness.submit("I moved to Shanghai.").await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (2, 2)).await;
    let files = harness.memory_files();
    let note = files
        .iter()
        .find(|(path, _)| path == &note_path)
        .expect("seeded note");
    assert!(note.1.contains("mkp_status: active"), "{}", note.1);
    assert!(note.1.contains("User lives in Changsha."), "{}", note.1);
    let pending = files
        .iter()
        .find(|(_, content)| content.contains("User lives in Shanghai."))
        .expect("unresolved observation is preserved");
    assert!(
        pending.1.contains("mkp_status: draft"),
        "an unknown candidate reference must not become an active contradicting fact: {}",
        pending.1
    );
}

fn capture_response_inferred_ref(
    statement: &str,
    relation: &str,
    existing_ref: &str,
) -> MockResponse {
    let observation = serde_json::json!({
        "type": "user",
        "topic_hint": "Testing",
        "basis": "inferred",
        "statement": statement,
        "keywords": ["ledger"],
        "aliases": [],
        "body": null,
        "relation": relation,
        "existing_ref": existing_ref
    });
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [observation]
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inferred_supersede_keeps_the_confirmed_fact_and_records_a_pending_claim() {
    let harness = harness(vec![]).await;
    let note_path = seed_multi_fact_note(&harness).await;
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    harness
        .server
        .push(capture_response_inferred_ref(
            "A ledger claims the user lives in Bloomfield.",
            "supersedes",
            "cand-1.1",
        ))
        .await;
    harness
        .submit("An old ledger says Bloomfield, but I am not sure it is current.")
        .await;
    flush_session(&harness.client, &harness.session).await;
    wait_captured_range(&harness.app, &harness.session, (2, 2)).await;

    let files = harness.memory_files();
    let note = files
        .iter()
        .find(|(path, _)| path == &note_path)
        .expect("seeded note");
    assert!(
        note.1.contains("User lives in Changsha."),
        "an inferred claim must not replace the confirmed fact: {}",
        note.1
    );
    assert!(note.1.contains("User prefers dark mode."), "{}", note.1);
    assert!(note.1.contains("mkp_status: active"), "{}", note.1);
    let pending = files
        .iter()
        .find(|(_, content)| content.contains("Bloomfield"))
        .expect("the unconfirmed claim is preserved for review");
    assert!(
        pending.1.contains("mkp_status: draft") && pending.1.contains("mkp_trust: claimed"),
        "an inferred report stays pending, never active: {}",
        pending.1
    );
    let entries = harness
        .app
        .memory()
        .memory_entries(Some(&harness.session))
        .await
        .unwrap();
    assert!(
        entries
            .iter()
            .all(|entry| !(entry.state.as_str() == "active"
                && std::fs::read_to_string(harness.ms_config.vault_path.join(&entry.path))
                    .map(|text| text.contains("Bloomfield"))
                    .unwrap_or(false))),
        "no active Bloomfield fact: {entries:?}"
    );
}

fn capture_length_response(arguments: &str) -> MockResponse {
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
                            "arguments": arguments
                        }
                    }]
                },
                "finish_reason": "length"
            }],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 30,
                "prompt_tokens_details": {"cached_tokens": 40}
            }
        })
        .to_string(),
    }
}

async fn flush_expect_failure(client: &InProcessRuntimeClient, session: &SessionId) {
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
                assert!(
                    !result.ok,
                    "truncated extraction must not report success: {result:?}"
                );
                return;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("flush did not settle: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn truncated_structured_extraction_never_commits_partial_facts_or_claims_success() {
    let harness = harness(vec![text_response("noted")]).await;
    // A syntactically partial tool argument cut off mid-observation. Even if
    // a provider labelled it complete, JSON parsing fails closed; with
    // finish_reason=length the Host rejects before parsing.
    let partial = r#"{"outcome":"observations","observations":[{"type":"user","topic_hint":"Money","statement":"User budget is 500 yuan.""#;
    harness.server.push(capture_length_response(partial)).await;
    harness.submit("My monthly budget is 500 yuan.").await;
    flush_expect_failure(&harness.client, &harness.session).await;

    assert!(
        harness.memory_files().is_empty(),
        "no partial observation may become a note: {:?}",
        harness.memory_files()
    );
    assert!(
        harness.capture_requests().await >= 1,
        "the truncated extraction was attempted"
    );

    // A further trigger retries with a reduced transcript budget and still
    // refuses truncated output; no duplicate or partial write happens.
    harness.server.clear().await;
    harness.server.push(capture_length_response(partial)).await;
    flush_expect_failure(&harness.client, &harness.session).await;
    assert!(harness.memory_files().is_empty());
    assert!(
        harness.capture_requests().await >= 1,
        "the retry also failed closed"
    );
}
