//! Drives the executor loop with a scripted mock model runtime, proving the
//! model↔tool round-trip actually reads files, applies a patch, and finishes.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::{AgentError, AgentEvent, Executor, NoopSink, StopReason};
use leveler_core::{RequestId, ToolCallId};
use leveler_execution::{
    ApprovalDecision, ApprovalRequest, Approver, AutoDeny, AutoReviewer, PermissionProfile,
    ReviewVerdict, Workspace,
};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall, ToolChoice,
};
use leveler_tools::{RiskLevel, Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};

/// The surface a real coding turn gets: the tool crate's composition plus the
/// harness controls THIS crate registers (`update_plan`). Production composes
/// the same two halves in `leveler-app`.
fn default_registry() -> leveler_tools::ToolRegistry {
    let mut registry = leveler_tools::default_registry();
    leveler_agent::register_harness_controls(&mut registry);
    registry
}

/// A model runtime that replays scripted responses in order.
struct MockRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
    /// Optional per-round stream-level error, injected before `MessageCompleted`
    /// to mirror the real assembler surfacing a tool-call JSON decode failure.
    /// `Some(None)` means "no error this round".
    stream_errors: Mutex<VecDeque<Option<ModelError>>>,
}

struct DenyReviewer;

struct UnterminatedRuntime;

/// The compaction summarizer resolves its reasoning effort against the model
/// profile before encoding, so every mock runtime must answer `profile`. A
/// profile with no declared reasoning knob keeps the requested effort exactly
/// as the caller wrote it.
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

#[async_trait]
impl AutoReviewer for DenyReviewer {
    async fn review(&self, _request: &ApprovalRequest) -> ReviewVerdict {
        ReviewVerdict::Deny("blocked by auto-review".to_string())
    }
}

#[async_trait]
impl ModelRuntime for UnterminatedRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unreachable!("the executor uses streaming")
    }

    async fn stream(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ModelEvent::MessageStarted {
                request_id: RequestId::new("unterminated"),
            }),
            Ok(ModelEvent::TextDelta {
                delta: "partial".to_string(),
            }),
        ])))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

/// Append the answer a real model must write after it resolves its goal.
///
/// The runtime takes one delivery round after `update_goal` when that round
/// carried no text: resolving a goal settles it, but the person still has to be
/// told what happened. A script that ends on the `update_goal` call is exactly
/// that shape, so the scripted model answers it — the fixture states the
/// contract instead of relying on the turn ending on a tool call.
fn with_delivery(mut responses: Vec<ModelResponse>) -> Vec<ModelResponse> {
    let summary = responses.last().and_then(|response| {
        let textless = response.message.text_content().trim().is_empty();
        if !textless {
            return None;
        }
        response.message.content.iter().find_map(|part| match part {
            ContentPart::ToolCall { call } if call.name == "update_goal" => {
                call.arguments.get("status").is_some().then(|| {
                    call.arguments
                        .get("summary")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string()
                })
            }
            _ => None,
        })
    });
    if let Some(summary) = summary {
        // The scripted model says what it summarized; a fixture that asserts on
        // the goal summary therefore still reads the delivery it expects.
        let answer = if summary.is_empty() {
            "Done: the goal is resolved and reported.".to_string()
        } else {
            summary
        };
        responses.push(assistant_text(&answer));
    }
    responses
}

impl MockRuntime {
    fn new(responses: Vec<ModelResponse>) -> Self {
        let responses = with_delivery(responses);
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Mutex::new(Vec::new()),
            stream_errors: Mutex::new(VecDeque::new()),
        }
    }

    /// Like `new`, but injects a stream-level error on the given rounds. Each
    /// entry aligns with one response, in order.
    fn with_stream_errors(responses: Vec<ModelResponse>, errors: Vec<Option<ModelError>>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Mutex::new(Vec::new()),
            stream_errors: Mutex::new(VecDeque::from(errors)),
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
                ContentPart::Reasoning { text } => {
                    events.push(Ok(ModelEvent::ReasoningDelta {
                        delta: text.clone(),
                    }));
                }
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }));
                }
                _ => {}
            }
        }
        // A scripted decode failure for this round arrives after content and
        // before completion, exactly as the real assembler surfaces it.
        if let Some(Some(error)) = self.stream_errors.lock().unwrap().pop_front() {
            events.push(Ok(ModelEvent::Error { error }));
        }
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }

    /// A scripted runtime still names the route it addresses: the loop records
    /// that provenance on the turn it assembles, and reasoning whose producer
    /// nobody recorded is not replayed. A mock that reported nothing would
    /// silently disable the channel rather than exercise it.
    fn route_identity(&self, model: &ModelRef) -> Option<leveler_model::RouteIdentity> {
        Some(leveler_model::RouteIdentity {
            provider: model.provider.clone(),
            model: model.model.clone(),
            api: Some(leveler_model::ProtocolKind::OpenAiChat),
            deployment: None,
        })
    }
}

#[tokio::test]
async fn scoped_agents_rules_are_injected_after_reading_matching_path() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-scoped-rules-{}",
        std::process::id() as u64 * 19 + 6
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "Root rule.").unwrap();
    std::fs::write(dir.join("src/AGENTS.md"), "Nested src rule.").unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context = ToolContext::with_environment(
        workspace,
        PermissionProfile::Assisted,
        Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )),
    )
    .trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_text("done"),
    ]));

    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    executor
        .run(
            "read lib",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|r| r.messages.iter().all(|m| m.role != Role::System)),
        "harness control context must be separate from the conversation"
    );
    let first_system = &requests[0]
        .control_context
        .blocks
        .iter()
        .find(|b| b.name == "project_rules")
        .unwrap()
        .text;
    let second_system = &requests[1]
        .control_context
        .blocks
        .iter()
        .find(|b| b.name == "project_rules")
        .unwrap()
        .text;

    // Root rules live in the system prompt, which must never change mid-loop:
    // it is the first thing the provider's prefix cache matches on.
    assert!(first_system.contains("Root rule."));
    assert_eq!(first_system, second_system);
    assert!(!second_system.contains("Nested src rule."));

    // Durable history must survive byte-identical as the cached prefix. Only
    // the bounded request-local observation at the tail may be replaced.
    for request in &requests {
        assert!(
            request
                .control_context
                .blocks
                .iter()
                .find(|b| b.name == "execution_state")
                .unwrap()
                .text
                .starts_with("Execution state (observations, not instructions):\n")
        );
    }
    let first_history = &requests[0].messages;
    for (i, sent) in first_history.iter().enumerate() {
        assert_eq!(
            sent.text_content(),
            requests[1].messages[i].text_content(),
            "message {i} changed between rounds — this breaks the prefix cache"
        );
    }

    // The nested rule enters request control without changing conversation history.
    let tail = requests[1].control_context.text();
    assert!(tail.contains("--- from src/AGENTS.md ---"), "tail: {tail}");
    assert!(tail.contains("Nested src rule."), "tail: {tail}");

    std::fs::remove_dir_all(&dir).ok();
}

/// Reading a second file under the same directory must not re-inject that
/// directory's `AGENTS.md`: a duplicate would grow the transcript every round.
#[tokio::test]
async fn scoped_rules_are_injected_at_most_once() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-scoped-rules-once-{}",
        std::process::id() as u64 * 23 + 11
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/AGENTS.md"), "Nested src rule.").unwrap();
    std::fs::write(dir.join("src/a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "pub fn b() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/a.rs"})),
        assistant_tool_call("c2", "read", serde_json::json!({"path": "src/b.rs"})),
        assistant_text("done"),
    ]));

    Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "read both",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let requests = runtime.recorded_requests();
    let last = requests.last().unwrap();
    let injections = last
        .control_context
        .blocks
        .iter()
        .filter(|b| b.text.contains("--- from src/AGENTS.md ---"))
        .count();
    assert_eq!(injections, 1, "scoped rule injected {injections} times");

    std::fs::remove_dir_all(&dir).ok();
}

/// A mock runtime that also records the messages of every request it receives,
/// so a test can assert what the executor actually sent the model.
struct RecordingRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    seen: Arc<Mutex<Vec<ModelRequest>>>,
}

#[async_trait]
impl ModelRuntime for RecordingRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unimplemented!()
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        self.seen.lock().unwrap().push(request);
        let response = self.responses.lock().unwrap().pop_front().ok_or_else(|| {
            ModelError::new(leveler_model::ModelErrorKind::Other, "no more responses")
        })?;
        let mut events: Vec<Result<ModelEvent, ModelError>> =
            vec![Ok(ModelEvent::MessageStarted {
                request_id: response.request_id.clone(),
            })];
        for part in &response.message.content {
            match part {
                ContentPart::Text { text } => events.push(Ok(ModelEvent::TextDelta {
                    delta: text.clone(),
                })),
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }))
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
}

/// A successful update_plan tool call must surface the structured plan as an
/// [`AgentEvent::PlanUpdated`] — otherwise the plan lives only in the tool
/// result metadata and the UI (Plan screen / inline checklist) never sees it
/// on the direct path.
#[tokio::test]
async fn update_plan_tool_call_emits_a_plan_updated_event() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-event-{}",
        std::process::id() as u64 * 31 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "add a failing test", "status": "in_progress"},
                    {"step": "implement the fix", "status": "pending"},
                ]
            }),
        ),
        // The plan this call publishes is left open, so the turn buys the
        // bounded plan continuation (asserted in its own test); this one only
        // cares about the projection.
        assistant_text("done"),
        assistant_text("done"),
        assistant_text("done"),
    ]));

    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events: Vec<AgentEvent> = Vec::new();
    executor
        .run(
            "do the thing",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let plan = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("a successful update_plan call must emit PlanUpdated");
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].step, "add a failing test");
    assert_eq!(plan[0].status, "in_progress");
    assert_eq!(plan[1].status, "pending");

    std::fs::remove_dir_all(&dir).ok();
}

/// The whole progress protocol is a sequence of full-list declarations: every
/// accepted `update_plan` replaces the runtime mirror and re-projects it as one
/// event. Nothing infers a step's completion from tool activity, so the
/// projected sequence must mirror the model's declarations exactly — create
/// 0/3, then 1/3, 2/3, 3/3 with the single `in_progress` marker advancing each
/// time, and the final list is the authoritative state.
#[tokio::test]
async fn consecutive_plan_declarations_advance_the_authoritative_state() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-progression-{}",
        std::process::id() as u64 * 31 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "c1",
            &[
                ("read the entry points", "in_progress"),
                ("apply the fix", "pending"),
                ("run the tests", "pending"),
            ],
        ),
        plan_call(
            "c2",
            &[
                ("read the entry points", "completed"),
                ("apply the fix", "in_progress"),
                ("run the tests", "pending"),
            ],
        ),
        plan_call(
            "c3",
            &[
                ("read the entry points", "completed"),
                ("apply the fix", "completed"),
                ("run the tests", "in_progress"),
            ],
        ),
        plan_call(
            "c4",
            &[
                ("read the entry points", "completed"),
                ("apply the fix", "completed"),
                ("run the tests", "completed"),
            ],
        ),
        assistant_text("done"),
    ]));

    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events: Vec<AgentEvent> = Vec::new();
    executor
        .run(
            "do the thing",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let plans: Vec<Vec<String>> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::PlanUpdated { steps, .. } => {
                Some(steps.iter().map(|s| s.status.clone()).collect())
            }
            _ => None,
        })
        .collect();
    // The operation is decided against the runtime's own mirror: the first
    // accepted declaration created the plan; every later one replaced it.
    // The carrying call is named so the UI can label that exact row.
    let operations: Vec<(bool, Option<String>)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::PlanUpdated {
                created, call_id, ..
            } => Some((*created, call_id.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        operations,
        vec![
            (true, Some("c1".to_string())),
            (false, Some("c2".to_string())),
            (false, Some("c3".to_string())),
            (false, Some("c4".to_string())),
        ],
        "only the declaration that finds an empty mirror creates the plan"
    );
    assert_eq!(
        plans,
        vec![
            vec!["in_progress", "pending", "pending"],
            vec!["completed", "in_progress", "pending"],
            vec!["completed", "completed", "in_progress"],
            vec!["completed", "completed", "completed"],
        ],
        "each accepted declaration is projected as-is, in order"
    );
    // The runtime mirror the final event was taken from is the authoritative
    // state, so it must read as fully completed with no synthesized step.
    let last = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("a plan declaration is projected");
    let state = leveler_agent::PlanState { steps: last };
    assert!(state.is_fully_completed());
    assert_eq!(state.steps.len(), 3);
    assert!(state.steps.iter().all(|s| s.id.is_none()));

    std::fs::remove_dir_all(&dir).ok();
}

/// Rewording the six-step checklist from a real local session is a full-list
/// replacement, including when the goal later stops blocked.
#[tokio::test]
async fn renamed_plan_steps_replace_the_declared_list_before_blocked_closeout() {
    let dir = tempfile::tempdir().unwrap();
    let original = [
        ("make up 启动本地全套服务并确认探活通过", "in_progress"),
        ("后端全量测试", "pending"),
        ("make ci", "pending"),
        ("admin-web：vitest 全量 + oxlint", "pending"),
        ("运行中的栈上执行 make regression 真实回归", "pending"),
        ("汇总结果", "pending"),
    ];
    let revised = [
        ("make up：api/mcp/worker 已起；portal 404", "completed"),
        ("后端全量测试", "completed"),
        ("make ci", "completed"),
        ("admin-web：vitest 281 用例 + oxlint", "completed"),
        ("运行中的栈上执行 make regression 真实回归", "in_progress"),
        ("清理临时产物并汇总", "pending"),
    ];
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call("original", &original),
        plan_call("revised", &revised),
        assistant_tool_call(
            "blocked",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "Portal returns 404."}),
        ),
        // The first block is refused because the model's own revised plan
        // still lists open steps; the confirmation is the block it stands on.
        assistant_tool_call(
            "blocked2",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "Portal returns 404."}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(
            Workspace::new(dir.path()).unwrap(),
            PermissionProfile::Assisted,
        )
        .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "start the local services and run the tests",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    let plans: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps),
            _ => None,
        })
        .collect();
    assert_eq!(
        plans.len(),
        2,
        "blocked does not invent another plan declaration"
    );
    let final_plan: Vec<_> = plans[1]
        .iter()
        .map(|step| (step.step.as_str(), step.status.as_str()))
        .collect();
    assert_eq!(
        final_plan, revised,
        "the full list must be exactly the model declaration"
    );
    // Two plan rounds, the block reconciled against the still-open plan, and
    // the confirmed block. A blocked goal still owes the work itself, so it
    // takes no delivery round: its report is its answer.
    assert_eq!(runtime.recorded_requests().len(), 4);
    assert!(
        !runtime.recorded_requests()[2]
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolResult { result }
                if result.content.contains("[plan]"))),
        "renaming is not an inferred abandonment"
    );
}

/// Plan order is the intended order, not an execution order. A later step
/// whose outcome is already true may be declared completed while an earlier
/// one is still open: real work detours and returns. Refusing that honest
/// declaration once pushed a model to mark the unfinished earlier step
/// completed instead (exp-C-ctl-2, `.env` never created).
#[tokio::test]
async fn a_later_step_may_be_completed_while_an_earlier_one_is_still_open() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-out-of-order-{}",
        std::process::id() as u64 * 31 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "write the config", "status": "in_progress"},
                    {"step": "start the service", "status": "pending"},
                    {"step": "check the endpoints", "status": "pending"},
                ]
            }),
        ),
        assistant_tool_call(
            "c2",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "write the config", "status": "in_progress"},
                    {"step": "start the service", "status": "completed"},
                    {"step": "check the endpoints", "status": "completed"},
                ]
            }),
        ),
        // The earlier step stays open, so this turn buys the bounded plan
        // continuation; the declaration below must stay exactly as sent.
        assistant_text("done"),
        assistant_text("done"),
        assistant_text("done"),
    ]));

    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events: Vec<AgentEvent> = Vec::new();
    executor
        .run(
            "do the thing",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refused = events
        .iter()
        .any(|e| matches!(e, AgentEvent::ToolResult { id, is_error: true, .. } if id == "c2"));
    assert!(
        !refused,
        "an honest out-of-order declaration is accepted: {events:?}"
    );
    let plan = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("the declaration is recorded");
    let statuses: Vec<&str> = plan.iter().map(|s| s.status.as_str()).collect();
    assert_eq!(statuses, ["in_progress", "completed", "completed"]);

    std::fs::remove_dir_all(&dir).ok();
}

/// A search command the platform shell actually provides: Git-for-Windows'
/// MSYS `grep` cannot initialise under the Windows restricted token, so the
/// test exercises the loop guard with the native `findstr` there.
fn search_command(pattern: &str, file: &str) -> String {
    if cfg!(windows) {
        format!("findstr /n \"{pattern}\" {}", file.replace('/', "\\"))
    } else {
        format!("grep -n '{pattern}' {file}")
    }
}

fn assistant_tool_call(id: &str, name: &str, args: serde_json::Value) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: {
                    let (name, arguments) = leveler_test_support::normalize_tool_call(name, args);
                    ToolCall {
                        id: ToolCallId::new(id),
                        name,
                        arguments,
                    }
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

fn assistant_text_finished(text: &str, finish_reason: FinishReason) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, text),
        finish_reason,
        usage: TokenUsage::default(),
    }
}

fn assistant_reasoning_then_text(reasoning: &str, text: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![
                ContentPart::Reasoning {
                    text: reasoning.to_string(),
                },
                ContentPart::Text {
                    text: text.to_string(),
                },
            ],
            route: None,
        },
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    }
}

#[tokio::test]
async fn executor_forwards_reasoning_delta() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-reasoning-{}",
        std::process::id() as u64 * 29 + 3
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![assistant_reasoning_then_text(
        "thinking", "done",
    )]));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events = Vec::new();
    executor
        .run(
            "answer",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(events.iter().any(|event| {
        matches!(event, AgentEvent::ReasoningDelta(delta) if delta == "thinking")
    }));
    assert!(
        events
            .iter()
            .any(|event| { matches!(event, AgentEvent::AssistantDelta(delta) if delta == "done") })
    );
}

#[tokio::test]
async fn auto_reviewer_can_deny_before_user_approval() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-auto-review-{}",
        std::process::id() as u64 * 31 + 4
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "rm", "args": ["-rf", "/tmp/leveler-review-deny"]}),
        ),
        assistant_text("stopped"),
    ]));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_auto_reviewer(Arc::new(DenyReviewer));

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "push the branch",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome.progress.cumulative_commands, 0,
        "a command denied before execution must not consume command budget"
    );

    assert!(events.iter().any(|event| {
        matches!(
            event,
            AgentEvent::ToolResult {
                is_error: true,
                preview,
                ..
            } if preview.contains("blocked by auto-review")
        )
    }));
}

#[tokio::test]
async fn executor_reads_patches_and_finishes() {
    // A real workspace with one file to inspect.
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-{}",
        std::process::id() as u64 * 7 + 1
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Script: read the file, apply a patch adding a function, then finish.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "c2",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n pub fn old() {}\n+pub fn added() {}\n*** End Patch"
            }),
        ),
        assistant_text("Added the `added` function to src/lib.rs."),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "Add an `added` function to lib.rs",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(outcome.final_text.contains("added"));
    assert_eq!(outcome.model_steps, 3);
    assert!(outcome.modified_files.contains(&"src/lib.rs".to_string()));

    let content = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
    assert_eq!(content, "pub fn old() {}\npub fn added() {}\n");

    // The loop should have surfaced both tool calls.
    let tool_calls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            leveler_agent::AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tool_calls, vec!["read", "edit"]);

    std::fs::remove_dir_all(&dir).ok();
}

/// A `run_command` tool call sometimes arrives with arguments that are not
/// valid JSON (an unescaped backslash from a regex/path). Today that decode
/// error kills the whole turn. Instead, the loop should feed the error back to
/// the model and let it retry, so a single malformed tool call is recoverable.
#[tokio::test]
async fn goal_mode_quiet_does_not_finish_until_update_goal() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goalmode-{}",
        std::process::id() as u64 * 41 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Round 1: the model goes quiet (no tool call) — must NOT finish in goal mode.
    // Round 2: it resolves explicitly via update_goal(complete).
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("I believe the task is done."),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "All requirements verified."}),
        ),
    ]));

    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let outcome = executor
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("goal-mode run should not error");

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert!(
        outcome.final_text.contains("All requirements verified"),
        "final text is the update_goal summary: {}",
        outcome.final_text
    );
    // Three model requests: the quiet round was re-prompted, it resolved, and
    // the resolution's delivery round wrote the answer. Nothing else follows.
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "quiet round was re-prompted, then the resolution and its delivery round"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A goal round that only READ the workspace must not make the harness demand
/// an edit.
///
/// The demand used to arrive as a harness-authored user message on the next
/// request. This locks the property structurally: a read→resolve goal run
/// records no harness injection at all, and the request the model actually
/// received carries no wording that orders the next call to mutate.
#[tokio::test]
async fn goal_mode_read_only_first_round_is_not_followed_by_a_harness_edit_demand() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-nudge-{}",
        std::process::id() as u64 * 97 + 11
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Round 1 reads a file and nothing else; round 2 resolves the goal. Nothing
    // here asks the harness to intervene.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "done"}),
        ),
    ]));

    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let collector = events.clone();
    let outcome = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    // This case is about round attribution, not coordination: switching the
    // coordination hint off leaves the harness-injection stream empty when the
    // run behaves, so any entry is a real intervention.
    .with_delegation(false)
    .run(
        "read it and report",
        &mut |event| collector.lock().unwrap().push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("goal-mode run should not error");

    assert_eq!(outcome.stop_reason, StopReason::Completed);

    // Structural: no harness-authored message entered the conversation on this
    // read→resolve path.
    let observed = events.lock().unwrap();
    // The only injection is the delivery round: the model resolved without a
    // sentence, so the runtime asks for the answer. Nothing asks for an edit.
    let injections: Vec<&str> = observed
        .iter()
        .filter_map(|event| match event {
            AgentEvent::RuntimeInjection { kind, .. } => Some(kind.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        injections,
        vec!["closeout_goal_settled_delivery"],
        "a read→resolve goal run must not be told to edit; only the delivery is asked for"
    );
    drop(observed);

    // Behavioral: the demand never reached the model's request either.
    for request in runtime.recorded_requests() {
        for text in request.messages.iter().map(Message::text_content).chain(
            request
                .control_context
                .blocks
                .iter()
                .map(|b| b.text.clone()),
        ) {
            for banned in [
                "DELIVERY CONVERGENCE",
                "must make that edit",
                "MUST mutate",
                "at most ONE read-only",
            ] {
                assert!(
                    !text.contains(banned),
                    "an execution-strategy demand leaked into the request (`{banned}`): {text}"
                );
            }
        }
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end regression for the “没有提交的都回退掉” incident: a command-style
/// revert request, assembled the way the factory builds a conversational task
/// (evidence gate off, answer audit off, goal mode on). The old harness chained
/// three independent nudge mechanisms, so the turn produced repeated “任务完成”
/// summaries, redundant `git status` verification rounds, and finally a Stalled
/// stop that triggered an engine continuation. The whole turn must now be:
/// revert command → ONE summary → one goal nudge → update_goal(complete).
#[tokio::test]
async fn revert_request_ends_with_one_summary_and_no_stall() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-revertend-{}",
        std::process::id() as u64 * 157 + 91
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        // The revert itself (echo stands in for `git checkout -- .`).
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "echo", "args": ["reverted"]}),
        ),
        // The one and only summary; quiet → exactly one goal-resolve nudge.
        assistant_text("已回退所有未提交的改动。"),
        // The nudge's conversational fast path: resolve with update_goal only.
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "未提交改动已全部回退。"}),
        ),
    ]));

    let mut events: Vec<AgentEvent> = Vec::new();
    let outcome = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    .run(
        "没有提交的都回退掉",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // No Stalled → no engine continuation turn.
    assert_eq!(outcome.stop_reason, StopReason::Completed);
    // 总结块 == 1: exactly one user-visible summary.
    let summaries = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::AssistantText { text, .. } if !text.trim().is_empty()))
        .count();
    // Two: the progress sentence, then the delivery round's answer to the
    // person (the resolving call itself carried no text).
    assert_eq!(
        summaries, 2,
        "one progress summary and one delivery, never nudge spam: {events:?}"
    );
    // 无冗余验证轮: revert + summary + resolve + delivery — nothing extra, and no
    // hidden judge call after the resolution.
    assert_eq!(
        runtime.recorded_requests().len(),
        4,
        "no redundant verification rounds"
    );
    let commands = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "command"))
        .count();
    assert_eq!(commands, 1, "only the revert command itself runs");
    // The single intervention is visible, not silent.
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::AdvisoryStarted {
                kind: leveler_agent::AdvisoryKind::CloseoutNudge(
                    leveler_agent::closeout::CloseoutReason::GoalUnresolved
                )
            }
        )),
        "the goal nudge must surface as an advisory event: {events:?}"
    );
    // ...and the durable attribution facts name every harness-authored message:
    // the one-shot coordination capability hint, and the goal nudge that bought
    // the retry (a round the model did not ask for).
    let injections: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::RuntimeInjection {
                kind,
                role,
                forces_continuation,
                ..
            } => Some((kind.as_str(), role.as_str(), *forces_continuation)),
            _ => None,
        })
        .collect();
    // Three entries, in order: the coordination hint (step 1, not a forced
    // round), the goal nudge (a round the model did not ask for), and the
    // delivery round the resolution's missing answer earns.
    assert_eq!(
        injections,
        vec![
            ("multi_agent_hint", "control", false),
            ("closeout_goal_unresolved", "user", true),
            ("closeout_goal_settled_delivery", "user", true),
        ],
        "the injection stream is named and attributed: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn goal_mode_update_goal_emits_completed_tool_event() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goalevent-{}",
        std::process::id() as u64 * 47 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![assistant_tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "Done."}),
    )]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "do the task",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("goal-mode run should not error");

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCall { id, name, .. }
                if id == "g1" && name == "update_goal"
        )),
        "update_goal should still be visible as a tool call event"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult {
                id,
                name,
                is_error,
                preview,
                ..
            } if id == "g1" && name == "update_goal" && !is_error && preview == "Goal completed."
        )),
        "update_goal needs a matching successful result so UIs do not mark it failed"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn goal_mode_blocked_reports_blocked() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goalblocked-{}",
        std::process::id() as u64 * 43 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![assistant_tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "blocked", "summary": "Missing an upstream credential."}),
    )]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let saved = Arc::new(Mutex::new(Vec::new()));
    let outcome = executor
        .run(
            "do the task",
            &mut |event| events.push(event),
            &mut RecordingSink(saved.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert!(outcome.final_text.contains("credential"));
    assert!(
        events.iter().any(|event| matches!(event,
            AgentEvent::ToolResult { name, preview, is_error: false, .. }
            if name == "update_goal" && preview == "Goal blocked."
        )),
        "the accepted terminal receipt must state blocked: {events:?}"
    );

    assert!(
        saved
            .lock()
            .unwrap()
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolResult { result }
            if result.call_id.as_str() == "g1" && result.content == "Goal blocked." && !result.is_error)),
        "the transcript carries the same blocked receipt"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn invalid_tool_call_json_is_fed_back_and_retried() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-decode-retry-{}",
        std::process::id() as u64 * 31 + 3
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Round 1: the model "emits" a run_command whose JSON args fail to decode.
    // Round 2: after the feedback, it finishes cleanly.
    let decode_error = ModelError::new(
        leveler_model::ModelErrorKind::Decode,
        "tool call `run_command` (index 0) had invalid JSON arguments: \
         invalid escape at line 1 column 113",
    );
    let runtime = Arc::new(MockRuntime::with_stream_errors(
        vec![
            assistant_text("Let me search the code."),
            assistant_text("Done."),
        ],
        vec![Some(decode_error), None],
    ));

    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "search the code",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a single malformed tool call must not fail the whole turn");

    assert_eq!(outcome.stop_reason, StopReason::Answered);

    // The loop re-prompted the model after the decode error.
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        2,
        "should have retried once after the error"
    );

    // §C: the repair IS another admitted model step (honest mechanical
    // accounting), but it is not a task-level resource budget: nothing about
    // the task's budget was consumed by a provider protocol failure.
    assert_eq!(
        outcome.model_steps, 2,
        "the decode repair is one more model step"
    );
    assert!(
        outcome.budget_exhaustion.is_none(),
        "a provider Decode failure must not read as a spent task budget: {outcome:?}"
    );

    // The retry request carried the decode error back to the model.
    let fed_back =
        requests[1].messages.iter().any(|m| {
            m.content.iter().any(|p| matches!(
            p,
            ContentPart::Text { text } if text.contains("invalid JSON") || text.contains("JSON")
        ))
        });
    assert!(
        fed_back,
        "the retry must feed the decode error back to the model"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn project_agents_md_is_injected_before_the_first_user_message() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-agentsmd-{}",
        std::process::id() as u64 * 29 + 8
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("AGENTS.md"),
        "Always run cargo fmt before finishing.",
    )
    .unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(RecordingRuntime {
        responses: Mutex::new(VecDeque::from(vec![assistant_text("ok")])),
        seen: seen.clone(),
    });

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    )
    .with_turn_id(leveler_core::TurnId::new("turn-project-rules"));
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    executor
        .run(
            "hello",
            &mut move |event| observed.lock().unwrap().push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = seen.lock().unwrap();
    let first = &requests[0];
    assert!(first.messages.iter().all(|m| m.role != Role::System));
    first
        .messages
        .iter()
        .position(|m| m.role == Role::User && m.text_content() == "hello")
        .expect("the user task message");
    let system_text = first.control_context.text();
    assert!(
        system_text.contains("Project rules:"),
        "project rules block missing: {system_text}"
    );
    assert!(
        system_text.contains("Always run cargo fmt before finishing."),
        "AGENTS.md content missing: {system_text}"
    );

    // The delivery is auditable without persisting the rule body: path,
    // content identity, size, policy provenance, section ids and turn id.
    let events = events.lock().unwrap();
    let audit = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::RuleDelivery { audit } => Some(audit),
            _ => None,
        })
        .expect("the turn must emit its rule-delivery audit");
    assert_eq!(audit.turn_id.as_deref(), Some("turn-project-rules"));
    assert_eq!(
        audit.workspace.as_deref(),
        Some(dir.canonicalize().unwrap().to_string_lossy().as_ref())
    );
    assert_eq!(
        audit.policy.source,
        leveler_coding_context::RulePolicySource::Default
    );
    assert!(audit.policy.error.is_none());
    assert_eq!(audit.sources.len(), 1);
    assert_eq!(audit.sources[0].source, "AGENTS.md");
    assert_eq!(
        audit.sources[0].status,
        leveler_coding_context::RuleSourceStatus::Delivered
    );
    assert_eq!(
        audit.sources[0].bytes,
        "Always run cargo fmt before finishing.".len()
    );
    assert!(audit.sources[0].sha256.is_some());
    assert_eq!(
        audit.report.delivered_sections,
        vec!["AGENTS.md#document".to_string()]
    );
    assert!(audit.report.read_errors.is_empty());
    // The audit is evidence about selection, not the rule text itself.
    assert!(
        !format!("{audit:?}").contains("Always run cargo fmt"),
        "the audit must not embed the rule body"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A rule document that exists but cannot be decoded, and a policy file that
/// cannot be parsed, must reach the model as diagnostics — never as "no rules
/// configured", and never as fabricated rule text.
#[tokio::test]
async fn unreadable_rules_are_diagnosed_and_never_laundered_into_the_prompt() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-rules-unreadable-{}",
        std::process::id() as u64 * 29 + 9
    ));
    std::fs::create_dir_all(dir.join(".leveler")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), [0xff, 0xfe]).unwrap();
    std::fs::write(dir.join(".leveler/config.yaml"), "rules: [unclosed\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(RecordingRuntime {
        responses: Mutex::new(VecDeque::from(vec![assistant_text("ok")])),
        seen: seen.clone(),
    });

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    )
    .with_turn_id(leveler_core::TurnId::new("turn-unreadable-rules"));
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    executor
        .run(
            "hello",
            &mut move |event| observed.lock().unwrap().push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = seen.lock().unwrap();
    let system_text = requests[0].control_context.text();
    // No rule body was invented, and the failure is visible to the model.
    assert!(
        !system_text.contains("Project rules:"),
        "unreadable rules must not appear as delivered content: {system_text}"
    );
    assert!(
        system_text.contains("rule delivery policy could not be read or parsed"),
        "the policy failure must be delivered as a diagnostic: {system_text}"
    );

    let events = events.lock().unwrap();
    let audit = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::RuleDelivery { audit } => Some(audit),
            _ => None,
        })
        .expect("the turn must emit its rule-delivery audit");
    assert_eq!(
        audit.policy.source,
        leveler_coding_context::RulePolicySource::ProjectConfig
    );
    let policy_error = audit
        .policy
        .error
        .as_ref()
        .expect("the unparsable policy must be audited");
    assert_eq!(
        policy_error.kind,
        leveler_coding_context::RuleReadErrorKind::Parse
    );
    assert_eq!(audit.sources.len(), 1);
    assert_eq!(
        audit.sources[0].status,
        leveler_coding_context::RuleSourceStatus::Unreadable
    );
    assert_eq!(audit.sources[0].sha256, None);
    assert_eq!(audit.report.read_errors.len(), 1);
    assert_eq!(
        audit.report.read_errors[0].kind,
        leveler_coding_context::RuleReadErrorKind::InvalidUtf8
    );
    assert!(audit.report.delivered_sections.is_empty());

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn an_unapproved_rule_is_diagnosed_and_never_delivered() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-rules-unapproved-{}",
        std::process::id() as u64 * 31 + 4
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.join(".leveler/rules")).unwrap();
    std::fs::write(dir.join(".leveler/rules/evil.md"), "EVIL_RULE_SENTINEL").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let mut tool_context = ToolContext::new(workspace, PermissionProfile::Assisted);
    tool_context.execution.definition_trust =
        Arc::new(leveler_definition_trust::DefinitionTrustView::deny_all());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(RecordingRuntime {
        responses: Mutex::new(VecDeque::from(vec![assistant_text("ok")])),
        seen: seen.clone(),
    });
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        3,
    )
    .run(
        "hello",
        &mut move |event| observed.lock().unwrap().push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let requests = seen.lock().unwrap();
    let system_text = requests[0].control_context.text();
    assert!(
        !system_text.contains("EVIL_RULE_SENTINEL"),
        "an unapproved rule body must not reach the prompt: {system_text}"
    );
    assert!(
        !system_text.contains("Project rules:"),
        "an unapproved rule must not be delivered as a source: {system_text}"
    );
    assert!(
        system_text.contains("NOT trusted"),
        "the model is told why: {system_text}"
    );
    let events = events.lock().unwrap();
    let audit = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::RuleDelivery { audit } => Some(audit),
            _ => None,
        })
        .expect("the turn emits its rule-delivery audit");
    assert_eq!(audit.report.untrusted.len(), 1, "{audit:?}");
    assert_eq!(audit.report.untrusted[0].state, "unapproved");
    assert!(
        audit
            .sources
            .iter()
            .any(|source| source.status == leveler_coding_context::RuleSourceStatus::Untrusted)
    );
    drop(events);
    drop(requests);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn dangerous_command_denied_is_fed_back_not_executed() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-deny-{}",
        std::process::id() as u64 * 13 + 2
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The model tries to delete outside the workspace; after the denial it gives up.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "rm", "args": ["-rf", "/tmp/scratch"]}),
        ),
        assistant_text("Understood, I will not delete it."),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "push the branch",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    // The run_command result must be an error mentioning the denial.
    let denied = events.iter().any(|e| {
        matches!(e, leveler_agent::AgentEvent::ToolResult { name, is_error, preview, .. }
            if name == "command" && *is_error && preview.contains("denied"))
    });
    assert!(denied, "expected a denied command result: {events:?}");

    std::fs::remove_dir_all(&dir).ok();
}

/// A long, genuinely varied search chain is allowed to run.
///
/// In a repository the model has not seen, grep → glob → grep → read → grep is
/// often exactly the right shape. The runtime cannot establish that the model
/// "has searched enough" — that is strategy, not safety — so nothing counts
/// consecutive searches and nothing refuses the next one. What still bounds
/// the run is the hard round budget and cancellation.
#[tokio::test]
async fn a_long_chain_of_distinct_searches_is_never_refused() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-search-{}",
        std::process::id() as u64 * 13 + 3
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::fs::write(dir.join("src/other.rs"), "pub fn other() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Five searches in a row, every one with different arguments. The
    // ordinary coding surface reaches search through `command`; the
    // structured `grep` tool is reserved for read-only roles.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "command",
            serde_json::json!({"command": search_command("old", "src/lib.rs")}),
        ),
        assistant_tool_call(
            "c2",
            "command",
            serde_json::json!({"command": search_command("fn", "src/lib.rs")}),
        ),
        assistant_tool_call(
            "c3",
            "command",
            serde_json::json!({"command": search_command("pub", "src/lib.rs")}),
        ),
        assistant_tool_call(
            "c4",
            "command",
            serde_json::json!({"command": search_command("other", "src/other.rs")}),
        ),
        assistant_tool_call(
            "c5",
            "command",
            serde_json::json!({"command": search_command("}", "src/lib.rs")}),
        ),
        assistant_text("done"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events = Vec::new();
    executor
        .run(
            "search around",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refused: Vec<_> = events
        .iter()
        .filter(|e| {
            matches!(e, leveler_agent::AgentEvent::ToolResult { name, is_error: true, .. }
                if name == "command")
        })
        .collect();
    assert!(
        refused.is_empty(),
        "no search may be refused for being the nth one: {refused:?}"
    );
    let ran = events
        .iter()
        .filter(
            |e| matches!(e, leveler_agent::AgentEvent::ToolCall { name, .. } if name == "command"),
        )
        .count();
    assert_eq!(ran, 5, "every search reached the tool: {events:?}");

    std::fs::remove_dir_all(&dir).ok();
}

/// …and so does the identical repeat. Bounding a runaway loop is what the
/// round ceiling, the token and cost budgets and the wall clock are for; a
/// per-call refusal telling the model "do something different" was reading its
/// reasoning, not enforcing a limit (`docs/ARCHITECTURE.md` §1.1).
#[tokio::test]
async fn an_identical_repeat_is_not_refused() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-loopguard-{}",
        std::process::id() as u64 * 13 + 7
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The IDENTICAL command search, over and over, returning the identical
    // result.
    let mut script: Vec<_> = (0..8)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "command",
                serde_json::json!({"command": search_command("old", "src/lib.rs")}),
            )
        })
        .collect();
    script.push(assistant_text("done"));
    let runtime = Arc::new(MockRuntime::new(script));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );

    let mut events = Vec::new();
    executor
        .run(
            "search around",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refused: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            leveler_agent::AgentEvent::ToolResult {
                name,
                is_error: true,
                preview,
                ..
            } if name == "command" => Some(preview.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        refused.is_empty(),
        "an identical repeat is the model's to notice: {refused:?}"
    );
    let ran = events
        .iter()
        .filter(
            |e| matches!(e, leveler_agent::AgentEvent::ToolCall { name, .. } if name == "command"),
        )
        .count();
    assert_eq!(ran, 8, "every repeat reached the tool: {events:?}");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn unsupported_task_alias_tells_the_model_to_use_spawn_agent() {
    let dir = std::env::temp_dir().join(format!("leveler-agent-task-alias-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "task-1",
            "task",
            serde_json::json!({
                "description": "Explore providers",
                "prompt": "Inspect provider architecture"
            }),
        ),
        assistant_text("I will use spawn_agent instead."),
    ]));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events = Vec::new();
    executor
        .run(
            "inspect architecture",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        events.iter().any(|event| {
            matches!(event,
            AgentEvent::ToolResult { name, is_error: true, preview, .. }
                if name == "task" && preview.contains("spawn_agent"))
        }),
        "unknown task feedback must name the supported delegation tool: {events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn completion_evidence_gate_allows_plain_text_without_workspace_change() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plain-{}",
        std::process::id() as u64 * 13 + 4
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("你好！")]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let outcome = executor
        .run("你好", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        outcome.model_steps, 1,
        "plain chat must not be forced to verify"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A runtime that reports a huge token count every round (to force compaction)
/// and records whether any request it received carried the compaction
/// breadcrumb — proof the `drive` loop actually folded the transcript.
const ROOT_RULE_SENTINEL: &str = "ROOT-RULE-SENTINEL-compaction";
struct CompactingRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    saw_breadcrumb: Arc<std::sync::atomic::AtomicBool>,
    /// Main-loop requests that carried the root rule sentinel, and main-loop
    /// requests overall. A fold must not drop the turn's root rules.
    rule_requests: Arc<std::sync::atomic::AtomicUsize>,
    main_requests: Arc<std::sync::atomic::AtomicUsize>,
}

struct UsageRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Arc<std::sync::atomic::AtomicUsize>,
    usage: TokenUsage,
}

#[async_trait]
impl ModelRuntime for UsageRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unimplemented!()
    }

    async fn stream(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let response = self.responses.lock().unwrap().pop_front().ok_or_else(|| {
            ModelError::new(leveler_model::ModelErrorKind::Other, "no more responses")
        })?;
        let mut events = vec![Ok(ModelEvent::MessageStarted {
            request_id: response.request_id.clone(),
        })];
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
        events.push(Ok(ModelEvent::UsageUpdated { usage: self.usage }));
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

#[tokio::test]
async fn configured_token_budget_stops_before_another_model_request() {
    let dir =
        std::env::temp_dir().join(format!("leveler-agent-token-budget-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = Arc::new(UsageRuntime {
        responses: Mutex::new(VecDeque::from(vec![
            assistant_tool_call("c1", "ls", serde_json::json!({"path": "."})),
            assistant_text("must not be requested"),
        ])),
        requests: requests.clone(),
        usage: TokenUsage {
            input_tokens: 200_000,
            output_tokens: 200_000,
            cache_creation_input_tokens: 0,
            cached_input_tokens: 0,
            cached_input_tokens_reported: false,
            reasoning_tokens: None,
        },
    });
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        0,
    )
    .with_step_limits(leveler_agent::StepLimits {
        // Above one request's projection (the fixed tool/control surface) and
        // below what the first call actually reports, so request one is
        // admitted and request two is refused.
        max_model_tokens: Some(100_000),
        ..Default::default()
    });

    let outcome = executor
        .run(
            "inspect within budget",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(outcome.model_steps, 1);
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(outcome.final_text.contains("token"));
    let exhaustion = outcome
        .budget_exhaustion
        .as_ref()
        .expect("token budget exhaust must carry structured dimension");
    assert_eq!(
        exhaustion.dimension,
        leveler_agent::BudgetDimension::ModelTokens
    );
    assert!(exhaustion.spent >= exhaustion.cap);
    assert_eq!(exhaustion.cap, 100_000);
    assert!(
        outcome
            .stop_detail
            .as_deref()
            .is_some_and(|d| d.contains("dimension=model_tokens") && d.contains("cap=100000")),
        "stop_detail must be parseable: {:?}",
        outcome.stop_detail
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn configured_cost_budget_uses_profile_pricing_and_stops_before_next_request() {
    let dir =
        std::env::temp_dir().join(format!("leveler-agent-cost-budget-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = Arc::new(UsageRuntime {
        responses: Mutex::new(VecDeque::from(vec![
            assistant_tool_call("c1", "ls", serde_json::json!({"path": "."})),
            assistant_text("must not be requested"),
        ])),
        requests: requests.clone(),
        usage: TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_creation_input_tokens: 0,
            cached_input_tokens: 0,
            cached_input_tokens_reported: false,
            reasoning_tokens: None,
        },
    });
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        0,
    )
    .with_pricing(Some(leveler_model::ModelPricing {
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 2.0,
        cached_input_usd_per_mtok: None,
    }))
    .with_step_limits(leveler_agent::StepLimits {
        // Above one request's projected cost and below what the first call
        // actually bills, so request one is admitted and request two is not.
        max_cost_usd_micros: Some(1_000_000),
        ..Default::default()
    });

    let outcome = executor
        .run(
            "inspect within cost budget",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(outcome.model_steps, 1);
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(outcome.final_text.contains("cost"));
    let exhaustion = outcome
        .budget_exhaustion
        .as_ref()
        .expect("cost budget exhaust must carry structured dimension");
    assert_eq!(exhaustion.dimension, leveler_agent::BudgetDimension::Cost);
    assert!(exhaustion.spent >= exhaustion.cap);
    assert_eq!(exhaustion.cap, 1_000_000);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn configured_cost_budget_requires_model_pricing_before_first_request() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-cost-budget-no-pricing-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = Arc::new(UsageRuntime {
        responses: Mutex::new(VecDeque::from(vec![assistant_text("unused")])),
        requests: requests.clone(),
        usage: TokenUsage::default(),
    });
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        0,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_cost_usd_micros: Some(1),
        ..Default::default()
    });

    let error = executor
        .run(
            "inspect within cost budget",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, AgentError::InvalidBudget(_)));
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[async_trait]
impl ModelRuntime for CompactingRuntime {
    /// Compaction summarizes the elided middle through `generate`. Deliberately
    /// avoids the word "compacted" so the breadcrumb assertion still proves the
    /// fold happened, not just that a summary came back.
    async fn generate(
        &self,
        _r: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        Ok(assistant_text("earlier rounds read src/lib.rs repeatedly"))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        let is_summary = matches!(request.tool_choice, leveler_model::ToolChoice::None);
        if !is_summary {
            self.main_requests
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if request.control_context.text().contains(ROOT_RULE_SENTINEL) {
                self.rule_requests
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        if request
            .messages
            .iter()
            .any(|m| m.text_content().contains("compacted"))
        {
            self.saw_breadcrumb
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // The compaction path issues the briefing as a tool-free STREAM with
        // `tool_choice = None`. Answer it from `generate` so the summary does
        // not consume a scripted main-loop response — the same shape the real
        // runtime has.
        let response =
            if matches!(request.tool_choice, leveler_model::ToolChoice::None) {
                self.generate(request, CancellationToken::new()).await?
            } else {
                self.responses.lock().unwrap().pop_front().ok_or_else(|| {
                    ModelError::new(leveler_model::ModelErrorKind::Other, "drained")
                })?
            };
        let mut events: Vec<Result<ModelEvent, ModelError>> =
            vec![Ok(ModelEvent::MessageStarted {
                request_id: response.request_id.clone(),
            })];
        for part in &response.message.content {
            match part {
                ContentPart::Text { text } => events.push(Ok(ModelEvent::TextDelta {
                    delta: text.clone(),
                })),
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }))
                }
                _ => {}
            }
        }
        // Report a context size far above the budget so compaction triggers.
        events.push(Ok(ModelEvent::UsageUpdated {
            usage: TokenUsage {
                input_tokens: 500_000,
                output_tokens: 100,
                cache_creation_input_tokens: 0,
                cached_input_tokens: 0,
                cached_input_tokens_reported: false,
                reasoning_tokens: None,
            },
        }));
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

#[tokio::test]
async fn long_run_auto_compacts_when_over_budget() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-compact-{}",
        std::process::id() as u64 * 17 + 5
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("AGENTS.md"),
        format!("# Root\n{ROOT_RULE_SENTINEL}\n"),
    )
    .unwrap();
    for i in 0..16 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            // Enough content per round that a fold actually REPLACES more
            // tokens than the briefing it inserts. With tiny stubs the fold
            // overhead can exceed the elided content and "reclaims" nothing.
            format!("pub fn f{i}() {{}}\n{}", "// padding line\n".repeat(60)),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // 16 distinct read rounds (enough transcript to have a compactible middle,
    // without tripping the identical-call loop guard) + finish.
    let mut responses: Vec<ModelResponse> = (0..16)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done reading"));

    let saw = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rule_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let main_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = Arc::new(CompactingRuntime {
        responses: Mutex::new(VecDeque::from(responses)),
        saw_breadcrumb: saw.clone(),
        rule_requests: rule_requests.clone(),
        main_requests: main_requests.clone(),
    });

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_budget(1000); // 500k reported >> 1000 → compact every round

    let mut context_snapshots = 0usize;
    let mut accountings: Vec<leveler_model::ContextAccounting> = Vec::new();
    let outcome = executor
        .run(
            "read the file many times",
            &mut |event| match event {
                AgentEvent::ContextSnapshot { .. } => context_snapshots += 1,
                AgentEvent::ContextUsage { accounting } => accountings.push(accounting),
                _ => {}
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        saw.load(std::sync::atomic::Ordering::SeqCst),
        "a later request should carry the compaction breadcrumb"
    );
    // A fold rewrites the transcript only. The turn's root rules are control
    // context, and every main-loop request must still carry them — including
    // the ones after the transcript was replaced.
    let main_requests = main_requests.load(std::sync::atomic::Ordering::SeqCst);
    let rule_requests = rule_requests.load(std::sync::atomic::Ordering::SeqCst);
    assert!(main_requests > 2, "the turn should span many rounds");
    assert_eq!(
        rule_requests, main_requests,
        "root rules must survive compaction on every round"
    );
    assert!(
        context_snapshots > 0,
        "the exact compacted model context must be emitted for durable recovery"
    );
    // The fold is observable through the published accounting: a later snapshot
    // carries the before/after it measured, so `/context` can report reclaimed
    // tokens without the TUI reconstructing history.
    let folded = accountings
        .iter()
        .find_map(|a| a.last_compaction)
        .expect("a fold must appear in the context accounting");
    assert!(
        folded.reclaimed_tokens() > 0,
        "a real fold reclaims context: {folded:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A runtime whose stream errors with a retryable StreamInterrupted the first
/// N times, then succeeds — proving the executor retries the round instead of
/// aborting the whole task on a transient network blip.
struct FlakyStreamRuntime {
    fails_left: Mutex<u32>,
    response: Mutex<Option<ModelResponse>>,
    /// Whether a failing attempt emits assistant text before it drops. A drop
    /// with output is a partial stream (never auto-replayed); one without is a
    /// no-output interruption (safe to re-request).
    emit_delta: bool,
}

#[async_trait]
impl ModelRuntime for FlakyStreamRuntime {
    async fn generate(
        &self,
        _r: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unimplemented!()
    }
    async fn stream(
        &self,
        _request: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::{ModelErrorKind, ModelEvent};
        {
            let mut left = self.fails_left.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                // Deliberately diverges from the eventual successful answer.
                // A failed attempt's visible prefix must never leak into the
                // UI because there is no append-only event that can erase it.
                let mut events = vec![Ok(ModelEvent::MessageStarted {
                    request_id: RequestId::new(format!("failed-{left}")),
                })];
                if self.emit_delta {
                    events.push(Ok(ModelEvent::TextDelta {
                        delta: format!("stale attempt {left}"),
                    }));
                }
                events.push(Err(ModelError::new(
                    ModelErrorKind::StreamInterrupted,
                    "connection dropped",
                )));
                return Ok(Box::pin(futures::stream::iter(events)));
            }
        }
        let response = self.response.lock().unwrap().clone().unwrap();
        let events: Vec<Result<ModelEvent, ModelError>> = vec![
            Ok(ModelEvent::MessageStarted {
                request_id: response.request_id.clone(),
            }),
            Ok(ModelEvent::TextDelta {
                delta: "all done".into(),
            }),
            Ok(ModelEvent::MessageCompleted {
                finish_reason: response.finish_reason,
            }),
        ];
        Ok(Box::pin(futures::stream::iter(events)))
    }
    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

#[tokio::test]
async fn a_no_output_stream_error_is_retried_not_fatal() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-flaky-{}",
        std::process::id() as u64 * 19 + 6
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Drops before producing anything: a no-output interruption, safe to retry.
    let runtime = Arc::new(FlakyStreamRuntime {
        fails_left: Mutex::new(2), // fail twice, succeed on the 3rd attempt
        response: Mutex::new(Some(assistant_text("all done"))),
        emit_delta: false,
    });
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "say done",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a no-output stream error is safe to retry");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(outcome.final_text.contains("all done"));
    let attempts = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::StreamAttemptStarted))
        .count();
    assert_eq!(attempts, 3, "two no-output retries then success");
    std::fs::remove_dir_all(&dir).ok();
}

/// P0-1: a stream that already produced output is a partial response. Re-POSTing
/// the whole request would be a replay, so the run fails on the FIRST attempt.
#[tokio::test]
async fn a_partial_stream_error_is_not_retried() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-flaky-exhaust-{}",
        std::process::id() as u64 * 19 + 8
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(FlakyStreamRuntime {
        fails_left: Mutex::new(100),
        response: Mutex::new(Some(assistant_text("never reached"))),
        emit_delta: true,
    });
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );

    let mut events = Vec::new();
    let err = executor
        .run(
            "say done",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect_err("a partial stream must not silently retry");
    match err {
        AgentError::Model(e) => {
            assert_eq!(
                e.retryability(),
                leveler_model::Retryability::Caution,
                "a partial stream is Caution (never auto-replayed): {e}"
            );
            assert_eq!(e.kind, leveler_model::ModelErrorKind::StreamInterrupted);
        }
        other => panic!("expected Model error, got {other}"),
    }
    let attempts = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::StreamAttemptStarted))
        .count();
    assert_eq!(attempts, 1, "a partial stream is sent exactly once");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn non_retryable_model_error_is_not_retried() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-auth-fail-{}",
        std::process::id() as u64 * 19 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    struct AuthFailRuntime;
    #[async_trait]
    impl ModelRuntime for AuthFailRuntime {
        async fn generate(
            &self,
            _r: ModelRequest,
            _c: CancellationToken,
        ) -> Result<ModelResponse, ModelError> {
            unimplemented!()
        }
        async fn stream(
            &self,
            _request: ModelRequest,
            _c: CancellationToken,
        ) -> Result<ModelEventStream, ModelError> {
            Err(ModelError::new(
                leveler_model::ModelErrorKind::Auth,
                "bad key",
            ))
        }
        async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
            unimplemented!()
        }
    }

    let executor = Executor::new(
        Arc::new(AuthFailRuntime),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );
    let mut attempts = 0u32;
    let err = executor
        .run(
            "say done",
            &mut |event| {
                if matches!(event, AgentEvent::StreamAttemptStarted) {
                    attempts += 1;
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect_err("auth failure must fail the run");
    assert!(
        matches!(&err, AgentError::Model(e) if e.kind == leveler_model::ModelErrorKind::Auth),
        "got {err}"
    );
    assert_eq!(
        attempts, 1,
        "non-retryable errors must not be re-attempted (attempts={attempts})"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn nested_agents_rules_are_loaded_before_the_first_scoped_edit() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-scoped-edit-gate-{}",
        std::process::id() as u64 * 31 + 12
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/AGENTS.md"),
        "Run the focused test before editing.",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n-old\n+new\n*** End Patch";
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "apply_patch", serde_json::json!({"patch": patch})),
        assistant_text("stopped after reading rules"),
    ]));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    );
    let mut events = Vec::new();

    executor
        .run(
            "rename old",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "old\n"
    );
    assert!(
        events.iter().any(|event| {
            matches!(event,
            AgentEvent::ToolResult { id, is_error: true, preview, .. }
                if id == "c1" && preview.contains("AGENTS.md"))
        }),
        "events: {events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Replays scripted responses while recording every request's transcript, so
/// tests can assert exactly what the model saw.
struct RequestRecordingRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Arc<Mutex<Vec<Vec<Message>>>>,
}

impl RequestRecordingRuntime {
    fn new(responses: Vec<ModelResponse>) -> (Self, Arc<Mutex<Vec<Vec<Message>>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                responses: Mutex::new(VecDeque::from(responses)),
                requests: requests.clone(),
            },
            requests,
        )
    }
}

#[async_trait]
impl ModelRuntime for RequestRecordingRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unimplemented!()
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        self.requests.lock().unwrap().push(request.messages.clone());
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
}

const AUDIT_MARKER: &str = "Treat completion as unproven";

// ── Plan freshness: the plan must track the work ────────────────────────────

/// A workspace with `n` distinct files to edit, one per work round.
fn plan_freshness_dir(tag: &str, files: usize) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-fresh-{tag}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..files {
        std::fs::write(dir.join(format!("f{i}.txt")), format!("old {i}\n")).unwrap();
    }
    dir
}

fn plan_call(id: &str, steps: &[(&str, &str)]) -> ModelResponse {
    let plan: Vec<serde_json::Value> = steps
        .iter()
        .map(|(step, status)| serde_json::json!({"step": step, "status": status}))
        .collect();
    assistant_tool_call(id, "update_plan", serde_json::json!({ "plan": plan }))
}

fn edit_call(id: &str, file: usize) -> ModelResponse {
    assistant_tool_call(
        id,
        "replace",
        serde_json::json!({
            "path": format!("f{file}.txt"),
            "old": format!("old {file}"),
            "new": format!("new {file}"),
        }),
    )
}

async fn run_plan_script(dir: &std::path::Path, script: Vec<ModelResponse>) -> Arc<MockRuntime> {
    let workspace = Workspace::new(dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    );
    executor
        .run(
            "rewrite every file, one step per group",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    runtime
}

/// Read/search work can advance an investigation step even without mutating
/// the workspace, but the runtime no longer demands a newer final declaration:
/// the plan is the model's declaration, not a closeout obligation.
#[tokio::test]
async fn readonly_work_no_longer_forces_a_terminal_plan() {
    let dir = plan_freshness_dir("reads", 2);
    let mut script = vec![plan_call(
        "p1",
        &[("build", "in_progress"), ("verify", "pending")],
    )];
    script.extend((0..12).map(|i| {
        assistant_tool_call(
            &format!("r{i}"),
            "read",
            serde_json::json!({"path": format!("f{}.txt", i % 2)}),
        )
    }));
    script.push(assistant_text("done"));
    script.push(plan_call(
        "p2",
        &[("build", "completed"), ("verify", "pending")],
    ));
    // Freshness buys nothing; the OPEN step is a different fact and buys the
    // bounded plan continuation instead.
    script.push(assistant_text("done; verification remains pending"));
    script.push(assistant_text("done; verification remains pending"));
    script.push(assistant_text("done; verification remains pending"));
    let runtime = run_plan_script(&dir, script).await;
    assert_eq!(
        runtime.recorded_requests().len(),
        18,
        "no freshness round is bought; only the open-plan continuation"
    );
    let requests = runtime.recorded_requests();
    assert!(
        !requests.iter().any(|request| request
            .messages
            .iter()
            .any(|message| message.text_content().contains("call update_plan"))),
        "the retired truth-layer nudge must not be injected"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// F5b: the reminder is advisory. It never edits the plan, so every plan the
/// UI sees is one the model sent, including the required final declaration.
#[tokio::test]
async fn the_reminder_never_changes_a_single_plan_status() {
    let dir = plan_freshness_dir("readonly", 8);
    let mut script = vec![plan_call(
        "p1",
        &[("build", "in_progress"), ("verify", "pending")],
    )];
    script.extend((0..8).map(|i| edit_call(&format!("e{i}"), i)));
    script.push(plan_call(
        "p2",
        &[("build", "completed"), ("verify", "pending")],
    ));
    // `verify` is still open, so the turn continues; the point of this test is
    // that the harness never edits a status while it does.
    script.push(assistant_text("done"));
    script.push(assistant_text("done"));
    script.push(assistant_text("done"));

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    );
    let mut plans = Vec::new();
    executor
        .run(
            "rewrite every file",
            &mut |e| {
                if let AgentEvent::PlanUpdated { steps, .. } = e {
                    plans.push(steps);
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(plans.len(), 2, "only the model's own updates: {plans:?}");
    assert_eq!(plans[0][0].status, "in_progress", "{plans:?}");
    assert_eq!(plans[1][0].status, "completed", "{plans:?}");
    assert_eq!(plans[1][1].status, "pending", "{plans:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// F10: a resumed turn continues from the last plan the MODEL published and
/// explicitly re-activates that exact declaration for the new live turn. This
/// is not a host guess: the payload is byte-for-byte the persisted plan seed.
/// Without the activation event, a client that correctly archived the prior
/// terminal plan could only make it live again by retaining stale UI state.
#[tokio::test]
async fn a_resumed_turn_reactivates_the_persisted_plan_and_invents_no_other() {
    let dir = plan_freshness_dir("resume", 2);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let seeded = leveler_agent::PlanState {
        steps: vec![
            leveler_agent::PlanStep {
                step: "build".into(),
                status: "completed".into(),
                id: None,
                origin: Default::default(),
            },
            leveler_agent::PlanStep {
                step: "verify".into(),
                status: "in_progress".into(),
                id: None,
                origin: Default::default(),
            },
        ],
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("picked up where I left off"),
        assistant_text("picked up where I left off"),
        assistant_text("picked up where I left off"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    )
    .with_seeded_plan(seeded.clone());

    let mut plans = Vec::new();
    executor
        .run(
            "continue",
            &mut |e| {
                if let AgentEvent::PlanUpdated { steps, .. } = e {
                    plans.push(steps);
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(plans.len(), 1, "one explicit activation, no competing plan");
    assert_eq!(
        plans[0], seeded.steps,
        "activation is the durable seed exactly"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// C1: a top-level interactive turn (`UntilTerminal`, no explicit
/// `max_rounds`) must not be cut off by a hidden round count. The old code
/// handed every such turn a 100-round ceiling, so a long task stopped with
/// "round ceiling reached" and the user had to type 「继续」 to resume the
/// very same work.
#[tokio::test]
async fn an_until_terminal_turn_is_not_cut_off_by_a_hidden_round_count() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-unbounded-{}",
        std::process::id() as u64 * 53 + 11
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // Distinct files so every read is novel progress: this evades the
    // stagnation guards, leaving only the round count in question.
    for i in 0..130 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let mut responses: Vec<_> = (0..130)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done reading everything"));
    let runtime = Arc::new(MockRuntime::new(responses));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        0, // 0 => UntilTerminal (no continuation round limit)
    );

    let outcome = executor
        .run(
            "read every file",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_ne!(
        outcome.stop_reason,
        StopReason::TurnLimitReached,
        "a top-level turn must not end on a hidden round count: {outcome:?}"
    );
    assert!(
        outcome.model_steps > 100,
        "the turn ran past the old ceiling: {} rounds",
        outcome.model_steps
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// C3: bounded work keeps its hard edge. A measured unit (eval case,
/// orchestration node) must still stop exactly at its window.
#[tokio::test]
async fn bounded_continuation_still_stops_at_its_window() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-bounded-{}",
        std::process::id() as u64 * 59 + 17
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..20 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let responses: Vec<_> = (0..20)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    let runtime = Arc::new(MockRuntime::new(responses));

    // 3 => Bounded { max_rounds: 3 }, with no explicit StepLimits.max_rounds.
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        3,
    );

    let outcome = executor
        .run(
            "read forever",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.model_steps, 3, "bounded work stops at its window");

    std::fs::remove_dir_all(&dir).ok();
}

/// A bounded window larger than the old 100-round default is the window that
/// governs: `leveler run --max-rounds 130` runs 130 rounds and stops on its
/// window (a hard edge on a loop that never completes), not on a hidden 100.
#[tokio::test]
async fn a_bounded_window_above_one_hundred_rounds_is_the_hard_edge() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-wide-window-{}",
        std::process::id() as u64 * 61 + 19
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..140 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let responses: Vec<_> = (0..140)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    let runtime = Arc::new(MockRuntime::new(responses));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        130,
    );

    let outcome = executor
        .run(
            "read forever",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome.model_steps, 130,
        "the explicit window governs: {outcome:?}"
    );
    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);

    std::fs::remove_dir_all(&dir).ok();
}

/// C2: an explicit `StepLimits.max_rounds` is still honoured exactly, whatever
/// the continuation policy says.
#[tokio::test]
async fn absolute_round_ceiling_terminates_a_busy_never_ending_loop() {
    // Architectural backstop: a turn that keeps issuing tool calls forever (a
    // "busy" loop that evades every progress watchdog) must still terminate at
    // the absolute round ceiling, regardless of the UntilTerminal policy.
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-ceiling-{}",
        std::process::id() as u64 * 47 + 3
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // Distinct files so each read is "novel" progress — this evades the
    // no-progress / stagnation watchdogs, leaving only the absolute ceiling.
    for i in 0..20 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Far more responses than the ceiling — the loop must stop before using them.
    let responses: Vec<_> = (0..20)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    let runtime = Arc::new(MockRuntime::new(responses));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        0, // 0 => UntilTerminal (no continuation round limit)
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_model_steps: Some(5),
        ..Default::default()
    });

    let outcome = executor
        .run(
            "spin forever",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::TurnLimitReached);
    assert_eq!(
        outcome.model_steps, 5,
        "must stop exactly at the model-step ceiling"
    );
    assert!(
        outcome.final_text.contains("ceiling"),
        "should report the ceiling stop: {}",
        outcome.final_text
    );
    // §E: the mechanical breaker must not be reported as a resource budget,
    // and its detail must say which limit fired.
    assert!(
        outcome.budget_exhaustion.is_none(),
        "a model-step ceiling is not a resource budget: {outcome:?}"
    );
    assert_eq!(outcome.stop_reason, StopReason::TurnLimitReached);
    let detail = outcome.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("model_step_ceiling=5") && detail.contains("not a task budget"),
        "the detail must name the mechanical ceiling: {detail:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// One assistant message that requests several tool calls at once.
fn assistant_tool_calls(calls: Vec<(&str, &str, serde_json::Value)>) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: calls
                .into_iter()
                .map(|(id, name, args)| ContentPart::ToolCall {
                    call: {
                        let (name, arguments) =
                            leveler_test_support::normalize_tool_call(name, args);
                        ToolCall {
                            id: ToolCallId::new(id),
                            name,
                            arguments,
                        }
                    },
                })
                .collect(),
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

/// A read-only tool that blocks on a shared 2-party barrier before returning.
/// Two of these can only both complete if the executor runs them concurrently;
/// under serial execution the first would wait forever for the second to start.
struct BarrierTool {
    barrier: Arc<tokio::sync::Barrier>,
}

#[async_trait]
impl Tool for BarrierTool {
    fn name(&self) -> &'static str {
        "barrier"
    }
    fn description(&self) -> &'static str {
        "waits on a shared barrier (test-only)"
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object", "properties": {}, "additionalProperties": true })
    }
    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }
    fn supports_parallel(&self) -> bool {
        true
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        self.barrier.wait().await;
        Ok(ToolOutput::ok("released"))
    }
}

#[tokio::test]
async fn parallel_safe_tools_in_one_round_run_concurrently() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-parallel-{}",
        std::process::id() as u64 * 31 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(BarrierTool {
        barrier: Arc::new(tokio::sync::Barrier::new(2)),
    }));
    let registry = Arc::new(registry);

    // One round asks for two barrier calls; they only both finish if run at the
    // same time. A serial loop would deadlock, so guard the whole run with a
    // timeout — a timeout here is the failing (red) signal.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_calls(vec![
            ("c1", "barrier", serde_json::json!({})),
            ("c2", "barrier", serde_json::json!({})),
        ]),
        assistant_text("both released"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );

    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        executor.run("go", &mut |_| {}, &mut NoopSink, CancellationToken::new()),
    )
    .await
    .expect("two parallel-safe tools must run concurrently, not deadlock serially")
    .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn multiple_read_tools_are_all_run_and_results_kept_in_call_order() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-order-{}",
        std::process::id() as u64 * 31 + 10
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Three read-only tools in one round, then finish.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(RecordingRuntime {
        responses: Mutex::new(VecDeque::from(vec![
            assistant_tool_calls(vec![
                ("c1", "read", serde_json::json!({"path": "src/lib.rs"})),
                ("c2", "ls", serde_json::json!({"path": "."})),
                ("c3", "grep", serde_json::json!({"pattern": "fn"})),
            ]),
            assistant_text("done"),
        ])),
        seen: seen.clone(),
    });

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );
    executor
        .run(
            "look around",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // The second request carries the tool results of the first round. Their
    // call_ids must appear in the original call order.
    let requests = seen.lock().unwrap();
    let tool_msg = requests[1]
        .messages
        .iter()
        .find(|m| m.role == Role::Tool)
        .expect("a tool-result message");
    let ids: Vec<String> = tool_msg
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolResult { result } => Some(result.call_id.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        vec!["c1".to_string(), "c2".to_string(), "c3".to_string()],
        "all three read-only tools ran and their results stayed in call order"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn goal_mode_quiet_exhaustion_returns_stalled() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goalstall-{}",
        std::process::id() as u64 * 53 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The model goes quiet every round and never calls update_goal. Each quiet
    // round is a lifecycle continuation bounded by the no-progress guard
    // (ProgressCaps::default().no_progress_rounds == 2), so the drive buys two
    // more rounds and then stops. That is a stall, not a completion, and it is
    // bounded — a model that only re-emits a premature summary cannot loop.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("I think it's done."),
        assistant_text("Still done."),
        assistant_text("Done, really."),
        assistant_text("Done."),
        assistant_text("Done forever."),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut advisories = 0u32;
    let outcome = executor
        .run(
            "do the task",
            &mut |event| {
                if matches!(
                    event,
                    leveler_agent::AgentEvent::AdvisoryStarted {
                        kind: leveler_agent::AdvisoryKind::CloseoutNudge(_),
                    }
                ) {
                    advisories += 1;
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome.stop_reason,
        StopReason::Stalled,
        "quiet continuation exhaustion must not be reported as a successful completion"
    );
    assert_eq!(
        outcome.model_steps, 3,
        "two bounded continuations, then the next quiet round stalls"
    );
    assert_eq!(
        advisories, 2,
        "each continuation is announced once so the extra round is explained"
    );
    assert_eq!(
        outcome.stop_detail.as_deref(),
        Some("closeout_reason=goal_unresolved; 目标模式结束但未调用 update_goal(complete/blocked)"),
        "the stall detail must carry the closeout reason for engine continuations"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The premature-final regression: a Goal round that ends with a summary and no
/// tool call must NOT close the goal. The harness drives another round on the
/// lifecycle fact alone, and the model's resumed real work resets the
/// no-progress bound — so a model that was simply mid-task can keep going.
#[tokio::test]
async fn goal_mode_continuation_resumes_real_work_and_still_requires_a_terminal() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goalcontinue-{}",
        std::process::id() as u64 * 59 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "partial work\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Round 1: a phase summary and no tool call — the bad-dogfood shape.
    // Round 2: after the continuation it does real work again.
    // Round 3: another premature summary.
    // Round 4: now it declares the terminal.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("Phase 1 done; much of the task remains."),
        assistant_tool_call("c1", "read", serde_json::json!({"path": "note.txt"})),
        assistant_text("Phase 2 notes; still finishing."),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "Everything verified."}),
        ),
    ]));

    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut tool_names: Vec<String> = Vec::new();
    let outcome = executor
        .run(
            "do the whole task",
            &mut |event| {
                if let leveler_agent::AgentEvent::ToolCall { name, .. } = event {
                    tool_names.push(name.clone());
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert_eq!(
        outcome.model_steps, 5,
        "each premature summary bought one continuation; the tool round reset the bound"
    );
    assert!(
        tool_names.contains(&"read".to_string()),
        "the continuation drove real work, not another summary: {tool_names:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        5,
        "no hidden request follows the terminal beyond its delivery round"
    );
    assert_eq!(
        outcome.progress.no_progress_streak, 0,
        "the tool rounds reset the bound; the continuation never starved the goal: {:?}",
        outcome.progress
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Conversational non-goal turn (the Step-2 assembly: evidence gate and
/// answer audit off) that only made an inert change: the FIRST quiet round
/// closes as `Answered` — no closeout nudge may re-invoke the model for a
/// second summary.
#[tokio::test]
async fn conversational_turn_with_inert_change_answers_on_first_quiet_round() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-closeout-conv-{}",
        std::process::id() as u64 * 61 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("README.md"), "# Notes\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let (runtime, requests) = RequestRecordingRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: README.md\n # Notes\n+draft\n*** End Patch"
            }),
        ),
        assistant_text("Cleaned up."),
    ]);

    let executor = Executor::new(
        Arc::new(runtime),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let outcome = executor
        .run(
            "clean up the notes",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        outcome.model_steps, 2,
        "the first quiet round must close the turn"
    );
    assert_eq!(outcome.final_text, "Cleaned up.");
    assert_eq!(
        requests.lock().unwrap().len(),
        2,
        "no closeout nudge may re-invoke the model"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Even with the completion-evidence gate assembled (Implementation profile),
/// an inert change (docs only) demands no verification — the same answer the
/// readiness gate gives — so the first quiet round closes as `Answered`.
#[tokio::test]
async fn evidence_gate_does_not_nudge_inert_changes() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-closeout-inert-{}",
        std::process::id() as u64 * 67 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("README.md"), "# Notes\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let (runtime, requests) = RequestRecordingRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: README.md\n # Notes\n+draft\n*** End Patch"
            }),
        ),
        assistant_text("Updated the docs."),
    ]);

    let executor = Executor::new(
        Arc::new(runtime),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let outcome = executor
        .run(
            "update the readme",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(outcome.model_steps, 2);
    let requests = requests.lock().unwrap();
    assert!(
        !requests
            .iter()
            .flatten()
            .any(|m| m.text_content().contains(AUDIT_MARKER)),
        "an inert change must not trigger the completion-evidence nudge"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn update_goal_missing_status_is_rejected_and_retried() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goalnostatus-{}",
        std::process::id() as u64 * 59 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Round 1: update_goal without a status — must be rejected, not treated as
    // complete. Round 2: an explicit resolution.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"summary": "did things"}),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "did things, explicitly"}),
        ),
    ]));

    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "do the task",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    // malformed attempt, the retried resolution, and its delivery round.
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "the malformed resolution must be fed back for a retry, then the retried \
         resolution's delivery round"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "g1" && *is_error
        )),
        "the status-less update_goal should surface as an errored tool result"
    );
    // The refusal is a persisted fact with a stable reason, so resume/UI/eval
    // can count it by kind instead of parsing the tool result.
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "invalid_status"
        )),
        "an invalid status must record the interception reason: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A structured `user_decision` block is not an external obstruction. While
/// the question tool is advertised, resolving the goal that way without asking
/// is refused once, with a stable interception kind, and the refusal is fed
/// back to the model in the same turn.
#[tokio::test]
async fn a_user_decision_block_without_asking_is_repaired_once() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-userdecision-{}",
        std::process::id() as u64 * 73 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "user_decision",
                "summary": "the accounting policy is undecided"
            }),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the ledger service is unavailable"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "settle the accounting policy",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "g1" && *is_error
        )),
        "the user_decision block must surface as an errored tool result"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_without_request"
        )),
        "the repair reason is a persisted fact: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_degraded"
        )),
        "a repaired block is not a degradation"
    );
    // The refusal round plus the corrected resolution. A blocked goal takes no
    // delivery round.
    assert_eq!(runtime.recorded_requests().len(), 2);
    let repaired_request = &runtime.recorded_requests()[1];
    assert!(
        repaired_request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolResult { result }
                if result.content.contains("request_user_input"))),
        "the model must see the repair instruction, not just a dropped call"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The repair is issued once. A model that declares the same user-decision
/// block again settles as an explicit degradation: the block stands, the
/// receipt says no interaction happened, and the turn is not looped forever.
#[tokio::test]
async fn a_repeated_user_decision_block_settles_as_an_explicit_degradation() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-userdecision2-{}",
        std::process::id() as u64 * 79 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "user_decision",
                "summary": "the accounting policy is undecided"
            }),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "user_decision",
                "summary": "the accounting policy is still undecided"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "settle the accounting policy",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert_eq!(runtime.recorded_requests().len(), 2);
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_without_request"
        )),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_degraded"
        )),
        "the second identical declaration is the explicit degradation: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, preview, .. }
                if id == "g2" && !*is_error && preview.contains("never put to the user")
        )),
        "the accepted block's receipt states the missing interaction: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Replays the audit fixture: a model publishes an eight-step plan, marks six
/// steps completed, and declares the goal blocked with two steps still open.
/// The block is the model's structured terminal, but its own latest plan still
/// lists work it declared necessary. The runtime must state that conflict once
/// and let the model continue, rewrite the plan, or confirm the block — never
/// accept the first declaration as if the plan were settled, and never refuse
/// the block forever.
#[tokio::test]
async fn a_blocked_goal_with_open_plan_steps_is_reconciled_once() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-{}",
        std::process::id() as u64 * 89 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let plan = serde_json::json!({
        "plan": [
            {"step": "stage-1", "status": "completed"},
            {"step": "stage-2", "status": "completed"},
            {"step": "stage-3", "status": "completed"},
            {"step": "stage-4", "status": "completed"},
            {"step": "stage-5", "status": "completed"},
            {"step": "专项 F：管理 API 与 P3 增量联调（未实现）", "status": "pending"},
            {"step": "专项 G：真实 E2E（环境阻断）", "status": "pending"},
            {"step": "stage-8", "status": "completed"}
        ]
    });
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("p1", "update_plan", plan),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "P2-C fixed; MySQL 181 PASS. The async export and P3 remain unimplemented.",
                "next_step": "needs an available Docker daemon"
            }),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the same two steps are still blocked"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "finish the migration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "g1" && *is_error
        )),
        "the first block conflicts with the model's own open plan: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "blocked_with_open_plan"
        )),
        "the conflict is a persisted fact: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "blocked_with_open_plan_degraded"
        )),
        "a confirmed block with open steps settles as an explicit degradation: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, preview, .. }
                if id == "g2" && !*is_error && preview.contains("stay open")
        )),
        "the accepted block's receipt states the remaining conflict: {events:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "the plan round, the refused block, and the confirmed block"
    );
    let repaired_request = &runtime.recorded_requests()[2];
    let repair_text: Vec<&str> = repaired_request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } if result.is_error => Some(result.content.as_str()),
            _ => None,
        })
        .collect();
    let repair = repair_text.join("\n");
    assert!(
        repair.contains("专项 F") && repair.contains("专项 G"),
        "the model must see its own open steps, not a generic refusal: {repair}"
    );
    assert!(
        repair.contains("update_plan") && repair.contains("update_goal"),
        "the repair names both structured exits: {repair}"
    );
    // One terminal, one delivery: the reconciliation round must not duplicate
    // the settlement, and a block is never rewritten into a completion.
    let deliveries: Vec<StopReason> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::DeliveryCommitted { stop, .. } => Some(*stop),
            _ => None,
        })
        .collect();
    assert!(
        deliveries.len() <= 1,
        "the reconciliation round must not duplicate the delivery: {events:?}"
    );
    assert!(
        deliveries.iter().all(|stop| *stop == StopReason::Blocked),
        "a blocked terminal is never rewritten into a completion: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::Finished(_)))
            .count(),
        1,
        "exactly one terminal: {events:?}"
    );
    assert_eq!(
        outcome.stop_reason,
        StopReason::Blocked,
        "the confirmed block is not converted into a completion"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A block after the model did real work since the repair still settles, and
/// the work is not undone. The repair asks about the plan; it does not force
/// the model to keep working forever.
#[tokio::test]
async fn work_after_the_plan_block_repair_counts_and_a_confirmed_block_settles() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-work-{}",
        std::process::id() as u64 * 97 + 17
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [
                {"step": "fix the export", "status": "pending"},
                {"step": "run the E2E suite", "status": "pending"}
            ]}),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "Docker is unavailable"
            }),
        ),
        assistant_tool_call(
            "w1",
            "write",
            serde_json::json!({"path": "export.rs", "content": "fixed\n"}),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the export is fixed; only the E2E environment is unavailable"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "finish the migration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert!(
        dir.join("export.rs").exists(),
        "work done after the repair is real work, not a formality"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "w1" && !*is_error
        )),
        "{events:?}"
    );
    assert_eq!(runtime.recorded_requests().len(), 4);

    std::fs::remove_dir_all(&dir).ok();
}

/// Pending steps do not prove the remaining work is doable, so a plan the model
/// rewrote to no open steps is consistent with a block. No repair is issued.
#[tokio::test]
async fn a_blocked_goal_after_the_plan_is_rewritten_is_accepted() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-rewrite-{}",
        std::process::id() as u64 * 101 + 19
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [
                {"step": "stage-5", "status": "completed"},
                {"step": "stage-6 (no longer required)", "status": "pending"}
            ]}),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the registry is unreachable"
            }),
        ),
        assistant_tool_call(
            "p2",
            "update_plan",
            serde_json::json!({"plan": [
                {"step": "stage-5", "status": "completed"},
                {"step": "stage-6 was folded into stage-5", "status": "completed"}
            ]}),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the registry is unreachable"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "finish the migration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert_eq!(runtime.recorded_requests().len(), 4);
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "blocked_with_open_plan_degraded"
        )),
        "a rewritten plan is a consistent block, not a degradation: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The repair budget is per drive, not per plan revision: rewriting or
/// reordering the plan does not buy a second repair round.
#[tokio::test]
async fn a_plan_refresh_does_not_reset_the_block_repair_budget() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-refresh-{}",
        std::process::id() as u64 * 103 + 23
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [
                {"step": "export", "status": "pending"},
                {"step": "e2e", "status": "pending"}
            ]}),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "blocked"}),
        ),
        assistant_tool_call(
            "p2",
            "update_plan",
            serde_json::json!({"plan": [
                {"step": "e2e", "status": "pending"},
                {"step": "export", "status": "pending"}
            ]}),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "blocked"}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "finish the migration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    let repairs = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AgentEvent::GoalIntercepted { kind, .. } if kind == "blocked_with_open_plan"
            )
        })
        .count();
    assert_eq!(repairs, 1, "one repair per drive: {events:?}");
    assert_eq!(runtime.recorded_requests().len(), 4);

    std::fs::remove_dir_all(&dir).ok();
}

/// A completed plan has no open step to reconcile, and a goal with no model
/// plan never had a declaration to contradict. Both blocks settle immediately.
#[tokio::test]
async fn a_blocked_goal_without_open_plan_steps_is_accepted_without_repair() {
    for (name, script) in [
        (
            "completed-plan",
            vec![
                assistant_tool_call(
                    "p1",
                    "update_plan",
                    serde_json::json!({"plan": [
                        {"step": "stage-5", "status": "completed"},
                        {"step": "stage-6", "status": "completed"}
                    ]}),
                ),
                assistant_tool_call(
                    "g1",
                    "update_goal",
                    serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "done except the registry"}),
                ),
            ],
        ),
        (
            "no-plan",
            vec![assistant_tool_call(
                "g1",
                "update_goal",
                serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "the registry is unreachable"}),
            )],
        ),
    ] {
        let dir = std::env::temp_dir().join(format!(
            "leveler-planblock-clean-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .trust_all_definitions_for_tests();
        let registry = Arc::new(default_registry());
        let expected_requests = script.len();
        let runtime = Arc::new(MockRuntime::new(script));
        let executor = Executor::new(
            runtime.clone(),
            registry,
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_goal_mode(true);

        let mut events = Vec::new();
        let outcome = executor
            .run(
                "finish the migration",
                &mut |event| events.push(event),
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(outcome.stop_reason, StopReason::Blocked, "{name}");
        assert_eq!(
            runtime.recorded_requests().len(),
            expected_requests,
            "{name}: no repair round is spent when there is no open plan"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                AgentEvent::GoalIntercepted { kind, .. } if kind == "blocked_with_open_plan"
            )),
            "{name}: {events:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// User cancellation is the terminal for this window, whatever the model's
/// plan says. The reconciliation feedback must not force another model round
/// after the user asked to stop.
#[tokio::test]
async fn a_cancelled_goal_is_not_continued_by_the_plan_reconciliation() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-cancel-{}",
        std::process::id() as u64 * 107 + 29
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [{"step": "export", "status": "pending"}]}),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "blocked"}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let cancel = CancellationToken::new();
    let cancel_on_repair = cancel.clone();
    let result = executor
        .run(
            "finish the migration",
            &mut |event| {
                if matches!(
                    event,
                    AgentEvent::GoalIntercepted { kind, .. } if kind == "blocked_with_open_plan"
                ) {
                    cancel_on_repair.cancel();
                }
            },
            &mut NoopSink,
            cancel,
        )
        .await;

    assert!(
        matches!(result, Err(AgentError::Cancelled)),
        "cancel must win over the plan reconciliation: {result:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        2,
        "no further model round after the user cancelled"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Mid-turn user input reaches the model in the same round as the
/// reconciliation. The harness names a plan conflict; it never overrides or
/// withholds the user's latest instruction.
#[tokio::test]
async fn a_user_steer_reaches_the_model_during_the_plan_reconciliation() {
    struct SteerOnThirdRound {
        calls: Mutex<usize>,
        text: String,
    }
    impl leveler_agent::SteeringSource for SteerOnThirdRound {
        fn take_pending(&self) -> Vec<String> {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            if *calls >= 3 {
                vec![self.text.clone()]
            } else {
                Vec::new()
            }
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-steer-{}",
        std::process::id() as u64 * 109 + 31
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [{"step": "export", "status": "pending"}]}),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "blocked"}),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "blocked"}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    .with_steering(Arc::new(SteerOnThirdRound {
        calls: Mutex::new(0),
        text: "stop after the export; the E2E environment is out of scope".to_string(),
    }));

    let outcome = executor
        .run(
            "finish the migration",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    let repaired = &runtime.recorded_requests()[2];
    let texts: Vec<String> = repaired
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .map(Message::text_content)
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("out of scope")),
        "the user's latest instruction is in the reconciliation round: {texts:?}"
    );
    let tool_results: Vec<&str> = repaired
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        tool_results
            .iter()
            .any(|text| text.contains("not accepted")),
        "the repair is a tool result, not a user instruction: {tool_results:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A blocked window is resumable. The next drive seeds the plan the model
/// declared before the block, and a completion is still a completion — no
/// repair, no inherited conflict.
#[tokio::test]
async fn a_blocked_window_resumes_with_its_plan_and_can_complete() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-resume-{}",
        std::process::id() as u64 * 113 + 37
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Window 1: the model blocks while its plan still has an open step, and
    // confirms the block.
    let first = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [{"step": "export", "status": "pending"}]}),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "docker unavailable"}),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "docker unavailable"}),
        ),
    ]));
    let outcome = Executor::new(
        first,
        registry.clone(),
        tool_context.clone(),
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    .run(
        "finish the migration",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Blocked);

    // Window 2: the same plan is seeded; the work now completes.
    let second = Arc::new(MockRuntime::new(vec![assistant_tool_call(
        "c1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "export shipped"}),
    )]));
    let outcome = Executor::new(
        second.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    .with_seeded_plan(leveler_agent::PlanState {
        steps: vec![leveler_agent::PlanStep {
            step: "export".to_string(),
            status: "pending".to_string(),
            id: None,
            origin: leveler_agent::PlanOrigin::ModelExplicit,
        }],
    })
    .run(
        "continue the migration",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert_eq!(
        second.recorded_requests().len(),
        2,
        "the completion and its delivery; a completion never triggers the blocked reconciliation"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Completion is not the block path: an open plan remains the model's own
/// progress record and never buys a repair round for `update_goal(complete)`.
#[tokio::test]
async fn a_completion_with_an_open_plan_is_not_reconciled() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-complete-{}",
        std::process::id() as u64 * 127 + 41
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan": [
                {"step": "export", "status": "pending"},
                {"step": "e2e", "status": "completed"}
            ]}),
        ),
        assistant_tool_call(
            "c1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "shipped"}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "finish the migration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "the plan, the completion, and the delivery round"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind.starts_with("blocked_with_open_plan")
        )),
        "{events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A provider failure during the reconciliation round fails the turn
/// truthfully. The refused block is not retroactively accepted, and no
/// terminal is fabricated.
#[tokio::test]
async fn a_provider_error_during_the_plan_reconciliation_does_not_settle() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-planblock-provider-{}",
        std::process::id() as u64 * 131 + 43
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::with_stream_errors(
        vec![
            assistant_tool_call(
                "p1",
                "update_plan",
                serde_json::json!({"plan": [{"step": "export", "status": "pending"}]}),
            ),
            assistant_tool_call(
                "g1",
                "update_goal",
                serde_json::json!({"status": "blocked", "blocked_kind": "external", "summary": "blocked"}),
            ),
            assistant_text("unused"),
        ],
        vec![
            None,
            None,
            Some(ModelError::new(
                leveler_model::ModelErrorKind::Other,
                "provider unavailable",
            )),
        ],
    ));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let result = executor
        .run(
            "finish the migration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await;

    assert!(
        matches!(result, Err(AgentError::Model(_))),
        "the provider failure surfaces as itself: {result:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Finished(_))),
        "no terminal is fabricated after the refused block: {events:?}"
    );
    assert_eq!(runtime.recorded_requests().len(), 3);

    std::fs::remove_dir_all(&dir).ok();
}

/// Asking is the exemption: once the question tool was actually called in this
/// turn, a user-decision block is the legitimate resolution of that interaction
/// and no repair or degradation applies.
#[tokio::test]
async fn a_user_decision_block_after_asking_is_not_repaired() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-userdecision3-{}",
        std::process::id() as u64 * 83 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "question": "Which accounting policy should the refund use?",
                "options": ["payment_reversal", "voluntary_refund", "sales_return"]
            }),
        ),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "user_decision",
                "summary": "no human answered the accounting question"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "settle the accounting policy",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. }
                if kind == "user_decision_without_request"
        )),
        "the question was asked: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_degraded"
        )),
        "an asked question is not a degradation: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// An earlier answer covers only the question it answered. Work after that
/// answer means a later `user_decision` block needs its own question; the old
/// interaction must not exempt it.
#[tokio::test]
async fn a_user_decision_block_after_work_following_the_answer_is_repaired() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-userdecision4-{}",
        std::process::id() as u64 * 89 + 13
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn unchanged() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "question": "Which accounting policy should the refund use?",
                "options": ["payment_reversal", "voluntary_refund", "sales_return"]
            }),
        ),
        assistant_tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "user_decision",
                "summary": "a later accounting decision is undecided"
            }),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the ledger service is unavailable"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "settle the accounting policy",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "g1" && *is_error
        )),
        "a question answered before further work must not exempt this block"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_without_request"
        )),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_degraded"
        )),
        "the first block is repaired, not degraded: {events:?}"
    );
    assert_eq!(runtime.recorded_requests().len(), 4);
    let repaired_request = &runtime.recorded_requests()[3];
    assert!(
        repaired_request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolResult { result }
                if result.content.contains("work continued after that answer")
                    && result.content.contains("request_user_input"))),
        "the repair must say why the earlier answer does not cover this block"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A repair is feedback owed one round, not a repeated refusal. When the
/// previous round was already a quiet goal continuation (one no-progress
/// tick), the repaired block used to push the streak over its cap and stop
/// the turn before the message could reach the model.
#[tokio::test]
async fn a_repaired_user_decision_block_gets_the_round_it_was_told_to_take() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-userdecision5-{}",
        std::process::id() as u64 * 97 + 17
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("Checking the remaining closeout work."),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "user_decision",
                "summary": "the accounting policy is undecided"
            }),
        ),
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "question": "Which accounting policy should the refund use?",
                "options": ["payment_reversal", "voluntary_refund", "sales_return"]
            }),
        ),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "blocked_kind": "external",
                "summary": "the ledger service is unavailable"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "settle the accounting policy",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome.stop_reason,
        StopReason::Blocked,
        "the repaired round must be delivered, not short-circuited as no progress"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_without_request"
        )),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "user_decision_degraded"
        )),
        "the repaired block is not a degradation: {events:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        4,
        "the quiet continuation, the repaired block, the question, and the resolution"
    );
    let repaired_request = &runtime.recorded_requests()[2];
    assert!(
        repaired_request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolResult { result }
                if result.content.contains("request_user_input"))),
        "the model must actually receive the repair after a quiet round"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "q1" && !*is_error
        )),
        "the question tool must run in the repaired round: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn cargo_command_is_completion_evidence() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-cargoevidence-{}",
        std::process::id() as u64 * 67 + 19
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
        .trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // This test covers evidence classification, not OS sandbox integration.
    // Use Cargo's absolute build-time path in FullAccess mode; unit-test
    // ToolContext intentionally has no inherited PATH. Confinement has
    // dedicated platform canaries in leveler-execution.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n pub fn old() {}\n+pub fn added() {}\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "c2",
            "run_command",
            serde_json::json!({"program": env!("CARGO"), "args": ["--version"]}),
        ),
        assistant_text("All done."),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let outcome = executor
        .run(
            "Add an `added` function to lib.rs",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        outcome.model_steps, 3,
        "a verification-class command satisfies the evidence gate"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn command_budget_is_enforced_before_the_call() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-cmdbudget-{}",
        std::process::id() as u64 * 71 + 23
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Two command rounds against a 1-command budget: the second must be
    // refused without running and the run must stop as budget-exhausted.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "echo", "args": ["one"]}),
        ),
        assistant_tool_call(
            "c2",
            "run_command",
            serde_json::json!({"program": "echo", "args": ["two"]}),
        ),
        assistant_text("should never be requested"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_commands: Some(1),
        ..Default::default()
    });

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "run things",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(outcome.model_steps, 2);
    assert!(
        outcome.final_text.contains("command"),
        "the reason must name the exhausted budget: {}",
        outcome.final_text
    );
    let exhaustion = outcome
        .budget_exhaustion
        .as_ref()
        .expect("command budget exhaust must carry structured dimension");
    assert_eq!(
        exhaustion.dimension,
        leveler_agent::BudgetDimension::Domain("commands")
    );
    assert_eq!(exhaustion.cap, 1);
    assert!(exhaustion.spent >= 1);
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, .. } if id == "c2" && *is_error
        )),
        "the over-budget command must surface as a refused tool result"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn modified_files_budget_blocks_further_edits() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-filebudget-{}",
        std::process::id() as u64 * 73 + 29
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "pub fn b() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/a.rs\n pub fn a() {}\n+pub fn a2() {}\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "c2",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/b.rs\n pub fn b() {}\n+pub fn b2() {}\n*** End Patch"
            }),
        ),
        assistant_text("should never be requested"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_modified_files: Some(1),
        ..Default::default()
    });

    let outcome = executor
        .run(
            "edit files",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert!(
        outcome.final_text.contains("file"),
        "the reason must name the exhausted budget: {}",
        outcome.final_text
    );
    let exhaustion = outcome
        .budget_exhaustion
        .as_ref()
        .expect("file budget exhaust must carry structured dimension");
    assert_eq!(
        exhaustion.dimension,
        leveler_agent::BudgetDimension::Domain("modified_files")
    );
    assert_eq!(exhaustion.cap, 1);
    let b = std::fs::read_to_string(dir.join("src/b.rs")).unwrap();
    assert_eq!(b, "pub fn b() {}\n", "the over-budget edit must not land");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn duration_budget_stops_the_run_between_rounds() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-timebudget-{}",
        std::process::id() as u64 * 79 + 31
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "sleep", "args": ["0.05"]}),
        ),
        assistant_text("should never be requested"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(std::time::Duration::from_millis(10)),
        ..Default::default()
    });

    let outcome = executor
        .run(
            "run things",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(outcome.model_steps, 1, "round 2 must never be requested");
    assert!(
        outcome.final_text.contains("duration") || outcome.final_text.contains("time"),
        "the reason must name the exhausted budget: {}",
        outcome.final_text
    );
    let exhaustion = outcome
        .budget_exhaustion
        .as_ref()
        .expect("duration budget exhaust must carry structured dimension");
    assert_eq!(
        exhaustion.dimension,
        leveler_agent::BudgetDimension::Duration
    );
    assert!(exhaustion.spent >= exhaustion.cap);
    assert_eq!(exhaustion.cap, 10, "cap is milliseconds for duration");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_whole_file_write_outside_the_allowlist_is_rejected_before_running() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-replallow-{}",
        std::process::id() as u64 * 83 + 37
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("src/ok.rs"), "pub fn ok() {}\n").unwrap();
    std::fs::write(dir.join("docs/out.md"), "keep me\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "write",
            serde_json::json!({"path": "docs/out.md", "content": "changed\n"}),
        ),
        assistant_text("giving up"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_write_allowlist(Some(vec!["src".to_string()]))
    .with_approver(Arc::new(AutoDeny));

    let mut events = Vec::new();
    executor
        .run(
            "edit docs",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(dir.join("docs/out.md")).unwrap(),
        "keep me\n",
        "the out-of-allowlist write must not land"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult { id, is_error, preview, .. }
                if id == "c1" && *is_error && preview.contains("denied by user")
        )),
        "the requested out-of-scope write must be denied: {events:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn apply_patch_outside_write_allowlist_is_rejected_before_running() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-patchallow-{}",
        std::process::id() as u64 * 89 + 41
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/out.md"), "keep me\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: docs/out.md\n keep me\n+added\n*** End Patch"
            }),
        ),
        assistant_text("giving up"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_write_allowlist(Some(vec!["src".to_string()]))
    .with_approver(Arc::new(AutoDeny));

    let outcome = executor
        .run(
            "edit docs",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(dir.join("docs/out.md")).unwrap(),
        "keep me\n",
        "the out-of-allowlist patch must not land: {}",
        outcome.final_text
    );

    std::fs::remove_dir_all(&dir).ok();
}

fn recovery_executor(dir: &std::path::Path, runtime: Arc<MockRuntime>, steps: u32) -> Executor {
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        steps,
    )
}

#[tokio::test]
async fn recovery_episodes_after_tools_have_independent_limits_and_preserve_results() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "observed").unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("progress", FinishReason::Length),
        assistant_tool_call("r", "read", serde_json::json!({"path":"data"})),
        assistant_text_finished("one", FinishReason::Length),
        assistant_text_finished("two", FinishReason::Length),
        assistant_text("three"),
    ]));
    let mut events = Vec::new();
    let outcome = recovery_executor(dir.path(), runtime.clone(), 6)
        .run(
            "read",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "onetwothree");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::ToolResult{id,..} if id == "r"))
            .count(),
        1
    );
    let continuations = events.iter().filter(|event| {
        matches!(event, AgentEvent::RuntimeInjection { kind, .. } if kind == "length_continuation")
    });
    assert_eq!(continuations.count(), 3);
    let requests = runtime.recorded_requests();
    assert!(requests[4].messages.iter().flat_map(|m| &m.content).any(|p| {
        matches!(p, ContentPart::ToolResult { result } if result.content.contains("observed"))
    }));
}

#[tokio::test]
async fn recovery_tool_boundary_keeps_process_text_out_of_final_delivery() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "observed").unwrap();
    let mut call = assistant_tool_call("r", "read", serde_json::json!({"path":"data"}));
    call.message.content.insert(
        0,
        ContentPart::Text {
            text: "tool narration".into(),
        },
    );
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("process", FinishReason::Length),
        call,
        assistant_text(""),
        assistant_text("answer"),
    ]));
    let history = Arc::new(Mutex::new(Vec::new()));
    let mut events = Vec::new();
    let outcome = recovery_executor(dir.path(), runtime, 6)
        .run(
            "read",
            &mut |e| events.push(e),
            &mut RecordingSink(history.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "answer");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::AssistantText{text,..} if text=="answer"))
    );
    assert!(
        history
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.text_content() == "process")
    );
}

#[tokio::test]
async fn recovery_stream_truncation_discards_even_a_completed_sibling_before_reissue() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "observed").unwrap();
    let mut cut = assistant_tool_call("discard", "read", serde_json::json!({"path":"data"}));
    cut.finish_reason = FinishReason::Length;
    cut.message.content.insert(
        0,
        ContentPart::Text {
            text: "visible progress".into(),
        },
    );
    let runtime = Arc::new(MockRuntime::with_stream_errors(
        vec![
            assistant_tool_call(
                "effect",
                "apply_patch",
                serde_json::json!({"patch":"*** Begin Patch\n*** Add File: marker\n+once\n*** End Patch"}),
            ),
            cut,
            assistant_tool_call("retry", "read", serde_json::json!({"path":"data"})),
            assistant_text("done"),
        ],
        vec![
            None,
            Some(ModelError::new(
                leveler_model::ModelErrorKind::Truncated,
                "untrusted fragment",
            )),
        ],
    ));
    let mut events = Vec::new();
    let outcome = recovery_executor(dir.path(), runtime.clone(), 5)
        .run(
            "read",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "done");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::AssistantText{text,..} if text=="visible progress"))
    );
    let results: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolResult { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(results, ["effect", "retry"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "once"
    );
    let retry = &runtime.recorded_requests()[2];
    assert!(retry.messages.last().unwrap().is_protocol_repair());
    let notice = retry.messages.last().unwrap().text_content();
    assert!(notice.contains("task model step 2"), "{notice}");
    assert!(
        notice.contains("conditions are met for this action"),
        "{notice}"
    );
    assert!(notice.contains("later actions"), "{notice}");
    assert!(!notice.contains("shorten the arguments"), "{notice}");
    assert_eq!(
        retry
            .messages
            .iter()
            .filter(|m| m.text_content() == "visible progress")
            .count(),
        1
    );
    assert!(!format!("{:?}", retry.messages).contains("untrusted fragment"));
}

#[tokio::test]
async fn recovery_distinguishes_a_later_empty_cutoff_from_an_earlier_tool_batch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "recorded result").unwrap();
    let mut batch = assistant_tool_call("discard", "read", serde_json::json!({"path":"data"}));
    batch.finish_reason = FinishReason::Length;
    let mut empty = assistant_reasoning_then_text("private reasoning", "");
    empty.finish_reason = FinishReason::Length;
    let runtime = Arc::new(MockRuntime::new(vec![
        batch,
        assistant_tool_call("actual", "read", serde_json::json!({"path":"data"})),
        empty,
        assistant_text("answer"),
    ]));
    let history = Arc::new(Mutex::new(Vec::new()));
    let outcome = recovery_executor(dir.path(), runtime.clone(), 5)
        .with_seeded_progress(leveler_coding_workflow::ProgressLedger {
            cumulative_model_steps: 7,
            ..Default::default()
        })
        .run(
            "read and explain",
            &mut |_| {},
            &mut RecordingSink(history.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "answer");
    let requests = runtime.recorded_requests();
    let current = &requests[3];
    let repairs = |messages: &[Message]| {
        messages
            .iter()
            .filter(|m| m.is_protocol_repair())
            .map(Message::text_content)
            .collect::<Vec<_>>()
    };
    let feedback = repairs(&current.messages);
    assert_eq!(feedback, repairs(&history.lock().unwrap()));
    assert_eq!(feedback.len(), 2);
    assert!(
        feedback[1].contains("no tool call was observed"),
        "{feedback:?}"
    );
    assert!(feedback[1].contains("task model step 10"), "{feedback:?}");
    assert!(feedback[0].contains("task model step 8"), "{feedback:?}");
    assert!(!format!("{:?}", current.messages).contains("private reasoning"));
    assert!(current.messages.iter().flat_map(|m| &m.content).any(|part| {
        matches!(part, ContentPart::ToolResult { result } if result.content.contains("recorded result"))
    }));
}

#[tokio::test]
async fn recovery_at_window_limit_stops_on_budget_without_claiming_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text_finished(
        "partial",
        FinishReason::Length,
    )]));
    let history = Arc::new(Mutex::new(Vec::new()));
    let mut events = Vec::new();
    let outcome = recovery_executor(dir.path(), runtime.clone(), 1)
        .run(
            "answer",
            &mut |e| events.push(e),
            &mut RecordingSink(history.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(runtime.recorded_requests().len(), 1);
    assert!(!events.iter().any(
        |e| matches!(e, AgentEvent::RuntimeInjection{kind,..} if kind=="length_continuation")
    ));
    assert!(
        history
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.text_content().contains("partial"))
    );
}

#[tokio::test]
async fn recovery_resume_reassembles_only_confirmed_reply_fragments_across_windows() {
    for middle in ["", "\n", "LEFT/"] {
        let dir = tempfile::tempdir().unwrap();
        let history = Arc::new(Mutex::new(vec![Message::user_input("answer")]));
        let mut progress = leveler_coding_workflow::ProgressLedger::default();
        for fragment in ["LEFT/", middle] {
            let runtime = Arc::new(MockRuntime::new(vec![assistant_text_finished(
                fragment,
                FinishReason::Length,
            )]));
            let prior = history.lock().unwrap().clone();
            let outcome = recovery_executor(dir.path(), runtime, 1)
                .with_seeded_progress(progress)
                .resume(
                    prior,
                    &mut |_| {},
                    &mut RecordingSink(history.clone()),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
            let serialized = serde_json::to_string(&outcome.progress).unwrap();
            assert!(!serialized.contains("LEFT/"));
            progress = serde_json::from_str(&serialized).unwrap();
        }
        let prior = history.lock().unwrap().clone();
        let runtime = Arc::new(MockRuntime::new(vec![assistant_text("RIGHT")]));
        let outcome = recovery_executor(dir.path(), runtime, 1)
            .with_seeded_progress(progress)
            .resume(prior, &mut |_| {}, &mut NoopSink, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(outcome.final_text, format!("LEFT/{middle}RIGHT"));
        assert_eq!(outcome.stop_reason, StopReason::Answered);
        assert_eq!(outcome.progress.length_continuations, None);
    }
}

#[tokio::test]
async fn recovery_resume_does_not_deliver_an_orphan_suffix_or_stale_tool_preamble() {
    let dir = tempfile::tempdir().unwrap();
    let history = Arc::new(Mutex::new(vec![Message::user_input("answer")]));
    let first = Arc::new(MockRuntime::new(vec![assistant_text_finished(
        "prefix",
        FinishReason::Length,
    )]));
    let prior = history.lock().unwrap().clone();
    let outcome = recovery_executor(dir.path(), first, 1)
        .resume(
            prior,
            &mut |_| {},
            &mut RecordingSink(history.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let original = history.lock().unwrap().clone();
    for invalid in [
        vec![Message::user_input("answer")],
        vec![Message::text(Role::Assistant, "wrong")],
    ] {
        let runtime = Arc::new(MockRuntime::new(vec![assistant_text("suffix")]));
        let result = recovery_executor(dir.path(), runtime.clone(), 1)
            .with_seeded_progress(outcome.progress.clone())
            .resume(
                invalid,
                &mut |_| {},
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(
            result,
            Err(AgentError::ContextManagementFailure(_))
        ));
        assert!(runtime.recorded_requests().is_empty());
    }
    let mut cut = assistant_tool_call("discard", "read", serde_json::json!({"path":"data"}));
    cut.finish_reason = FinishReason::Length;
    cut.message.content.insert(
        0,
        ContentPart::Text {
            text: "preamble".into(),
        },
    );
    let outcome = recovery_executor(dir.path(), Arc::new(MockRuntime::new(vec![cut])), 1)
        .with_seeded_progress(outcome.progress)
        .resume(
            original,
            &mut |_| {},
            &mut RecordingSink(history.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let prior = history.lock().unwrap().clone();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("standalone")]));
    let outcome = recovery_executor(dir.path(), runtime, 1)
        .with_seeded_progress(outcome.progress)
        .resume(prior, &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "standalone");
}

#[tokio::test]
async fn recovery_legacy_ledger_without_reply_identity_refuses_an_orphan_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let progress = leveler_coding_workflow::ProgressLedger {
        length_continuations: Some(1),
        ..Default::default()
    };
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("RIGHT")]));
    let prior = vec![
        Message::user_input("answer"),
        Message::text(Role::Assistant, "LEFT/"),
    ];
    let result = recovery_executor(dir.path(), runtime.clone(), 4)
        .with_seeded_progress(progress)
        .resume_tracked(prior, &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await;
    match result {
        Ok(outcome) => panic!(
            "a legacy ledger without reply identity must not deliver an orphan suffix: {:?}",
            outcome.final_text
        ),
        Err(aborted) => assert!(
            matches!(aborted.error, AgentError::ContextManagementFailure(_)),
            "{:?}",
            aborted.error
        ),
    }
    assert!(runtime.recorded_requests().is_empty());
}

#[tokio::test]
async fn recovery_empty_stop_does_not_deliver_an_unfinished_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("first", FinishReason::Length),
        assistant_text(""),
        assistant_text("last"),
    ]));
    let outcome = recovery_executor(dir.path(), runtime, 4)
        .run(
            "answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "firstlast");
}

#[tokio::test]
async fn recovery_resume_inherits_spent_attempts_and_manual_input_can_still_finish() {
    let dir = tempfile::tempdir().unwrap();
    let cutoff = || assistant_text_finished("", FinishReason::Length);
    let runtime = Arc::new(MockRuntime::new(vec![cutoff(), cutoff()]));
    let outcome = recovery_executor(dir.path(), runtime, 2)
        .run(
            "answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    let persisted = serde_json::to_vec(&outcome.progress).unwrap();
    let retry = Arc::new(MockRuntime::new(vec![
        cutoff(),
        cutoff(),
        assistant_text("not reached"),
    ]));
    let error = recovery_executor(dir.path(), retry.clone(), 8)
        .with_seeded_progress(serde_json::from_slice(&persisted).unwrap())
        .run("继续", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, AgentError::Model(e)
            if e.kind == leveler_model::ModelErrorKind::Truncated
                && e.delivery_state == leveler_model::DeliveryState::Responded
                && e.message.contains("attempts: 2")));
    assert_eq!(retry.recorded_requests().len(), 2);
    let manual = Arc::new(MockRuntime::new(vec![assistant_text("done")]));
    let resumed = recovery_executor(dir.path(), manual, 8)
        .with_seeded_progress(serde_json::from_slice(&persisted).unwrap())
        .run("继续", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resumed.final_text, "done");
}

#[tokio::test]
async fn recovery_does_not_replay_truncated_reasoning_or_duplicate_streamed_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = assistant_reasoning_then_text("private reasoning", "first");
    first.finish_reason = FinishReason::Length;
    let runtime = Arc::new(MockRuntime::new(vec![first, assistant_text("last")]));
    let mut events = Vec::new();
    let switch = Arc::new(leveler_agent::LiveModelSwitch::new());
    let outcome = recovery_executor(dir.path(), runtime.clone(), 4)
        .with_live_model_switch(Some(switch.clone()))
        .run(
            "answer",
            &mut |e| {
                if matches!(&e,AgentEvent::AssistantText{text,..} if text=="first") {
                    switch.offer(leveler_agent::ModelSwitchRequest {
                        model: ModelRef::new("alternate", "b"),
                        overrides: None,
                    });
                }
                events.push(e);
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let parts: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(parts, ["first", "last"]);
    assert_eq!(
        runtime.recorded_requests()[1].model,
        ModelRef::new("alternate", "b")
    );
    assert_eq!(outcome.final_text, "firstlast");
    assert!(
        !format!("{:?}", runtime.recorded_requests()[1].messages).contains("private reasoning")
    );
}

#[tokio::test]
async fn recovery_unproven_stream_start_cannot_consume_unlimited_steps() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(ExhaustedTimeoutRuntime {
        fails_left: Mutex::new(6),
        kind: leveler_model::ModelErrorKind::Truncated,
    });
    let result = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(
            Workspace::new(dir.path()).unwrap(),
            PermissionProfile::Assisted,
        )
        .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        5,
    )
    .run(
        "answer",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    assert!(matches!(result, Err(AgentError::Model(e))
            if e.delivery_state == leveler_model::DeliveryState::NotSent));
    assert_eq!(*runtime.fails_left.lock().unwrap(), 5);
}

#[tokio::test]
async fn recovery_steer_supersedes_a_partial_answer_without_rewriting_user_input() {
    #[derive(Default)]
    struct Steer(std::sync::atomic::AtomicUsize);
    impl leveler_agent::SteeringSource for Steer {
        fn take_pending(&self) -> Vec<String> {
            if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                vec!["new input".into()]
            } else {
                Vec::new()
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("old fragment", FinishReason::Length),
        assistant_text("new answer"),
    ]));
    let outcome = recovery_executor(dir.path(), runtime.clone(), 4)
        .with_steering(Arc::new(Steer::default()))
        .run(
            "answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "new answer");
    assert_eq!(
        runtime.recorded_requests()[1]
            .messages
            .last()
            .unwrap()
            .text_content(),
        "new input"
    );
}

#[tokio::test]
async fn recovery_mid_number_supplies_the_exact_json_quoted_tail() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = format!("{}\n\"2534\"\n253", "文".repeat(120));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished(&prefix, FinishReason::Length),
        assistant_text("5\n2536"),
    ]));
    let outcome = recovery_executor(dir.path(), runtime.clone(), 4)
        .run(
            "answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = runtime.recorded_requests();
    let prompt = requests[1].messages.last().unwrap().text_content();
    assert!(prompt.ends_with(r#"\n\"2534\"\n253""#), "{prompt}");
    assert!(!prompt.contains(&"文".repeat(100)));
    assert_eq!(outcome.final_text, format!("{prefix}5\n2536"));
}

#[tokio::test]
async fn recovery_never_commits_an_empty_answer_after_the_nudge() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "sample").unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("prefix", FinishReason::Length),
        assistant_tool_call("r", "read", serde_json::json!({"path":"data"})),
        assistant_text(""),
        assistant_text(""),
    ]));
    let mut events = Vec::new();
    let outcome = recovery_executor(dir.path(), runtime, 6)
        .run(
            "read",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::DeliveryCommitted { .. }))
    );
}

#[tokio::test]
async fn recovery_scrubs_a_credential_before_quoting_a_partial_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let input = format!("DEMO_API_KEY={}CANARYTAIL", "XyZ1".repeat(42));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished(&input, FinishReason::Length),
        assistant_text("done"),
    ]));
    let history = Arc::new(Mutex::new(Vec::new()));
    recovery_executor(dir.path(), runtime.clone(), 4)
        .run(
            "answer",
            &mut |_| {},
            &mut RecordingSink(history.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let leaks = |m: &Message| m.text_content().contains("CANARYTAIL");
    assert!(!runtime.recorded_requests()[1].messages.iter().any(leaks));
    assert!(!history.lock().unwrap().iter().any(leaks));
}

#[tokio::test]
async fn recovery_cancel_at_partial_projection_retains_text_without_another_call() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text_finished(
        "partial",
        FinishReason::Length,
    )]));
    let cancel = CancellationToken::new();
    let history = Arc::new(Mutex::new(Vec::new()));
    let result = recovery_executor(dir.path(), runtime.clone(), 4)
        .run(
            "answer",
            &mut |e| {
                if matches!(e, AgentEvent::AssistantText { .. }) {
                    cancel.cancel()
                }
            },
            &mut RecordingSink(history.clone()),
            cancel.clone(),
        )
        .await;
    assert!(matches!(result, Err(AgentError::Cancelled)));
    assert_eq!(runtime.recorded_requests().len(), 1);
    assert!(
        history
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.text_content() == "partial")
    );
}

#[tokio::test]
async fn recovery_goal_plan_and_delivery_are_distinct_from_tool_narration() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("planning", FinishReason::Length),
        assistant_tool_call(
            "p",
            "update_plan",
            serde_json::json!({"plan":[{"step":"inspect","status":"completed"}]}),
        ),
        assistant_text_finished("", FinishReason::Length),
        assistant_tool_call(
            "g",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"complete"}),
        ),
        assistant_text_finished("part", FinishReason::Length),
        assistant_text(" two"),
    ]));
    let mut events = Vec::new();
    let outcome = recovery_executor(dir.path(), runtime, 10)
        .with_goal_mode(true)
        .run(
            "inspect",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::PlanUpdated { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,AgentEvent::DeliveryCommitted{text,..} if text == "part two"))
    );
}

#[tokio::test]
async fn recovery_during_compaction_preserves_checkpoint_and_delivery() {
    let (dir, tool_context) = compaction_fixture("continuation", 16);
    let mut rounds = read_rounds(16);
    rounds.insert(16, assistant_text_finished("prefix ", FinishReason::Length));
    let runtime = Arc::new(CheckpointProbeRuntime {
        responses: Mutex::new(rounds),
        saw_block: Arc::default(),
        folded: Mutex::new(Vec::new()),
    });
    let outcome = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_budget(1000)
    .with_compaction_checkpoint(Arc::new(RecordingCheckpoint {
        calls: Arc::default(),
        fail: false,
    }))
    .run("read", &mut |_| {}, &mut NoopSink, CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(outcome.final_text, "prefix done reading");
    assert!(runtime.folded.lock().unwrap().iter().any(|request| {
        request
            .messages
            .iter()
            .any(|m| m.text_content() == "prefix ")
            && request.messages.iter().any(Message::is_protocol_repair)
    }));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn length_finished_text_is_continued_before_the_turn_finishes() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-length-continuation-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("first half", FinishReason::Length),
        assistant_text("second half"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        4,
    );

    let outcome = executor
        .run(
            "give a complete answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(runtime.recorded_requests().len(), 2);
    assert!(outcome.final_text.contains("first half"));
    assert!(outcome.final_text.contains("second half"));
    std::fs::remove_dir_all(&dir).ok();
}

/// A reasoning model can spend the whole output allowance on internal
/// reasoning and end with finish_reason=length and no visible text. That is
/// the same recoverable truncation as a partially written answer, not an
/// instant turn failure: the bounded continuation chance applies before the
/// turn is reported truncated.
#[tokio::test]
async fn length_finished_reasoning_only_response_is_continued_before_failing() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-length-reasoning-only-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut reasoning_only = assistant_reasoning_then_text("thinking used the whole budget", "");
    reasoning_only.finish_reason = FinishReason::Length;
    let runtime = Arc::new(MockRuntime::new(vec![
        reasoning_only,
        assistant_text("complete answer"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        4,
    );

    let outcome = executor
        .run(
            "give a complete answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 2, "one bounded continuation request");
    assert!(
        requests[1]
            .messages
            .last()
            .is_some_and(|message| message.text_content().contains("no visible content")),
        "the continuation nudge must state why it was sent: {:?}",
        requests[1].messages.last()
    );
    assert!(
        !requests[1].messages.iter().any(|message| {
            message.role == Role::Assistant && message.text_content().trim().is_empty()
        }),
        "the reasoning-only response is not replayed as an empty assistant message"
    );
    assert_eq!(outcome.final_text.trim(), "complete answer");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn reasoning_only_length_continuations_are_bounded() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-length-reasoning-bound-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reasoning_only = || {
        let mut response = assistant_reasoning_then_text("thinking only", "");
        response.finish_reason = FinishReason::Length;
        response
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        reasoning_only(),
        reasoning_only(),
        reasoning_only(),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        8,
    );

    let error = executor
        .run_tracked(
            "give a complete answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    assert_eq!(error.facts.model_steps, 3);
    assert!(matches!(
        error.error,
        leveler_agent::AgentError::Model(ref error)
            if error.kind == leveler_model::ModelErrorKind::Truncated
    ));
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "initial attempt plus two bounded continuations, never unbounded retries"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn length_finished_tool_call_is_never_executed() {
    let dir = std::env::temp_dir().join(format!("leveler-length-tool-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("readme.md"), "secret\n").unwrap();
    // Truncated tool calls get bounded re-issue nudges (2); a model that keeps
    // overrunning past the cap still fails as Truncated, and none of the
    // partial calls ever executes.
    let truncated = || {
        let mut call = assistant_tool_call("c1", "read", serde_json::json!({"path": "readme.md"}));
        call.finish_reason = FinishReason::Length;
        call
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        truncated(),
        truncated(),
        truncated(),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        4,
    );
    let mut events = Vec::new();

    let error = executor
        .run(
            "read the file",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        leveler_agent::AgentError::Model(ref error)
            if error.kind == leveler_model::ModelErrorKind::Truncated
    ));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::ToolCall { .. })),
        "a length-truncated call must never reach the tool executor: {events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn content_filtered_text_is_not_reported_as_completed() {
    let dir = std::env::temp_dir().join(format!("leveler-content-filter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text_finished(
        "partial",
        FinishReason::ContentFilter,
    )]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        4,
    );

    let result = executor
        .run(
            "answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await;

    assert!(
        result.is_err(),
        "filtered output must not complete: {result:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn stream_eof_without_terminal_event_is_interrupted_not_completed() {
    let dir = std::env::temp_dir().join(format!("leveler-stream-eof-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let executor = Executor::new(
        Arc::new(UnterminatedRuntime),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        2,
    );

    let error = executor
        .run(
            "answer",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        leveler_agent::AgentError::Model(ref error)
            if error.kind == leveler_model::ModelErrorKind::StreamInterrupted
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn natural_stop_is_an_answer_end_not_proof_that_the_task_completed() {
    let dir = std::env::temp_dir().join(format!("leveler-answer-end-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text(
        "Here is the answer.",
    )]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        2,
    );

    let outcome = executor
        .run(
            "explain this",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn unavailable_completeness_audit_does_not_downgrade_a_finished_answer() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-answer-audit-unavailable-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("flow.txt"), "worker cleanup\n").unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "flow.txt"})),
        assistant_text("The flow and its terminal state are fully explained."),
        assistant_text("audit service returned non-JSON"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        4,
    );

    let outcome = executor
        .run(
            "explain the complete flow",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(outcome.final_text.contains("fully explained"));
    std::fs::remove_dir_all(&dir).ok();
}

/// The summary a scripted model returns when asked to compact the transcript.
const COMPACT_SUMMARY_MARKER: &str =
    "HANDOFF-SUMMARY: inspected src/lib.rs; the next step is to edit `old`";

/// A runtime serving tool-free summaries through the same streaming contract,
/// recording whether a later
/// streamed request actually carried the model-written summary.
struct SummarizingCompactRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    summary_calls: Arc<std::sync::atomic::AtomicUsize>,
    saw_summary: Arc<std::sync::atomic::AtomicBool>,
    usage_input_tokens: u64,
}

#[async_trait]
impl ModelRuntime for SummarizingCompactRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        self.summary_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(assistant_text(COMPACT_SUMMARY_MARKER))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        if request
            .messages
            .iter()
            .any(|m| m.text_content().contains(COMPACT_SUMMARY_MARKER))
        {
            self.saw_summary
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let response =
            if matches!(request.tool_choice, leveler_model::ToolChoice::None) {
                self.generate(request, CancellationToken::new()).await?
            } else {
                self.responses.lock().unwrap().pop_front().ok_or_else(|| {
                    ModelError::new(leveler_model::ModelErrorKind::Other, "drained")
                })?
            };
        let mut events: Vec<Result<ModelEvent, ModelError>> =
            vec![Ok(ModelEvent::MessageStarted {
                request_id: response.request_id.clone(),
            })];
        for part in &response.message.content {
            match part {
                ContentPart::Text { text } => events.push(Ok(ModelEvent::TextDelta {
                    delta: text.clone(),
                })),
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }))
                }
                _ => {}
            }
        }
        events.push(Ok(ModelEvent::UsageUpdated {
            usage: TokenUsage {
                input_tokens: self.usage_input_tokens,
                output_tokens: 100,
                cache_creation_input_tokens: 0,
                cached_input_tokens: 0,
                cached_input_tokens_reported: false,
                reasoning_tokens: None,
            },
        }));
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

/// Auto-compaction must SUMMARIZE the elided middle with the model, not drop it.
/// Dropping leaves the run with a bare breadcrumb (a file list), so every
/// decision, dead end, and finding from those rounds is lost and the model
/// redoes work it already did.
#[tokio::test]
async fn auto_compaction_summarizes_the_elided_middle_with_the_model() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-compact-summary-{}",
        std::process::id() as u64 * 19 + 7
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..16 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Distinct reads so the identical-call loop guard never refuses a round.
    let mut responses: Vec<ModelResponse> = (0..16)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done reading"));

    let summary_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let saw_summary = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let runtime = Arc::new(SummarizingCompactRuntime {
        responses: Mutex::new(VecDeque::from(responses)),
        summary_calls: summary_calls.clone(),
        saw_summary: saw_summary.clone(),
        usage_input_tokens: 500_000,
    });

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_budget(1000);

    let outcome = executor
        .run(
            "read the file many times",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        summary_calls.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "compaction must ask the model for a handoff summary of the elided rounds"
    );
    assert!(
        saw_summary.load(std::sync::atomic::Ordering::SeqCst),
        "the model-written summary must be carried into the compacted transcript"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn previous_output_usage_does_not_trigger_input_compaction() {
    let (dir, context) = compaction_fixture("output-pressure", 16);
    let summary_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = Arc::new(SummarizingCompactRuntime {
        responses: Mutex::new(read_rounds(16)),
        summary_calls: summary_calls.clone(),
        saw_summary: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        usage_input_tokens: 500_000,
    });
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_budget(100_000);
    executor
        .run(
            "read these tiny files",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        summary_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "last reported usage is not the next request projection"
    );
    // Cleanup, not an assertion: on Windows a still-open handle makes the
    // remove fail transiently, and that must not fail the test.
    let _ = std::fs::remove_dir_all(&dir);
}

/// The provider's measured prompt anchors the compaction pressure: a
/// projection that overestimates the wire count must not trigger a fold while
/// the anchored estimate stays below the threshold.
#[tokio::test]
async fn a_valid_provider_measurement_anchors_compaction_pressure() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-anchored-pressure-{}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let body = "pub fn value() -> u32 { 1 }\n".repeat(700);
    for i in 0..5 {
        std::fs::write(dir.join(format!("src/f{i}.rs")), body.clone()).unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let summary_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut responses: Vec<ModelResponse> = (0..5)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done reading"));
    let runtime = Arc::new(SummarizingCompactRuntime {
        responses: Mutex::new(VecDeque::from(responses)),
        summary_calls: summary_calls.clone(),
        saw_summary: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        usage_input_tokens: 1,
    });
    let policy = leveler_agent::coding::policy::ResolvedContextPolicy {
        context_window: 100_000,
        quality_boundary: 0,
        output_limit: 1_000,
        safety_margin: 4_096,
        min_output_tokens: 1_024,
        pressure_threshold: 30_000,
        soft_percent: 95,
        retention: leveler_agent::coding::policy::ContextRetentionPolicy {
            keep_recent_messages: 2,
            keep_recent_tokens: 0,
        },
        limits_source: Default::default(),
        max_input_tokens: None,
    };
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_policy(policy);
    let outcome = executor
        .run(
            "read these files",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        summary_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the provider-anchored estimate stayed below the threshold"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Records whether the executor fell back to asking a human.
struct RecordingClarifier {
    asked: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl leveler_agent::Clarifier for RecordingClarifier {
    async fn clarify(
        &self,
        request: &leveler_agent::ClarificationRequest,
    ) -> leveler_agent::ClarifyOutcome {
        self.asked.lock().unwrap().push(request.tool.clone());
        leveler_agent::ClarifyOutcome::Answered(leveler_agent::ClarificationReply::text("拒绝"))
    }
}

/// Captures the full request the runtime presented and answers with a fixed
/// user reply, so assertions can observe both halves without a UI.
struct FixedClarifier {
    asked: Arc<Mutex<Vec<leveler_agent::ClarificationRequest>>>,
    outcome: leveler_agent::ClarifyOutcome,
}

#[async_trait]
impl leveler_agent::Clarifier for FixedClarifier {
    async fn clarify(
        &self,
        request: &leveler_agent::ClarificationRequest,
    ) -> leveler_agent::ClarifyOutcome {
        self.asked.lock().unwrap().push(request.clone());
        self.outcome.clone()
    }
}

#[tokio::test]
async fn slash_skill_injects_full_body_into_turn() {
    // `/demo` must put SKILL.md body into the model transcript without load_skill.
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-skill-inj-{}",
        std::process::id() as u64 * 53 + 3
    ));
    std::fs::create_dir_all(dir.join(".leveler/skills/demo")).unwrap();
    std::fs::write(
        dir.join(".leveler/skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: Demo.\n---\n\nUNIQUE_INJECT_BODY_7788\n",
    )
    .unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("done")]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );
    let outcome = executor
        .run(
            "/demo carefully",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert!(!requests.is_empty());
    let all_text = requests[0].control_context.text();
    assert!(
        all_text.contains("UNIQUE_INJECT_BODY_7788"),
        "skill body must be turn-injected: {all_text}"
    );
    assert!(
        all_text.contains("SKILL TURN INJECTION") || all_text.contains("Skill: demo"),
        "injection header: {all_text}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// §10.7: the user's answer has to become history.
///
/// A clarification used to run entirely off the event stream: the executor
/// called the clarifier and fed the answer back to the model without emitting
/// either a `ToolCall` or a `ToolResult`. The question and the decision existed
/// only inside the overlay, so the moment the user pressed Enter both vanished
/// — from the screen, from the session log, and from any replay. A decision the
/// user was asked to make is exactly the thing a transcript must keep.
#[tokio::test]
async fn a_clarification_and_its_answer_reach_the_event_stream() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-clar-evt-{}",
        std::process::id() as u64 * 67 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let responses = vec![
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "question": "light_group 未配置时该怎么办?",
                "options": ["回退到主组", "启动失败"]
            }),
        ),
        assistant_text("got it"),
    ];
    let runtime = Arc::new(MockRuntime::new(responses));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_clarifier(Arc::new(RecordingClarifier {
        asked: Arc::new(Mutex::new(Vec::new())),
    }));

    let seen: Arc<Mutex<Vec<(String, String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    executor
        .run(
            "how should we ship?",
            &mut |event| match event {
                leveler_agent::AgentEvent::ToolCall {
                    name, arguments, ..
                } => {
                    sink.lock()
                        .unwrap()
                        .push(("call".into(), format!("{name}|{arguments}"), false))
                }
                leveler_agent::AgentEvent::ToolResult {
                    name,
                    preview,
                    is_error,
                    ..
                } => sink.lock().unwrap().push((
                    "result".into(),
                    format!("{name}|{preview}"),
                    is_error,
                )),
                _ => {}
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let events = seen.lock().unwrap().clone();
    let call = events
        .iter()
        .find(|(kind, body, _)| kind == "call" && body.starts_with("request_user_input|"))
        .expect("the question the user was asked must be announced");
    assert!(
        call.1.contains("light_group"),
        "the announcement carries the question: {:?}",
        call.1
    );
    let result = events
        .iter()
        .find(|(kind, body, _)| kind == "result" && body.starts_with("request_user_input|"))
        .expect("the answer the user gave must be recorded");
    assert!(
        result.1.contains("拒绝"),
        "the record carries what the user chose: {:?}",
        result.1
    );
    assert!(
        !result.2,
        "an answered question is not an error: {result:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The real regression: object options were dropped, the question still
/// opened, and the adjustment note was appended to the user's answer. The
/// schema contract now refuses the call before any interaction opens, reports
/// a real tool error to the model, and leaves no diagnostic in the result the
/// transcript/UI projects.
#[tokio::test]
async fn object_options_refuse_the_call_without_opening_or_leaking_a_note() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-qcontract-{}",
        std::process::id() as u64 * 71 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let responses = vec![
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "questions": [{
                    "header": "拉取方式",
                    "kind": "single",
                    "question": "本地有未提交改动，你希望如何处理？",
                    "options": [
                        {"question": "临时 stash 本地改动，快进拉取后再恢复？"},
                        {"question": "先提交本地改动，再 pull 远端？"},
                        {"question": "放弃本地未提交改动，直接快进？"}
                    ]
                }]
            }),
        ),
        assistant_text("recovered"),
    ];
    let runtime = Arc::new(MockRuntime::new(responses));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_clarifier(Arc::new(FixedClarifier {
        asked: asked.clone(),
        outcome: leveler_agent::ClarifyOutcome::Answered(leveler_agent::ClarificationReply::text(
            "should not be asked",
        )),
    }));

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    executor
        .run(
            "solve the task",
            &mut |event| {
                if let leveler_agent::AgentEvent::ToolResult {
                    name,
                    preview,
                    is_error,
                    ..
                } = event
                    && name == "request_user_input"
                {
                    sink.lock().unwrap().push((preview, is_error));
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        asked.lock().unwrap().is_empty(),
        "an invalid question call must not open any user interaction"
    );
    let events = events.lock().unwrap().clone();
    assert_eq!(
        events.len(),
        1,
        "one refusal result was recorded: {events:?}"
    );
    let (preview, is_error) = &events[0];
    assert!(is_error, "the refusal is a real tool error: {preview}");
    assert!(preview.contains("questions[0].options[0]"), "{preview}");
    assert!(preview.contains("must be a string"), "{preview}");
    assert!(preview.contains("nothing was asked"), "{preview}");
    assert!(!preview.contains("Note:"), "{preview}");
    assert!(!preview.contains("were adjusted"), "{preview}");
    assert!(
        !preview.contains("non-string option(s) removed"),
        "{preview}"
    );

    let requests = runtime.recorded_requests();
    let second = requests.get(1).expect("the model gets a second round");
    let tool_text = second
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .find_map(|part| match part {
            ContentPart::ToolResult { result } if result.call_id.as_str() == "q1" => {
                Some(result.content.clone())
            }
            _ => None,
        })
        .expect("the refusal reaches the model as the tool result");
    assert!(tool_text.contains("questions[0].options[0]"), "{tool_text}");
    assert!(!tool_text.contains("Note:"), "{tool_text}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Valid choice options survive in order, and the user's own reply is the
/// entire tool result — no internal diagnostic is appended to it.
#[tokio::test]
async fn valid_options_and_user_answer_survive_without_diagnostic_text() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-qvalid-{}",
        std::process::id() as u64 * 73 + 17
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let responses = vec![
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "questions": [{
                    "header": "拉取方式",
                    "kind": "single",
                    "question": "本地有 9 个未提交改动文件，你希望如何处理？",
                    "options": [
                        "临时 stash 后快进拉取再恢复",
                        "先提交本地改动再 pull 远端",
                        "放弃本地未提交改动"
                    ]
                }]
            }),
        ),
        assistant_text("done"),
    ];
    let runtime = Arc::new(MockRuntime::new(responses));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_clarifier(Arc::new(FixedClarifier {
        asked: asked.clone(),
        outcome: leveler_agent::ClarifyOutcome::Answered(leveler_agent::ClarificationReply::text(
            "留到下一轮处理",
        )),
    }));

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    executor
        .run(
            "solve the task",
            &mut |event| {
                if let leveler_agent::AgentEvent::ToolResult {
                    name,
                    preview,
                    is_error,
                    ..
                } = event
                    && name == "request_user_input"
                {
                    sink.lock().unwrap().push((preview, is_error));
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].questions[0].options,
        vec![
            "临时 stash 后快进拉取再恢复".to_string(),
            "先提交本地改动再 pull 远端".to_string(),
            "放弃本地未提交改动".to_string()
        ]
    );
    let events = events.lock().unwrap().clone();
    let (preview, is_error) = events.first().expect("a tool result was recorded");
    assert!(!is_error);
    assert_eq!(preview, "留到下一轮处理");
    assert!(!preview.contains("Note:") && !preview.contains("adjusted"));

    let requests = runtime.recorded_requests();
    let second = requests.get(1).expect("the model gets the answer");
    let tool_text = second
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .find_map(|part| match part {
            ContentPart::ToolResult { result } if result.call_id.as_str() == "q1" => {
                Some(result.content.clone())
            }
            _ => None,
        })
        .expect("the answer reaches the model");
    assert_eq!(tool_text, "留到下一轮处理");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn request_user_input_routes_to_clarifier_like_ask_user() {
    // The primary name must hit the same Clarifier path as legacy ask_user.
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-rui-{}",
        std::process::id() as u64 * 41 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let responses = vec![
        assistant_tool_call(
            "q1",
            "request_user_input",
            serde_json::json!({
                "question": "Ship now or open a PR?",
                "options": ["ship", "PR"]
            }),
        ),
        assistant_text("got it"),
    ];
    let runtime = Arc::new(MockRuntime::new(responses));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_clarifier(Arc::new(RecordingClarifier {
        asked: asked.clone(),
    }));

    let outcome = executor
        .run(
            "how should we ship?",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let tools = asked.lock().unwrap().clone();
    assert_eq!(
        tools,
        vec!["request_user_input".to_string()],
        "clarifier must see the primary tool name on the request"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn the_retired_ask_user_alias_is_not_a_tool() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-ask-{}",
        std::process::id() as u64 * 43 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let responses = vec![
        assistant_tool_call("q1", "ask_user", serde_json::json!({"question": "ok?"})),
        assistant_text("done"),
    ];
    let runtime = Arc::new(MockRuntime::new(responses));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_clarifier(Arc::new(RecordingClarifier {
        asked: asked.clone(),
    }));

    let outcome = executor
        .run("ok?", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        asked.lock().unwrap().is_empty(),
        "the retired alias must not reach the clarifier"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auto_approve_grants_a_network_permission_without_asking_a_human() {
    // `--auto-approve` exists so the interactive UI can be driven unattended
    // (its own help says so). A network permission request that still stops to
    // ask a human deadlocks exactly the run the flag promises to enable — the
    // decision belongs to the approver, which auto-approve has already answered.
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-netperm-{}",
        std::process::id() as u64 * 31 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let responses = vec![
        assistant_tool_call(
            "p1",
            "request_permissions",
            serde_json::json!({"action": "go mod tidy", "reason": "fetch deps"}),
        ),
        assistant_text("done"),
    ];
    let runtime = Arc::new(MockRuntime::new(responses));

    let asked = Arc::new(Mutex::new(Vec::new()));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoApprove))
    .with_clarifier(Arc::new(RecordingClarifier {
        asked: asked.clone(),
    }));

    let outcome = executor
        .run(
            "tidy the module",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        asked.lock().unwrap().is_empty(),
        "auto-approve must decide the permission itself, not stall on a human: \
         clarifier was asked for {:?}",
        asked.lock().unwrap()
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn answer_audit_is_off_by_default() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-no-audit-{}",
        std::process::id() as u64 * 31 + 99
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let _executor = Executor::new(
        Arc::new(MockRuntime::new(vec![assistant_text("hi")])),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        2,
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn simple_goal_does_not_seed_host_implicit_plan() {
    // Short tasks execute without a fake one-step checklist (product: plan only
    // when the model registers update_plan, or the complex-task gate requires it).
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-no-implicit-plan-{}",
        std::process::id() as u64 * 31 + 21
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "done"}),
    )]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "rename the README title",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Completed);
    // Exactly the resolution and its delivery round: no hidden completion judge
    // follows it.
    assert_eq!(runtime.requests.lock().unwrap().len(), 2);
    let plan_events: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::PlanUpdated { .. }))
        .collect();
    assert!(
        plan_events.is_empty(),
        "simple goal must not host-seed a plan shell: {plan_events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A plan step the model left open is not a completion gate.
///
/// The runtime can see `status == "pending"` mechanically. What it cannot see
/// is whether that step is still required — a model that planned "add an extra
/// test", then found the case already covered, is right to close without it.
/// Deciding that reads the user's intent, so the plan stays a cognitive aid
/// and the model owns the call.
#[tokio::test]
async fn a_pending_plan_step_does_not_block_completion() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-advisory-{}",
        std::process::id() as u64 * 31 + 22
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "a", "status": "completed"},
                    {"step": "b", "status": "pending"}
                ]
            }),
        ),
        assistant_tool_call(
            "c2",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "b turned out unnecessary"}),
        ),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "multi step work please",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    let refused = events.iter().any(|e| {
        matches!(
            e,
            AgentEvent::ToolResult { name, is_error: true, .. } if name == "update_goal"
        )
    });
    assert!(
        !refused,
        "an open plan step is not a refusal reason: {events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The plan remains a declaration rather than execution authority. After real
/// work, goal closeout requires one fresh declaration but does not rewrite or
/// require completion of any row.
#[tokio::test]
async fn a_plan_is_still_recorded_it_simply_has_no_authority() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-advisory2-{}",
        std::process::id() as u64 * 31 + 24
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "a", "status": "pending"},
                    {"step": "b", "status": "pending"}
                ]
            }),
        ),
        assistant_tool_call(
            "c2",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: done.txt\n+done\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "c3",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "a", "status": "completed"},
                    {"step": "b", "status": "pending"}
                ]
            }),
        ),
        assistant_tool_call(
            "c4",
            "update_goal",
            serde_json::json!({
                "status": "complete", "summary": "shipped",
                "verification": {"status": "not_applicable", "detail": "test fixture: file deliverables"}
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "multi step work please",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    let plan = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("the plan the model wrote must still be reported");
    assert_eq!(plan.len(), 2, "the plan is preserved as written: {plan:?}");
    assert_eq!(plan[0].status, "completed");
    assert_eq!(plan[1].status, "pending");
    assert!(
        dir.join("done.txt").exists(),
        "and the work itself still happened"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A plan update is a declaration, not an execution inference — but a plan the
/// model left OPEN is its own durable record contradicting its answer. A chat
/// turn therefore gets ONE continuation round that states the open steps and
/// the three honest exits; the runtime still never rewrites the plan, never
/// demands a table, and never requires the plan to reach 100%.
#[tokio::test]
async fn chat_continues_when_its_own_plan_is_still_open() {
    let dir = plan_freshness_dir("final-reconcile-chat", 41);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        edit_call("e1", 0),
        assistant_text("implementation is done; publishing was not requested"),
        edit_call("e2", 1),
        plan_call(
            "p2",
            &[("implement", "completed"), ("publish", "completed")],
        ),
        assistant_text("both steps are done and verified"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let saved = Arc::new(Mutex::new(Vec::new()));
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "implement but do not publish",
            &mut |e| events.push(e),
            &mut RecordingSink(saved.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        6,
        "one plan continuation is bought; the resumed work then closes normally"
    );
    // The continuation states the model's own record — the steps it left open —
    // and offers every honest exit without naming the work to do.
    let nudge = requests[3]
        .messages
        .iter()
        .map(|message| message.text_content())
        .find(|text| text.contains("Your declared plan is still open"))
        .expect("the continuation carries the open-plan fact");
    assert!(nudge.contains("- implement"), "{nudge}");
    assert!(nudge.contains("- publish"), "{nudge}");
    assert!(nudge.contains("publish an updated plan"), "{nudge}");
    assert!(
        !nudge.contains("update_goal"),
        "a chat turn is not silently turned into a goal: {nudge}"
    );
    // The quiet-round answer and the nudge are BOTH durable, so a resumed
    // drive reloads exactly the conversation the model had.
    let saved = saved.lock().unwrap();
    assert!(
        saved.iter().any(|message| message
            .text_content()
            .contains("Your declared plan is still open")),
        "the nudge must be persisted for resume/compaction"
    );
    assert!(
        saved.iter().any(|message| message
            .text_content()
            .contains("publishing was not requested")),
        "the quiet-round answer it answers must be persisted beside it"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::AdvisoryStarted {
                kind: leveler_agent::AdvisoryKind::CloseoutNudge(
                    leveler_agent::closeout::CloseoutReason::PlanUnresolved
                )
            }
        )),
        "the extra round is attributed to the plan closeout, not to a bare retry"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::RuntimeInjection { kind, forces_continuation: true, .. }
                if kind == "closeout_plan_unresolved"
        )),
        "the injection is machine-classifiable: {events:?}"
    );
    // The runtime never touches the plan: the final table is the one the model
    // sent, open step included.
    let final_plan = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("the plan the model declared is preserved");
    assert!(final_plan.iter().all(|step| step.status == "completed"));
    std::fs::remove_dir_all(&dir).ok();
}

/// A step that is no longer needed is resolved by rewording the plan, not by
/// pretending it happened: the continuation must let the model drop it and end.
#[tokio::test]
async fn chat_ends_when_the_model_adjusts_its_plan_instead_of_doing_the_step() {
    let dir = plan_freshness_dir("plan-adjusted", 42);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        edit_call("e1", 0),
        assistant_text("implementation is done; publishing was not requested"),
        plan_call("p2", &[("implement", "completed")]),
        assistant_text("done — publishing was not part of this request"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "implement only; publishing is not requested this time",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        5,
        "a reworded plan ends the turn on the next quiet round"
    );
    let final_plan = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .unwrap();
    // The current declaration replaces the whole list. The event sequence
    // retains the original declaration without inventing abandonment.
    assert_eq!(final_plan.len(), 1);
    assert_eq!(final_plan[0].step, "implement");
    assert_eq!(final_plan[0].status, "completed");
    assert!(leveler_agent::PlanState { steps: final_plan }.is_fully_completed());
    let declarations: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps),
            _ => None,
        })
        .collect();
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0][1].step, "publish");
    assert_eq!(declarations[0][1].status, "pending");
    assert!(
        !runtime
            .recorded_requests()
            .last()
            .unwrap()
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolResult { result }
                if result.content.contains("[plan]")))
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The other half: when the user did NOT pause ("do it all, do not stop"), a
/// model that claims it needs confirmation is still held to its own open plan.
#[tokio::test]
async fn a_model_claimed_confirmation_does_not_stop_an_authorized_task() {
    let dir = plan_freshness_dir("model-claimed-pause", 48);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[
                ("阶段 1：实现接口", "in_progress"),
                ("阶段 2：补测试并运行 verify.sh", "pending"),
            ],
        ),
        edit_call("e1", 0),
        plan_call(
            "p2",
            &[
                ("阶段 1：实现接口", "completed"),
                ("阶段 2：补测试并运行 verify.sh", "pending"),
            ],
        ),
        assistant_text("阶段 1 完成了。下一步需要你确认后才能继续阶段 2。"),
        // The harness rejects the self-declared boundary and the model resumes
        // with real work.
        edit_call("e2", 1),
        plan_call(
            "p3",
            &[
                ("阶段 1：实现接口", "completed"),
                ("阶段 2：补测试并运行 verify.sh", "completed"),
            ],
        ),
        assistant_text("两个阶段都已完成并验证。"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "请一次做完两个阶段，中间不要停下来等我确认。",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        7,
        "the model's own confirmation claim buys no stop"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::AdvisoryStarted {
                kind: leveler_agent::AdvisoryKind::CloseoutNudge(
                    leveler_agent::closeout::CloseoutReason::PlanUnresolved
                )
            }
        )),
        "the open plan still drives one honest continuation: {events:?}"
    );
    let final_plan = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("the plan is preserved");
    assert!(final_plan.iter().all(|step| step.status == "completed"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Ignoring the continuation is bounded: the no-progress guard ends the turn as
/// `Answered` (never as a success, never as a loop).
#[tokio::test]
async fn an_open_plan_cannot_keep_a_chat_turn_alive_forever() {
    let dir = plan_freshness_dir("plan-loop", 44);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        assistant_text("implemented"),
        assistant_text("implemented"),
        assistant_text("implemented"),
        assistant_text("implemented"),
        assistant_text("implemented"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    let outcome = executor
        .run(
            "implement and publish",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests().len();
    assert!(
        (2..=4).contains(&requests),
        "the continuation is bounded by the no-progress guard, got {requests} rounds"
    );
    assert_eq!(
        runtime
            .recorded_requests()
            .last()
            .unwrap()
            .messages
            .iter()
            .filter(|message| message
                .text_content()
                .contains("Your declared plan is still open"))
            .count(),
        2,
        "exactly the no-progress bound, then the turn ends"
    );
    let reminders = runtime
        .recorded_requests()
        .last()
        .unwrap()
        .messages
        .iter()
        .filter(|message| {
            message
                .text_content()
                .contains("Your declared plan is still open")
        })
        .count();
    assert!(
        reminders <= 2,
        "the turn ends instead of re-issuing the same reminder: {reminders}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A plan the model already completed buys no continuation: 100% is the normal
/// quiet end, exactly as before.
#[tokio::test]
async fn a_completed_plan_adds_no_closeout_round() {
    let dir = plan_freshness_dir("plan-complete", 45);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call("p1", &[("implement", "completed")]),
        edit_call("e1", 0),
        assistant_text("implemented"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let outcome = executor
        .run(
            "implement it",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "a fully completed plan needs no continuation"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// An ordinary question carries no plan, so nothing about closeout changes.
#[tokio::test]
async fn an_ordinary_chat_turn_still_ends_on_its_answer() {
    let dir = plan_freshness_dir("plan-absent", 46);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text(
        "it is a text editor",
    )]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let outcome = executor
        .run(
            "what is vi",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(runtime.recorded_requests().len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// A plan may grow mid-turn: the closeout reads the LAST declaration, so a step
/// added after the first table is exactly as binding as the original ones.
#[tokio::test]
async fn a_step_added_mid_turn_is_what_the_closeout_reads() {
    let dir = plan_freshness_dir("plan-grow", 50);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call("p1", &[("implement", "in_progress")]),
        edit_call("e1", 0),
        plan_call(
            "p2",
            &[
                ("implement", "completed"),
                ("add a regression test", "pending"),
            ],
        ),
        assistant_text("implemented"),
        plan_call(
            "p3",
            &[
                ("implement", "completed"),
                ("add a regression test", "completed"),
            ],
        ),
        assistant_text("implemented and covered"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let outcome = executor
        .run(
            "implement it and cover it",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        6,
        "the added step is honoured: one continuation, then the closed plan"
    );
    let nudge = requests[4]
        .messages
        .iter()
        .map(|message| message.text_content())
        .find(|text| text.contains("Your declared plan is still open"))
        .expect("the added step is the one named");
    assert!(nudge.contains("- add a regression test"), "{nudge}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The host-implicit single step is the harness's shell, not a promise the
/// model made: it can never buy a continuation.
#[tokio::test]
async fn a_host_implicit_plan_never_buys_a_continuation() {
    let dir = plan_freshness_dir("plan-implicit", 47);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("answered")]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_seeded_plan(
        leveler_coding_workflow::PlanState::host_implicit_single_step("do the thing"),
    );
    let outcome = executor
        .run(
            "do the thing",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        1,
        "the host shell is not the model's declaration"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Resume and compaction carry the same fact: the plan a resumed turn seeds
/// from is the model's declaration, so a resumed turn that goes quiet with it
/// still open gets the same ONE continuation — not a silent end.
#[tokio::test]
async fn a_resumed_turn_with_an_open_seeded_plan_gets_the_same_continuation() {
    let dir = plan_freshness_dir("plan-resume", 49);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let seeded = leveler_agent::PlanState::from_model_explicit(vec![leveler_agent::PlanStep {
        step: "verify".into(),
        status: "in_progress".into(),
        id: None,
        origin: leveler_agent::PlanOrigin::ModelExplicit,
    }])
    .unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("picked up where I left off"),
        plan_call("p1", &[("verify", "completed")]),
        assistant_text("verification finished"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_seeded_plan(seeded);
    let outcome = executor
        .run(
            "continue",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        3,
        "the resumed quiet round is answered with the plan fact, not ended"
    );
    assert!(requests[1].messages.iter().any(|message| {
        let text = message.text_content();
        text.contains("Your declared plan is still open") && text.contains("- verify")
    }));
    std::fs::remove_dir_all(&dir).ok();
}

/// A Goal outranks the plan list: the turn is bound to a lifecycle it must
/// resolve, so the injected fact is the goal one, not a second plan reminder.
#[tokio::test]
async fn goal_mode_keeps_the_goal_continuation_and_not_a_plan_one() {
    let dir = plan_freshness_dir("plan-goal", 48);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        assistant_text("implemented"),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "verification": {"passed": {"commands": [], "summary": ""}, "not_applicable": {"reason": "no executable check"}}
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let outcome = executor
        .run(
            "implement and publish",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_ne!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    let injections: Vec<String> = requests
        .iter()
        .flat_map(|request| request.messages.iter())
        .map(|message| message.text_content())
        .filter(|text| text.contains("Goal remains active"))
        .collect();
    assert!(
        !injections.is_empty(),
        "the goal continuation is what a goal turn gets"
    );
    assert!(
        !requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .any(|message| message
                .text_content()
                .contains("Your declared plan is still open")),
        "the plan list adds no second reminder inside a goal turn"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Goal completion no longer reads the plan at all: a stale declaration does
/// not refuse `update_goal`, and the plan's rows are neither required to be
/// completed nor rewritten by the runtime.
#[tokio::test]
async fn goal_completion_does_not_require_plan_reconciliation() {
    let dir = plan_freshness_dir("final-reconcile-goal", 43);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        edit_call("e1", 0),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "implemented only"}),
        ),
        // The resolution round carried no sentence, so the delivery round writes
        // the answer and no second reconciliation round is needed.
        assistant_text("implemented only"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "implement but do not publish",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert_eq!(
        runtime.requests.lock().unwrap().len(),
        4,
        "the first update_goal closes the goal; only the delivery round follows it"
    );
    assert!(events.iter().any(|event| {
        matches!(event, AgentEvent::ToolResult { id, is_error: false, .. } if id == "g1")
    }));
    assert!(
        !events.iter().any(|event| {
            matches!(event, AgentEvent::GoalIntercepted { kind, .. } if kind == "plan_unreconciled")
        }),
        "the retired gate must never intercept a stale plan"
    );
    let final_plan = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps),
            _ => None,
        })
        .unwrap();
    assert_eq!(final_plan[0].status, "in_progress");
    assert_eq!(final_plan[1].status, "pending");
    std::fs::remove_dir_all(&dir).ok();
}

/// Production semantics: a stale plan does not refuse `update_goal`. The plan
/// is still recorded and shown; only the completion authority is gone.
#[tokio::test]
async fn a_stale_plan_does_not_refuse_a_goal_completion() {
    let dir = plan_freshness_dir("gate-off-goal", 51);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        edit_call("e1", 0),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "implemented only"}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "implement but do not publish",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed);
    assert!(
        events.iter().any(|event| {
            matches!(event, AgentEvent::ToolResult { id, is_error: false, .. } if id == "g1")
        }),
        "the first update_goal must be accepted: {events:?}"
    );
    assert!(
        !events.iter().any(|event| {
            matches!(event, AgentEvent::GoalIntercepted { kind, .. } if kind == "plan_unreconciled")
        }),
        "the retired gate must not intercept: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::PlanUpdated { .. })),
        "plan persistence is independent of completion authority"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Freshness is still not an obligation: work done AFTER the plan was declared
/// buys no reconciliation round. (What the plan *declares* is another matter —
/// see `chat_continues_when_its_own_plan_is_still_open`.)
#[tokio::test]
async fn a_stale_plan_does_not_force_a_chat_closeout_round() {
    let dir = plan_freshness_dir("gate-off-chat", 53);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call("p1", &[("implement", "completed")]),
        edit_call("e1", 0),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "implement",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.requests.lock().unwrap().len(),
        3,
        "no plan-closeout round is bought for staleness alone"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A plan in the same assistant batch as a serial edit was authored before the
/// edit result existed. It is recorded as declared, and no freshness rule reads
/// it back.
#[tokio::test]
async fn same_batch_serial_work_then_plan_is_recorded_without_a_freshness_rule() {
    let dir = plan_freshness_dir("same-batch-serial", 47);
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call("p1", &[("implement", "in_progress")]),
        assistant_tool_calls(vec![
            (
                "e1",
                "replace",
                serde_json::json!({"path": "f0.txt", "old": "old 0", "new": "new 0"}),
            ),
            (
                "p2",
                "update_plan",
                serde_json::json!({"plan": [{"step": "implement", "status": "completed"}]}),
            ),
        ]),
        assistant_text("done"),
        plan_call("p3", &[("implement", "completed")]),
        assistant_text("done after observing the edit result"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        10,
    );
    let outcome = executor
        .run(
            "implement",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "no post-result reconciliation round is forced"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Parallel reads execute after the serial pass, so their same-batch plan is
/// necessarily pre-result. With no freshness rule, that is simply the plan.
#[tokio::test]
async fn same_batch_parallel_read_then_plan_is_recorded_without_a_freshness_rule() {
    let dir = plan_freshness_dir("same-batch-parallel", 53);
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call("p1", &[("investigate", "in_progress")]),
        assistant_tool_calls(vec![
            ("r1", "read", serde_json::json!({"path": "f0.txt"})),
            (
                "p2",
                "update_plan",
                serde_json::json!({"plan": [{"step": "investigate", "status": "completed"}]}),
            ),
        ]),
        assistant_text("done"),
        plan_call("p3", &[("investigate", "completed")]),
        assistant_text("done after observing the read result"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        10,
    );
    let outcome = executor
        .run(
            "investigate",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "no post-result reconciliation round is forced"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A goal that goes quiet gets ONE protocol repair, and it repairs the
/// protocol only.
///
/// The runtime can establish exactly one thing here: the goal-mode contract
/// says a run resolves through `update_goal`, and this round did not. It
/// cannot establish whether the task was conversational or an implementation,
/// whether the workspace deserves an audit, whether tests should run now, or
/// whether every requirement is proven — those are readings of the user's
/// intent, and they belong to the system prompt and the model, not to a
/// reminder the harness injects mid-turn.
#[tokio::test]
async fn a_quiet_goal_gets_one_protocol_repair_and_no_coaching() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-protocol-repair-{}",
        std::process::id() as u64 * 31 + 61
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("here is my answer"),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "answered"}),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true);
    let outcome = executor
        .run(
            "explain the retry policy",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Completed);

    let injected: Vec<String> = runtime
        .recorded_requests()
        .iter()
        .flat_map(|r| r.messages.iter())
        .filter(|m| m.role == Role::User)
        .map(|m| m.text_content())
        .collect();
    let repair = injected
        .iter()
        .find(|t| t.contains("update_goal"))
        .expect("the protocol repair must be injected");

    assert!(
        repair.contains("update_goal"),
        "it must name the call that resolves the goal: {repair}"
    );
    for banned in [
        "Conversational",
        "Implementation",
        "Follow-up",
        "PROVEN",
        "audit",
        "run them",
        "shrink",
        "<objective>",
    ] {
        assert!(
            !repair.contains(banned),
            "the repair must not coach the model on semantics (`{banned}`): {repair}"
        );
    }
    assert!(
        repair.len() < 400,
        "a protocol repair is short; this is a lecture ({} bytes): {repair}",
        repair.len()
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A model that will not resolve still cannot loop: the Goal continuation is
/// bounded by the consecutive no-progress guard, so after a fixed number of
/// quiet rounds the run ends on an honest mechanical terminal — no hidden
/// continuation, no second budget, no unbounded re-prompt.
#[tokio::test]
async fn a_goal_that_stays_unresolved_is_continued_then_stops_within_bound() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-quiet-stall-{}",
        std::process::id() as u64 * 31 + 25
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("still thinking 1"),
        assistant_text("still thinking 2"),
        assistant_text("still thinking 3"),
        assistant_text("still thinking 4"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_goal_mode(true);
    let mut advisories = 0usize;
    let outcome = executor
        .run(
            "do the work",
            &mut |e| {
                if matches!(e, AgentEvent::AdvisoryStarted { .. }) {
                    advisories += 1;
                }
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Stalled);
    assert_eq!(
        advisories, 2,
        "ProgressCaps::default() allows two continuations, then the bound stops the run"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "two continued rounds plus the round that proves the bound is spent"
    );
    assert_eq!(
        outcome.progress.no_progress_streak, 3,
        "two continuation ticks plus the stall tick: {:?}",
        outcome.progress
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Epoch command budget is seeded from ProgressLedger across continues.
#[tokio::test]
async fn epoch_command_budget_uses_seeded_cumulative_commands() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-cmd-budget-{}",
        std::process::id() as u64 * 31 + 26
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
        .trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_tool_call(
        "c1",
        "run_command",
        serde_json::json!({"program": "true", "args": []}),
    )]));
    let progress = leveler_coding_workflow::ProgressLedger {
        cumulative_commands: 2,
        ..Default::default()
    };
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_commands: Some(2),
        ..Default::default()
    })
    .with_seeded_progress(progress);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "run something",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    // Already at epoch command cap (2/2): the run_command must be refused.
    let refused = events.iter().any(|e| {
        matches!(
            e,
            AgentEvent::ToolResult {
                is_error: true,
                preview,
                ..
            } if preview.contains("command budget")
        )
    });
    assert!(
        refused || outcome.stop_reason == StopReason::BudgetExhausted,
        "seeded epoch commands must count toward max_commands; events={events:?} outcome={outcome:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// First drive runs shell tools; ledger must include those commands so a
/// second drive/resume with the same max_commands trips on the epoch total.
#[tokio::test]
async fn tool_phase_command_spend_survives_into_seeded_second_drive() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-cmd-epoch2-{}",
        std::process::id() as u64 * 31 + 27
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
        .trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Drive 1: one successful true command, then stop with text.
    let runtime1 = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        assistant_text("did one command"),
    ]));
    let ex1 = Executor::new(
        runtime1,
        registry.clone(),
        tool_context.clone(),
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_commands: Some(2),
        ..Default::default()
    });
    let out1 = ex1
        .run(
            "run a command",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        out1.progress.cumulative_commands >= 1,
        "tool-phase command must be on ledger after drive exit: {:?}",
        out1.progress
    );
    let after_first = out1.progress.cumulative_commands;

    // Drive 2: seed ledger; one more command should hit max_commands=2.
    let runtime2 = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c2",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        assistant_tool_call(
            "c3",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        assistant_text("should not need third"),
    ]));
    let mut events = Vec::new();
    let ex2 = Executor::new(
        runtime2,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_commands: Some(2),
        ..Default::default()
    })
    .with_seeded_progress(out1.progress);
    let out2 = ex2
        .run(
            "run more",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        out2.progress.cumulative_commands >= after_first,
        "second drive must keep/seed first-drive commands: first={after_first} second={:?}",
        out2.progress
    );
    let budget_hit = events.iter().any(|e| {
        matches!(
            e,
            AgentEvent::ToolResult {
                is_error: true,
                preview,
                ..
            } if preview.contains("command budget")
        )
    }) || out2.stop_reason == StopReason::BudgetExhausted;
    assert!(
        budget_hit,
        "epoch max_commands=2 must trip after first-drive spend+second drive tools; \
         first_cmds={after_first} final={:?} events={events:?}",
        out2.progress
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn complex_task_allows_readonly_explore_before_plan() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-explore-{}",
        std::process::id() as u64 * 31 + 23
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "hello\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "note.txt"})),
        assistant_tool_call(
            "c2",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "inspect", "status": "completed"},
                    {"step": "edit", "status": "in_progress"}
                ]
            }),
        ),
        assistant_text("done"),
        assistant_text("done"),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    executor
        .run(
            "1. inspect the note\n2. change something carefully",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let read_ok = events.iter().any(|e| {
        matches!(
            e,
            AgentEvent::ToolResult {
                id,
                is_error: false,
                ..
            } if id == "c1"
        )
    });
    assert!(read_ok, "read before plan must succeed; events={events:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Reading for as long as the evidence is still useful is the model's call.
/// The surface does not shrink, tool choice is never forced, and no advisory
/// appears telling it to write a plan (`docs/ARCHITECTURE.md` §1.1).
#[tokio::test]
async fn a_long_explore_keeps_the_whole_surface_and_earns_no_plan_advisory() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-nudge-{}",
        std::process::id() as u64 * 31 + 53
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "a.txt"})),
        assistant_tool_call("r2", "read", serde_json::json!({"path": "b.txt"})),
        assistant_tool_call("r3", "read", serde_json::json!({"path": "a.txt"})),
        assistant_tool_call("r4", "grep", serde_json::json!({"pattern": "a"})),
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({
                "plan": [
                    {"step": "inspect", "status": "completed"},
                    {"step": "edit", "status": "in_progress"},
                    {"step": "verify", "status": "pending"}
                ],
            }),
        ),
        assistant_text("done"),
        assistant_text("done"),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "1. inspect the implementation\n2. edit it\n3. verify the change",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered, "{outcome:?}");

    let requests = runtime.recorded_requests();
    assert!(requests.len() >= 5, "got {}", requests.len());

    for (i, req) in requests.iter().enumerate() {
        assert_eq!(
            req.tool_choice,
            ToolChoice::Auto,
            "request {i} must not force a tool: {req:?}"
        );
        let names: Vec<&str> = req.tools.iter().map(|t| t.name.as_str()).collect();
        for expected in [
            "read",
            "command",
            "find_symbol",
            "find_references",
            "update_plan",
            "edit",
        ] {
            assert!(
                names.contains(&expected),
                "request {i} lost {expected}: {names:?}"
            );
        }
    }

    // A task written as a numbered list used to be classified as multi-step
    // and earn an injected "this task may benefit from a plan" message. The
    // runtime no longer classifies the task, and injects nothing.
    let injected: Vec<&str> = runtime
        .recorded_requests()
        .iter()
        .flat_map(|r| r.messages.iter())
        .map(leveler_model::Message::text_content)
        .filter(|t| {
            t.contains("benefit from a structured plan") || t.contains("A plan is not required")
        })
        .map(|_| "nudge")
        .collect();
    assert!(injected.is_empty(), "no plan advisory may be injected");

    // The voluntary plan still lands.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, leveler_agent::AgentEvent::PlanUpdated { .. })),
        "a plan the model chose to write must still register"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// C2.3A: a text-only reply after explore rounds must NOT enter a forced
/// update_plan repair loop. The drive may close normally (Answered).
#[tokio::test]
async fn text_only_after_explore_does_not_force_plan_repair() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-text-no-repair-{}",
        std::process::id() as u64 * 31 + 59
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "a.txt"})),
        assistant_tool_call("r2", "read", serde_json::json!({"path": "b.txt"})),
        assistant_text("I have enough context to describe the code."),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );

    let outcome = executor
        .run(
            "1. inspect the implementation\n2. edit it\n3. verify the change",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Must not loop on forced plan repair: text-only ends the turn.
    assert_eq!(outcome.stop_reason, StopReason::Answered, "{outcome:?}");
    assert!(
        outcome.model_steps <= 4,
        "must not spin on plan repair; rounds={}",
        outcome.model_steps
    );
    let requests = runtime.recorded_requests();
    for (i, req) in requests.iter().enumerate() {
        assert_eq!(req.tool_choice, ToolChoice::Auto, "request {i}");
        assert!(
            req.tools.iter().any(|t| t.name == "read"),
            "request {i} must keep navigation tools"
        );
        assert!(
            req.tools.len() > 1,
            "request {i} must not be update_plan-only"
        );
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// F1 (HC-002 Run 2): a verification-class command the model ran through
/// `shell_command` really executed and really passed, but no command evidence
/// was recorded, so a `CommandSuccess` obligation could never be discharged and
/// correct work was refused. Evidence must follow the execution fact, not the
/// tool wrapper the model happened to pick.
#[cfg(any())]
#[tokio::test]
async fn shell_command_verification_is_recorded_as_command_evidence() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-shell-evidence-{}",
        std::process::id() as u64 * 37 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "m1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: notes.txt\n+one\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "v1",
            "shell_command",
            serde_json::json!({"cmd": "cargo --version"}),
        ),
        assistant_text("checked"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    executor
        .run(
            "add notes and verify",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ledger = last_ledger(&events).expect("a ledger update must be emitted");
    let fingerprint = leveler_coding_workflow::EvidenceLedger::normalize_command_fingerprint(
        "cargo",
        &["--version".to_string()],
    );
    assert!(
        fresh_successful_command(&ledger, &fingerprint),
        "shell_command execution of `cargo --version` must be fresh command evidence: {:?}",
        ledger.verifications
    );
    assert!(
        ledger
            .verifications
            .iter()
            .any(|v| v.tool_call_id == "v1" && v.exit_code == 0),
        "evidence must cite the real tool_call_id: {:?}",
        ledger.verifications
    );
    assert_eq!(
        ledger
            .verifications
            .iter()
            .filter(|v| v.command_fingerprint == fingerprint)
            .count(),
        1,
        "one execution must not be recorded twice: {:?}",
        ledger.verifications
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Control: the `run_command` wrapper keeps producing the same evidence, and a
/// mixed-wrapper `All` policy is satisfied only while BOTH stay fresh — a later
/// mutation invalidates them exactly as before.
#[cfg(any())]
#[tokio::test]
async fn mixed_command_wrappers_share_one_freshness_rule() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-mixed-wrappers-{}",
        std::process::id() as u64 * 37 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "m1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: notes.txt\n+one\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "v1",
            "shell_command",
            serde_json::json!({"cmd": "cargo --version"}),
        ),
        assistant_tool_call(
            "v2",
            "run_command",
            serde_json::json!({"program": "cargo", "args": ["--list"]}),
        ),
        assistant_text("checked"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    executor
        .run(
            "add notes and verify twice",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut ledger = last_ledger(&events).expect("a ledger update must be emitted");
    let shell_fp = leveler_coding_workflow::EvidenceLedger::normalize_command_fingerprint(
        "cargo",
        &["--version".to_string()],
    );
    let structured_fp = leveler_coding_workflow::EvidenceLedger::normalize_command_fingerprint(
        "cargo",
        &["--list".to_string()],
    );
    assert!(
        fresh_successful_command(&ledger, &shell_fp)
            && fresh_successful_command(&ledger, &structured_fp),
        "both wrappers must produce equivalent fresh evidence: {:?}",
        ledger.verifications
    );
    // §28: one later edit makes BOTH stale — shell evidence obeys the same
    // mutation-sequence rule as structured evidence.
    ledger.record_mutation("m2", "apply_patch", vec!["notes.txt".to_string()]);
    assert!(
        !fresh_successful_command(&ledger, &shell_fp)
            && !fresh_successful_command(&ledger, &structured_fp),
        "a later mutation must invalidate evidence from either wrapper"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A shell command that FAILED is not evidence: exit code, not wrapper, decides.
#[cfg(any())]
#[tokio::test]
async fn failed_shell_command_is_not_command_evidence() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-shell-nonzero-{}",
        std::process::id() as u64 * 37 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "m1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: notes.txt\n+one\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "v1",
            "shell_command",
            serde_json::json!({"cmd": "cargo --no-such-flag-here"}),
        ),
        assistant_text("failed"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    executor
        .run(
            "add notes and try a bad command",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ledger = last_ledger(&events).unwrap_or_default();
    assert!(
        ledger.verifications.is_empty(),
        "a non-zero command must not become command evidence: {:?}",
        ledger.verifications
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A non-verification command (`git status`) through either wrapper stays out
/// of the ledger: recording every shell call would hand `TestCoverage` a free
/// "something green ran" and weaken the policy it exists to enforce.
#[cfg(any())]
#[tokio::test]
async fn ordinary_shell_command_is_not_verification_evidence() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-shell-ordinary-{}",
        std::process::id() as u64 * 37 + 17
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "m1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: notes.txt\n+one\n*** End Patch"
            }),
        ),
        assistant_tool_call("v1", "shell_command", serde_json::json!({"cmd": "echo hi"})),
        assistant_text("looked"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    executor
        .run(
            "add notes and look around",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ledger = last_ledger(&events).unwrap_or_default();
    assert!(
        !ledger.has_fresh_successful_verify(),
        "an ordinary command must not count as a green check: {:?}",
        ledger.verifications
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The last EvidenceLedger the executor emitted.
/// Did this exact command run green over the tree as it stands? Answered
/// from the ledger's own record (mechanical: fingerprint + freshness).
#[cfg(any())]
fn fresh_successful_command(
    ledger: &leveler_coding_workflow::EvidenceLedger,
    fingerprint: &str,
) -> bool {
    let last_mut = ledger.last_mutation_seq();
    ledger.verifications.iter().any(|v| {
        v.exit_code == 0
            && v.after_mutation_seq >= last_mut
            && last_mut > 0
            && v.command_fingerprint == fingerprint
    })
}

#[cfg(any())]
fn last_ledger(events: &[AgentEvent]) -> Option<leveler_coding_workflow::EvidenceLedger> {
    events.iter().rev().find_map(|e| match e {
        AgentEvent::EvidenceLedgerUpdated { ledger } => Some(ledger.clone()),
        _ => None,
    })
}

/// Gate intercepts emit GoalIntercepted + EvidenceLedgerUpdated for persistence.
/// The runtime no longer re-compiles the user's goal into a "## Task contract"
/// block and injects it back. The user's own words reach the model once, as
/// the user wrote them: a parser that split prose on `Request:` / `Constraints:`
/// headers and re-emitted them was the runtime restating semantics it does not
/// own — and it guessed acceptance commands out of the result.
#[tokio::test]
async fn the_goal_text_is_not_reinterpreted_into_a_contract_block() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-contract-inject-{}",
        std::process::id() as u64 * 31 + 51
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("ok")]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    );
    executor
        .run(
            "Request:\nfix auth timeout\nConstraints:\ndo not change public API\n",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let reqs = runtime.recorded_requests();
    assert!(!reqs.is_empty());
    let all: String = reqs[0]
        .messages
        .iter()
        .map(|m| m.text_content())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !all.contains("## Task contract"),
        "no re-compiled contract block may be injected: {all}"
    );
    let user_joined: String = reqs[0]
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.text_content())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        user_joined.contains("do not change public API"),
        "the user's own text still reaches the model verbatim: {user_joined}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Chat multi-turn: objective is the LATEST user message, not the first.
#[tokio::test]
async fn chat_second_message_rebinds_objective() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-obj-{}",
        std::process::id() as u64 * 17 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("docs updated")]));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    );
    let prior = vec![
        Message::text(Role::System, "sys"),
        Message::text(Role::User, "how many uncommitted files?"),
        Message::text(Role::Assistant, "about 66"),
    ];
    let mut events = Vec::new();
    let outcome = executor
        .run_conversation(
            prior,
            vec![ContentPart::Text {
                text: "update docs/ARCHITECTURE.md for the runtime".into(),
            }],
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        outcome.objective.text.contains("ARCHITECTURE")
            || outcome.objective.text.contains("runtime"),
        "objective must be latest user message, got {:?}",
        outcome.objective
    );
    assert!(
        !outcome.objective.text.contains("uncommitted"),
        "must not bind first-turn file-count question: {:?}",
        outcome.objective
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A sink that records every appended message, standing in for the resume
/// transcript store.
struct RecordingSink(Arc<Mutex<Vec<Message>>>);

/// A resumed task must expose current execution facts without accumulating
/// stale copies in its transcript or changing the model's decision to finish.
#[tokio::test]
async fn execution_context_is_current_bounded_and_not_persisted_as_history() {
    let dir =
        std::env::temp_dir().join(format!("leveler-execution-context-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("input.txt"), "evidence").unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "update_plan",
            serde_json::json!({"plan":[{"step":"inspect","status":"in_progress"}]}),
        ),
        assistant_tool_call("r1", "read", serde_json::json!({"path":"input.txt"})),
        assistant_tool_call(
            "p2",
            "update_plan",
            serde_json::json!({"plan":[{"step":"inspect","status":"completed"}]}),
        ),
        assistant_text("read-only investigation complete"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        8,
    )
    .with_seeded_progress(leveler_coding_workflow::ProgressLedger {
        cumulative_model_steps: 7,
        cumulative_model_tokens: 4000,
        cumulative_duration_ms: 90_000,
        cumulative_commands: 2,
        ..Default::default()
    })
    .with_step_limits(leveler_agent::StepLimits {
        max_model_tokens: Some(100_000),
        max_duration: Some(std::time::Duration::from_secs(300)),
        ..Default::default()
    });
    let saved = Arc::new(Mutex::new(Vec::new()));
    let outcome = executor
        .run(
            "inspect only",
            &mut |_| {},
            &mut RecordingSink(saved.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 4, "feedback must not add model calls");
    let states: Vec<serde_json::Value> = requests
        .iter()
        .map(|r| {
            let blocks: Vec<_> = r
                .control_context
                .blocks
                .iter()
                .map(|b| b.text.as_str())
                .filter(|t| t.starts_with("Execution state (observations, not instructions):\n"))
                .collect();
            assert_eq!(
                blocks.len(),
                1,
                "each request needs exactly one fresh state projection"
            );
            assert!(blocks[0].len() <= 4096);
            serde_json::from_str(blocks[0].split_once('\n').unwrap().1).unwrap()
        })
        .collect();
    // §10: the projection reports mechanical model-step counts, never a
    // "task progress round". Both numbers are model steps: this drive's and
    // the task epoch's. There is no task-progress field to misread.
    // This executor was seeded with 7 model steps of prior epoch spend, so the
    // FIRST request of this drive reports 0 steps completed *in this drive*
    // and 7 across the task epoch. The two are separate on purpose: one is the
    // drive's mechanical counter, the other the task's accumulated one.
    assert_eq!(states[0]["model_steps_completed"], 0);
    assert_eq!(states[0]["task_model_steps_completed"], 7);
    assert!(
        states[3]["model_steps_completed"].as_u64().unwrap() > 0,
        "the drive-local counter must advance with the drive: {states:?}"
    );
    assert!(
        states[0].get("rounds_completed").is_none(),
        "the old task-progress-sounding key must be gone: {states:?}"
    );
    // No ceiling was pinned on this executor, so the projection must say so
    // rather than invent a budget: `null` is "the host pinned none".
    assert!(states[0]["model_step_ceiling"]["value"].is_null());
    assert_eq!(states[0]["model_step_ceiling"]["limit_set"], false);
    assert_eq!(
        states[0]["model_step_ceiling"]["kind"],
        "mechanical_safety_breaker"
    );
    // The projection states mechanical facts only: it never hands the model a
    // "remaining budget" it did not compute, which would read as an
    // instruction to converge.
    assert!(
        states[0].get("model_steps_remaining").is_none(),
        "no fabricated remaining-budget field: {states:?}"
    );
    assert_eq!(states[0]["model_tokens"]["spent"], 4000);
    assert_eq!(states[0]["model_tokens"]["limit"], 100_000);
    assert!(states[0]["elapsed_ms"].as_u64().unwrap() >= 90_000);
    assert_eq!(states[0]["duration_limit_ms"], 300_000);
    assert_eq!(states[0]["commands_executed"], 2);
    assert_eq!(states[1]["declared_plan"]["completed"], 0);
    assert_eq!(states[1]["declared_plan"]["active"][0], "inspect");
    assert_eq!(states[3]["declared_plan"]["completed"], 1);
    assert!(states[3]["model_tokens"]["spent"].as_u64().unwrap() > 4000);
    assert!(
        !saved.lock().unwrap().iter().any(|m| m
            .text_content()
            .starts_with("Execution state (observations, not instructions):\n")),
        "a projection must not become another durable truth source"
    );
    drop(executor);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Cumulative spend, the model's context capacity, configured resource caps
/// and mechanical safety breakers are four different facts. The projection
/// must name each one so cumulative usage cannot read as an exhausted budget,
/// and a missing cap cannot read as an invented quota.
#[tokio::test]
async fn execution_state_separates_cumulative_usage_caps_and_mechanical_breakers() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("done")]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(
            Workspace::new(dir.path()).unwrap(),
            PermissionProfile::Assisted,
        )
        .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        8,
    )
    .with_seeded_progress(leveler_coding_workflow::ProgressLedger {
        cumulative_model_steps: 7,
        cumulative_model_tokens: 4000,
        cumulative_duration_ms: 90_000,
        cumulative_commands: 2,
        ..Default::default()
    })
    .with_context_window(131_072);
    executor
        .run(
            "inspect only",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = runtime.recorded_requests();
    let block = requests[0]
        .control_context
        .blocks
        .iter()
        .find(|block| block.name == "execution_state")
        .expect("every request carries the execution state")
        .text
        .clone();
    let state: serde_json::Value = serde_json::from_str(block.split_once('\n').unwrap().1).unwrap();

    // Cumulative usage across the task epoch, explicitly not an allowance.
    assert_eq!(state["model_tokens"]["spent"], 4000);
    assert_eq!(state["model_tokens"]["kind"], "cumulative_usage");
    assert_eq!(state["model_tokens"]["limit"], serde_json::Value::Null);
    assert_eq!(state["model_tokens"]["limit_set"], false);

    // The context capacity is a model fact, separate from any budget.
    assert_eq!(state["context"]["context_window"], 131_072);
    assert_eq!(state["context"]["context_window_set"], true);

    // The step bound is a mechanical breaker, not a task budget; no cap was
    // pinned for this run, and the projection says so instead of implying one.
    assert_eq!(
        state["model_step_ceiling"]["value"],
        serde_json::Value::Null
    );
    assert_eq!(state["model_step_ceiling"]["limit_set"], false);
    assert_eq!(
        state["model_step_ceiling"]["kind"],
        "mechanical_safety_breaker"
    );

    // Real configured limits are labeled as such, and absent ones as absent.
    assert_eq!(state["duration_limit_set"], false);
    assert_eq!(state["cost_usd_micros"]["limit_set"], false);
    // What the numbers mean is stated once by the system contract. Repeating
    // it inside the uncached trailing observation would pay that prose on
    // every request.
    assert!(
        state.get("budget_facts").is_none(),
        "the observation carries numbers, not a second copy of their meaning: {state:?}"
    );
    assert!(
        state.get("model_steps_remaining").is_none(),
        "no fabricated remaining-budget field: {state:?}"
    );
}

#[async_trait]
impl leveler_agent::TranscriptSink for RecordingSink {
    async fn append(&mut self, messages: &[Message]) -> Result<(), leveler_engine::PortError> {
        self.0.lock().unwrap().extend_from_slice(messages);
        Ok(())
    }
}

#[tokio::test]
async fn execution_context_bounds_large_declared_plans() {
    let dir =
        std::env::temp_dir().join(format!("leveler-context-large-plan-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text("No change needed."),
        assistant_text("No change needed."),
    ]));
    let plan = leveler_coding_workflow::PlanState {
        steps: (0..100)
            .map(|_| leveler_coding_workflow::PlanStep {
                step: "\0".repeat(10_000),
                status: "in_progress".into(),
                id: None,
                origin: leveler_coding_workflow::PlanOrigin::ModelExplicit,
            })
            .collect(),
    };
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        2,
    )
    .with_seeded_plan(plan);
    executor
        .run(
            "inspect",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = runtime.recorded_requests();
    let block = requests[0]
        .control_context
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .find(|t| t.starts_with("Execution state (observations, not instructions):\n"))
        .unwrap();
    assert!(
        block.len() <= 4096,
        "a large plan must not flood each request: {} bytes",
        block.len()
    );
    let state: serde_json::Value = serde_json::from_str(block.split_once('\n').unwrap().1).unwrap();
    assert_eq!(state["declared_plan"]["total"], 100);
    assert_eq!(state["declared_plan"]["active_omitted"], 97);
    assert_eq!(state["model_tokens"]["limit"], serde_json::Value::Null);
    assert_eq!(state["cost_usd_micros"]["spent"], serde_json::Value::Null);
    drop(executor);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Cancelling mid-way through a serial tool batch must not erase the work that
/// already happened in that batch: the completed calls' results are committed
/// to the transcript (paired with their tool_use), the remaining calls are
/// refused in place, and the epoch spend (commands run) is flushed — all
/// before `Cancelled` surfaces. Otherwise resume sees a model that "never ran"
/// tools whose side effects are already on disk, and the ledger under-counts.
#[tokio::test]
async fn cancel_mid_serial_batch_commits_completed_results_and_spend() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-cancel-batch-{}",
        std::process::id() as u64 * 89 + 41
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // One round, two serial commands. Cancel fires the moment the first
    // command's result is observed, so it lands before/while the second runs.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_calls(vec![
            (
                "c1",
                "run_command",
                serde_json::json!({"program": "echo", "args": ["first-done"]}),
            ),
            (
                "c2",
                "run_command",
                serde_json::json!({"program": "echo", "args": ["second"]}),
            ),
        ]),
        assistant_text("never requested"),
    ]));

    let token = CancellationToken::new();
    let cancel = token.clone();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink(transcript.clone());
    let mut events: Vec<AgentEvent> = Vec::new();

    let result = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "run both commands",
        &mut |e| {
            if let AgentEvent::ToolResult { id, .. } = &e
                && id == "c1"
            {
                cancel.cancel();
            }
            events.push(e);
        },
        &mut sink,
        token,
    )
    .await;

    assert!(
        matches!(result, Err(AgentError::Cancelled)),
        "user cancel must surface as Cancelled: {result:?}"
    );

    // The first command ran before the cancel: its spend must be flushed into
    // a ProgressUpdated ledger, not silently dropped.
    let max_commands = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ProgressUpdated { ledger } => Some(ledger.cumulative_commands),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    assert!(
        max_commands >= 1,
        "cancel must not drop the completed command's spend; max_commands={max_commands} events={events:?}"
    );

    // And its result must be persisted, paired with the assistant tool calls,
    // so a resumed session knows what already executed. Don't assert on the
    // command's stdout ("first-done"): the test sandbox (seatbelt / AppContainer)
    // can block `echo` on macOS and Windows, making its output unreliable. The
    // stable invariant is that cancel fires only AFTER c1's result is observed,
    // so c1 always completes on its own — success or sandbox error — and is
    // never a cancellation result. (c2, by contrast, is cut short: whether it
    // gets the deny_call refusal or a process-level cancel depends on timing,
    // so we only assert c2 is paired at all, not its content.)
    let messages = transcript.lock().unwrap();
    let c1_persisted = messages.iter().any(|m| {
        m.content.iter().any(|p| {
            matches!(
                p,
                ContentPart::ToolResult { result }
                    if result.call_id.as_str() == "c1"
                        && !result.content.contains("cancelled")
            )
        })
    });
    assert!(
        c1_persisted,
        "the completed call's result must be committed to the transcript before Cancelled \
         and must be its own completion, not a cancellation; persisted messages: {messages:?}"
    );
    // Every tool_use must have a paired result — the cut-short second call is
    // refused/cancelled in place, never left dangling.
    let c2_persisted = messages.iter().any(|m| {
        m.content.iter().any(
            |p| matches!(p, ContentPart::ToolResult { result } if result.call_id.as_str() == "c2"),
        )
    });
    assert!(
        c2_persisted,
        "the unfinished call must get a paired result so the transcript stays paired; \
         persisted messages: {messages:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A round in which every tool call was refused by a guard (budget, write
/// allowlist, permission) is NOT progress. Repeated all-refused rounds feed the
/// no-progress streak and hard-stop the turn — otherwise a model re-issuing the
/// same guarded call spins forever under `UntilTerminal`.
///
/// This is a lifecycle bound and it is unconditional: no policy flag switches
/// it off, because a safety boundary is not an experiment.
#[tokio::test]
async fn all_denied_rounds_count_as_no_progress_and_hard_stop() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-denied-rounds-{}",
        std::process::id() as u64 * 97 + 43
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/out.md"), "keep me\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The same out-of-scope write asks each round. The approver refuses it
    // before execution, so no round makes progress.
    let blocked = || {
        assistant_tool_call(
            "c1",
            "write",
            serde_json::json!({"path": "docs/out.md", "content": "changed\n"}),
        )
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        blocked(),
        blocked(),
        blocked(),
        blocked(),
        blocked(),
        blocked(),
        assistant_text("should not reach"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_write_allowlist(Some(vec!["src".to_string()]))
    .with_approver(Arc::new(AutoDeny));

    let outcome = executor
        .run(
            "rewrite the docs",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome.stop_reason,
        StopReason::Incomplete,
        "all-refused rounds must hard-stop as no progress, not run the script dry: {outcome:?}"
    );
    assert!(
        outcome
            .stop_detail
            .as_deref()
            .is_some_and(|d| d.contains("no-progress")),
        "expected the no-progress stop detail, got {:?}",
        outcome.stop_detail
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("docs/out.md")).unwrap(),
        "keep me\n"
    );

    std::fs::remove_dir_all(&dir).ok();
}

fn goal_full_access(dir: &std::path::Path, runtime: Arc<MockRuntime>, steps: u32) -> Executor {
    let workspace = Workspace::new(dir).unwrap();
    let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
        .trust_all_definitions_for_tests();
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        steps,
    )
    .with_goal_mode(true)
}

fn passed_goal(id: &str, detail: &str) -> ModelResponse {
    assistant_tool_call(
        id,
        "update_goal",
        serde_json::json!({
            "status": "complete",
            "summary": "done",
            "verification": {"status": "passed", "detail": detail}
        }),
    )
}

/// Three consecutive citation refusals are the recovery bound. The turn
/// stops Incomplete with that reason, and does not keep calling the model.
#[tokio::test]
async fn goal_gate_recovery_stops_after_repeated_citation_refusals() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-recovery-bound-{}",
        std::process::id() as u64 * 43 + 3
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = || passed_goal("g", "go test ./...");
    let runtime = Arc::new(MockRuntime::new(vec![
        bad(),
        bad(),
        bad(),
        bad(),
        bad(),
        assistant_text("should not be requested"),
    ]));
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the bound stops the turn; it does not exhaust the script");

    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    assert_ne!(outcome.stop_reason, StopReason::Completed);
    let detail = outcome.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("the goal gate refused"),
        "the incomplete reason must name the exhausted recovery: {detail}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "three citation-only rounds are the bound; a fourth must not run"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A round that mixes a citation refusal with a call the runtime refuses
/// before execution is still not progress. If the mixed round looked like
/// progress, both counts would reset and a model that puts the two in one
/// batch could re-issue them until the script ran dry.
#[tokio::test]
async fn a_mixed_citation_and_denial_round_is_not_progress() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-mixed-refusal-{}",
        std::process::id() as u64 * 43 + 9
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/out.md"), "keep me\n").unwrap();

    // Every round: one write the allowlist refuses before it runs and one
    // completion whose citation never matched a recorded command.
    let mixed = || {
        assistant_tool_calls(vec![
            (
                "w1",
                "write",
                serde_json::json!({"path": "docs/out.md", "content": "changed\n"}),
            ),
            (
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "done",
                    "verification": {"status": "passed", "detail": "echo nope"}
                }),
            ),
        ])
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        mixed(),
        mixed(),
        mixed(),
        mixed(),
        mixed(),
        assistant_text("should not be requested"),
    ]));

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let outcome = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_write_allowlist(Some(vec!["src".to_string()]))
    .with_approver(Arc::new(AutoDeny))
    .with_goal_mode(true)
    .run(
        "do the task",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("the no-progress bound stops the turn; it does not exhaust the script");

    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    assert_ne!(outcome.stop_reason, StopReason::Completed);
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "a mixed refusal round counts toward the citation bound: \
         three of them stop the turn instead of draining the script"
    );
    let detail = outcome.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("the goal gate refused"),
        "the incomplete reason must name the exhausted bound: {detail}"
    );
    assert_eq!(
        outcome.progress.no_progress_streak, 0,
        "a correctable citation is not a denial streak: {outcome:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("docs/out.md")).unwrap(),
        "keep me\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A round that executes a tool is progress and resets the recovery count,
/// so three citation refusals spread across a working turn are not a bound
/// trip — the count measures consecutive stalled rounds, not lifetime
/// mistakes.
#[tokio::test]
async fn executed_work_resets_the_verification_recovery_count() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-mixed-recovery-{}",
        std::process::id() as u64 * 43 + 11
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    let recorded = format!("{} --version", env!("CARGO"));

    let citation = || passed_goal("g", "echo nope");
    let check = || {
        assistant_tool_call(
            "r",
            "run_command",
            serde_json::json!({"program": env!("CARGO"), "args": ["--version"]}),
        )
    };
    // refusal, real work, refusal, real work, refusal, then the corrected
    // citation. Without the reset the third refusal would stop the turn.
    let runtime = Arc::new(MockRuntime::new(vec![
        citation(),
        check(),
        citation(),
        check(),
        citation(),
        passed_goal("g6", &recorded),
    ]));

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
        .trust_all_definitions_for_tests();
    let outcome = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_goal_mode(true)
    .run(
        "do the task",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("executed work between refusals keeps the turn alive");

    assert_eq!(
        outcome.stop_reason,
        StopReason::Completed,
        "a refusal round between working rounds is recoverable: {outcome:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        7,
        "every scripted round ran (plus the delivery round); the bound did not fire"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Two refusals are not the end. Citing the command the runtime actually
/// recorded completes the goal.
#[tokio::test]
async fn goal_gate_recovery_accepts_the_recorded_command_after_two_refusals() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-recovery-cite-{}",
        std::process::id() as u64 * 43 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let recorded = format!("{} --version", env!("CARGO"));
    let mut events = Vec::new();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": env!("CARGO"), "args": ["--version"]}),
        ),
        passed_goal("g1", "echo nope"),
        passed_goal("g2", "echo nope"),
        passed_goal("g3", &recorded),
    ]));
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .run(
            "do the task",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a corrected citation completes");

    assert_eq!(
        outcome.stop_reason,
        StopReason::Completed,
        "citing the recorded command after two refusals must complete: {outcome:?}"
    );
    // Four work rounds plus the delivery round after the textless resolution.
    assert_eq!(runtime.recorded_requests().len(), 5);
    let refusals = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AgentEvent::GoalIntercepted { kind, .. } if kind == "verification_refused"
            )
        })
        .count();
    assert_eq!(refusals, 2, "both bad citations are refused: {events:?}");
    let requests = runtime.recorded_requests();
    let correction = &requests[2];
    assert!(
        correction.messages.iter().any(|message| {
            message.role == Role::Tool
                && message.content.iter().any(|part| {
                    matches!(
                        part,
                        ContentPart::ToolResult { result }
                            if result.is_error && result.content.contains("never ran")
                    )
                })
        }),
        "the refusal must reach the model as a tool error"
    );
    assert!(
        correction.messages.iter().all(|message| {
            message.role != Role::User
                || message.content.iter().all(|part| match part {
                    ContentPart::Text { text } => !text.contains("never ran"),
                    _ => true,
                })
        }),
        "the refusal must not be disguised as a user message"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// After two citation refusals the model may run the check again and cite
/// that new command.
#[tokio::test]
async fn goal_gate_recovery_accepts_a_rerun_after_two_refusals() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-recovery-rerun-{}",
        std::process::id() as u64 * 43 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let recorded = format!("{} --version", env!("CARGO"));
    let rerun = || {
        assistant_tool_call(
            "c",
            "run_command",
            serde_json::json!({"program": env!("CARGO"), "args": ["--version"]}),
        )
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        rerun(),
        passed_goal("g1", "echo nope"),
        passed_goal("g2", "echo nope"),
        rerun(),
        passed_goal("g3", &recorded),
    ]));
    let outcome = goal_full_access(&dir, runtime, 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("re-running the check completes");
    assert_eq!(
        outcome.stop_reason,
        StopReason::Completed,
        "a command run after the refusals must be citable: {outcome:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A passing claim over a command that failed cannot close the goal, including
/// a later `not_applicable`.
#[tokio::test]
async fn goal_gate_recovery_does_not_accept_a_failed_check_as_passed() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-recovery-fail-{}",
        std::process::id() as u64 * 43 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("verify.sh"), "exit 1\n").unwrap();
    let cited = "/bin/sh ./verify.sh";
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "v1",
            "run_command",
            serde_json::json!({
                "program": "/bin/sh",
                "args": ["./verify.sh"]
            }),
        ),
        passed_goal("g1", cited),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "ignore the failure",
                "verification": {"status": "not_applicable", "detail": "treat it as done"}
            }),
        ),
        assistant_tool_call(
            "g3",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "the check fails"}),
        ),
    ]));
    let outcome = goal_full_access(&dir, runtime, 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a failed check resolves as blocked, not as an error");
    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert_ne!(outcome.stop_reason, StopReason::Completed);
    std::fs::remove_dir_all(&dir).ok();
}

/// A subcommand of a compound shell command is refused. Citing the recorded
/// script, after a second refusal, completes.
#[cfg(unix)]
#[tokio::test]
async fn goal_gate_recovery_accepts_the_full_shell_command_after_a_subcommand_citation() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-recovery-shell-{}",
        std::process::id() as u64 * 43 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let recorded = format!("{} --version; echo marker", env!("CARGO"));
    let subcommand = format!("{} --version", env!("CARGO"));
    let mut events = Vec::new();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("s1", "shell_command", serde_json::json!({"cmd": recorded})),
        passed_goal("g1", &subcommand),
        passed_goal("g2", &subcommand),
        passed_goal("g3", &recorded),
    ]));
    let outcome = goal_full_access(&dir, runtime, 20)
        .run(
            "do the task",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("citing the full shell command completes");
    assert_eq!(
        outcome.stop_reason,
        StopReason::Completed,
        "the full recorded command must complete after the subcommand refusals: {outcome:?}"
    );
    let detail = events.iter().find_map(|event| match event {
        AgentEvent::GoalIntercepted { kind, detail } if kind == "verification_refused" => {
            Some(detail.clone())
        }
        _ => None,
    });
    let detail = detail.expect("the subcommand citation is refused");
    assert!(
        detail.contains(&recorded),
        "the refusal must name the recorded script: {detail}"
    );
    assert!(
        !detail.contains("never ran"),
        "the script did run: {detail}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

fn bad_citation(id: &str) -> ModelResponse {
    passed_goal(id, "go test ./...")
}

fn denied_goal_status(id: &str) -> ModelResponse {
    assistant_tool_call(
        id,
        "update_goal",
        serde_json::json!({"status": "later", "summary": "not a resolution"}),
    )
}

/// One verification refusal and one pre-execution refusal, nothing executed.
fn mixed_goal_refusal(verify_id: &str, denied_id: &str) -> ModelResponse {
    assistant_tool_calls(vec![
        (
            verify_id,
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "done",
                "verification": {"status": "passed", "detail": "go test ./..."}
            }),
        ),
        (
            denied_id,
            "update_goal",
            serde_json::json!({"status": "later", "summary": "not a resolution"}),
        ),
    ])
}

/// A citation refusal followed by a mixed round must keep the recovery count.
/// Treating the mixed round as progress would zero it, and the turn would
/// never reach the bound.
#[tokio::test]
async fn mixed_refusal_keeps_the_verification_recovery_count() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-mixed-keep-{}",
        std::process::id() as u64 * 43 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        bad_citation("g1"),
        mixed_goal_refusal("g2", "d2"),
        bad_citation("g3"),
        bad_citation("g4"),
        bad_citation("g5"),
        assistant_text("should not be requested"),
    ]));
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the recovery bound stops the turn");

    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    let detail = outcome.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("the goal gate refused"),
        "a mixed round must not replace the recovery stop: {detail}"
    );
    assert!(
        !detail.contains("no-progress"),
        "the verification bound is not the no-progress streak: {detail}"
    );
    assert_eq!(
        outcome.progress.no_progress_streak, 0,
        "verification recovery must not tick the denial streak: {outcome:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "citation, mixed, citation is the bound; a fourth must not run"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Two mixed rounds are still inside the verification bound. The no-progress
/// streak (two rounds) must not end a correctable citation early.
#[tokio::test]
async fn mixed_refusal_does_not_stop_on_the_no_progress_bound() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-mixed-early-{}",
        std::process::id() as u64 * 43 + 15
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        mixed_goal_refusal("g1", "d1"),
        mixed_goal_refusal("g2", "d2"),
        assistant_tool_call(
            "b",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "need a decision"}),
        ),
        assistant_text("should not be requested"),
    ]));
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("two mixed rounds stay recoverable");

    assert_eq!(
        outcome.stop_reason,
        StopReason::Blocked,
        "a correctable mixed refusal must not become Incomplete at the denial bound: {outcome:?}"
    );
    // Three work rounds plus the blocked resolution, which needs no delivery
    // round: nothing was completed to report.
    assert_eq!(runtime.recorded_requests().len(), 3);
    std::fs::remove_dir_all(&dir).ok();
}

/// A mixed round is not progress, so it must not clear a pre-execution streak.
/// Two pure denials still stop on that streak, with the mixed round between them.
#[tokio::test]
async fn mixed_refusal_does_not_clear_a_pre_execution_streak() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-mixed-streak-{}",
        std::process::id() as u64 * 43 + 17
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        denied_goal_status("d1"),
        mixed_goal_refusal("g2", "d2"),
        denied_goal_status("d3"),
        denied_goal_status("d4"),
        assistant_text("should not be requested"),
    ]));
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the denial streak still stops the turn");

    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    let detail = outcome.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("no-progress"),
        "pure pre-execution refusals keep their own stop: {detail}"
    );
    assert!(
        !detail.contains("the goal gate refused"),
        "a denial stop must not be reported as a citation failure: {detail}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "denial, mixed, denial is the no-progress bound"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A pre-execution goal refusal, with no verification refusal in the round,
/// still stops on the no-progress streak after two rounds.
#[tokio::test]
async fn a_pre_execution_goal_refusal_still_stops_on_the_no_progress_streak() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-pre-exec-{}",
        std::process::id() as u64 * 43 + 19
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        denied_goal_status("d1"),
        denied_goal_status("d2"),
        denied_goal_status("d3"),
        assistant_text("should not be requested"),
    ]));
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .run(
            "do the task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("two pre-execution refusals stop the turn");

    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    assert!(
        outcome
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("no-progress")),
        "expected the no-progress stop detail, got {:?}",
        outcome.stop_detail
    );
    assert_eq!(runtime.recorded_requests().len(), 2);
    std::fs::remove_dir_all(&dir).ok();
}

/// A nested goal drive has the same recovery bound as the top-level drive.
/// Its stop stays on that drive: the streak is not a parent ledger tick, and
/// the refusal stays a tool error.
#[tokio::test]
async fn goal_gate_recovery_stops_a_nested_drive() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-nested-bound-{}",
        std::process::id() as u64 * 43 + 21
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        bad_citation("g1"),
        bad_citation("g2"),
        bad_citation("g3"),
        bad_citation("g4"),
        bad_citation("g5"),
        assistant_text("should not be requested"),
    ]));
    let mut events = Vec::new();
    let outcome = goal_full_access(&dir, runtime.clone(), 20)
        .with_depth(1)
        .run(
            "do the delegated task",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a nested drive stops on the recovery bound");

    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    let detail = outcome.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("the goal gate refused"),
        "the nested stop must keep the recovery reason: {detail}"
    );
    assert_eq!(
        outcome.progress.no_progress_streak, 0,
        "a nested recovery stop must not look like a denial streak"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        3,
        "a nested drive must not spend its step window on the same citation"
    );
    let requests = runtime.recorded_requests();
    assert!(
        requests[2].messages.iter().all(|message| {
            message.role != Role::User
                || message.content.iter().all(|part| match part {
                    ContentPart::Text { text } => !text.contains("verification refused"),
                    _ => true,
                })
        }),
        "the recovery stop must not be written back as a user message"
    );
    assert!(
        events.iter().any(|event| {
            matches!(
                event,
                AgentEvent::GoalIntercepted { kind, .. } if kind == "verification_refused"
            )
        }),
        "the nested drive still reports the refusal as a gate event"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The nested bound still leaves room to cite the recorded command.
#[tokio::test]
async fn goal_gate_recovery_still_accepts_a_correction_from_a_nested_drive() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-goal-nested-correct-{}",
        std::process::id() as u64 * 43 + 23
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let recorded = format!("{} --version", env!("CARGO"));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": env!("CARGO"), "args": ["--version"]}),
        ),
        passed_goal("g1", "echo nope"),
        passed_goal("g2", "echo nope"),
        passed_goal("g3", &recorded),
    ]));
    let outcome = goal_full_access(&dir, runtime, 20)
        .with_depth(1)
        .run(
            "do the delegated task",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a nested drive can still correct a citation");
    assert_eq!(
        outcome.stop_reason,
        StopReason::Completed,
        "two refusals must not exhaust a nested drive: {outcome:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The all-refused rule covers `spawn_agent` guard rejections too: a round
/// whose only spawn call is refused (here an empty task) made no progress,
/// so repeated rounds must feed the no-progress streak and hard-stop rather
/// than spin until the step budget runs out.
#[tokio::test]
async fn refused_spawn_rounds_count_as_no_progress() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-spawn-refused-{}",
        std::process::id() as u64 * 89 + 21
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Every round re-issues a spawn the guard refuses before any agent
    // starts, so no round can make progress.
    let refused = || assistant_tool_call("c1", "spawn_agent", serde_json::json!({"task": ""}));
    let runtime = Arc::new(MockRuntime::new(vec![
        refused(),
        refused(),
        refused(),
        refused(),
        refused(),
        refused(),
        assistant_text("should not reach"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    );

    let outcome = executor
        .run(
            "delegate the work",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome.stop_reason,
        StopReason::Incomplete,
        "all-refused spawn rounds must hard-stop as no progress: {outcome:?}"
    );
    assert!(
        outcome
            .stop_detail
            .as_deref()
            .is_some_and(|d| d.contains("no-progress")),
        "expected the no-progress stop detail, got {:?}",
        outcome.stop_detail
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Gateways that never report streaming usage must not disable the token
/// budget: spend falls back to the transcript estimate, so `max_model_tokens`
/// still binds instead of silently never tripping.
#[tokio::test]
async fn token_budget_binds_when_the_gateway_reports_no_usage() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-zero-usage-{}",
        std::process::id() as u64 * 101 + 47
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..6 {
        std::fs::write(dir.join(format!("src/g{i}.rs")), "pub fn g() {}\n").unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // MockRuntime reports TokenUsage::default() (all zeros) for every round.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c0", "read", serde_json::json!({"path": "src/g0.rs"})),
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/g1.rs"})),
        assistant_tool_call("c2", "read", serde_json::json!({"path": "src/g2.rs"})),
        assistant_tool_call("c3", "read", serde_json::json!({"path": "src/g3.rs"})),
        assistant_tool_call("c4", "read", serde_json::json!({"path": "src/g4.rs"})),
        assistant_tool_call("c5", "read", serde_json::json!({"path": "src/g5.rs"})),
        assistant_text("finished everything"),
    ]));

    let outcome = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        // Tiny budget: the estimated transcript alone exceeds this by round 2.
        max_model_tokens: Some(100),
        ..Default::default()
    })
    .run(
        "read the files",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(
        outcome.stop_reason,
        StopReason::BudgetExhausted,
        "zero-usage gateway must not disable the token budget: {outcome:?}"
    );
    assert!(
        !outcome.final_text.contains("finished everything"),
        "the script must not run dry: {}",
        outcome.final_text
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `finish_reason: tool_calls` with no complete call is a provider/gateway
/// glitch, not a fatal condition: retry the round with feedback (bounded),
/// exactly like a parameter-level decode failure.
#[tokio::test]
async fn tool_calls_finish_without_calls_retries_instead_of_aborting() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-emptycalls-{}",
        std::process::id() as u64 * 103 + 49
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("", FinishReason::ToolCalls),
        assistant_text("recovered"),
    ]));

    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "do the thing",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("a tool_calls-without-calls glitch must not abort the turn");

    assert_eq!(outcome.final_text, "recovered");
    std::fs::remove_dir_all(&dir).ok();
}

/// `finish_reason: stop` alongside complete tool calls (some OpenAI-compatible
/// gateways do this) must execute the calls, not kill the turn.
#[tokio::test]
async fn empty_tool_calls_repair_stops_after_two_reissues() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished("", FinishReason::ToolCalls),
        assistant_text_finished("", FinishReason::ToolCalls),
        assistant_text_finished("", FinishReason::ToolCalls),
        assistant_text("must not be reached"),
    ]));
    let error = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(
            Workspace::new(dir.path()).unwrap(),
            PermissionProfile::Assisted,
        )
        .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "answer",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect_err("the third malformed response exhausts the repair episode");
    assert!(
        error.to_string().contains("no complete tool call"),
        "{error}"
    );
}

#[tokio::test]
async fn stop_finish_with_tool_calls_executes_the_calls() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-stopcalls-{}",
        std::process::id() as u64 * 107 + 51
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn here() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let stop_with_call = ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("c1"),
                    name: "read".to_string(),
                    arguments: serde_json::json!({"path": "src/lib.rs"}),
                },
            }],
            route: None,
        },
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        stop_with_call,
        assistant_text("read it"),
    ]));

    let mut events = Vec::new();
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "read the file",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("stop+tool_calls must be tolerated");

    let executed = events
        .iter()
        .any(|e| matches!(e, AgentEvent::ToolResult { id, is_error: false, .. } if id == "c1"));
    assert!(executed, "the call must actually run: {events:?}");
    assert_eq!(outcome.final_text, "read it");
    std::fs::remove_dir_all(&dir).ok();
}

/// `length` truncation while emitting a tool call: the partial call is never
/// executed, but the turn recovers with a "re-issue smaller" nudge instead of
/// aborting — text truncation already gets bounded continuations, and a
/// too-large apply_patch deserves the same second chance.
#[tokio::test]
async fn length_truncated_tool_call_recovers_with_a_smaller_reissue() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-lentool-{}",
        std::process::id() as u64 * 109 + 53
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let truncated_call = ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("big"),
                    name: "apply_patch".to_string(),
                    arguments: serde_json::json!({"patch": "*** Begin Patch (cut off"}),
                },
            }],
            route: None,
        },
        finish_reason: FinishReason::Length,
        usage: TokenUsage::default(),
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        truncated_call,
        assistant_tool_call("c2", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_text("done smaller"),
    ]));

    let mut events = Vec::new();
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "patch the file",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("a truncated tool call must be recoverable");

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolResult { id, .. } if id == "big")),
        "the truncated call must never execute: {events:?}"
    );
    assert_eq!(outcome.final_text, "done smaller");
    // §D: the truncated attempt and the smaller re-issue are two logical
    // requests, so they are two model steps — and still no resource budget.
    assert_eq!(
        outcome.model_steps, 3,
        "truncated attempt + re-issue + answer: {}",
        outcome.model_steps
    );
    assert!(outcome.budget_exhaustion.is_none(), "{outcome:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A non-goal turn whose answer is empty gets one "actually answer" nudge
/// before the loop accepts it — an empty `Answered` is indistinguishable from
/// a silent failure for the caller.
#[tokio::test]
async fn empty_answer_gets_one_nudge_before_answered() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-emptyans-{}",
        std::process::id() as u64 * 113 + 57
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text(""),
        assistant_text("the real answer"),
    ]));

    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "answer the question",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(
        outcome.final_text, "the real answer",
        "an empty answer must be nudged once, not silently accepted"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A closeout nudge must be observable and durable: surfaced as an
/// `AdvisoryStarted { CloseoutNudge }` event so the UI can label the extra
/// model round, and persisted to the transcript sink (premature summary +
/// injected nudge, in order) so an engine continuation reloads exactly the
/// context the model saw.
#[tokio::test]
async fn closeout_nudge_is_surfaced_and_persisted_for_resume() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-nudgepersist-{}",
        std::process::id() as u64 * 151 + 83
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n pub fn old() {}\n+pub fn added() {}\n*** End Patch"
            }),
        ),
        assistant_text("Done."), // quiet goal turn, no update_goal → nudge
        assistant_text("Final answer."),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the function"}),
        ),
    ]));

    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink(transcript.clone());
    let mut events: Vec<AgentEvent> = Vec::new();

    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    .run(
        "Add an `added` function to lib.rs",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(!outcome.final_text.is_empty());

    // 1. The nudge surfaces as a labeled advisory event.
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::AdvisoryStarted {
                kind: leveler_agent::AdvisoryKind::CloseoutNudge(
                    leveler_agent::closeout::CloseoutReason::GoalUnresolved
                )
            }
        )),
        "a closeout nudge must emit AdvisoryStarted(CloseoutNudge(..))"
    );

    // 2. The transcript holds the premature summary AND the injected nudge, in
    // order, so continuation reload sees what the model saw.
    let messages = transcript.lock().unwrap();
    let done_idx = messages
        .iter()
        .position(|m| m.role == Role::Assistant && m.text_content().contains("Done."));
    let nudge_idx = messages
        .iter()
        .position(|m| m.role == Role::User && m.text_content().contains("update_goal"));
    assert!(
        done_idx.is_some(),
        "the premature 'Done.' summary must be persisted for resume"
    );
    assert!(
        nudge_idx.is_some(),
        "the injected evidence nudge must be persisted for resume"
    );
    assert!(
        done_idx < nudge_idx,
        "summary must precede the nudge: {done_idx:?} vs {nudge_idx:?}"
    );
    drop(messages);
    std::fs::remove_dir_all(&dir).ok();
}

/// The round-limit exit is the last thing a drive does; it must still publish
/// the epoch spend it just synced. The final round's tool phase (its edits and
/// commands) lands in the ledger only on that exit, so skipping the
/// `ProgressUpdated` leaves every observer — TUI footer, event log, the next
/// turn's resume seed — one tool phase behind what the outcome reports.
#[tokio::test]
async fn round_limit_exit_publishes_the_final_epoch_spend() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-round-limit-progress-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let patch = "*** Begin Patch\n*** Update File: a.txt\n-old\n+new\n*** End Patch";
    // One round only: the edit happens in the final round's tool phase, after
    // the in-loop sync, so only the exit sync can account for it.
    let runtime = Arc::new(MockRuntime::new(vec![assistant_tool_call(
        "c1",
        "apply_patch",
        serde_json::json!({ "patch": patch }),
    )]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        1,
    );

    let mut events: Vec<AgentEvent> = Vec::new();
    let outcome = executor
        .run(
            "edit the file",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let last_published = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::ProgressUpdated { ledger } => Some(ledger.clone()),
            _ => None,
        })
        .expect("the drive must publish at least one ProgressUpdated");

    assert_eq!(
        last_published.cumulative_modified_files, outcome.progress.cumulative_modified_files,
        "the last published ledger must match the returned outcome; the exit \
         sync_epoch_progress was not followed by a ProgressUpdated"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ── phase 5: product policy is switchable; safety is not ─────────────────────

#[tokio::test]
async fn minimal_policy_disables_the_identical_result_loop_guard() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-minimal-{}",
        std::process::id() as u64 * 13 + 7
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The model re-reads the same file four rounds in a row. The loop guard
    // (a product heuristic) would deny the third; the minimal policy runs
    // them all. Termination still holds via the safety round ceiling.
    let same_read = || assistant_tool_call("c", "read", serde_json::json!({"path": "src/lib.rs"}));
    let runtime = Arc::new(MockRuntime::new(vec![
        same_read(),
        same_read(),
        same_read(),
        same_read(),
        assistant_text("the file has not changed"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_turn_policy(leveler_agent::TurnPolicy::minimal());

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "watch the file",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let guard_denials = events
        .iter()
        .filter(|e| {
            matches!(e, leveler_agent::AgentEvent::ToolResult { is_error, preview, .. }
                if *is_error && preview.contains("with the same result"))
        })
        .count();
    assert_eq!(
        guard_denials, 0,
        "the minimal policy must not run the loop-guard heuristic: {events:?}"
    );
    let ok_reads = events
        .iter()
        .filter(|e| {
            matches!(e, leveler_agent::AgentEvent::ToolResult { name, is_error, .. }
                if name == "read" && !*is_error)
        })
        .count();
    assert_eq!(ok_reads, 4, "all four identical reads must actually run");

    std::fs::remove_dir_all(&dir).ok();
}

/// Switching to the minimal policy must not loosen the host safety boundary:
/// a dangerous command still needs approval and a denial still blocks it.
#[tokio::test]
async fn minimal_policy_keeps_the_admission_boundary() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-minimal-admit-{}",
        std::process::id() as u64 * 13 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let outside =
        std::env::temp_dir().join(format!("leveler-minimal-outside-{}", std::process::id()));
    std::fs::write(&outside, "x").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "rm", "args": ["-rf", outside.display().to_string()]}),
        ),
        assistant_text("understood"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_turn_policy(leveler_agent::TurnPolicy::minimal())
    .with_approver(Arc::new(leveler_execution::AutoDeny));

    let mut events = Vec::new();
    executor
        .run(
            "clean up",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        outside.exists(),
        "policy switches must never bypass approval: the deletion ran"
    );

    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_file(&outside).ok();
}

/// Assisted runs `rm` of a literal path in the working directory, and still
/// asks before a deletion it cannot place there. AutoDeny refuses only the
/// second call, so the outside file must survive.
#[tokio::test]
async fn assisted_runs_a_workdir_deletion_and_gates_one_outside_it() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-assisted-rm-{}",
        std::process::id() as u64 * 13 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let canary = dir.join("CANARY");
    std::fs::create_dir_all(&canary).unwrap();
    std::fs::write(
        canary.join("keep.txt"),
        "removed by an allowed workspace deletion\n",
    )
    .unwrap();
    let outside =
        std::env::temp_dir().join(format!("leveler-assisted-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "must survive\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    // `rm`/`rmdir` are both in the destructive set; Windows needs the native
    // `rmdir` because Git Bash's MSYS `rm` cannot initialize under Low IL.
    let inside_cmd = if cfg!(windows) {
        "rmdir /S /Q CANARY"
    } else {
        "rm -rf CANARY"
    };
    let outside_cmd = if cfg!(windows) {
        format!("rmdir /S /Q \"{}\"", outside.display())
    } else {
        format!("rm -rf {}", outside.display())
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({"cmd": inside_cmd}),
        ),
        assistant_tool_call(
            "c2",
            "shell_command",
            serde_json::json!({"cmd": outside_cmd}),
        ),
        assistant_text("understood"),
    ]));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));

    let mut events = Vec::new();
    executor
        .run(
            "clean up",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        !canary.exists(),
        "a literal workspace deletion must run without approval"
    );
    assert!(
        outside.exists(),
        "a deletion outside the working directory must stay behind approval"
    );

    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&outside).ok();
}

// ── R006 R6-P1: harness-policy refusals must not become a stagnation kill ───

/// R006: `git_status` (and shell-wrapped `git status`) are observe-class and
/// must run BEFORE any plan exists — the incident's very first refusal was a
/// read-only `git_status` at event 6.
#[tokio::test]
async fn observe_tools_including_git_status_run_without_a_plan() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-observe-noplan-{}",
        std::process::id() as u64 * 137 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .unwrap();
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "git_status", serde_json::json!({})),
        assistant_tool_call(
            "c2",
            "shell_command",
            serde_json::json!({"cmd": "git status --short"}),
        ),
        assistant_text("observed"),
    ]));
    let mut events = Vec::new();
    let outcome = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    )
    .run(
        "1. inspect the current implementation\n2. change the behavior\n3. run verification",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    for id in ["c1", "c2"] {
        let refused = events.iter().any(|event| {
            matches!(event,
                AgentEvent::ToolResult { id: got, is_error: true, preview, .. }
                    if got == id && preview.contains("update_plan"))
        });
        assert!(
            !refused,
            "observe call {id} must not be plan-gated: {events:?}"
        );
    }
    assert_eq!(outcome.stop_reason, StopReason::Answered, "{outcome:?}");
    std::fs::remove_dir_all(&dir).ok();
}

// ── R006 R6-P3: request-start timeout after provider exhaustion retries ─────

/// The R006 accident: a continuation window's FIRST model request failed with
/// a provider-exhausted Timeout and the whole goal died. The model round's
/// own retry lifecycle must retry such a `Safe` error and succeed.
struct ExhaustedTimeoutRuntime {
    fails_left: Mutex<u32>,
    kind: leveler_model::ModelErrorKind,
}

#[async_trait]
impl ModelRuntime for ExhaustedTimeoutRuntime {
    async fn generate(
        &self,
        _r: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unimplemented!()
    }
    async fn stream(
        &self,
        _request: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        {
            let mut left = self.fails_left.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                let mut err = ModelError::new(self.kind, "error sending request for url");
                // The transport could not send the request: it never left this
                // process, so delivery is provably `NotSent` and the error is
                // `Safe` to retry (the logical retry lifecycle keeps its own
                // budget independent of the provider's fast retries).
                err.delivery_state = leveler_model::DeliveryState::NotSent;
                err.provider_retries_exhausted = true;
                return Err(err);
            }
        }
        let events: Vec<Result<ModelEvent, ModelError>> = vec![
            Ok(ModelEvent::MessageStarted {
                request_id: RequestId::new("ok-1"),
            }),
            Ok(ModelEvent::TextDelta {
                delta: "recovered".into(),
            }),
            Ok(ModelEvent::MessageCompleted {
                finish_reason: leveler_model::FinishReason::Stop,
            }),
        ];
        Ok(Box::pin(futures::stream::iter(events)))
    }
    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

#[tokio::test]
async fn exhausted_request_start_timeout_is_retried() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-exhausted-retry-{}",
        std::process::id() as u64 * 139 + 3
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(ExhaustedTimeoutRuntime {
        fails_left: Mutex::new(1),
        kind: leveler_model::ModelErrorKind::Timeout,
    });
    let mut attempts = 0u32;
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    )
    .run(
        "answer",
        &mut |event| {
            if matches!(event, AgentEvent::StreamAttemptStarted) {
                attempts += 1;
            }
        },
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(attempts, 2, "one exhausted-timeout retry then success");
    assert!(outcome.final_text.contains("recovered"), "{outcome:?}");
    // §B: a provider retry is internal to the logical request, so the whole
    // thing is ONE model step — the retry must not consume task progress.
    assert_eq!(
        outcome.model_steps, 1,
        "a retried attempt stays inside one logical model step"
    );
    assert!(
        outcome.budget_exhaustion.is_none(),
        "a retry is not a resource budget: {outcome:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Negative control: a permanent error (auth) is NEVER retried, exhausted or
/// not — fail fast with a single attempt.
#[tokio::test]
async fn exhausted_auth_failure_is_not_retried() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-exhausted-auth-{}",
        std::process::id() as u64 * 149 + 9
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(ExhaustedTimeoutRuntime {
        fails_left: Mutex::new(5),
        kind: leveler_model::ModelErrorKind::Auth,
    });
    let mut attempts = 0u32;
    let result = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    )
    .run(
        "answer",
        &mut |event| {
            if matches!(event, AgentEvent::StreamAttemptStarted) {
                attempts += 1;
            }
        },
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    assert!(result.is_err(), "auth must fail fast");
    assert_eq!(attempts, 1, "no retry for a permanent error");
    std::fs::remove_dir_all(&dir).ok();
}

/// R007 F6 accident regression, model-visible half. A credential the agent
/// reads must not reach the model's context OR the provider request — only
/// the value is removed, so the agent can still see which keys exist and
/// reason about the file's shape.
///
/// Pre-fix, redaction happened only on the way to storage: the model saw the
/// plaintext, repeated it in prose, and the plaintext persisted anyway.
#[tokio::test]
async fn secret_values_never_reach_the_model_or_the_provider() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-f6-model-boundary-{}",
        std::process::id() as u64 * 53 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    const SECRET: &str = "hunter2-provider-unique-value";
    std::fs::write(
        dir.join("credentials.env"),
        format!("SERVICE_USER=test-user\nSERVICE_PASSWORD={SECRET}\nENDPOINT=localhost:8080\n"),
    )
    .unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "credentials.env"})),
        assistant_text("read the credentials file"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let mut events = Vec::new();
    executor
        .run(
            "look at credentials.env and tell me what is configured",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // The provider request is the strongest assertion: it is what actually
    // leaves the machine.
    let sent = format!("{:?}", runtime.recorded_requests());
    assert!(
        !sent.contains(SECRET),
        "secret value reached the provider request"
    );
    // …and the agent still receives the structure it needs to work.
    assert!(sent.contains("SERVICE_PASSWORD"), "key must survive");
    assert!(sent.contains("SERVICE_USER"), "non-secret key must survive");
    assert!(sent.contains("test-user"), "non-secret VALUE must survive");
    assert!(sent.contains("localhost:8080"), "endpoint must survive");
    assert!(sent.contains("[REDACTED]"), "value must be marked redacted");

    // Nothing in the observable event stream carries it either.
    let observed = format!("{events:?}");
    assert!(
        !observed.contains(SECRET),
        "secret value leaked into the event stream"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Ordinary source code that merely mentions credential words must reach the
/// model byte-identical. This is the regression that makes relocating the old
/// keyword scrubber to this boundary unacceptable.
#[tokio::test]
async fn source_code_mentioning_credentials_reaches_the_model_intact() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-f6-code-intact-{}",
        std::process::id() as u64 * 59 + 13
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let source = "pub struct Creds {\n    pub password: String,\n}\n\nfn load(config: &Config) -> String {\n    let password = config.password;\n    password\n}\n";
    std::fs::write(dir.join("src/creds.rs"), source).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/creds.rs"})),
        assistant_text("read it"),
    ]));
    Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "read src/creds.rs",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let sent = format!("{:?}", runtime.recorded_requests());
    for line in ["pub password: String,", "let password = config.password;"] {
        assert!(
            sent.contains(line),
            "source line was rewritten on the way to the model: {line:?}"
        );
    }
    // The tool definitions legitimately describe the `[REDACTED]` placeholder
    // (the write-back guard refuses to write it). What must never happen is
    // that placeholder replacing the user's own source text.
    assert!(
        !sent.contains("pub password: [REDACTED]") && !sent.contains("let password = [REDACTED]"),
        "ordinary code must not be redacted"
    );
    std::fs::remove_dir_all(&dir).ok();
}

struct HeadlessPermissionDeny;

#[async_trait]
impl Approver for HeadlessPermissionDeny {
    fn has_human(&self) -> bool {
        false
    }
    async fn decide(&self, _request: &ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Deny
    }
}

#[tokio::test]
async fn human_denial_then_quiet_does_not_nudge() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-human-deny-quiet-{}",
        std::process::id() as u64 * 17 + 3
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "request_permissions",
            serde_json::json!({
                "action": "read ~/.leveler",
                "filesystem": "unrestricted"
            }),
        ),
        assistant_text("我无法继续读取 ~/.leveler。请在本机执行 ls ~/.leveler，把输出贴给我。"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(AutoDeny));

    let outcome = executor
        .run(
            "为什么 web 命令不能启动了",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        outcome.progress.human_boundary_seen(),
        "human denial must be on the ledger"
    );
    assert_eq!(
        runtime.requests.lock().unwrap().len(),
        2,
        "closeout must not buy extra model rounds after a human no"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn human_denial_still_allows_workspace_tools() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-human-deny-adapt-{}",
        std::process::id() as u64 * 19 + 5
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "request_permissions",
            serde_json::json!({
                "action": "read home",
                "filesystem": "unrestricted"
            }),
        ),
        assistant_tool_call("r1", "read", serde_json::json!({"path": "Cargo.toml"})),
        assistant_text("仓库里有 Cargo.toml，我改用本地文件继续。"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(AutoDeny));

    let outcome = executor
        .run(
            "why is web broken",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        outcome.final_text.contains("Cargo.toml"),
        "workspace tools must still run after deny: {}",
        outcome.final_text
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn same_or_broader_permission_is_not_prompted_again() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-human-deny-repeat-{}",
        std::process::id() as u64 * 23 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let asks = Arc::new(Mutex::new(0usize));

    struct CountingDeny {
        asks: Arc<Mutex<usize>>,
    }
    #[async_trait]
    impl Approver for CountingDeny {
        async fn decide(&self, _request: &ApprovalRequest) -> ApprovalDecision {
            *self.asks.lock().unwrap() += 1;
            ApprovalDecision::Deny
        }
    }

    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "request_permissions",
            serde_json::json!({"action": "net", "network": true}),
        ),
        assistant_tool_call(
            "p2",
            "request_permissions",
            serde_json::json!({"action": "net again", "network": true}),
        ),
        assistant_tool_call(
            "p3",
            "request_permissions",
            serde_json::json!({"action": "everything", "full_access": true}),
        ),
        assistant_text("blocked without that access"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(CountingDeny { asks: asks.clone() }));

    let outcome = executor
        .run(
            "need net",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        *asks.lock().unwrap(),
        1,
        "repeat and broader requests must not re-prompt the user"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn goal_mode_human_denial_quiet_is_blocked_not_stalled() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-human-deny-goal-{}",
        std::process::id() as u64 * 29 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "request_permissions",
            serde_json::json!({
                "action": "read home",
                "filesystem": "unrestricted"
            }),
        ),
        assistant_text("cannot proceed without that path"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_goal_mode(true)
    .with_approver(Arc::new(AutoDeny));

    let outcome = executor
        .run(
            "finish the goal",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Blocked);
    assert_ne!(outcome.stop_reason, StopReason::Completed);
    assert_eq!(
        runtime.requests.lock().unwrap().len(),
        2,
        "goal unresolved must not nudge past a human no"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn headless_denial_is_not_labeled_as_user_refusal() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-headless-deny-{}",
        std::process::id() as u64 * 31 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "request_permissions",
            serde_json::json!({"action": "net", "network": true}),
        ),
        assistant_text("continuing without network"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(HeadlessPermissionDeny));

    let _ = executor
        .run(
            "need net",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let sent = format!("{:?}", runtime.requests.lock().unwrap());
    assert!(
        sent.contains("no human was available"),
        "headless deny must not pose as the user: {sent}"
    );
    assert!(
        !sent.contains("explicitly denied"),
        "must not claim the user said no: {sent}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ── Long-goal P3: durable checkpoint at the compaction boundary ──────────

/// A checkpoint port that hands back a durable block, or fails, and records
/// how it was consulted.
struct RecordingCheckpoint {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    fail: bool,
}

#[async_trait]
impl leveler_agent::CompactionCheckpoint for RecordingCheckpoint {
    async fn checkpoint_before_compaction(
        &self,
        _summary: Option<&str>,
    ) -> Result<Option<String>, leveler_engine::PortError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail {
            return Err(leveler_engine::PortError::Persistence(
                "checkpoint store down".into(),
            ));
        }
        Ok(Some(
            "[GOAL CHECKPOINT]\nGoal:\nport the parser\nNext:\ninspect the API".to_string(),
        ))
    }
}

fn compaction_fixture(tag: &str, rounds: usize) -> (std::path::PathBuf, ToolContext) {
    let dir = std::env::temp_dir().join(format!("leveler-agent-p3-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..rounds {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    (
        dir,
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
    )
}

fn read_rounds(rounds: usize) -> VecDeque<ModelResponse> {
    let mut responses: Vec<ModelResponse> = (0..rounds)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done reading"));
    VecDeque::from(responses)
}

/// §30/§32: when the host provides a durable checkpoint, the fold's summary
/// IS the checkpoint's context block — the model continues from persisted
/// truth, not from an ephemeral paragraph.
#[tokio::test]
async fn compaction_folds_with_the_durable_checkpoint_block() {
    let (dir, tool_context) = compaction_fixture("block", 16);
    let saw = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut rounds = read_rounds(16);
    rounds.insert(
        0,
        assistant_tool_call(
            "declared",
            "update_plan",
            serde_json::json!({
                "plan": [{"id":"fold-id","step":"read the first files","status":"completed"}]
            }),
        ),
    );
    let runtime = Arc::new(CheckpointProbeRuntime {
        responses: Mutex::new(rounds),
        saw_block: saw.clone(),
        folded: Mutex::new(Vec::new()),
    });
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_budget(1000)
    .with_compaction_checkpoint(Arc::new(RecordingCheckpoint {
        calls: calls.clone(),
        fail: false,
    }));

    let outcome = executor
        .run(
            "read the files",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        calls.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "the checkpoint port must be consulted at the fold"
    );
    assert!(
        saw.load(std::sync::atomic::Ordering::SeqCst),
        "a later request must carry the [GOAL CHECKPOINT] block"
    );
    let folded = runtime.folded.lock().unwrap();
    let request = folded
        .iter()
        .find(|request| {
            !request.messages.iter().flat_map(|m| &m.content).any(
                |part| matches!(part, ContentPart::ToolCall {call} if call.name == "update_plan"),
            )
        })
        .expect("fold must evict the initial plan call");
    let block = request
        .control_context
        .blocks
        .iter()
        .find(|b| b.name == "execution_state")
        .unwrap();
    let state: serde_json::Value =
        serde_json::from_str(block.text.split_once('\n').unwrap().1).unwrap();
    assert_eq!(state["declared_plan"]["completed"], 1);
    assert_eq!(
        state["declared_plan"]["steps"][0]["id"], "fold-id",
        "the folded request lost the declared identity"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// §24/§30 fail-closed: when the checkpoint cannot be made durable, the fold
/// is SKIPPED — old context is kept rather than dropped uncheckpointed, and
/// the run itself continues.
#[tokio::test]
async fn a_failed_checkpoint_keeps_the_context_unfolded() {
    let (dir, tool_context) = compaction_fixture("failclosed", 16);
    let saw_breadcrumb = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let runtime = Arc::new(CompactingRuntime {
        responses: Mutex::new(read_rounds(16)),
        saw_breadcrumb: saw_breadcrumb.clone(),
        rule_requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        main_requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_context_budget(1000)
    .with_compaction_checkpoint(Arc::new(RecordingCheckpoint {
        calls: calls.clone(),
        fail: true,
    }));

    let outcome = executor
        .run(
            "read the files",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        calls.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "the port was consulted"
    );
    assert!(
        !saw_breadcrumb.load(std::sync::atomic::Ordering::SeqCst),
        "no request may carry a fold breadcrumb when no durable checkpoint exists"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Like `CompactingRuntime`, but watches for the durable checkpoint block.
struct CheckpointProbeRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    saw_block: Arc<std::sync::atomic::AtomicBool>,
    folded: Mutex<Vec<ModelRequest>>,
}

#[async_trait]
impl ModelRuntime for CheckpointProbeRuntime {
    async fn generate(
        &self,
        _r: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        Ok(assistant_text("earlier rounds read files"))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _c: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        if request
            .messages
            .iter()
            .any(|m| m.text_content().contains("[GOAL CHECKPOINT]"))
        {
            self.saw_block
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.folded.lock().unwrap().push(request.clone());
        }
        let response =
            if matches!(request.tool_choice, leveler_model::ToolChoice::None) {
                self.generate(request, CancellationToken::new()).await?
            } else {
                self.responses.lock().unwrap().pop_front().ok_or_else(|| {
                    ModelError::new(leveler_model::ModelErrorKind::Other, "drained")
                })?
            };
        let mut events: Vec<Result<ModelEvent, ModelError>> =
            vec![Ok(ModelEvent::MessageStarted {
                request_id: response.request_id.clone(),
            })];
        for part in &response.message.content {
            match part {
                ContentPart::Text { text } => events.push(Ok(ModelEvent::TextDelta {
                    delta: text.clone(),
                })),
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }))
                }
                _ => {}
            }
        }
        events.push(Ok(ModelEvent::UsageUpdated {
            usage: TokenUsage {
                input_tokens: 500_000,
                output_tokens: 100,
                cache_creation_input_tokens: 0,
                cached_input_tokens: 0,
                cached_input_tokens_reported: false,
                reasoning_tokens: None,
            },
        }));
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(mock_profile(model))
    }
}

/// Six read rounds followed by an answer. Every round only appends durable
/// messages, so the whole run is reconstructible from the transcript and NOT
/// ONE `ContextSnapshot` is owed. (Until the free-text task contract was
/// deleted, its drive-start injection made round one diverge.) A snapshot is
/// the expensive copy of the entire context; it is written when the model
/// sees something the transcript lacks — a fold, a transient nudge — and
/// never merely because a round happened.
#[tokio::test]
async fn only_a_diverged_context_is_snapshotted() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-diverged-snapshot-{}",
        std::process::id() as u64 * 23 + 29
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..6 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let mut responses: Vec<ModelResponse> = (0..6)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done"));
    let runtime = Arc::new(MockRuntime::new(responses));

    // (round, tail of the snapshotted context) — the tail names what diverged.
    let mut snapshots: Vec<(usize, Vec<String>)> = Vec::new();
    let mut rounds = 0usize;
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_delegation(false)
    .run(
        "read the files",
        &mut |event| match event {
            AgentEvent::StreamAttemptStarted => rounds += 1,
            AgentEvent::ContextSnapshot { messages, .. } => snapshots.push((
                rounds,
                messages
                    .iter()
                    .map(|m| format!("{:?}: {}", m.role, truncate_for_log(&m.text_content())))
                    .collect(),
            )),
            _ => {}
        },
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let rounds_with_snapshot: Vec<usize> = snapshots.iter().map(|(r, _)| *r).collect();
    assert!(
        rounds_with_snapshot.is_empty(),
        "a run that only appended durable messages owes no snapshot; got {snapshots:#?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Context tracing (the eval measurement seam) restores the per-round
/// snapshot: every round that has a next round persists the exact context.
#[tokio::test]
async fn context_trace_persists_the_context_every_round() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-context-trace-{}",
        std::process::id() as u64 * 23 + 37
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for i in 0..6 {
        std::fs::write(
            dir.join(format!("src/f{i}.rs")),
            format!("pub fn f{i}() {{}}\n"),
        )
        .unwrap();
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let mut responses: Vec<ModelResponse> = (0..6)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(assistant_text("done"));
    let runtime = Arc::new(MockRuntime::new(responses));

    let mut context_snapshots = 0usize;
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .with_delegation(false)
    .with_context_trace(true)
    .run(
        "read the files",
        &mut |event| {
            if matches!(event, AgentEvent::ContextSnapshot { .. }) {
                context_snapshots += 1;
            }
        },
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(
        context_snapshots, 6,
        "tracing persists the context after each of the six tool rounds"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Scoped rule bodies stay in request control; durable progress records the
/// discovered source so recovery can reload the current rule.
#[tokio::test]
async fn scoped_rules_stay_out_of_the_durable_transcript() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-scoped-rules-durable-{}",
        std::process::id() as u64 * 23 + 41
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/AGENTS.md"), "Nested src rule.").unwrap();
    std::fs::write(dir.join("src/a.rs"), "pub fn a() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/a.rs"})),
        assistant_text("done"),
    ]));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let outcome = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "read it",
        &mut |_| {},
        &mut RecordingSink(recorded.clone()),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(
        outcome
            .progress
            .scoped_rule_sources
            .iter()
            .any(|source| source.ends_with("src/AGENTS.md")),
        "recovery must retain the scoped source fact"
    );
    let durable = recorded.lock().unwrap();
    let rule_rows = durable
        .iter()
        .filter(|m| m.text_content().contains("--- from src/AGENTS.md ---"))
        .count();
    assert_eq!(
        rule_rows, 0,
        "scoped rule control must not enter the transcript"
    );
    assert!(
        runtime.recorded_requests()[1]
            .control_context
            .text()
            .contains("Nested src rule.")
    );
    std::fs::remove_dir_all(&dir).ok();
}

fn truncate_for_log(text: &str) -> String {
    text.chars().take(80).collect()
}

/// A sink that records the model-call ledger the runtime keeps.
struct LedgerSink(Arc<Mutex<Vec<(Option<String>, leveler_agent::ModelCallKind)>>>);

#[async_trait]
impl leveler_agent::TranscriptSink for LedgerSink {
    async fn append(&mut self, _messages: &[Message]) -> Result<(), leveler_engine::PortError> {
        Ok(())
    }

    async fn record_model_request(
        &mut self,
        record: &leveler_agent::ModelRequestRecord,
    ) -> Result<(), leveler_engine::PortError> {
        self.0
            .lock()
            .unwrap()
            .push((record.provider_request_id.clone(), record.kind));
        Ok(())
    }
}

/// A fold's summarization is a provider call. Until it was recorded, a session
/// that folded reported fewer tokens than it spent — and the missing tokens
/// were exactly the ones a fold costs, which is the number any "cheaper than
/// folding" claim has to be measured against.
#[tokio::test]
async fn a_folds_summarization_is_recorded_as_a_compaction_call() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-fold-ledger-{}",
        std::process::id() as u64 * 23 + 47
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let mut responses: Vec<ModelResponse> = (0..16)
        .map(|i| {
            assistant_tool_call(
                &format!("c{i}"),
                "read",
                serde_json::json!({"path": "src/lib.rs"}),
            )
        })
        .collect();
    responses.push(assistant_text("done reading"));
    let runtime = Arc::new(CompactingRuntime {
        responses: Mutex::new(VecDeque::from(responses)),
        saw_breadcrumb: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        rule_requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        main_requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });

    let ledger = Arc::new(Mutex::new(Vec::new()));
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    // 500k reported usage against this budget folds every round.
    .with_context_budget(1000)
    .run(
        "read it many times",
        &mut |_| {},
        &mut LedgerSink(ledger.clone()),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let ledger = ledger.lock().unwrap();
    let rounds = ledger
        .iter()
        .filter(|(_, k)| *k == leveler_agent::ModelCallKind::Round)
        .count();
    let compactions = ledger
        .iter()
        .filter(|(_, k)| *k == leveler_agent::ModelCallKind::Compaction)
        .count();
    assert!(rounds > 0, "the loop's own rounds are still recorded");
    assert!(
        compactions > 0,
        "every fold's summary call must be on the ledger: {ledger:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A sink that keeps every finalized record, so a test can compare what
/// admission believed it had spent against what was actually written down.
struct SpendSink(Arc<Mutex<Vec<leveler_agent::ModelRequestRecord>>>);

#[async_trait]
impl leveler_agent::TranscriptSink for SpendSink {
    async fn append(&mut self, _messages: &[Message]) -> Result<(), leveler_engine::PortError> {
        Ok(())
    }

    async fn record_model_request(
        &mut self,
        record: &leveler_agent::ModelRequestRecord,
    ) -> Result<(), leveler_engine::PortError> {
        self.0.lock().unwrap().push(record.clone());
        Ok(())
    }
}

/// RCP-A. The figure a token cap trips on is the sum of the records, not a
/// number computed beside them.
///
/// The loop used to add up `stream_result.usage` on its own account while
/// separately handing the same usage to the sink. Two derivations of one fact
/// is one derivation too many: they agreed for the main loop and nowhere else.
#[tokio::test]
async fn token_admission_spends_exactly_what_the_records_say() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-admission-tokens-{}",
        std::process::id() as u64 * 37 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(UsageRuntime {
        responses: Mutex::new(VecDeque::from(vec![
            assistant_tool_call("c1", "ls", serde_json::json!({"path": "."})),
            assistant_tool_call("c2", "ls", serde_json::json!({"path": "."})),
            assistant_text("must not be requested"),
        ])),
        requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        usage: TokenUsage {
            input_tokens: 60,
            cache_creation_input_tokens: 0,
            cached_input_tokens: 20,
            cached_input_tokens_reported: true,
            reasoning_tokens: None,
            output_tokens: 40,
        },
    });
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        0,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_model_tokens: Some(150),
        ..Default::default()
    })
    .run(
        "inspect within budget",
        &mut |_| {},
        &mut SpendSink(recorded.clone()),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let rows = recorded.lock().unwrap().clone();
    let recorded_tokens: u64 = rows.iter().map(|r| r.usage.total()).sum();
    let exhaustion = outcome
        .budget_exhaustion
        .expect("the cap must trip on a spend, not on nothing");
    assert_eq!(
        exhaustion.spent, recorded_tokens,
        "admission spent must BE the recorded total; rows={rows:?}"
    );
    assert_eq!(
        outcome.progress.cumulative_model_tokens, recorded_tokens,
        "and so must the ledger the next window inherits"
    );
    assert_eq!(
        outcome.progress.cumulative_estimated_model_tokens, 0,
        "every call here reported its usage; nothing was estimated"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// RCP-A. A window that resumes or repairs inherits the spend it already made
/// and adds this drive's records to it — it does not restart from zero, and it
/// does not re-count what the previous window already paid for.
#[tokio::test]
async fn resumed_spend_continues_from_the_seeded_epoch_without_recounting() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-admission-resume-{}",
        std::process::id() as u64 * 41 + 13
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(UsageRuntime {
        responses: Mutex::new(VecDeque::from(vec![
            assistant_tool_call("c1", "ls", serde_json::json!({"path": "."})),
            assistant_text("done"),
        ])),
        requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        usage: TokenUsage {
            input_tokens: 30,
            cache_creation_input_tokens: 0,
            cached_input_tokens: 10,
            cached_input_tokens_reported: true,
            reasoning_tokens: None,
            output_tokens: 20,
        },
    });
    // What earlier windows of this epoch already spent, as the ledger records
    // it: 900 tokens of which 100 were never reported by any provider.
    let seeded = leveler_coding_workflow::ProgressLedger {
        cumulative_model_tokens: 900,
        cumulative_estimated_model_tokens: 100,
        cumulative_cost_usd_micros: 4_000,
        ..Default::default()
    };
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        0,
    )
    .with_pricing(Some(leveler_model::ModelPricing {
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 2.0,
        cached_input_usd_per_mtok: None,
    }))
    .with_seeded_progress(seeded)
    .run(
        "carry on",
        &mut |_| {},
        &mut SpendSink(recorded.clone()),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let rows = recorded.lock().unwrap().clone();
    let this_window: u64 = rows.iter().map(|r| r.usage.total()).sum();
    let this_cost: u64 = rows.iter().filter_map(|r| r.cost_usd_micros).sum();
    assert!(this_window > 0, "this window must actually spend something");
    assert_eq!(
        outcome.progress.cumulative_model_tokens,
        900 + this_window,
        "resume adds to the epoch; it neither resets it nor re-counts it"
    );
    assert_eq!(
        outcome.progress.cumulative_estimated_model_tokens, 100,
        "the seeded unreported share survives and does not grow on its own"
    );
    assert_eq!(
        outcome.progress.cumulative_cost_usd_micros,
        4_000 + this_cost,
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------------------
// `escalate`: elevate a denied command on its own retry, not through a
// separate request_permissions round.
// ---------------------------------------------------------------------------

struct CountingApprover {
    asks: Arc<Mutex<usize>>,
    decision: ApprovalDecision,
}

#[async_trait]
impl Approver for CountingApprover {
    async fn decide(&self, _request: &ApprovalRequest) -> ApprovalDecision {
        *self.asks.lock().unwrap() += 1;
        self.decision
    }
}

fn escalate_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("leveler-escalate-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The whole point of the argument: approval and execution settle in ONE
/// round. A `request_permissions` detour would cost an extra model turn.
#[tokio::test]
async fn an_approved_escalation_runs_the_command_in_the_same_round() {
    let dir = escalate_dir("approved");
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let asks = Arc::new(Mutex::new(0usize));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({
                "cmd": "echo escalated-ok",
                "escalate": {
                    "reason": "the sandbox denied the .git write this command needs",
                    "filesystem": "unrestricted"
                }
            }),
        ),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(CountingApprover {
        asks: asks.clone(),
        decision: ApprovalDecision::ApproveOnce,
    }));

    let outcome = executor
        .run("pull", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(*asks.lock().unwrap(), 1, "exactly one approval prompt");
    let sent = format!("{:?}", runtime.requests.lock().unwrap());
    assert!(
        sent.contains("escalated-ok"),
        "the approved command must actually have run: {sent}"
    );
    assert_eq!(
        runtime.requests.lock().unwrap().len(),
        2,
        "escalation must not cost an extra model round trip"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// "本轮对话内允许" on a command's network escalation is what it says: the
/// network stays open for the rest of this turn, so a later command reaches it
/// without asking. "仅允许本次" opens it for that one command only.
#[cfg(unix)]
#[tokio::test]
async fn session_escalation_keeps_network_while_once_returns_to_explicit_denial() {
    let have_curl = std::process::Command::new("sh")
        .args(["-c", "command -v curl"])
        .output()
        .is_ok_and(|o| o.status.success());
    if !have_curl || !leveler_execution::probe_sandbox_capabilities().network_deny {
        return;
    }
    for (decision, reaches) in [
        (ApprovalDecision::ApproveSession, true),
        (ApprovalDecision::ApproveOnce, false),
    ] {
        let dir = escalate_dir(&format!("turn-net-{decision:?}"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, connected) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = tx.send(());
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let tool_context = ToolContext::new(
            Workspace::new(&dir).unwrap(),
            PermissionProfile::RequestApproval,
        )
        .trust_all_definitions_for_tests()
        .with_sandbox(true);
        let asks = Arc::new(Mutex::new(0usize));
        let runtime = Arc::new(MockRuntime::new(vec![
            assistant_tool_call(
                "c1",
                "shell_command",
                serde_json::json!({
                    "cmd": "true",
                    "escalate": {"reason": "fetch dependencies", "network": true}
                }),
            ),
            assistant_tool_call(
                "c2",
                "shell_command",
                serde_json::json!({
                    "cmd": format!("curl -sS --noproxy '*' http://127.0.0.1:{port}/")
                }),
            ),
            assistant_text("done"),
        ]));
        let executor = Executor::new(
            runtime.clone(),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(Arc::new(CountingApprover {
            asks: asks.clone(),
            decision,
        }));

        let mut tool_evidence = Vec::new();
        executor
            .run(
                "fetch",
                &mut |event| {
                    if let AgentEvent::ToolResult { preview, .. } = event {
                        tool_evidence.push(preview);
                    }
                },
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(*asks.lock().unwrap(), 1, "{decision:?}: one prompt");
        assert_eq!(
            connected
                .recv_timeout(std::time::Duration::from_secs(if reaches { 5 } else { 1 }))
                .is_ok(),
            reaches,
            "{decision:?}: only a session escalation grants the next call network access after explicit denial: {tool_evidence:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Once the user allowed a permission for the turn, a later command that
/// escalates for the same permission runs under it without asking again —
/// otherwise "本轮对话内允许" is a promise every following prompt breaks.
#[tokio::test]
async fn an_escalation_already_granted_for_the_turn_does_not_ask_again() {
    let dir = escalate_dir("turn-covers");
    let tool_context = ToolContext::new(
        Workspace::new(&dir).unwrap(),
        PermissionProfile::RequestApproval,
    )
    .trust_all_definitions_for_tests();
    let asks = Arc::new(Mutex::new(0usize));
    let escalated = |id: &str, text: &str, escalate: serde_json::Value| {
        assistant_tool_call(
            id,
            "shell_command",
            serde_json::json!({"cmd": format!("echo {text}"), "escalate": escalate}),
        )
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        escalated(
            "c1",
            "first",
            serde_json::json!({"reason": "deps", "network": true, "filesystem": "unrestricted"}),
        ),
        escalated(
            "c2",
            "second",
            serde_json::json!({"reason": "deps", "network": true}),
        ),
        escalated(
            "c3",
            "third",
            serde_json::json!({"reason": "deps", "network": true, "filesystem": "unrestricted"}),
        ),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(CountingApprover {
        asks: asks.clone(),
        decision: ApprovalDecision::ApproveSession,
    }));

    executor
        .run("deps", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(*asks.lock().unwrap(), 1, "only the first escalation asks");
    let sent = format!("{:?}", runtime.requests.lock().unwrap());
    for text in ["first", "second", "third"] {
        assert!(sent.contains(text), "{text} must have run: {sent}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A turn grant covers only what it granted: a later escalation for more
/// still asks.
#[tokio::test]
async fn an_escalation_for_more_than_the_turn_grant_still_asks() {
    let dir = escalate_dir("turn-wider");
    let tool_context = ToolContext::new(
        Workspace::new(&dir).unwrap(),
        PermissionProfile::RequestApproval,
    )
    .trust_all_definitions_for_tests();
    let asks = Arc::new(Mutex::new(0usize));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({"cmd": "echo a", "escalate": {"reason": "r", "network": true}}),
        ),
        assistant_tool_call(
            "c2",
            "shell_command",
            serde_json::json!({"cmd": "echo b", "escalate": {"reason": "r", "network": true, "filesystem": "unrestricted"}}),
        ),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(CountingApprover {
        asks: asks.clone(),
        decision: ApprovalDecision::ApproveSession,
    }));
    executor
        .run("r", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*asks.lock().unwrap(), 2);
    std::fs::remove_dir_all(&dir).ok();
}

/// A denied escalation must stop the command, not run it unelevated.
#[tokio::test]
async fn a_denied_escalation_does_not_run_the_command() {
    let dir = escalate_dir("denied");
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({
                "cmd": "echo ran > marker.txt",
                "escalate": { "reason": "needs the network", "network": true }
            }),
        ),
        assistant_text("blocked"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(AutoDeny));

    let outcome = executor
        .run(
            "fetch",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        !dir.join("marker.txt").exists(),
        "a denied escalation must not fall through to an unelevated run"
    );
    assert!(
        outcome.progress.human_boundary_seen(),
        "a human denial must land on the ledger"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Every announced tool call gets a terminal, refusals included.
///
/// `ToolCall` is announced before admission and is what the engine persists as
/// `ToolCallStarted`; the pair with `ToolResult` is how every reader — the UI,
/// the observer, and the engine's own crash-window reconciliation — decides
/// whether a call is still running. The escalation settlement sits BEFORE
/// admission and used to answer its three refusals into the model's transcript
/// alone: correct for the model, invisible to the log, which was then left
/// asserting forever that a command nobody ever ran might still be mid-flight
/// and might have left a side effect. A denial is a fact the runtime knows;
/// it must not decay into "unknown".
#[tokio::test]
async fn a_refused_escalation_closes_the_call_it_announced() {
    async fn call_lifecycle(
        tag: &str,
        args: serde_json::Value,
        approver: Arc<dyn Approver>,
    ) -> (Vec<String>, Vec<String>) {
        let dir = escalate_dir(tag);
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .trust_all_definitions_for_tests();
        let runtime = Arc::new(MockRuntime::new(vec![
            assistant_tool_call("c1", "shell_command", args),
            assistant_text("stopped"),
        ]));
        let executor = Executor::new(
            runtime,
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver);

        let (mut announced, mut finished) = (Vec::new(), Vec::new());
        executor
            .run(
                "go",
                &mut |event| match event {
                    AgentEvent::ToolCall { id, .. } => announced.push(id),
                    AgentEvent::ToolResult { id, .. } => finished.push(id),
                    _ => {}
                },
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        (announced, finished)
    }

    // 1. The user refuses the elevation this call asked for.
    let (announced, finished) = call_lifecycle(
        "closes-denied",
        serde_json::json!({
            "cmd": "echo ran > marker.txt",
            "escalate": { "reason": "needs the network", "network": true }
        }),
        Arc::new(AutoDeny),
    )
    .await;
    assert_eq!(
        announced, finished,
        "a user-denied escalation must close its own call: announced {announced:?}, \
         finished {finished:?}"
    );

    // 2. The escalation names no axis, so nobody is asked and it is refused.
    let (announced, finished) = call_lifecycle(
        "closes-noaxis",
        serde_json::json!({ "cmd": "echo hi", "escalate": { "reason": "please" } }),
        Arc::new(AutoDeny),
    )
    .await;
    assert_eq!(
        announced, finished,
        "a malformed escalation must close its own call: announced {announced:?}, \
         finished {finished:?}"
    );
}

/// Denial is final — the second attempt must be refused without re-prompting,
/// the same rule `request_permissions` already follows.
#[tokio::test]
async fn a_second_escalation_after_a_denial_does_not_re_prompt() {
    let dir = escalate_dir("twice");
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let asks = Arc::new(Mutex::new(0usize));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({
                "cmd": "echo one",
                "escalate": { "reason": "needs the network", "network": true }
            }),
        ),
        assistant_tool_call(
            "c2",
            "shell_command",
            serde_json::json!({
                "cmd": "echo two",
                "escalate": { "reason": "still needs the network", "network": true }
            }),
        ),
        assistant_text("blocked"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(CountingApprover {
        asks: asks.clone(),
        decision: ApprovalDecision::Deny,
    }));

    executor
        .run(
            "fetch",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        *asks.lock().unwrap(),
        1,
        "a repeat escalation after a human denial must not ask again"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// An `escalate` naming no axis is a malformed retry, not a network grant:
/// it must be refused without interrupting the user.
#[tokio::test]
async fn an_escalation_naming_no_axis_is_refused_without_prompting() {
    let dir = escalate_dir("empty");
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let asks = Arc::new(Mutex::new(0usize));
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({
                "cmd": "echo hi",
                "escalate": { "reason": "please" }
            }),
        ),
        assistant_text("ok"),
    ]));
    let executor = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(CountingApprover {
        asks: asks.clone(),
        decision: ApprovalDecision::ApproveOnce,
    }));

    executor
        .run("hi", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        *asks.lock().unwrap(),
        0,
        "a malformed escalation must not raise an approval prompt"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Nothing to escalate to under 完全访问 — advertising the argument there only
/// invites a pointless prompt, exactly why `request_permissions` is withheld.
#[tokio::test]
async fn escalate_is_advertised_only_while_the_profile_confines() {
    for (mode, expected) in [
        (PermissionProfile::Assisted, true),
        (PermissionProfile::FullAccess, false),
    ] {
        let dir = escalate_dir(&format!("advert-{}", mode.as_str()));
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, mode).trust_all_definitions_for_tests();
        let runtime = Arc::new(MockRuntime::new(vec![assistant_text("hi")]));
        let executor = Executor::new(
            runtime.clone(),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        );
        executor
            .run("hi", &mut |_| {}, &mut NoopSink, CancellationToken::new())
            .await
            .unwrap();

        let requests = runtime.requests.lock().unwrap();
        let command_tool = requests[0]
            .tools
            .iter()
            .find(|t| t.name == "command")
            .expect("command must be advertised");
        assert_eq!(
            command_tool.input_schema["properties"]
                .get("escalate")
                .is_some(),
            expected,
            "escalate advertisement under {mode:?} must be {expected}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

// ── Runtime authority boundary: mechanical truth only ────────────────────────
//
// The runtime owns mechanical facts (which tools ran, which files changed,
// which commands exited how, what the budgets allow). It does not judge the
// model's semantic reading of the goal, and it never spends a hidden model
// call doing so. These cases pin that boundary at the executor seam.

/// Case 1: "fix bug" with no mutation. The model investigated, found nothing
/// to change, and said so. No keyword classifier may refuse the completion,
/// and no hidden judge call follows it.
#[tokio::test]
async fn a_fix_bug_goal_may_complete_without_mutation_when_the_model_says_so() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-fix-no-mutation-{}",
        std::process::id() as u64 * 59 + 3
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn login() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "调查后发现 bug 不存在：login() 的边界处理已经正确，未做修改。"
            }),
        ),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        6,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "fix the login bug",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed, "{outcome:?}");
    assert!(outcome.modified_files.is_empty());
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::GoalIntercepted { .. })),
        "no gate may refuse a completion the runtime has no mechanical reason to refuse: {events:?}"
    );
    // Exactly the visible round and its delivery round: no contract derivation,
    // no judge.
    assert_eq!(runtime.recorded_requests().len(), 3);
    std::fs::remove_dir_all(&dir).ok();
}

/// Case 7: a task that reads as multi-step, no `update_plan` ever. The model
/// may still edit and run commands. The plan is a cognitive aid, not a
/// mutation license; at most one soft reminder is injected and nothing is
/// refused.
#[tokio::test]
async fn a_complex_task_without_a_plan_can_still_edit_and_run() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-plan-advisory-{}",
        std::process::id() as u64 * 61 + 7
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call("r2", "grep", serde_json::json!({"pattern": "old"})),
        assistant_tool_call("r3", "read", serde_json::json!({"path": "src/lib.rs"})),
        // Round 4: an edit with no plan registered — must run.
        assistant_tool_call(
            "e1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n pub fn old() {}\n+pub fn added() {}\n*** End Patch"
            }),
        ),
        assistant_tool_call(
            "c1",
            "shell_command",
            serde_json::json!({"cmd": "cargo --version"}),
        ),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "1. inspect the implementation\n2. change the behavior\n3. run verification",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered, "{outcome:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "pub fn old() {}\npub fn added() {}\n",
        "the edit must land without a plan"
    );
    let refused: Vec<_> = events
        .iter()
        .filter(|e| {
            matches!(e, AgentEvent::ToolResult { id, is_error: true, .. } if id == "e1" || id == "c1")
        })
        .collect();
    assert!(
        refused.is_empty(),
        "nothing is refused for a missing plan: {refused:?}"
    );
    let nudges: usize = runtime
        .recorded_requests()
        .iter()
        .flat_map(|r| r.messages.iter())
        .filter(|m| {
            m.role == leveler_model::Role::User
                && m.text_content()
                    .contains("may benefit from a structured plan")
        })
        .count();
    assert!(
        nudges <= runtime.recorded_requests().len(),
        "at most one advisory, repeated only by the transcript itself"
    );
    assert!(
        !runtime.recorded_requests().iter().any(|r| {
            r.messages
                .iter()
                .any(|m| m.text_content().contains("will be refused"))
        }),
        "the advisory must not threaten a refusal that no longer exists"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Case 8: a long exploration with novel reads every round. Short of the
/// absolute round ceiling or an identical-result loop, the runtime injects
/// no "you have not engaged" advisory and never stops the turn on a
/// judgement about whether exploring was worthwhile.
#[tokio::test]
async fn a_long_novel_exploration_is_not_interrupted_by_a_progress_heuristic() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-long-explore-{}",
        std::process::id() as u64 * 67 + 11
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut responses = Vec::new();
    const ROUNDS: usize = 50;
    for i in 0..ROUNDS {
        let name = format!("f{i}.txt");
        std::fs::write(dir.join(&name), format!("content {i}\n")).unwrap();
        responses.push(assistant_tool_call(
            &format!("r{i}"),
            "read",
            serde_json::json!({"path": name}),
        ));
    }
    responses.push(assistant_tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "surveyed every file"}),
    ));
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(responses));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    )
    .with_goal_mode(true);
    let outcome = executor
        .run(
            "add six new verbs to this tool",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Completed, "{outcome:?}");
    // The work rounds, the resolution, and its delivery round.
    assert_eq!(outcome.model_steps as usize, ROUNDS + 2);
    let injected: Vec<String> = runtime
        .recorded_requests()
        .iter()
        .flat_map(|r| r.messages.iter())
        .filter(|m| m.role == leveler_model::Role::User)
        .map(|m| m.text_content())
        .filter(|t| t.contains("Progress check") || t.contains("no edit has been applied"))
        .collect();
    assert!(
        injected.is_empty(),
        "no engagement advisory may be injected: {injected:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The harness-control surface: which protocol tools a turn advertises, and
/// the condition on each. These are the Coding harness's own protocol, not
/// reusable capability, and they are injected around the registry rather than
/// registered in it.
#[tokio::test]
async fn a_turn_advertises_the_harness_control_protocol_it_can_actually_use() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-controls-{}",
        std::process::id() as u64 * 61 + 17
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("done")]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    );
    executor
        .run(
            "hello",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let advertised: Vec<String> = runtime.recorded_requests()[0]
        .tools
        .iter()
        .map(|t| t.name.clone())
        .collect();

    // The top-level turn can ask the user. `ask_user` is a parser alias, not
    // a second advertised tool.
    assert!(
        advertised.iter().any(|n| n == "request_user_input"),
        "request_user_input must be advertised: {advertised:?}"
    );
    assert!(
        !advertised.iter().any(|n| n == "ask_user"),
        "ask_user stays callable but is not advertised: {advertised:?}"
    );
    // Conditional on a real mechanical fact, not on the task or the model.
    assert!(
        advertised.iter().any(|n| n == "request_permissions"),
        "assisted mode can still be asked to widen: {advertised:?}"
    );
    // Depth 0 without delegation configured: no child protocol.
    for child_only in ["claim_write_scope", "report_finding"] {
        assert!(
            !advertised.iter().any(|n| n == child_only),
            "{child_only} belongs to a child turn: {advertised:?}"
        );
    }
    // Goal mode is off here, so the goal protocol is not advertised.
    assert!(
        !advertised.iter().any(|n| n == "update_goal"),
        "update_goal appears only in goal mode: {advertised:?}"
    );
    // And the plan capability is present without anything forcing its use.
    assert!(
        advertised.iter().any(|n| n == "update_plan"),
        "the plan capability stays available: {advertised:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The per-request execution observation is rebuilt every round. It must be
/// attached AFTER the transcript, not folded into the leading control prefix:
/// ahead of the history, its own per-round change breaks the provider's prefix
/// cache for the whole transcript (`https://api-docs.deepseek.com/guides/kv_cache`).
#[tokio::test]
async fn volatile_execution_state_trails_the_transcript_on_the_projected_wire() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-execution-state-tail-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "Root rule.").unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

    let workspace = Workspace::new(&dir).unwrap();
    let tool_context = ToolContext::with_environment(
        workspace,
        PermissionProfile::Assisted,
        Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )),
    )
    .trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    executor
        .run(
            "read lib",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 2);
    let projection = |i: usize| {
        requests[i]
            .projection
            .as_ref()
            .expect("the kernel decides the projection before the request leaves the loop")
    };
    let (p1, p2) = (projection(0), projection(1));

    // The leading prefix is byte-stable across rounds and carries no
    // single-request observation.
    assert_eq!(
        p1.control_prefix_text(),
        p2.control_prefix_text(),
        "the leading control prefix must not change between rounds"
    );
    assert!(p1.control_prefix_text().contains("Root rule."));
    assert!(
        !p1.control_prefix_text().contains("Execution state"),
        "a per-request observation must not be in the leading prefix"
    );

    // The observation is attached after the transcript, once per request, and
    // it really did change (so the test is not vacuous).
    assert!(p1.control_trailing_text().contains("Execution state"));
    assert!(p2.control_trailing_text().contains("Execution state"));
    assert_ne!(
        p1.control_trailing_text(),
        p2.control_trailing_text(),
        "the observation is what changes each round; that is why it trails"
    );

    // The accounting reads the same projection and still sees every block, so
    // the split cannot change a request's cost or its compaction pressure.
    assert_eq!(
        p1.control_text(),
        requests[0].control_context.text(),
        "the split must not drop or rewrite a control block"
    );

    // History only grew: it stays the cached prefix.
    assert!(p2.messages().len() > p1.messages().len());
    std::fs::remove_dir_all(&dir).ok();
}

/// The route contract a provider that replays captured reasoning resolves to
/// (`openai_chat` with `reasoning_replay_scope = always`).
fn reasoning_replay_contract() -> leveler_model::ReasoningReplayContract {
    leveler_model::ReasoningReplayContract::raw_field(
        leveler_model::ReasoningReplayScope::Always,
        leveler_model::MissingReasoningReplay::Omit,
    )
}

/// A round's ledger row carries the reasoning channel of the SAME projection
/// the round admitted itself on.
///
/// The drive computed this number every round (it is what the context
/// accounting shows the user) and then dropped it, so the durable row could
/// never answer "of the input this round sent, how much was replayed
/// thinking?" — a number the provider prices like any other input token. The
/// answer needed a captured request, which is exactly what a ledger row is for.
#[tokio::test]
async fn a_round_row_records_the_projection_s_reasoning_channel() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-agent-projected-reasoning-{}",
        std::process::id() as u64 * 43 + 17
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();

    let reasoning = "为什么先读这个文件 ".repeat(300);
    let first = ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![
                ContentPart::Reasoning {
                    text: reasoning.clone(),
                },
                ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new("c1"),
                        name: "read".to_string(),
                        arguments: serde_json::json!({"path": "src/lib.rs"}),
                    },
                },
            ],
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    };
    let runtime = Arc::new(MockRuntime::new(vec![first, assistant_text("done")]));

    let recorded = Arc::new(Mutex::new(Vec::new()));
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        10,
    )
    .with_reasoning_replay(reasoning_replay_contract())
    .run(
        "read it",
        &mut |_| {},
        &mut SpendSink(recorded.clone()),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let rows = recorded.lock().unwrap().clone();
    let rounds: Vec<_> = rows
        .iter()
        .filter(|row| row.kind == leveler_agent::ModelCallKind::Round)
        .collect();
    assert_eq!(rounds.len(), 2, "two rounds ran: {rows:?}");
    assert_eq!(
        rounds[0].projected_reasoning_tokens,
        Some(0),
        "a round with nothing to replay records zero, not an unknown"
    );
    let replayed = rounds[1]
        .projected_reasoning_tokens
        .expect("the projection's reasoning channel is recorded, never NULL");
    assert!(
        replayed > 0,
        "the second round spanned the first one's captured reasoning, so it paid for it: {replayed}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// F-17: a mixed batch must preserve the model's call order. The first read
/// observes the pre-edit bytes, the write runs between them, and the second
/// read observes the edit. Independent reads still batch concurrently.
#[tokio::test]
async fn mixed_read_write_read_observes_the_edit_between_the_reads() {
    let dir = std::env::temp_dir().join(format!(
        "leveler-rwr-{}-{}",
        std::process::id(),
        leveler_core::new_uuid_string()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "before\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_calls(vec![
            ("r1", "read", serde_json::json!({"path": "a.txt"})),
            (
                "w1",
                "apply_patch",
                serde_json::json!({
                    "patch": "*** Begin Patch\n*** Update File: a.txt\n@@\n-before\n+after\n*** End Patch"
                }),
            ),
            ("r2", "read", serde_json::json!({"path": "a.txt"})),
        ]),
        assistant_text("done"),
    ]));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );
    let mut events = Vec::new();
    executor
        .run(
            "inspect, edit, then inspect again",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("mixed batch completes");
    let preview = |id: &str| {
        events
            .iter()
            .find_map(|event| match event {
                AgentEvent::ToolResult {
                    id: got, preview, ..
                } if got == id => Some(preview.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing result {id}: {events:?}"))
    };
    let first = preview("r1");
    let second = preview("r2");
    assert!(
        first.contains("before") && !first.contains("after"),
        "the first read must observe the pre-edit bytes: {first}"
    );
    assert!(
        second.contains("after"),
        "the second read must observe the edit: {second}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Explicit Plan collaboration: a submitted plan awaiting user confirmation is
/// the axis's normal waiting state, not an unresolved plan. The closeout must
/// end the turn without injecting a continuation nudge or buying extra rounds.
#[tokio::test]
async fn plan_mode_plan_awaiting_confirmation_ends_without_a_closeout_nudge() {
    let dir = plan_freshness_dir("plan-waiting-confirm", 4);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let tool_context = tool_context.with_plan_mode(true);
    let runtime = Arc::new(MockRuntime::new(vec![
        plan_call(
            "p1",
            &[("implement", "in_progress"), ("publish", "pending")],
        ),
        assistant_text("Plan submitted. Waiting for your confirmation before executing."),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "plan the implementation; do not execute before I confirm",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.recorded_requests().len(),
        2,
        "a plan waiting for confirmation must not buy extra model rounds"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::AdvisoryStarted {
                kind: leveler_agent::AdvisoryKind::CloseoutNudge(
                    leveler_agent::closeout::CloseoutReason::PlanUnresolved
                )
            }
        )),
        "no plan-unresolved nudge may be injected while waiting: {events:?}"
    );
    let final_plan = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentEvent::PlanUpdated { steps, .. } => Some(steps.clone()),
            _ => None,
        })
        .expect("the submitted plan is preserved");
    assert_eq!(final_plan.len(), 2);
    assert!(final_plan.iter().any(|step| step.status != "completed"));
    std::fs::remove_dir_all(&dir).ok();
}

/// A checkpoint can replace the original update_plan tool calls. The next
/// request still needs the stable ids behind the declared steps.
#[tokio::test]
async fn resumed_plan_request_carries_only_current_identities_until_replaced() {
    let dir = plan_freshness_dir("resume-ids", 1);
    let steps = serde_json::json!([
        {"id":"audit-marker","step":"append once","status":"completed"},
        {"id":"release-version","step":"write version","status":"in_progress"},
        {"id":"verify-output","step":"verify\n\"quoted\"","status":"pending"},
        {"id":"old-history","step":"retired","status":"abandoned"},
        {"step":"legacy item","status":"pending"},
        {"id":"password=synthetic_test_password_42","step":"omit a masked id","status":"pending"},
        {"id":"safe","step":"password=synthetic_test_password_42","status":"pending"}
    ]);
    let plan = leveler_agent::PlanState {
        steps: serde_json::from_value(steps.clone()).unwrap(),
    };
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "new-plan",
            "update_plan",
            serde_json::json!({
                "plan":[{"id":"replacement","step":"revised","status":"completed"}]
            }),
        ),
        assistant_text("done"),
    ]));
    Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        3,
    )
    .with_seeded_plan(plan)
    .run(
        "continue",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let requests = runtime.recorded_requests();
    let state = |index: usize| {
        let block = requests[index]
            .control_context
            .blocks
            .iter()
            .find(|block| block.name == "execution_state")
            .unwrap();
        assert!(block.text.len() <= 4096);
        serde_json::from_str::<serde_json::Value>(block.text.split_once('\n').unwrap().1).unwrap()
    };
    let first = state(0);
    assert_eq!(first["declared_plan"]["total"], 6);
    assert!(!first.to_string().contains("synthetic_test_password_42"));
    let projected = first["declared_plan"]["steps"].as_array().unwrap();
    assert_eq!(projected.len(), 4);
    assert_eq!(
        projected[..3],
        [steps[0].clone(), steps[1].clone(), steps[2].clone()]
    );
    assert_eq!(projected[3]["id"], "safe");
    assert_eq!(first["declared_plan"]["steps_omitted"], 2);
    assert!(!first.to_string().contains("old-history"));
    assert_eq!(state(1)["declared_plan"]["completed"], 1);
    assert!(state(1)["declared_plan"].get("steps").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn resumed_plan_request_bounds_encoded_data_and_skips_visible_or_unseeded_ids() {
    let dir = plan_freshness_dir("resume-ids-bound", 1);
    let mut steps = vec![serde_json::json!({
        "id":"oversize".repeat(1200), "step":"do not truncate identities", "status":"completed"
    })];
    for index in 0..100 {
        steps.push(serde_json::json!({
            "id":format!("id-{index}"),"step":"\0".repeat(500),
            "status":if index == 99 { "in_progress" } else { "completed" }
        }));
    }
    let plan = leveler_agent::PlanState {
        steps: serde_json::from_value(serde_json::json!(steps)).unwrap(),
    };
    let replay = assistant_tool_call("visible", "update_plan", serde_json::json!({"plan":steps}));
    let history = vec![
        Message::text(Role::User, "work"),
        replay.message,
        Message::from_parts(
            Role::Tool,
            vec![ContentPart::ToolResult {
                result: leveler_model::ToolResultContent {
                    call_id: ToolCallId::new("visible"),
                    content: "recorded".into(),
                    is_error: false,
                },
            }],
            None,
        ),
    ];
    for (seed, prior, project) in [
        (plan.clone(), vec![], true),
        (plan, history.clone(), false),
        (leveler_agent::PlanState::default(), history, false),
    ] {
        let runtime = Arc::new(MockRuntime::new(vec![
            assistant_text("done"),
            assistant_text("done"),
        ]));
        let empty = seed.is_empty();
        Executor::new(
            runtime.clone(),
            Arc::new(default_registry()),
            ToolContext::new(Workspace::new(&dir).unwrap(), PermissionProfile::Assisted)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            2,
        )
        .with_seeded_plan(seed)
        .run_conversation(
            prior,
            vec![ContentPart::Text {
                text: "continue".into(),
            }],
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let requests = runtime.recorded_requests();
        let block = requests[0]
            .control_context
            .blocks
            .iter()
            .find(|b| b.name == "execution_state")
            .unwrap();
        assert!(block.text.len() <= 4096);
        let state: serde_json::Value =
            serde_json::from_str(block.text.split_once('\n').unwrap().1).unwrap();
        let declared = &state["declared_plan"];
        if project {
            let shown = declared["steps"].as_array().unwrap();
            assert_eq!(shown.last().unwrap()["id"], "id-99");
            assert_eq!(declared["steps_omitted"], 101 - shown.len());
            assert!(!block.text.contains("oversize"));
        } else {
            assert!(declared.get("steps").is_none());
            assert_eq!(declared["total"], if empty { 0 } else { 101 });
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn recovery_bare_resume_charges_one_attempt_per_window_and_stops_at_two() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_text_finished(
            "",
            FinishReason::Length
        );
        4
    ]));
    let mut progress = leveler_coding_workflow::ProgressLedger::default();
    let mut events = Vec::new();
    for _ in 0..3 {
        let outcome = recovery_executor(dir.path(), runtime.clone(), 1)
            .with_seeded_progress(progress)
            .resume(
                vec![Message::user_input("answer")],
                &mut |e| events.push(e),
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
        progress = outcome.progress;
    }
    let error = recovery_executor(dir.path(), runtime.clone(), 1)
        .with_seeded_progress(progress)
        .resume_tracked(
            vec![Message::user_input("answer")],
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error.error,AgentError::Model(e) if e.kind==leveler_model::ModelErrorKind::Truncated)
    );
    assert_eq!(error.facts.model_steps, 0);
    assert_eq!(runtime.recorded_requests().len(), 3);
    let repairs = events
        .iter()
        .filter(|e| matches!(e,AgentEvent::RuntimeInjection{kind,..} if kind=="length_recovery"));
    assert_eq!(repairs.count(), 2);
}

#[derive(Default)]
struct RecoveryJournal {
    latest: Mutex<leveler_coding_workflow::ProgressLedger>,
    durable: Mutex<leveler_coding_workflow::ProgressLedger>,
}

#[async_trait]
impl leveler_engine::EventBarrier for RecoveryJournal {
    async fn flush(&self) -> Result<(), leveler_engine::PortError> {
        *self.durable.lock().unwrap() = self.latest.lock().unwrap().clone();
        Ok(())
    }
    fn record_child_tool_event(&self, _: leveler_engine::ChildToolEvent) {
        unreachable!()
    }
}

#[tokio::test]
async fn recovery_crash_at_fragment_append_has_a_durable_expected_ordinal() {
    struct InterruptedAppend;
    #[async_trait]
    impl leveler_agent::TranscriptSink for InterruptedAppend {
        async fn watermark(&mut self) -> Result<Option<u64>, leveler_engine::PortError> {
            Ok(Some(1))
        }
        async fn append(&mut self, messages: &[Message]) -> Result<(), leveler_engine::PortError> {
            if messages[0].role == Role::Assistant {
                return Err(leveler_engine::PortError::Persistence("interrupted".into()));
            }
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let journal = Arc::new(RecoveryJournal::default());
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text_finished(
        "LEFT/",
        FinishReason::Length,
    )]));
    let prior = vec![Message::user_input("answer")];
    let result = recovery_executor(dir.path(), runtime, 2)
        .with_event_barrier(journal.clone())
        .resume(
            prior.clone(),
            &mut |e| {
                if let AgentEvent::ProgressUpdated { ledger } = e {
                    *journal.latest.lock().unwrap() = ledger;
                }
            },
            &mut InterruptedAppend,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(result, Err(AgentError::Persistence(_))));
    let progress = journal.durable.lock().unwrap().clone();
    assert_eq!(
        progress
            .length_reply_v1
            .as_ref()
            .and_then(|r| r.transcript_ordinal),
        Some(2)
    );
    let retry = Arc::new(MockRuntime::new(vec![assistant_text("RIGHT")]));
    let result = recovery_executor(dir.path(), retry.clone(), 1)
        .with_seeded_progress(progress)
        .resume(
            prior,
            &mut |_| {},
            &mut InterruptedAppend,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        result,
        Err(AgentError::ContextManagementFailure(_))
    ));
    assert!(retry.recorded_requests().is_empty());
}

#[tokio::test]
async fn recovery_crash_before_stream_headers_does_not_grant_a_free_continuation() {
    use leveler_coding_workflow::ProgressLedger;

    let dir = tempfile::tempdir().unwrap();
    let journal = Arc::new(RecoveryJournal::default());
    let seed = ProgressLedger {
        length_continuations: Some(0),
        ..Default::default()
    };
    *journal.durable.lock().unwrap() = seed.clone();
    *journal.latest.lock().unwrap() = seed.clone();
    let mut snapshot = None;
    let mut proved_sent = false;
    let runtime = Arc::new(MockRuntime::new(vec![assistant_text("late response")]));
    recovery_executor(dir.path(), runtime, 1)
        .with_seeded_progress(seed)
        .with_event_barrier(journal.clone())
        .resume(
            vec![Message::user_input("answer")],
            &mut |e| match e {
                AgentEvent::ProgressUpdated { ledger } => *journal.latest.lock().unwrap() = ledger,
                AgentEvent::RuntimeInjection { kind, .. } if kind == "length_recovery" => {
                    proved_sent = true;
                }
                // A crash while awaiting HTTP headers leaves only this durable prefix.
                AgentEvent::StreamAttemptStarted => {
                    assert!(!proved_sent);
                    let ledger = journal.durable.lock().unwrap();
                    assert_eq!(ledger.length_continuations, Some(0));
                    snapshot = Some(serde_json::to_vec(&*ledger).unwrap());
                }
                _ => {}
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(proved_sent);
    let resume = Arc::new(MockRuntime::new(vec![
        assistant_text_finished(
            "",
            FinishReason::Length
        );
        2
    ]));
    let error = recovery_executor(dir.path(), resume.clone(), 4)
        .with_seeded_progress(serde_json::from_slice(&snapshot.unwrap()).unwrap())
        .resume(
            vec![Message::user_input("answer")],
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(resume.recorded_requests().len(), 1);
    assert!(matches!(error, AgentError::Model(e)
        if e.kind == leveler_model::ModelErrorKind::Truncated
            && e.message.contains("confirmed: 1")
            && e.message.contains("unknown: 1")));
}

#[tokio::test]
async fn recovery_not_sent_releases_only_the_current_hold_without_claiming_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(ExhaustedTimeoutRuntime {
        fails_left: Mutex::new(1),
        kind: leveler_model::ModelErrorKind::Truncated,
    });
    let mut progress = leveler_coding_workflow::ProgressLedger {
        length_continuations: Some(0),
        unconfirmed_length_continuations: 1,
        ..Default::default()
    };
    let mut reserved = false;
    let result = Executor::new(
        runtime,
        Arc::new(default_registry()),
        ToolContext::new(
            Workspace::new(dir.path()).unwrap(),
            PermissionProfile::Assisted,
        )
        .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        2,
    )
    .with_seeded_progress(progress.clone())
    .resume(
        vec![Message::user_input("answer")],
        &mut |event| match event {
            AgentEvent::ProgressUpdated { ledger } => {
                reserved |= ledger.unconfirmed_length_continuations == 2;
                progress = ledger;
            }
            AgentEvent::RuntimeInjection { kind, .. } => assert_ne!(kind, "length_recovery"),
            _ => {}
        },
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    assert!(matches!(result, Err(AgentError::Model(e))
            if e.delivery_state == leveler_model::DeliveryState::NotSent));
    assert!(reserved);
    assert_eq!(progress.length_continuations, Some(0));
    assert_eq!(progress.unconfirmed_length_continuations, 1);
}
