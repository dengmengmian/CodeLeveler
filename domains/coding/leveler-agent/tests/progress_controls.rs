//! AEO-F2 deterministic progress/repetition controls (P01–P36 subset that is
//! observable through the real Executor loop).
//!
//! Every test uses the production Executor and tool registry. The scripted
//! runtime only replaces the model; what is asserted is the model-visible
//! tool-result text, the executed-call count and the request count.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::{AgentEvent, Executor, NoopSink};
use leveler_core::{RequestId, ToolCallId};
use leveler_execution::{PermissionProfile, Workspace};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall,
};
use leveler_tools::{ToolContext, ToolRegistry};

fn default_registry() -> ToolRegistry {
    let mut registry = leveler_tools::default_registry();
    leveler_agent::register_harness_controls(&mut registry);
    registry
}

fn mock_profile(model: &ModelRef) -> ModelProfile {
    serde_json::from_value(serde_json::json!({
        "id": model.to_string(),
        "provider": model.provider,
        "model_id": model.model,
        "protocol": "openai_chat",
        "capabilities": {
            "streaming": true, "tool_calling": true, "parallel_tool_calls": false,
            "structured_output": false, "reasoning": false, "vision": false
        },
        "limits": {
            "context_window": 131072, "reliable_context": 65536,
            "max_output_tokens": 8192, "max_tool_schema_bytes": 32768,
            "max_parallel_tool_calls": 1
        },
        "reasoning": { "style": "none" }
    }))
    .expect("valid mock model profile")
}

struct MockRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl MockRuntime {
    fn new(responses: Vec<ModelResponse>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn recorded_requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ModelRuntime for MockRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        self.requests.lock().unwrap().push(request);
        self.responses.lock().unwrap().pop_front().ok_or_else(|| {
            ModelError::new(leveler_model::ModelErrorKind::Other, "no more responses")
        })
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        self.requests.lock().unwrap().push(request);
        let response = self.responses.lock().unwrap().pop_front().ok_or_else(|| {
            ModelError::new(leveler_model::ModelErrorKind::Other, "no more responses")
        })?;
        let mut events: Vec<Result<ModelEvent, ModelError>> = Vec::new();
        events.push(Ok(ModelEvent::MessageStarted {
            request_id: response.request_id.clone(),
        }));
        for part in &response.message.content {
            match part {
                ContentPart::Text { text } => {
                    events.push(Ok(ModelEvent::TextDelta {
                        delta: text.clone(),
                    }));
                }
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }));
                }
                _ => {}
            }
        }
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }

    fn route_identity(&self, model: &ModelRef) -> Option<leveler_model::RouteIdentity> {
        Some(leveler_model::RouteIdentity {
            provider: model.provider.clone(),
            model: model.model.clone(),
            api: Some(leveler_model::ProtocolKind::OpenAiChat),
            deployment: None,
        })
    }
}

fn assistant_tool_call(id: &str, name: &str, args: serde_json::Value) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new(id),
                    name: name.to_string(),
                    arguments: args,
                },
            }],
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

fn assistant_text(text: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, text),
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    }
}

struct Fixture {
    dir: std::path::PathBuf,
}

impl Fixture {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "leveler-progress-controls-{tag}-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content) in files {
            if let Some(parent) = std::path::Path::new(name).parent() {
                std::fs::create_dir_all(dir.join(parent)).unwrap();
            }
            std::fs::write(dir.join(name), content).unwrap();
        }
        Self { dir }
    }

    fn context(&self) -> ToolContext {
        let workspace = Workspace::new(&self.dir).unwrap();
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

struct Run {
    events: Vec<AgentEvent>,
    runtime: Arc<MockRuntime>,
}

impl Run {
    fn requests(&self) -> Vec<ModelRequest> {
        self.runtime.recorded_requests()
    }

    /// Every tool result visible to the model in the final request, in order.
    fn tool_results(&self) -> Vec<String> {
        let requests = self.requests();
        let last = requests.last().expect("at least one request");
        let mut out = Vec::new();
        for message in &last.messages {
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part {
                    out.push(result.content.clone());
                }
            }
        }
        out
    }

    fn executed(&self, name: &str) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, AgentEvent::ToolCall { name: n, .. } if n == name))
            .count()
    }
}

async fn run(fixture: &Fixture, script: Vec<ModelResponse>) -> Run {
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        fixture.context(),
        ModelRef::new("mock", "m"),
        24,
    );
    let mut events = Vec::new();
    executor
        .run(
            "do the task",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    Run { events, runtime }
}

/// P04/P05/P36: three identical no-op edits are all executed (never refused),
/// the second one carries the no-op fact, the third is not re-noted, and the
/// whole run uses exactly the scripted requests (no extra round trip).
#[tokio::test]
async fn repeated_identical_noop_edit_is_noted_and_never_refused() {
    let fixture = Fixture::new("noop-edit", &[("proof.txt", "PROOF_42")]);
    let same =
        serde_json::json!({"path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_42"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "edit", same.clone()),
            assistant_tool_call("c2", "edit", same.clone()),
            assistant_tool_call("c3", "edit", same),
            assistant_text("done"),
        ],
    )
    .await;
    assert_eq!(run.executed("edit"), 3, "every repeat reaches the tool");
    let results = run.tool_results();
    assert_eq!(results.len(), 3);
    for result in &results {
        assert!(
            result.contains("No change to proof.txt"),
            "the tool's own no-op result is kept: {result}"
        );
    }
    assert!(
        !results[0].contains("[progress]"),
        "first call is not a repeat: {}",
        results[0]
    );
    assert!(
        results[1].contains("[progress] No observable change")
            && results[1].contains("identical no-op attempt #2"),
        "second identical no-op carries the fact: {}",
        results[1]
    );
    assert!(
        !results[2].contains("[progress]"),
        "attempt 3 is not a note boundary: {}",
        results[2]
    );
    assert_eq!(
        run.requests().len(),
        4,
        "progress facts ride existing results and add no model request"
    );
}

/// P03/P13/P25: a workspace change between reads makes the next read fresh;
/// only the repeat after it (same version) is noted.
#[tokio::test]
async fn a_real_change_resets_identical_read_repetition() {
    let fixture = Fixture::new("read-reset", &[("a.txt", "one\n")]);
    let read = serde_json::json!({"path": "a.txt"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "read", read.clone()),
            assistant_tool_call(
                "c2",
                "edit",
                serde_json::json!({"path": "a.txt", "old_text": "one", "new_text": "two"}),
            ),
            assistant_tool_call("c3", "read", read.clone()),
            assistant_tool_call("c4", "read", read),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 4);
    assert!(!results[0].contains("[progress]"), "{}", results[0]);
    assert!(!results[1].contains("[progress]"), "{}", results[1]);
    assert!(
        !results[2].contains("[progress]"),
        "a read after an edit is new information: {}",
        results[2]
    );
    assert!(
        results[3].contains("[progress] No new information")
            && results[3].contains("unchanged attempt #2"),
        "the repeat on the unchanged version is noted: {}",
        results[3]
    );
}

/// P02/P21/P22: different ranges over the same file are different calls and
/// never flagged as a repeat.
#[tokio::test]
async fn different_read_ranges_are_not_flagged() {
    let fixture = Fixture::new("read-ranges", &[("a.txt", "l1\nl2\nl3\nl4\nl5\nl6\n")]);
    let run = run(
        &fixture,
        vec![
            assistant_tool_call(
                "c1",
                "read",
                serde_json::json!({"path": "a.txt", "start_line": 1, "end_line": 2}),
            ),
            assistant_tool_call(
                "c2",
                "read",
                serde_json::json!({"path": "a.txt", "start_line": 3, "end_line": 4}),
            ),
            assistant_tool_call(
                "c3",
                "read",
                serde_json::json!({"path": "a.txt", "start_line": 5, "end_line": 6}),
            ),
            assistant_text("done"),
        ],
    )
    .await;
    for result in run.tool_results() {
        assert!(!result.contains("[progress]"), "{result}");
    }
}

/// P04 + no-op write: a `write` of the exact current bytes is reported as "No
/// change", advances no mutation version, and the repeated identical write is
/// named as a no-op attempt.
#[tokio::test]
async fn identical_writes_are_no_ops_and_repeats_are_noted() {
    let fixture = Fixture::new("noop-write", &[("a.txt", "same\n")]);
    let write = serde_json::json!({"path": "a.txt", "content": "same\n"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "read", serde_json::json!({"path": "a.txt"})),
            assistant_tool_call("c2", "write", write.clone()),
            assistant_tool_call("c3", "write", write),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 3);
    assert!(
        results[1].starts_with("No change to a.txt"),
        "an identical rewrite is not a replacement: {}",
        results[1]
    );
    assert!(!results[1].contains("[progress]"), "{}", results[1]);
    assert!(
        results[2].contains("[progress] No observable change")
            && results[2].contains("identical no-op attempt #2"),
        "{}",
        results[2]
    );
}

/// P06/P07: the same failing command with the same output and an unchanged
/// workspace is reported as the same failure again.
#[tokio::test]
async fn repeated_identical_failure_is_reported() {
    let fixture = Fixture::new("failure-repeat", &[("a.txt", "x\n")]);
    let command = serde_json::json!({"command": "cargo --no-such-flag-progress-control"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "command", command.clone()),
            assistant_tool_call("c2", "command", command),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 2);
    assert!(
        !results[0].contains("[progress]"),
        "the first failure is new information: {}",
        results[0]
    );
    assert!(
        results[1].contains("[progress] Same failure again")
            && results[1].contains("identical attempt #2"),
        "{}",
        results[1]
    );
}

/// P06/P15: the same failing check after a real edit that did not alter its
/// output reports that the change did not move the failure.
#[tokio::test]
async fn a_persisted_failure_after_a_change_is_reported() {
    let fixture = Fixture::new("failure-persisted", &[("a.txt", "x\n")]);
    let command = serde_json::json!({"command": "cargo --no-such-flag-progress-control"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "command", command.clone()),
            assistant_tool_call(
                "c2",
                "edit",
                serde_json::json!({"path": "a.txt", "old_text": "x", "new_text": "y"}),
            ),
            assistant_tool_call("c3", "command", command),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 3);
    assert!(
        results[2].contains("[progress] Unchanged failure"),
        "the persisted failure names the changed workspace: {}",
        results[2]
    );
}

/// P15: a successful command re-run after a real edit is a legitimate re-run,
/// not a repeat.
#[tokio::test]
async fn a_legitimate_rerun_after_a_change_is_not_flagged() {
    let fixture = Fixture::new("legit-rerun", &[("a.txt", "x\n")]);
    let command = serde_json::json!({"command": "cargo --version"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "command", command.clone()),
            assistant_tool_call(
                "c2",
                "edit",
                serde_json::json!({"path": "a.txt", "old_text": "x", "new_text": "y"}),
            ),
            assistant_tool_call("c3", "command", command),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 3);
    assert!(!results[2].contains("[progress]"), "{}", results[2]);
}

/// P09: writing A → B → A reports the oscillation with the earlier step.
#[tokio::test]
async fn oscillating_file_content_is_reported() {
    let fixture = Fixture::new("oscillation", &[("a.txt", "A\n")]);
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "read", serde_json::json!({"path": "a.txt"})),
            assistant_tool_call(
                "c2",
                "write",
                serde_json::json!({"path": "a.txt", "content": "B\n"}),
            ),
            assistant_tool_call(
                "c3",
                "write",
                serde_json::json!({"path": "a.txt", "content": "A\n"}),
            ),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 3);
    assert!(!results[1].contains("[progress]"), "{}", results[1]);
    assert!(
        results[2].contains("[progress] Oscillation")
            && results[2].contains("`a.txt`")
            && results[2].contains("net change across those mutations is zero"),
        "A -> B -> A is reported: {}",
        results[2]
    );
}

/// P12/P20: two identical reads in the same parallel batch keep their call
/// order; repeating the same batch notes each call without reordering.
#[tokio::test]
async fn parallel_identical_reads_keep_order_and_are_noted_on_repeat() {
    let fixture = Fixture::new(
        "parallel-reads",
        &[("a.txt", "alpha\n"), ("b.txt", "beta\n")],
    );
    let batch = |prefix: &str| ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![
                ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new(format!("{prefix}1")),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": "a.txt"}),
                    },
                },
                ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new(format!("{prefix}2")),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": "b.txt"}),
                    },
                },
            ],
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    };
    let run = run(
        &fixture,
        vec![batch("c"), batch("d"), assistant_text("done")],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 4);
    assert!(
        results[0].contains("alpha"),
        "call order preserved: {}",
        results[0]
    );
    assert!(
        results[1].contains("beta"),
        "call order preserved: {}",
        results[1]
    );
    assert!(!results[0].contains("[progress]"), "{}", results[0]);
    assert!(!results[1].contains("[progress]"), "{}", results[1]);
    assert!(
        results[2].contains("[progress] No new information"),
        "repeated parallel read is noted: {}",
        results[2]
    );
    assert!(
        results[3].contains("[progress] No new information"),
        "repeated parallel read is noted: {}",
        results[3]
    );
}

/// P01: the same file read twice in a row is noted on the second call.
#[tokio::test]
async fn identical_sequential_reads_are_noted_on_the_second() {
    let fixture = Fixture::new("read-twice", &[("a.txt", "alpha\n")]);
    let read = serde_json::json!({"path": "a.txt"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "read", read.clone()),
            assistant_tool_call("c2", "read", read),
            assistant_text("done"),
        ],
    )
    .await;
    let results = run.tool_results();
    assert_eq!(results.len(), 2);
    assert!(!results[0].contains("[progress]"), "{}", results[0]);
    assert!(
        results[1].contains("[progress] No new information"),
        "{}",
        results[1]
    );
}

/// P11: an identically invalid call is executed, errors, and the second time
/// reports the same failure — never refused.
#[tokio::test]
async fn repeated_invalid_arguments_report_the_same_failure() {
    let fixture = Fixture::new("invalid-args", &[("a.txt", "x\nx\n")]);
    let ambiguous = serde_json::json!({"path": "a.txt", "old_text": "x", "new_text": "y"});
    let run = run(
        &fixture,
        vec![
            assistant_tool_call("c1", "edit", ambiguous.clone()),
            assistant_tool_call("c2", "edit", ambiguous),
            assistant_text("done"),
        ],
    )
    .await;
    assert_eq!(run.executed("edit"), 2, "both calls reached the tool");
    let results = run.tool_results();
    assert_eq!(results.len(), 2);
    assert_eq!(
        results[0].contains("[progress]"),
        false,
        "the first error is new information: {}",
        results[0]
    );
    assert!(
        results[1].contains("[progress] Same failure again"),
        "the repeated error is noted: {}",
        results[1]
    );
    assert_eq!(
        std::fs::read_to_string(fixture.dir.join("a.txt")).unwrap(),
        "x\nx\n",
        "a refused edit wrote nothing"
    );
}
