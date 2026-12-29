//! F6 memory/cache/usage contract tests (offline, scripted provider).
//!
//! The memory index is part of the leading stable control message
//! (`SessionPrefix`). With the default `compact_index_enabled = false`, the
//! index also lists pending observations. A capture that commits an
//! observation therefore changes the leading system bytes on the next turn,
//! which invalidates the provider prefix cache from that point on.
//!
//! These tests pin the *observed surface* (so a future fix that moves the
//! volatile part out of the stable prefix can update it deliberately) and
//! fail if the provider-visible request accidentally stops carrying the
//! memory index or the capture stops recording pending observations.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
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
enabled = false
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

fn capture_response(arguments: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_memory_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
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

fn observation(statement: &str) -> serde_json::Value {
    serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": "Testing",
            "statement": statement,
            "keywords": ["fixture"],
            "aliases": [],
            "body": null
        }]
    })
}

fn noop_capture() -> MockResponse {
    capture_response(serde_json::json!({"outcome": "noop", "observations": []}))
}

struct Harness {
    _root: tempfile::TempDir,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    install_config();
    let server = MockServer::start(responses).await;
    // A durable workspace must not live under the system temp directory,
    // which the memory store treats as ephemeral.
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("f6-memory-cache-")
        .tempdir_in(&target_tmp)
        .unwrap();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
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
    // Model the real product layout: the repository is a child of the home,
    // so state/memory writes do not appear in the workspace file listing.
    let workspace = root.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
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
    let session = app.create_session(&model, "f6 memory cache").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _root: root,
        server,
        app,
        client,
        session,
    }
}

impl Harness {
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::TurnCompleted))
                | Ok(Ok(RuntimeEvent::TurnAnswered))
                | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return,
                Ok(Ok(RuntimeEvent::TurnFailed { .. })) => panic!("turn failed"),
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                _ => panic!("the turn never settled"),
            }
        }
    }

    async fn wait_for_capture_range(&self, range: (u32, u32)) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let activity = self.app.memory().activity(self.session.as_str());
            if activity.last_captured_range == Some(range) && !activity.active {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "capture never settled: {activity:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn main_requests(&self) -> Vec<serde_json::Value> {
        self.server
            .request_bodies()
            .await
            .into_iter()
            .filter(|body| body.contains("Cross-session memory"))
            .map(|body| serde_json::from_str(&body).unwrap())
            .collect()
    }
}

fn system_message(body: &serde_json::Value) -> &str {
    body["messages"][0]["content"].as_str().unwrap_or("")
}

fn common_prefix_len(left: &str, right: &str) -> usize {
    left.bytes()
        .zip(right.bytes())
        .take_while(|(a, b)| a == b)
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_captured_observation_changes_the_leading_memory_index_bytes() {
    let harness = harness(vec![
        text_response("first answer"),
        capture_response(observation("The fixture verifies with cargo test.")),
        text_response("second answer"),
        noop_capture(),
    ])
    .await;

    harness.submit("first question").await;
    harness.wait_for_capture_range((1, 1)).await;
    harness.submit("second question").await;
    harness.wait_for_capture_range((2, 2)).await;

    let bodies = harness.main_requests().await;
    assert_eq!(bodies.len(), 2, "one main request per turn");
    let first = serialized_request(&bodies[0]);
    let second = serialized_request(&bodies[1]);

    let first_system = system_message(&bodies[0]);
    let second_system = system_message(&bodies[1]);
    assert!(
        !first_system.contains("## Pending observations"),
        "the first turn predates the observation"
    );
    assert!(
        second_system.contains("The fixture verifies with cargo test."),
        "the default index exposes pending observations on the next turn: {second_system}"
    );
    assert!(
        second_system.contains("## Pending observations"),
        "the observation section is inside the leading stable system message"
    );

    // The first differing byte is inside the leading system message, i.e.
    // ahead of the whole transcript; every byte after it is uncached at the
    // provider when the provider's automatic prefix cache is used.
    let system_prefix = common_prefix_len(first_system, second_system);
    assert!(
        system_prefix < first_system.len(),
        "the leading stable control message changed, invalidating the prefix cache"
    );
    let request_prefix = common_prefix_len(&first, &second);
    assert!(
        request_prefix <= first_system.len(),
        "divergence ({} bytes) must be at or before the end of the leading system message ({} bytes), \
         not in the transcript: first_bytes={} second_bytes={}",
        request_prefix,
        first_system.len(),
        first.len(),
        second.len(),
    );
    let first_pending = second_system.find("## Pending observations").unwrap_or(0);
    let first_memory = first_system.find("## Cross-session memory").unwrap_or(0);
    assert!(
        first_memory > 0 && first_pending > first_memory,
        "the observation section belongs to the memory index block"
    );
    assert!(
        system_prefix >= first_memory,
        "bytes before the memory index must stay stable; divergence at {system_prefix} < memory index {first_memory}"
    );
    println!(
        "F6_MEMORY_PREFIX first_system_bytes={} second_system_bytes={} \
         memory_index_offset={} pending_section_offset={} system_common_prefix_bytes={} \
         request_common_prefix_bytes={} first_request_bytes={} second_request_bytes={}",
        first_system.len(),
        second_system.len(),
        first_memory,
        first_pending,
        system_prefix,
        request_prefix,
        first.len(),
        second.len(),
    );
}

fn serialized_request(body: &serde_json::Value) -> String {
    serde_json::to_string(body).unwrap()
}
