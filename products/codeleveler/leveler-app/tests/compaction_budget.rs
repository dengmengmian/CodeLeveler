//! R2-01 regression: a manual `/compact` summary must carry the model's
//! resolved completion allowance, not a fixed 4096-token ceiling. On a
//! reasoning route whose effort lands on `high`, 4096 is consumed by reasoning
//! and the provider cuts the briefing off (`finish_reason=length`), which the
//! runtime correctly rejects while keeping the original history.

#[path = "support/observed_command.rs"]
mod observed_command;
use observed_command::ObservedSettings;

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::{Message, ModelRef, Role};
use leveler_project::Layout;
use leveler_storage::{MessageRepository, ModelRequestRepository, SessionRepository};
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: leveler_core::SessionId,
}

/// A DeepSeek-shaped reasoning route: 1M context, 32K completion allowance and
/// a three-tier effort set (`low`, `high`, `max`) with no `medium`.
async fn harness(responses: Vec<MockResponse>) -> Harness {
    isolate_global_config();
    let server = MockServer::start(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/models")).unwrap();
    std::fs::write(
        tmp.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: true, vision: false }
reasoning: { style: thinking_flag, supported_efforts: [low, high, max], default_effort: high }
limits: { context_window: 1000000, reliable_context: 786432, max_output_tokens: 32768, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "goal").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _tmp: tmp,
        server,
        app,
        client,
        session,
    }
}

fn summary_response(summary: &str, finish: &str) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "id": "compact",
            "choices": [{
                "message": {"role": "assistant", "content": summary},
                "finish_reason": finish
            }],
            "usage": {
                "prompt_tokens": 177755,
                "completion_tokens": 4096,
                "completion_tokens_details": {"reasoning_tokens": 2178}
            }
        })
        .to_string(),
    }
}

async fn seed_history(harness: &Harness) -> Vec<String> {
    let db = harness.app.open_database().await.unwrap();
    let history: Vec<String> = (0..6)
        .map(|n| {
            let role = if n % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            serde_json::to_string(&Message::text(role, format!("original message {n}"))).unwrap()
        })
        .collect();
    MessageRepository::new(&db)
        .append(&harness.session, &history, leveler_core::now())
        .await
        .unwrap();
    history
}

async fn wait_compacted(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(left, rx.recv())
            .await
            .expect("manual compaction must complete")
            .expect("event stream open");
        match event {
            RuntimeEvent::ContextCompacted { .. } => {
                // TurnCompleted is sent right after the compaction event.
                continue;
            }
            RuntimeEvent::TurnCompleted => return,
            RuntimeEvent::TurnFailed { error, .. } => panic!("compaction failed: {error}"),
            _ => {}
        }
    }
}

async fn wait_failed(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(left, rx.recv())
            .await
            .expect("manual compaction must settle")
            .expect("event stream open");
        if let RuntimeEvent::TurnFailed { error, .. } = event {
            return error;
        }
        assert!(
            !matches!(event, RuntimeEvent::ContextCompacted { .. }),
            "a rejected summary must never publish a committed compaction"
        );
    }
}

#[tokio::test]
async fn manual_compaction_uses_the_models_output_capacity_for_a_high_reasoning_summary() {
    let harness = harness(vec![summary_response(
        "briefing: goal, decisions, next steps",
        "stop",
    )])
    .await;
    seed_history(&harness).await;
    let db = harness.app.open_database().await.unwrap();
    let sessions = SessionRepository::new(&db);
    let model_before = sessions.get(&harness.session).await.unwrap().unwrap().model;
    let thinking_before = sessions.thinking(&harness.session).await.unwrap();

    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut rx).await;

    let bodies = harness.server.request_bodies().await;
    let summary: serde_json::Value = bodies
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .find(|body: &serde_json::Value| {
            body["messages"]
                .to_string()
                .contains("Summarize the conversation so far")
        })
        .expect("the manual compaction summary request is recorded");
    assert_eq!(
        summary["max_tokens"], 32768,
        "the manual /compact summary must use the model's resolved output capacity, \
         not a hard-coded 4096 ceiling: {summary}"
    );
    assert_eq!(
        summary["reasoning_effort"], "high",
        "the route's resolved effort for the compaction call is preserved: {summary}"
    );

    let record = ModelRequestRepository::new(&db)
        .load_for_session(&harness.session)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.kind == leveler_storage::ModelCallKind::Compaction)
        .expect("the summary call is recorded");
    assert_eq!(record.output_tokens, 4096);
    assert_eq!(
        sessions.get(&harness.session).await.unwrap().unwrap().model,
        model_before,
        "manual compaction must not change the session model"
    );
    assert_eq!(
        sessions.thinking(&harness.session).await.unwrap(),
        thinking_before,
        "manual compaction must not change the session thinking setting"
    );
}

#[tokio::test]
async fn manual_compaction_rejects_a_truncated_summary_and_keeps_history_and_settings() {
    let harness = harness(vec![summary_response("partial briefing", "length")]).await;
    let history = seed_history(&harness).await;
    let db = harness.app.open_database().await.unwrap();
    let sessions = SessionRepository::new(&db);
    let model_before = sessions.get(&harness.session).await.unwrap().unwrap().model;
    let thinking_before = sessions.thinking(&harness.session).await.unwrap();

    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    let error = wait_failed(&mut rx).await;
    assert!(
        error.contains("压缩失败"),
        "a length-truncated briefing is rejected fail-closed: {error}"
    );
    let remaining: Vec<Message> = MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap()
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    let original: Vec<Message> = history
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    assert_eq!(
        remaining, original,
        "a rejected compaction leaves the original history intact"
    );
    assert_eq!(
        sessions.get(&harness.session).await.unwrap().unwrap().model,
        model_before,
        "a failed compaction must not change the session model"
    );
    assert_eq!(
        sessions.thinking(&harness.session).await.unwrap(),
        thinking_before,
        "a failed compaction must not change the session thinking setting"
    );
}

#[tokio::test]
async fn manual_compaction_rejects_an_empty_summary_tool_free_or_not() {
    let harness = harness(vec![summary_response("   ", "stop")]).await;
    let history = seed_history(&harness).await;
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    let error = wait_failed(&mut rx).await;
    assert!(error.contains("压缩失败"), "{error}");
    let db = harness.app.open_database().await.unwrap();
    let remaining: Vec<Message> = MessageRepository::new(&db)
        .load(&harness.session)
        .await
        .unwrap()
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    let original: Vec<Message> = history
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    assert_eq!(
        remaining, original,
        "an empty summary leaves history intact"
    );
}

/// Locking the main session's own thinking override must survive a successful
/// manual compaction: the auxiliary request is not allowed to rewrite it.
#[tokio::test]
async fn manual_compaction_keeps_a_low_main_session_thinking_override() {
    use leveler_model::ThinkingLevel;
    let harness = harness(vec![summary_response("briefing ok", "stop")]).await;
    seed_history(&harness).await;
    harness
        .client
        .send_observed(ClientCommand::SetThinkingLevel {
            session_id: harness.session.clone(),
            level: Some(ThinkingLevel::Low),
        })
        .await
        .unwrap();
    let db = harness.app.open_database().await.unwrap();
    assert_eq!(
        SessionRepository::new(&db)
            .thinking(&harness.session)
            .await
            .unwrap()
            .as_deref(),
        Some("low")
    );

    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut rx).await;

    assert_eq!(
        SessionRepository::new(&db)
            .thinking(&harness.session)
            .await
            .unwrap()
            .as_deref(),
        Some("low"),
        "manual compaction must leave the main session's thinking override untouched"
    );
    let bodies = harness.server.request_bodies().await;
    let summary: serde_json::Value = bodies
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .find(|body: &serde_json::Value| {
            body["messages"]
                .to_string()
                .contains("Summarize the conversation so far")
        })
        .expect("the summary request is recorded");
    assert!(
        summary["max_tokens"].as_u64().unwrap_or(0) > 4096,
        "the summary request still has its own resolved budget: {summary}"
    );
}

/// A session running with thinking disabled must not have its manual fold
/// silently switch thinking on. The wire carries no effort; the durable row
/// must not claim one either.
#[tokio::test]
async fn manual_compaction_honors_session_thinking_off() {
    use leveler_model::ThinkingLevel;
    let harness = harness(vec![summary_response("briefing off", "stop")]).await;
    seed_history(&harness).await;
    harness
        .client
        .send_observed(ClientCommand::SetThinkingLevel {
            session_id: harness.session.clone(),
            level: Some(ThinkingLevel::Off),
        })
        .await
        .unwrap();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut rx).await;

    let bodies = harness.server.request_bodies().await;
    let summary: serde_json::Value = bodies
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .find(|body: &serde_json::Value| {
            body["messages"]
                .to_string()
                .contains("Summarize the conversation so far")
        })
        .expect("the summary request is recorded");
    assert_eq!(
        summary["thinking"],
        serde_json::json!({"type": "disabled"}),
        "an off session must not have its fold enable thinking: {summary}"
    );
    assert!(
        summary.get("reasoning_effort").is_none(),
        "no reasoning effort is sent when thinking is disabled: {summary}"
    );

    let db = harness.app.open_database().await.unwrap();
    let record = ModelRequestRepository::new(&db)
        .load_for_session(&harness.session)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.kind == leveler_storage::ModelCallKind::Compaction)
        .expect("the summary call is recorded");
    assert_eq!(
        record.reasoning_effort, None,
        "the ledger must not claim an effort the wire did not send"
    );
    assert_eq!(
        SessionRepository::new(&db)
            .thinking(&harness.session)
            .await
            .unwrap()
            .as_deref(),
        Some("off"),
        "the fold must leave the session's thinking choice untouched"
    );
}

/// A low-thinking session asks the fold for low effort; the compaction
/// policy's middle default is an upper bound, never an upgrade above the
/// user's own level.
#[tokio::test]
async fn manual_compaction_caps_effort_at_a_low_session_level() {
    use leveler_model::ThinkingLevel;
    let harness = harness(vec![summary_response("briefing low", "stop")]).await;
    seed_history(&harness).await;
    harness
        .client
        .send_observed(ClientCommand::SetThinkingLevel {
            session_id: harness.session.clone(),
            level: Some(ThinkingLevel::Low),
        })
        .await
        .unwrap();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: harness.session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut rx).await;

    let bodies = harness.server.request_bodies().await;
    let summary: serde_json::Value = bodies
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .find(|body: &serde_json::Value| {
            body["messages"]
                .to_string()
                .contains("Summarize the conversation so far")
        })
        .expect("the summary request is recorded");
    assert_eq!(
        summary["reasoning_effort"], "low",
        "a low session must not be upgraded to high for a fold: {summary}"
    );
    assert_eq!(
        summary["thinking"],
        serde_json::json!({"type": "enabled"}),
        "a low session still thinks at its own level: {summary}"
    );
    let db = harness.app.open_database().await.unwrap();
    let record = ModelRequestRepository::new(&db)
        .load_for_session(&harness.session)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.kind == leveler_storage::ModelCallKind::Compaction)
        .expect("the summary call is recorded");
    assert_eq!(record.reasoning_effort.as_deref(), Some("low"));
}
