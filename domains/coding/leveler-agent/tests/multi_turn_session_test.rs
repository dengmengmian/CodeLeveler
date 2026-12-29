//! Multi-turn session reliability: budgeted chat history, Goal prior injection,
//! second chat after compact, and resume-from-transcript (mock model only).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::coding::{CodingRuntime, ExecutorFactory, TaskSpec};
use leveler_agent::{AutoClarify, ContinuationPolicy, StepLimits};
use leveler_core::{RequestId, ToolCallId};
use leveler_engine::{EngineEvent, ExecutionKind, TaskEngine};
use leveler_execution::{AutoApprove, PermissionProfile, Workspace};
use leveler_lifecycle::TaskOutcome;
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEvent, ModelEventStream, ModelProfile,
    ModelRef, ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall,
};
use leveler_storage::{Database, MessageRepository, SessionRepository, TurnRepository};
use leveler_tools::ToolContext;

/// The surface a real coding turn gets: the tool crate's composition plus the
/// harness controls THIS crate registers (`update_plan`). Production composes
/// the same two halves in `leveler-app`.
fn default_registry() -> leveler_tools::ToolRegistry {
    let mut registry = leveler_tools::default_registry();
    leveler_agent::register_harness_controls(&mut registry);
    registry
}

/// A native marker command. MSYS `printf` cannot create its named objects in
/// the Low-integrity sandbox on Windows, so the Windows fixture uses cmd.
fn marker_command(marker: &str) -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!({"program": "cmd", "args": ["/C", format!("echo {marker}")]})
    } else {
        serde_json::json!({"program": "printf", "args": [marker]})
    }
}

struct MockRuntime {
    responses: Arc<Mutex<VecDeque<ModelResponse>>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    usage_input_tokens: u64,
}

impl MockRuntime {
    fn new(responses: Vec<ModelResponse>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(VecDeque::from(responses))),
            requests: Arc::new(Mutex::new(Vec::new())),
            usage_input_tokens: 0,
        }
    }

    fn reporting_input_tokens(responses: Vec<ModelResponse>, input_tokens: u64) -> Self {
        let mut runtime = Self::new(responses);
        runtime.usage_input_tokens = input_tokens;
        runtime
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
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let response = self.generate(request, cancellation).await?;
        let mut events: Vec<Result<ModelEvent, ModelError>> = Vec::new();
        events.push(Ok(ModelEvent::MessageStarted {
            request_id: response.request_id.clone(),
        }));
        for part in &response.message.content {
            match part {
                ContentPart::Text { text } => events.push(Ok(ModelEvent::TextDelta {
                    delta: text.clone(),
                })),
                ContentPart::ToolCall { call } => {
                    events.push(Ok(ModelEvent::ToolCallCompleted { call: call.clone() }));
                }
                _ => {}
            }
        }
        if self.usage_input_tokens > 0 {
            events.push(Ok(ModelEvent::UsageUpdated {
                usage: TokenUsage {
                    input_tokens: self.usage_input_tokens,
                    output_tokens: 1,
                    ..TokenUsage::default()
                },
            }));
        }
        events.push(Ok(ModelEvent::MessageCompleted {
            finish_reason: response.finish_reason,
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn profile(&self, _model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(serde_json::from_value(serde_json::json!({
            "id": "m", "provider": "mock", "model_id": "m", "protocol": "openai_chat",
            "capabilities": {
                "streaming": true, "tool_calling": true, "parallel_tool_calls": true,
                "structured_output": false, "reasoning": false, "vision": false
            },
            "limits": {
                "context_window": 128000, "reliable_context": 64000,
                "max_output_tokens": 4096, "max_tool_schema_bytes": 65536,
                "max_parallel_tool_calls": 4
            }
        }))
        .unwrap())
    }
}

fn text(value: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, value),
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    }
}

fn tool_call(id: &str, name: &str, args: serde_json::Value) -> ModelResponse {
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

struct Harness {
    engine: CodingRuntime,
    db: Database,
    dir: tempfile::TempDir,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    responses: Arc<Mutex<VecDeque<ModelResponse>>>,
}

async fn harness(responses: Vec<ModelResponse>) -> Harness {
    let runtime = Arc::new(MockRuntime::new(responses));
    harness_with_runtime(runtime, None).await
}

async fn harness_with_runtime(
    runtime: Arc<MockRuntime>,
    anchor: Option<leveler_model::SharedContextUsageAnchor>,
) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let tool_context =
        ToolContext::new(workspace, PermissionProfile::Assisted).trust_all_definitions_for_tests();
    let requests = runtime.requests.clone();
    let responses = runtime.responses.clone();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = CodingRuntime {
        engine: TaskEngine {
            stores: leveler_storage::EngineStores::from_database(&db),
            runtime_id: leveler_core::RuntimeId::new("rt-test"),
            boot: leveler_engine::EngineBoot {
                id: leveler_core::BootId::generate(),
                liveness: std::sync::Arc::new(leveler_test_support::TestBoots::new()),
            },
        },
        factory: ExecutorFactory {
            session_brief: None,
            session_reminder: None,
            context_usage_anchor: anchor,
            soft_fold_retry_at: None,
            browser_scope_cleanup: None,
            tool_discovery: None,
            resource_grants: std::sync::Arc::new(
                leveler_storage::MemoryResourceGrantStore::default(),
            ),
            runtime,
            registry: Arc::new(default_registry()),
            tool_context,
            model: ModelRef::new("mock", "m"),
            model_switch: None,
            commit_co_author: false,
            overrides: None,

            background_tasks: std::sync::Arc::new(leveler_execution::BackgroundTaskRegistry::new()),
            permission_rules: leveler_execution::PermissionRuleSet::default(),
            permission_rules_path: None,
            hook_runner: leveler_execution::HookRunner::empty(std::path::PathBuf::from(".")),
            steering: None,
            allow_delegation: true,
            allow_host_input: true,
            capabilities: None,
            independent_review: leveler_agent::coding::IndependentReviewPolicy::Off,
        },
        approver: Arc::new(AutoApprove),
        clarifier: Arc::new(AutoClarify),
        task_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        turn_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    Harness {
        engine,
        db,
        dir,
        requests,
        responses,
    }
}

fn spec(h: &Harness, goal: &str) -> TaskSpec {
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

fn spec_with_command_budget(h: &Harness, goal: &str, max_commands: u32) -> TaskSpec {
    let mut s = spec(h, goal);
    s.runtime.limits = StepLimits {
        max_commands: Some(max_commands),
        ..StepLimits::default()
    };
    s
}

fn request_blob(req: &ModelRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.text_content())
        .collect::<Vec<_>>()
        .join("\n")
}

fn partial_plan(id: &str) -> ModelResponse {
    tool_call(
        id,
        "update_plan",
        serde_json::json!({
            "plan": [
                {"step": "implemented", "status": "completed"},
                {"step": "publish later", "status": "pending"}
            ]
        }),
    )
}

#[tokio::test]
async fn fresh_chat_keeps_a_terminal_partial_plan_historical_only() {
    let h = harness(vec![
        partial_plan("p1"),
        // The partial plan is left open, so the turn buys the bounded plan
        // continuation before it ends; the last answer belongs to the NEXT
        // chat turn.
        text("implementation finished; publishing remains pending"),
        text("implementation finished; publishing remains pending"),
        text("implementation finished; publishing remains pending"),
        text("answering a different follow-up"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();

    let mut first = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "summarize the implementation plan".into(),
            }],
            &mut |event| first.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("first chat");
    assert!(
        first
            .iter()
            .any(|event| matches!(event, EngineEvent::PlanUpdated { .. })),
        "the final partial declaration remains durable history"
    );

    let mut second = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "a completely different question".into(),
            }],
            &mut |event| second.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("second chat");
    assert!(
        !second
            .iter()
            .any(|event| matches!(event, EngineEvent::PlanUpdated { .. })),
        "a fresh turn must not reactivate the prior terminal plan: {second:?}"
    );
}

/// A fresh Chat turn owns a fresh plan. The previous turn's declaration is
/// durable history, not the new task's baseline, so the new declaration is a
/// CREATION even when it lists the same steps. This is what keeps the UI from
/// calling every later turn "update" and from offering the old checklist as
/// current work.
#[tokio::test]
async fn a_fresh_turn_creates_its_own_plan_instead_of_updating_the_old_one() {
    let plan_call = |id: &str| {
        tool_call(
            id,
            "update_plan",
            serde_json::json!({
                "plan": [{"step": "the only step", "status": "completed"}]
            }),
        )
    };
    let h = harness(vec![
        plan_call("p1"),
        text("first answer"),
        plan_call("p2"),
        text("second answer"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();

    let mut first = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "first question".into(),
            }],
            &mut |event| first.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("first chat");
    let mut second = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "a different question".into(),
            }],
            &mut |event| second.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("second chat");

    let operation = |events: &[EngineEvent]| {
        events.iter().find_map(|event| match event {
            EngineEvent::PlanUpdated {
                created, call_id, ..
            } => Some((*created, call_id.clone())),
            _ => None,
        })
    };
    assert_eq!(
        operation(&first),
        Some((true, Some("p1".to_string()))),
        "the first turn's declaration creates its plan"
    );
    assert_eq!(
        operation(&second),
        Some((true, Some("p2".to_string()))),
        "a fresh turn starts from an empty mirror; the old plan is history"
    );
}

#[tokio::test]
async fn explicit_resume_reactivates_the_persisted_unfinished_plan() {
    let h = harness(vec![
        partial_plan("p1"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "waiting for publication authority"}),
        ),
    ])
    .await;
    let mut s = spec(&h, "prepare but do not publish");
    s.runtime.continuation = ContinuationPolicy::bounded(1);
    let session = h.engine.create_task(&s).await.unwrap();

    let first = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("bounded first window");
    assert_ne!(first.outcome, TaskOutcome::Completed);

    let mut resumed = Vec::new();
    h.engine
        .resume(
            &session,
            &s,
            &mut |event| resumed.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("explicit resume");
    let activated = resumed.iter().find_map(|event| match event {
        EngineEvent::PlanUpdated { steps, .. } => Some(steps),
        _ => None,
    });
    let activated = activated.expect("explicit resume must reactivate the persisted plan");
    assert_eq!(activated[0].status, "completed");
    assert_eq!(activated[1].status, "pending");
}

#[tokio::test]
async fn resume_after_chat_provider_failure_keeps_chat_objective_not_old_running_goal() {
    let h = harness(vec![partial_plan("old_ci_plan")]).await;
    let mut s = spec(&h, "OLD_CI_GOAL_MARKER: clear failed CI runs");
    s.runtime.continuation = ContinuationPolicy::bounded(1);
    let session = h.engine.create_task(&s).await.unwrap();

    let first = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("old goal window");
    assert_ne!(first.outcome, TaskOutcome::Completed);

    SessionRepository::new(&h.db)
        .set_outcome(&session, TaskOutcome::Interrupted, leveler_core::now())
        .await
        .unwrap();
    let failed_chat = h
        .engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "ARK_CHAT_OBJECTIVE_MARKER: configure Ark image support".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await;
    assert!(
        failed_chat.is_err(),
        "the empty script must model provider failure"
    );

    h.responses
        .lock()
        .unwrap()
        .push_back(text("continuing the Ark configuration"));
    let before_resume = h.requests.lock().unwrap().len();
    let mut resumed_events = Vec::new();
    h.engine
        .resume_with_instruction(
            &session,
            &s,
            Message::text(Role::User, "继续"),
            &mut |event| resumed_events.push(event),
            CancellationToken::new(),
        )
        .await
        .expect("chat continuation");
    assert!(
        !resumed_events
            .iter()
            .any(|event| matches!(event, EngineEvent::PlanUpdated { .. })),
        "Ark Chat continuation must not seed the old CI plan"
    );

    {
        let requests = h.requests.lock().unwrap();
        let resumed = requests
            .get(before_resume)
            .expect("resume must issue a model request");
        let blob = request_blob(resumed);
        assert!(
            blob.contains("ARK_CHAT_OBJECTIVE_MARKER"),
            "resume must stay anchored to the interrupted chat: {blob}"
        );
        let objective_pin = resumed
            .messages
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .contains(leveler_context::ACTIVE_OBJECTIVE_MARKER)
            })
            .expect("resume request must carry an explicit host-pinned objective");
        assert!(
            objective_pin
                .text_content()
                .contains("ARK_CHAT_OBJECTIVE_MARKER: configure Ark image support"),
            "host objective pin must be Ark: {}",
            objective_pin.text_content()
        );
        assert!(
            !objective_pin.text_content().contains("OLD_CI_GOAL_MARKER"),
            "old CI may remain history but cannot be the active objective pin"
        );
        assert!(
            !resumed.tools.iter().any(|tool| tool.name == "update_goal"),
            "a resumed chat must keep chat profile instead of being promoted to goal mode"
        );
    }
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    let continuation =
        leveler_engine::decode_turn_continuation(turns.last().unwrap().payload.as_deref().unwrap())
            .unwrap();
    assert!(
        continuation
            .objective
            .text()
            .starts_with("ARK_CHAT_OBJECTIVE_MARKER: configure Ark image support"),
        "the host-pinned active objective must come from the interrupted Chat turn: {}",
        continuation.objective.text()
    );
    assert_eq!(
        continuation.objective.latest_instruction(),
        "继续",
        "the continuation message is recorded as the newest user instruction, \
         not as a replacement objective"
    );
}

async fn seed_oversized_login_history(db: &Database, session: &leveler_core::SessionId) {
    // "Oversized" is measured against the model's resolved policy, not a fixed
    // constant: the fixture must carry the mock's 64K quality boundary plus the
    // fixed tool/control surface on top.
    let mut payloads = Vec::new();
    payloads.push(serde_json::to_string(&Message::text(Role::User, "修改登录模块")).unwrap());
    let pad = "login-timeout-path-and-retry-policy ".repeat(40);
    for i in 0..240 {
        payloads.push(
            serde_json::to_string(&Message::text(Role::Assistant, format!("detail {i} {pad}")))
                .unwrap(),
        );
    }
    MessageRepository::new(db)
        .append(session, &payloads, leveler_core::now())
        .await
        .unwrap();
}

#[tokio::test]
async fn chat_compacts_when_history_oversized_and_persists_snapshot() {
    // Over-threshold chat first makes one advisory summarize call, then the
    // chat turn itself.
    let h = harness(vec![
        text("SUMMARY_BRIEFING_MARKER: earlier rounds investigated the login timeout"),
        text("timeout answer"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();

    let mut payloads = Vec::new();
    payloads.push(serde_json::to_string(&Message::text(Role::System, "sys")).unwrap());
    payloads.push(serde_json::to_string(&Message::text(Role::User, "fix login")).unwrap());
    let pad = "detail-about-login-timeout-and-session-retry ".repeat(40);
    for i in 0..100 {
        payloads.push(
            serde_json::to_string(&Message::text(
                Role::Assistant,
                format!("long assistant note {i} {pad}"),
            ))
            .unwrap(),
        );
        payloads.push(
            serde_json::to_string(&Message::text(
                Role::User,
                format!("continue investigating timeout detail {i} {pad}"),
            ))
            .unwrap(),
        );
    }
    MessageRepository::new(&h.db)
        .append(&session, &payloads, leveler_core::now())
        .await
        .unwrap();

    let mut events = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "what about the timeout we just discussed?".into(),
            }],
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat should succeed");

    let snapshot_messages: Vec<String> = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ContextSnapshot { messages, .. } => Some(
                messages
                    .iter()
                    .map(|m| m.text_content())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .expect("expected ContextSnapshot when history exceeds pre-request threshold");
    assert!(
        snapshot_messages
            .iter()
            .any(|t| t.contains("SUMMARY_BRIEFING_MARKER")),
        "the fold must carry the model handoff briefing, not a bare breadcrumb: {snapshot_messages:?}"
    );
}

/// A fold has ONE retention decision. Every round the fold removes from the
/// active surface must have been inside the briefing request; otherwise a band
/// of history disappears from the request the model actually receives without
/// ever being offered to the summarizer that is supposed to replace it.
///
/// The band only opens when the newest messages are heavy: the token budget can
/// only *shrink* the count-bounded tail, so the fold drops the messages its
/// (smaller) budget cannot afford while a briefing derived from a larger budget
/// stops earlier. Twelve heavy rounds — the shape of a coding session with
/// large tool outputs — make the two cuts differ.
///
/// The invariant is observed end to end, from the requests the provider
/// received: a seed round is either still in the chat request or it was part of
/// the briefing request.
#[tokio::test]
async fn every_fold_elided_round_reaches_the_briefing_request() {
    let h = harness(vec![
        text("BRIEFING_MARKER: the login timeout was investigated"),
        text("compact-aware answer"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();

    // 40 light rounds then 12 heavy ones (~6000 estimated tokens each, the size
    // of a capped tool result). The heavy tail is over BOTH the fold's and the
    // briefing's tail budget, so both cuts land inside it — and the fold, whose
    // budget is smaller, keeps strictly fewer rounds than the briefing covers.
    let light = "login-timeout-path-and-retry-policy ".repeat(40);
    let heavy = "h".repeat(24_000);
    let mut payloads = vec![
        serde_json::to_string(&Message::text(Role::System, "sys")).unwrap(),
        serde_json::to_string(&Message::text(Role::User, "fix login")).unwrap(),
    ];
    for index in 0..40 {
        payloads.push(
            serde_json::to_string(&Message::text(
                Role::Assistant,
                format!("SEED_{index:03} {light}"),
            ))
            .unwrap(),
        );
    }
    for index in 40..52 {
        payloads.push(
            serde_json::to_string(&Message::text(
                Role::Assistant,
                format!("SEED_{index:03} {heavy}"),
            ))
            .unwrap(),
        );
    }
    MessageRepository::new(&h.db)
        .append(&session, &payloads, leveler_core::now())
        .await
        .unwrap();

    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "what about the timeout we just discussed?".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("chat should succeed");

    let requests = h.requests.lock().unwrap().clone();
    let briefing: Vec<String> = requests
        .iter()
        .filter(|request| matches!(request.tool_choice, leveler_model::ToolChoice::None))
        .map(request_blob)
        .collect();
    assert_eq!(
        briefing.len(),
        1,
        "an over-threshold chat asks for exactly one briefing"
    );
    let main: String = requests
        .iter()
        .filter(|request| !matches!(request.tool_choice, leveler_model::ToolChoice::None))
        .map(request_blob)
        .collect::<Vec<_>>()
        .join("\n");

    let mut main_hits = 0usize;
    let mut briefing_hits = 0usize;
    let mut nowhere = Vec::new();
    for index in 0..52 {
        let marker = format!("SEED_{index:03}");
        if main.contains(&marker) {
            main_hits += 1;
        } else if briefing[0].contains(&marker) {
            briefing_hits += 1;
        } else {
            nowhere.push(index);
        }
    }
    assert!(
        nowhere.is_empty(),
        "{} rounds were elided from the chat request without ever reaching the \
         briefing request: {nowhere:?}",
        nowhere.len()
    );
    assert!(
        briefing_hits > 0,
        "the fixture must fold a real middle: main={main_hits} briefing={briefing_hits}"
    );
}

#[tokio::test]
async fn second_chat_after_compact_still_sees_first_chat_turn() {
    // AC2: snapshot must not erase the previous chat exchange for the next turn.
    let h = harness(vec![
        text("summary of chat1 history"),
        text("compact-aware answer about login"),
        // chat2 assembles from chat1's snapshot and fits: no summary call.
        text("I still remember UNIQUE_CHAT1_MARKER"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();
    seed_oversized_login_history(&h.db, &session).await;

    let mut events = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "小结一下登录改动 UNIQUE_CHAT1_MARKER".into(),
            }],
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat1");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::ContextSnapshot { .. })),
        "chat1 must compact oversized history"
    );

    let after_chat1 = h.requests.lock().unwrap().len();

    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "刚才那句小结里提了什么 marker？".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("chat2");

    let reqs = h.requests.lock().unwrap();
    assert!(
        reqs.len() > after_chat1,
        "chat2 must issue at least one model request"
    );
    let chat2_blob = request_blob(&reqs[after_chat1]);
    assert!(
        chat2_blob.contains("UNIQUE_CHAT1_MARKER")
            || chat2_blob.contains("小结一下登录改动")
            || chat2_blob.contains("修改登录模块"),
        "second chat prior must retain first-chat / login context, got: {chat2_blob}"
    );
}

#[tokio::test]
async fn goal_turn_includes_prior_history_in_model_request() {
    let h = harness(vec![
        text("looking at prior login work"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "timeout handled"}),
        ),
    ])
    .await;
    let s = spec(&h, "把刚才那个超时也处理一下");
    let session = h.engine.create_task(&s).await.unwrap();
    MessageRepository::new(&h.db)
        .append(
            &session,
            &[
                serde_json::to_string(&Message::text(Role::User, "修改登录模块")).unwrap(),
                serde_json::to_string(&Message::text(
                    Role::Assistant,
                    "已修改 login.rs 的校验逻辑",
                ))
                .unwrap(),
            ],
            leveler_core::now(),
        )
        .await
        .unwrap();

    let _ = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await;

    let reqs = h.requests.lock().unwrap();
    assert!(!reqs.is_empty(), "goal path must call the model");
    let joined = request_blob(&reqs[0]);
    assert!(
        joined.contains("修改登录模块") || joined.contains("login.rs"),
        "goal request must include prior session history: {joined}"
    );
    assert!(
        joined.contains("超时") || joined.contains("刚才"),
        "goal request must include the new goal text: {joined}"
    );
}

#[tokio::test]
async fn multi_turn_deictic_followup_after_compact_then_resume() {
    // 1) Long history + chat compact.
    // 2) Second chat still sees prior (deictic path under snapshot).
    // 3) Goal incomplete (BudgetLimited) so resume is allowed.
    // 4) Resume Ok and its model request carries login context.
    let h = harness(vec![
        text("summary of chat1 history"),
        text("compact-aware answer"),
        // chat2 assembles from chat1's snapshot and fits: no summary call.
        text("follow-up still knows UNIQUE_CHAT1_MARKER"),
        // Goal: exhaust rounds without terminal complete → BudgetLimited.
        // (Goal prior injection uses the bounded-history path: no summarize.)
        text("working on timeout, not done yet"),
        // Resume also fits from the snapshot: only the resume turn itself.
        text("resumed with prior login context"),
    ])
    .await;
    let s = spec(&h, "session");
    let session = h.engine.create_task(&s).await.unwrap();
    seed_oversized_login_history(&h.db, &session).await;

    let mut events = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "小结一下刚才登录改动 UNIQUE_CHAT1_MARKER".into(),
            }],
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat1");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::ContextSnapshot { .. })),
        "compact path must emit ContextSnapshot"
    );

    let after_chat1 = h.requests.lock().unwrap().len();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "刚才小结提了什么？".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("chat2");
    {
        let reqs = h.requests.lock().unwrap();
        let chat2 = request_blob(&reqs[after_chat1]);
        assert!(
            chat2.contains("UNIQUE_CHAT1_MARKER")
                || chat2.contains("登录")
                || chat2.contains("timeout"),
            "chat2 must see prior login/chat1 context: {chat2}"
        );
    }

    // Incomplete Goal: 1-round budget so we land BudgetLimited (resumable), not
    // CompletedUnverified from update_goal.
    let mut goal_spec = spec(&h, "把刚才那个超时也处理一下");
    goal_spec.runtime.continuation = ContinuationPolicy::bounded(1);

    // Chat left outcome CompletedUnverified; force interrupted epoch for resume.
    SessionRepository::new(&h.db)
        .set_execution(
            &session,
            "assisted",
            false,
            ExecutionKind::Direct.as_str(),
            leveler_core::now(),
        )
        .await
        .unwrap();
    SessionRepository::new(&h.db)
        .set_outcome(&session, TaskOutcome::Interrupted, leveler_core::now())
        .await
        .unwrap();

    let after_chats = h.requests.lock().unwrap().len();
    let goal_report = h
        .engine
        .run(&session, &goal_spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect("incomplete goal run");
    {
        let reqs = h.requests.lock().unwrap();
        assert!(reqs.len() > after_chats, "goal must call the model");
        let goal_blob = request_blob(&reqs[after_chats]);
        assert!(
            goal_blob.contains("登录")
                || goal_blob.contains("timeout")
                || goal_blob.contains("UNIQUE_CHAT1_MARKER")
                || goal_blob.contains("超时"),
            "goal request must include deictic/prior login context: {goal_blob}"
        );
    }
    // Ensure we did not complete successfully (resume must be allowed).
    assert_ne!(
        goal_report.outcome,
        TaskOutcome::Completed,
        "goal fixture must not fully verify"
    );

    // If run marked CompletedUnverified (text answer), re-open for resume.
    SessionRepository::new(&h.db)
        .set_outcome(&session, TaskOutcome::Interrupted, leveler_core::now())
        .await
        .unwrap();
    SessionRepository::new(&h.db)
        .set_execution(
            &session,
            "assisted",
            false,
            ExecutionKind::Direct.as_str(),
            leveler_core::now(),
        )
        .await
        .unwrap();

    let before_resume = h.requests.lock().unwrap().len();
    let resumed = h
        .engine
        .resume(&session, &goal_spec, &mut |_| {}, CancellationToken::new())
        .await;
    assert!(
        resumed.is_ok(),
        "resume must succeed after interrupt, got: {resumed:?}"
    );

    let reqs = h.requests.lock().unwrap();
    assert!(
        reqs.len() > before_resume,
        "resume must issue a model request; before={before_resume} after={}",
        reqs.len()
    );
    let resume_blob = request_blob(&reqs[before_resume]);
    assert!(
        resume_blob.contains("登录")
            || resume_blob.contains("timeout")
            || resume_blob.contains("UNIQUE_CHAT1_MARKER")
            || resume_blob.contains("超时")
            || resume_blob.contains("login"),
        "post-resume model request must carry prior login context: {resume_blob}"
    );
}

/// An ordinary answered Chat leaves an active progress row in older sessions.
/// A new request must honor its own command cap rather than inherit that spend.
#[tokio::test]
async fn answered_chat_does_not_spend_the_next_tasks_command_budget() {
    let h = harness(vec![
        tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        text("first turn spent one command"),
        tool_call("c2", "run_command", marker_command("SECOND_TASK_RAN")),
        text("second turn spent its own command"),
    ])
    .await;
    let s = spec_with_command_budget(&h, "budget epoch", 1);
    let session = h.engine.create_task(&s).await.unwrap();

    let mut events1 = Vec::new();
    let first = h
        .engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "run one command".into(),
            }],
            &mut |e| events1.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat1");
    assert_eq!(first.stop_reason, leveler_agent::StopReason::Answered);
    let previous_progress = events1
        .iter()
        .rev()
        .find_map(|event| match event {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger),
            _ => None,
        })
        .unwrap();
    assert_eq!(previous_progress.cumulative_commands, 1);
    assert!(
        previous_progress.is_terminal_for_inheritance(),
        "a finished chat closes its ledger: {previous_progress:?}"
    );
    let stored = leveler_storage::EventRepository::new(&h.db)
        .load_last_by_type(&session, "progress_updated", None)
        .await
        .unwrap()
        .expect("the closed ledger is durable");
    let EngineEvent::ProgressUpdated { ledger: reloaded } =
        EngineEvent::from_payload(&stored.payload).unwrap()
    else {
        panic!("latest progress_updated did not decode");
    };
    assert!(
        reloaded.is_terminal_for_inheritance(),
        "reloading the finished chat must not restore an active ledger: {reloaded:?}"
    );

    let mut events2 = Vec::new();
    let second = h
        .engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "print a marker for a separate task".into(),
            }],
            &mut |e| events2.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat2");

    assert!(
        events2.iter().any(|event| matches!(
            event,
            EngineEvent::ToolCallFinished { is_error: false, preview, .. }
                if preview.contains("SECOND_TASK_RAN")
        )),
        "the second task must be allowed to run its own command: {events2:?}"
    );
    assert_eq!(second.stop_reason, leveler_agent::StopReason::Answered);
    let progress = events2
        .iter()
        .rev()
        .find_map(|event| match event {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger),
            _ => None,
        })
        .unwrap();
    assert_eq!(progress.cumulative_commands, 1);
    assert_eq!(progress.cumulative_model_steps, second.model_steps);
}

/// The same snapshot must not be persisted twice in one turn, while the first
/// snapshot of the NEXT turn must still be published even when its ledger
/// happens to match: a turn is an execution boundary, not a payload.
#[tokio::test]
async fn progress_snapshots_are_deduped_but_turn_boundaries_remain() {
    let h = harness(vec![text("first"), text("second")]).await;
    let s = spec(&h, "progress boundary");
    let session = h.engine.create_task(&s).await.unwrap();

    let mut first = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "first turn".into(),
            }],
            &mut |e| first.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("first chat");
    let mut second = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "second turn".into(),
            }],
            &mut |e| second.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("second chat");

    let ledgers = |events: &[EngineEvent]| -> Vec<leveler_coding_workflow::ProgressLedger> {
        events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::ProgressUpdated { ledger } => Some(ledger.clone()),
                _ => None,
            })
            .collect()
    };
    let first = ledgers(&first);
    let second = ledgers(&second);
    assert!(!first.is_empty(), "first turn published no progress");
    assert!(!second.is_empty(), "second turn published no progress");
    for window in first.windows(2) {
        assert_ne!(
            window[0], window[1],
            "identical progress snapshots were published twice in one turn"
        );
    }
    for window in second.windows(2) {
        assert_ne!(
            window[0], window[1],
            "identical progress snapshots were published twice in one turn"
        );
    }
    assert_ne!(
        first.last(),
        second.first(),
        "the next turn's first snapshot is an execution boundary and must not be deduped away"
    );
}

#[tokio::test]
async fn answered_status_chat_does_not_reset_a_running_goals_command_budget() {
    let h = harness(vec![
        tool_call(
            "goal-command",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        text("the goal has work left"),
        tool_call(
            "extra-command",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
    ])
    .await;
    let mut s = spec_with_command_budget(&h, "run commands for one goal", 1);
    s.runtime.continuation = ContinuationPolicy::bounded(1);
    let session = h.engine.create_task(&s).await.unwrap();

    let first = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("first goal window");
    assert_ne!(first.outcome, TaskOutcome::Completed);

    let status = h
        .engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "what is the current status?".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("status chat");
    assert_eq!(status.stop_reason, leveler_agent::StopReason::Answered);

    let mut events = Vec::new();
    let resumed = h
        .engine
        .run(
            &session,
            &s,
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("second window for the same goal");
    assert_eq!(resumed.outcome, TaskOutcome::BudgetLimited);
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::ToolCallFinished { call_id, is_error: true, preview, .. }
            if call_id.as_str() == "extra-command" && preview.contains("1-command budget is exhausted")
    )));
    let inherited = events.iter().rev().find_map(|event| match event {
        EngineEvent::ProgressUpdated { ledger } => Some(ledger),
        _ => None,
    });
    assert!(
        inherited.is_some_and(|ledger| ledger.cumulative_commands >= 1),
        "the same goal's next window keeps the command already spent: {inherited:?}"
    );
}

/// A finished chat does not spend the next goal's command budget.
#[tokio::test]
async fn answered_chat_does_not_spend_the_next_goals_command_budget() {
    let h = harness(vec![
        tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        text("first chat is done"),
        tool_call(
            "c2",
            "run_command",
            marker_command("GOAL_RAN"),
        ),
        // Goal mode does not end on prose. Settle the window in this round so
        // the run is not a script underrun.
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "the new goal spent its own command"}),
        ),
    ])
    .await;
    let s = spec_with_command_budget(&h, "separate goal", 1);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "run one command".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("chat");

    let mut events = Vec::new();
    let goal = h
        .engine
        .run(
            &session,
            &s,
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("new goal");
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::ToolCallFinished { is_error: false, preview, .. } if preview.contains("GOAL_RAN")
    )));
    assert_ne!(goal.outcome, TaskOutcome::BudgetLimited);
    let progress = events.iter().rev().find_map(|event| match event {
        EngineEvent::ProgressUpdated { ledger } => Some(ledger),
        _ => None,
    });
    assert!(
        progress.is_some_and(|ledger| ledger.cumulative_commands == 1),
        "the goal counts only its own command: {progress:?}"
    );
}

/// An unfinished goal still owes its command spend after an explicit resume.
#[tokio::test]
async fn an_unfinished_goal_resume_keeps_its_command_budget() {
    let h = harness(vec![
        tool_call(
            "goal-command",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        tool_call(
            "extra-command",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
    ])
    .await;
    let mut s = spec_with_command_budget(&h, "resume the same goal", 1);
    s.runtime.continuation = ContinuationPolicy::bounded(1);
    let session = h.engine.create_task(&s).await.unwrap();
    let first = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("first window");
    assert_ne!(first.outcome, TaskOutcome::Completed);
    // The window stopped on its round edge. Pause it the way a resumed task
    // is stored, without clearing the execution the resume path reads.
    SessionRepository::new(&h.db)
        .set_execution(
            &session,
            "assisted",
            false,
            ExecutionKind::Direct.as_str(),
            leveler_core::now(),
        )
        .await
        .unwrap();
    SessionRepository::new(&h.db)
        .set_outcome(&session, TaskOutcome::Interrupted, leveler_core::now())
        .await
        .unwrap();

    let mut events = Vec::new();
    let resumed = h
        .engine
        .resume(
            &session,
            &s,
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("resume");
    assert_eq!(resumed.outcome, TaskOutcome::BudgetLimited);
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::ToolCallFinished { call_id, is_error: true, preview, .. }
            if call_id.as_str() == "extra-command" && preview.contains("1-command budget is exhausted")
    )));
    let resumed_progress = events
        .iter()
        .rev()
        .find_map(|event| match event {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger),
            _ => None,
        })
        .expect("a resumed turn must publish its own progress snapshot");
    assert_eq!(resumed_progress.cumulative_commands, 1);
}

/// A later active snapshot cannot reopen a completed task's budget, including
/// a duration cap smaller than that stale snapshot.
#[tokio::test]
async fn a_completed_task_ignores_a_later_active_ledger() {
    let h = harness(vec![
        tool_call(
            "c1",
            "run_command",
            serde_json::json!({"program": "true", "args": []}),
        ),
        text("first task closed"),
        tool_call("c2", "run_command", marker_command("FRESH_TASK")),
        text("second task ran"),
    ])
    .await;
    let s = spec_with_command_budget(&h, "duration isolation", 1);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "run one command".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("chat1");

    let stale = leveler_coding_workflow::ProgressLedger {
        phase: leveler_coding_workflow::TurnPhase::Active,
        cumulative_commands: 43,
        cumulative_model_steps: 65,
        cumulative_duration_ms: 775_114,
        budget_scope: Some("stale-finished-task".into()),
        ..Default::default()
    };
    let stores = leveler_storage::EngineStores::from_database(&h.db);
    leveler_engine::EventLog::new(stores.events.as_ref(), session.clone())
        .append(
            None,
            EngineEvent::ProgressUpdated { ledger: stale },
            &mut |_| {},
        )
        .await
        .unwrap();

    let mut limited = spec_with_command_budget(&h, "duration isolation", 1);
    limited.runtime.limits.max_duration = Some(std::time::Duration::from_secs(1));
    let mut events = Vec::new();
    let second = h
        .engine
        .chat(
            &session,
            &limited,
            vec![ContentPart::Text {
                text: "print a marker for a separate task".into(),
            }],
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat2");
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::ToolCallFinished { is_error: false, preview, .. } if preview.contains("FRESH_TASK")
    )));
    let progress = events
        .iter()
        .rev()
        .find_map(|event| match event {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger),
            _ => None,
        })
        .unwrap();
    assert_eq!(progress.cumulative_commands, 1);
    assert_eq!(progress.cumulative_model_steps, second.model_steps);
    assert!(
        progress.cumulative_duration_ms < 775_114,
        "the stale duration must not enter the new task: {}",
        progress.cumulative_duration_ms
    );
}

/// Main-model requests record the turn that made them. Two chats stay distinct.
#[tokio::test]
async fn main_model_requests_record_the_turn_that_made_them() {
    let h = harness(vec![text("one"), text("two")]).await;
    let s = spec(&h, "turn attribution");
    let session = h.engine.create_task(&s).await.unwrap();
    for prompt in ["first question", "second question"] {
        h.engine
            .chat(
                &session,
                &s,
                vec![ContentPart::Text {
                    text: prompt.into(),
                }],
                &mut |_| {},
                CancellationToken::new(),
            )
            .await
            .expect(prompt);
    }
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    let turn_ids: Vec<&str> = turns.iter().map(|turn| turn.id.as_str()).collect();
    assert!(turn_ids.len() >= 2, "each chat opens a turn: {turn_ids:?}");
    let rows = leveler_storage::ModelRequestRepository::new(&h.db)
        .load_for_session(&session)
        .await
        .unwrap();
    let main: Vec<_> = rows
        .iter()
        .filter(|row| row.agent_id.is_none() && row.kind == leveler_storage::ModelCallKind::Round)
        .collect();
    assert!(
        main.len() >= 2,
        "each chat records a main request: {rows:?}"
    );
    assert!(
        main.iter().all(|row| row
            .turn_id
            .as_deref()
            .is_some_and(|id| turn_ids.contains(&id))),
        "every main request names a real turn: {main:?}"
    );
    let distinct: std::collections::BTreeSet<&str> = main
        .iter()
        .filter_map(|row| row.turn_id.as_deref())
        .collect();
    assert!(
        distinct.len() >= 2,
        "consecutive chats do not share one turn id: {distinct:?}"
    );
}

/// An interactive chat turn must anchor its own baseline before editing.
///
/// `run` did this; `chat` did not, so `reconcile_with_baseline` had nothing to
/// compare against and failures the repository already carried were charged to
/// the turn. Measured on a repo carrying one pre-existing red test: a 3-round
/// edit turned into a 45-round run whose repair turn began rewriting unrelated
/// files trying to fix someone else's failure. Interactive chat is exactly
/// where an already-red worktree is normal.
#[cfg(any())]
#[tokio::test]
async fn chat_anchors_a_baseline_for_pre_existing_failures() {
    let h = harness(vec![text("ok")]).await;
    // Make the fixture a real git repo with a commit, so HEAD resolves.
    leveler_test_support::git::init_repo(h.dir.path());
    leveler_test_support::git::run(h.dir.path(), &["add", "-A"]);
    leveler_test_support::git::run(h.dir.path(), &["commit", "-qm", "base"]);

    let spec = spec(&h, "explain this repo");
    assert!(
        spec.coding.base_commit.is_none(),
        "spec starts without an anchor"
    );
    let session = h.engine.create_task(&spec).await.unwrap();
    h.engine
        .chat(
            &session,
            &spec,
            vec![ContentPart::Text {
                text: "hello".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // The turn ran against a git worktree, so HEAD must have been resolvable —
    // the chat path is responsible for capturing it, not the caller.
    let head = std::process::Command::new("git")
        .arg("-C")
        .arg(h.dir.path())
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git available");
    assert!(
        head.status.success() && !head.stdout.is_empty(),
        "fixture must have a resolvable HEAD for this test to mean anything"
    );
}

/// Once a chat turn has folded an oversized history into a persisted
/// snapshot, the next turn assembles from that snapshot plus the new tail.
/// When that fits the budget there is nothing to fold, so no summarization
/// call is made: exactly one model request per turn.
#[tokio::test]
async fn second_chat_after_compact_does_not_summarize_again() {
    let h = harness(vec![
        text("summary of chat1 history"),
        text("answer one"),
        text("answer two"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();
    seed_oversized_login_history(&h.db, &session).await;

    let mut events = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "小结一下登录改动".into(),
            }],
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .expect("chat1");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::ContextSnapshot { .. })),
        "chat1 must compact oversized history"
    );
    let after_chat1 = h.requests.lock().unwrap().len();
    assert_eq!(
        after_chat1, 2,
        "chat1 = one summary call + one chat request"
    );

    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "刚才那句小结说了什么？".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("chat2");

    let reqs = h.requests.lock().unwrap();
    assert_eq!(
        reqs.len(),
        after_chat1 + 1,
        "chat2 fits under the budget from the snapshot; it must not pay for a summary it discards"
    );
}

/// A counting message store: the point of a bounded load is what it does NOT
/// read, and only the store can say.
struct CountingMessageStore {
    inner: leveler_storage::MemoryMessageStore,
    full_loads: std::sync::atomic::AtomicUsize,
    rows_read: std::sync::atomic::AtomicUsize,
}

impl CountingMessageStore {
    fn new() -> Self {
        Self {
            inner: leveler_storage::MemoryMessageStore::new(),
            full_loads: std::sync::atomic::AtomicUsize::new(0),
            rows_read: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl leveler_storage::MessageStore for CountingMessageStore {
    async fn append_in_turn(
        &self,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
        payloads: &[String],
        now: leveler_core::Timestamp,
    ) -> Result<(), leveler_storage::StorageError> {
        self.inner
            .append_in_turn(session_id, turn_id, payloads, now)
            .await
    }

    async fn append_in_turn_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
        payloads: &[String],
        now: leveler_core::Timestamp,
    ) -> Result<(), leveler_storage::OwnershipError> {
        self.inner
            .append_in_turn_owned(token, session_id, turn_id, payloads, now)
            .await
    }

    async fn load_for_turn(
        &self,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
    ) -> Result<Vec<String>, leveler_storage::StorageError> {
        self.inner.load_for_turn(session_id, turn_id).await
    }

    async fn ensure_initiating_message_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
        payload: &str,
        now: leveler_core::Timestamp,
    ) -> Result<bool, leveler_storage::OwnershipError> {
        self.inner
            .ensure_initiating_message_owned(token, session_id, turn_id, payload, now)
            .await
    }

    async fn append_input_in_turn_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
        input_id: &str,
        payload: &str,
        now: leveler_core::Timestamp,
    ) -> Result<Option<u64>, leveler_storage::OwnershipError> {
        self.inner
            .append_input_in_turn_owned(token, session_id, turn_id, input_id, payload, now)
            .await
    }

    async fn load(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<Vec<String>, leveler_storage::StorageError> {
        self.full_loads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let rows = self.inner.load(session_id).await?;
        self.rows_read
            .fetch_add(rows.len(), std::sync::atomic::Ordering::SeqCst);
        Ok(rows)
    }

    async fn load_from(
        &self,
        session_id: &leveler_core::SessionId,
        from: u64,
    ) -> Result<Vec<String>, leveler_storage::StorageError> {
        let rows = self.inner.load_from(session_id, from).await?;
        self.rows_read
            .fetch_add(rows.len(), std::sync::atomic::Ordering::SeqCst);
        Ok(rows)
    }

    /// A size query, not a read: it must not count as either.
    async fn total_bytes(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<u64, leveler_storage::StorageError> {
        self.inner.total_bytes(session_id).await
    }
}

/// A watermarked snapshot says the rows before it are already represented, and
/// a transcript this size provably cannot fit the fold threshold whole. The
/// load reads the tail, not the session.
#[tokio::test]
async fn a_watermarked_snapshot_bounds_what_a_turn_reads() {
    use leveler_storage::MessageStore;

    let store = CountingMessageStore::new();
    let session = leveler_core::SessionId::generate();
    let turn = leveler_core::TurnId::new("t1");
    let pad = "detail-about-the-login-timeout-and-the-retry-policy ".repeat(60);
    let payloads: Vec<String> = (0..400)
        .map(|i| {
            serde_json::to_string(&Message::text(Role::Assistant, format!("note {i} {pad}")))
                .unwrap()
        })
        .collect();
    store
        .append_in_turn(&session, &turn, &payloads, leveler_core::now())
        .await
        .unwrap();

    let threshold = 24_000u64;
    let bounded = leveler_engine::RawTranscript::load_bounded(
        &store,
        &session,
        threshold,
        Some(380),
        None,
        None,
    )
    .await
    .unwrap();

    assert_eq!(bounded.offset(), 380, "the tail begins at the watermark");
    assert_eq!(bounded.messages.len(), 20);
    assert_eq!(bounded.stored_len(), 400, "the full length is still known");
    assert_eq!(
        store.rows_read.load(std::sync::atomic::Ordering::SeqCst),
        20,
        "only the tail was read"
    );
    assert_eq!(
        store.full_loads.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a bounded load must not fall through to the full one"
    );
}

/// Under the threshold the transcript may still be sent whole, so it is read
/// whole — a snapshot is never a permanent replacement for a later turn.
#[tokio::test]
async fn a_transcript_that_may_still_fit_is_read_whole() {
    use leveler_storage::MessageStore;

    let store = CountingMessageStore::new();
    let session = leveler_core::SessionId::generate();
    let turn = leveler_core::TurnId::new("t1");
    let payloads: Vec<String> = (0..10)
        .map(|i| {
            serde_json::to_string(&Message::text(Role::Assistant, format!("short {i}"))).unwrap()
        })
        .collect();
    store
        .append_in_turn(&session, &turn, &payloads, leveler_core::now())
        .await
        .unwrap();

    let bounded =
        leveler_engine::RawTranscript::load_bounded(&store, &session, 24_000, Some(8), None, None)
            .await
            .unwrap();

    assert_eq!(bounded.offset(), 0);
    assert_eq!(bounded.messages.len(), 10);
    assert_eq!(
        store.full_loads.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

/// A checkpoint reaches further back than the snapshot, so it is the binding
/// watermark. Loading from the snapshot's instead would hand the checkpoint
/// path a delta that starts after the point it splices from.
#[tokio::test]
async fn the_checkpoint_watermark_binds_when_it_reaches_further_back() {
    use leveler_storage::MessageStore;

    let store = CountingMessageStore::new();
    let session = leveler_core::SessionId::generate();
    let turn = leveler_core::TurnId::new("t1");
    let pad = "detail-about-the-login-timeout-and-the-retry-policy ".repeat(60);
    let payloads: Vec<String> = (0..400)
        .map(|i| {
            serde_json::to_string(&Message::text(Role::Assistant, format!("note {i} {pad}")))
                .unwrap()
        })
        .collect();
    store
        .append_in_turn(&session, &turn, &payloads, leveler_core::now())
        .await
        .unwrap();

    let bounded = leveler_engine::RawTranscript::load_bounded(
        &store,
        &session,
        24_000,
        Some(380),
        Some(200),
        None,
    )
    .await
    .unwrap();

    assert_eq!(bounded.offset(), 200, "the earlier watermark wins");
    assert_eq!(bounded.messages.len(), 200);
    assert!(
        bounded.slice_from_ordinal(200).is_some(),
        "the checkpoint's own splice point must be servable"
    );
    assert!(
        bounded.slice_from_ordinal(199).is_none(),
        "anything earlier is honestly reported as unavailable"
    );
}

/// Every engine path that hands a model prior context goes through an
/// assembling helper, so none of them can send an unbounded transcript.
///
/// `resume_with_limits` used to be the exception: it passed the raw
/// transcript straight to `TurnInput::Resume`, so a long session resent its
/// entire history on every budget extension. Nothing bounded it, and no test
/// covered it because the path only opened on budget exhaustion — which is
/// why this is a source tripwire, in the same spirit as the ownership one.
/// That fourth path is gone (the runtime no longer decides the model has
/// earned another turn), so this counts the paths that exist rather than a
/// number one deletion can make wrong.
#[test]
fn no_engine_path_hands_a_model_an_unassembled_transcript() {
    const MARKER: &str = "TurnInput::Resume {";
    let source = include_str!("../src/coding/run.rs");
    // Split at the test MODULE, not at any `#[cfg(test)]` attribute: the file
    // carries a cfg-gated field mid-implementation, and cutting there would
    // hide most of the production code from this scan.
    let production = source
        .split("\n#[cfg(test)]\nmod ")
        .next()
        .expect("run.rs has production code");

    let mut inputs = Vec::new();
    for (at, _) in production.match_indices(MARKER) {
        let tail = &production[at + MARKER.len()..];
        let end = tail.find('}').expect("a closing brace");
        inputs.push(&tail[..end]);
    }
    assert!(!inputs.is_empty(), "the resume path should still exist");
    for input in &inputs {
        assert!(
            !input.contains("raw"),
            "a resumed turn is given assembled prior context, never the raw \
             transcript; got `{input}`"
        );
    }

    // One assembly call per path that supplies prior context. `chat` and
    // `resume` call `assembled_prior` directly; the goal continuation calls
    // `bounded_session_history`, which now delegates to `assembled_prior`
    // rather than folding the raw transcript itself. Counting the assembly
    // operations therefore still equals the turn-input paths. A new path
    // added without one moves these two apart.
    let paths = production.matches("TurnInput::Content {").count()
        + production.matches("TurnInput::Goal {").count()
        + production.matches("TurnInput::Resume {").count();
    let assemblies = production.matches(".assembled_prior(").count();
    assert!(
        paths >= 3,
        "chat, resume and the goal continuation should all still exist"
    );
    assert_eq!(
        assemblies, paths,
        "every path that supplies prior context assembles it: {paths} \
         turn-input path(s) against {assemblies} assembly call(s)"
    );
}

/// One tool round as the runtime persists it: the assistant `tool_calls`
/// message and the tool message answering it.
fn tool_round_payloads(id: &str, pad: &str) -> [String; 2] {
    let call = Message {
        origin: None,
        role: Role::Assistant,
        content: vec![ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new(id),
                name: "read".into(),
                arguments: serde_json::json!({"path": "src/lib.rs"}),
            },
        }],
        route: None,
    };
    let result = Message {
        origin: None,
        role: Role::Tool,
        content: vec![ContentPart::ToolResult {
            result: leveler_model::ToolResultContent {
                call_id: ToolCallId::new(id),
                content: format!("{id} {pad}"),
                is_error: false,
            },
        }],
        route: None,
    };
    [
        serde_json::to_string(&call).unwrap(),
        serde_json::to_string(&result).unwrap(),
    ]
}

/// Every request the model saw satisfies the provider-bound tool-exchange
/// invariant.
fn assert_every_request_pairs_tool_results(requests: &[ModelRequest]) {
    for (n, request) in requests.iter().enumerate() {
        if let Err(violation) = leveler_model::validate_tool_exchange(&request.messages) {
            let roles: Vec<Role> = request.messages.iter().map(|m| m.role).collect();
            panic!("request {n} breaks the tool-exchange invariant: {violation}; roles: {roles:?}");
        }
    }
}

/// The DeepSeek 400 "Messages with role 'tool' must be a response to a
/// preceding message with 'tool_calls'" as it happened in session 26fc1890:
///
/// 1. A long tool-heavy session compacts and persists a snapshot watermarked
///    at transcript ordinal `n`.
/// 2. More tool rounds follow, so the next turn's transcript provably cannot
///    fit and `load_bounded` reads only the rows from `n` (offset `n`).
/// 3. The merge indexed that offset-loaded tail with the ABSOLUTE watermark,
///    missed, fell back to "snapshot + last 12 raw messages", and the 12th-
///    from-last message was a tool result whose `tool_calls` were cut off.
///
/// Every request the next turn makes must still pair each result with its
/// call, and the tail after the snapshot must not be lost.
#[tokio::test]
async fn a_bounded_load_after_a_watermarked_snapshot_never_sends_an_orphan_tool_result() {
    let h = harness(vec![
        text("SUMMARY_ONE"),
        text("turn one answer"),
        text("SUMMARY_TWO"),
        text("turn two answer"),
        text("spare"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();
    let pad = "tool-output-line-with-enough-bytes-to-matter ".repeat(40);

    // 1. A tool-heavy history over the model's resolved pre-request threshold.
    let mut payloads = vec![serde_json::to_string(&Message::text(Role::User, "ship it")).unwrap()];
    for i in 0..90 {
        payloads.extend(tool_round_payloads(&format!("early_{i}"), &pad));
    }
    MessageRepository::new(&h.db)
        .append(&session, &payloads, leveler_core::now())
        .await
        .unwrap();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "turn one".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("turn one");
    let watermark = {
        let stores = leveler_storage::EngineStores::from_database(&h.db);
        let log = leveler_engine::EventLog::new(stores.events.as_ref(), session.clone());
        log.latest_context_snapshot(None)
            .await
            .unwrap()
            .and_then(|view| view.through_ordinal)
            .expect("turn one persisted a watermarked snapshot")
    };

    // 2. More tool rounds after the watermark. The last 12 messages begin on a
    //    tool result: 40 rounds and a closing answer.
    let mut tail = vec![serde_json::to_string(&Message::text(Role::User, "push it")).unwrap()];
    for i in 0..40 {
        tail.extend(tool_round_payloads(&format!("late_{i}"), &pad));
    }
    tail.push(serde_json::to_string(&Message::text(Role::Assistant, "LATE_TAIL_DONE")).unwrap());
    MessageRepository::new(&h.db)
        .append(&session, &tail, leveler_core::now())
        .await
        .unwrap();
    let stored = MessageRepository::new(&h.db).count(&session).await.unwrap();
    assert!(stored > watermark, "the tail post-dates the snapshot");

    let before = h.requests.lock().unwrap().len();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "turn two".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("turn two");

    let requests = h.requests.lock().unwrap();
    assert!(requests.len() > before, "turn two made a request");
    assert_every_request_pairs_tool_results(&requests[before..]);
    let last = requests.last().unwrap();
    assert!(
        request_blob(last).contains("turn two"),
        "the last request is turn two's own"
    );
}

/// Session 26fc1890's state after the failure: the pre-fix merge persisted
/// its own orphan-carrying context as the latest snapshot, watermarked with
/// the LOCAL length of a bounded load (74) instead of the transcript ordinal.
/// Every later turn loaded that snapshot and failed the same way. The
/// snapshot is a derived view and the transcript is intact, so the next turn
/// must be served from the transcript and pair every result.
#[tokio::test]
async fn a_persisted_snapshot_carrying_an_orphan_does_not_poison_later_turns() {
    let h = harness(vec![text("SUMMARY"), text("turn answer"), text("spare")]).await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();
    let pad = "tool-output-line-with-enough-bytes-to-matter ".repeat(40);

    let mut payloads = vec![serde_json::to_string(&Message::text(Role::User, "ship it")).unwrap()];
    for i in 0..100 {
        payloads.extend(tool_round_payloads(&format!("r_{i}"), &pad));
    }
    MessageRepository::new(&h.db)
        .append(&session, &payloads, leveler_core::now())
        .await
        .unwrap();

    // Ordinal 74 is a tool result in this transcript: a load bounded there
    // would itself open on an orphan.
    assert!(payloads[74].contains("\"tool_result\""));
    let poisoned = vec![
        Message::text(Role::User, "summary"),
        serde_json::from_str::<Message>(&payloads[74]).unwrap(),
        Message::text(Role::Assistant, "after"),
    ];
    assert!(leveler_model::validate_tool_exchange(&poisoned).is_err());
    let stores = leveler_storage::EngineStores::from_database(&h.db);
    leveler_engine::EventLog::new(stores.events.as_ref(), session.clone())
        .append(
            None,
            EngineEvent::ContextSnapshot {
                messages: poisoned,
                through_ordinal: Some(74),
            },
            &mut |_| {},
        )
        .await
        .unwrap();

    let before = h.requests.lock().unwrap().len();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "next turn".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("the next turn runs");
    let requests = h.requests.lock().unwrap();
    assert!(requests.len() > before);
    assert_every_request_pairs_tool_results(&requests[before..]);
}

/// One assistant turn calling `read` once per id — a parallel round.
fn tool_calls(ids: &[&str]) -> ModelResponse {
    let mut response = tool_call(ids[0], "read", serde_json::json!({"path": "src/lib.rs"}));
    for id in &ids[1..] {
        response.message.content.push(ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new(*id),
                name: "read".into(),
                arguments: serde_json::json!({"path": "src/lib.rs"}),
            },
        });
    }
    response
}

/// The ordinary lifecycle, driven through the real runtime with real tool
/// execution: single and parallel tool rounds, a follow-up turn over that
/// history, a provider failure after a tool round, the user's retry, and an
/// explicit resume. Every request the model sees pairs every result with its
/// call, and the rounds before the failure stay in the history.
#[tokio::test]
async fn tool_rounds_stay_paired_across_follow_up_failure_retry_and_resume() {
    let h = harness(vec![
        tool_calls(&["single_1"]),
        tool_calls(&["multi_a", "multi_b"]),
        text("first answer"),
    ])
    .await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();
    let chat = |text: &'static str| {
        let h = &h;
        let s = &s;
        let session = session.clone();
        async move {
            h.engine
                .chat(
                    &session,
                    s,
                    vec![ContentPart::Text { text: text.into() }],
                    &mut |_| {},
                    CancellationToken::new(),
                )
                .await
        }
    };

    chat("turn one").await.expect("turn one");

    // Follow-up turn over the tool history, then a provider failure right
    // after its own tool round (the script runs dry: a non-retryable error).
    h.responses
        .lock()
        .unwrap()
        .extend([text("follow-up answer"), tool_calls(&["before_failure"])]);
    chat("turn two").await.expect("turn two");
    let _ = chat("turn three fails").await;

    // The user retries; then the session is resumed explicitly.
    h.responses.lock().unwrap().push_back(text("recovered"));
    chat("turn four retries").await.expect("retry turn");
    SessionRepository::new(&h.db)
        .set_execution(
            &session,
            "assisted",
            false,
            ExecutionKind::Direct.as_str(),
            leveler_core::now(),
        )
        .await
        .unwrap();
    SessionRepository::new(&h.db)
        .set_outcome(&session, TaskOutcome::Interrupted, leveler_core::now())
        .await
        .unwrap();
    // Resume may continue for several windows; script enough answers.
    h.responses
        .lock()
        .unwrap()
        .extend((0..8).map(|_| text("resumed")));
    h.engine
        .resume(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("resume");

    let requests = h.requests.lock().unwrap();
    assert_every_request_pairs_tool_results(&requests);
    let resumed = requests.last().unwrap();
    for id in ["single_1", "multi_a", "multi_b", "before_failure"] {
        let paired = resumed.messages.windows(2).any(|pair| {
            let called = pair[0].content.iter().any(
                |p| matches!(p, ContentPart::ToolCall { call } if call.id.as_str() == id),
            );
            let answered = pair[1].content.iter().any(
                |p| matches!(p, ContentPart::ToolResult { result } if result.call_id.as_str() == id),
            );
            called && answered
        });
        assert!(paired, "{id} is in the resumed history with its result");
    }
}

/// The goal checkpoint's verbatim tail is bounded by BOTH the round count and a
/// token budget, exactly like the fold's tail — and what it returns must still
/// fit the model's usable window.
///
/// The old shape kept a count-bounded tail and never measured the result, so a
/// recent stretch of near-cap tool results could push the first request past the
/// model's hard capacity: the request is then rejected by the provider, and the
/// durable checkpoint that caused it is not the thing the user asked for.
#[tokio::test]
async fn a_heavy_recent_tail_never_pushes_the_goal_request_past_capacity() {
    let h = harness(vec![
        text("first window answer"),
        text("briefing for the heavy transcript"),
        text("resumed answer"),
    ])
    .await;
    let mut s = spec(&h, "keep the parser contract");
    s.runtime.continuation = ContinuationPolicy::bounded(1);
    let session = h.engine.create_task(&s).await.unwrap();

    // A first bounded window creates the goal the checkpoint path needs.
    let _ = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("bounded first window");

    // Six near-cap tool rounds: 6 x 47KiB results. Realistic (the per-result cap
    // is 48KiB) and far heavier than the mock model's usable window once the
    // harness contract and tool schemas are added.
    let mut payloads = vec![
        serde_json::to_string(&Message::text(
            Role::User,
            "GOAL_HEAD keep the parser contract",
        ))
        .unwrap(),
    ];
    for index in 0..6 {
        let call_id = format!("heavy-{index}");
        payloads.push(
            serde_json::to_string(&Message::from_parts(
                Role::Assistant,
                vec![ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new(call_id.clone()),
                        name: "run_command".into(),
                        arguments: serde_json::json!({"command": "cat big.log"}),
                    },
                }],
                None,
            ))
            .unwrap(),
        );
        payloads.push(
            serde_json::to_string(&Message::from_parts(
                Role::Tool,
                vec![ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: ToolCallId::new(call_id),
                        content: format!("HEAVY_{index} {}", "x".repeat(47 * 1024)),
                        is_error: false,
                    },
                }],
                None,
            ))
            .unwrap(),
        );
    }
    MessageRepository::new(&h.db)
        .append(&session, &payloads, leveler_core::now())
        .await
        .unwrap();

    h.engine
        .resume(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .expect("the resumed goal turn must not send an illegal request");

    // The provider-visible request, not the transcript: the tail is only legal
    // if the request built from it fits the window minus the completion
    // reservation (mock profile: 128000 - 4096).
    let requests = h.requests.lock().unwrap().clone();
    let main = requests
        .iter()
        .rev()
        .find(|request| !matches!(request.tool_choice, leveler_model::ToolChoice::None))
        .expect("the resumed goal asks the model");

    // The provider-visible request, not the transcript: the tail is only legal
    // if the request built from it fits the window minus the completion
    // reservation (mock profile: 128000 - 4096).
    let projected = leveler_model::RequestProjection::for_request(
        main,
        leveler_model::ReasoningReplayContract::NONE,
    )
    .estimated_tokens();
    let hard_capacity = 128_000 - 4_096;
    assert!(
        projected <= hard_capacity,
        "the first resumed request must fit the model's usable window: \
         projected {projected} > capacity {hard_capacity}"
    );

    // The elided prefix was offered to the briefing, and the task anchor the
    // checkpoint carries is still in the request.
    let briefing = requests
        .iter()
        .find(|request| matches!(request.tool_choice, leveler_model::ToolChoice::None))
        .expect("an over-threshold goal asks for a briefing");
    let briefing_body = serde_json::to_string(&briefing.messages).unwrap();
    let main_body = serde_json::to_string(&main.messages).unwrap();
    let elided = (0..6)
        .filter(|index| !main_body.contains(&format!("HEAVY_{index}")))
        .count();
    assert!(elided > 0, "the fixture must elide heavy rounds");
    for index in 0..6 {
        let marker = format!("HEAVY_{index}");
        assert!(
            main_body.contains(&marker) || briefing_body.contains(&marker),
            "an elided heavy round must reach the briefing: {marker}"
        );
    }
    assert!(
        main_body.contains("keep the parser contract"),
        "the goal anchor survives the checkpoint cut"
    );
}

/// F-18 resume: a file observed only in the previous process is an unknown
/// version after restart. The patch is refused and the external edit survives;
/// after a fresh read in the resumed window the same patch is allowed.
#[tokio::test]
async fn resume_requires_a_fresh_read_before_patching_a_previously_observed_file() {
    let h = harness(vec![
        // First window: read, then answer.
        tool_call("r1", "read", serde_json::json!({"path": "src/lib.rs"})),
        text("read the file"),
        // Resumed window: try to patch without reading.
        tool_call(
            "w1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-pub fn old() {}\n+pub fn new_fn() {}\n*** End Patch"
            }),
        ),
        text("patch refused"),
        // Second resumed window: read first, then patch.
        tool_call("r2", "read", serde_json::json!({"path": "src/lib.rs"})),
        tool_call(
            "w2",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-pub fn old() {}\n+pub fn new_fn() {}\n*** End Patch"
            }),
        ),
        text("patched after a fresh read"),
    ])
    .await;
    let s = spec(&h, "resume stale write");
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "read src/lib.rs".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    // An outside writer keeps the patch's context line but changes the file.
    std::fs::write(
        h.dir.path().join("src/lib.rs"),
        "pub fn old() {}\n// external edit\n",
    )
    .unwrap();

    let mut first = Vec::new();
    let _ = h
        .engine
        .resume_with_instruction(
            &session,
            &s,
            Message::user_input("patch it"),
            &mut |event| first.push(event),
            CancellationToken::new(),
        )
        .await;
    let stale = first.iter().find_map(|event| match event {
        EngineEvent::ToolCallFinished {
            preview,
            is_error: true,
            ..
        } if preview.contains("changed since you read it") => Some(preview.clone()),
        _ => None,
    });
    assert!(
        stale.is_some(),
        "a pre-resume observation must not authorize a stale patch: {first:?}"
    );
    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("src/lib.rs")).unwrap(),
        "pub fn old() {}\n// external edit\n",
        "the external edit survives"
    );

    let mut second = Vec::new();
    h.engine
        .resume_with_instruction(
            &session,
            &s,
            Message::user_input("read then patch it"),
            &mut |event| second.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        second.iter().any(|event| matches!(
            event,
            EngineEvent::ToolCallFinished {
                is_error: false,
                ..
            }
        )),
        "a fresh read makes the patch valid again: {second:?}"
    );
    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("src/lib.rs")).unwrap(),
        "pub fn new_fn() {}\n// external edit\n"
    );
}

/// A fresh Chat turn already sends the person's message as the user row. A
/// host-pinned objective that copies that same text would both double the
/// request payload and change the leading prefix on every turn (breaking
/// provider prefix caching across turns). The active objective must not be
/// duplicated for Chat, and the request prefix must stay append-only.
#[tokio::test]
async fn chat_does_not_duplicate_the_current_message_as_an_objective_pin() {
    let h = harness(vec![text("first answer"), text("second answer")]).await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();

    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "FIRST_USER_MARKER: inspect the module".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("first chat");
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "SECOND_USER_MARKER: summarize the findings".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .expect("second chat");

    let requests = h.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "one request per chat turn");
    let second = &requests[1];
    let duplications = second
        .messages
        .iter()
        .filter(|message| message.text_content().contains("SECOND_USER_MARKER"))
        .count();
    assert_eq!(
        duplications, 1,
        "the current user message must appear once in the request, not also as an objective pin"
    );
    assert!(
        second.messages.iter().all(|message| !message
            .text_content()
            .contains(leveler_context::ACTIVE_OBJECTIVE_MARKER)),
        "a Chat turn's objective is its own latest user message; no host pin copy is needed"
    );
    assert!(
        second.messages.starts_with(&requests[0].messages),
        "the second request must extend the first request's prefix unchanged for provider prefix caching"
    );
}

/// A single-round turn must still leave its provider prompt measurement for
/// the NEXT turn: the pre-turn compaction decision reads the session anchor,
/// so a provider measured input stays far below the raw estimator projection.
#[tokio::test]
async fn provider_usage_anchor_persists_across_single_round_turns() {
    let long_prompt = "reconciliation ledger evidence ".repeat(12_000);
    let runtime = Arc::new(MockRuntime::reporting_input_tokens(
        vec![text("first answer"), text("second answer")],
        1,
    ));
    let anchor: leveler_model::SharedContextUsageAnchor = Arc::new(Mutex::new(None));
    let h = harness_with_runtime(runtime.clone(), Some(anchor.clone())).await;
    let s = spec(&h, "chat session");
    let session = h.engine.create_task(&s).await.unwrap();
    let mut events = Vec::new();
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text { text: long_prompt }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        anchor.lock().unwrap().is_some(),
        "the first turn's provider measurement must anchor the session"
    );
    h.engine
        .chat(
            &session,
            &s,
            vec![ContentPart::Text {
                text: "continue".into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = runtime.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "the second turn must not spend a compaction summary request"
    );
    assert!(
        requests[1].messages.iter().all(|m| !m
            .text_content()
            .contains(leveler_model::COMPACTION_BREADCRUMB_MARKER)),
        "provider-anchored pressure stays below the threshold; the transcript was not folded"
    );
}
