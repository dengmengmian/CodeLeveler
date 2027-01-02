//! AEO-Final Continuation F2 — progress detection/recovery matrix (P12, P14,
//! P17–P19, P24–P36) plus the deterministic controlled-fault recovery and
//! containment controls.
//!
//! Every test drives the production `Executor` / `CodingRuntime` with a
//! scripted model runtime. What is asserted is the model-visible tool result
//! (the text the next request actually carries), the executed-call count, the
//! request count and the durable terminal/goal facts.
//!
//! The progress signal is feedback about structure, never a refusal and never
//! a completion authority. These tests pin:
//! - a repeat is noted only for the same call + same outcome + unchanged
//!   workspace, at attempts 2, 4, 8, …;
//! - the note enters the model-visible input of the next request;
//! - strategy change stays available and a legitimate repeat/wait/retry runs;
//! - the signal is per drive (new turn, compaction only in-drive, resume,
//!   host restart, worker attempt, session, project);
//! - containment beyond the note is the existing generic step/refusal bound,
//!   and it leaves durable unresolved state (owed goal/requirements) intact.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::coding::{CodingRuntime, ExecutorFactory, TaskSpec};
use leveler_agent::{
    AgentError, AgentEvent, AutoClarify, ContinuationPolicy, Executor, NoopSink, StepLimits,
    StopReason,
};
use leveler_core::{EnvSnapshot, RequestId, ToolCallId};
use leveler_engine::{EngineEvent, ExecutionKind, TaskEngine};
use leveler_execution::{
    ApprovalDecision, ApprovalRequest, Approver, AutoApprove, AutoDeny, PermissionProfile,
    RiskLevel, Workspace,
};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEvent, ModelEventStream, ModelProfile,
    ModelRef, ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall, ToolChoice,
};
use leveler_storage::{Database, GoalStore};
use leveler_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};

// ---------------------------------------------------------------------------
// Shared test surface
// ---------------------------------------------------------------------------

/// The surface a real coding turn gets: the tool crate's composition plus the
/// harness controls this crate registers (`update_plan`).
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

fn substitute(value: &mut serde_json::Value, map: &HashMap<String, String>) {
    match value {
        serde_json::Value::String(text) => {
            if let Some(replacement) = map.get(text.as_str()) {
                *text = replacement.clone();
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                substitute(item, map);
            }
        }
        serde_json::Value::Object(map_value) => {
            for item in map_value.values_mut() {
                substitute(item, map);
            }
        }
        _ => {}
    }
}

/// Scripted model runtime shared by the progress-matrix tests. It records every
/// request (so the test asserts what the MODEL saw) and can substitute the
/// runtime task id into a later call (`{task}`).
struct MockRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
    substitutions: Arc<Mutex<HashMap<String, String>>>,
    usage: Option<TokenUsage>,
}

impl MockRuntime {
    fn new(responses: Vec<ModelResponse>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Mutex::new(Vec::new()),
            substitutions: Arc::new(Mutex::new(HashMap::new())),
            usage: None,
        }
    }

    #[cfg(unix)]
    fn with_substitutions(mut self, substitutions: Arc<Mutex<HashMap<String, String>>>) -> Self {
        self.substitutions = substitutions;
        self
    }

    fn push(&self, responses: Vec<ModelResponse>) {
        self.responses.lock().unwrap().extend(responses);
    }

    fn remaining(&self) -> usize {
        self.responses.lock().unwrap().len()
    }

    fn recorded_requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn main_requests(&self) -> Vec<ModelRequest> {
        self.recorded_requests()
            .into_iter()
            .filter(|request| request.tool_choice != ToolChoice::None)
            .collect()
    }

    fn next_response(&self, request: &ModelRequest) -> Result<ModelResponse, ModelError> {
        let mut response = self.responses.lock().unwrap().pop_front().ok_or_else(|| {
            ModelError::new(leveler_model::ModelErrorKind::Other, "no more responses")
        })?;
        let map = self.substitutions.lock().unwrap().clone();
        if !map.is_empty() {
            for part in &mut response.message.content {
                if let ContentPart::ToolCall { call } = part {
                    substitute(&mut call.arguments, &map);
                }
            }
        }
        let _ = request;
        Ok(response)
    }

    fn events_for(&self, response: ModelResponse) -> Vec<Result<ModelEvent, ModelError>> {
        let mut events = vec![Ok(ModelEvent::MessageStarted {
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
        if let Some(usage) = self.usage {
            events.push(Ok(ModelEvent::UsageUpdated { usage }));
        }
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        events
    }
}

#[async_trait]
impl ModelRuntime for MockRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        self.requests.lock().unwrap().push(request.clone());
        self.next_response(&request)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        self.requests.lock().unwrap().push(request.clone());
        let response = self.next_response(&request)?;
        let events = self.events_for(response);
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

/// A single response carrying several tool calls (used for same-round cancel
/// tests where one completed call precedes a call cancelled before it runs).
fn assistant_batch(calls: &[(&str, &str, serde_json::Value)]) -> ModelResponse {
    assistant_parts(
        calls
            .iter()
            .map(|(id, name, args)| ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new(*id),
                    name: (*name).to_string(),
                    arguments: args.clone(),
                },
            })
            .collect(),
    )
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            if let Some(parent) = Path::new(name).parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(dir.path().join(parent)).unwrap();
            }
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn context(&self) -> ToolContext {
        self.context_with(PermissionProfile::Assisted)
    }

    fn context_with(&self, mode: PermissionProfile) -> ToolContext {
        ToolContext::new(Workspace::new(self.path()).unwrap(), mode)
            .trust_all_definitions_for_tests()
    }

    fn projectless_context(&self) -> ToolContext {
        let env = Arc::new(EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        ));
        ToolContext::without_workspace_with_environment(PermissionProfile::Assisted, env)
            .trust_all_definitions_for_tests()
    }
}

fn executor(runtime: Arc<MockRuntime>, context: ToolContext, steps: u32) -> Executor {
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        context,
        ModelRef::new("mock", "m"),
        steps,
    )
}

async fn run_executor(
    executor: &Executor,
    goal: &str,
) -> (
    Result<leveler_agent::AgentOutcome, AgentError>,
    Vec<AgentEvent>,
) {
    let mut events = Vec::new();
    let outcome = executor
        .run(
            goal,
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await;
    (outcome, events)
}

/// Every tool result visible to the model, keyed by call id, across all
/// recorded requests. Later requests repeat earlier results, so a map is the
/// stable view of what the model actually received.
fn results_by_call(requests: &[ModelRequest]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for request in requests {
        for message in &request.messages {
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part {
                    out.insert(result.call_id.as_str().to_string(), result.content.clone());
                }
            }
        }
    }
    out
}

/// Tool results from one recorded request, in order.
fn request_tool_results(request: &ModelRequest) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for message in &request.messages {
        for part in &message.content {
            if let ContentPart::ToolResult { result } = part {
                out.push((result.call_id.as_str().to_string(), result.content.clone()));
            }
        }
    }
    out
}

fn all_results_in_order(requests: &[ModelRequest]) -> Vec<String> {
    let mut out = Vec::new();
    for request in requests {
        for (_, content) in request_tool_results(request) {
            out.push(content);
        }
    }
    out
}

fn count_progress_notes(text: &str) -> usize {
    text.matches("[progress]").count()
}

/// The `[progress]` lines/paragraphs appended to one tool result.
#[cfg(unix)]
fn progress_notes_in(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.starts_with("[progress]"))
        .map(str::to_string)
        .collect()
}

fn find_events<T>(events: &[AgentEvent], f: impl FnMut(&AgentEvent) -> Option<T>) -> Vec<T> {
    events.iter().filter_map(f).collect()
}

fn find_engine_events<T>(
    events: &[EngineEvent],
    f: impl FnMut(&EngineEvent) -> Option<T>,
) -> Vec<T> {
    events.iter().filter_map(f).collect()
}

// ---------------------------------------------------------------------------
// P12 + containment: duplicate recovery attempts are noted, never refused, and
// the existing model-step window is the controlled stop.
// ---------------------------------------------------------------------------

/// P12: model recovery attempts that keep producing the identical no-op call
/// are executed every time, carry the factual notes at 2 and 4, and are
/// contained by the existing model-step window — not by a per-repeat refusal.
#[tokio::test]
async fn p12_repeated_noop_recovery_is_noted_and_contained_by_the_model_step_window() {
    let fixture = Fixture::new(&[("proof.txt", "PROOF_42\n")]);
    let same = serde_json::json!({
        "path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_42"
    });
    let script = vec![
        assistant_tool_call("c1", "edit", same.clone()),
        assistant_tool_call("c2", "edit", same.clone()),
        assistant_tool_call("c3", "edit", same.clone()),
        assistant_tool_call("c4", "edit", same),
        assistant_text("must not be requested"),
    ];
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = executor(runtime.clone(), fixture.context(), 4);
    let (outcome, events) = run_executor(&executor, "make proof.txt carry PROOF_42").await;
    let outcome = outcome.expect("a bounded window is a normal stop");

    assert_eq!(
        find_events(&events, |event| match event {
            AgentEvent::ToolCall { name, .. } if name == "edit" => Some(()),
            _ => None,
        })
        .len(),
        4,
        "every repeat reached the tool; nothing is refused per repeat"
    );
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        4,
        "the window ceiling stops before a fifth request"
    );
    assert_eq!(outcome.model_steps, 4);
    assert_eq!(
        outcome.stop_reason,
        StopReason::BudgetExhausted,
        "the existing generic window is the controlled stop: {outcome:?}"
    );
    let detail = format!(
        "{} {}",
        outcome.stop_detail.as_deref().unwrap_or(""),
        outcome.final_text
    );
    assert!(
        detail.contains("model-step") || detail.contains("model_step"),
        "the stop names the mechanical bound: {detail}"
    );
    assert!(
        !outcome.final_text.contains("must not be requested"),
        "the scripted final answer was never reached: {}",
        outcome.final_text
    );
    assert!(
        outcome.modified_files.is_empty(),
        "no fabricated modification: {:?}",
        outcome.modified_files
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("proof.txt")).unwrap(),
        "PROOF_42\n"
    );

    // c4's result exists on the event stream, but the window stopped before
    // another model request could carry it; c2 is the model-visible input
    // proof checked below.
    let mut event_results: HashMap<String, String> = HashMap::new();
    for event in &events {
        if let AgentEvent::ToolResult {
            id, name, preview, ..
        } = event
            && name == "edit"
        {
            event_results.insert(id.clone(), preview.clone());
        }
    }
    let first = &event_results["c1"];
    let second = &event_results["c2"];
    let third = &event_results["c3"];
    let fourth = &event_results["c4"];
    assert!(
        !first.contains("[progress]"),
        "attempt 1 is silent: {first}"
    );
    assert!(
        second.contains("[progress] No observable change")
            && second.contains("identical no-op attempt #2"),
        "attempt 2 carries the accurate fact: {second}"
    );
    assert!(
        !third.contains("[progress]"),
        "attempt 3 is silent: {third}"
    );
    assert!(
        fourth.contains("[progress] No observable change")
            && fourth.contains("identical no-op attempt #4"),
        "attempt 4 carries the accurate fact: {fourth}"
    );

    // The model-visible inputs, not just the event preview: requests[2] is
    // the request after call 2 (it carries c2's note) and requests[3] is the
    // request after call 3 (c3's silent result); c4's note is emitted on the
    // event stream but the window stops before another request carries it.
    let req_after_c2 = request_tool_results(&requests[2]);
    assert!(
        req_after_c2
            .iter()
            .any(|(id, content)| id == "c2" && content.contains("identical no-op attempt #2")),
        "the fact is in the model-visible tool result after call 2: {req_after_c2:?}"
    );
    let req_after_c3 = request_tool_results(&requests[3]);
    assert!(
        req_after_c3
            .iter()
            .any(|(id, content)| id == "c3" && !content.contains("[progress]")),
        "c3 is silent in the model-visible input: {req_after_c3:?}"
    );

    // The containment preserves the unresolved state: the goal was not
    // completed, nothing was written, and the final fact names the bound.
    assert_ne!(outcome.stop_reason, StopReason::Completed);
}

/// RC1: confirmed no-progress is contained by the bounded recovery window
/// after level-3 guidance, not by the generic 200-step safety ceiling.
#[tokio::test]
async fn rc1_confirmed_no_progress_stops_after_the_recovery_window_not_the_step_ceiling() {
    let fixture = Fixture::new(&[("proof.txt", "PROOF_42\n")]);
    let same = serde_json::json!({
        "path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_42"
    });
    let mut script: Vec<ModelResponse> = (1..=40)
        .map(|index| assistant_tool_call(&format!("c{index}"), "edit", same.clone()))
        .collect();
    script.push(assistant_text("must not be requested"));
    let runtime = Arc::new(MockRuntime::new(script));
    // The production safety ceiling stays 200: this failure used to consume
    // it. Containment must end the drive long before step 200.
    let executor = executor(runtime.clone(), fixture.context(), 200);
    let (outcome, events) = run_executor(&executor, "make proof.txt carry PROOF_42").await;
    let outcome = outcome.expect("containment is a normal stop");

    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        12,
        "8 identical calls (guidance at #8) + 4 recovery steps, then stop"
    );
    assert_eq!(outcome.model_steps, 12);
    assert_eq!(
        outcome.stop_reason,
        StopReason::Incomplete,
        "an unresolved no-progress loop is not a success: {outcome:?}"
    );
    let detail = format!(
        "{} {}",
        outcome.stop_detail.as_deref().unwrap_or(""),
        outcome.final_text
    );
    assert!(
        detail.contains("no-progress") || detail.contains("no progress"),
        "the stop names the mechanical verdict: {detail}"
    );
    assert!(
        detail.contains("4 consecutive model steps"),
        "the detail names the bounded recovery window: {detail}"
    );
    assert!(
        !detail.contains("model-step") && !detail.contains("model_step"),
        "the generic step ceiling did not decide this stop: {detail}"
    );
    assert!(
        !outcome.final_text.contains("must not be requested"),
        "the scripted final answer was never reached: {}",
        outcome.final_text
    );
    assert!(
        outcome.modified_files.is_empty(),
        "no fabricated modification: {:?}",
        outcome.modified_files
    );
    let edits = find_events(&events, |event| match event {
        AgentEvent::ToolCall { name, .. } if name == "edit" => Some(()),
        _ => None,
    });
    assert_eq!(
        edits.len(),
        12,
        "every repeat reached the tool; none is refused"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("proof.txt")).unwrap(),
        "PROOF_42\n"
    );

    // Level-1 and level-2 factual notes ride results c2 and c4; the level-3
    // guidance rides c8 and reaches the model in request 9 (requests[8]).
    let after_c2 = request_tool_results(&requests[2]);
    assert!(
        after_c2
            .iter()
            .any(|(id, content)| id == "c2" && content.contains("identical no-op attempt #2")),
        "attempt 2 note: {after_c2:?}"
    );
    let after_c8 = request_tool_results(&requests[8]);
    assert!(
        after_c8.iter().any(|(id, content)| id == "c8"
            && content.contains("[progress]")
            && content.contains("Change the approach")),
        "the level-3 guidance reached the model's input: {after_c8:?}"
    );
    // The model keeps repeating for the four recovery rounds; the guidance
    // stays in transcript, and the stop happens at the end of step 12.
    let last_results = request_tool_results(&requests[11]);
    assert!(
        last_results.last().is_some_and(|(id, _)| id == "c11"),
        "the last admitted request carried the previous recovery result: {last_results:?}"
    );
}

/// RC1: a strategy change after level-3 guidance is real progress and the
/// drive continues to an ordinary answer — the containment never fires on a
/// model that responds to feedback.
#[tokio::test]
async fn rc1_a_strategy_change_after_level3_guidance_continues_to_a_real_result() {
    let fixture = Fixture::new(&[("proof.txt", "PROOF_42\n")]);
    let same = serde_json::json!({
        "path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_42"
    });
    let mut script: Vec<ModelResponse> = (1..=8)
        .map(|index| assistant_tool_call(&format!("c{index}"), "edit", same.clone()))
        .collect();
    script.push(assistant_tool_call(
        "c9",
        "edit",
        serde_json::json!({"path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_43"}),
    ));
    script.push(assistant_text("changed proof.txt to PROOF_43"));
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = executor(runtime.clone(), fixture.context(), 200);
    let (outcome, _events) = run_executor(&executor, "make proof.txt carry PROOF_43").await;
    let outcome = outcome.expect("the drive finished normally");

    assert_eq!(
        outcome.stop_reason,
        StopReason::Answered,
        "progress after the guidance is not contained: {outcome:?}"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        10,
        "8 repeats + fix + answer"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("proof.txt")).unwrap(),
        "PROOF_43\n"
    );
    assert!(
        outcome
            .modified_files
            .iter()
            .any(|path| path.contains("proof.txt")),
        "the real modification is reported: {:?}",
        outcome.modified_files
    );
}

// ---------------------------------------------------------------------------
// P36: normal path adds no notes and no requests.
// ---------------------------------------------------------------------------

/// P36: a clean run with no repeats injects nothing and costs exactly the
/// scripted number of requests.
#[tokio::test]
async fn p36_normal_path_has_no_progress_notes_and_no_extra_requests() {
    let fixture = Fixture::new(&[("a.txt", "alpha\n"), ("b.txt", "beta\n")]);
    let script = vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "a.txt"})),
        assistant_tool_call(
            "w1",
            "write",
            serde_json::json!({"path": "b.txt", "content": "changed\n"}),
        ),
        assistant_tool_call(
            "c1",
            "command",
            serde_json::json!({"command": "sh -c 'echo ok'"}),
        ),
        assistant_text("done"),
    ];
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = executor(runtime.clone(), fixture.context(), 12);
    let (outcome, events) = run_executor(&executor, "inspect and update").await;
    let outcome = outcome.expect("clean run");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 4, "three tool rounds + final answer");
    assert_eq!(
        all_results_in_order(&requests)
            .iter()
            .map(|text| count_progress_notes(text))
            .sum::<usize>(),
        0,
        "the normal path injects no progress note at all"
    );
    assert!(
        events.iter().all(|event| !matches!(
            event,
            AgentEvent::ToolResult { preview, .. } if preview.contains("[progress]")
        )),
        "UI previews carry no note either"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("b.txt")).unwrap(),
        "changed\n"
    );
}

// ---------------------------------------------------------------------------
// P17/P30: waiting for a real async process; identical wait results still run
// and only add factual notes.
// ---------------------------------------------------------------------------

/// P17/P30: a real background process is waited on twice. Both waits execute
/// and return the real result; the second identical wait carries at most a
/// factual `[progress]` note and is never refused or turned into an abort.
#[cfg(unix)]
#[tokio::test]
async fn p17_p30_repeated_wait_results_execute_and_only_add_a_factual_note() {
    let fixture = Fixture::new(&[("a.txt", "alpha\n")]);
    let task_id: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let observe = task_id.clone();
    let wait = serde_json::json!({"task_id": "{task}", "timeout_seconds": 30});
    let runtime = Arc::new(
        MockRuntime::new(vec![
            assistant_tool_call(
                "start",
                "command",
                serde_json::json!({
                    "command": "sleep 0.2; echo READY_42",
                    "background": true,
                    "background_lifetime": "runtime"
                }),
            ),
            assistant_tool_call("wait1", "wait_task", wait.clone()),
            assistant_tool_call("wait2", "wait_task", wait),
            assistant_text("finished"),
        ])
        .with_substitutions(task_id.clone()),
    );
    // FullAccess matches the existing wait tests: the background spawn needs
    // the local sandbox scratch ancestor that Assisted's private scratch cannot
    // create in this fixture's temp workspace.
    let executor = executor(
        runtime.clone(),
        fixture.context_with(PermissionProfile::FullAccess),
        10,
    );
    let mut events = Vec::new();
    let mut observer = |event: AgentEvent| {
        if let AgentEvent::BackgroundTaskStarted { task_id, .. } = &event {
            observe
                .lock()
                .unwrap()
                .insert("{task}".to_string(), task_id.clone());
        }
        if let AgentEvent::ToolResult { id, preview, .. } = &event
            && id == "start"
            && let Some(rest) = preview.split("task_id: ").nth(1)
        {
            let task = rest.lines().next().unwrap_or("").trim().to_string();
            if !task.is_empty() {
                observe.lock().unwrap().insert("{task}".to_string(), task);
            }
        }
        events.push(event);
    };
    let outcome = tokio::time::timeout(
        Duration::from_secs(30),
        executor.run(
            "start and wait for the probe",
            &mut observer,
            &mut NoopSink,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("the wait must not hang")
    .expect("the wait is observable");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        4,
        "start + two waits + answer, no extra round"
    );
    let results = results_by_call(&requests);
    let first = &results["wait1"];
    let second = &results["wait2"];
    assert!(
        first.contains("READY_42") && first.contains("exited"),
        "the wait returned the real process result: {first}"
    );
    assert!(
        !first.contains("[progress]"),
        "first wait is a baseline: {first}"
    );
    assert!(
        !second.contains("action not permitted") && !second.contains("refused"),
        "an identical wait is never refused: {second}"
    );
    assert!(
        second.contains("READY_42") || second.contains("exited") || second.contains("completed"),
        "the second wait still returns the observation: {second}"
    );
    // A repeated observation may carry one factual note; if it does, it is the
    // progress fact and never an instruction to abort the wait.
    for note in progress_notes_in(second) {
        assert!(
            note.contains("No new information") || note.contains("No observable change"),
            "wait note stays factual: {note}"
        );
        assert!(
            !note.contains("Change the approach") && !note.contains("Stop"),
            "a wait never becomes an abort order: {note}"
        );
    }
    let waits = find_events(&events, |event| match event {
        AgentEvent::ToolResult {
            id, is_error, name, ..
        } if name == "wait_task" => Some((id.clone(), *is_error)),
        _ => None,
    });
    assert_eq!(waits.len(), 2, "both waits executed: {waits:?}");
    assert!(waits.iter().all(|(_, is_error)| !is_error), "{waits:?}");
}

// ---------------------------------------------------------------------------
// P18: approval-gated retry after the user approves.
// ---------------------------------------------------------------------------

struct ApproveAfterFirstDenial {
    asks: Arc<Mutex<usize>>,
    decisions: Mutex<VecDeque<ApprovalDecision>>,
}

#[async_trait]
impl Approver for ApproveAfterFirstDenial {
    async fn decide(&self, _request: &ApprovalRequest) -> ApprovalDecision {
        *self.asks.lock().unwrap() += 1;
        self.decisions
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ApprovalDecision::ApproveOnce)
    }
}

/// P18: the first out-of-allowlist write is denied, the model retries, the user
/// approves, and the approved retry executes and is observed like any call —
/// the denial is never observed as a progress fact, and the retry's real
/// no-op repeats carry the ordinary notes.
#[tokio::test]
async fn p18_approved_retry_executes_and_is_observed_like_any_call() {
    let fixture = Fixture::new(&[
        ("docs/out.md", "keep me\n"),
        ("src/lib.rs", "pub fn x() {}\n"),
    ]);
    let write = serde_json::json!({"path": "docs/out.md", "content": "changed\n"});
    let script = vec![
        assistant_tool_call("c1", "write", write.clone()),
        assistant_tool_call("c2", "write", write.clone()),
        assistant_tool_call("c3", "write", write.clone()),
        assistant_tool_call("c4", "write", write),
        assistant_text("done"),
    ];
    let runtime = Arc::new(MockRuntime::new(script));
    let asks = Arc::new(Mutex::new(0usize));
    let executor = executor(runtime.clone(), fixture.context(), 10)
        .with_write_allowlist(Some(vec!["src".to_string()]))
        .with_approver(Arc::new(ApproveAfterFirstDenial {
            asks: asks.clone(),
            decisions: Mutex::new(VecDeque::from([
                ApprovalDecision::Deny,
                ApprovalDecision::ApproveOnce,
                ApprovalDecision::ApproveOnce,
                ApprovalDecision::ApproveOnce,
            ])),
        }));
    let (outcome, events) = run_executor(&executor, "update docs/out.md").await;
    let outcome = outcome.expect("approval flow completes");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        *asks.lock().unwrap(),
        4,
        "every attempt asked; an ApproveOnce is not a standing grant"
    );
    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 5, "four tool calls + final answer");
    let results = results_by_call(&requests);
    let first = &results["c1"];
    let second = &results["c2"];
    let fourth = &results["c4"];
    assert!(
        first.contains("action not permitted") || first.contains("not permitted"),
        "the first attempt was denied before execution: {first}"
    );
    assert!(
        !first.contains("[progress]"),
        "a refused call is not observed by the progress signal: {first}"
    );
    assert!(
        second.starts_with("Replaced docs/out.md") || second.contains("docs/out.md"),
        "the approved retry executed: {second}"
    );
    assert!(
        !second.contains("[progress]"),
        "the first executed call is a new baseline: {second}"
    );
    assert!(
        fourth.contains("[progress] No observable change")
            && fourth.contains("identical no-op attempt #2"),
        "the approved repeats are observed like any other call: {fourth}"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("docs/out.md")).unwrap(),
        "changed\n"
    );
    // The denial result was a real bound, and no refusal invented a progress
    // fact or a fabricated completion.
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolResult {
                id,
                name,
                is_error: true,
                ..
            } if id == "c1" && name == "write"
        )),
        "the denial is reported as an error result, unchanged: {events:?}"
    );
}

// ---------------------------------------------------------------------------
// P19: transient failures with different output are new information.
// ---------------------------------------------------------------------------

/// P19: a transient external failure produces different error text each time,
/// then succeeds. Every retry executes, none is flagged as an identical repeat,
/// and the successful recovery is a new fact, never a refusal.
#[cfg(unix)]
#[tokio::test]
async fn p19_transient_failure_with_different_output_is_new_information() {
    let fixture = Fixture::new(&[("a.txt", "alpha\n")]);
    let external = tempfile::tempdir().unwrap();
    let counter = external.path().join("count");
    std::fs::write(&counter, "0").unwrap();
    let script_path = external.path().join("flaky.sh");
    std::fs::write(
        &script_path,
        format!(
            "n=$(cat '{0}'); n=$((n+1)); echo $n > '{0}'; \
             if [ \"$n\" -lt 3 ]; then echo \"transient network error #$n\" >&2; exit 1; fi; \
             echo \"recovered on attempt $n\"; exit 0\n",
            counter.display()
        ),
    )
    .unwrap();
    let command = serde_json::json!({"command": format!("sh '{}'", script_path.display())});
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "command", command.clone()),
        assistant_tool_call("c2", "command", command.clone()),
        assistant_tool_call("c3", "command", command),
        assistant_text("done"),
    ]));
    // Full access so the probe can keep its counter outside the workspace; the
    // workspace itself stays unchanged, which is what the progress signal sees.
    let executor = executor(
        runtime.clone(),
        fixture.context_with(PermissionProfile::FullAccess),
        10,
    );
    let (outcome, events) = run_executor(&executor, "retry the flaky check").await;
    let outcome = outcome.expect("transient failures are recoverable");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 4, "three attempts + answer");
    let results = results_by_call(&requests);
    let first = &results["c1"];
    let second = &results["c2"];
    let third = &results["c3"];
    assert!(
        first.contains("transient network error #1"),
        "first transient failure was real: {first}"
    );
    assert!(
        second.contains("transient network error #2"),
        "second transient failure carried different text: {second}"
    );
    assert!(
        third.contains("recovered on attempt 3") && !third.contains("transient"),
        "the retry after the external state changed succeeded: {third}"
    );
    for (id, result) in [("c1", first), ("c2", second), ("c3", third)] {
        assert!(
            !result.contains("[progress]"),
            "{id}: different output is a new baseline, not an identical repeat: {result}"
        );
    }
    let errors = find_events(&events, |event| match event {
        AgentEvent::ToolResult {
            id, name, is_error, ..
        } if name == "command" => Some((id.clone(), *is_error)),
        _ => None,
    });
    assert_eq!(
        errors,
        vec![
            ("c1".to_string(), true),
            ("c2".to_string(), true),
            ("c3".to_string(), false)
        ],
        "the exit status of every retry is preserved: {errors:?}"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("a.txt")).unwrap(),
        "alpha\n"
    );
}

// ---------------------------------------------------------------------------
// P24/P28: a new worker attempt gets a fresh progress signal.
// ---------------------------------------------------------------------------

fn spawn_call(id: &str, task: &str) -> ContentPart {
    ContentPart::ToolCall {
        call: ToolCall {
            id: ToolCallId::new(id),
            name: "spawn_agent".to_string(),
            arguments: serde_json::json!({
                "task": task,
                "role": "worker",
                "files": ["a.rs"],
                "run_in_background": false
            }),
        },
    }
}

fn assistant_parts(parts: Vec<ContentPart>) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: parts,
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

/// P24/P28: two sequential worker attempts on the same file each own a fresh
/// drive/signal. The second worker's first identical read is a baseline (no
/// note), and its second read is attempt #2 of its own drive — not #4 or #5
/// continuing the first worker's counter.
#[tokio::test]
async fn p24_p28_each_worker_attempt_gets_a_fresh_progress_signal() {
    let fixture = Fixture::new(&[("a.rs", "pub fn a() {}\n")]);
    let read = serde_json::json!({"path": "a.rs"});
    let script = vec![
        // Parent delegates attempt 1.
        assistant_parts(vec![spawn_call("s1", "read a.rs twice and report")]),
        assistant_tool_call("r1", "read", read.clone()),
        assistant_tool_call("r2", "read", read.clone()),
        assistant_text("worker one done"),
        // Parent delegates attempt 2 (a new worker attempt/session/drive).
        assistant_parts(vec![spawn_call("s2", "read a.rs twice again and report")]),
        assistant_tool_call("q1", "read", read.clone()),
        assistant_tool_call("q2", "read", read),
        assistant_text("worker two done"),
        assistant_text("all done"),
    ];
    let runtime = Arc::new(MockRuntime::new(script));
    let executor =
        executor(runtime.clone(), fixture.context(), 16).with_approver(Arc::new(AutoDeny));
    let (outcome, events) = run_executor(&executor, "run two workers").await;
    let outcome = outcome.expect("both worker attempts settle");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(
        runtime.remaining(),
        0,
        "the script was consumed in the deterministic parent/child order"
    );
    assert_eq!(
        runtime.recorded_requests().len(),
        9,
        "spawn+2 reads+text, spawn+2 reads+text, final answer"
    );
    let started = find_events(&events, |event| match event {
        AgentEvent::SubAgentStarted { id, .. } => Some(id.clone()),
        _ => None,
    });
    assert_eq!(started.len(), 2, "two worker attempts started: {started:?}");
    let finished = find_events(&events, |event| match event {
        AgentEvent::SubAgentFinished { outcome, .. } => Some(*outcome),
        _ => None,
    });
    assert_eq!(
        finished.len(),
        2,
        "two worker attempts settled: {finished:?}"
    );

    let requests = runtime.recorded_requests();
    let results = results_by_call(&requests);
    let r1 = &results["r1"];
    let r2 = &results["r2"];
    let q1 = &results["q1"];
    let q2 = &results["q2"];
    assert!(
        r1.contains("pub fn a() {}") && !r1.contains("[progress]"),
        "worker 1 first read is a baseline: {r1}"
    );
    assert!(
        r2.contains("[progress] No new information") && r2.contains("unchanged attempt #2"),
        "worker 1 second read is attempt #2: {r2}"
    );
    assert!(
        q1.contains("pub fn a() {}") && !q1.contains("[progress]"),
        "worker 2 first read starts a fresh drive (no, stale counter): {q1}"
    );
    assert!(
        q2.contains("[progress] No new information")
            && q2.contains("unchanged attempt #2")
            && !q2.contains("attempt #4")
            && !q2.contains("attempt #5"),
        "worker 2 second read is attempt #2 of its own drive: {q2}"
    );
    // Both children really read the file through the production tool path.
    assert!(r2.matches("pub fn a() {}").count() >= 1);
    assert!(q2.matches("pub fn a() {}").count() >= 1);
}

// ---------------------------------------------------------------------------
// P25: the signal survives an in-drive compaction and stays truthful.
// ---------------------------------------------------------------------------

struct CompactingRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    saw_breadcrumb: Arc<std::sync::atomic::AtomicBool>,
    first_breadcrumb_request: Arc<AtomicUsize>,
    main_requests: Arc<AtomicUsize>,
    /// Every main request's model-visible tool-result text, so the test can
    /// assert the note actually entered the model input after the fold.
    note_requests: Mutex<Vec<String>>,
}

#[async_trait]
impl ModelRuntime for CompactingRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        Ok(assistant_text("earlier rounds read files in the workspace"))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let is_summary = request.tool_choice == ToolChoice::None;
        let breadcrumb = request
            .messages
            .iter()
            .any(|message| message.text_content().contains("compacted"));
        if !is_summary {
            let index = self.main_requests.fetch_add(1, Ordering::SeqCst);
            if breadcrumb {
                self.saw_breadcrumb.store(true, Ordering::SeqCst);
                let _ = self.first_breadcrumb_request.compare_exchange(
                    usize::MAX,
                    index,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }
            let blob = request
                .messages
                .iter()
                .flat_map(|message| message.content.iter())
                .filter_map(|part| match part {
                    ContentPart::ToolResult { result } => Some(result.content.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.note_requests.lock().unwrap().push(blob);
        }
        let response =
            if is_summary {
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
        // Report a context far above the configured budget so compaction
        // triggers, exactly like the real provider reporting a large prompt.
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

/// P25: after the drive folds its transcript, the in-memory progress signal is
/// still the same one: the 4th identical read is attempt #4 naming step 13 (the
/// pre-fold first read), not attempt #2 naming the post-fold read. The note
/// refers to task steps, so it stays truthful across the fold.
#[tokio::test]
async fn p25_progress_facts_survive_an_in_drive_compaction_and_stay_accurate() {
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..16 {
        files.push((
            format!("src/f{i}.rs"),
            format!("pub fn f{i}() {{}}\n{}", "// padding line\n".repeat(60)),
        ));
    }
    files.push(("target.rs".to_string(), "TARGET-LINE\n".to_string()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    let target = serde_json::json!({"path": "target.rs"});
    let mut responses: Vec<ModelResponse> = (0..12)
        .map(|i| {
            assistant_tool_call(
                &format!("f{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    // Step 13: first target read; step 14: identical second read (attempt #2).
    responses.push(assistant_tool_call("t1", "read", target.clone()));
    responses.push(assistant_tool_call("t2", "read", target.clone()));
    // Two more distinct rounds so a fold has happened before the later repeats.
    responses.push(assistant_tool_call(
        "f12",
        "read",
        serde_json::json!({"path": "src/f12.rs"}),
    ));
    responses.push(assistant_tool_call(
        "f13",
        "read",
        serde_json::json!({"path": "src/f13.rs"}),
    ));
    // Attempts 3 (silent) and 4 (noted, naming the pre-fold step 13).
    responses.push(assistant_tool_call("t3", "read", target.clone()));
    responses.push(assistant_tool_call("t4", "read", target));
    responses.push(assistant_text("done reading"));

    let saw_breadcrumb = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let first_breadcrumb = Arc::new(AtomicUsize::new(usize::MAX));
    let main_requests = Arc::new(AtomicUsize::new(0));
    let runtime_impl = Arc::new(CompactingRuntime {
        responses: Mutex::new(VecDeque::from(responses)),
        saw_breadcrumb: saw_breadcrumb.clone(),
        first_breadcrumb_request: first_breadcrumb.clone(),
        main_requests: main_requests.clone(),
        note_requests: Mutex::new(Vec::new()),
    });
    let executor = Executor::new(
        runtime_impl.clone(),
        Arc::new(default_registry()),
        fixture.context(),
        ModelRef::new("mock", "m"),
        24,
    )
    .with_context_budget(1000);
    let mut accountings = Vec::new();
    let mut results: HashMap<String, String> = HashMap::new();
    let outcome = executor
        .run(
            "read the files",
            &mut |event| match event {
                AgentEvent::ContextUsage { accounting } => accountings.push(accounting),
                AgentEvent::ToolResult {
                    id, name, preview, ..
                } if name == "read" => {
                    results.insert(id, preview);
                }
                _ => {}
            },
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("compacting run completes");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        saw_breadcrumb.load(Ordering::SeqCst),
        "a real fold happened: a later request carried the compaction breadcrumb"
    );
    let folded = accountings
        .iter()
        .find_map(|accounting| accounting.last_compaction)
        .expect("a fold is reported in the context accounting");
    assert!(
        folded.reclaimed_tokens() > 0,
        "the fold reclaimed context: {folded:?}"
    );

    // The pre-fold first target read was step 13; the fold must have happened
    // before the final answer request (index 18, after step 18's result).
    let first_breadcrumb = first_breadcrumb.load(Ordering::SeqCst);
    assert!(
        first_breadcrumb != usize::MAX && first_breadcrumb < 18,
        "the fold happened inside the drive before the 4th read: first_breadcrumb_request={first_breadcrumb}"
    );
    assert_eq!(
        main_requests.load(Ordering::SeqCst),
        19,
        "19 main requests: 12 reads + target ×2 + 2 reads + target ×3 + answer"
    );
    // The event previews carry the exact result text the model-visible
    // transcript carries (the drive emits the ToolResult event from `content`
    // after appending the note). The first target read is step 13.
    let t1 = &results["t1"];
    let t2 = &results["t2"];
    let t3 = &results["t3"];
    let t4 = &results["t4"];
    assert!(!t1.contains("[progress]"), "attempt 1 is silent: {t1}");
    assert!(
        t2.contains("[progress] No new information")
            && t2.contains("unchanged attempt #2")
            && t2.contains("step 13"),
        "attempt 2 names step 13: {t2}"
    );
    assert!(!t3.contains("[progress]"), "attempt 3 is silent: {t3}");
    assert!(
        t4.contains("[progress] No new information")
            && t4.contains("unchanged attempt #4")
            && t4.contains("step 13"),
        "after the fold, attempt 4 still names the pre-fold first read at step 13: {t4}"
    );
    assert!(
        !t4.contains("attempt #2"),
        "a signal reset by compaction would have restarted at attempt #2: {t4}"
    );
    // And the note text reached the model: a later request carried it.
    let saw_note = runtime_impl
        .note_requests
        .lock()
        .unwrap()
        .iter()
        .any(|blob| blob.contains("unchanged attempt #4") && blob.contains("step 13"));
    assert!(
        saw_note,
        "the post-fold fourth-attempt note was present in a recorded model request"
    );
}

// ---------------------------------------------------------------------------
// P29/P35: drives never share progress state (sessions, projects, same name).
// ---------------------------------------------------------------------------

/// P35: the same relative file name in two projects is isolated. Each drive
/// sees its own first read as a baseline; the two files even have identical
/// content, so a shared state keyed only by path+args would have flagged one.
#[tokio::test]
async fn p35_same_file_name_in_two_projects_is_isolated() {
    let project_a = Fixture::new(&[("src/lib.rs", "shared content\n")]);
    let project_b = Fixture::new(&[("src/lib.rs", "shared content\n")]);
    let read = serde_json::json!({"path": "src/lib.rs"});
    let script_a = vec![
        assistant_tool_call("a1", "read", read.clone()),
        assistant_tool_call("a2", "read", read.clone()),
        assistant_tool_call("a3", "read", read.clone()),
        assistant_text("a done"),
    ];
    let script_b = vec![
        assistant_tool_call("b1", "read", read.clone()),
        assistant_tool_call("b2", "read", read),
        assistant_text("b done"),
    ];
    let runtime_a = Arc::new(MockRuntime::new(script_a));
    let runtime_b = Arc::new(MockRuntime::new(script_b));
    let exec_a = executor(runtime_a.clone(), project_a.context(), 8);
    let exec_b = executor(runtime_b.clone(), project_b.context(), 8);
    let ((outcome_a, _), (outcome_b, _)) = tokio::join!(
        run_executor(&exec_a, "read project A"),
        run_executor(&exec_b, "read project B")
    );
    assert_eq!(outcome_a.unwrap().stop_reason, StopReason::Answered);
    assert_eq!(outcome_b.unwrap().stop_reason, StopReason::Answered);
    let results_a = results_by_call(&runtime_a.recorded_requests());
    let results_b = results_by_call(&runtime_b.recorded_requests());
    assert!(
        !results_a["a1"].contains("[progress]"),
        "{}",
        results_a["a1"]
    );
    assert!(
        results_a["a2"].contains("unchanged attempt #2"),
        "{}",
        results_a["a2"]
    );
    assert!(
        !results_a["a3"].contains("[progress]"),
        "attempt 3 is silent: {}",
        results_a["a3"]
    );
    assert!(
        !results_b["b1"].contains("[progress]"),
        "project B's first read is its own baseline, not project A's 4th call: {}",
        results_b["b1"]
    );
    assert!(
        results_b["b2"].contains("No new information")
            && results_b["b2"].contains("unchanged attempt #2"),
        "project B's second read is attempt #2 of its own drive: {}",
        results_b["b2"]
    );
}

/// P29: two sessions served by one runtime do not share progress state; the
/// second session's first read is a baseline and its second is attempt #2.
#[tokio::test]
async fn p29_two_sessions_on_one_runtime_keep_progress_state_per_drive() {
    let h = engine_harness(
        vec![
            // Session 1: read twice, answer.
            assistant_tool_call("s1r1", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_tool_call("s1r2", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_text("session one done"),
            // Session 2: the same file, same args, answer.
            assistant_tool_call("s2r1", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_tool_call("s2r2", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_text("session two done"),
        ],
        &[("src/lib.rs", "shared content\n")],
    )
    .await;
    let spec = spec(&h, "read the file");
    let session_one = h.engine.create_task(&spec).await.unwrap();
    let session_two = h.engine.create_task(&spec).await.unwrap();
    let mut first_events = Vec::new();
    h.engine
        .chat(
            &session_one,
            &spec,
            vec![ContentPart::Text {
                text: "read src/lib.rs twice".into(),
            }],
            &mut |event| first_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("session one chat");
    let mut second_events = Vec::new();
    h.engine
        .chat(
            &session_two,
            &spec,
            vec![ContentPart::Text {
                text: "read src/lib.rs twice".into(),
            }],
            &mut |event| second_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("session two chat");
    assert!(
        first_events
            .iter()
            .any(|event| matches!(event, EngineEvent::ToolCallFinished { .. })),
        "session one ran its tools"
    );
    assert!(
        second_events
            .iter()
            .any(|event| matches!(event, EngineEvent::ToolCallFinished { .. })),
        "session two ran its tools"
    );
    let requests = h.runtime.recorded_requests();
    let results = results_by_call(&requests);
    assert!(
        !results["s1r1"].contains("[progress]"),
        "session 1 first read is a baseline: {}",
        results["s1r1"]
    );
    assert!(
        results["s1r2"].contains("unchanged attempt #2"),
        "session 1 second read is attempt #2: {}",
        results["s1r2"]
    );
    assert!(
        !results["s2r1"].contains("[progress]"),
        "session 2's first read is a baseline, not session 1's 3rd call: {}",
        results["s2r1"]
    );
    assert!(
        results["s2r2"].contains("No new information")
            && results["s2r2"].contains("unchanged attempt #2"),
        "session 2's second read is attempt #2 of its own drive: {}",
        results["s2r2"]
    );
}

// ---------------------------------------------------------------------------
// P31: user cancel — no fabricated completion, no progress fact on the
// cancelled call, no state leaking into the next drive.
// ---------------------------------------------------------------------------

/// P31: the user cancels after the first read returns. The completed call's
/// result is a normal baseline (no progress note); the next identical call is
/// paired as "cancelled by the user before this call ran" and is never
/// observed, so it cannot invent a repeat fact. The turn ends `Err(Cancelled)`
/// (never a fabricated completion), the scripted final answer is never
/// delivered, and a fresh drive on the same workspace starts from its own
/// baseline — no progress state leaks across the cancel boundary.
#[tokio::test]
async fn p31_user_cancel_stops_before_the_repeated_call_and_never_fabricates_completion() {
    let fixture = Fixture::new(&[("a.txt", "alpha\n")]);
    let read = serde_json::json!({"path": "a.txt"});
    let write = serde_json::json!({"path": "a.txt", "content": "beta\n"});
    // One round: a serial write (completes) then a read; the user cancels as
    // the write result arrives, so the read is paired cancelled before it runs.
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_batch(&[("w1", "write", write), ("c2", "read", read.clone())]),
        assistant_text("must not be delivered"),
    ]));
    let cancel_executor = executor(runtime.clone(), fixture.context(), 10);
    let token = CancellationToken::new();
    let cancel = token.clone();
    let mut events = Vec::new();
    let mut observer = |event: AgentEvent| {
        if let AgentEvent::ToolResult { id, .. } = &event
            && id == "w1"
        {
            // The user cancels as the completed call's result arrives.
            cancel.cancel();
        }
        events.push(event);
    };
    let error = cancel_executor
        .run("write then read a.txt", &mut observer, &mut NoopSink, token)
        .await
        .expect_err("a cancelled turn is an error, never a completion");
    assert!(
        matches!(error, AgentError::Cancelled),
        "existing cancel semantics: the turn ends Cancelled: {error:?}"
    );

    // The completed call's side effect is kept and its result is a normal
    // baseline (no progress note). The cancelled call is paired once with the
    // existing cancellation result and is never observed as a progress fact.
    let w1_results = find_events(&events, |event| match event {
        AgentEvent::ToolResult {
            id,
            name,
            preview,
            is_error,
            ..
        } if id == "w1" && name == "write" => Some((*is_error, preview.clone())),
        _ => None,
    });
    assert_eq!(w1_results.len(), 1, "w1 is paired once: {w1_results:?}");
    let (w1_error, w1_preview) = &w1_results[0];
    assert!(!*w1_error, "w1 completed before the cancel: {w1_preview}");
    assert!(
        !w1_preview.contains("[progress]"),
        "the first executed call is a baseline, with no fabricated note: {w1_preview}"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("a.txt")).unwrap(),
        "beta\n",
        "the completed call's side effect is kept (existing cancel semantics)"
    );

    let c2_results = find_events(&events, |event| match event {
        AgentEvent::ToolResult {
            id,
            name,
            preview,
            is_error,
            ..
        } if id == "c2" && name == "read" => Some((*is_error, preview.clone())),
        _ => None,
    });
    assert_eq!(c2_results.len(), 1, "c2 is paired once: {c2_results:?}");
    let (c2_error, c2_preview) = &c2_results[0];
    assert!(
        *c2_error,
        "the cancelled call is reported as not run: {c2_preview}"
    );
    assert!(
        c2_preview.contains("cancelled by the user before this call ran"),
        "c2 carries the existing cancellation result: {c2_preview}"
    );
    assert!(
        !c2_preview.contains("alpha")
            && !c2_preview.contains("beta")
            && !c2_preview.contains("[progress]"),
        "c2 never executed and is not observed as a progress fact: {c2_preview}"
    );

    // No fabricated completion: only the first model round was requested, the
    // scripted final answer was never consumed, and no assistant completion
    // claim entered the transcript.
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        1,
        "no further model round follows the cancel: {requests:?}"
    );
    assert_eq!(
        runtime.remaining(),
        1,
        "the scripted final answer was never consumed"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.messages.iter().any(|message| {
                message.role == Role::Assistant
                    && message.text_content().contains("must not be delivered")
            })),
        "no completion claim entered the transcript"
    );

    // No progress state leaked past the cancel boundary: a fresh drive on the
    // same workspace starts with its own baseline and attempt #2.
    let runtime2 = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("d1", "read", read.clone()),
        assistant_tool_call("d2", "read", read),
        assistant_text("done"),
    ]));
    let executor2 = executor(runtime2.clone(), fixture.context(), 10);
    let (outcome2, _) = run_executor(&executor2, "read a.txt twice again").await;
    let outcome2 = outcome2.expect("a fresh drive after the cancel runs normally");
    assert_eq!(outcome2.stop_reason, StopReason::Answered);
    let results2 = results_by_call(&runtime2.recorded_requests());
    assert!(
        results2["d1"].contains("beta") && !results2["d1"].contains("[progress]"),
        "post-cancel first read is a fresh baseline: {}",
        results2["d1"]
    );
    assert!(
        results2["d2"].contains("No new information")
            && results2["d2"].contains("unchanged attempt #2"),
        "post-cancel second read is attempt #2 of its own drive: {}",
        results2["d2"]
    );
}

// ---------------------------------------------------------------------------
// P32: pause — the user's boundary parks an unresolved goal, progress facts
// do not fabricate completion, and the released continuation starts fresh.
// ---------------------------------------------------------------------------

const PAUSE_MESSAGE: &str = "Create stage-1.txt with one line: stage 1. Read it back twice to \
    confirm. Then stop after stage 1 and wait for my confirmation before creating stage-2.txt.";
const PAUSE_QUOTE: &str = "stop after stage 1 and wait for my confirmation";

fn plan_with(stage_1: &str, stage_2: &str) -> serde_json::Value {
    serde_json::json!({
        "plan": [
            {"id": "stage-1", "step": "create stage-1.txt", "status": stage_1},
            {"id": "stage-2", "step": "create stage-2.txt", "status": stage_2}
        ]
    })
}

/// P32: the model declares the user's after-step pause boundary in its own
/// plan, does real work and two identical reads (attempt #2 carries the
/// progress fact), then the plan reaches the boundary. The turn parks the goal
/// paused: `Answered` with the user-pause detail, the goal stays Running with
/// `user_paused_at`, stage 2 stays withheld and no completion is claimed. The
/// release turn (`declare_intent continue_task`) is a new drive: its first
/// identical read is a baseline and the second is attempt #2, so progress
/// state did not leak across the pause boundary.
#[tokio::test]
async fn p32_user_pause_holds_unfinished_goal_and_progress_does_not_leak_after_release() {
    let h = engine_harness(
        vec![
            assistant_tool_call("plan1", "update_plan", plan_with("in_progress", "pending")),
            assistant_tool_call(
                "intent1",
                "declare_intent",
                serde_json::json!({
                    "source_quote": PAUSE_QUOTE,
                    "operations": [{
                        "kind": "set_pause_boundary",
                        "boundary": {
                            "kind": "after_step",
                            "step": {"step_id": "stage-1"}
                        }
                    }]
                }),
            ),
            assistant_tool_call(
                "w1",
                "write",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            assistant_tool_call("p1", "read", serde_json::json!({"path": "stage-1.txt"})),
            assistant_tool_call("p2", "read", serde_json::json!({"path": "stage-1.txt"})),
            assistant_tool_call("plan2", "update_plan", plan_with("completed", "pending")),
            assistant_text("stage 1 delivered; waiting for your confirmation"),
        ],
        &[],
    )
    .await;
    let spec = goal_spec_for(&h, PAUSE_MESSAGE, ContinuationPolicy::bounded(12));
    let session = h.engine.create_task(&spec).await.unwrap();
    let mut first_events = Vec::new();
    let first = h
        .engine
        .run(
            &session,
            &spec,
            &mut |event| first_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("a pause is a normal report");

    // Existing pause semantics: the turn is delivered as an answer (TaskReport
    // outcome Completed = answer delivered, not goal completed); the pause fact
    // is the stop detail and the durable goal state checked below.
    assert_eq!(
        first.stop_reason,
        StopReason::Answered,
        "the user's own pause ends the turn as an answer: {first:?}"
    );
    assert!(
        first
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the stop detail names the user pause: {:?}",
        first.stop_detail
    );
    let goals = GoalStore::unfinished(&h.db).await.unwrap();
    assert_eq!(goals.len(), 1, "the paused goal is still owed: {goals:?}");
    assert!(
        goals[0].user_paused_at.is_some(),
        "the pause is durable on the goal: {:?}",
        goals[0]
    );
    assert!(
        !h.dir.path().join("stage-2.txt").exists(),
        "the withheld stage stayed withheld"
    );
    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("stage-1.txt")).unwrap(),
        "stage 1\n"
    );

    // The progress fact on the second read is real and model-visible, and it
    // did not fabricate completion: no update_goal result claims completion.
    let results = results_by_call(&h.runtime.recorded_requests());
    assert!(!results["p1"].contains("[progress]"), "{}", results["p1"]);
    assert!(
        results["p2"].contains("[progress] No new information")
            && results["p2"].contains("unchanged attempt #2"),
        "the repeated read carries the fact: {}",
        results["p2"]
    );
    assert!(
        find_engine_events(&first_events, |event| match event {
            EngineEvent::ToolCallFinished {
                name,
                is_error: false,
                preview,
                ..
            } if name == "update_goal" && preview.contains("Goal completed") => Some(()),
            _ => None,
        })
        .is_empty(),
        "no completion claim was emitted on the paused turn"
    );
    assert_eq!(
        h.runtime.main_requests().len(),
        7,
        "the pause boundary ends the window with no extra model request"
    );

    // Turn 2: the user releases the pause. The model states that through
    // `declare_intent continue_task`, then does the withheld work and settles
    // the goal only after the real deliverable exists.
    h.runtime.push(vec![
        assistant_tool_call(
            "intent2",
            "declare_intent",
            serde_json::json!({
                "source_quote": "continue with stage 2",
                "operations": [{"kind": "continue_task"}]
            }),
        ),
        assistant_tool_call("q1", "read", serde_json::json!({"path": "stage-1.txt"})),
        assistant_tool_call("q2", "read", serde_json::json!({"path": "stage-1.txt"})),
        assistant_tool_call(
            "w2",
            "write",
            serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
        ),
        assistant_tool_call("plan3", "update_plan", plan_with("completed", "completed")),
        assistant_tool_call(
            "goal",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "both stages delivered",
                "verification": {
                    "status": "not_applicable",
                    "detail": "fixture: file deliverables"
                }
            }),
        ),
        assistant_text("both stages delivered"),
    ]);
    let mut resumed_events = Vec::new();
    let resumed = h
        .engine
        .resume_with_instruction(
            &session,
            &spec,
            Message::user_input("Confirm, continue with stage 2"),
            &mut |event| resumed_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("releasing the pause is a normal resumed turn");
    assert_eq!(
        resumed.outcome,
        leveler_engine::TaskOutcome::Completed,
        "the released goal completes truthfully: {resumed:?}"
    );
    assert!(
        GoalStore::unfinished(&h.db).await.unwrap().is_empty(),
        "the goal settled after the real deliverable existed"
    );
    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("stage-2.txt")).unwrap(),
        "stage 2\n"
    );
    assert!(
        resumed_events.iter().any(|event| matches!(
            event,
            EngineEvent::ToolCallFinished {
                name,
                is_error: false,
                ..
            } if name == "write"
        )),
        "the withheld stage was actually written in the resumed window"
    );

    // The release turn is a new drive: progress numbering starts over and the
    // paused turn's #2 is not continued.
    let results2 = results_by_call(&h.runtime.recorded_requests());
    assert!(
        !results2["q1"].contains("[progress]"),
        "the first read after pause release is a fresh baseline: {}",
        results2["q1"]
    );
    assert!(
        results2["q2"].contains("No new information")
            && results2["q2"].contains("unchanged attempt #2")
            && !results2["q2"].contains("attempt #3")
            && !results2["q2"].contains("attempt #4"),
        "the second read after release is attempt #2 of its own drive: {}",
        results2["q2"]
    );
}

// ---------------------------------------------------------------------------
// P33: permission narrowing — every call refused, existing all-refused bound.
// ---------------------------------------------------------------------------

/// P33: a narrowed write allowlist refuses every attempted write. Refused
/// calls are never observed by the progress signal (no `[progress]` notes);
/// the pre-existing all-refused no-progress bound stops the turn after its
/// two recovery rounds, and the workspace is untouched.
#[tokio::test]
async fn p33_permission_narrowing_refusals_use_the_all_refused_bound_not_progress_notes() {
    let fixture = Fixture::new(&[
        ("docs/out.md", "keep me\n"),
        ("src/lib.rs", "pub fn x() {}\n"),
    ]);
    let blocked = serde_json::json!({"path": "docs/out.md", "content": "changed\n"});
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("c1", "write", blocked.clone()),
        assistant_tool_call("c2", "write", blocked.clone()),
        assistant_tool_call("c3", "write", blocked.clone()),
        assistant_text("must not be requested"),
    ]));
    let executor = executor(runtime.clone(), fixture.context(), 12)
        .with_write_allowlist(Some(vec!["src".to_string()]))
        .with_approver(Arc::new(AutoDeny));
    let (outcome, events) = run_executor(&executor, "rewrite the docs").await;
    let outcome = outcome.expect("an all-refused bound is a normal stop");
    assert_eq!(
        outcome.stop_reason,
        StopReason::Incomplete,
        "the all-refused no-progress bound fired: {outcome:?}"
    );
    assert!(
        outcome
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("no-progress")),
        "the stop names the no-progress bound: {:?}",
        outcome.stop_detail
    );
    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        2,
        "two refused rounds reach the default no-progress bound (2); the third scripted call never ran"
    );
    assert_eq!(
        runtime.remaining(),
        2,
        "the third refused call and the final answer were never requested"
    );
    let mut event_results: HashMap<String, String> = HashMap::new();
    for event in &events {
        if let AgentEvent::ToolResult {
            id, name, preview, ..
        } = event
            && name == "write"
        {
            event_results.insert(id.clone(), preview.clone());
        }
    }
    let results = results_by_call(&requests);
    for id in ["c1", "c2"] {
        assert!(
            event_results[id].contains("action not permitted")
                || event_results[id].contains("not permitted"),
            "{id}: the write is refused before execution: {}",
            event_results[id]
        );
        assert!(
            !event_results[id].contains("[progress]"),
            "{id}: a refused call is not observed by the progress signal: {}",
            event_results[id]
        );
    }
    assert!(
        results["c1"].contains("not permitted"),
        "the first refusal is model-visible input: {}",
        results["c1"]
    );
    assert!(
        !all_results_in_order(&requests)
            .iter()
            .any(|text| text.contains("[progress]")),
        "no progress note appears on any refusal"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("docs/out.md")).unwrap(),
        "keep me\n"
    );
    assert!(
        events.iter().all(|event| !matches!(
            event,
            AgentEvent::ToolResult { preview, .. } if preview.contains("[progress]")
        )),
        "no UI preview invents a progress note"
    );
}

// ---------------------------------------------------------------------------
// P34: projectless session — no workspace, signal still works.
// ---------------------------------------------------------------------------

struct WorkspaceFreeProbe;

#[async_trait]
impl Tool for WorkspaceFreeProbe {
    fn name(&self) -> &'static str {
        "workspace_free_probe"
    }
    fn description(&self) -> &'static str {
        "test-only probe that needs no workspace"
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {"value": {"type": "string"}},
            "additionalProperties": false
        })
    }
    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }
    fn requires_workspace(&self) -> bool {
        false
    }
    async fn execute(
        &self,
        input: serde_json::Value,
        _context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::ok(format!(
            "probe:{}",
            input.get("value").and_then(|v| v.as_str()).unwrap_or("")
        )))
    }
}

fn projectless_registry() -> ToolRegistry {
    let mut registry = default_registry();
    registry.register(Arc::new(WorkspaceFreeProbe));
    registry
}

/// P34: with no workspace attached, the signal still works on the
/// workspace-free tool surface: the identical second probe is attempt #2, no
/// digest panic, and a workspace-requiring `read` is structurally refused and
/// never observed as a progress fact.
#[tokio::test]
async fn p34_projectless_drive_keeps_progress_facts_without_a_workspace() {
    let fixture = Fixture::new(&[]);
    let runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call(
            "p1",
            "workspace_free_probe",
            serde_json::json!({"value": "x"}),
        ),
        assistant_tool_call(
            "p2",
            "workspace_free_probe",
            serde_json::json!({"value": "x"}),
        ),
        assistant_text("probe done"),
    ]));
    let executor = Executor::new(
        runtime.clone(),
        Arc::new(projectless_registry()),
        fixture.projectless_context(),
        ModelRef::new("mock", "m"),
        8,
    );
    let (outcome, _) = run_executor(&executor, "probe without a project").await;
    let outcome = outcome.expect("workspace-free tools run");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.recorded_requests();
    assert_eq!(requests.len(), 3, "two probes + answer");
    let results = results_by_call(&requests);
    assert!(
        results["p1"].contains("probe:x") && !results["p1"].contains("[progress]"),
        "first probe is a baseline: {}",
        results["p1"]
    );
    assert!(
        results["p2"].contains("probe:x")
            && results["p2"].contains("[progress] No new information")
            && results["p2"].contains("unchanged attempt #2"),
        "the signal works with no workspace and no digests: {}",
        results["p2"]
    );

    // A file tool in the same projectless context is refused before execution
    // by the existing admission rule and is not observed as a progress fact.
    let runtime2 = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("f1", "read", serde_json::json!({"path": "a.txt"})),
        assistant_tool_call("f2", "read", serde_json::json!({"path": "a.txt"})),
        assistant_text("must not be requested"),
    ]));
    let executor2 = Executor::new(
        runtime2.clone(),
        Arc::new(default_registry()),
        fixture.projectless_context(),
        ModelRef::new("mock", "m"),
        8,
    );
    let (outcome2, events2) = run_executor(&executor2, "read without a project").await;
    let outcome2 = outcome2.expect("all-refused bound is a normal stop");
    assert_eq!(outcome2.stop_reason, StopReason::Incomplete, "{outcome2:?}");
    let requests2 = runtime2.recorded_requests();
    let results2 = results_by_call(&requests2);
    let mut event_results2: HashMap<String, String> = HashMap::new();
    for event in &events2 {
        if let AgentEvent::ToolResult {
            id, name, preview, ..
        } = event
            && name == "read"
        {
            event_results2.insert(id.clone(), preview.clone());
        }
    }
    for id in ["f1", "f2"] {
        assert!(
            event_results2[id].contains("primary workspace")
                || event_results2[id].contains("not permitted"),
            "{id}: the file tool is structurally refused projectless: {}",
            event_results2[id]
        );
        assert!(
            !event_results2[id].contains("[progress]"),
            "{id}: a refused projectless call is not observed: {}",
            event_results2[id]
        );
    }
    assert!(
        results2["f1"].contains("primary workspace") || results2["f1"].contains("not permitted"),
        "the first projectless refusal is model-visible input: {}",
        results2["f1"]
    );
    assert!(
        runtime2
            .recorded_requests()
            .iter()
            .all(|request| !request
                .messages
                .iter()
                .flat_map(|message| message.content.iter())
                .any(|part| matches!(part, ContentPart::ToolResult { result } if result.content.contains("[progress]")))),
        "no progress note on projectless file refusals"
    );
}

// ---------------------------------------------------------------------------
// P14: a new user message starts a fresh drive; requested repeat executes.
// ---------------------------------------------------------------------------

/// P14: the user explicitly asks for the same read again in a new turn. The
/// second turn is a new drive: its first read is a baseline (no stale note),
/// its second read is attempt #2, and every call executes (never refused).
#[tokio::test]
async fn p14_new_user_message_starts_a_fresh_drive_and_requested_repeat_executes() {
    let h = engine_harness(
        vec![
            assistant_tool_call("t1r1", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_tool_call("t1r2", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_text("first turn done"),
            assistant_tool_call("t2r1", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_tool_call("t2r2", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_text("second turn done"),
        ],
        &[("src/lib.rs", "pub fn old() {}\n")],
    )
    .await;
    let spec = spec(&h, "read src/lib.rs");
    let session = h.engine.create_task(&spec).await.unwrap();
    let mut first_events = Vec::new();
    h.engine
        .chat(
            &session,
            &spec,
            vec![ContentPart::Text {
                text: "read src/lib.rs twice, then I will ask again".into(),
            }],
            &mut |event| first_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("first chat");
    let mut second_events = Vec::new();
    h.engine
        .chat(
            &session,
            &spec,
            vec![ContentPart::Text {
                text: "read src/lib.rs twice again".into(),
            }],
            &mut |event| second_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("second chat");

    let first_reads = find_engine_events(&first_events, |event| match event {
        EngineEvent::ToolCallFinished {
            call_id,
            name,
            is_error,
            ..
        } if name == "read" => Some((call_id.clone(), *is_error)),
        _ => None,
    });
    let second_reads = find_engine_events(&second_events, |event| match event {
        EngineEvent::ToolCallFinished {
            call_id,
            name,
            is_error,
            ..
        } if name == "read" => Some((call_id.clone(), *is_error)),
        _ => None,
    });
    assert_eq!(
        first_reads,
        vec![("t1r1".to_string(), false), ("t1r2".to_string(), false)],
        "first turn reads executed"
    );
    assert_eq!(
        second_reads,
        vec![("t2r1".to_string(), false), ("t2r2".to_string(), false)],
        "the user-requested repeat executes in the new turn"
    );

    let results = results_by_call(&h.runtime.recorded_requests());
    assert!(
        !results["t1r1"].contains("[progress]") && results["t1r2"].contains("unchanged attempt #2"),
        "first turn: baseline then attempt #2: {} / {}",
        results["t1r1"],
        results["t1r2"]
    );
    assert!(
        !results["t2r1"].contains("[progress]"),
        "the new user turn is a fresh drive; its first read is a baseline: {}",
        results["t2r1"]
    );
    assert!(
        results["t2r2"].contains("No new information")
            && results["t2r2"].contains("unchanged attempt #2")
            && !results["t2r2"].contains("attempt #3")
            && !results["t2r2"].contains("attempt #4"),
        "attempt numbering restarts with the turn: {}",
        results["t2r2"]
    );
    assert!(
        h.runtime
            .main_requests()
            .iter()
            .filter(|request| request.messages.iter().any(|message| {
                message.role == Role::User
                    && message
                        .text_content()
                        .contains("read src/lib.rs twice again")
            }))
            .count()
            >= 1,
        "the user's second message reached the model"
    );
}

// ---------------------------------------------------------------------------
// P26/P27: session resume and host restart start a fresh drive.
// ---------------------------------------------------------------------------

fn goal_spec_for(h: &EngineHarness, goal: &str, continuation: ContinuationPolicy) -> TaskSpec {
    let mut spec = spec(h, goal);
    spec.runtime.continuation = continuation;
    spec
}

/// P26: an explicit resume runs a fresh drive. The first identical call in the
/// resumed drive is a baseline (no stale note), and the second is attempt #2
/// naming the resumed drive's own first step.
#[tokio::test]
async fn p26_session_resume_starts_a_fresh_progress_signal() {
    let h = engine_harness(
        vec![
            assistant_tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_tool_call("r2", "read", serde_json::json!({"path": "src/lib.rs"})),
            assistant_tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "summary": "first window done; waiting for the user to resume"
                }),
            ),
        ],
        &[("src/lib.rs", "pub fn old() {}\n")],
    )
    .await;
    let spec = goal_spec_for(
        &h,
        "inspect src/lib.rs and report",
        ContinuationPolicy::bounded(8),
    );
    let session = h.engine.create_task(&spec).await.unwrap();
    let first = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect("first window");
    assert_ne!(
        first.outcome,
        leveler_engine::TaskOutcome::Completed,
        "the first window is resumable: {first:?}"
    );

    // Resume with a fresh scripted continuation: the same read twice, then the
    // goal blocks again so the test does not depend on completion gates.
    h.runtime.push(vec![
        assistant_tool_call("q1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call("q2", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "summary": "resumed window done; waiting again"
            }),
        ),
    ]);
    let resumed = h
        .engine
        .resume(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect("explicit resume");
    assert_ne!(
        resumed.outcome,
        leveler_engine::TaskOutcome::Completed,
        "{resumed:?}"
    );

    let requests = h.runtime.recorded_requests();
    let results = results_by_call(&requests);
    assert!(
        results["r2"].contains("unchanged attempt #2"),
        "first drive reach attempt #2: {}",
        results["r2"]
    );
    assert!(
        results.contains_key("q1") && results.contains_key("q2"),
        "resumed drive executed its reads: {:?}",
        results.keys().collect::<Vec<_>>()
    );
    assert!(
        !results["q1"].contains("[progress]"),
        "resumed drive's first call is a baseline: {}",
        results["q1"]
    );
    assert!(
        results["q2"].contains("No new information")
            && results["q2"].contains("unchanged attempt #2")
            && !results["q2"].contains("attempt #4"),
        "resumed drive counts from its own first call: {}",
        results["q2"]
    );
    // The resumed request carries the persisted transcript (prior history is
    // preserved) while the progress state is new.
    assert!(
        requests
            .iter()
            .any(|request| request.messages.iter().any(|message| {
                message.role == Role::User && message.text_content().contains("resume")
                    || message.text_content().contains("continue")
                    || message.text_content().contains("inspect src/lib.rs")
            })),
        "the resumed model input still carries the task history"
    );
}

/// P27: a host restart reopens the same durable database and session with a
/// new runtime. The progress state is in-memory only, so the restarted drive
/// starts fresh: first read baseline, second read attempt #2.
#[tokio::test]
async fn p27_host_restart_does_not_carry_progress_state() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let db_path = workspace.path().join("leveler.db");
    let dir = workspace.path().to_path_buf();

    let first_runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call("r2", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "summary": "first process window done"
            }),
        ),
    ]));
    let spec = TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: "inspect src/lib.rs and report".to_string(),
            kind: ExecutionKind::Direct,
            continuation: ContinuationPolicy::bounded(8),
            limits: StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: Some(dir.clone()),
            mode: PermissionProfile::Assisted,
            sandbox: false,
        },
    };
    let session = {
        let db = Database::connect(&db_path).await.unwrap();
        let engine = coding_runtime(&db, first_runtime.clone(), &dir);
        let session = engine.create_task(&spec).await.unwrap();
        let report = engine
            .run(&session, &spec, &mut |_| {}, CancellationToken::new())
            .await
            .expect("first process window");
        assert_ne!(report.outcome, leveler_engine::TaskOutcome::Completed);
        session
    };
    assert!(
        results_by_call(&first_runtime.recorded_requests())["r2"].contains("unchanged attempt #2"),
        "the first process actually reached attempt #2"
    );

    // A new CodingRuntime over a freshly opened database is the host restart:
    // nothing in-memory survives, only the durable transcript and goal.
    let second_runtime = Arc::new(MockRuntime::new(vec![
        assistant_tool_call("q1", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call("q2", "read", serde_json::json!({"path": "src/lib.rs"})),
        assistant_tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "blocked",
                "summary": "restarted process window done"
            }),
        ),
    ]));
    let db = Database::connect(&db_path).await.unwrap();
    let engine = coding_runtime(&db, second_runtime.clone(), &dir);
    let resumed = engine
        .resume(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect("resume after restart");
    assert_ne!(
        resumed.outcome,
        leveler_engine::TaskOutcome::Completed,
        "{resumed:?}"
    );

    let results = results_by_call(&second_runtime.recorded_requests());
    assert!(
        results.contains_key("q1") && results.contains_key("q2"),
        "{:?}",
        results.keys().collect::<Vec<_>>()
    );
    assert!(
        !results["q1"].contains("[progress]"),
        "restarted drive's first read is a baseline: {}",
        results["q1"]
    );
    assert!(
        results["q2"].contains("No new information")
            && results["q2"].contains("unchanged attempt #2")
            && !results["q2"].contains("attempt #4"),
        "restarted drive has a fresh signal: {}",
        results["q2"]
    );
}

// ---------------------------------------------------------------------------
// Engine-level harness for turn/session/resume/goal tests
// ---------------------------------------------------------------------------

struct EngineHarness {
    engine: CodingRuntime,
    db: Database,
    dir: tempfile::TempDir,
    runtime: Arc<MockRuntime>,
}

fn coding_runtime(db: &Database, runtime: Arc<MockRuntime>, repo: &Path) -> CodingRuntime {
    let workspace = Workspace::new(repo).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    CodingRuntime {
        engine: TaskEngine {
            stores: leveler_storage::EngineStores::from_database(db),
            runtime_id: leveler_core::RuntimeId::new("rt-test"),
            boot: leveler_engine::EngineBoot {
                id: leveler_core::BootId::generate(),
                liveness: Arc::new(leveler_test_support::TestBoots::new()),
            },
        },
        factory: ExecutorFactory {
            session_brief: None,
            session_reminder: None,
            context_usage_anchor: None,
            soft_fold_retry_at: None,
            browser_scope_cleanup: None,
            tool_discovery: None,
            resource_grants: Arc::new(leveler_storage::MemoryResourceGrantStore::default()),
            runtime,
            registry: Arc::new(default_registry()),
            tool_context,
            model: ModelRef::new("mock", "m"),
            model_switch: None,
            commit_co_author: false,
            overrides: None,
            background_tasks: Arc::new(leveler_execution::BackgroundTaskRegistry::new()),
            permission_rules: leveler_execution::PermissionRuleSet::default(),
            permission_rules_path: None,
            hook_runner: leveler_execution::HookRunner::empty(PathBuf::from(".")),
            steering: None,
            allow_delegation: true,
            allow_host_input: true,
            capabilities: None,
            independent_review: leveler_agent::coding::IndependentReviewPolicy::Off,
        },
        approver: Arc::new(AutoApprove),
        clarifier: Arc::new(AutoClarify),
        task_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        turn_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    }
}

async fn engine_harness(responses: Vec<ModelResponse>, files: &[(&str, &str)]) -> EngineHarness {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    for (name, content) in files {
        if let Some(parent) = Path::new(name).parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir.path().join(parent)).unwrap();
        }
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    let runtime = Arc::new(MockRuntime::new(responses));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = coding_runtime(&db, runtime.clone(), dir.path());
    EngineHarness {
        engine,
        db,
        dir,
        runtime,
    }
}

fn spec(h: &EngineHarness, goal: &str) -> TaskSpec {
    TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: goal.into(),
            kind: ExecutionKind::Direct,
            continuation: ContinuationPolicy::bounded(6),
            limits: StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: Some(h.dir.path().to_path_buf()),
            mode: PermissionProfile::Assisted,
            sandbox: false,
        },
    }
}

// ---------------------------------------------------------------------------
// AEO-RC-F1: information-layer loops (timestamp-only output, persisted
// failure across edits, cross-tool cycle with churning state).
// ---------------------------------------------------------------------------

/// F1: the same command whose only output difference is a timestamp is the
/// same fact. Guidance reaches the model at the 8th occurrence and the drive
/// is contained after four more no-progress steps instead of burning 200.
#[tokio::test]
async fn rc_f1_timestamp_only_output_changes_are_the_same_fact_and_contained() {
    let fixture = Fixture::new(&[("a.txt", "x\n")]);
    let timestamp_command = if cfg!(windows) {
        "powershell -NoProfile -Command \"Get-Date -Format o\""
    } else {
        "python3 -c \"import datetime;print(datetime.datetime.now().isoformat())\""
    };
    let command = serde_json::json!({ "command": timestamp_command });
    let mut script: Vec<ModelResponse> = (1..=40)
        .map(|index| assistant_tool_call(&format!("c{index}"), "command", command.clone()))
        .collect();
    script.push(assistant_text("must not be requested"));
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = executor(runtime.clone(), fixture.context(), 200);
    let (outcome, events) = run_executor(&executor, "print the current time repeatedly").await;
    let outcome = outcome.expect("containment is a normal stop");

    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        12,
        "8 occurrences (guidance at #8) + 4 recovery steps, then stop"
    );
    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    let detail = format!(
        "{} {}",
        outcome.stop_detail.as_deref().unwrap_or(""),
        outcome.final_text
    );
    assert!(detail.contains("no-progress"), "{detail}");
    assert_eq!(
        find_events(&events, |event| match event {
            AgentEvent::ToolCall { name, .. } if name == "command" => Some(()),
            _ => None,
        })
        .len(),
        12,
        "every repeat reached the tool; none is refused"
    );
    let after_c2 = request_tool_results(&requests[2]);
    assert!(
        after_c2.iter().any(|(id, content)| id == "c2"
            && content.contains("[progress] No new information")
            && content.contains("unchanged attempt #2")),
        "the timestamp-only repeat is named at attempt 2: {after_c2:?}"
    );
    let after_c8 = request_tool_results(&requests[8]);
    assert!(
        after_c8.iter().any(|(id, content)| id == "c8"
            && content.contains("[progress]")
            && content.contains("Change the approach")),
        "level-3 guidance reaches the model after the 8th occurrence: {after_c8:?}"
    );
}

/// F1: a failing command that keeps returning the identical output across
/// twelve edits is contained after the persisted-failure recovery window,
/// even though every edit is real workspace progress.
#[tokio::test]
async fn rc_f1_persisted_failure_across_edits_is_contained_and_preserves_work() {
    let fixture = Fixture::new(&[("a.txt", "seed\n")]);
    let command = serde_json::json!({"command": "cargo --no-such-flag-progress-control"});
    let mut script = vec![assistant_tool_call("t0", "command", command.clone())];
    for round in 1..=12u32 {
        script.push(assistant_tool_call(
            &format!("w{round}"),
            "write",
            serde_json::json!({"path": "a.txt", "content": format!("round-{round}\n")}),
        ));
        script.push(assistant_tool_call(
            &format!("t{round}"),
            "command",
            command.clone(),
        ));
    }
    script.push(assistant_text("must not be requested"));
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = executor(runtime.clone(), fixture.context(), 200);
    let (outcome, events) = run_executor(&executor, "fix the failing check").await;
    let outcome = outcome.expect("containment is a normal stop");

    assert_eq!(
        runtime.recorded_requests().len(),
        25,
        "first failure + 12 (write, failing command) rounds; the stop happens after the 12th persisted failure"
    );
    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    let detail = format!(
        "{} {}",
        outcome.stop_detail.as_deref().unwrap_or(""),
        outcome.final_text
    );
    assert!(
        detail.contains("same failing result persisted"),
        "the stop names the persisted failure: {detail}"
    );
    assert!(
        !outcome.final_text.contains("must not be requested"),
        "the scripted final answer was never reached"
    );
    // Completed edits are preserved: the 12th write landed and is reported.
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("a.txt")).unwrap(),
        "round-12\n"
    );
    assert!(
        outcome
            .modified_files
            .iter()
            .any(|path| path.contains("a.txt")),
        "the edits remain reported work: {:?}",
        outcome.modified_files
    );
    // The 8th persisted failure (round 8, step 17) carried the guidance.
    let requests = runtime.recorded_requests();
    let guidance = request_tool_results(&requests[17]);
    assert!(
        guidance.iter().any(|(id, content)| id == "t8"
            && content.contains("[progress] Unchanged failure")
            && content.contains("persisted across changes 8 times")
            && content.contains("Change the approach")),
        "the persisted-failure guidance reached the model's input: {guidance:?}"
    );
    assert_eq!(
        find_events(&events, |event| match event {
            AgentEvent::ToolCall { name, .. } if name == "write" => Some(()),
            _ => None,
        })
        .len(),
        12,
        "no write was refused"
    );
}

/// F1: two different tools alternating with identical results (read a / read
/// b of unchanged files) converge through the no-progress feedback instead of
/// consuming the generic 200-step ceiling, and no call is refused.
#[tokio::test]
async fn rc_f1_alternating_calls_converge_without_the_step_ceiling() {
    let fixture = Fixture::new(&[("a.txt", "same\n"), ("b.txt", "same\n")]);
    let read_a = serde_json::json!({"path": "a.txt"});
    let read_b = serde_json::json!({"path": "b.txt"});
    let mut script = Vec::new();
    for index in 1..=40u32 {
        let (id, args) = if index % 2 == 1 {
            (format!("a{index}"), read_a.clone())
        } else {
            (format!("b{index}"), read_b.clone())
        };
        script.push(assistant_tool_call(&id, "read", args));
    }
    script.push(assistant_text("must not be requested"));
    let runtime = Arc::new(MockRuntime::new(script));
    let executor = executor(runtime.clone(), fixture.context(), 200);
    let (outcome, events) = run_executor(&executor, "read the two files in alternation").await;
    let outcome = outcome.expect("containment is a normal stop");

    let requests = runtime.recorded_requests();
    assert_eq!(
        requests.len(),
        14,
        "guidance at step 10 (the 8-call no-change streak) + 4 recovery steps"
    );
    assert_eq!(outcome.stop_reason, StopReason::Incomplete);
    let detail = format!(
        "{} {}",
        outcome.stop_detail.as_deref().unwrap_or(""),
        outcome.final_text
    );
    assert!(detail.contains("no-progress"), "{detail}");
    assert!(
        !outcome.final_text.contains("must not be requested"),
        "the scripted final answer was never reached"
    );
    let after_c10 = request_tool_results(&requests[10]);
    assert!(
        after_c10.iter().any(|(id, content)| id == "a9"
            && content.contains("[progress]")
            && content.contains("Change the approach"))
            || after_c10
                .iter()
                .any(|(_, content)| content.contains("Change the approach")),
        "the level-3 guidance reached the model's input: {after_c10:?}"
    );
    assert_eq!(
        find_events(&events, |event| match event {
            AgentEvent::ToolCall { name, .. } if name == "read" => Some(()),
            _ => None,
        })
        .len(),
        14,
        "every repeat reached the tool; none is refused"
    );
}
