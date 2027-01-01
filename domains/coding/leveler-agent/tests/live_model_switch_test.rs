//! Deterministic truth tests for the live model switch's applied fact.
//!
//! The switch is only "applied" once the target model's physical request
//! actually starts: request assembly, budget admission, cancellation and local
//! pre-send failures must not report it. These tests pin that lifecycle with a
//! scripted runtime and a tool that commits the switch while the first request
//! is already in flight.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::{
    AgentError, Executor, LiveModelSwitch, LiveModelSwitchHost, ModelSwitchRequest, NoopSink,
    StepLimits, StopReason, SwitchRejection,
};
use leveler_core::{RequestId, ToolCallId};
use leveler_execution::{PermissionProfile, RiskLevel, Workspace};
use leveler_model::{
    ContentPart, DeliveryState, FinishReason, Message, ModelError, ModelErrorKind,
    ModelEventStream, ModelPricing, ModelProfile, ModelRef, ModelRequest, ModelResponse,
    ModelRuntime, RetryBudget, Role, TokenUsage, ToolCall,
};
use leveler_tools::{Tool, ToolContext, ToolError, ToolOutput};

/// Commits a switch to `target` from inside a running tool call — exactly the
/// mid-turn ordering a real SelectModel has while the first request settled
/// and the next boundary has not been reached.
struct SwitchGate {
    switch: Arc<LiveModelSwitch>,
    target: ModelRef,
    executions: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for SwitchGate {
    fn name(&self) -> &str {
        "switch_gate"
    }

    fn description(&self) -> &str {
        "test-only live switch trigger"
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    async fn execute(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        self.switch.offer(ModelSwitchRequest {
            model: self.target.clone(),
            overrides: None,
        });
        Ok(ToolOutput::ok("switch offered"))
    }
}

struct NoopTool;

#[async_trait]
impl Tool for NoopTool {
    fn name(&self) -> &str {
        "noop"
    }

    fn description(&self) -> &str {
        "test-only no-op"
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    async fn execute(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::ok("ok"))
    }
}

/// A safe tool whose result is large enough to push a small route over its
/// fold threshold immediately after a live switch adopts it.
struct BigTool;

#[async_trait]
impl Tool for BigTool {
    fn name(&self) -> &str {
        "big"
    }

    fn description(&self) -> &str {
        "test-only large-output tool"
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    async fn execute(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::ok(
            "large tool payload line for compaction pressure\n".repeat(800),
        ))
    }
}

struct ScriptRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRef>>,
    applied: Arc<AtomicUsize>,
    b_limits: Mutex<Option<(u32, u32, u32)>>,
    cancel_on_b_profile: Mutex<Option<CancellationToken>>,
    b_stream_not_sent: std::sync::atomic::AtomicBool,
    applied_at_b_stream_entry: Mutex<Vec<usize>>,
    /// A newer selection committed while model b's profile is resolving,
    /// simulating a concurrent SelectModel/CAS commit at the exact timing
    /// window between take and shape adoption.
    offer_while_b_profile: Mutex<Option<(Arc<LiveModelSwitch>, ModelRef)>>,
}

impl ScriptRuntime {
    fn new(responses: Vec<ModelResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            applied: Arc::new(AtomicUsize::new(0)),
            b_limits: Mutex::new(None),
            cancel_on_b_profile: Mutex::new(None),
            b_stream_not_sent: std::sync::atomic::AtomicBool::new(false),
            applied_at_b_stream_entry: Mutex::new(Vec::new()),
            offer_while_b_profile: Mutex::new(None),
        })
    }

    fn set_b_limits(&self, window: u32, reliable: u32, output: u32) {
        *self.b_limits.lock().unwrap() = Some((window, reliable, output));
    }

    fn set_cancel_on_b_profile(&self, token: CancellationToken) {
        *self.cancel_on_b_profile.lock().unwrap() = Some(token);
    }

    fn set_b_not_sent(&self) {
        self.b_stream_not_sent.store(true, Ordering::SeqCst);
    }

    fn set_offer_while_b_profile(&self, switch: Arc<LiveModelSwitch>, target: ModelRef) {
        *self.offer_while_b_profile.lock().unwrap() = Some((switch, target));
    }

    fn request_models(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|model| model.to_string())
            .collect()
    }

    fn profile_json(model: &ModelRef, window: u32, reliable: u32, output: u32) -> ModelProfile {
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
                "context_window": window, "reliable_context": reliable,
                "max_output_tokens": output, "max_tool_schema_bytes": 32768,
                "max_parallel_tool_calls": 1
            },
            "reasoning": {"style": "none"}
        }))
        .expect("valid profile")
    }
}

#[async_trait]
impl ModelRuntime for ScriptRuntime {
    async fn generate(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unreachable!("the executor streams")
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        self.requests.lock().unwrap().push(request.model.clone());
        if request.model.model == "b" {
            self.applied_at_b_stream_entry
                .lock()
                .unwrap()
                .push(self.applied.load(Ordering::SeqCst));
            if self.b_stream_not_sent.load(Ordering::SeqCst) {
                return Err(ModelError::new(
                    ModelErrorKind::InvalidRequest,
                    "request could not be assembled",
                )
                .with_delivery_state(DeliveryState::NotSent));
            }
        }
        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("script exhausted");
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        if model.model == "b" {
            if let Some(token) = self.cancel_on_b_profile.lock().unwrap().take() {
                token.cancel();
            }
            if let Some((switch, target)) = self.offer_while_b_profile.lock().unwrap().take() {
                switch.offer(ModelSwitchRequest {
                    model: target,
                    overrides: None,
                });
            }
            let (window, reliable, output) = self
                .b_limits
                .lock()
                .unwrap()
                .unwrap_or((131_072, 65_536, 4_096));
            return Ok(Self::profile_json(model, window, reliable, output));
        }
        Ok(Self::profile_json(model, 131_072, 65_536, 8_192))
    }

    fn retry_budget(&self, _model: &ModelRef) -> RetryBudget {
        RetryBudget {
            max_retries: 0,
            recovery_seconds: None,
        }
    }
}

fn call(id: &str, name: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::from_parts(
            Role::Assistant,
            vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new(id),
                    name: name.to_string(),
                    arguments: serde_json::json!({}),
                },
            }],
            None,
        ),
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage {
            input_tokens: 10,
            output_tokens: 5,
            cached_input_tokens: 0,
            cached_input_tokens_reported: false,
            cache_creation_input_tokens: 0,
            reasoning_tokens: None,
        },
    }
}

fn answer(text: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, text),
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    runtime: Arc<ScriptRuntime>,
    switch: Arc<LiveModelSwitch>,
    applied: Arc<Mutex<Vec<String>>>,
    rejected: Arc<Mutex<Vec<(String, SwitchRejection)>>>,
    gate_executions: Arc<AtomicUsize>,
}

fn fixture(responses: Vec<ModelResponse>) -> Fixture {
    let runtime = ScriptRuntime::new(responses);
    let switch = Arc::new(LiveModelSwitch::new());
    let applied = Arc::new(Mutex::new(Vec::new()));
    let rejected = Arc::new(Mutex::new(Vec::new()));
    let gate_executions = Arc::new(AtomicUsize::new(0));
    {
        let applied = applied.clone();
        let rejected = rejected.clone();
        let runtime_applied = runtime.applied.clone();
        switch.attach_host(LiveModelSwitchHost {
            applied: Box::new(move |model| {
                runtime_applied.fetch_add(1, Ordering::SeqCst);
                applied.lock().unwrap().push(model.to_string());
            }),
            rejected: Box::new(move |model, reason| {
                rejected.lock().unwrap().push((model.to_string(), reason));
            }),
        });
    }
    Fixture {
        _tmp: tempfile::tempdir().unwrap(),
        runtime,
        switch,
        applied,
        rejected,
        gate_executions,
    }
}

fn executor_with_runtime(
    fixture: &Fixture,
    runtime: Arc<ScriptRuntime>,
    extra: impl FnOnce(Executor) -> Executor,
) -> Executor {
    let workspace = Workspace::new(fixture._tmp.path()).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let mut registry = leveler_tools::default_registry();
    registry.register(Arc::new(SwitchGate {
        switch: fixture.switch.clone(),
        target: ModelRef::new("mock", "b"),
        executions: fixture.gate_executions.clone(),
    }));
    registry.register(Arc::new(NoopTool));
    registry.register(Arc::new(BigTool));
    let base = Executor::new(
        runtime,
        Arc::new(registry),
        tool_context,
        ModelRef::new("mock", "a"),
        0,
    )
    .with_delegation(false)
    .with_step_limits(StepLimits::default())
    .with_live_model_switch(Some(fixture.switch.clone()));
    extra(base)
}

fn executor(fixture: &Fixture, extra: impl FnOnce(Executor) -> Executor) -> Executor {
    executor_with_runtime(fixture, fixture.runtime.clone(), extra)
}

fn pricing() -> ModelPricing {
    ModelPricing {
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 1.0,
        cached_input_usd_per_mtok: None,
    }
}

/// Control: a switch whose target request really starts is reported exactly
/// once, and only after the runtime accepted the request — not at assembly.
#[tokio::test]
async fn applied_is_reported_once_when_the_target_request_actually_starts() {
    let fixture = fixture(vec![call("c-gate", "switch_gate"), answer("done")]);
    let outcome = executor(&fixture, |executor| executor)
        .run(
            "do the work",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the switched turn completes");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(fixture.runtime.request_models(), vec!["mock/a", "mock/b"]);
    assert_eq!(fixture.gate_executions.load(Ordering::SeqCst), 1);
    assert_eq!(*fixture.applied.lock().unwrap(), vec!["mock/b"]);
    assert!(fixture.rejected.lock().unwrap().is_empty());
    assert_eq!(
        fixture
            .runtime
            .applied_at_b_stream_entry
            .lock()
            .unwrap()
            .clone(),
        vec![0],
        "the switch must not be reported applied before the target request starts"
    );
}

/// New model configuration is adopted at the boundary, but the assembled
/// request cannot be admitted (cost cap with no pricing on the new route):
/// no byte is sent, the turn fails, and the switch is never reported applied.
#[tokio::test]
async fn an_assembly_admission_failure_is_not_reported_as_applied() {
    let fixture = fixture(vec![call("c-gate", "switch_gate"), answer("never")]);
    let result = executor(&fixture, |executor| {
        executor
            .with_pricing(Some(pricing()))
            .with_step_limits(StepLimits {
                max_cost_usd_micros: Some(1_000_000),
                ..StepLimits::default()
            })
    })
    .run(
        "do the work",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(result, Err(AgentError::InvalidBudget(ref message)) if message.contains("pricing")),
        "the request admission failure is explicit: {result:?}"
    );
    assert_eq!(
        fixture.runtime.request_models(),
        vec!["mock/a"],
        "the new model's request was never started"
    );
    assert!(
        fixture.applied.lock().unwrap().is_empty(),
        "an adopted configuration whose request never starts is not an applied switch"
    );
}

/// The new route's context window cannot fund the next request. Switching is
/// rejected explicitly, the turn continues on its old model, and no request
/// is sent under the unfundable route.
#[tokio::test]
async fn context_exhaustion_after_adoption_rejects_instead_of_reporting_applied() {
    let fixture = fixture(vec![call("c-gate", "switch_gate"), answer("done on a")]);
    fixture.runtime.set_b_limits(2_048, 1_024, 256);
    let executor = executor(&fixture, |executor| executor);
    let outcome = executor
        .run(
            "do the work",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the turn continues on the old model");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(outcome.final_text.contains("done on a"), "{outcome:?}");
    assert_eq!(
        fixture.runtime.request_models(),
        vec!["mock/a", "mock/a"],
        "the unfundable model never gets a request"
    );
    assert!(
        fixture.applied.lock().unwrap().is_empty(),
        "ContextExhausted after adoption is not an applied switch"
    );
    let rejected = fixture.rejected.lock().unwrap().clone();
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(rejected[0].0, "mock/b");
    assert!(
        matches!(rejected[0].1, SwitchRejection::ContextWindowInsufficient(_)),
        "the rejection names the context window: {rejected:?}"
    );
}

/// Adoption and cancellation race: the profile resolves and the shape is
/// written, but cancellation wins before the request starts. Nothing is sent
/// to the new model and the switch is not reported applied.
#[tokio::test]
async fn cancellation_before_the_target_request_starts_is_not_reported_applied() {
    let fixture = fixture(vec![call("c-gate", "switch_gate"), answer("never")]);
    let token = CancellationToken::new();
    fixture.runtime.set_cancel_on_b_profile(token.clone());
    let result = executor(&fixture, |executor| executor)
        .run("do the work", &mut |_| {}, &mut NoopSink, token)
        .await;
    assert!(
        matches!(result, Err(AgentError::Cancelled)),
        "the turn is cancelled: {result:?}"
    );
    assert_eq!(
        fixture.runtime.request_models(),
        vec!["mock/a"],
        "the target model request never started"
    );
    assert!(
        fixture.applied.lock().unwrap().is_empty(),
        "a cancelled adoption whose request never started is not an applied switch"
    );
}

/// Local request assembly/encoding fails before anything leaves the process
/// (`NotSent`): the switch is not reported applied by the host.
#[tokio::test]
async fn a_not_sent_target_request_is_not_reported_applied() {
    let fixture = fixture(vec![call("c-gate", "switch_gate"), answer("never")]);
    fixture.runtime.set_b_not_sent();
    let executor = executor(&fixture, |executor| executor);
    let result = executor
        .run(
            "do the work",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(result, Err(AgentError::Model(ref error)) if error.kind == ModelErrorKind::InvalidRequest),
        "the local assembly failure is explicit: {result:?}"
    );
    assert_eq!(fixture.runtime.request_models(), vec!["mock/a", "mock/b"]);
    assert!(
        fixture.applied.lock().unwrap().is_empty(),
        "a NotSent request was never started and must not report a switch"
    );
}

/// A→B→C with a controllable timing window: B is taken at the boundary and
/// its profile resolution is in flight while C is committed. The older B
/// must be abandoned and never reach the wire; C is taken at the next
/// boundary and is the only model reported applied.
#[tokio::test]
async fn a_newer_commit_during_profile_resolution_supersedes_the_adopted_older_selection() {
    let fixture = fixture(vec![
        call("c-gate", "switch_gate"),
        call("c-noop", "noop"),
        answer("done on c"),
    ]);
    fixture
        .runtime
        .set_offer_while_b_profile(fixture.switch.clone(), ModelRef::new("mock", "c"));
    let outcome = executor(&fixture, |executor| executor)
        .run(
            "do the work",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the turn completes on the newest selection");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        fixture.runtime.request_models(),
        vec!["mock/a", "mock/a", "mock/c"],
        "B must never receive a request; C is adopted and executed"
    );
    assert_eq!(
        *fixture.applied.lock().unwrap(),
        vec!["mock/c"],
        "only the newest committed selection is reported applied"
    );
    assert!(fixture.rejected.lock().unwrap().is_empty());
}

/// Switching from a large-window model to a small-window model folds the
/// existing context under the NEW route's resolved policy before the new
/// route's request is sent, and the fold is visible as a ledger fact naming
/// that route.
#[tokio::test]
async fn switch_to_a_smaller_window_folds_under_the_new_route_and_records_a_ledger() {
    let fixture = fixture(vec![
        call("c-big", "big"),
        call("c-noop", "noop"),
        call("c-gate", "switch_gate"),
        answer("SUMMARY: big output was inspected"),
        answer("done on b"),
    ]);
    fixture.runtime.set_b_limits(32_000, 12_000, 1_024);
    let mut events = Vec::new();
    let outcome = executor(&fixture, |executor| executor)
        .run(
            "inspect the big output",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the switched turn completes after folding for the smaller route");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(outcome.final_text.contains("done on b"), "{outcome:?}");
    assert_eq!(
        fixture.runtime.request_models(),
        vec!["mock/a", "mock/a", "mock/a", "mock/b", "mock/b"],
        "three requests on a, then the briefing and folded request on b"
    );
    assert_eq!(*fixture.applied.lock().unwrap(), vec!["mock/b"]);
    let ledger = events
        .iter()
        .find_map(|event| match event {
            leveler_agent::AgentEvent::ContextCompaction { ledger }
                if ledger.outcome == leveler_model::CompactionOutcome::Committed =>
            {
                Some((**ledger).clone())
            }
            _ => None,
        })
        .expect("the live-switch fold emitted its structured ledger");
    assert_eq!(ledger.trigger, leveler_model::CompactionTrigger::Soft);
    assert_eq!(ledger.provider.as_deref(), Some("mock"));
    assert_eq!(ledger.model.as_deref(), Some("b"));
    assert_eq!(ledger.model_window_tokens, Some(32_000));
    assert_eq!(ledger.reliable_context_tokens, Some(12_000));
    assert_eq!(ledger.soft_threshold_tokens, 12_000);
    assert!(ledger.reclaimed_tokens_estimated > 0, "{ledger:?}");
    assert!(
        ledger
            .messages_before
            .is_some_and(|before| before > ledger.messages_after.unwrap_or(before)),
        "the fold really shrank the active message count: {ledger:?}"
    );
    assert!(
        ledger.model_step.is_some(),
        "the fold records its model-step boundary: {ledger:?}"
    );
}
