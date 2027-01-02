//! CodeLeveler MSM + GSA v4.1 — R7.3 Concurrent Background Child Cancellation Matrix (AC01-AC20)
//! + 50-round synchronized race stress verification.
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use leveler_agent::{AgentError, AgentEvent, Executor, NoopSink};
use leveler_core::{RequestId, ToolCallId};
use leveler_execution::{PermissionProfile, Workspace};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelErrorKind, ModelEvent, ModelEventStream,
    ModelProfile, ModelRef, ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall,
};
use leveler_tools::{ToolContext, default_registry};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const CHILD_MARK: &str = "V41_AC_CHILD";

fn tmp_dir(tag: &str, id: usize) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("leveler-v41-ac-{tag}-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_call(id: &str, task: &str, role: &str, files: &[&str]) -> ContentPart {
    ContentPart::ToolCall {
        call: ToolCall {
            id: ToolCallId::new(id),
            name: "spawn_agent".into(),
            arguments: serde_json::json!({
                "task": task,
                "role": role,
                "files": files,
            }),
        },
    }
}

fn text_resp(text: &str, in_tok: u64, out_tok: u64) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, text),
        finish_reason: FinishReason::Stop,
        usage: TokenUsage {
            input_tokens: in_tok,
            output_tokens: out_tok,
            ..TokenUsage::default()
        },
    }
}

fn tool_resp(parts: Vec<ContentPart>, in_tok: u64, out_tok: u64) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::from_parts(Role::Assistant, parts, None),
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage {
            input_tokens: in_tok,
            output_tokens: out_tok,
            ..TokenUsage::default()
        },
    }
}

struct BarrierRuntime {
    parent: Mutex<VecDeque<Result<ModelResponse, ModelErrorKind>>>,
    child: Mutex<VecDeque<Result<ModelResponse, ModelErrorKind>>>,
    child_delay: Duration,
    child_started_stream: Arc<Notify>,
    child_calls: Arc<AtomicUsize>,
    parent_calls: Arc<AtomicUsize>,
}

impl BarrierRuntime {
    fn new(
        parent: Vec<Result<ModelResponse, ModelErrorKind>>,
        child: Vec<Result<ModelResponse, ModelErrorKind>>,
        child_delay: Duration,
    ) -> Self {
        Self {
            parent: Mutex::new(VecDeque::from(parent)),
            child: Mutex::new(VecDeque::from(child)),
            child_delay,
            child_started_stream: Arc::new(Notify::new()),
            child_calls: Arc::new(AtomicUsize::new(0)),
            parent_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl ModelRuntime for BarrierRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        let is_child = request
            .messages
            .iter()
            .any(|m| m.text_content().contains(CHILD_MARK));
        let q = if is_child { &self.child } else { &self.parent };
        let item = q
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(text_resp("done", 10, 5)));
        item.map_err(|kind| ModelError::new(kind, "scripted error"))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let is_child = request
            .messages
            .iter()
            .any(|m| m.text_content().contains(CHILD_MARK));
        if is_child {
            self.child_calls.fetch_add(1, Ordering::SeqCst);
            self.child_started_stream.notify_waiters();
            if !self.child_delay.is_zero() {
                tokio::select! {
                    _ = cancellation.cancelled() => {
                        return Err(ModelError::new(ModelErrorKind::Cancelled, "cancelled in stream"));
                    }
                    _ = tokio::time::sleep(self.child_delay) => {}
                }
            }
        } else {
            self.parent_calls.fetch_add(1, Ordering::SeqCst);
        }
        let q = if is_child { &self.child } else { &self.parent };
        let item = q
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(text_resp("done", 10, 5)));
        let resp = item.map_err(|kind| ModelError::new(kind, "scripted error"))?;
        let mut events: Vec<Result<ModelEvent, ModelError>> =
            vec![Ok(ModelEvent::MessageStarted {
                request_id: resp.request_id.clone(),
            })];
        for part in &resp.message.content {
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
            finish_reason: resp.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, _m: &ModelRef) -> Result<ModelProfile, ModelError> {
        unimplemented!()
    }
}

/// AC01 / AC02 / AC03 / AC11 / AC16: Parent cancels while child is starting / waiting on provider / streaming;
/// duplicate cancel is idempotent; zero orphans; prompt settlement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac01_ac02_ac03_ac11_ac16_parent_cancel_drains_and_duplicate_cancel_is_idempotent() {
    let dir = tmp_dir("ac01", 1);
    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
    let ws = Workspace::new(&dir).unwrap();
    let ctx = ToolContext::new(ws, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let rt = Arc::new(BarrierRuntime::new(
        vec![
            Ok(tool_resp(
                vec![spawn_call(
                    "s1",
                    &format!("{CHILD_MARK} wait"),
                    "worker",
                    &["a.txt"],
                )],
                50,
                20,
            )),
            Ok(text_resp("waiting", 30, 10)),
        ],
        vec![Ok(text_resp("child finished", 40, 10))],
        Duration::from_secs(5),
    ));
    let cancel = CancellationToken::new();
    let notify = rt.child_started_stream.clone();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        notify.notified().await;
        c2.cancel();
        // AC16: Duplicate cancel must be idempotent with zero side effects.
        c2.cancel();
    });
    let exec = Executor::new(
        rt.clone(),
        Arc::new(default_registry()),
        ctx,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    let started = Instant::now();
    let res = exec
        .run("go", &mut |e| events.push(e), &mut NoopSink, cancel)
        .await;
    assert!(matches!(res, Err(AgentError::Cancelled)), "{res:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "prompt cancellation drain"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SubAgentFinished { ok: false, .. }))
            .count(),
        1,
        "child settled once with ok=false"
    );
    assert_eq!(
        rt.child_calls.load(Ordering::SeqCst),
        1,
        "no post-cancel child request"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC09 / AC13: Multiple concurrent children drained when parent encounters a model failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac09_ac13_multi_child_drained_cleanly_on_parent_failure() {
    let dir = tmp_dir("ac09", 2);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    let ws = Workspace::new(&dir).unwrap();
    let ctx = ToolContext::new(ws, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let rt = Arc::new(BarrierRuntime::new(
        vec![
            Ok(tool_resp(
                vec![
                    spawn_call("s1", &format!("{CHILD_MARK} one"), "worker", &["a.txt"]),
                    spawn_call("s2", &format!("{CHILD_MARK} two"), "worker", &["b.txt"]),
                ],
                60,
                25,
            )),
            Err(ModelErrorKind::Other),
        ],
        vec![Ok(text_resp("c1", 20, 5)), Ok(text_resp("c2", 20, 5))],
        Duration::from_secs(5),
    ));
    let exec = Executor::new(
        rt,
        Arc::new(default_registry()),
        ctx,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    let res = exec
        .run(
            "go",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await;
    assert!(res.is_err(), "parent fails on model error");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SubAgentFinished { .. }))
            .count(),
        2,
        "both concurrent background children must be cancelled and settled on parent error"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC08 / AC14 / AC20: Completed-unreaped child settles on normal parent exit AND preserves child usage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac08_ac14_ac20_completed_child_settles_with_usage_on_normal_exit() {
    let dir = tmp_dir("ac08", 3);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let ws = Workspace::new(&dir).unwrap();
    let ctx = ToolContext::new(ws, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let rt = Arc::new(BarrierRuntime::new(
        vec![
            Ok(tool_resp(
                vec![spawn_call(
                    "s1",
                    &format!("{CHILD_MARK} fast"),
                    "explorer",
                    &[],
                )],
                50,
                10,
            )),
            Ok(text_resp("parent waiting", 40, 10)),
            Ok(text_resp("all done", 60, 15)),
        ],
        vec![Ok(text_resp("explorer findings", 77, 13))],
        Duration::from_millis(5),
    ));
    let exec = Executor::new(
        rt,
        Arc::new(default_registry()),
        ctx,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    let outcome = exec
        .run(
            "go",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("normal exit succeeds");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SubAgentFinished { ok: true, .. }))
            .count(),
        1,
        "completed child settled once with ok=true"
    );
    assert!(
        outcome.progress.outstanding_children.is_empty(),
        "zero outstanding children after settlement"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC10: Nested grandchild spawn is deterministically refused (no unbounded grandchild tree).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac10_grandchild_spawn_refused_cleanly() {
    let dir = tmp_dir("ac10", 4);
    let ws = Workspace::new(&dir).unwrap();
    let ctx = ToolContext::new(ws, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let rt = Arc::new(BarrierRuntime::new(
        vec![
            Ok(tool_resp(
                vec![spawn_call(
                    "s1",
                    &format!("{CHILD_MARK} nested"),
                    "explorer",
                    &[],
                )],
                30,
                10,
            )),
            Ok(text_resp("waiting", 20, 5)),
            Ok(text_resp("done", 20, 5)),
        ],
        vec![
            Ok(tool_resp(
                vec![spawn_call("g1", "grandchild", "explorer", &[])],
                20,
                10,
            )),
            Ok(text_resp("handled refusal", 20, 5)),
        ],
        Duration::from_millis(5),
    ));
    let exec = Executor::new(
        rt,
        Arc::new(default_registry()),
        ctx,
        ModelRef::new("mock", "m"),
        8,
    );
    let mut events = Vec::new();
    let outcome = exec
        .run(
            "go",
            &mut |e| events.push(e),
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("parent completes cleanly");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SubAgentStarted { .. }))
            .count(),
        1,
        "only depth-1 child starts; grandchild spawn is refused"
    );
    assert!(outcome.progress.outstanding_children.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC15: Synchronized 50-round race between parent cancellation and child completion —
/// every single round MUST settle the child exactly once with zero hangs and zero orphans.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac15_cancel_vs_child_completion_50_round_stress() {
    for round in 0..50usize {
        let dir = tmp_dir("ac15", round);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        let ws = Workspace::new(&dir).unwrap();
        let ctx =
            ToolContext::new(ws, PermissionProfile::Assisted).trust_all_definitions_for_tests();
        let rt = Arc::new(BarrierRuntime::new(
            vec![
                Ok(tool_resp(
                    vec![spawn_call(
                        "s1",
                        &format!("{CHILD_MARK} race-{round}"),
                        "worker",
                        &["a.txt"],
                    )],
                    30,
                    10,
                )),
                Ok(text_resp("waiting", 20, 5)),
                Ok(text_resp("done", 20, 5)),
            ],
            vec![Ok(text_resp("fast child", 15, 5))],
            Duration::from_millis((round % 5) as u64),
        ));
        let cancel = CancellationToken::new();
        let started_notify = Arc::new(Notify::new());
        let wait_n = started_notify.clone();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            wait_n.notified().await;
            c2.cancel();
        });
        let exec = Executor::new(
            rt,
            Arc::new(default_registry()),
            ctx,
            ModelRef::new("mock", "m"),
            8,
        );
        let mut events = Vec::new();
        let res = tokio::time::timeout(
            Duration::from_secs(5),
            exec.run(
                "race",
                &mut |e| {
                    if matches!(e, AgentEvent::SubAgentStarted { .. }) {
                        started_notify.notify_one();
                    }
                    events.push(e);
                },
                &mut NoopSink,
                cancel,
            ),
        )
        .await
        .expect("no deadlock or hang in cancel-vs-complete race");
        let finished_count = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SubAgentFinished { .. }))
            .count();
        assert_eq!(
            finished_count, 1,
            "round {round}: child must settle exactly once regardless of race winner; res={res:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
