//! PR5d — the failure semantics of a compaction summary.
//!
//! A summary is advisory context. These tests drive the real `Executor` with a
//! scripted runtime and prove the two bounds apart:
//!
//! * SOFT (over the quality boundary, below the hard capacity): a summary that
//!   errors or times out must NOT interrupt the task; the original active
//!   history stays and the loop continues.
//! * HARD (over the hard capacity): a summary that fails must still yield a
//!   legal request — folded mechanically — or the turn fails explicitly with
//!   `ContextManagementFailure` BEFORE any oversized request is sent.
//!
//! No provider is contacted. The estimator's own numbers are the only figures
//! used; no synthetic provider usage is injected.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::coding::policy::{ContextRetentionPolicy, ResolvedContextPolicy};
use leveler_agent::{AgentError, AgentEvent, Executor, NoopSink, StepLimits, StopReason};
use leveler_core::{RequestId, ToolCallId};
use leveler_execution::{PermissionProfile, Workspace};
use leveler_model::{
    COMPACTION_BREADCRUMB_MARKER, ContentPart, FinishReason, Message, ModelError, ModelErrorKind,
    ModelEvent, ModelEventStream, ModelProfile, ModelRef, ModelRequest, ModelResponse,
    ModelRuntime, Role, TokenUsage, ToolCall, ToolChoice,
};
use leveler_tools::ToolContext;

/// How the summary request behaves. The MAIN rounds are unaffected.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Summary {
    /// A usable briefing: the fold proceeds as it always has.
    Produced,
    /// A provider fault: an immediate, non-retryable failure.
    Failed,
    /// A call that never makes progress; only the caller's deadline ends it.
    Hangs,
}

struct CompactionRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
    summary: Summary,
}

impl CompactionRuntime {
    fn new(responses: Vec<ModelResponse>, summary: Summary) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            summary,
        })
    }

    fn main_requests(&self) -> Vec<ModelRequest> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.tool_choice != ToolChoice::None)
            .cloned()
            .collect()
    }

    fn summary_requests(&self) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.tool_choice == ToolChoice::None)
            .count()
    }

    fn events(response: ModelResponse) -> ModelEventStream {
        let mut events = vec![Ok(ModelEvent::MessageStarted {
            request_id: response.request_id,
        })];
        for part in &response.message.content {
            match part {
                ContentPart::Reasoning { text } => events.push(Ok(ModelEvent::ReasoningDelta {
                    delta: text.clone(),
                })),
                ContentPart::Text { text } => events.push(Ok(ModelEvent::TextDelta {
                    delta: text.clone(),
                })),
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }))
                }
                other => panic!("unexpected scripted content: {other:?}"),
            }
        }
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Box::pin(futures::stream::iter(events))
    }
}

#[async_trait]
impl ModelRuntime for CompactionRuntime {
    async fn generate(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unreachable!("the executor uses streaming")
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let is_summary = request.tool_choice == ToolChoice::None;
        self.requests.lock().unwrap().push(request);
        if is_summary {
            match self.summary {
                Summary::Produced => {
                    return Ok(Self::events(answer("briefing about earlier rounds")));
                }
                Summary::Failed => {
                    return Err(ModelError::new(
                        ModelErrorKind::ProviderUnavailable,
                        "summary endpoint unavailable",
                    ));
                }
                Summary::Hangs => {
                    // The round is bounded by the caller's remaining task time;
                    // the child token it owns is cancelled at that bound.
                    cancellation.cancelled().await;
                    return Err(ModelError::cancelled());
                }
            }
        }
        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("script exhausted");
        Ok(Self::events(response))
    }

    fn config_generation(&self, _model: &ModelRef) -> Option<u64> {
        Some(7)
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(serde_json::from_value(serde_json::json!({
            "id": model.to_string(),
            "provider": model.provider,
            "model_id": model.model,
            "protocol": "openai_chat",
            "capabilities": {
                "streaming": true, "tool_calling": true, "parallel_tool_calls": false,
                "structured_output": false, "reasoning": false, "vision": false
            },
            "limits": {
                "context_window": 131072, "reliable_context": 65536, "max_output_tokens": 8192,
                "max_tool_schema_bytes": 32768, "max_parallel_tool_calls": 1
            },
            "reasoning": {"style": "none"}
        }))
        .unwrap())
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

fn read(index: usize, path: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::from_parts(
            Role::Assistant,
            vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new(format!("read-{index}")),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": path}),
                },
            }],
            None,
        ),
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn value() -> i32 { 1 }\n",
    )
    .unwrap();
    // Large enough that a few rounds measurably grow the projection.
    std::fs::write(
        dir.path().join("src/big.rs"),
        "// padding line for compaction pressure\n".repeat(80),
    )
    .unwrap();
    dir
}

/// A model with a wide window and a low quality boundary: the gap between the
/// two is the soft zone a failed briefing may continue in.
fn soft_policy() -> ResolvedContextPolicy {
    ResolvedContextPolicy {
        context_window: 1_000_000,
        quality_boundary: 500,
        output_limit: 1_000,
        safety_margin: 1_000,
        min_output_tokens: 0,
        pressure_threshold: 500,
        // The percentage is bypassed: these fixtures drive exact thresholds.
        soft_percent: 100,
        retention: ContextRetentionPolicy {
            keep_recent_messages: 2,
            keep_recent_tokens: 0,
        },
        limits_source: Default::default(),
        max_input_tokens: None,
    }
}

/// A model whose usable request capacity is one token: every fold is required,
/// and no mechanical fold can ever fit.
fn walled_policy() -> ResolvedContextPolicy {
    ResolvedContextPolicy {
        context_window: 101,
        quality_boundary: 0,
        output_limit: 100,
        safety_margin: 100,
        min_output_tokens: 0,
        pressure_threshold: 1,
        soft_percent: 100,
        retention: ContextRetentionPolicy {
            // No compactible middle: the mechanical fold has nothing to elide.
            keep_recent_messages: 1_000,
            keep_recent_tokens: 0,
        },
        limits_source: Default::default(),
        max_input_tokens: None,
    }
}

fn executor(
    root: &std::path::Path,
    runtime: Arc<dyn ModelRuntime>,
    policy: ResolvedContextPolicy,
    limits: StepLimits,
) -> Executor {
    Executor::new(
        runtime,
        Arc::new(leveler_tools::default_registry()),
        ToolContext::new(Workspace::new(root).unwrap(), PermissionProfile::Assisted)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        0,
    )
    .with_delegation(false)
    .with_context_policy(policy)
    .with_step_limits(limits)
}

fn rounds(count: usize) -> Vec<ModelResponse> {
    (0..count).map(|i| read(i, "src/lib.rs")).collect()
}

/// Test A — soft timeout. The request is over the quality boundary but fits the
/// hard capacity, so a summary that never completes must not cost the task.
#[tokio::test]
async fn a_soft_summary_timeout_keeps_the_task_alive() {
    let dir = workspace();
    let mut script = rounds(9);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Hangs);

    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        // A small task deadline: the hanging summary is cancelled there, not at
        // any fixed 30s harness ceiling.
        StepLimits {
            max_duration: Some(std::time::Duration::from_millis(300)),
            ..StepLimits::default()
        },
    )
    .run(
        "investigate the source",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("a soft compaction failure must never abort the turn");

    // The task continued and the model's own scripted rounds were consumed.
    assert!(runtime.main_requests().len() >= 2, "the loop kept running");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Compacted { .. })),
        "no fold may be committed when the summary failed"
    );
    assert!(runtime.summary_requests() > 0, "a summary was attempted");
    // Whether it ends Answered or on its own small duration budget, it must be
    // a normal stop: the failure was absorbed, not turned into an abort.
    assert!(
        matches!(
            outcome.stop_reason,
            StopReason::Answered | StopReason::BudgetExhausted
        ),
        "unexpected stop: {:?}",
        outcome.stop_reason
    );
}

/// Test A (provider fault) — same soft zone, an immediate error instead of a
/// timeout. The active history is unchanged and the loop reaches the answer.
#[tokio::test]
async fn a_soft_summary_error_keeps_the_original_history() {
    let dir = workspace();
    let mut script = rounds(9);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Failed);

    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("a soft compaction failure must never abort the turn");

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Compacted { .. })),
        "a failed summary commits no fold"
    );
    // Test E: nothing partial reaches the next-request surface either.
    assert!(
        !events.iter().any(|event| match event {
            AgentEvent::ContextSnapshot { messages, .. } => messages.iter().any(|message| message
                .text_content()
                .contains(COMPACTION_BREADCRUMB_MARKER)),
            _ => false,
        }),
        "no snapshot may carry a fold that was never produced"
    );
}

/// Test D (retry) — a soft briefing that keeps failing is not retried every
/// round. The uncompacted history is legal to send, so a retry at the same
/// size is an extra model call that changes nothing and, in a bounded turn,
/// spends the task's own rounds.
#[tokio::test]
async fn a_failing_soft_briefing_is_not_retried_every_round() {
    let dir = workspace();
    let mut script = rounds(9);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Failed);

    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");
    assert_eq!(outcome.stop_reason, StopReason::Answered);

    let main_rounds = runtime.main_requests().len();
    let attempts = runtime.summary_requests();
    assert!(
        main_rounds >= 9,
        "the main rounds really ran: {main_rounds}"
    );
    assert!(
        attempts <= 2,
        "a failing briefing must not be retried every round: {attempts} attempts across \
         {main_rounds} rounds"
    );
}

/// Test D — after a soft failure the next round is a normal round: a real tool
/// exchange, a real follow-up request, and no breadcrumb smuggled in.
#[tokio::test]
async fn the_round_after_a_soft_failure_is_a_normal_round() {
    let dir = workspace();
    let mut script = rounds(9);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Failed);

    executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");

    let mains = runtime.main_requests();
    assert!(
        mains.len() >= 2,
        "a later round really ran after the failure"
    );
    for request in &mains {
        assert!(
            !request.messages.iter().any(|message| message
                .text_content()
                .contains(COMPACTION_BREADCRUMB_MARKER)),
            "the uncompacted history keeps no fold breadcrumb"
        );
    }
}

/// Test B — hard-required, and no fold can make the request legal. The turn
/// must fail EXPLICITLY and the oversized follow-up request must never be sent.
#[tokio::test]
async fn a_hard_summary_failure_refuses_to_send_an_oversized_request() {
    let dir = workspace();
    let mut script = rounds(3);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Failed);

    let error = executor(
        dir.path(),
        runtime.clone(),
        walled_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect_err("an impossible context is an explicit failure, not a silent abort");

    assert!(
        matches!(error, AgentError::ContextManagementFailure(_)),
        "the failure must be named as context management: {error:?}"
    );
    // Only the first (unavoidably unknown) request went out; the drive refused
    // to send the next one it had already measured as illegal.
    assert_eq!(
        runtime.main_requests().len(),
        1,
        "no request after the detected over-capacity point may be sent"
    );
}

/// Test B (fallback) — hard-required, and a mechanical fold CAN make the
/// request legal. The failed briefing must not cost the task: the runtime folds
/// without one and the loop continues.
#[tokio::test]
async fn a_hard_summary_failure_folds_mechanically_when_that_fits() {
    let dir = workspace();

    // Calibrate against the runtime's own tool+system+user baseline instead of
    // guessing it: capacity sits just above round 1, so round 1 is legal.
    let probe = CompactionRuntime::new(vec![answer("done")], Summary::Produced);
    executor(
        dir.path(),
        probe.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("probe");
    let baseline = probe.main_requests()[0]
        .projection
        .as_ref()
        .unwrap()
        .estimated_tokens();

    let policy = ResolvedContextPolicy {
        context_window: (baseline + 600) as u32,
        quality_boundary: 0,
        output_limit: 0,
        safety_margin: 0,
        min_output_tokens: 0,
        pressure_threshold: 1,
        // The percentage is bypassed: these fixtures drive exact thresholds.
        soft_percent: 100,
        retention: ContextRetentionPolicy {
            keep_recent_messages: 2,
            keep_recent_tokens: 0,
        },
        limits_source: Default::default(),
        max_input_tokens: None,
    };

    // Many SMALL rounds: the projection grows past the capacity while the
    // retained tail stays small, so the mechanical fold fits.
    let mut script = rounds(40);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Failed);
    let mut events = Vec::new();
    let outcome = executor(dir.path(), runtime.clone(), policy, StepLimits::default())
        .run(
            "investigate the source",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("a mechanical fold can still make the request legal");

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(runtime.summary_requests() > 0, "a briefing was attempted");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Compacted { .. })),
        "the hard path folded without a briefing"
    );
    // The fallback still carries the breadcrumb that names the fold.
    assert!(events.iter().any(|event| match event {
        AgentEvent::ContextSnapshot { messages, .. } => messages.iter().any(|message| {
            message
                .text_content()
                .contains(COMPACTION_BREADCRUMB_MARKER)
        }),
        _ => false,
    }));
}

/// Test C — the happy path is unchanged: a produced briefing folds and the run
/// finishes.
#[tokio::test]
async fn a_successful_compaction_still_folds() {
    let dir = workspace();
    let mut script = rounds(6);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Produced);

    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    // This fixture's soft threshold sits below the fixed prefix, so the fold
    // it commits is count-equal and makes no token progress; the no-progress
    // guard stops the old repeat-every-round loop. The fold itself still
    // commits, which the structured ledger and folded snapshot prove.
    let committed = events.iter().any(|event| match event {
        AgentEvent::ContextCompaction { ledger } => {
            ledger.outcome == leveler_model::CompactionOutcome::Committed
        }
        _ => false,
    });
    assert!(committed, "a produced briefing must still commit a fold");
    let suppressed = events
        .iter()
        .filter(|event| match event {
            AgentEvent::ContextCompaction { ledger } => {
                ledger.outcome == leveler_model::CompactionOutcome::Skipped
                    && ledger.detail.as_deref() == Some("waiting_for_context_growth")
            }
            _ => false,
        })
        .count();
    assert!(
        suppressed >= 1,
        "a fold suppressed by the no-progress guard is still recorded in the ledger"
    );
    assert_eq!(
        runtime.summary_requests(),
        1,
        "a fold that made no progress must not re-brief on every later round"
    );
    assert!(events.iter().any(|event| match event {
        AgentEvent::ContextSnapshot { messages, .. } => messages.iter().any(|message| {
            message
                .text_content()
                .contains(COMPACTION_BREADCRUMB_MARKER)
        }),
        _ => false,
    }));
}

/// A fold that elides real history but leaves the message COUNT unchanged is
/// durable in its `ContextSnapshot`, not in the `Compacted` notice.
///
/// The retained tail keeps the newest exchange whole (the provider refuses an
/// orphaned tool result) and the objective pin plus breadcrumb can cost about
/// what the elided rounds did, so the count is not a reliable "a fold happened"
/// signal. The notice spells counts and stays count-based; anything that must
/// not miss a real fold — resume, the RC evidence — reads the persisted folded
/// surface, whose breadcrumb row is the product's own marker.
#[tokio::test]
async fn a_count_equal_fold_is_recorded_in_its_snapshot_not_the_notice() {
    let dir = workspace();
    // The first round reads the LARGE file, the newest one the small file: the
    // fold keeps the newest exchange whole and elides the large one, releasing
    // real context, while the message count stays the same.
    let mut script = vec![read(0, "src/big.rs"), read(1, "src/lib.rs")];
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Produced);
    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Compacted { .. })),
        "the count did not shrink, so the count-spelled notice must not claim it did"
    );
    let ledger = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextCompaction { ledger } => Some((**ledger).clone()),
            _ => None,
        })
        .find(|ledger| ledger.outcome == leveler_model::CompactionOutcome::Committed)
        .expect("a count-equal fold still emits its structured ledger fact");
    assert_eq!(ledger.trigger, leveler_model::CompactionTrigger::Soft);
    assert_eq!(ledger.outcome, leveler_model::CompactionOutcome::Committed);
    assert_eq!(ledger.provider.as_deref(), Some("mock"));
    assert_eq!(ledger.model.as_deref(), Some("m"));
    assert_eq!(ledger.config_generation, Some(7));
    assert!(
        ledger.output_budget_tokens.is_some(),
        "the completion allowance at the fold boundary is recorded: {ledger:?}"
    );
    assert!(
        ledger.reclaimed_tokens_estimated > 0,
        "the fold released real context: {ledger:?}"
    );
    let folded = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ContextSnapshot { messages, .. } => Some(messages.clone()),
            _ => None,
        })
        .expect("the folded surface is persisted for resume");
    assert!(
        folded.iter().any(|message| message
            .text_content()
            .contains(COMPACTION_BREADCRUMB_MARKER)),
        "the snapshot carries the product's own fold marker: {folded:?}"
    );
    assert!(
        !folded
            .iter()
            .any(|message| message.content.iter().any(|part| matches!(part,
                ContentPart::ToolResult { result }
                    if result.content.contains("padding line for compaction pressure")))),
        "the elided round's result really left the active surface: {folded:?}"
    );
}

fn parallel_reads(index: usize, paths: &[&str]) -> ModelResponse {
    let calls = paths
        .iter()
        .enumerate()
        .map(|(offset, path)| ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new(format!("read-{index}-{offset}")),
                name: "read".into(),
                arguments: serde_json::json!({"path": path}),
            },
        })
        .collect();
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::from_parts(Role::Assistant, calls, None),
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

fn soft_room_policy(threshold: u32) -> ResolvedContextPolicy {
    ResolvedContextPolicy {
        context_window: 1_000_000,
        quality_boundary: threshold,
        output_limit: 1_000,
        safety_margin: 1_000,
        min_output_tokens: 0,
        pressure_threshold: threshold,
        soft_percent: 100,
        retention: ContextRetentionPolicy {
            keep_recent_messages: 2,
            keep_recent_tokens: 0,
        },
        limits_source: Default::default(),
        max_input_tokens: None,
    }
}

/// Parallel reads share the remaining SOFT headroom, are paged with a
/// continuation marker instead of being dumped whole, and a fold that follows
/// records structured working-set references (path/line window/version) in the
/// deterministic facts row without adding a message or replaying content.
#[tokio::test]
async fn parallel_reads_share_soft_headroom_and_fold_keeps_working_set_references() {
    let dir = workspace();
    // Large enough that the 16 KiB soft floor still pages it.
    let big: String = (0..2500)
        .map(|i| format!("line {i} of the fixture\n"))
        .collect();
    for name in [
        "big_a.txt",
        "big_b.txt",
        "big_c.txt",
        "big_d.txt",
        "big_e.txt",
        "big_f.txt",
    ] {
        std::fs::write(dir.path().join(name), &big).unwrap();
    }
    // Each round reads a different pair, so the fold after a later round folds
    // the earlier pairs away while the newest pair stays visible in the tail.
    let script = vec![
        parallel_reads(0, &["big_a.txt", "big_b.txt"]),
        parallel_reads(1, &["big_c.txt", "big_d.txt"]),
        parallel_reads(2, &["big_e.txt", "big_f.txt"]),
        answer("done"),
    ];
    let runtime = CompactionRuntime::new(script, Summary::Produced);
    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_room_policy(9_200),
        StepLimits::default(),
    )
    .run(
        "read both large files",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let requests = runtime.main_requests();
    let read_requests: Vec<_> = requests
        .iter()
        .filter(|request| {
            request.messages.iter().any(|message| {
                message.content.iter().any(
                    |part| matches!(part, ContentPart::ToolCall { call } if call.name == "read"),
                )
            })
        })
        .collect();
    assert!(!read_requests.is_empty());
    let mut saw_paged = false;
    for request in &read_requests {
        for message in &request.messages {
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part
                    && result.content.contains("truncated: lines")
                {
                    saw_paged = true;
                }
            }
        }
        // Pairing stays intact: every tool call has its result in the same
        // projection, and no result is orphaned.
        let calls: std::collections::HashSet<_> = request
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolCall { call } => Some(call.id.clone()),
                _ => None,
            })
            .collect();
        let results: std::collections::HashSet<_> = request
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.call_id.clone()),
                _ => None,
            })
            .collect();
        assert!(results.is_subset(&calls), "orphan tool result in request");
    }
    assert!(
        saw_paged,
        "the soft-headroom budget must page a large read instead of dumping it whole"
    );
    let committed_count = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AgentEvent::ContextCompaction { ledger }
                    if ledger.outcome == leveler_model::CompactionOutcome::Committed
            )
        })
        .count();
    assert!(
        committed_count >= 2,
        "a committed fold that reclaimed tokens must not suppress the next \
         over-threshold fold (got {committed_count} committed folds)"
    );
    let facts_with_working_set = events.iter().any(|event| match event {
        AgentEvent::ContextSnapshot { messages, .. } => messages.iter().any(|message| {
            let text = message.text_content();
            text.starts_with("## Retained execution facts")
                && text.contains(leveler_context::WORKING_SET_REFERENCES_MARKER)
                && text.contains("big_a.txt")
                && text.contains("lines ")
                && text.contains("unchanged since read")
        }),
        _ => false,
    });
    assert!(
        facts_with_working_set,
        "the folded facts row must carry structured working-set references"
    );
}

/// R3 final policy: a soft fold never replaces the newest complete exchange's
/// tool results with references (active working set continuity). When keeping
/// that exchange leaves the post-fold context below the data-driven
/// working-headroom target, the legal fold commits and the ledger records the
/// structured `insufficient_headroom` outcome instead of pretending success.
#[tokio::test]
async fn r3_soft_fold_preserves_active_exchange_and_records_structured_headroom_shortfall() {
    let dir = workspace();
    let big: String = (0..2500)
        .map(|i| format!("line {i} of the fixture\n"))
        .collect();
    for name in [
        "big_a.txt",
        "big_b.txt",
        "big_c.txt",
        "big_d.txt",
        "big_e.txt",
        "big_f.txt",
    ] {
        std::fs::write(dir.path().join(name), &big).unwrap();
    }
    let script = vec![
        parallel_reads(0, &["big_a.txt", "big_b.txt"]),
        parallel_reads(1, &["big_c.txt", "big_d.txt"]),
        parallel_reads(2, &["big_e.txt", "big_f.txt"]),
        parallel_reads(3, &["big_a.txt", "big_c.txt"]),
        answer("done"),
    ];
    let runtime = CompactionRuntime::new(script, Summary::Produced);
    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_room_policy(36_000),
        StepLimits::default(),
    )
    .run(
        "read both large files",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let ledgers: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextCompaction { ledger } => Some((**ledger).clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ledgers
            .iter()
            .filter(|l| l.outcome == leveler_model::CompactionOutcome::InsufficientHeadroom)
            .count(),
        3,
        "every over-threshold round commits a best-effort soft fold with structured headroom shortfall: {ledgers:?}"
    );
    assert_eq!(
        ledgers
            .iter()
            .filter_map(|l| l.model_step)
            .collect::<Vec<_>>(),
        vec![2, 3, 4],
        "a best-effort L1 fold must not delay the next over-threshold soft fold: {ledgers:?}"
    );
    for ledger in &ledgers {
        assert_eq!(ledger.strategy, leveler_model::CompactionStrategy::TailKeep);
        assert_eq!(
            ledger.shrunk_results, None,
            "the active exchange's results are not replaced by references"
        );
        let required = ledger
            .required_working_headroom_tokens
            .expect("requirement");
        let post = ledger
            .post_compaction_headroom_tokens
            .expect("post headroom");
        assert!(required > 0);
        assert!(post < required, "headroom {post} < required {required}");
        assert_eq!(ledger.headroom_satisfied, Some(false));
        assert!(
            ledger
                .fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("insufficient_headroom")),
            "structured insufficient_headroom fallback recorded: {:?}",
            ledger.fallback_reason
        );
        assert!(
            ledger.covered_tool_batches.is_some(),
            "covered typical-batch count is recorded honestly"
        );
        assert!(
            ledger.retained_tail_tokens_estimated > 0,
            "the retained active exchange is accounted for"
        );
    }
    // Pairing stays intact and the active read content stays visible (no
    // folded/saved reference replacing it).
    let mut saw_full_content = false;
    for request in runtime.main_requests() {
        let calls: std::collections::HashSet<_> = request
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolCall { call } => Some(call.id.clone()),
                _ => None,
            })
            .collect();
        let results: std::collections::HashSet<_> = request
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.call_id.clone()),
                _ => None,
            })
            .collect();
        assert!(results.is_subset(&calls), "orphan tool result in request");
        for message in &request.messages {
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part {
                    assert!(
                        !result.content.contains("[read result folded:"),
                        "active tool result was replaced by a reference: {}",
                        result.content.chars().take(80).collect::<String>()
                    );
                    if result.content.contains("truncated: lines") {
                        saw_full_content = true;
                    }
                }
            }
        }
    }
    assert!(
        saw_full_content,
        "the active read content remains visible after the fold"
    );
}

/// R3: when a profile's foldable budget cannot fund the headroom contract
/// (non-foldable base already at/over the threshold, or foldable budget at or
/// below the summary reserve), the runtime commits the best legal fold but
/// records the structured `headroom_satisfied = false` and
/// `fallback_reason = insufficient_headroom` facts instead of looping or
/// claiming success.
#[tokio::test]
async fn r3_unenforceable_headroom_is_reported_structurally_without_looping() {
    let dir = workspace();
    let mut script = rounds(6);
    script.push(answer("done"));
    let runtime = CompactionRuntime::new(script, Summary::Produced);
    let mut events = Vec::new();
    executor(
        dir.path(),
        runtime.clone(),
        soft_policy(),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");
    let ledgers: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextCompaction { ledger } => Some((**ledger).clone()),
            _ => None,
        })
        .collect();
    let meaningful: Vec<_> = ledgers
        .iter()
        .filter(|l| l.outcome != leveler_model::CompactionOutcome::Skipped)
        .collect();
    assert_eq!(
        meaningful.len(),
        1,
        "no-progress guard prevents repeated real folds: {ledgers:?}"
    );
    let ledger = meaningful[0];
    assert_eq!(ledger.headroom_satisfied, Some(false));
    assert_eq!(
        ledger.fallback_reason.as_deref(),
        Some("insufficient_headroom"),
        "structured insufficient_headroom fact is recorded"
    );
    assert!(ledger.required_working_headroom_tokens.is_some());
    assert!(ledger.post_compaction_headroom_tokens.is_some());
    assert_eq!(runtime.summary_requests(), 1);
}

/// R3: when the newest exchange unit is dominated by non-shrinkable content
/// (a large assistant message) and cannot meet the headroom contract, the
/// staged fallback escalates to the typed full replace: the unit is summarized,
/// typed head/anchor facts are rebuilt, pairing stays intact and the ledger
/// records `typed_full_replace`.
#[tokio::test]
async fn r3_unshrinkable_unit_escalates_to_typed_full_replace() {
    let dir = workspace();
    let huge = "reasoning text that cannot be shrunk by Level 0 ".repeat(4_000);
    let huge_response = ModelResponse {
        request_id: RequestId::generate(),
        message: Message::from_parts(
            Role::Assistant,
            vec![
                ContentPart::Text { text: huge },
                ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new("read-after-huge"),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": "src/lib.rs"}),
                    },
                },
            ],
            None,
        ),
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    };
    let runtime = CompactionRuntime::new(vec![huge_response, answer("done")], Summary::Produced);
    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_room_policy(40_000),
        StepLimits::default(),
    )
    .run(
        "investigate the source",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let ledger = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ContextCompaction { ledger }
                if ledger.outcome != leveler_model::CompactionOutcome::Skipped =>
            {
                Some((**ledger).clone())
            }
            _ => None,
        })
        .expect("a typed fallback fold is recorded");
    assert_eq!(
        ledger.strategy,
        leveler_model::CompactionStrategy::TypedFullReplace,
        "ledger: {ledger:?}"
    );
    assert_eq!(
        ledger.outcome,
        leveler_model::CompactionOutcome::Committed,
        "ledger: {ledger:?}"
    );
    assert_eq!(ledger.headroom_satisfied, Some(true));
    assert!(
        ledger
            .fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("tail_keep")),
        "lower-level fallback reason recorded: {:?}",
        ledger.fallback_reason
    );
    assert!(runtime.summary_requests() >= 1);
    let folded = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentEvent::ContextSnapshot { messages, .. } => Some(messages.clone()),
            _ => None,
        })
        .expect("folded snapshot");
    assert!(
        folded
            .iter()
            .any(|m| m.text_content().contains(COMPACTION_BREADCRUMB_MARKER))
    );
    assert!(
        folded
            .iter()
            .any(|m| m.text_content().starts_with("## Retained execution facts"))
    );
    assert!(
        !folded.iter().any(|m| {
            m.text_content()
                .contains("reasoning text that cannot be shrunk")
        }),
        "the huge reasoning was summarized, not replayed"
    );
}

/// R3 final policy (after real-provider validation): a soft fold must never
/// replace the newest complete exchange's tool results with references. Those
/// results are the model's active working set for the next round; shrinking
/// them caused re-read loops in real sessions. Keeping the active exchange can
/// leave the post-fold context below the dynamic working-headroom target; the
/// runtime then commits the legal fold and records the structured
/// `insufficient_headroom` outcome instead of escalating to split/full replace.
#[tokio::test]
async fn r3_soft_fold_preserves_active_exchange_and_reports_insufficient_headroom() {
    let dir = workspace();
    let big: String = (0..2500)
        .map(|i| format!("line {i} of the fixture\n"))
        .collect();
    for name in [
        "big_a.txt",
        "big_b.txt",
        "big_c.txt",
        "big_d.txt",
        "big_e.txt",
        "big_f.txt",
    ] {
        std::fs::write(dir.path().join(name), &big).unwrap();
    }
    let script = vec![
        parallel_reads(0, &["big_a.txt", "big_b.txt", "big_c.txt"]),
        parallel_reads(1, &["big_d.txt", "big_e.txt", "big_f.txt"]),
        parallel_reads(2, &["big_a.txt", "big_c.txt", "big_e.txt"]),
        parallel_reads(3, &["big_b.txt", "big_d.txt", "big_f.txt"]),
        answer("done"),
    ];
    let runtime = CompactionRuntime::new(script, Summary::Produced);
    let mut events = Vec::new();
    let outcome = executor(
        dir.path(),
        runtime.clone(),
        soft_room_policy(24_576),
        StepLimits::default(),
    )
    .run(
        "read the fixture files",
        &mut |event| events.push(event),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .expect("turn");
    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let ledgers: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextCompaction { ledger } => Some((**ledger).clone()),
            _ => None,
        })
        .collect();
    assert!(!ledgers.is_empty(), "threshold crossed: {ledgers:?}");
    let insufficient: Vec<_> = ledgers
        .iter()
        .filter(|l| l.outcome == leveler_model::CompactionOutcome::InsufficientHeadroom)
        .collect();
    assert!(
        !insufficient.is_empty(),
        "keeping the active exchange must be reported as insufficient_headroom: {ledgers:?}"
    );
    for ledger in &insufficient {
        assert_eq!(
            ledger.strategy,
            leveler_model::CompactionStrategy::TailKeep,
            "ledger: {ledger:?}"
        );
        assert_eq!(ledger.headroom_satisfied, Some(false), "ledger: {ledger:?}");
        assert!(
            ledger
                .fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("insufficient_headroom")),
            "fallback reason: {:?}",
            ledger.fallback_reason
        );
        assert!(
            ledger.post_compaction_headroom_tokens.unwrap()
                < ledger.required_working_headroom_tokens.unwrap()
        );
    }
    // The newest exchange's results are never replaced by folded references.
    let mut saw_active_content = false;
    for request in runtime.main_requests() {
        for message in &request.messages {
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part {
                    let id = result.call_id.as_str();
                    if id.starts_with("read-2-") || id.starts_with("read-3-") {
                        assert!(
                            !result.content.contains("[read result folded:"),
                            "active exchange result {id} was replaced by a reference"
                        );
                        assert!(
                            !result.content.contains("tool output saved:"),
                            "active exchange result {id} was replaced by a saved reference"
                        );
                    }
                    if id.starts_with("read-2-") && result.content.contains("truncated: lines") {
                        saw_active_content = true;
                    }
                }
            }
        }
    }
    assert!(
        saw_active_content,
        "the active exchange's read content stays visible to the model"
    );
}
