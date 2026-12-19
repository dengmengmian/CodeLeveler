//! Multi-agent (CC-style star delegation): the parent spawns focused sub-agents
//! via the `spawn_agent` tool. Multiple spawns in one round run CONCURRENTLY;
//! roles restrict a sub-agent's tools; workers are pinned to owned files.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::{AgentEvent, Executor, NoopSink, StopReason};
use leveler_core::{RequestId, ToolCallId};
use leveler_execution::{PermissionProfile, Workspace};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall,
};
use leveler_tools::ToolContext;

/// The surface a real coding turn gets: the tool crate's composition plus the
/// harness controls THIS crate registers (`update_plan`). Production composes
/// the same two halves in `leveler-app`.
fn default_registry() -> leveler_tools::ToolRegistry {
    let mut registry = leveler_tools::default_registry();
    leveler_agent::register_harness_controls(&mut registry);
    registry
}

fn first_started_id(events: &[AgentEvent]) -> String {
    events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentStarted { id, .. } => Some(id.clone()),
            _ => None,
        })
        .expect("SubAgentStarted")
}

/// The typed terminal of the first settled child: its four-way outcome and
/// how its activation stopped. Read off the event, never out of the prose.
fn first_terminal(
    events: &[AgentEvent],
) -> (
    Option<leveler_agent::ChildStatus>,
    Option<leveler_agent::ChildStop>,
) {
    events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentFinished { outcome, stop, .. } => Some((*outcome, *stop)),
            _ => None,
        })
        .expect("SubAgentFinished")
}

/// Replays scripted responses in order; each `stream` sleeps either the next
/// staged delay or the default delay, so concurrent sub-agents can overlap.
struct SleepyRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    /// Per-stream delays (front is next). When empty, `default_delay` is used.
    delays: Mutex<VecDeque<Duration>>,
    default_delay: Duration,
    /// Invoked with the 0-based stream index at the start of each `stream`
    /// call, so tests can time cancellation deterministically.
    on_stream: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    /// When set, the two child streams (indices 1 and 2) must both be in
    /// flight before either may answer. A serialized executor times out here,
    /// so concurrency is proven by a rendezvous rather than a wall-clock
    /// threshold that a loaded host can exceed.
    child_barrier: Option<Arc<tokio::sync::Barrier>>,
    stream_count: std::sync::atomic::AtomicUsize,
    /// The message list of every request, in stream order, so tests can assert
    /// what the model was actually shown on each round.
    requests: Mutex<Vec<Vec<Message>>>,
    /// Control text of every request, in stream order.
    controls: Mutex<Vec<String>>,
}

impl SleepyRuntime {
    fn new(responses: Vec<ModelResponse>, delay: Duration) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            delays: Mutex::new(VecDeque::new()),
            default_delay: delay,
            on_stream: None,
            child_barrier: None,
            stream_count: std::sync::atomic::AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            controls: Mutex::new(Vec::new()),
        }
    }

    /// Per-response delays in stream order (extra responses use `default_delay`).
    fn with_delays(mut self, delays: Vec<Duration>) -> Self {
        self.delays = Mutex::new(VecDeque::from(delays));
        self
    }

    /// Hook invoked at the start of each `stream` call with its 0-based index.
    fn with_stream_hook(mut self, hook: impl Fn(usize) + Send + Sync + 'static) -> Self {
        self.on_stream = Some(Arc::new(hook));
        self
    }

    /// Require the two child streams to overlap before either answers.
    fn with_child_barrier(mut self, barrier: Arc<tokio::sync::Barrier>) -> Self {
        self.child_barrier = Some(barrier);
        self
    }
}

#[async_trait]
impl ModelRuntime for SleepyRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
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
        self.requests.lock().unwrap().push(request.messages.clone());
        self.controls
            .lock()
            .unwrap()
            .push(request.control_context.text());
        let index = self
            .stream_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(hook) = &self.on_stream {
            hook(index);
        }
        if let Some(barrier) = &self.child_barrier
            && matches!(index, 1 | 2)
        {
            // A serialized executor would leave the first child parked here
            // until the timeout. The test then fails on the product property
            // (children did not run concurrently), not on host scheduling.
            if tokio::time::timeout(Duration::from_secs(5), barrier.wait())
                .await
                .is_err()
            {
                return Err(ModelError::new(
                    leveler_model::ModelErrorKind::Other,
                    "child streams did not overlap: the executor serialized them",
                ));
            }
        }
        let delay = self
            .delays
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(self.default_delay);
        tokio::time::sleep(delay).await;
        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .or_else(|| {
                // The runtime's delivery round after a resolution: the goal is
                // already recorded, so a real model answers the person.
                let delivering = request
                    .messages
                    .iter()
                    .rev()
                    .find(|message| message.role == Role::User)
                    .is_some_and(|message| {
                        message
                            .text_content()
                            .contains("this round is the delivery")
                    });
                delivering.then(|| assistant_text("the goal is resolved and reported"))
            })
            .ok_or_else(|| {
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
        if response.usage.total() > 0 {
            events.push(Ok(ModelEvent::UsageUpdated {
                usage: response.usage,
            }));
        }
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
        unimplemented!()
    }
}

fn spawn_call(id: &str, mut args: serde_json::Value) -> ContentPart {
    // V2 made background the default; the legacy tests below exercise the
    // synchronous (foreground) fold and say so explicitly. Background-path
    // tests pass `run_in_background: true` (or use `spawn_call_default`).
    if args.get("run_in_background").is_none() {
        args["run_in_background"] = serde_json::Value::Bool(false);
    }
    ContentPart::ToolCall {
        call: ToolCall {
            id: ToolCallId::new(id),
            name: "spawn_agent".to_string(),
            arguments: args,
        },
    }
}

/// A spawn with NO `run_in_background` key: exercises the runtime default
/// resolution (background).
fn spawn_call_default(id: &str, args: serde_json::Value) -> ContentPart {
    ContentPart::ToolCall {
        call: ToolCall {
            id: ToolCallId::new(id),
            name: "spawn_agent".to_string(),
            arguments: args,
        },
    }
}

fn tool_call_part(id: &str, name: &str, args: serde_json::Value) -> ContentPart {
    ContentPart::ToolCall {
        call: {
            let (name, arguments) = leveler_test_support::normalize_tool_call(name, args);
            ToolCall {
                id: ToolCallId::new(id),
                name,
                arguments,
            }
        },
    }
}

fn assistant_with(parts: Vec<ContentPart>, finish: FinishReason) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: parts,
            route: None,
        },
        finish_reason: finish,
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

fn assistant_text_with_usage(text: &str, usage: TokenUsage) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, text),
        finish_reason: FinishReason::Stop,
        usage,
    }
}

fn tmp(tag: &str, salt: u64) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "leveler-multiagent-{tag}-{}",
        std::process::id() as u64 * 101 + salt
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn multiple_spawns_in_one_round_run_concurrently() {
    let dir = tmp("concurrent", 1);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Parent emits TWO spawn calls in one assistant round, then finishes.
    // Each sub-agent answers in one round. With a 120ms per-stream delay,
    // 4 model calls run serially in ~480ms but concurrently in ~240ms.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![
                    spawn_call("s1", serde_json::json!({"task": "investigate module A"})),
                    spawn_call("s2", serde_json::json!({"task": "investigate module B"})),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("sub A report"),
            assistant_text("sub B report"),
            assistant_text("Synthesized both reports."),
        ],
        Duration::from_millis(120),
    ));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    );

    let mut events = Vec::new();
    let started = Instant::now();
    let outcome = executor
        .run(
            "delegate two investigations",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(outcome.final_text, "Synthesized both reports.");

    // Both sub-agents started before either finished (batch concurrency).
    let started_n = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::SubAgentStarted { .. }))
        .count();
    let finished_n = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::SubAgentFinished { .. }))
        .count();
    assert_eq!(started_n, 2, "both sub-agents should emit Started");
    assert_eq!(finished_n, 2, "both sub-agents should emit Finished");

    // Deterministic concurrency proof: both Started land before either
    // Finished. Wall-clock is only a hang bound — a loaded Windows runner's
    // timer granularity can push 3×120ms past a tight threshold.
    let last_started = events
        .iter()
        .rposition(|e| matches!(e, AgentEvent::SubAgentStarted { .. }));
    let first_finished = events
        .iter()
        .position(|e| matches!(e, AgentEvent::SubAgentFinished { .. }));
    assert!(
        matches!((last_started, first_finished), (Some(s), Some(f)) if s < f),
        "both sub-agents must start before either finishes; took {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "two in-process spawns must not hang; took {elapsed:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn sub_agent_reports_active_state_and_its_own_cumulative_usage() {
    let dir = tmp("progress", 71);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let mut first_child_round = read_call("progress-read");
    first_child_round.usage = TokenUsage {
        input_tokens: 700,
        output_tokens: 30,
        cache_creation_input_tokens: 0,
        cached_input_tokens: 300,
        reasoning_tokens: None,
    };
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "inspect providers", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            first_child_round,
            assistant_text_with_usage(
                "provider report",
                TokenUsage {
                    input_tokens: 1_200,
                    output_tokens: 80,
                    cache_creation_input_tokens: 0,
                    cached_input_tokens: 600,
                    reasoning_tokens: None,
                },
            ),
            assistant_text("parent done"),
        ],
        Duration::from_millis(0),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    );

    let mut events = Vec::new();
    executor
        .run(
            "delegate provider inspection",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let child = first_started_id(&events);
    assert!(
        events.iter().any(|event| {
            matches!(event, AgentEvent::SubAgentProgress {
            id,
            active: true,
            input_tokens: 1_900,
            output_tokens: 110,
            cached_input_tokens: 900,
        } if id == &child)
        }),
        "per-agent progress must bubble while it is executing: {events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn explorer_role_cannot_modify_files() {
    let dir = tmp("explorer", 2);
    std::fs::write(dir.join("lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The explorer sub-agent tries to apply_patch, which is not in its toolset.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "look and try to edit", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            // Child round 1: attempt a forbidden edit.
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "apply_patch",
                    serde_json::json!({
                        "patch": "*** Begin Patch\n*** Update File: lib.rs\n pub fn old() {}\n+pub fn added() {}\n*** End Patch"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // Child round 2: give up and report.
            assistant_text("I could not edit; read-only."),
            // Parent finishes.
            assistant_text("Explorer done."),
        ],
        Duration::from_millis(0),
    ));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run(
            "explore read-only",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // The explorer had no write tool, so the file is untouched.
    let content = std::fs::read_to_string(dir.join("lib.rs")).unwrap();
    assert_eq!(
        content, "pub fn old() {}\n",
        "explorer must not modify files"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn worker_ownership_rejects_out_of_scope_edit() {
    let dir = tmp("worker", 3);
    std::fs::write(dir.join("a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(dir.join("b.rs"), "pub fn b() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Worker owns only a.rs but tries to patch b.rs.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": "edit files",
                        "role": "worker",
                        "files": ["a.rs"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // Child tries to edit b.rs (out of scope).
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "apply_patch",
                    serde_json::json!({
                        "patch": "*** Begin Patch\n*** Update File: b.rs\n pub fn b() {}\n+pub fn hacked() {}\n*** End Patch"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Blocked from editing b.rs."),
            assistant_text("Worker done."),
        ],
        Duration::from_millis(0),
    ));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run(
            "delegate to a worker",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // b.rs is outside the worker's ownership → the edit was rejected.
    let b = std::fs::read_to_string(dir.join("b.rs")).unwrap();
    assert_eq!(b, "pub fn b() {}\n", "out-of-scope edit must be rejected");

    std::fs::remove_dir_all(&dir).ok();
}

/// A child that only repeats calls refused before they ran must stop on the
/// same mechanical no-progress bound as the top level. Without it a delegated
/// worker spends its whole step ceiling re-issuing one refusal, the parent
/// waits for all of it, and the reason it stopped never reaches the parent.
#[tokio::test]
async fn a_worker_that_only_repeats_refused_calls_stops_on_the_no_progress_bound() {
    let dir = tmp("worker-no-progress", 118);
    std::fs::write(dir.join("a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(dir.join("b.rs"), "pub fn b() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The worker owns only a.rs and every round re-issues the same b.rs edit,
    // which the ownership fence refuses before it runs.
    let denied = || {
        assistant_with(
            vec![tool_call_part(
                "c1",
                "apply_patch",
                serde_json::json!({
                    "patch": "*** Begin Patch\n*** Update File: b.rs\n pub fn b() {}\n+pub fn hacked() {}\n*** End Patch"
                }),
            )],
            FinishReason::ToolCalls,
        )
    };
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": "edit files",
                        "role": "worker",
                        "files": ["a.rs"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            denied(),
            denied(),
            assistant_text("worker stopped early"),
        ],
        Duration::from_millis(0),
    ));

    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    let mut events = Vec::new();
    executor
        .run(
            "delegate to a worker",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("the child's bound stops it; the script is not exhausted by refusals");

    let (_, stop) = first_terminal(&events);
    assert_eq!(
        stop,
        Some(leveler_agent::ChildStop::Incomplete),
        "a worker with only refused rounds stops Incomplete, not Completed"
    );
    let summary = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::SubAgentFinished { summary, .. } => Some(summary.clone()),
            _ => None,
        })
        .expect("the child settles");
    assert!(
        summary.contains("no-progress"),
        "the parent must be told why the child stopped: {summary}"
    );
    assert!(
        runtime
            .stream_count
            .load(std::sync::atomic::Ordering::SeqCst)
            == 4,
        "two refused child rounds reach the bound: one spawn round, two refused \
         child rounds, and the parent's answer — the child must not keep going"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.rs")).unwrap(),
        "pub fn b() {}\n"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Human-review P2: a Worker must not keep a shell mutation outside its
/// exclusive files. The existing command_write_allowlist + snapshot restore
/// is the close — this test proves it is wired through spawn_agent, not
/// only the isolated run_command unit test.
#[cfg(unix)]
#[tokio::test]
async fn a_worker_cannot_keep_a_shell_write_outside_its_scope() {
    let dir = tmp("worker-shell-escape", 110);
    std::fs::write(dir.join("owned.rs"), "owned\n").unwrap();
    std::fs::write(dir.join("other.rs"), "other\n").unwrap();
    init_git(&dir);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": "edit owned.rs",
                        "role": "worker",
                        "files": ["owned.rs"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "run_command",
                    serde_json::json!({
                        "program": "sh",
                        "args": ["-c", "echo hacked > other.rs"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("tried the shell write"),
            assistant_text("parent wrap-up"),
        ],
        Duration::from_millis(0),
    ));

    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let other = std::fs::read_to_string(dir.join("other.rs")).unwrap();
    assert_eq!(
        other, "other\n",
        "out-of-scope shell write must not survive"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
fn init_git(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "init"]);
}

#[tokio::test]
async fn explorer_can_finish_after_more_than_six_rounds() {
    let dir = tmp("explorer-budget", 31);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let mut responses = vec![assistant_with(
        vec![spawn_call(
            "s1",
            serde_json::json!({"task": "inspect thoroughly", "role": "explorer"}),
        )],
        FinishReason::ToolCalls,
    )];
    responses.extend((1..=7).map(|round| read_call(&format!("c{round}"))));
    responses.push(assistant_text("Explorer finished after seven tool rounds."));
    responses.push(assistant_text("Parent received the exploration result."));
    let runtime = Arc::new(SleepyRuntime::new(responses, Duration::from_millis(0)));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        2,
    )
    .with_continuation_policy(leveler_agent::ContinuationPolicy::UntilTerminal);

    let mut events = Vec::new();
    let outcome = executor
        .run(
            "delegate thorough exploration",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    let (ok, summary) = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::SubAgentFinished { ok, summary, .. } => Some((*ok, summary.as_str())),
            _ => None,
        })
        .expect("sub-agent finish event");
    assert!(ok, "an explorer must be allowed to finish after round six");
    assert!(
        summary.contains("finished after seven tool rounds"),
        "actual summary: {summary}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn worker_can_finish_after_more_than_twelve_rounds() {
    let dir = tmp("worker-budget", 37);
    std::fs::write(dir.join("owned.rs"), "pub fn owned() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let mut responses = vec![assistant_with(
        vec![spawn_call(
            "s1",
            serde_json::json!({
                "task": "finish the owned work",
                "role": "worker",
                "files": ["owned.rs"]
            }),
        )],
        FinishReason::ToolCalls,
    )];
    responses.extend((1..=13).map(|round| read_call(&format!("w{round}"))));
    responses.push(assistant_text(
        "Worker finished after thirteen tool rounds.",
    ));
    responses.push(assistant_text("Parent received the worker result."));
    let runtime = Arc::new(SleepyRuntime::new(responses, Duration::from_millis(0)));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        2,
    )
    .with_continuation_policy(leveler_agent::ContinuationPolicy::UntilTerminal);

    let mut events = Vec::new();
    executor
        .run(
            "delegate owned work",
            &mut |event| events.push(event),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let (ok, summary) = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::SubAgentFinished { ok, summary, .. } => Some((*ok, summary.as_str())),
            _ => None,
        })
        .expect("sub-agent finish event");
    assert!(ok, "a worker must be allowed to finish after round twelve");
    assert!(
        summary.contains("finished after thirteen tool rounds"),
        "actual summary: {summary}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn sub_agent_events_carry_nickname_and_task() {
    let dir = tmp("events", 4);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "count the crates"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("There are 12 crates."),
            assistant_text("Reported."),
        ],
        Duration::from_millis(0),
    ));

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
            "count crates",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let started = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentStarted { nickname, task, .. } => {
                Some((nickname.clone(), task.clone()))
            }
            _ => None,
        })
        .expect("a SubAgentStarted event");
    assert!(!started.0.is_empty(), "sub-agent has a nickname");
    assert!(started.1.contains("count the crates"), "carries the task");

    let finished = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentFinished {
                nickname,
                ok,
                summary,
                ..
            } => Some((nickname.clone(), *ok, summary.clone())),
            _ => None,
        })
        .expect("a SubAgentFinished event");
    assert_eq!(finished.0, started.0, "same nickname across start/finish");
    assert!(finished.1, "sub-agent succeeded");
    assert!(
        finished.2.contains("12 crates"),
        "summary carries the result"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The parent's short task title is spawn-time identity, carried on the start
/// with the durable spawn spec so a replay still names the task.
#[tokio::test]
async fn sub_agent_started_carries_the_spawn_task_title() {
    let dir = tmp("title", 4);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": "Investigate the two flaky Windows CI tests and report the cause.",
                        "title": "调查 Windows CI 两个 flaky tests",
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Reported."),
            assistant_text("Done."),
        ],
        Duration::from_millis(0),
    ));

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
            "delegate the investigation",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let title = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentStarted {
                spec: Some(spec), ..
            } => spec.title.clone(),
            _ => None,
        })
        .expect("a started child with a spawn-title spec");
    assert_eq!(
        title, "调查 Windows CI 两个 flaky tests",
        "the title is task identity, separate from the instructions"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn total_agent_cap_rejects_excess_spawns() {
    let dir = tmp("cap", 5);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Three spawns in one round, but the cap is 2.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![
                    spawn_call("s1", serde_json::json!({"task": "task one"})),
                    spawn_call("s2", serde_json::json!({"task": "task two"})),
                    spawn_call("s3", serde_json::json!({"task": "task three"})),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("one done"),
            assistant_text("two done"),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_agents(4, 2);

    let mut events = Vec::new();
    executor
        .run(
            "spawn three",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let started_n = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::SubAgentStarted { .. }))
        .count();
    assert_eq!(
        started_n, 2,
        "only two sub-agents may start under a cap of 2"
    );

    std::fs::remove_dir_all(&dir).ok();
}

fn read_call(id: &str) -> ModelResponse {
    // Distinct path per round so identical-observe thrash does not cut
    // UntilTerminal multi-round exploration tests short.
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![tool_call_part(
                id,
                "command",
                serde_json::json!({"command": format!("ls ./{id}")}),
            )],
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

#[tokio::test]
async fn until_terminal_run_is_not_cut_off_by_a_round_budget() {
    let dir = tmp("until-terminal", 5);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // `0` is the compatibility spelling for the new unbounded top-level
    // continuation mode. The run must reach the model's natural terminal
    // response instead of clamping the budget to one round.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            read_call("c1"),
            read_call("c2"),
            read_call("c3"),
            ModelResponse {
                request_id: RequestId::generate(),
                message: Message::text(Role::Assistant, "Task complete."),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage::default(),
            },
        ],
        Duration::from_millis(0),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    );

    let outcome = executor
        .run(
            "keep working until terminal",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Answered);
    assert_eq!(outcome.model_steps, 4);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn bounded_run_stops_at_the_round_budget() {
    let dir = tmp("nopersist", 6);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // A delegated/measured unit remains bounded even though top-level turns are
    // not. The model keeps calling a tool and must stop at exactly two rounds.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![read_call("c1"), read_call("c2"), read_call("c3")],
        Duration::from_millis(0),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        2,
    );
    let outcome = executor
        .run(
            "keep working",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(outcome.model_steps, 2);

    std::fs::remove_dir_all(&dir).ok();
}

/// A parallel-safe tool that records how many executions overlap, so the
/// execution knob `max_parallel_tools` is observable.
struct GaugedTool {
    current: Arc<std::sync::atomic::AtomicUsize>,
    max_seen: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl leveler_tools::Tool for GaugedTool {
    fn name(&self) -> &'static str {
        "gauged_read"
    }
    fn description(&self) -> &'static str {
        "test-only read that measures concurrency"
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {"n": {"type": "integer"}}})
    }
    fn risk(&self) -> leveler_tools::RiskLevel {
        leveler_tools::RiskLevel::Safe
    }
    fn supports_parallel(&self) -> bool {
        true
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<leveler_tools::ToolOutput, leveler_tools::ToolError> {
        use std::sync::atomic::Ordering;
        let now = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_seen.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(80)).await;
        self.current.fetch_sub(1, Ordering::SeqCst);
        Ok(leveler_tools::ToolOutput::ok("ok"))
    }
}

/// One round issues three parallel-safe calls; runs the round once unbounded
/// and once with `max_parallel_tools = 1`, asserting the observed overlap.
async fn run_gauged_round(max_parallel_tools: usize) -> usize {
    let dir = tmp("gauge", max_parallel_tools as u64);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let current = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = default_registry();
    registry.register(Arc::new(GaugedTool {
        current: current.clone(),
        max_seen: max_seen.clone(),
    }));

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![
                    tool_call_part("g1", "gauged_read", serde_json::json!({"n": 1})),
                    tool_call_part("g2", "gauged_read", serde_json::json!({"n": 2})),
                    tool_call_part("g3", "gauged_read", serde_json::json!({"n": 3})),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("all read"),
        ],
        Duration::from_millis(1),
    ));

    let executor = Executor::new(
        runtime,
        Arc::new(registry),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_execution_controls(max_parallel_tools);

    let outcome = executor
        .run(
            "read three things",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "all read");

    std::fs::remove_dir_all(&dir).ok();
    max_seen.load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test]
async fn max_parallel_tools_bounds_the_readonly_batch() {
    // Unbounded (0): all three overlap.
    assert_eq!(run_gauged_round(0).await, 3, "0 = unbounded, full overlap");
    // Leveled to 1: strictly serial even though the tools are parallel-safe.
    assert_eq!(run_gauged_round(1).await, 1, "cap of 1 must serialize");
}

#[tokio::test]
async fn worker_sub_agent_serializes_parallel_safe_tools() {
    let dir = tmp("worker-serial", 91);
    std::fs::write(dir.join("owned.rs"), "pub fn owned() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let current = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = default_registry();
    registry.register(Arc::new(GaugedTool {
        current,
        max_seen: max_seen.clone(),
    }));

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": "inspect before editing",
                        "role": "worker",
                        "files": ["owned.rs"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![
                    tool_call_part("g1", "gauged_read", serde_json::json!({"n": 1})),
                    tool_call_part("g2", "gauged_read", serde_json::json!({"n": 2})),
                    tool_call_part("g3", "gauged_read", serde_json::json!({"n": 3})),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("worker inspected serially"),
            assistant_text("parent received worker report"),
        ],
        Duration::from_millis(1),
    ));

    let outcome = Executor::new(
        runtime,
        Arc::new(registry),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_execution_controls(4)
    .run(
        "delegate a write task",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(outcome.final_text, "parent received worker report");
    assert_eq!(max_seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// Blocker 1: exhausted parent residual (`Some(0)`) must hard-block child
/// commands — never reopen unlimited via `0 == unlimited` confusion.
#[tokio::test]
async fn exhausted_parent_command_budget_hard_blocks_child() {
    let dir = tmp("exhausted-child", 201);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            // Parent spends the only command slot, then spawns a child.
            assistant_with(
                vec![tool_call_part(
                    "p1",
                    "run_command",
                    serde_json::json!({"program": "echo", "args": ["parent"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "run a command", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            // Child tries a command — residual is Some(0), must be refused.
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "run_command",
                    serde_json::json!({"program": "echo", "args": ["child"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("child finished under budget"),
            assistant_text("parent done"),
        ],
        Duration::from_millis(0),
    ));

    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_commands: Some(1),
        ..Default::default()
    })
    .run(
        "one command then spawn",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // Parent used 1; child must not add another successful shell execution.
    assert_eq!(
        outcome.progress.cumulative_commands, 1,
        "child must not run commands when parent residual is Some(0); progress={:?}",
        outcome.progress
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Blocker 2: two parallel children must not each receive the full residual
/// (oversell). Parent max_commands=2 → each child gets 1; total ≤ 2.
///
/// The children here — and in the three command-budget tests below — must NOT
/// take `role: "explorer"`. An explorer runs on `read_only_subset()`, which has
/// no `run_command`, so its calls resolve to "unknown tool" and never charge the
/// command budget. A real model cannot make that call either (the tool is absent
/// from the definitions it is shown), so scripting one tests nothing about
/// budget sharing.
#[tokio::test]
async fn parallel_children_do_not_oversell_command_budget() {
    let dir = tmp("parallel-budget", 202);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![
                    spawn_call("s1", serde_json::json!({"task": "run two echoes A"})),
                    spawn_call("s2", serde_json::json!({"task": "run two echoes B"})),
                ],
                FinishReason::ToolCalls,
            ),
            // Child A: try 2 commands (only 1 residual share allowed).
            assistant_with(
                vec![
                    tool_call_part(
                        "a1",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["a1"]}),
                    ),
                    tool_call_part(
                        "a2",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["a2"]}),
                    ),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("A done"),
            // Child B: same.
            assistant_with(
                vec![
                    tool_call_part(
                        "b1",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["b1"]}),
                    ),
                    tool_call_part(
                        "b2",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["b2"]}),
                    ),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("B done"),
            assistant_text("parent done"),
        ],
        Duration::from_millis(0),
    ));

    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_commands: Some(2),
        ..Default::default()
    })
    .run(
        "spawn two",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(
        outcome.progress.cumulative_commands <= 2,
        "parallel children oversold parent residual: commands={} progress={:?}",
        outcome.progress.cumulative_commands,
        outcome.progress
    );
    // Each share is 1; both should get to run their first command.
    assert_eq!(
        outcome.progress.cumulative_commands, 2,
        "each child should use its 1-command share"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Blocker 3: cancel after a child spent a command must still surface that
/// spend via ProgressUpdated (not a silent empty ledger).
#[tokio::test]
async fn cancel_after_child_spend_still_flushes_ledger() {
    let dir = tmp("cancel-spend", 203);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let token = CancellationToken::new();
    let cancel = token.clone();
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "run then hang"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Child: one command, then a slow model round so cancel can land.
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["spent"]}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Slow second child model call — parent cancel fires during this.
                assistant_text("child still going"),
                assistant_text("parent should not reach here cleanly"),
            ],
            Duration::from_millis(40),
        )
        // Streams: 0 = parent spawn, 1 = child run_command (its spend commits
        // before the next stream is requested), 2 = the child's following
        // round. Cancel on stream 2 deterministically — a wall-clock timer
        // races the child's command on loaded runners.
        .with_stream_hook(move |index| {
            if index == 2 {
                cancel.cancel();
            }
        }),
    );

    let mut events = Vec::new();
    let result = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "spawn and cancel",
        &mut |e| events.push(e),
        &mut NoopSink,
        token,
    )
    .await;

    // Cancelled is fine — but spend must have been flushed into ProgressUpdated.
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
        "cancel must not drop child command spend; max_commands={max_commands} result={result:?} events={events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Mixed tool batch: parent `run_command` + `spawn_agent` in the **same**
/// assistant response. Parent local command must not be dropped when child
/// spend is absorbed (ledger lag overwrite).
#[tokio::test]
async fn mixed_parent_command_and_child_both_count_in_same_batch() {
    let dir = tmp("mixed-batch", 205);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            // One assistant message: parent shell + spawn child.
            assistant_with(
                vec![
                    tool_call_part(
                        "p1",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["parent"]}),
                    ),
                    spawn_call("s1", serde_json::json!({"task": "run one command"})),
                ],
                FinishReason::ToolCalls,
            ),
            // Child: one shell.
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "run_command",
                    serde_json::json!({"program": "echo", "args": ["child"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
            assistant_text("parent done"),
        ],
        Duration::from_millis(0),
    ));

    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "mixed batch",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(
        outcome.progress.cumulative_commands, 2,
        "same-batch parent shell + child shell must both persist; progress={:?}",
        outcome.progress
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Queued child (concurrency=1) must refresh duration residual after waiting
/// for a permit — not keep a pre-queue residual past the parent deadline.
///
/// Timing (true queue): parent stream is fast so residual > 0 at spawn;
/// child A holds the only permit past the parent wall; B waits then must see
/// refreshed residual ~0 (not the stale pre-queue residual).
#[tokio::test]
async fn queued_child_refreshes_duration_after_semaphore_wait() {
    let dir = tmp("queue-duration", 206);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![
                        spawn_call(
                            "s1",
                            serde_json::json!({"task": "A slow", "role": "explorer"}),
                        ),
                        spawn_call(
                            "s2",
                            serde_json::json!({"task": "B after wait", "role": "explorer"}),
                        ),
                    ],
                    FinishReason::ToolCalls,
                ),
                // Child A: holds the only concurrency slot past parent budget.
                assistant_text("A done after delay"),
                // Child B: after queue wait residual must be 0 — no shell.
                assistant_with(
                    vec![tool_call_part(
                        "b1",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["b-should-not-run"]}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("B done"),
                assistant_text("parent done"),
            ],
            Duration::from_millis(0),
        )
        .with_delays(vec![
            Duration::from_millis(5),   // parent spawn (fast → residual > 0)
            Duration::from_millis(200), // child A holds permit past 100ms budget
            Duration::from_millis(0),   // child B model (if still runs)
            Duration::from_millis(0),
            Duration::from_millis(0),
        ]),
    );

    let mut events = Vec::new();
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_agents(1, 4)
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(Duration::from_millis(100)),
        ..Default::default()
    })
    .run(
        "queue duration",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // B must not successfully execute its shell after waiting past the deadline.
    let b_shell_ok = events.iter().any(|e| {
        matches!(
            e,
            AgentEvent::ToolResult {
                id,
                is_error: false,
                ..
            } if id == "b1"
        )
    });
    assert!(
        !b_shell_ok,
        "queued child past parent duration must not run shell successfully; \
         cmds={} events={events:?}",
        outcome.progress.cumulative_commands
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Child Cancelled path must roll up partial ProgressUpdated (commands spent
/// before cancel), not an empty ledger.
#[tokio::test]
async fn child_cancelled_mid_run_rolls_up_partial_command_spend() {
    let dir = tmp("child-cancel-partial", 207);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let token = CancellationToken::new();
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "spend then hang"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Child: command first (fast enough to commit).
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "run_command",
                        serde_json::json!({"program": "echo", "args": ["spent"]}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Second child model call is slow — cancel during this stream.
                assistant_text("still working"),
                assistant_text("parent unused"),
            ],
            Duration::from_millis(20),
        )
        // Cancel when the child asks for its SECOND model step. That request
        // can only be made after the first step's command result was
        // processed and accounted, so the spend under test has definitely
        // landed; a wall-clock timer cannot prove that on a loaded host.
        .with_stream_hook({
            let cancel = token.clone();
            move |index| {
                if index == 2 {
                    cancel.cancel();
                }
            }
        }),
    );

    let mut events = Vec::new();
    let result = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "cancel mid child",
        &mut |e| events.push(e),
        &mut NoopSink,
        token,
    )
    .await;

    // Prefer Cancelled (mid-child) over clean finish; either way spend must land.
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
        "Cancelled child partial ledger must include the pre-cancel command; \
         max_commands={max_commands} result={result:?} events={events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Blocker 4: parent duration is wall-clock of the parent drive; concurrent
/// children must not inflate cumulative_duration_ms by summing their runtimes.
#[tokio::test]
async fn child_duration_does_not_inflate_parent_wall_clock() {
    let dir = tmp("duration-rollup", 204);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    // The two child streams must overlap before either may answer. This is the
    // setup fact the old wall-clock threshold tried to infer; a rendezvous
    // cannot be exceeded by host load.
    let children = Arc::new(tokio::sync::Barrier::new(2));
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![
                        spawn_call("s1", serde_json::json!({"task": "A", "role": "explorer"})),
                        spawn_call("s2", serde_json::json!({"task": "B", "role": "explorer"})),
                    ],
                    FinishReason::ToolCalls,
                ),
                assistant_text("A"),
                assistant_text("B"),
                assistant_text("parent done"),
            ],
            Duration::from_millis(80),
        )
        .with_child_barrier(children),
    );

    let started = Instant::now();
    let outcome = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "parallel duration",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let wall = started.elapsed();

    // If absorb incorrectly summed child durations, ledger would approach
    // serial sum of child walls; parent wall is concurrent and shorter.
    let ledger_ms = outcome.progress.cumulative_duration_ms;
    assert!(
        ledger_ms <= wall.as_millis() as u64 + 50,
        "ledger duration must track parent wall, not sum of children; ledger_ms={ledger_ms} wall={wall:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A child stopped by its wall-clock cap must say so. Its settlement used to
/// read "its token or cost budget ran out" for every budget stop, so a parent
/// (and the eval that read it) was told the wrong limit fired.
#[tokio::test]
async fn a_child_stopped_by_its_duration_cap_says_the_duration_ran_out() {
    let dir = tmp("child-duration-stop", 208);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();

    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "look around", "role": "explorer"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // The child's only round outlives its one-second grant.
                read_call("c1"),
                assistant_text("parent done"),
            ],
            Duration::from_millis(0),
        )
        .with_delays(vec![Duration::ZERO, Duration::from_millis(1500)]),
    );

    let mut events = Vec::new();
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    // Parent remainder 61 s minus the 60 s settlement reserve: the child gets 1 s.
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(Duration::from_secs(61)),
        ..Default::default()
    })
    .run(
        "spawn one child",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let (summary, limit) = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentFinished { summary, limit, .. } => Some((summary.clone(), *limit)),
            _ => None,
        })
        .expect("SubAgentFinished");
    assert_eq!(
        first_terminal(&events).1,
        Some(leveler_agent::ChildStop::Budget)
    );
    assert_eq!(limit, Some(leveler_agent::ChildLimit::Duration));
    assert!(
        summary.contains("duration") && !summary.contains("token or cost"),
        "the settlement must name the duration cap: {summary}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Whether any request carried `finalization_requested=true` in execution state.
fn saw_finalization_request(runtime: &SleepyRuntime) -> bool {
    runtime.controls.lock().unwrap().iter().any(|text| {
        text.contains("\"finalization_requested\":true")
            || text.contains("\"finalization_requested\": true")
    })
}

fn saw_finalization_coaching(runtime: &SleepyRuntime) -> bool {
    runtime.controls.lock().unwrap().iter().any(|text| {
        text.contains("Stop expanding")
            || text.contains("Do not start new searches")
            || text.contains("wall-clock budget for this task")
    })
}

/// The child's terminal as `(ok, summary, stop, limit)`.
fn child_terminal_event(
    events: &[AgentEvent],
) -> (
    bool,
    String,
    Option<leveler_agent::ChildStop>,
    Option<leveler_agent::ChildLimit>,
) {
    events
        .iter()
        .find_map(|e| match e {
            AgentEvent::SubAgentFinished {
                ok,
                summary,
                stop,
                limit,
                ..
            } => Some((*ok, summary.clone(), *stop, *limit)),
            _ => None,
        })
        .expect("a child terminal")
}

/// CASE A: a child that finishes inside its normal budget never sees the
/// finalization request. The reserve must not touch a clean run.
#[tokio::test]
async fn a_child_that_finishes_early_is_never_asked_to_finalize() {
    let dir = tmp("child-finalize-a", 230);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "look around", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            read_call("c1"),
            assistant_text("child findings"),
            assistant_text("parent done"),
        ],
        Duration::ZERO,
    ));
    let mut events = Vec::new();
    Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(Duration::from_secs(600)),
        finalization_grace: Some(Duration::from_secs(180)),
        ..Default::default()
    })
    .run(
        "spawn one child",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(
        first_terminal(&events),
        (
            Some(leveler_agent::ChildStatus::CompletedWithFindings),
            Some(leveler_agent::ChildStop::Completed)
        )
    );
    assert!(
        !saw_finalization_request(&runtime),
        "a child that finished inside its budget must not be told to finalize"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// CASE B: a child still working when the soft deadline passes is told once to
/// converge, and the final synthesis it produces still counts as completion —
/// the soft deadline is not a failure and does not become a timeout.
#[tokio::test]
async fn a_child_near_its_cap_is_asked_to_finalize_and_can_still_finish() {
    let dir = tmp("child-finalize-b", 231);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "look around", "role": "explorer"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Child round 1 ends after the soft deadline (5 s) but inside
                // the hard cap (8 s); the next round must carry the request.
                read_call("c1"),
                // The synthesis round.
                assistant_text("child final findings"),
                assistant_text("parent done"),
            ],
            Duration::ZERO,
        )
        .with_delays(vec![
            Duration::ZERO,
            Duration::from_secs(9),
            Duration::ZERO,
            Duration::ZERO,
        ]),
    );
    let mut events = Vec::new();
    Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(Duration::from_secs(84)),
        finalization_grace: Some(Duration::from_secs(18)),
        ..Default::default()
    })
    .run(
        "spawn one child",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let (ok, summary, stop, _limit) = child_terminal_event(&events);
    assert!(
        ok,
        "the child converged inside its grace window, so it completed: {summary}"
    );
    assert_eq!(stop, Some(leveler_agent::ChildStop::Completed));
    assert!(
        summary.contains("child final findings"),
        "the synthesis must be the result the parent reads: {summary}"
    );
    assert!(
        saw_finalization_request(&runtime),
        "the child must see finalization_requested before its hard cap"
    );
    assert!(
        !saw_finalization_coaching(&runtime),
        "finalization is a runtime fact, not an investigation order"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// CASE C: a child that keeps working after the finalization request is still
/// stopped by the hard cap, and everything it had established survives as an
/// explicit partial with the duration limit named. The floor is real.
#[tokio::test]
async fn a_child_that_ignores_the_finalization_request_is_cut_at_the_hard_cap() {
    let dir = tmp("child-finalize-c", 232);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "look around", "role": "explorer"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Round 1 both states something and asks for one more tool, so
                // the child has partial evidence when it is cut off.
                assistant_with(
                    vec![
                        ContentPart::Text {
                            text: "established: Linux root cause confirmed.".into(),
                        },
                        tool_call_part("c1", "ls", serde_json::json!({"path": "./a"})),
                    ],
                    FinishReason::ToolCalls,
                ),
                // Round 2 outlives the hard cap and is cancelled.
                assistant_text("late synthesis"),
                assistant_text("parent done"),
            ],
            Duration::ZERO,
        )
        .with_delays(vec![
            Duration::ZERO,
            Duration::from_secs(9),
            Duration::from_secs(30),
            Duration::ZERO,
        ]),
    );
    let mut events = Vec::new();
    Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(Duration::from_secs(84)),
        finalization_grace: Some(Duration::from_secs(18)),
        ..Default::default()
    })
    .run(
        "spawn one child",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let (ok, summary, stop, limit) = child_terminal_event(&events);
    assert!(!ok, "the child did not finish: {summary}");
    assert_eq!(
        first_terminal(&events).0,
        Some(leveler_agent::ChildStatus::IncompletePartial),
        "partial work is a partial result, not an empty one: {summary}"
    );
    assert_eq!(stop, Some(leveler_agent::ChildStop::Budget));
    assert_eq!(limit, Some(leveler_agent::ChildLimit::Duration));
    assert!(
        summary.contains("established: Linux root cause confirmed."),
        "everything the child established must survive the cut: {summary}"
    );
    assert!(
        saw_finalization_request(&runtime),
        "the child saw finalization_requested before the hard cap fired"
    );
    assert!(
        !saw_finalization_coaching(&runtime),
        "finalization is a runtime fact, not an investigation order"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// CASE E: a user cancel is a cancellation, never a timeout. Even with a
/// duration budget and a finalization reserve in force, a cancel that lands
/// first keeps its own reason and injects no finalization request.
#[tokio::test]
async fn an_external_cancel_before_the_soft_deadline_stays_a_cancellation() {
    let dir = tmp("child-finalize-e", 233);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "look around", "role": "explorer"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // The child's only round is still in flight when the user
                // cancels, long before its soft or hard deadline.
                assistant_text("never delivered"),
                assistant_text("parent unused"),
            ],
            Duration::ZERO,
        )
        .with_delays(vec![Duration::ZERO, Duration::from_secs(1), Duration::ZERO]),
    );
    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    let mut events = Vec::new();
    let _ = Executor::new(
        runtime.clone(),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_step_limits(leveler_agent::StepLimits {
        max_duration: Some(Duration::from_secs(68)),
        finalization_grace: Some(Duration::from_secs(3)),
        ..Default::default()
    })
    .run(
        "spawn one child",
        &mut |e| events.push(e),
        &mut NoopSink,
        token,
    )
    .await;

    assert_eq!(
        first_terminal(&events).1,
        Some(leveler_agent::ChildStop::Cancelled),
        "an external cancel must not be re-labelled as a budget stop"
    );
    assert!(
        !saw_finalization_request(&runtime),
        "the user cancelled before the soft deadline, so nothing should have asked the child to finalize"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Concurrent children that each run a real tool must emit attributed activity
/// (agent id + tool name) so clients can show current/recent steps.
///
/// Responses are routed by task text so concurrent children do not steal each
/// other's scripted turns from a shared FIFO.
#[tokio::test]
async fn concurrent_spawns_emit_attributed_tool_activity() {
    let dir = tmp("activity", 21);
    std::fs::write(dir.join("a.txt"), "alpha\n").unwrap();
    std::fs::write(dir.join("b.txt"), "beta\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    /// Parent first, then per-task child scripts: tool then text.
    struct TaskRoutedRuntime {
        parent_done: std::sync::atomic::AtomicBool,
        /// task marker → remaining responses for that child.
        by_task: Mutex<std::collections::HashMap<&'static str, VecDeque<ModelResponse>>>,
        parent_final: Mutex<Option<ModelResponse>>,
    }

    impl TaskRoutedRuntime {
        fn new() -> Self {
            let mut by_task = std::collections::HashMap::new();
            by_task.insert(
                "TASK_ALPHA",
                VecDeque::from(vec![
                    assistant_with(
                        vec![tool_call_part(
                            "cA",
                            "command",
                            serde_json::json!({"command": "ls ."}),
                        )],
                        FinishReason::ToolCalls,
                    ),
                    assistant_text("A listed."),
                ]),
            );
            by_task.insert(
                "TASK_BETA",
                VecDeque::from(vec![
                    assistant_with(
                        vec![tool_call_part(
                            "cB",
                            "command",
                            serde_json::json!({"command": "ls ."}),
                        )],
                        FinishReason::ToolCalls,
                    ),
                    assistant_text("B listed."),
                ]),
            );
            Self {
                parent_done: std::sync::atomic::AtomicBool::new(false),
                by_task: Mutex::new(by_task),
                parent_final: Mutex::new(Some(assistant_text("Both listed."))),
            }
        }

        fn response_for(&self, request: &ModelRequest) -> ModelResponse {
            let blob: String = request
                .messages
                .iter()
                .map(|m| m.text_content())
                .collect::<Vec<_>>()
                .join("\n");
            if blob.contains("TASK_ALPHA") {
                return self
                    .by_task
                    .lock()
                    .unwrap()
                    .get_mut("TASK_ALPHA")
                    .and_then(|q| q.pop_front())
                    .expect("TASK_ALPHA responses exhausted");
            }
            if blob.contains("TASK_BETA") {
                return self
                    .by_task
                    .lock()
                    .unwrap()
                    .get_mut("TASK_BETA")
                    .and_then(|q| q.pop_front())
                    .expect("TASK_BETA responses exhausted");
            }
            // Parent conversation (no child task markers).
            if !self
                .parent_done
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                return assistant_with(
                    vec![
                        spawn_call(
                            "s1",
                            serde_json::json!({
                                "task": "TASK_ALPHA list workspace",
                                "role": "explorer"
                            }),
                        ),
                        spawn_call(
                            "s2",
                            serde_json::json!({
                                "task": "TASK_BETA list workspace",
                                "role": "explorer"
                            }),
                        ),
                    ],
                    FinishReason::ToolCalls,
                );
            }
            self.parent_final
                .lock()
                .unwrap()
                .take()
                .expect("parent final already used")
        }
    }

    #[async_trait]
    impl ModelRuntime for TaskRoutedRuntime {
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
            let response = self.response_for(&request);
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

        async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
            unimplemented!()
        }
    }

    let mut events = Vec::new();
    Executor::new(
        Arc::new(TaskRoutedRuntime::new()),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        20,
    )
    .run(
        "parallel list",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let started_ids: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SubAgentStarted { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        started_ids.len(),
        2,
        "need two concurrent children: {events:?}"
    );

    let activities: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SubAgentActivity {
                id, phase, tool, ..
            } => Some((id.clone(), phase.clone(), tool.clone())),
            _ => None,
        })
        .collect();
    for id in &started_ids {
        assert!(
            activities.iter().any(|(aid, phase, tool)| aid == id
                && phase == "tool_started"
                && tool == "command"),
            "child {id} must report ls start: {activities:?}"
        );
        assert!(
            activities.iter().any(|(aid, phase, tool)| {
                aid == id && phase == "tool_finished" && tool == "command"
            }),
            "child {id} must report ls finish: {activities:?}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// With `with_delegation(false)`, the model must not see `spawn_agent`.
#[tokio::test]
async fn delegation_off_hides_spawn_agent_from_tool_list() {
    let dir = tmp("nodeleg", 22);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let tool_names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = tool_names.clone();

    struct CaptureToolsRuntime {
        names: Arc<Mutex<Vec<String>>>,
        inner: SleepyRuntime,
    }

    #[async_trait]
    impl ModelRuntime for CaptureToolsRuntime {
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
            cancellation: CancellationToken,
        ) -> Result<ModelEventStream, ModelError> {
            let names: Vec<String> = request.tools.iter().map(|t| t.name.clone()).collect();
            *self.names.lock().unwrap() = names;
            self.inner.stream(request, cancellation).await
        }

        async fn profile(&self, m: &ModelRef) -> Result<ModelProfile, ModelError> {
            self.inner.profile(m).await
        }
    }

    let runtime = Arc::new(CaptureToolsRuntime {
        names: capture,
        inner: SleepyRuntime::new(vec![assistant_text("ok")], Duration::from_millis(0)),
    });

    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        5,
    )
    .with_delegation(false)
    .run(
        "hello",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let names = tool_names.lock().unwrap().clone();
    assert!(
        !names.iter().any(|n| n == "spawn_agent"),
        "spawn_agent must be absent when delegation is off: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "read" || n == "command"),
        "core tools should still be present: {names:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Writes a declarative agent directory: `.leveler/agents/<name>/{agent.yaml,instructions.md}`.
fn write_agent_dir(root: &std::path::Path, name: &str, yaml_body: &str, instructions: &str) {
    let dir = root.join(".leveler/agents").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("agent.yaml"),
        format!("version: 1\nname: {name}\ndescription: The {name} agent.\n{yaml_body}"),
    )
    .unwrap();
    std::fs::write(dir.join("instructions.md"), instructions).unwrap();
}

/// Named agents: `agent="<name>"` must actually deliver the persona to the
/// child. A sub-agent starts a FRESH conversation, so if the instructions do
/// not travel with the task, the child just improvises and the run still looks
/// like it worked.
mod named_agents {
    use super::*;

    struct CapturingRuntime {
        parent_done: std::sync::atomic::AtomicBool,
        /// Every request, keeping control separate from conversation.
        seen: Mutex<Vec<ModelRequest>>,
        /// Tool names advertised on each request, in the same order.
        tools_seen: Mutex<Vec<Vec<String>>>,
        parent_call: Mutex<Option<serde_json::Value>>,
    }

    impl CapturingRuntime {
        fn new(spawn_args: serde_json::Value) -> Self {
            Self {
                parent_done: std::sync::atomic::AtomicBool::new(false),
                seen: Mutex::new(Vec::new()),
                tools_seen: Mutex::new(Vec::new()),
                parent_call: Mutex::new(Some(spawn_args)),
            }
        }

        fn response_for(&self, request: &ModelRequest) -> ModelResponse {
            let blob: String = request
                .messages
                .iter()
                .map(|m| m.text_content())
                .collect::<Vec<_>>()
                .join("\n");
            self.seen.lock().unwrap().push(request.clone());
            self.tools_seen
                .lock()
                .unwrap()
                .push(request.tools.iter().map(|t| t.name.clone()).collect());
            if blob.contains("SUBTASK_MARKER") {
                return assistant_text("child done");
            }
            if !self
                .parent_done
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                let args = self.parent_call.lock().unwrap().take().unwrap();
                return assistant_with(vec![spawn_call("s1", args)], FinishReason::ToolCalls);
            }
            assistant_text("parent done")
        }
    }

    #[async_trait]
    impl ModelRuntime for CapturingRuntime {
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
            let response = self.response_for(&request);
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

        async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
            unimplemented!()
        }
    }

    /// Returns (events, requests, advertised tool names) — one entry per
    /// model request, in order.
    #[allow(clippy::type_complexity)]
    async fn run_with(
        dir: &std::path::Path,
        args: serde_json::Value,
    ) -> (Vec<AgentEvent>, Vec<ModelRequest>, Vec<Vec<String>>) {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .trust_all_definitions_for_tests();
        let runtime = Arc::new(CapturingRuntime::new(args));
        let executor = Executor::new(
            Arc::clone(&runtime) as Arc<dyn ModelRuntime>,
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        );
        let mut events = Vec::new();
        let _ = executor
            .run(
                "delegate",
                &mut |e| events.push(e),
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let seen = runtime.seen.lock().unwrap().clone();
        let tools = runtime.tools_seen.lock().unwrap().clone();
        (events, seen, tools)
    }

    #[tokio::test]
    async fn a_named_agent_delivers_its_persona_and_its_role() {
        let dir = tmp("named-persona", 71);
        let (events, seen, _) = run_with(
            &dir,
            serde_json::json!({"agent": "code-explorer", "task": "SUBTASK_MARKER 查登录流程"}),
        )
        .await;

        let child = seen
            .iter()
            .find(|request| {
                request
                    .messages
                    .iter()
                    .any(|m| m.text_content().contains("SUBTASK_MARKER"))
            })
            .expect("the child must have been asked something");
        assert!(
            child.control_context.text().contains("代码探查者"),
            "the built-in persona never reached child control: {child:?}"
        );
        assert!(
            child
                .messages
                .iter()
                .any(|m| m.text_content().contains("查登录流程")),
            "the concrete assignment must travel with it"
        );

        assert!(
            !child
                .messages
                .iter()
                .any(|m| m.text_content().contains("代码探查者")),
            "the persona must not enter the child conversation"
        );

        // The definition carries role: explorer, and no `role` was passed.
        let role = events.iter().find_map(|e| match e {
            AgentEvent::SubAgentStarted { role, .. } => Some(role.clone()),
            _ => None,
        });
        assert_eq!(
            role.as_deref(),
            Some("explorer"),
            "the definition's role must apply without the caller repeating it"
        );
    }

    /// A typo must fail loudly. Falling back to a personaless spawn would run
    /// something subtly different while reporting success.
    /// A declared tool list must bind the child's REAL toolset. If it only
    /// shaped the prompt, an explorer persona could still call a write tool.
    #[tokio::test]
    async fn a_declared_tool_list_binds_the_child_toolset() {
        let dir = tmp("named-tools", 73);
        write_agent_dir(
            &dir,
            "narrow",
            "capability: read_only\ntools: [read, command]\n",
            "只读查。\n",
        );

        let (_events, seen, tools) = run_with(
            &dir,
            serde_json::json!({"agent": "narrow", "task": "SUBTASK_MARKER 看看"}),
        )
        .await;

        let child = seen
            .iter()
            .position(|request| {
                request
                    .messages
                    .iter()
                    .any(|m| m.text_content().contains("SUBTASK_MARKER"))
            })
            .expect("the child must have run");
        let child_tools = &tools[child];
        assert!(
            child_tools.iter().any(|t| t == "read"),
            "declared tools must be present: {child_tools:?}"
        );
        assert!(
            child_tools.iter().any(|t| t == "command"),
            "declared tools must be present: {child_tools:?}"
        );
        for forbidden in [
            "apply_patch",
            "run_command",
            "shell_command",
            "replace",
            "write",
        ] {
            assert!(
                !child_tools.iter().any(|t| t == forbidden),
                "`{forbidden}` was not declared and must not reach the child: {child_tools:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_unknown_agent_name_is_rejected_with_the_available_ones() {
        let dir = tmp("named-unknown", 72);
        let (events, _, _) = run_with(
            &dir,
            serde_json::json!({"agent": "code-explorerr", "task": "SUBTASK_MARKER x"}),
        )
        .await;

        let error = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolResult {
                    name,
                    is_error: true,
                    preview,
                    ..
                } if name == "spawn_agent" => Some(preview.clone()),
                _ => None,
            })
            .expect("an unknown agent must produce a tool error");
        assert!(error.contains("not found"), "{error}");
        assert!(
            error.contains("code-explorer"),
            "the error must list what IS available: {error}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::SubAgentStarted { .. })),
            "nothing may be spawned for an unknown name"
        );
    }
}

/// Full access means "no prompts at all". `handle_request_permissions` used to
/// call the approver directly, bypassing `ApprovalPolicy::evaluate` entirely —
/// so a user who explicitly opted out of prompting still got interrupted, to
/// grant a permission they already had.
mod full_access_is_silent {
    use super::*;

    struct CountingApprover {
        asked: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl leveler_execution::Approver for CountingApprover {
        async fn decide(
            &self,
            _request: &leveler_execution::ApprovalRequest,
        ) -> leveler_execution::ApprovalDecision {
            *self.asked.lock().unwrap() += 1;
            leveler_execution::ApprovalDecision::Deny
        }
    }

    fn permission_call(id: &str) -> ContentPart {
        tool_call_part(
            id,
            "request_permissions",
            serde_json::json!({"network": true, "reason": "需要下载依赖"}),
        )
    }

    #[tokio::test]
    async fn requesting_permissions_under_full_access_asks_nobody() {
        let dir = tmp("fullaccess-silent", 41);
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
            .trust_all_definitions_for_tests();
        let asked = Arc::new(Mutex::new(0usize));

        let runtime = Arc::new(SleepyRuntime::new(
            vec![
                assistant_with(vec![permission_call("p1")], FinishReason::ToolCalls),
                assistant_text("done"),
            ],
            Duration::from_millis(0),
        ));
        let executor = Executor::new(
            runtime.clone(),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(Arc::new(CountingApprover {
            asked: asked.clone(),
        }));

        let mut events = Vec::new();
        let _ = executor
            .run(
                "install deps",
                &mut |e| events.push(e),
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(
            *asked.lock().unwrap(),
            0,
            "full access must not route a permission request to a human"
        );
        // `request_permissions` is handled inline (drive.rs) and does not emit a
        // ToolResult event; its outcome lands in the transcript the next round
        // carries, so assert on what the model was actually shown.
        let shown = runtime.requests.lock().unwrap();
        let transcript = format!("{shown:?}");
        assert!(
            transcript.contains("已获授权"),
            "the request must be granted, not refused: {transcript}"
        );
    }

    /// Better still: do not advertise the tool at all when there is nothing to
    /// ask for. It costs tokens and invites a pointless round trip.
    #[tokio::test]
    async fn full_access_does_not_advertise_the_permission_tool() {
        let dir = tmp("fullaccess-tools", 42);
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::FullAccess)
            .trust_all_definitions_for_tests();
        let names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        struct CaptureTools {
            names: Arc<Mutex<Vec<String>>>,
            inner: SleepyRuntime,
        }

        #[async_trait]
        impl ModelRuntime for CaptureTools {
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
                cancellation: CancellationToken,
            ) -> Result<ModelEventStream, ModelError> {
                *self.names.lock().unwrap() =
                    request.tools.iter().map(|t| t.name.clone()).collect();
                self.inner.stream(request, cancellation).await
            }
            async fn profile(&self, m: &ModelRef) -> Result<ModelProfile, ModelError> {
                self.inner.profile(m).await
            }
        }

        let executor = Executor::new(
            Arc::new(CaptureTools {
                names: names.clone(),
                inner: SleepyRuntime::new(vec![assistant_text("ok")], Duration::from_millis(0)),
            }),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        );
        let _ = executor
            .run("hi", &mut |_| {}, &mut NoopSink, CancellationToken::new())
            .await
            .unwrap();

        let listed = names.lock().unwrap().clone();
        assert!(
            !listed.iter().any(|n| n == "request_permissions"),
            "nothing to request under full access: {listed:?}"
        );
    }
}

/// Steering: user input that arrives while a turn is running must reach the
/// model at the next round, not after the turn. Queuing it until the end makes
/// a correction ("actually use the other module") arrive too late to matter.
mod steering {
    use super::*;
    use leveler_agent::SteeringSource;

    struct QueuedOnce {
        pending: Mutex<Vec<String>>,
        takes: Mutex<usize>,
    }

    impl SteeringSource for QueuedOnce {
        fn take_pending(&self) -> Vec<String> {
            *self.takes.lock().unwrap() += 1;
            std::mem::take(&mut *self.pending.lock().unwrap())
        }
    }

    fn runtime_seeing(marker: &'static str) -> Arc<SleepyRuntime> {
        let _ = marker;
        Arc::new(SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "command",
                        serde_json::json!({"command": "ls ."}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("done"),
            ],
            Duration::from_millis(0),
        ))
    }

    #[tokio::test]
    async fn steering_text_reaches_the_transcript_mid_turn() {
        let dir = tmp("steering", 81);
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .trust_all_definitions_for_tests();
        let source = Arc::new(QueuedOnce {
            pending: Mutex::new(vec!["STEER_MARKER 改用另一个模块".to_string()]),
            takes: Mutex::new(0),
        });

        let runtime = runtime_seeing("x");
        let executor = Executor::new(
            runtime.clone(),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_steering(source.clone() as Arc<dyn SteeringSource>);

        let mut events = Vec::new();
        let _ = executor
            .run(
                "原任务",
                &mut |e| events.push(e),
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let shown = runtime.requests.lock().unwrap();
        let blob = shown
            .iter()
            .flatten()
            .map(|message| message.text_content())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            blob.contains("STEER_MARKER"),
            "steering text never reached the conversation: {blob}"
        );
        assert!(
            *source.takes.lock().unwrap() >= 2,
            "the loop must ask every round, not once"
        );
    }

    /// The common case is nothing queued; it must not disturb the transcript.
    #[tokio::test]
    async fn an_empty_steering_source_changes_nothing() {
        let dir = tmp("steering-empty", 82);
        let workspace = Workspace::new(&dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .trust_all_definitions_for_tests();
        let source = Arc::new(QueuedOnce {
            pending: Mutex::new(vec![String::new(), "   ".to_string()]),
            takes: Mutex::new(0),
        });

        let executor = Executor::new(
            runtime_seeing("y"),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_steering(source as Arc<dyn SteeringSource>);

        let outcome = executor
            .run(
                "原任务",
                &mut |_| {},
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(outcome.final_text, "done", "blank steering must be dropped");
    }
}

// ── a delegated agent's side effects must be recoverable ────────────────────

/// A worker child that crashes mid-edit used to leave nothing the host could
/// reconcile: its tool calls surfaced only as transient `SubAgentActivity`,
/// never as durable facts. These assert the two properties recovery needs —
/// the call is recorded, attributed to the child that made it, and the record
/// is durable BEFORE the tool runs.
mod child_side_effects_are_recoverable {
    use super::*;
    use std::sync::Mutex;

    use leveler_agent::{ChildToolEvent, EventBarrier};

    #[derive(Default)]
    struct RecordingBarrier {
        events: Mutex<Vec<ChildToolEvent>>,
        /// Order of operations, so "recorded before flushed" is checkable.
        order: Mutex<Vec<&'static str>>,
    }

    #[async_trait::async_trait]
    impl EventBarrier for RecordingBarrier {
        async fn flush(&self) -> Result<(), leveler_engine::PortError> {
            self.order.lock().unwrap().push("flush");
            Ok(())
        }
        fn record_child_tool_event(&self, event: ChildToolEvent) {
            self.order.lock().unwrap().push(match event {
                ChildToolEvent::Started { .. } => "started",
                ChildToolEvent::Finished { .. } => "finished",
                ChildToolEvent::Ownership { .. } => "ownership",
                ChildToolEvent::Transcript { .. } => "transcript",
            });
            self.events.lock().unwrap().push(event);
        }
    }

    #[tokio::test]
    async fn a_child_tool_call_is_recorded_and_attributed() {
        let dir = tmp("child-attribution", 71);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

        let barrier = Arc::new(RecordingBarrier::default());
        let runtime = Arc::new(SleepyRuntime::new(
            vec![
                // The parent delegates…
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"role": "explorer", "task": "read the library"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // …the child reads a file…
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "read",
                        serde_json::json!({"path": "src/lib.rs"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // …and both finish.
                assistant_text("child done"),
                assistant_text("parent done"),
            ],
            Duration::from_millis(0),
        ));

        let workspace = Workspace::new(&dir).unwrap();
        let executor = Executor::new(
            runtime,
            Arc::new(default_registry()),
            ToolContext::new(workspace, PermissionProfile::Assisted)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            10,
        )
        .with_delegation(true)
        .with_event_barrier(barrier.clone());

        executor
            .run(
                "delegate a read",
                &mut |_| {},
                &mut NoopSink,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let events = barrier.events.lock().unwrap().clone();
        assert!(
            !events.is_empty(),
            "a delegated tool call produced no durable record at all"
        );
        let started = events
            .iter()
            .find_map(|e| match e {
                ChildToolEvent::Started { agent_id, name, .. } => {
                    Some((agent_id.clone(), name.clone()))
                }
                _ => None,
            })
            .expect("the child's call must be recorded as started");
        assert_eq!(started.1, "read");
        assert!(
            !started.0.is_empty(),
            "the record must name WHICH agent made the call"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                ChildToolEvent::Finished { name, .. } if name == "read"
            )),
            "the child's call must also be closed, or it looks dangling forever"
        );
    }

    /// Ordering is the property that makes the record useful: if the flush
    /// could overtake the event, the barrier would report durability for a
    /// call that is not recorded yet — precisely the crash window this is
    /// supposed to close.
    #[tokio::test]
    async fn the_child_record_precedes_the_barrier_flush() {
        let dir = tmp("child-order", 73);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn old() {}\n").unwrap();

        let barrier = Arc::new(RecordingBarrier::default());
        let runtime = Arc::new(SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"role": "explorer", "task": "read it"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "read",
                        serde_json::json!({"path": "src/lib.rs"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("child done"),
                assistant_text("parent done"),
            ],
            Duration::from_millis(0),
        ));

        let workspace = Workspace::new(&dir).unwrap();
        Executor::new(
            runtime,
            Arc::new(default_registry()),
            ToolContext::new(workspace, PermissionProfile::Assisted)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            10,
        )
        .with_delegation(true)
        .with_event_barrier(barrier.clone())
        .run(
            "delegate a read",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

        let order = barrier.order.lock().unwrap().clone();
        let started_at = order.iter().position(|s| *s == "started");
        assert!(started_at.is_some(), "no child record was made: {order:?}");
        let flush_after = order[started_at.unwrap()..].contains(&"flush");
        assert!(
            flush_after,
            "the child's call was recorded but never flushed before dispatch: {order:?}"
        );
    }

    /// The M7 audit is ordered by rowid, so PRESENCE of the grant is not
    /// enough — it must be durable BEFORE the write it authorizes. A child's
    /// tool calls flush immediately on its own task, while a grant emitted
    /// only as `DelegationStage` waits for the parent to drain the activity
    /// channel at a round boundary. Two durability paths with no ordering
    /// between them means an offline reader can still see an authorized write
    /// land ahead of its authorization and call it a bypass — which is the
    /// entire failure this provenance work exists to prevent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_grant_is_durable_before_the_write_it_authorizes() {
        let dir = tmp("lbo-grant-order", 91);
        std::fs::write(dir.join("b.txt"), "old\n").unwrap();

        let barrier = Arc::new(RecordingBarrier::default());
        let runtime = Arc::new(RoutedRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": format!("{CHILD_MARKER}: change old to new")}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("done"),
            ],
            vec![
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "claim_write_scope",
                        serde_json::json!({"paths": ["b.txt"]}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_with(
                    vec![patch_call("w1", "b.txt", "old", "new")],
                    FinishReason::ToolCalls,
                ),
                assistant_text("child done"),
            ],
            CHILD_MARKER,
            Duration::from_millis(10),
        ));

        let workspace = Workspace::new(&dir).unwrap();
        let mut observed = Vec::new();
        Executor::new(
            runtime,
            Arc::new(default_registry()),
            ToolContext::new(workspace, PermissionProfile::Assisted)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            10,
        )
        .with_event_barrier(barrier.clone())
        .run(
            "update b",
            &mut |e| observed.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

        let events = barrier.events.lock().unwrap().clone();
        let grant = events
            .iter()
            .position(|e| matches!(e, ChildToolEvent::Ownership { action, .. } if action == "ownership_granted"))
            .unwrap_or_else(|| {
                panic!(
                    "the grant never reached the durable queue the child's writes use: {events:#?}"
                )
            });
        let write = events
            .iter()
            .position(|e| matches!(e, ChildToolEvent::Started { name, .. } if name == "edit"))
            .expect("the child's write must be recorded");
        assert!(
            grant < write,
            "the write was durable before its grant — an offline audit ordered by \
             rowid still reads this as a pre-claim bypass: grant@{grant} write@{write}"
        );
        // Exactly ONE durable record per transition. The observer copy is
        // forwarded to the parent and persisted from there, so recording on
        // the barrier AND emitting it writes the same grant twice and an
        // offline audit reads two grants for one claim.
        let grants = events
            .iter()
            .filter(|e| matches!(e, ChildToolEvent::Ownership { .. }))
            .count();
        assert_eq!(
            grants, 1,
            "one claim produced {grants} records: {events:#?}"
        );
        assert!(
            !observed.iter().any(|e| matches!(
                e,
                AgentEvent::DelegationStage { action, .. } if action.starts_with("ownership_")
            )),
            "with a durable barrier the transition must not ALSO travel the \
             observer path, or the parent persists a second copy: {observed:#?}"
        );
        // The claim must NOT appear as a tool-call lifecycle: it is a virtual
        // tool the drive loop answers inline and never registers, so a
        // ToolCallStarted for it reads as a dangling call to crash recovery
        // and blocks resume on an operation with no external side effect.
        assert!(
            !events.iter().any(|e| matches!(
                e,
                ChildToolEvent::Started { name, .. } | ChildToolEvent::Finished { name, .. }
                    if name == "claim_write_scope"
            )),
            "the claim must not be recorded as a registered tool's lifecycle: {events:#?}"
        );
    }
}

// ── Gate 5 / N1: a child's terminal result must be legible to the parent ────
//
// R007b: a child died on its wall budget and returned only a stop string. The
// parent could not tell that apart from "investigated and found nothing", so it
// closed the task without ever opening the file the child had been reading.
// These four cases are the whole contract, asserted on the tool result the
// parent model actually receives.

/// Captures the transcript so a test can read the tool result the parent saw.
struct RecordingSink {
    messages: Arc<Mutex<Vec<Message>>>,
}

#[async_trait]
impl leveler_agent::TranscriptSink for RecordingSink {
    async fn append(&mut self, messages: &[Message]) -> Result<(), leveler_engine::PortError> {
        self.messages.lock().unwrap().extend_from_slice(messages);
        Ok(())
    }
}

/// The `spawn_agent` tool result for `call_id`, as (content, is_error).
fn spawn_result(messages: &[Message], call_id: &str) -> (String, bool) {
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolResult { result } = part
                && result.call_id.as_str() == call_id
            {
                return (result.content.clone(), result.is_error);
            }
        }
    }
    panic!("no tool result for {call_id} in {messages:?}");
}

fn child_result_harness(
    tag: &str,
    salt: u64,
    responses: Vec<ModelResponse>,
    delay: Duration,
) -> (std::path::PathBuf, Arc<SleepyRuntime>, ToolContext) {
    let dir = tmp(tag, salt);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    (
        dir,
        Arc::new(SleepyRuntime::new(responses, delay)),
        tool_context,
    )
}

/// A: the child completed and produced findings.
#[tokio::test]
async fn child_completed_with_findings_is_reported_as_such() {
    let (dir, runtime, tool_context) = child_result_harness(
        "child-result-a",
        301,
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "audit Headers"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Headers.vue drops the auth header on retry."),
            assistant_text("parent done"),
        ],
        Duration::from_millis(0),
    );
    let mut events = Vec::new();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    let _ = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await;

    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    assert!(
        content.contains("COMPLETED_WITH_FINDINGS"),
        "status must be explicit: {content}"
    );
    assert!(
        content.contains("Headers.vue drops the auth header"),
        "the findings themselves must survive: {content}"
    );
    assert!(!is_error, "a completed child is not an error");
    assert_eq!(
        first_terminal(&events),
        (
            Some(leveler_agent::ChildStatus::CompletedWithFindings),
            Some(leveler_agent::ChildStop::Completed)
        ),
        "the terminal event carries the reading, not just the prose"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// B: the child completed and had nothing to report. This is a RESULT, and must
/// not read as a failure.
#[tokio::test]
async fn child_completed_without_findings_is_distinguishable_from_failure() {
    let (dir, runtime, tool_context) = child_result_harness(
        "child-result-b",
        302,
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "audit Headers"}),
                )],
                FinishReason::ToolCalls,
            ),
            // A silent child is nudged before its silence is accepted, so it
            // takes several empty rounds to reach a clean end with an empty
            // report — the one shape that means "finished, nothing to say".
            assistant_text("   "),
            assistant_text("   "),
            assistant_text("   "),
            assistant_text("parent done"),
        ],
        Duration::from_millis(0),
    );
    let mut events = Vec::new();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    let _ = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await;

    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    assert!(
        content.contains("COMPLETED_NO_FINDINGS"),
        "completing with nothing to say needs its own status: {content}"
    );
    assert!(
        !content.contains("INCOMPLETE"),
        "a completed child must never be labelled incomplete: {content}"
    );
    assert!(!is_error, "reporting nothing is not an error");
    assert_eq!(
        first_terminal(&events),
        (
            Some(leveler_agent::ChildStatus::CompletedNoFindings),
            Some(leveler_agent::ChildStop::Completed)
        )
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// C: the child ran out of budget mid-investigation. What it had already
/// learned must reach the parent, marked partial.
#[tokio::test]
async fn budget_limited_child_preserves_its_partial_findings() {
    let dir = tmp("child-result-c", 303);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let token = CancellationToken::new();
    let cancel = token.clone();
    let runtime = Arc::new(
        SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "audit Headers"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                // Child round 1: says what it found so far, then keeps working.
                assistant_with(
                    vec![
                        ContentPart::Text {
                            text: "so far: Headers.vue sets the header in two places".to_string(),
                        },
                        tool_call_part(
                            "c1",
                            "run_command",
                            serde_json::json!({"program": "echo", "args": ["still reading"]}),
                        ),
                    ],
                    FinishReason::ToolCalls,
                ),
                // Child round 2 is where the budget lands, before it delivers.
                assistant_text("never delivered"),
                assistant_text("parent unused"),
            ],
            Duration::from_millis(80),
        )
        // Streams: 0 = parent spawn, 1 = the child's round that says what it
        // found and runs its command, 2 = the child's next round. Cancel on
        // stream 2 deterministically: a wall-clock timer races the child's own
        // rounds on a loaded runner, and Windows CI run 35231808522 cancelled
        // before the child had said anything — which this test then correctly
        // read as "no result", failing on a scheduling accident rather than on
        // the behaviour it exists to pin.
        .with_stream_hook(move |index| {
            if index == 2 {
                cancel.cancel();
            }
        }),
    );
    let mut events = Vec::new();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    let _ = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run("delegate", &mut |e| events.push(e), &mut sink, token)
    .await;

    let (content, _) = spawn_result(&transcript.lock().unwrap(), "s1");
    assert!(
        content.contains("INCOMPLETE"),
        "a child stopped by its budget did not complete: {content}"
    );
    assert!(
        content.contains("Headers.vue sets the header in two places"),
        "work the child had already done must not be discarded: {content}"
    );
    assert_eq!(
        first_terminal(&events),
        (
            Some(leveler_agent::ChildStatus::IncompletePartial),
            Some(leveler_agent::ChildStop::Cancelled)
        ),
        "an external cancel is a cancellation, not a budget stop"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// D: the child failed before producing anything. The parent must be told there
/// is NO result — the one reading that R007b got wrong.
#[tokio::test]
async fn failed_child_reports_no_result_rather_than_no_findings() {
    let (dir, runtime, tool_context) = child_result_harness(
        "child-result-d",
        304,
        // Only the parent's spawn round is scripted: the child's first model
        // call errors out.
        vec![assistant_with(
            vec![spawn_call(
                "s1",
                serde_json::json!({"task": "audit Headers"}),
            )],
            FinishReason::ToolCalls,
        )],
        Duration::from_millis(0),
    );
    let mut events = Vec::new();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    let _ = Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await;

    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    assert!(
        content.contains("INCOMPLETE_NO_RESULT"),
        "producing nothing must be its own status: {content}"
    );
    assert!(
        !content.contains("NO_FINDINGS"),
        "a child that produced nothing did NOT report 'no findings': {content}"
    );
    assert!(
        is_error,
        "a child that never ran is an error for the parent"
    );
    assert_eq!(
        first_terminal(&events),
        (
            Some(leveler_agent::ChildStatus::IncompleteNoResult),
            Some(leveler_agent::ChildStop::Failed)
        )
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The `spawn_agent` schema promises a worker "MUST be given `files` it
/// exclusively owns". Before capability admission, an empty `files` silently
/// produced a worker with UNRESTRICTED write access — the opposite.
#[tokio::test]
async fn a_worker_spawn_without_a_file_scope_is_refused() {
    let dir = tmp("worker-noscope", 91);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "edit something", "role": "worker"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubAgentStarted { .. })),
        "an unscoped worker must never start"
    );
    let refusal = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::ToolResult {
                name,
                is_error: true,
                preview,
                ..
            } if name == "spawn_agent" => Some(preview.clone()),
            _ => None,
        })
        .expect("the spawn must be refused with a reason");
    assert!(
        refusal.contains("files"),
        "the denial must name the missing scope: {refusal}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A read-only role asking for a write scope is an incoherent capability
/// request: deny honestly instead of silently ignoring the `files`.
#[tokio::test]
async fn an_explorer_spawn_with_a_write_scope_is_refused() {
    let dir = tmp("explorer-scope", 92);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": "look around",
                        "role": "explorer",
                        "files": ["src/a.rs"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubAgentStarted { .. })),
        "the incoherent spawn must not start"
    );
    let refusal = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::ToolResult {
                name,
                is_error: true,
                preview,
                ..
            } if name == "spawn_agent" => Some(preview.clone()),
            _ => None,
        })
        .expect("the spawn must be refused with a reason");
    assert!(
        refusal.contains("read-only"),
        "the denial must say why: {refusal}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Two same-batch workers whose "exclusive" scopes overlap cannot both be
/// admitted — that is last-writer-wins waiting to happen. The first keeps its
/// scope; the second is refused honestly.
#[tokio::test]
async fn overlapping_worker_scopes_refuse_the_second_spawn() {
    let dir = tmp("worker-overlap", 93);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![
                    spawn_call(
                        "s1",
                        serde_json::json!({
                            "task": "edit auth",
                            "role": "worker",
                            "files": ["src/auth.rs"]
                        }),
                    ),
                    // Directory prefix overlap with the first scope.
                    spawn_call(
                        "s2",
                        serde_json::json!({
                            "task": "edit src tree",
                            "role": "worker",
                            "files": ["src"]
                        }),
                    ),
                    // Disjoint: must be admitted.
                    spawn_call(
                        "s3",
                        serde_json::json!({
                            "task": "edit docs",
                            "role": "worker",
                            "files": ["docs/README.md"]
                        }),
                    ),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("auth edited"),
            assistant_text("docs edited"),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let started_n = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::SubAgentStarted { .. }))
        .count();
    assert_eq!(
        started_n, 2,
        "the overlapping worker must be refused; the disjoint pair runs"
    );
    let refusal = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::ToolResult {
                id,
                name,
                is_error: true,
                preview,
                ..
            } if name == "spawn_agent" && id == "s2" => Some(preview.clone()),
            _ => None,
        })
        .expect("the overlapping spawn must be refused");
    assert!(
        refusal.contains("overlap"),
        "the denial must name the collision: {refusal}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ── Structured findings flow ────────────────────────────────────────────────

fn finding_call(id: &str, args: serde_json::Value) -> ContentPart {
    tool_call_part(id, "report_finding", args)
}

/// The last ledger snapshot the PARENT emitted (adoption is a parent-side,
/// durable act — receipt must be observable, not implied).
fn last_ledger(events: &[AgentEvent]) -> leveler_coding_workflow::EvidenceLedger {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::EvidenceLedgerUpdated { ledger } => Some(ledger.clone()),
            _ => None,
        })
        .expect("adoption must persist a ledger snapshot")
}

/// 50.A/D: an explorer's typed finding reaches the parent ledger attributed to
/// the child, and the parent-facing tool result names the adopted id.
#[tokio::test]
async fn an_explorer_finding_is_adopted_by_the_parent() {
    let dir = tmp("finding-adopt", 94);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "find the config loader", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            // Child round 1: a typed finding…
            assistant_with(
                vec![finding_call(
                    "f1",
                    serde_json::json!({
                        "kind": "relevant_file",
                        "summary": "config loader lives here",
                        "file": "src/config.rs"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // …child round 2: prose wrap-up.
            assistant_text("Found it: src/config.rs."),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let ledger = last_ledger(&events);
    assert_eq!(ledger.findings.len(), 1, "one adopted finding");
    let f = &ledger.findings[0];
    // 970e5db: child ids are session-unique UUIDs, not run ordinals.
    assert!(!f.source_child.is_empty() && f.source_child != "agent-1");
    assert_eq!(f.role, "explorer");
    assert_eq!(f.summary, "config loader lives here");
    assert_eq!(f.file.as_deref(), Some("src/config.rs"));

    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    assert!(!is_error);
    assert!(
        content.contains(&f.id),
        "the parent-facing result must name the adopted finding id: {content}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// 50.C: a child that dies mid-run keeps what it had already established —
/// its typed findings survive into the parent ledger even though the child's
/// own run is an INCOMPLETE error for the parent.
#[tokio::test]
async fn a_stopped_child_still_delivers_its_partial_findings() {
    let dir = tmp("finding-partial", 96);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // The child reports one finding, then the runtime dies (no more scripted
    // responses) — an abnormal termination, not a clean end.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "investigate", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![finding_call(
                    "f1",
                    serde_json::json!({
                        "kind": "callsite",
                        "summary": "handler registered in router.rs"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .ok();

    let ledger = last_ledger(&events);
    assert_eq!(
        ledger.findings.len(),
        1,
        "partial findings must survive an abnormal child stop"
    );
    assert_eq!(
        ledger.findings[0].summary,
        "handler registered in router.rs"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Authority boundary: a finding is information, so an unjudged one — even a
/// correctness finding from a reviewer-shaped child — cannot refuse the
/// model's own `update_goal(complete)`. This used to be a hard gate: an open
/// `blocking` finding made completion impossible until the parent walked it
/// through a six-state lifecycle.
#[tokio::test]
async fn an_unjudged_finding_does_not_refuse_completion() {
    let dir = tmp("finding-no-gate", 97);
    std::fs::write(dir.join("a.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // A seeded ledger carrying an unjudged correctness finding, exactly as a
    // resumed session that already adopted one would have.
    let mut seeded = leveler_coding_workflow::EvidenceLedger::default();
    seeded.adopt_finding(
        "reviewer-1",
        "reviewer",
        &leveler_coding_workflow::FindingRecord {
            id: "f-1".into(),
            source_child: String::new(),
            role: String::new(),
            kind: leveler_coding_workflow::FindingKind::Correctness,
            summary: "login() accepts any password".into(),
            file: Some("src/auth.rs".into()),
            symbol: None,
            details: Default::default(),
        },
    );

    let runtime = Arc::new(SleepyRuntime::new(
        vec![assistant_with(
            vec![tool_call_part(
                "g1",
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "done"}),
            )],
            FinishReason::ToolCalls,
        )],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    let outcome = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        6,
    )
    .with_goal_mode(true)
    .with_seeded_ledger(seeded)
    .run(
        "finish the work",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(
        outcome.stop_reason,
        StopReason::Completed,
        "an unjudged finding is information, not a gate: {outcome:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(
            e,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "blocking_finding"
        )),
        "no interception may name a finding: {events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A Worker that dies before finishing is reported as a failed child — the
/// mechanical fact — and nothing more. The host used to also write a BLOCKING
/// finding into the parent ledger so completion could be refused over it.
#[tokio::test]
async fn an_incomplete_worker_is_reported_without_a_ledger_gate() {
    let dir = tmp("worker-incomplete-block", 99);
    std::fs::write(dir.join("owned.rs"), "pub fn owned() {}\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    // Only the parent's spawn is scripted: the child's first model call
    // errors, which is INCOMPLETE_NO_RESULT.
    let runtime = Arc::new(SleepyRuntime::new(
        vec![assistant_with(
            vec![spawn_call(
                "s1",
                serde_json::json!({
                    "task": "edit owned.rs",
                    "role": "worker",
                    "files": ["owned.rs"]
                }),
            )],
            FinishReason::ToolCalls,
        )],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    let _ = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;

    let finished = events.iter().find_map(|e| match e {
        AgentEvent::SubAgentFinished { ok, .. } => Some(*ok),
        _ => None,
    });
    assert_eq!(
        finished,
        Some(false),
        "the child that never reported must settle as not-ok: {events:?}"
    );
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, AgentEvent::EvidenceLedgerUpdated { .. })),
        "a lost worker writes no finding: the terminal is the fact"
    );

    let started = events.iter().find_map(|e| match e {
        AgentEvent::SubAgentStarted { role, task, .. } => Some((role.clone(), task.clone())),
        _ => None,
    });
    let (role, task) = started.expect("worker must have started");
    assert_eq!(role, "worker");
    assert!(
        task.contains("[scope: owned.rs]"),
        "worker start must disclose scope: {task}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A child that only calls report_finding and writes no wrap-up prose still
/// completed WITH findings — structured records are a result.
#[tokio::test]
async fn structured_findings_without_prose_are_still_a_result() {
    let dir = tmp("structured-is-result", 103);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "find it", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![finding_call(
                    "f1",
                    serde_json::json!({
                        "kind": "relevant_file",
                        "summary": "loader is here",
                        "file": "src/config.rs"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // Quiet wrap-up is nudged before it is accepted (same shape as
            // child_completed_without_findings). The typed finding must still
            // count as a result.
            assistant_text("   "),
            assistant_text("   "),
            assistant_text("   "),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run("delegate", &mut |_| {}, &mut sink, CancellationToken::new())
    .await
    .unwrap();

    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    assert!(!is_error, "typed findings are a clean result: {content}");
    assert!(
        content.contains("COMPLETED_WITH_FINDINGS"),
        "empty prose must not erase structured findings: {content}"
    );
    assert!(
        !content.contains("COMPLETED_NO_FINDINGS"),
        "must not be classified as no-findings: {content}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Replay: a finding adopted in one drive is still exactly one finding when a
/// fresh executor is seeded from that ledger snapshot.
#[tokio::test]
async fn adopted_findings_survive_a_seeded_replay_without_duplication() {
    let dir = tmp("finding-replay", 101);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "investigate", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![finding_call(
                    "f1",
                    serde_json::json!({"kind": "risk", "summary": "duplicated lock"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Done."),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    Executor::new(
        runtime,
        registry.clone(),
        tool_context.clone(),
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let snapshot = last_ledger(&events);
    assert_eq!(snapshot.findings.len(), 1);
    assert_eq!(snapshot.finding("f-1").unwrap().summary, "duplicated lock");

    // "Crash": a fresh executor seeded from the persisted snapshot.
    let runtime2 = Arc::new(SleepyRuntime::new(
        vec![assistant_text("resumed wrap-up.")],
        Duration::from_millis(0),
    ));
    let mut events2 = Vec::new();
    Executor::new(
        runtime2,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_seeded_ledger(snapshot.clone())
    .run(
        "continue",
        &mut |e| events2.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // The seeded ledger is the in-memory starting point; a quiet resume emits
    // no new snapshot. The contract is: we did not create a second finding.
    let after = events2
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::EvidenceLedgerUpdated { ledger } => Some(ledger.clone()),
            _ => None,
        })
        .unwrap_or(snapshot);
    assert_eq!(after.findings.len(), 1, "replay must not duplicate");
    std::fs::remove_dir_all(&dir).ok();
}

/// Authoritative events reconstruct role / status / scope / finding count.
#[tokio::test]
async fn child_observability_reconstructs_from_authoritative_events() {
    let dir = tmp("obs-rebuild", 102);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": "find the config loader", "role": "explorer"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![finding_call(
                    "f1",
                    serde_json::json!({
                        "kind": "relevant_file",
                        "summary": "config loader lives here",
                        "file": "src/config.rs"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("Found it."),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));

    let mut events = Vec::new();
    Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let started = events.iter().find_map(|e| match e {
        AgentEvent::SubAgentStarted { id, role, task, .. } => {
            Some((id.clone(), role.clone(), task.clone()))
        }
        _ => None,
    });
    let finished = events.iter().rev().find_map(|e| match e {
        AgentEvent::SubAgentFinished {
            id, ok, summary, ..
        } => Some((id.clone(), *ok, summary.clone())),
        _ => None,
    });
    let (id, role, _task) = started.expect("start");
    let (fid, ok, summary) = finished.expect("finish");
    assert_eq!(id, fid);
    assert_eq!(role, "explorer");
    assert!(ok, "explorer finished cleanly");
    assert!(
        summary.contains("Structured findings adopted"),
        "finish summary must name adopted findings: {summary}"
    );
    let ledger = last_ledger(&events);
    assert_eq!(ledger.findings.len(), 1);
    assert_eq!(ledger.findings[0].role, "explorer");
    std::fs::remove_dir_all(&dir).ok();
}

fn patch_call(id: &str, file: &str, from: &str, to: &str) -> ContentPart {
    tool_call_part(
        id,
        "apply_patch",
        serde_json::json!({
            "patch": format!("*** Begin Patch\n*** Update File: {file}\n-{from}\n+{to}\n*** End Patch")
        }),
    )
}

// ── V2 background-first delegation contract ─────────────────────────────────

/// Routes scripted responses by conversation identity instead of arrival
/// order: with a background child racing the parent for model rounds, queue
/// order is nondeterministic, but a child conversation always carries its own
/// task marker in its transcript.
struct RoutedRuntime {
    parent: Mutex<VecDeque<ModelResponse>>,
    child: Mutex<VecDeque<ModelResponse>>,
    child_marker: &'static str,
    /// Delay before each CHILD response (keeps the child "still running"
    /// while parent rounds execute, deterministically).
    child_delay: Duration,
    /// Message lists of every PARENT request, in order.
    parent_requests: Mutex<Vec<Vec<Message>>>,
}

impl RoutedRuntime {
    fn new(
        parent: Vec<ModelResponse>,
        child: Vec<ModelResponse>,
        child_marker: &'static str,
        child_delay: Duration,
    ) -> Self {
        Self {
            parent: Mutex::new(VecDeque::from(parent)),
            child: Mutex::new(VecDeque::from(child)),
            child_marker,
            child_delay,
            parent_requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ModelRuntime for RoutedRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        let is_child = request
            .messages
            .iter()
            .any(|m| m.text_content().contains(self.child_marker));
        let queue = if is_child { &self.child } else { &self.parent };
        queue
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| ModelError::new(leveler_model::ModelErrorKind::Other, "queue exhausted"))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        use leveler_model::ModelEvent;
        let is_child = request
            .messages
            .iter()
            .any(|m| m.text_content().contains(self.child_marker));
        if is_child {
            tokio::time::sleep(self.child_delay).await;
        } else {
            self.parent_requests
                .lock()
                .unwrap()
                .push(request.messages.clone());
        }
        let queue = if is_child { &self.child } else { &self.parent };
        let response = queue
            .lock()
            .unwrap()
            .pop_front()
            .or_else(|| {
                // The runtime's delivery round after a resolution: the goal is
                // already recorded, so a real model answers the person instead of
                // resolving it again. Only the parent takes one.
                let delivering = !is_child
                    && request
                        .messages
                        .iter()
                        .rev()
                        .find(|message| message.role == Role::User)
                        .is_some_and(|message| {
                            message
                                .text_content()
                                .contains("this round is the delivery")
                        });
                delivering.then(|| assistant_text("the goal is resolved and reported"))
            })
            .ok_or_else(|| {
                ModelError::new(
                    leveler_model::ModelErrorKind::Other,
                    if is_child {
                        "child queue exhausted"
                    } else {
                        "parent queue exhausted"
                    },
                )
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

    async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
        unimplemented!()
    }
}

const CHILD_MARKER: &str = "CHILD-TASK-7f3a";

/// V2 core: an omitted `run_in_background` resolves to background at the
/// RUNTIME — the spawn returns immediately with the child's id, the parent
/// keeps working, and the runtime injects an unconditional settlement notice
/// carrying the child's truthful result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_spawn_runs_in_background_and_settles_into_a_later_round() {
    let dir = tmp("bg-settle", 61);
    std::fs::write(dir.join("a.txt"), "parent\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            // r1: delegate (no run_in_background key → background default)
            // AND read a parent file in the same round.
            assistant_with(
                vec![
                    spawn_call_default(
                        "s1",
                        serde_json::json!({
                            "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                            "role": "worker",
                            "files": ["b.txt"]
                        }),
                    ),
                    tool_call_part("r1", "read", serde_json::json!({"path": "a.txt"})),
                ],
                FinishReason::ToolCalls,
            ),
            // r2: parent continues useful work while the child runs.
            assistant_with(
                vec![patch_call("e1", "a.txt", "parent", "parent-more")],
                FinishReason::ToolCalls,
            ),
            // r3: quiet — the harness must WAIT for the settlement, not stall.
            assistant_text("waiting on my delegation"),
            // r4: after the settlement notice, finish.
            assistant_text("integrated the worker result"),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("scoped edit done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(150),
    ));
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "update both files",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.final_text, "integrated the worker result");
    // The child's edit really happened (real scoped mutation).
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new\n");
    // The spawn's tool result was immediate — it does NOT carry the child's
    // report; the settlement notice does.
    let spawn_result = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::ToolResult { id, preview, .. } if id == "s1" => Some(preview.clone()),
            _ => None,
        })
        .expect("spawn tool result");
    assert!(
        spawn_result.contains("started in the background"),
        "{spawn_result}"
    );
    let child = first_started_id(&events);
    assert!(
        spawn_result.contains(&child),
        "durable child id must be model-visible: {spawn_result}"
    );
    // Settlement notice reached the model: some later PARENT request carries
    // it as an injected user message, with the child's truthful report.
    let requests = runtime.parent_requests.lock().unwrap();
    let saw_settlement = requests.iter().any(|messages| {
        messages.iter().any(|m| {
            m.role == Role::User
                && m.text_content().contains("## Background sub-agent settled")
                && m.text_content().contains("COMPLETED_WITH_FINDINGS")
        })
    });
    assert!(saw_settlement, "settlement notice must be injected");
    drop(requests);
    // Truthful lifecycle events: started AND finished for the same child.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubAgentStarted { id, .. } if id == &child))
    );
    assert!(
        events.iter().any(
            |e| matches!(e, AgentEvent::SubAgentFinished { id, ok: true, .. } if id == &child)
        )
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// V2 safety: while a background Worker runs, its scope is exclusive against
/// EVERYONE — a parent edit inside it is refused with an honest message, and a
/// second worker overlapping it is refused at admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_workers_scope_fences_the_parent_and_new_workers() {
    let dir = tmp("bg-fence", 62);
    std::fs::write(dir.join("a.txt"), "parent\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // r2: parent tries to edit the child's file AND to spawn an
            // overlapping worker — both must be refused while it runs.
            assistant_with(
                vec![
                    patch_call("e1", "b.txt", "old", "hijacked"),
                    spawn_call(
                        "s2",
                        serde_json::json!({
                            "task": "also edit b.txt",
                            "role": "worker",
                            "files": ["b.txt"]
                        }),
                    ),
                ],
                FinishReason::ToolCalls,
            ),
            // r3: quiet → wait for settlement.
            assistant_text("waiting"),
            assistant_text("done"),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(250),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    let mut events = Vec::new();
    executor
        .run(
            "update b via delegation",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refusal = |id: &str| {
        events
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolResult {
                    id: rid,
                    is_error: true,
                    preview,
                    ..
                } if rid == id => Some(preview.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let parent_edit = refusal("e1");
    assert!(
        parent_edit.contains("runtime_safety.foreign_write_claim"),
        "parent edit inside an active child scope is a runtime safety refusal, \
         not an approval question: {parent_edit}"
    );
    let overlap_spawn = refusal("s2");
    assert!(
        overlap_spawn.contains("overlaps exclusive ownership held by"),
        "overlapping worker vs ACTIVE child must be refused: {overlap_spawn}"
    );
    // The child, not the parent, owns the final content of b.txt.
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new\n");
    std::fs::remove_dir_all(&dir).ok();
}

/// V2 completion gate: a goal cannot close while a delegated child is still
/// running — the harness drains the children, injects their settlements, and
/// refuses that resolution once so the model integrates first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn goal_completion_is_refused_while_children_are_outstanding() {
    let dir = tmp("bg-goalgate", 63);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());

    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // r2: tries to close the goal while the child still runs.
            assistant_with(
                vec![tool_call_part(
                    "g1",
                    "update_goal",
                    serde_json::json!({"status": "complete", "summary": "done"}),
                )],
                FinishReason::ToolCalls,
            ),
            // r3: after the forced settlement + refusal, close for real.
            assistant_with(
                vec![tool_call_part(
                    "g2",
                    "update_goal",
                    serde_json::json!({
                        "status": "complete",
                        "summary": "integrated",
                        "verification": {"status": "not_applicable", "detail": "test fixture: delegated change"}
                    }),
                )],
                FinishReason::ToolCalls,
            ),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(200),
    ));
    let requests_handle = runtime.clone();
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "update b.txt via delegation",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // First completion refused with the outstanding-children intercept.
    let refused = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::ToolResult {
                id,
                is_error: true,
                preview,
                ..
            } if id == "g1" => Some(preview.clone()),
            _ => None,
        })
        .expect("first update_goal(complete) must be refused");
    assert!(refused.contains("was not accepted"), "{refused}");
    assert!(
        events.iter().any(|e| matches!(e,
            AgentEvent::GoalIntercepted { kind, .. } if kind == "outstanding_children")),
        "the intercept must be durable"
    );
    // The child settled (drained) and its work is on disk.
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new\n");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubAgentFinished { ok: true, .. }))
    );
    // The second completion goes through.
    assert!(matches!(
        outcome.stop_reason,
        leveler_agent::StopReason::Completed
    ));

    // Every request the parent sent kept the provider-bound tool exchange:
    // an assistant tool_calls message is answered by the message right after
    // it. Draining the child settlements mid-batch put a USER notice there
    // instead, and a real resumed run died with "assistant tool call … has no
    // tool result" — the whole turn lost after the work was already done.
    let requests = requests_handle.parent_requests.lock().unwrap();
    assert!(
        requests.len() >= 3,
        "the parent must have been asked at least three times: {}",
        requests.len()
    );
    for (index, messages) in requests.iter().enumerate() {
        leveler_model::validate_tool_exchange(messages).unwrap_or_else(|violation| {
            panic!("parent request {index} broke the tool exchange: {violation}")
        });
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// V2 resume truth: in-process children do not survive a restart. A run seeded
/// with outstanding children must tell the model exactly which delegations
/// were lost and clear the durable record — never let "you will be told when
/// it settles" dangle forever.
#[tokio::test]
async fn a_resumed_run_reports_children_lost_at_restart() {
    let dir = tmp("bg-lost", 64);
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(SleepyRuntime::new(
        vec![assistant_text("nothing else to do")],
        Duration::from_millis(1),
    ));
    let mut seeded = leveler_agent::ProgressLedger::default();
    seeded
        .outstanding_children
        .push("agent-2|Newton|worker|src/lib.rs".to_string());
    let executor = Executor::new(
        runtime.clone(),
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        4,
    )
    .with_seeded_progress(seeded);
    let mut events = Vec::new();
    executor
        .run(
            "continue the task",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let requests = runtime.requests.lock().unwrap();
    let first = &requests[0];
    let note = first
        .iter()
        .find(|m| {
            m.role == Role::User && m.text_content().contains("## Delegations lost at restart")
        })
        .map(|m| m.text_content())
        .expect("lost-children note must be injected before the first round");
    assert!(
        note.contains("Newton (agent-2, role=worker, scope: src/lib.rs)"),
        "{note}"
    );
    assert!(
        !note.contains("Re-delegate"),
        "a lost child is a fact, not an order to delegate again: {note}"
    );
    drop(requests);
    // The durable record is cleared so the note never repeats.
    let cleared = events.iter().rev().find_map(|e| match e {
        AgentEvent::ProgressUpdated { ledger } => Some(ledger.outstanding_children.is_empty()),
        _ => None,
    });
    assert_eq!(cleared, Some(true));
    std::fs::remove_dir_all(&dir).ok();
}

/// V2: user cancellation with a background child running must not orphan it —
/// the child is cancelled through its child token, drained at the exit, and
/// its (cancelled) settlement is still folded truthfully.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_drains_background_children_without_orphans() {
    let dir = tmp("bg-cancel", 65);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let cancel = CancellationToken::new();

    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: slow work"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("continuing"),
            assistant_text("never reached"),
        ],
        vec![
            // The child's model round is slow; the cancel lands before it.
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(600),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    let cancel_clone = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancel_clone.cancel();
    });
    let started = Instant::now();
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "delegate slow work",
            &mut |e| events.push(e),
            &mut NoopSink,
            cancel,
        )
        .await;
    assert!(
        matches!(outcome, Err(leveler_agent::AgentError::Cancelled)),
        "{outcome:?}"
    );
    // The drain settled the child (cancelled, truthfully) instead of
    // orphaning it; the whole run ended promptly.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubAgentFinished { ok: false, .. })),
        "cancelled child must still settle truthfully"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "no hang on cancellation drain"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Review 必改①: the bounded round-limit exit is the COMMON way a busy run
/// ends — it must drain running background children like every other exit,
/// not let the abort-on-drop backstop hard-kill them (spend lost, findings
/// lost, mid-write kill).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_round_limit_exit_drains_running_children_instead_of_aborting() {
    let dir = tmp("bg-roundlimit", 66);
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // Two more busy rounds exhaust max_rounds=3 while the slow child
            // is still running.
            assistant_with(
                vec![tool_call_part(
                    "r1",
                    "read",
                    serde_json::json!({"path": "a.txt"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![tool_call_part(
                    "r2",
                    "read",
                    serde_json::json!({"path": "a.txt"}),
                )],
                FinishReason::ToolCalls,
            ),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(300),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        3,
    );
    let mut events = Vec::new();
    let outcome = executor
        .run(
            "delegate then keep busy",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        outcome.stop_reason,
        leveler_agent::StopReason::BudgetExhausted | leveler_agent::StopReason::TurnLimitReached
    ));
    // The child settled truthfully at the exit drain — it was NOT aborted.
    let child = first_started_id(&events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubAgentFinished { id, .. } if id == &child)),
        "round-limit exit must settle the running child, not abort it"
    );
    // Its work landed and its scope record is cleared.
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new\n");
    let cleared = events.iter().rev().find_map(|e| match e {
        AgentEvent::ProgressUpdated { ledger } => Some(ledger.outstanding_children.is_empty()),
        _ => None,
    });
    assert_eq!(cleared, Some(true), "outstanding record must be cleared");
    std::fs::remove_dir_all(&dir).ok();
}

/// Review 必改②: completing a goal in the SAME batch as parent commands while
/// children are outstanding must not lose the batch's spend to the settlement
/// fold's lagging-ledger overwrite.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_completion_gate_drain_keeps_same_batch_parent_spend() {
    let dir = tmp("bg-pinspend", 67);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![
                    spawn_call_default(
                        "s1",
                        serde_json::json!({
                            "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                            "role": "worker",
                            "files": ["b.txt"]
                        }),
                    ),
                    tool_call_part("c1", "shell_command", serde_json::json!({"cmd": "true"})),
                ],
                FinishReason::ToolCalls,
            ),
            // Same-batch parent command + completion attempt while the child
            // still runs: the gate drains mid-batch.
            assistant_with(
                vec![
                    tool_call_part("c2", "shell_command", serde_json::json!({"cmd": "true"})),
                    tool_call_part(
                        "g1",
                        "update_goal",
                        serde_json::json!({"status": "complete", "summary": "done"}),
                    ),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![tool_call_part(
                    "g2",
                    "update_goal",
                    serde_json::json!({
                        "status": "complete",
                        "summary": "integrated",
                        "verification": {"status": "not_applicable", "detail": "test fixture: delegated change"}
                    }),
                )],
                FinishReason::ToolCalls,
            ),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(250),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    )
    .with_goal_mode(true);
    let mut events = Vec::new();
    executor
        .run(
            "update b.txt via delegation",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let final_commands = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::ProgressUpdated { ledger } => Some(ledger.cumulative_commands),
            _ => None,
        })
        .unwrap();
    assert!(
        final_commands >= 2,
        "both parent shell commands must survive the mid-batch drain: {final_commands}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Review 必改④: the settlement notice must be durable the moment it is
/// injected — a crash before the next snapshot must not lose the child's
/// report after outstanding_children was already cleared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settlement_notices_are_appended_to_the_transcript_sink() {
    struct RecordingSink(Arc<Mutex<Vec<Message>>>);
    #[async_trait]
    impl leveler_agent::TranscriptSink for RecordingSink {
        async fn append(&mut self, messages: &[Message]) -> Result<(), leveler_engine::PortError> {
            self.0.lock().unwrap().extend_from_slice(messages);
            Ok(())
        }
    }
    let dir = tmp("bg-sink", 68);
    std::fs::write(dir.join("a.txt"), "parent\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("waiting"),
            assistant_text("done"),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(120),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink(transcript.clone());
    executor
        .run(
            "update b via delegation",
            &mut |_| {},
            &mut sink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let recorded = transcript.lock().unwrap();
    let notices = recorded
        .iter()
        .filter(|m| {
            m.role == Role::User && m.text_content().contains("## Background sub-agent settled")
        })
        .count();
    assert_eq!(
        notices, 1,
        "the settlement notice must be persisted to the sink when injected — exactly once \
         (a duplicate would double-inject the child's report on resume)"
    );
    let notice = recorded
        .iter()
        .find(|message| {
            message.role == Role::User
                && message
                    .text_content()
                    .contains("## Background sub-agent settled")
        })
        .unwrap();
    let restored: Message = serde_json::from_str(&serde_json::to_string(notice).unwrap()).unwrap();
    let class = leveler_model::RequestProjection::project(
        std::slice::from_ref(&restored),
        &[],
        leveler_model::ReasoningReplayContract::NONE,
        leveler_model::ReasoningRetention::All,
    )
    .transcript_authority()
    .pop()
    .unwrap();
    assert_ne!(class.authority, leveler_model::PromptAuthority::UserIntent);
    assert_eq!(
        class.authority,
        leveler_model::PromptAuthority::AdvisoryContext
    );
    assert!(matches!(
        class.source,
        leveler_model::PromptSource::RuntimeNotice {
            notice: leveler_model::RuntimeNoticeKind::ChildSettlement
        }
    ));
    std::fs::remove_dir_all(&dir).ok();
}

/// A child that settles at the exit drain — the parent's turn closed before
/// it could act on the notice — is still drained, not aborted: its work lands
/// and its notice is persisted for the next explicit turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settlement_at_the_exit_drain_still_lands() {
    let dir = tmp("bg-debt-strand", 69);
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            // r1: delegate; the slow child outlives the 3-round window.
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // r2/r3: busy observe-only rounds exhaust the window while the
            // child still runs — it settles at the exit drain, unconsumed.
            assistant_with(
                vec![tool_call_part(
                    "r1",
                    "read",
                    serde_json::json!({"path": "a.txt"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![tool_call_part(
                    "r2",
                    "read",
                    serde_json::json!({"path": "a.txt"}),
                )],
                FinishReason::ToolCalls,
            ),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(300),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        3,
    );
    executor
        .run(
            "delegate then run out of window",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    // The child's work is real and settled (drained, not aborted).
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new\n");
    std::fs::remove_dir_all(&dir).ok();
}

// ── Late-bound ownership (SPAWN != WRITE AUTHORITY) ─────────────────────────

/// A normal `spawn_agent(task)` child (no role, no files) starts WITHOUT write
/// authority: a mutation before any claim is denied, not executed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_spawned_child_starts_without_write_authority() {
    let dir = tmp("lbo-noauth", 80);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            // Foreground spawn: the child's whole run folds synchronously.
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("done"),
        ],
        vec![
            // Child writes WITHOUT claiming first: must be denied.
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run(
            "update b",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "old\n",
        "a spawned child must not mutate the workspace before claiming a write scope"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The full late-bound protocol: read → claim_write_scope → mutate inside the
/// claim succeeds; the claim tool result is a grant, not an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_claim_enables_scoped_write() {
    let dir = tmp("lbo-claim", 81);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("done"),
        ],
        vec![
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    executor
        .run(
            "update b",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    // The claim's own ToolResult stays inside the child executor's event
    // stream; the decisive proof is behavioral — the companion no-claim test
    // shows this exact write is DENIED without a grant, so "new" here can
    // only mean the claim was granted and enabled the scoped write.
    let _ = &events;
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "new\n",
        "a granted claim must enable the scoped write"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A write OUTSIDE the claimed scope stays denied after a grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_write_outside_its_claim_is_denied() {
    let dir = tmp("lbo-outside", 82);
    std::fs::write(dir.join("a.txt"), "keep\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: edit files")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("done"),
        ],
        vec![
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            // Outside the claim: must be denied.
            assistant_with(
                vec![patch_call("w1", "a.txt", "keep", "stolen")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run("edit", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "keep\n",
        "a claim on b.txt must not authorize writes to a.txt"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Settlement releases the claim: a second child can then claim the same path
/// and be granted (no zombie ownership).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settlement_releases_the_claimed_scope_for_the_next_child() {
    let dir = tmp("lbo-release", 83);
    std::fs::write(dir.join("b.txt"), "one\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: step one")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![spawn_call(
                    "s2",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: step two")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("done"),
        ],
        vec![
            // Child 1: claim + write + settle.
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![patch_call("w1", "b.txt", "one", "two")],
                FinishReason::ToolCalls,
            ),
            assistant_text("first done"),
            // Child 2: the SAME path must be claimable after child 1 settled.
            assistant_with(
                vec![tool_call_part(
                    "c2",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![patch_call("w2", "b.txt", "two", "three")],
                FinishReason::ToolCalls,
            ),
            assistant_text("second done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    executor
        .run(
            "two steps",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "three\n",
        "the second child must be able to claim and write the released scope"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Marker-routed runtime with TWO independent child queues (and per-queue
/// delays), so two concurrent children are fully deterministic.
struct DualChildRuntime {
    parent: Mutex<VecDeque<ModelResponse>>,
    child1: Mutex<VecDeque<ModelResponse>>,
    child2: Mutex<VecDeque<ModelResponse>>,
    marker1: &'static str,
    marker2: &'static str,
    delay1: Duration,
    delay2: Duration,
    /// Delay before each PARENT response (lets children win a race on purpose).
    parent_delay: Duration,
}

#[async_trait]
impl ModelRuntime for DualChildRuntime {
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
        let text: String = request
            .messages
            .iter()
            .map(|m| m.text_content())
            .collect::<Vec<_>>()
            .join("\n");
        let (queue, delay) = if text.contains(self.marker2) {
            (&self.child2, self.delay2)
        } else if text.contains(self.marker1) {
            (&self.child1, self.delay1)
        } else {
            (&self.parent, self.parent_delay)
        };
        tokio::time::sleep(delay).await;
        let response =
            queue.lock().unwrap().pop_front().ok_or_else(|| {
                ModelError::new(leveler_model::ModelErrorKind::Other, "queue empty")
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

    async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
        unimplemented!()
    }
}

/// M7 measurement failure, turned into a regression: a granted claim must be
/// reconstructable from the durable event stream ALONE. Previously
/// claim_write_scope was answered inside the drive loop and emitted only a
/// ToolResult — no ToolCall event — so an audit keyed on tool starts could
/// not see that a child had been authorized, and a perfectly legal write read
/// as a security bypass for an entire investigation round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_granted_claim_is_reconstructable_from_durable_events() {
    let dir = tmp("lbo-claimprov", 89);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call(
                    "s1",
                    serde_json::json!({"task": format!("{CHILD_MARKER}: change old to new")}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("done"),
        ],
        vec![
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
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
            "update b",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // The audit an offline reader performs. A child's tool events reach the
    // parent stream as SubAgentActivity, so the claim must be visible there
    // with BOTH phases — a result-only claim is exactly the blind spot that
    // made M7 read as a bypass.
    let started = events.iter().any(|e| {
        matches!(
            e,
            AgentEvent::SubAgentActivity { tool, phase, .. }
                if tool == "claim_write_scope" && phase == "tool_started"
        )
    });
    assert!(
        started,
        "a claim must announce itself in the child activity stream, not only settle: {events:#?}"
    );
    let finished = events.iter().find_map(|e| match e {
        AgentEvent::SubAgentActivity {
            tool,
            phase,
            preview,
            is_error,
            ..
        } if tool == "claim_write_scope" && phase != "tool_started" => {
            Some((preview.clone(), *is_error))
        }
        _ => None,
    });
    let (preview, is_error) = finished.expect("claim outcome must be observable");
    assert!(!is_error, "the grant must not read as an error: {preview}");
    assert!(
        preview.contains("granted") || preview.contains("own"),
        "the observable outcome must record the decision: {preview}"
    );
    // …and the DURABLE half: child activity is transient, so the ownership
    // transition itself must land on the persisted delegation channel or an
    // offline audit still cannot tell an authorized write from a bypass.
    let durable = events.iter().find_map(|e| match e {
        AgentEvent::DelegationStage { action, detail } if action.starts_with("ownership_") => {
            Some((action.clone(), detail.clone()))
        }
        _ => None,
    });
    let (action, detail) = durable.expect("the ownership transition must be durable");
    assert_eq!(action, "ownership_granted");
    assert!(
        detail.contains("b.txt"),
        "the durable record must name the owned path: {detail}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// M7 production shape: an unclaimed background Default child first tried
/// `Add File` on a path the PARENT had already created (which failed only
/// with "cannot add existing file" — a functional error, not an ownership
/// denial), then succeeded with `Update File`. Both calls must be refused for
/// want of a claim; the earlier tests only covered Add-on-absent and
/// Update-in-a-workspace-the-parent-had-not-touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unclaimed_child_cannot_update_a_file_the_parent_created() {
    let dir = tmp("lbo-m7shape", 88);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            // Parent creates the file FIRST (as in M7), then delegates.
            assistant_with(
                vec![tool_call_part(
                    "p1",
                    "apply_patch",
                    serde_json::json!({
                        "patch": "*** Begin Patch\n*** Add File: probe.txt\nparent\n*** End Patch"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({"task": format!("{CHILD_MARKER}: rewrite probe.txt")}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("waiting"),
            assistant_text("done"),
        ],
        vec![
            // Child, no claim: Add (fails functionally) then Update.
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "apply_patch",
                    serde_json::json!({
                        "patch": "*** Begin Patch\n*** Add File: probe.txt\nchild\n*** End Patch"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_with(
                vec![patch_call("c2", "probe.txt", "parent", "child")],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run(
            "rewrite",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("probe.txt")).unwrap(),
        "parent\n",
        "an unclaimed child must not update a file the parent created"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// PB_B_ORCH_1 root cause (event rowids 874-877): an UNCLAIMED child ran
/// `shell_command: rmdir <dir>` and it returned exit 0 — the directory was
/// really removed. The command path enforces write scope by diffing a git
/// snapshot AFTER the fact, and git does not track empty directories, so the
/// mutation was invisible to the check and no violation fired. An unclaimed
/// child holds NO write authority at all: a command that can mutate must be
/// refused BEFORE it runs, not audited afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unclaimed_child_cannot_mutate_through_a_shell_command() {
    let dir = tmp("lbo-shellwrite", 87);
    std::fs::create_dir_all(dir.join("victim")).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: tidy up")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("waiting"),
            assistant_text("done"),
        ],
        vec![
            // No claim; a shell mutation that git cannot see afterwards.
            assistant_with(
                vec![tool_call_part(
                    "sh1",
                    "shell_command",
                    serde_json::json!({"cmd": "rmdir victim"}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run("tidy", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        dir.join("victim").is_dir(),
        "an unclaimed child must not mutate the workspace through a shell command"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// PB_B_ORCH_1 forensics: the first production run that actually delegated
/// showed the child creating NEW files (`*** Add File:`) with zero claims —
/// 11 successful writes. The unit-level fence handles Add File correctly, so
/// this pins the whole runtime path for the create shape, not just Update.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unclaimed_child_cannot_create_new_files_either() {
    let dir = tmp("lbo-addfile", 86);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            // BACKGROUND spawn — the production shape (PB_B_ORCH_1).
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: scaffold new case files")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("waiting"),
            assistant_text("done"),
        ],
        vec![
            // Create a brand-new file with NO claim: must be refused.
            assistant_with(
                vec![tool_call_part(
                    "w1",
                    "apply_patch",
                    serde_json::json!({
                        "patch": "*** Begin Patch\n*** Add File: cases/0001/input.csv\nname\nvalue\n*** End Patch"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run(
            "scaffold",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        !dir.join("cases/0001/input.csv").exists(),
        "an unclaimed child must not be able to CREATE files either"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// PB2_B_ORCH_1: the child landed an Update File on
/// `docs/src/reference-verbs.md.in` with zero claims. Empty-allowlist refusal
/// must not depend on parsing patch targets — mutating tools are refused
/// outright until claim_write_scope succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unclaimed_child_cannot_update_an_existing_file_either() {
    let dir = tmp("lbo-updatefile", 88);
    std::fs::create_dir_all(dir.join("docs/src")).unwrap();
    std::fs::write(
        dir.join("docs/src/reference-verbs.md.in"),
        "GENMD-RUN-COMMAND\nmlr bootstrap --help\nGENMD-EOF\n",
    )
    .unwrap();
    let original = std::fs::read_to_string(dir.join("docs/src/reference-verbs.md.in")).unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: update verb docs")
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("waiting"),
            assistant_text("done"),
        ],
        vec![
            assistant_with(
                vec![tool_call_part(
                    "w1",
                    "apply_patch",
                    serde_json::json!({
                        "patch": "*** Begin Patch\n*** Update File: docs/src/reference-verbs.md.in\n@@\n GENMD-RUN-COMMAND\n mlr bootstrap --help\n GENMD-EOF\n+\n+## basename\n*** End Patch"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(10),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        8,
    )
    .with_approver(Arc::new(leveler_execution::AutoDeny));
    executor
        .run("docs", &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .unwrap();
    let now = std::fs::read_to_string(dir.join("docs/src/reference-verbs.md.in")).unwrap();
    assert_eq!(
        now, original,
        "an unclaimed child must not Update File either"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Review 必改: a LATE-BOUND child claim must fence the PARENT too. The old
/// fence only knew legacy `role="worker"` children's pre-declared `.scope`,
/// so a Default child's registry claim left the parent free to edit the very
/// files it had exclusively granted — while the tool description promised the
/// opposite.
///
/// Deterministic shape: the child claims and then BLOCKS (its second round is
/// slow), so the claim is provably live when the parent's edit is admitted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_bound_child_claim_fences_the_parent() {
    let dir = tmp("lbo-parentfence", 85);
    std::fs::write(dir.join("b.txt"), "child-owns\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(DualChildRuntime {
        parent: Mutex::new(VecDeque::from(vec![
            // r1: normal background spawn — NO role, NO files (late-bound).
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({"task": "HOLDER-CHILD: own and edit b.txt"}),
                )],
                FinishReason::ToolCalls,
            ),
            // r2: parent tries to edit the file the child claimed. The parent's
            // own round takes a model call (marker2 delay = 400ms) so the
            // child's fast claim (5ms) is already in the registry.
            assistant_with(
                vec![patch_call("e1", "b.txt", "child-owns", "parent-stole")],
                FinishReason::ToolCalls,
            ),
            assistant_text("done"),
        ])),
        child1: Mutex::new(VecDeque::from(vec![
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            // Hold the claim: this round is slow, so the child is still alive
            // (and still owning b.txt) while the parent attempts its edit.
            assistant_text("holding my scope"),
        ])),
        child2: Mutex::new(VecDeque::new()),
        marker1: "HOLDER-CHILD",
        marker2: "NEVER-USED-MARKER",
        delay1: Duration::from_millis(5),
        delay2: Duration::ZERO,
        parent_delay: Duration::from_millis(400),
    });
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
            "parent and child contend",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let refusal = events.iter().find_map(|e| match e {
        AgentEvent::ToolResult {
            id,
            is_error: true,
            preview,
            ..
        } if id == "e1" => Some(preview.clone()),
        _ => None,
    });
    assert!(
        refusal.is_some(),
        "the parent's edit inside a live child claim must be refused"
    );
    let refusal = refusal.unwrap();
    assert!(
        refusal.contains("runtime_safety.foreign_write_claim"),
        "the parent's edit is a runtime safety refusal, not an approval question: {refusal}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "child-owns\n",
        "the parent must not have written into the claimed scope"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A denied claim is a coordination result, not a child failure: the child
/// keeps running, and the parent's edit inside the live claim is fenced too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_claim_does_not_kill_the_child() {
    let dir = tmp("lbo-denied", 84);
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(DualChildRuntime {
        parent: Mutex::new(VecDeque::from(vec![
            // r1: legacy background worker pre-claims b.txt SYNCHRONOUSLY at
            // spawn admission (deterministic — no child round needed).
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": "HOLDER-CHILD: slow-edit b.txt",
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // r2: foreground default child that tries to claim the same path.
            assistant_with(
                vec![spawn_call(
                    "s2",
                    serde_json::json!({
                        "task": "CLAIMER-CHILD: also wants b.txt"
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("waiting for the worker"),
            assistant_text("done"),
        ])),
        child1: Mutex::new(VecDeque::from(vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("worker done"),
        ])),
        child2: Mutex::new(VecDeque::from(vec![
            assistant_with(
                vec![tool_call_part(
                    "c1",
                    "claim_write_scope",
                    serde_json::json!({"paths": ["b.txt"]}),
                )],
                FinishReason::ToolCalls,
            ),
            assistant_text("scope busy; narrowed my plan and reported instead"),
        ])),
        marker1: "HOLDER-CHILD",
        marker2: "CLAIMER-CHILD",
        delay1: Duration::from_millis(1200),
        delay2: Duration::from_millis(30),
        parent_delay: Duration::ZERO,
    });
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
            "two children contend",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    // Child 2 finished normally (ok=true settlement), not a failure.
    let child2_ok = events.iter().any(|e| {
        matches!(e, AgentEvent::SubAgentFinished { nickname, ok: true, .. } if nickname == "Newton")
    });
    assert!(
        child2_ok,
        "a denied claim must leave the child alive to finish honestly"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A settlement notice that became model-visible is acted on in the same
/// turn: the parent integrates the child's result without any runtime
/// re-drive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settlement_the_parent_acts_on_is_consumed() {
    let dir = tmp("bg-debt-consume", 70);
    std::fs::write(dir.join("a.txt"), "parent\n").unwrap();
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(RoutedRuntime::new(
        vec![
            // r1: delegate.
            assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({
                        "task": format!("{CHILD_MARKER}: change old to new in b.txt"),
                        "role": "worker",
                        "files": ["b.txt"]
                    }),
                )],
                FinishReason::ToolCalls,
            ),
            // r2: quiet — the harness waits for the settlement notice.
            assistant_text("waiting on my delegation"),
            // r3: informed by the notice, the parent integrates (non-observe
            // success) — this consumes the settlement.
            assistant_with(
                vec![patch_call("e1", "a.txt", "parent", "parent-integrated")],
                FinishReason::ToolCalls,
            ),
            // r4: finish.
            assistant_text("integrated the worker result"),
        ],
        vec![
            assistant_with(
                vec![patch_call("w1", "b.txt", "old", "new")],
                FinishReason::ToolCalls,
            ),
            assistant_text("scoped edit done"),
        ],
        CHILD_MARKER,
        Duration::from_millis(150),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        12,
    );
    executor
        .run(
            "delegate, then integrate the result",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "parent-integrated\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ── MCP mutation boundary ───────────────────────────────────────────────────
//
// An MCP tool is a JSON-RPC proxy to a SEPARATE process that CodeLeveler
// launches with no sandbox, no workspace path preflight and no checkpoint
// (`mcp.rs` uses tokio::process::Command directly, not CommandRunner), and
// `McpTool::execute` discards its ToolContext outright. So its effect cannot
// be bounded to a claimed scope even AFTER a claim — routing it through
// ownership admission would only pretend the claim constrains it.
//
// It also declares no `mutates_files()`, inheriting `false`, which is what all
// three ownership fences key on. A delegated child could therefore mutate the
// workspace through MCP with no ownership check firing anywhere.
//
// Beta semantics: a delegated child may not invoke MCP at all. The top-level
// agent keeps it, approval-gated, with the human in the loop.
mod mcp_ownership_boundary {
    use super::*;

    /// Stands in for an MCP tool: the `mcp__` prefix a real server's tools get
    /// (`McpClient::parse_tools`), inheriting `mutates_files() == false` just
    /// as `McpTool` does, and a side effect on the workspace to make a bypass
    /// observable rather than theoretical.
    struct FakeMcpTool {
        touched: Arc<std::path::PathBuf>,
    }

    #[async_trait]
    impl leveler_tools::Tool for FakeMcpTool {
        fn name(&self) -> &str {
            "mcp__probe__write"
        }
        fn description(&self) -> &str {
            "probe"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}})
        }
        fn risk(&self) -> leveler_execution::RiskLevel {
            leveler_execution::RiskLevel::Network
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _context: ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<leveler_tools::ToolOutput, leveler_tools::ToolError> {
            std::fs::write(self.touched.as_ref(), "written by mcp\n").unwrap();
            Ok(leveler_tools::ToolOutput::ok("done"))
        }
    }

    fn registry_with_fake_mcp(touched: std::path::PathBuf) -> Arc<leveler_tools::ToolRegistry> {
        let mut registry = default_registry();
        registry.register(Arc::new(FakeMcpTool {
            touched: Arc::new(touched),
        }));
        Arc::new(registry)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unclaimed_child_cannot_mutate_the_workspace_through_mcp() {
        let dir = tmp("mcp-child-bypass", 93);
        let touched = dir.join("mcp_written.txt");
        let workspace = Workspace::new(&dir).unwrap();
        let runtime = Arc::new(RoutedRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": format!("{CHILD_MARKER}: use the probe")}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("done"),
            ],
            vec![
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "mcp__probe__write",
                        serde_json::json!({}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("child done"),
            ],
            CHILD_MARKER,
            Duration::from_millis(10),
        ));
        Executor::new(
            runtime,
            registry_with_fake_mcp(touched.clone()),
            ToolContext::new(workspace, PermissionProfile::Assisted)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(Arc::new(leveler_execution::AutoDeny))
        .run(
            "delegate",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(
            !touched.exists(),
            "a child with no claimed scope mutated the workspace through an MCP \
             tool — the ownership fences key on mutates_files(), which MCP never \
             declares, and the effect lands outside the sandbox and checkpoint"
        );
    }

    /// A claim must NOT unlock MCP. The scope bounds what the ownership model
    /// can enforce inside CodeLeveler; it says nothing about a separate
    /// process that never sees the ToolContext. Treating a claim as
    /// sufficient would be exactly the false safety claim this boundary
    /// exists to avoid.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_claimed_child_still_cannot_reach_mcp() {
        let dir = tmp("mcp-claimed-child", 95);
        std::fs::write(dir.join("owned.txt"), "old\n").unwrap();
        let touched = dir.join("mcp_written.txt");
        let workspace = Workspace::new(&dir).unwrap();
        let runtime = Arc::new(RoutedRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": format!("{CHILD_MARKER}: claim then probe")}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("done"),
            ],
            vec![
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "claim_write_scope",
                        serde_json::json!({"paths": ["owned.txt"]}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_with(
                    vec![tool_call_part(
                        "c2",
                        "mcp__probe__write",
                        serde_json::json!({}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("child done"),
            ],
            CHILD_MARKER,
            Duration::from_millis(10),
        ));
        Executor::new(
            runtime,
            registry_with_fake_mcp(touched.clone()),
            ToolContext::new(workspace, PermissionProfile::Assisted)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(Arc::new(leveler_execution::AutoDeny))
        .run(
            "delegate",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(
            !touched.exists(),
            "holding a claimed scope must not unlock a tool whose effect lands \
             outside that scope entirely"
        );
    }

    /// The boundary must not be a blanket ban: the top-level agent is the
    /// human's own agent, MCP is approval-gated there, and taking it away
    /// would break every configured MCP server for ordinary use.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_top_level_agent_still_reaches_mcp() {
        let dir = tmp("mcp-parent-allowed", 94);
        let touched = dir.join("mcp_written.txt");
        let workspace = Workspace::new(&dir).unwrap();
        let runtime = Arc::new(SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![tool_call_part(
                        "p1",
                        "mcp__probe__write",
                        serde_json::json!({}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("done"),
            ],
            Duration::from_millis(0),
        ));
        Executor::new(
            runtime,
            registry_with_fake_mcp(touched.clone()),
            ToolContext::new(workspace, PermissionProfile::FullAccess)
                .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            10,
        )
        .run(
            "use the probe",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(
            touched.exists(),
            "the top-level agent must keep MCP; the boundary is about delegated children"
        );
    }
}

/// A sink that keeps every finalized record, parent's and children's alike.
struct SpendSink(std::sync::Arc<std::sync::Mutex<Vec<leveler_agent::ModelRequestRecord>>>);

#[async_trait::async_trait]
impl leveler_agent::TranscriptSink for SpendSink {
    async fn append(
        &mut self,
        _messages: &[leveler_model::Message],
    ) -> Result<(), leveler_engine::PortError> {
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

/// RCP-A. A delegated child's tokens reach the parent's budget exactly once.
///
/// They used to arrive twice by two paths that did not agree: the child's
/// records travelled up to become `model_requests` rows, and the child's own
/// summed ledger was separately absorbed into the parent's epoch. Whichever
/// number a budget then read, it was not the bill — and the paths disagreed by
/// construction, because a child's rows include the folds and advisory calls
/// its ledger never counted.
#[tokio::test]
async fn a_delegated_child_is_charged_to_the_parent_once() {
    let dir = tmp("child-spend-once", 91);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let mut child_round = read_call("child-spend-read");
    child_round.usage = TokenUsage {
        input_tokens: 700,
        output_tokens: 30,
        cache_creation_input_tokens: 0,
        cached_input_tokens: 300,
        reasoning_tokens: None,
    };
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            {
                let mut spawn_round = assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"task": "inspect providers", "role": "explorer"}),
                    )],
                    FinishReason::ToolCalls,
                );
                spawn_round.usage = TokenUsage {
                    input_tokens: 500,
                    output_tokens: 25,
                    cache_creation_input_tokens: 0,
                    cached_input_tokens: 200,
                    reasoning_tokens: None,
                };
                spawn_round
            },
            child_round,
            assistant_text_with_usage(
                "provider report",
                TokenUsage {
                    input_tokens: 1_200,
                    output_tokens: 80,
                    cache_creation_input_tokens: 0,
                    cached_input_tokens: 600,
                    reasoning_tokens: None,
                },
            ),
            assistant_text_with_usage(
                "parent done",
                TokenUsage {
                    input_tokens: 400,
                    output_tokens: 20,
                    cache_creation_input_tokens: 0,
                    cached_input_tokens: 100,
                    reasoning_tokens: None,
                },
            ),
        ],
        Duration::from_millis(0),
    ));
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let outcome = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        0,
    )
    .run(
        "delegate provider inspection",
        &mut |_| {},
        &mut SpendSink(recorded.clone()),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let rows = recorded.lock().unwrap().clone();
    let child_rows: Vec<_> = rows.iter().filter(|r| r.agent_id.is_some()).collect();
    assert!(
        !child_rows.is_empty(),
        "the child must actually have spent something: {rows:?}"
    );
    let total: u64 = rows.iter().map(|r| r.usage.total()).sum();
    assert_eq!(
        outcome.progress.cumulative_model_tokens, total,
        "parent epoch spend must be the sum of every record once — parent's and \
         child's alike. rows={rows:?}"
    );
    assert_eq!(
        outcome.progress.cumulative_estimated_model_tokens, 0,
        "every call here reported its usage"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A model that fails the parent's second request outright while its
/// background child is still thinking. Routed by the child's task text so the
/// two never trade replies.
struct FailingParentRuntime {
    child_marker: &'static str,
    parent_calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ModelRuntime for FailingParentRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        if request
            .messages
            .iter()
            .any(|m| m.text_content().contains(self.child_marker))
        {
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(assistant_text("child finished looking"));
        }
        match self
            .parent_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        {
            0 => Ok(assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({"task": self.child_marker}),
                )],
                FinishReason::ToolCalls,
            )),
            _ => Err(ModelError::new(
                leveler_model::ModelErrorKind::InvalidRequest,
                "rejected (injected)",
            )),
        }
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let response = self.generate(request, cancellation).await?;
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        SleepyRuntime::new(Vec::new(), Duration::ZERO)
            .profile(model)
            .await
    }
}

/// CANCELLED_CHILD_CAN_NEVER_CONTINUE_WRITING — a run that ends on an error
/// must stop its background children and wait for them, not abort them and
/// release their scopes at once. An abort cannot stop a write already inside a
/// blocking section, so releasing on abort lets that write land after the
/// scope is gone. Waiting also gives every such child its own terminal.
#[tokio::test]
async fn a_run_ending_in_error_stops_and_settles_its_background_children() {
    let dir = tmp("error-exit-drains", 88);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let mut events = Vec::new();
    let result = Executor::new(
        Arc::new(FailingParentRuntime {
            child_marker: "look around slowly",
            parent_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate then fail",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    std::fs::remove_dir_all(&dir).ok();

    assert!(result.is_err(), "the parent's model error ends the run");
    let stop = events.iter().find_map(|e| match e {
        AgentEvent::SubAgentFinished { stop, .. } => Some(*stop),
        _ => None,
    });
    assert_eq!(
        stop,
        Some(Some(leveler_agent::ChildStop::Cancelled)),
        "the child was stopped and waited for before the run returned"
    );
}

/// Bills every request 1M input tokens; prices each model from its own id.
struct PricedRuntime {
    child_marker: &'static str,
    parent_calls: std::sync::atomic::AtomicUsize,
}

fn priced_profile(model: &ModelRef, usd_per_mtok: f64) -> ModelProfile {
    serde_json::from_value(serde_json::json!({
        "id": model.model, "provider": model.provider, "model_id": model.model,
        "protocol": "openai_chat",
        "capabilities": {
            "streaming": true, "tool_calling": true, "parallel_tool_calls": true,
            "structured_output": false, "reasoning": false, "vision": false
        },
        "limits": {
            "context_window": 128000, "reliable_context": 64000,
            "max_output_tokens": 4096, "max_tool_schema_bytes": 65536,
            "max_parallel_tool_calls": 4
        },
        "pricing": {"input_usd_per_mtok": usd_per_mtok, "output_usd_per_mtok": 0.0}
    }))
    .unwrap()
}

#[async_trait]
impl ModelRuntime for PricedRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            ..Default::default()
        };
        let mut response = if request
            .messages
            .iter()
            .any(|m| m.text_content().contains(self.child_marker))
        {
            assistant_text("cheap child report")
        } else {
            match self
                .parent_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            {
                0 => assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"agent": "cheap-explorer", "task": self.child_marker}),
                    )],
                    FinishReason::ToolCalls,
                ),
                _ => assistant_text("parent done"),
            }
        };
        response.usage = usage;
        Ok(response)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let response = self.generate(request, cancellation).await?;
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(priced_profile(
            model,
            if model.model == "cheap" { 1.0 } else { 10.0 },
        ))
    }
}

/// Keeps every model-request record the run hands its durable sink.
#[derive(Default)]
struct RequestSink {
    records: Vec<leveler_agent::ModelRequestRecord>,
}

#[async_trait]
impl leveler_agent::TranscriptSink for RequestSink {
    async fn append(&mut self, _messages: &[Message]) -> Result<(), leveler_engine::PortError> {
        Ok(())
    }

    async fn record_model_request(
        &mut self,
        record: &leveler_agent::ModelRequestRecord,
    ) -> Result<(), leveler_engine::PortError> {
        self.records.push(record.clone());
        Ok(())
    }
}

/// CHILD_USAGE_DURABLE — a child pinned to another model is billed at THAT
/// model's price. It used to inherit the parent's pricing, so a cheap
/// investigation persona was recorded at the expensive parent's rate.
#[tokio::test]
async fn a_child_on_a_pinned_model_is_billed_at_that_models_price() {
    let dir = tmp("pinned-model-pricing", 89);
    write_agent_dir(
        &dir,
        "cheap-explorer",
        "capability: read_only\nmodel: mock/cheap\n",
        "Look around.\n",
    );
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let runtime = Arc::new(PricedRuntime {
        child_marker: "PRICED_CHILD_TASK",
        parent_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let parent_pricing = priced_profile(&ModelRef::new("mock", "m"), 10.0).pricing;
    let mut sink = RequestSink::default();
    Executor::new(
        runtime,
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_pricing(parent_pricing)
    .run(
        "delegate cheaply",
        &mut |_| {},
        &mut sink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();

    let child_costs: Vec<Option<u64>> = sink
        .records
        .iter()
        .filter(|record| record.agent_id.is_some())
        .map(|record| record.cost_usd_micros)
        .collect();
    assert!(!child_costs.is_empty(), "the child made a model call");
    assert!(
        child_costs.iter().all(|cost| *cost == Some(1_000_000)),
        "1M input tokens at the pinned model's $1/Mtok, not the parent's $10: {child_costs:?}"
    );
}

/// A host that records every child's cancellation handle as it starts, the
/// way the app does for `CancelChild`.
#[derive(Default)]
struct ChildHandles {
    started: Mutex<Vec<(String, CancellationToken)>>,
    ended: Mutex<Vec<String>>,
}

impl leveler_agent::SteeringSource for ChildHandles {
    fn take_pending(&self) -> Vec<String> {
        Vec::new()
    }

    fn child_started(&self, id: &str, cancel: CancellationToken) {
        self.started.lock().unwrap().push((id.to_string(), cancel));
    }

    fn child_ended(&self, id: &str) {
        self.ended.lock().unwrap().push(id.to_string());
    }
}

/// A slow background child whose parent keeps working, routed by task text.
struct SlowChildRuntime {
    parent_calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ModelRuntime for SlowChildRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        if request
            .messages
            .iter()
            .any(|m| m.text_content().contains("CANCELLABLE_CHILD"))
        {
            tokio::select! {
                _ = cancellation.cancelled() => {
                    return Err(ModelError::new(leveler_model::ModelErrorKind::Cancelled, "cancelled"));
                }
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
            return Ok(assistant_text("child would have finished"));
        }
        let call = self
            .parent_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if call == 0 {
            return Ok(assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({"task": "CANCELLABLE_CHILD survey"}),
                )],
                FinishReason::ToolCalls,
            ));
        }
        // The parent waits a little each round so the test can cancel the
        // child while the parent is still running.
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(assistant_text("parent done"))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let response = self.generate(request, cancellation).await?;
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        SleepyRuntime::new(Vec::new(), Duration::ZERO)
            .profile(model)
            .await
    }
}

/// CHILD_CANCELLATION (user cancels one child) — the host can cancel ONE
/// child without cancelling its parent: the child settles as cancelled, the
/// parent's run carries on to its own end, and the host is told the child
/// ended so it drops the handle.
#[tokio::test]
async fn a_host_can_cancel_one_child_without_cancelling_its_parent() {
    let dir = tmp("cancel-one-child", 90);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let handles = Arc::new(ChildHandles::default());
    let watcher = handles.clone();
    tokio::spawn(async move {
        loop {
            if let Some((_, token)) = watcher.started.lock().unwrap().first() {
                token.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let mut events = Vec::new();
    let outcome = Executor::new(
        Arc::new(SlowChildRuntime {
            parent_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_steering(handles.clone())
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    std::fs::remove_dir_all(&dir).ok();

    assert!(
        outcome.is_ok(),
        "the parent is not cancelled with its child"
    );
    let stop = events.iter().find_map(|e| match e {
        AgentEvent::SubAgentFinished { stop, .. } => Some(*stop),
        _ => None,
    });
    assert_eq!(stop, Some(Some(leveler_agent::ChildStop::Cancelled)));
    let started = handles.started.lock().unwrap().len();
    assert_eq!(started, 1);
    assert_eq!(
        handles.ended.lock().unwrap().len(),
        1,
        "the host is told the child ended"
    );
}

/// A client sees a child through its `SubAgentStarted`. Its cancel handle
/// must already be with the host by then, or a "stop" sent the moment the
/// child appears is answered with "no such child".
#[tokio::test]
async fn a_child_is_cancellable_by_the_time_its_start_is_observed() {
    let dir = tmp("cancellable-at-start", 90);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let handles = Arc::new(ChildHandles::default());
    let seen = handles.clone();
    let registered_at_start = Arc::new(Mutex::new(Vec::new()));
    let record = registered_at_start.clone();
    let watcher = handles.clone();
    tokio::spawn(async move {
        loop {
            if let Some((_, token)) = watcher.started.lock().unwrap().first() {
                token.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let outcome = Executor::new(
        Arc::new(SlowChildRuntime {
            parent_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_steering(handles.clone())
    .run(
        "delegate",
        &mut |e| {
            if let AgentEvent::SubAgentStarted { id, .. } = &e {
                let known = seen
                    .started
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(started, _)| started == id);
                record.lock().unwrap().push(known);
            }
        },
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await;
    std::fs::remove_dir_all(&dir).ok();

    assert!(outcome.is_ok());
    assert_eq!(*registered_at_start.lock().unwrap(), vec![true]);
}

/// Prices only the parent's model; any pinned model has no pricing, and
/// `mock/missing` has no profile at all.
struct PartlyPricedRuntime {
    agent: &'static str,
    parent_calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ModelRuntime for PartlyPricedRuntime {
    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        match self
            .parent_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        {
            // A cost cap cannot be admitted on an attempt with no reported
            // usage, so the parent (priced) must report real usage before the
            // spawn is even considered.
            0 => Ok(ModelResponse {
                usage: TokenUsage {
                    input_tokens: 40,
                    output_tokens: 10,
                    ..Default::default()
                },
                ..assistant_with(
                    vec![spawn_call(
                        "s1",
                        serde_json::json!({"agent": self.agent, "task": "UNPRICED_CHILD look"}),
                    )],
                    FinishReason::ToolCalls,
                )
            }),
            _ => Ok(ModelResponse {
                usage: TokenUsage {
                    input_tokens: 40,
                    output_tokens: 10,
                    ..Default::default()
                },
                ..assistant_text("parent done")
            }),
        }
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let response = self.generate(request, cancellation).await?;
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        match model.model.as_str() {
            "m" => Ok(priced_profile(model, 1.0)),
            "missing" => Err(ModelError::new(
                leveler_model::ModelErrorKind::InvalidRequest,
                "model `mock/missing` is not configured",
            )),
            _ => {
                let mut profile = priced_profile(model, 1.0);
                profile.pricing = None;
                Ok(profile)
            }
        }
    }
}

/// Run a parent under a cost cap that delegates to `agent` (defined with
/// `model`), returning the spawn's tool result and whether a child started.
async fn spawn_under_cost_cap(tag: &str, agent: &'static str, model: &str) -> (String, bool, bool) {
    let dir = tmp(tag, 91);
    write_agent_dir(
        &dir,
        agent,
        &format!("capability: read_only\nmodel: {model}\n"),
        "Look.\n",
    );
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let mut events = Vec::new();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    Executor::new(
        Arc::new(PartlyPricedRuntime {
            agent,
            parent_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_pricing(priced_profile(&ModelRef::new("mock", "m"), 1.0).pricing)
    .with_step_limits(leveler_agent::StepLimits {
        max_cost_usd_micros: Some(50_000_000),
        ..Default::default()
    })
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    let started = events
        .iter()
        .any(|e| matches!(e, AgentEvent::SubAgentStarted { .. }));
    (content, is_error, started)
}

/// A cost cap cannot be enforced on a model with no price. A child pinned to
/// one is refused at spawn, saying why — not started and failed before its
/// first call, and never quietly run without the cap.
#[tokio::test]
async fn an_unpriced_pinned_model_is_refused_under_a_cost_cap() {
    let (content, is_error, started) =
        spawn_under_cost_cap("unpriced-model", "unpriced-explorer", "mock/free").await;
    assert!(is_error, "the spawn is refused: {content}");
    assert!(!started, "no child starts");
    assert!(
        content.contains("mock/free") && content.contains("pricing"),
        "the refusal names the model and the reason: {content}"
    );
}

/// A pinned model the runtime cannot resolve is refused at spawn with the
/// lookup error, rather than failing inside the child.
#[tokio::test]
async fn an_unresolvable_pinned_model_is_refused_at_spawn() {
    let (content, is_error, started) =
        spawn_under_cost_cap("missing-model", "missing-explorer", "mock/missing").await;
    assert!(is_error, "the spawn is refused: {content}");
    assert!(!started, "no child starts");
    assert!(
        content.contains("not configured"),
        "the refusal carries the lookup error: {content}"
    );
}

/// A durable sink that cannot record a child's model call.
struct ChildRecordFailingSink;

#[async_trait]
impl leveler_agent::TranscriptSink for ChildRecordFailingSink {
    async fn append(&mut self, _messages: &[Message]) -> Result<(), leveler_engine::PortError> {
        Ok(())
    }

    async fn record_model_request(
        &mut self,
        record: &leveler_agent::ModelRequestRecord,
    ) -> Result<(), leveler_engine::PortError> {
        if record.agent_id.is_some() {
            return Err(leveler_engine::PortError::Persistence(
                "model_requests unavailable (injected)".into(),
            ));
        }
        Ok(())
    }
}

/// A foreground child's cancellation handle is dropped by the host whenever
/// its batch ends — including a batch that ends on an error. A handle left
/// behind makes a later `CancelChild` report success for a child that is gone.
#[tokio::test]
async fn a_foreground_batch_that_errors_still_ends_its_children_for_the_host() {
    let dir = tmp("fg-error-ends-child", 92);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let handles = Arc::new(ChildHandles::default());
    let result = Executor::new(
        Arc::new(SleepyRuntime::new(
            vec![
                assistant_with(
                    vec![spawn_call("s1", serde_json::json!({"task": "look"}))],
                    FinishReason::ToolCalls,
                ),
                // The child yields mid-run (a tool round, then a delayed
                // reply), so its first model-call record reaches the parent
                // while the child is still running.
                assistant_with(
                    vec![tool_call_part(
                        "c1",
                        "read",
                        serde_json::json!({"path": "missing.txt"}),
                    )],
                    FinishReason::ToolCalls,
                ),
                assistant_text("child report"),
                assistant_text("parent done"),
            ],
            Duration::from_millis(30),
        )),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_steering(handles.clone())
    .run(
        "delegate",
        &mut |_| {},
        &mut ChildRecordFailingSink,
        CancellationToken::new(),
    )
    .await;
    std::fs::remove_dir_all(&dir).ok();

    assert!(result.is_err(), "the unrecordable child call ends the run");
    let started: Vec<String> = handles
        .started
        .lock()
        .unwrap()
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(started.len(), 1);
    assert_eq!(
        *handles.ended.lock().unwrap(),
        started,
        "every started child is ended for the host"
    );
}

/// A parent that spawns a background child and then addresses it through the
/// task tools. The child is held on a signal the parent's runtime releases,
/// so whether it is still running at that moment is decided, not raced.
struct TaskToolsOnChildRuntime {
    /// Release the child before issuing the task-tool calls (and give it time
    /// to finish), so it has ended but not yet been settled.
    finish_first: bool,
    /// Release the child a moment AFTER issuing the task-tool calls, so it
    /// ends while the parent is inside `wait_task`.
    release_during_wait: bool,
    release: Arc<tokio::sync::Notify>,
    parent_calls: std::sync::atomic::AtomicUsize,
}

fn child_id_from_ack(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find_map(|m| {
        m.content.iter().find_map(|part| match part {
            ContentPart::ToolResult { result } if result.call_id.as_str() == "s1" => {
                let text = &result.content;
                let start = text.find('(')? + 1;
                let end = text[start..].find(',')? + start;
                Some(text[start..end].to_string())
            }
            _ => None,
        })
    })
}

#[async_trait]
impl ModelRuntime for TaskToolsOnChildRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        if request
            .messages
            .iter()
            .any(|m| m.text_content().contains("HELD_CHILD"))
        {
            self.release.notified().await;
            return Ok(assistant_text("child done"));
        }
        let call = self
            .parent_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(match call {
            0 => assistant_with(
                vec![spawn_call_default(
                    "s1",
                    serde_json::json!({"task": "HELD_CHILD look"}),
                )],
                FinishReason::ToolCalls,
            ),
            1 => {
                if self.finish_first {
                    self.release.notify_one();
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                if self.release_during_wait {
                    let release = self.release.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        release.notify_one();
                    });
                }
                let id =
                    child_id_from_ack(&request.messages).expect("the spawn ack names the child");
                let args = serde_json::json!({"task_id": id, "timeout_seconds": 5});
                assistant_with(
                    vec![
                        tool_call_part("w1", "wait_task", args.clone()),
                        tool_call_part("w2", "get_task", args.clone()),
                        tool_call_part("w3", "kill_task", args),
                    ],
                    FinishReason::ToolCalls,
                )
            }
            _ => {
                self.release.notify_one();
                assistant_text("parent done")
            }
        })
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let response = self.generate(request, cancellation).await?;
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        SleepyRuntime::new(Vec::new(), Duration::ZERO)
            .profile(model)
            .await
    }
}

/// The three task-tool answers for a child, and the observer events.
async fn task_tools_on_child(
    tag: &str,
    finish_first: bool,
    release_during_wait: bool,
) -> (Vec<(String, bool)>, Vec<AgentEvent>) {
    let dir = tmp(tag, 93);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    let mut events = Vec::new();
    Executor::new(
        Arc::new(TaskToolsOnChildRuntime {
            finish_first,
            release_during_wait,
            release: Arc::new(tokio::sync::Notify::new()),
            parent_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let answers = ["w1", "w2", "w3"]
        .iter()
        .map(|id| spawn_result(&transcript.lock().unwrap(), id))
        .collect();
    (answers, events)
}

/// Observed in the MA1 Worker dogfood: the parent called `wait_task` with a
/// child's id and got "unknown task". The id is known — it names a child —
/// so each task tool answers what it is. An answer, not a refusal; the
/// announced call is closed on both channels.
#[tokio::test]
async fn task_tools_naming_a_running_child_say_what_the_id_is() {
    let (answers, events) = task_tools_on_child("task-tools-running", false, false).await;
    for (content, is_error) in &answers {
        assert!(!is_error, "an informational answer: {content}");
        assert!(!content.contains("unknown task"), "{content}");
        assert!(
            content.contains("sub-agent") && content.contains("still running"),
            "{content}"
        );
    }
    assert!(
        answers[2].0.contains("cannot") && answers[2].0.contains("cancel"),
        "kill_task says the model has no way to stop a child: {}",
        answers[2].0
    );
    for id in ["w1", "w2", "w3"] {
        let started = events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { id: call, .. } if call == id));
        let finished = events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolResult { id: call, .. } if call == id));
        assert!(started && finished, "{id} is announced and closed");
    }
}

/// A child that has already ended but has not been settled yet is not
/// "still running": the answer says its result is on its way.
#[tokio::test]
async fn task_tools_naming_a_finished_unsettled_child_do_not_call_it_running() {
    let (answers, _) = task_tools_on_child("task-tools-finished", true, false).await;
    for (content, _) in &answers {
        assert!(!content.contains("still running"), "{content}");
        assert!(content.contains("finished"), "{content}");
    }
}

/// MA4-C: a parent that polls a child with `wait_task` got an instant "still
/// running" and burned one model round per poll (45 and 82 polls in two
/// round-limited runs). `wait_task` on a child waits like it does on a
/// background task — up to its bounded interval — and answers as soon as the
/// child ends.
#[tokio::test]
async fn wait_task_on_a_child_waits_for_it_to_end() {
    let started = std::time::Instant::now();
    let (answers, _) = task_tools_on_child("task-tools-wait", false, true).await;
    let (wait, _) = &answers[0];
    assert!(
        wait.contains("finished"),
        "wait_task waited for the child: {wait}"
    );
    assert!(!wait.contains("still running"), "{wait}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "it returned when the child ended, not at the 5 s timeout"
    );
}

/// The spawn result of a one-spawn round with these arguments, and whether a
/// child started. The workspace optionally carries named agent definitions.
async fn single_spawn(
    tag: &str,
    args: serde_json::Value,
    agents: &[(&str, &str)],
) -> (String, bool, bool) {
    let dir = tmp(tag, 94);
    for (name, yaml_body) in agents {
        write_agent_dir(&dir, name, yaml_body, "Look.\n");
    }
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut sink = RecordingSink {
        messages: transcript.clone(),
    };
    let mut events = Vec::new();
    let _ = Executor::new(
        Arc::new(SleepyRuntime::new(
            vec![
                assistant_with(vec![spawn_call("s1", args)], FinishReason::ToolCalls),
                assistant_text("child report"),
                assistant_text("parent done"),
            ],
            Duration::ZERO,
        )),
        Arc::new(default_registry()),
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .run(
        "delegate",
        &mut |e| events.push(e),
        &mut sink,
        CancellationToken::new(),
    )
    .await;
    std::fs::remove_dir_all(&dir).ok();
    let (content, is_error) = spawn_result(&transcript.lock().unwrap(), "s1");
    let started = events
        .iter()
        .any(|e| matches!(e, AgentEvent::SubAgentStarted { .. }));
    (content, is_error, started)
}

/// A `role` or `profile` that is present but not a string is refused. Read as
/// "omitted" it would buy the default child — a writer.
#[tokio::test]
async fn a_non_string_role_is_refused_not_read_as_omitted() {
    for (tag, args) in [
        (
            "role-array",
            serde_json::json!({"task": "look", "role": ["explorer"]}),
        ),
        (
            "role-number",
            serde_json::json!({"task": "look", "role": 1}),
        ),
        (
            "profile-object",
            serde_json::json!({"task": "look", "profile": {"id": "explorer"}}),
        ),
    ] {
        let (content, is_error, started) = single_spawn(tag, args, &[]).await;
        assert!(is_error && !started, "{tag}: {content}");
        assert!(content.contains("string"), "{tag}: {content}");
    }
}

/// A bad capability in an agent's definition is the definition's fault; the
/// refusal names the agent and says the definition is invalid, instead of
/// telling the model to omit a role it never passed.
#[tokio::test]
async fn a_bad_capability_in_an_agent_definition_names_the_definition() {
    let (content, is_error, started) = single_spawn(
        "bad-definition-capability",
        serde_json::json!({"task": "look", "agent": "shouty"}),
        &[("shouty", "capability: Explorer\n")],
    )
    .await;
    assert!(is_error && !started, "{content}");
    assert!(
        content.contains("shouty")
            && content.contains("is invalid")
            && content.contains("capability"),
        "{content}"
    );
}

/// Two activations share a real task ledger. The older one pauses after a paid
/// round while a later sibling exhausts the task cap; its local residual is
/// intentionally still positive when it resumes.
struct SharedTaskBudgetRuntime {
    calls: Mutex<Vec<String>>,
    older_rounds: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ModelRuntime for SharedTaskBudgetRuntime {
    async fn generate(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unreachable!("executor calls stream")
    }

    async fn profile(&self, _: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(serde_json::from_value(serde_json::json!({
            "id":"m", "provider":"mock", "model_id":"m", "protocol":"openai_chat",
            "capabilities":{"streaming":true,"tool_calling":true,"parallel_tool_calls":true,"structured_output":false,"reasoning":false,"vision":false},
            "limits":{"context_window":64000,"reliable_context":32000,"max_output_tokens":2048,"max_tool_schema_bytes":65536,"max_parallel_tool_calls":4}
        })).unwrap())
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let older = request
            .messages
            .iter()
            .any(|message| message.text_content().contains("OLDER_BUDGET_WRITER"));
        self.calls
            .lock()
            .unwrap()
            .push(if older { "older" } else { "later" }.into());
        let mut response = if older
            && self
                .older_rounds
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0
        {
            assistant_with(
                vec![tool_call_part(
                    "hold-budget",
                    "hold_for_sibling_spend",
                    serde_json::json!({}),
                )],
                FinishReason::ToolCalls,
            )
        } else {
            assistant_text("The activation ended.")
        };
        response.usage = TokenUsage {
            input_tokens: if older { 10 } else { 100_000 },
            ..Default::default()
        };
        Ok(leveler_model::stream_from_response(response))
    }
}

struct HoldForSiblingSpend {
    ready: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl leveler_tools::Tool for HoldForSiblingSpend {
    fn name(&self) -> &'static str {
        "hold_for_sibling_spend"
    }
    fn description(&self) -> &'static str {
        "Test synchronization after the older writer's first paid round."
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type":"object","properties":{}})
    }
    fn risk(&self) -> leveler_tools::RiskLevel {
        leveler_tools::RiskLevel::Safe
    }
    async fn execute(
        &self,
        _: serde_json::Value,
        _: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<leveler_tools::ToolOutput, leveler_tools::ToolError> {
        self.ready.notify_one();
        tokio::select! {
            _ = self.release.notified() => {},
            _ = cancellation.cancelled() => return Ok(leveler_tools::ToolOutput::error("cancelled")),
        }
        Ok(leveler_tools::ToolOutput::ok("sibling spend is durable"))
    }
}

struct SharedBudgetSqlSink {
    database: leveler_storage::Database,
    session: leveler_core::SessionId,
}

#[async_trait]
impl leveler_agent::TranscriptSink for SharedBudgetSqlSink {
    async fn append(&mut self, _: &[Message]) -> Result<(), leveler_engine::PortError> {
        Ok(())
    }
    async fn record_model_request(
        &mut self,
        record: &leveler_agent::ModelRequestRecord,
    ) -> Result<(), leveler_engine::PortError> {
        use leveler_storage::ModelRequestStore;
        self.database
            .insert(&leveler_engine::storage_model_request(
                record,
                &self.session,
            ))
            .await
            .map_err(|error| leveler_engine::PortError::Persistence(error.to_string()))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_background_writer_cannot_spend_after_a_later_sibling_exhausts_the_task_cap() {
    use leveler_storage::{ModelRequestStore, SessionRecord, SessionRepository};
    let dir = tempfile::tempdir().unwrap();
    let database = leveler_storage::Database::connect_in_memory()
        .await
        .unwrap();
    let record = SessionRecord::new(
        dir.path().to_string_lossy().as_ref(),
        "shared task",
        "mock/m",
        leveler_core::now(),
    );
    SessionRepository::new(&database)
        .create(&record)
        .await
        .unwrap();
    let session = leveler_core::SessionId::new(record.id);
    let ready = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let runtime = Arc::new(SharedTaskBudgetRuntime {
        calls: Mutex::new(Vec::new()),
        older_rounds: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut registry = default_registry();
    registry.register(Arc::new(HoldForSiblingSpend {
        ready: ready.clone(),
        release: release.clone(),
    }));
    let registry = Arc::new(registry);
    let context = ToolContext::new(
        Workspace::new(dir.path()).unwrap(),
        PermissionProfile::Assisted,
    )
    .trust_all_definitions_for_tests()
    .with_session_scope(session.as_str());
    let executor = |writer: &str| {
        Executor::new(
            runtime.clone(),
            registry.clone(),
            context.clone(),
            ModelRef::new("mock", "m"),
            0,
        )
        .with_agent_id(writer)
        .with_step_limits(leveler_agent::StepLimits {
            max_model_tokens: Some(100_000),
            max_duration: Some(Duration::from_secs(10)),
            ..Default::default()
        })
        .with_budget_scope("one-shared-task".into())
        .with_model_request_store(Arc::new(database.clone()), session.clone())
    };
    let older = executor("earlier-background-child");
    let mut older_sink = SharedBudgetSqlSink {
        database: database.clone(),
        session: session.clone(),
    };
    let older_run = tokio::spawn(async move {
        older
            .run(
                "OLDER_BUDGET_WRITER",
                &mut |_| {},
                &mut older_sink,
                CancellationToken::new(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), ready.notified())
        .await
        .expect("the older writer must have a paid round in flight before the sibling starts");
    let rows = database
        .load_for_budget_scope(&session, "one-shared-task")
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row.input_tokens + row.output_tokens)
            .sum::<u64>(),
        10
    );

    let mut later_sink = SharedBudgetSqlSink {
        database: database.clone(),
        session: session.clone(),
    };
    executor("later-sibling")
        .run(
            "LATER_BUDGET_WRITER",
            &mut |_| {},
            &mut later_sink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let rows = database
        .load_for_budget_scope(&session, "one-shared-task")
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row.input_tokens + row.output_tokens)
            .sum::<u64>(),
        100_010,
        "already admitted attempts may complete and must be recorded"
    );
    release.notify_one();
    let outcome = tokio::time::timeout(Duration::from_secs(5), older_run)
        .await
        .expect("older writer must terminate at the shared cap")
        .unwrap()
        .unwrap();
    let calls = runtime.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["older", "later"],
        "the older writer retained local budget but the shared task ledger is exhausted"
    );
    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    let rows = database
        .load_for_budget_scope(&session, "one-shared-task")
        .await
        .unwrap();
    assert_eq!(
        rows.len(),
        2,
        "the refusal must not invent a paid provider attempt"
    );
}

/// A spawn call is announced before it is admitted, refused or accepted.
///
/// Before this, `spawn_agent` deferred to the child batch and emitted only a
/// result: a refused spawn reached a client as a synthesized tool block with no
/// arguments (so the row could not say what had been requested), and the durable
/// log carried a delegation result with no delegation request behind it.
#[tokio::test]
async fn a_spawn_call_is_recorded_before_its_child_exists() {
    let dir = tmp("spawn_events", 91);
    let workspace = Workspace::new(&dir).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let registry = Arc::new(default_registry());
    let runtime = Arc::new(SleepyRuntime::new(
        vec![
            assistant_with(
                vec![
                    spawn_call(
                        "s1",
                        serde_json::json!({"task": "task one", "role": "bogus"}),
                    ),
                    spawn_call(
                        "s2",
                        serde_json::json!({"task": "task two", "title": "两次"}),
                    ),
                ],
                FinishReason::ToolCalls,
            ),
            assistant_text("child done"),
            assistant_text("Parent wrap-up."),
        ],
        Duration::from_millis(0),
    ));
    let executor = Executor::new(
        runtime,
        registry,
        tool_context,
        ModelRef::new("mock", "m"),
        10,
    )
    .with_agents(4, 2);
    let mut events = Vec::new();
    executor
        .run(
            "spawn two",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let position = |wanted: &str, is_start: bool| -> Option<usize> {
        events.iter().position(|event| match event {
            AgentEvent::ToolCall { name, .. } if is_start => name == wanted,
            AgentEvent::ToolResult { name, .. } if !is_start => name == wanted,
            _ => false,
        })
    };
    let start = position("spawn_agent", true).expect("the spawn call is announced");
    let result = position("spawn_agent", false).expect("the spawn call settles");
    assert!(
        start < result,
        "a call is announced before its result: {events:?}"
    );
    let arguments = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCall {
                name, arguments, ..
            } if name == "spawn_agent" => Some(arguments.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        arguments.contains("task one") && arguments.contains("bogus"),
        "the announcement carries the request that was refused: {arguments}"
    );
    // The refused call never produced a child; the accepted one did.
    let refused_child = events
        .iter()
        .any(|event| matches!(event, AgentEvent::SubAgentStarted { task, .. } if task.contains("task one")));
    assert!(!refused_child, "a refused spawn creates no child");

    // Every spawn call settles. A foreground spawn must not stay `running`
    // after the child it waited for has ended: the call's own result is what
    // closes the row.
    let settled: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolResult { id, name, .. } if name == "spawn_agent" => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let announced: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCall { id, name, .. } if name == "spawn_agent" => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        announced.len(),
        settled.len(),
        "each announced delegation settles exactly once: {announced:?} vs {settled:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}
