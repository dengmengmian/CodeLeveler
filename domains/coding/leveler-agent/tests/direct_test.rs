//! End-to-end DirectStrategy tests (plan B3): a scripted model runtime drives
//! the engine and every side of persistence is asserted — turns, turn-stamped
//! messages, the append-only event log, and the terminal outcome column.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_agent::coding::{CodingRuntime, ExecutorFactory, TaskSpec};
use leveler_agent::{AutoClarify, StopReason};
use leveler_core::{RequestId, ToolCallId};
use leveler_engine::{EngineEvent, ExecutionKind, TaskEngine, TaskOutcome};
use leveler_execution::{AutoApprove, PermissionProfile, Workspace};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall,
};
use leveler_storage::{
    Database, EventRepository, GoalStore, MessageRepository, SessionRepository, TurnRepository,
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

/// The exact acceptance command the scripted model runs and cites.
///
/// Git Bash's MSYS `sh` cannot initialize its named objects inside the Windows
/// Low-integrity sandbox, so the Windows fixture uses a native cmd check with
/// the same contract: it exits non-zero unless all three stage files exist.
#[cfg(windows)]
const VERIFY_COMMAND: &str = "cmd /C .\\verify.cmd";
#[cfg(not(windows))]
const VERIFY_COMMAND: &str = "sh ./verify.sh";

const VERIFY_UNIX_EXISTS: &str =
    "set -e\nfor f in stage-1.txt stage-2.txt stage-3.txt; do test -f \"$f\"; done\n";
const VERIFY_WINDOWS_EXISTS: &str = "@echo off\r\n\
     if not exist stage-1.txt exit 1\r\n\
     if not exist stage-2.txt exit 1\r\n\
     if not exist stage-3.txt exit 1\r\n";
const VERIFY_UNIX_CONTENT: &str = "set -e\ngrep -qx 'stage 1' stage-1.txt\n\
     grep -qx 'stage 2' stage-2.txt\ngrep -qx 'stage 3' stage-3.txt\n";
const VERIFY_WINDOWS_CONTENT: &str = "@echo off\r\n\
     powershell -NoProfile -Command \"$want = @{ 'stage-1.txt' = 'stage 1'; 'stage-2.txt' = 'stage 2'; 'stage-3.txt' = 'stage 3' }; foreach ($k in $want.Keys) { if ((Get-Content -Raw $k).Trim() -ne $want[$k]) { exit 1 } }\"\r\n";

fn write_verify_fixture(dir: &std::path::Path, unix_script: &str, windows_script: &str) {
    #[cfg(windows)]
    {
        let _ = unix_script;
        std::fs::write(dir.join("verify.cmd"), windows_script).unwrap();
    }
    #[cfg(not(windows))]
    {
        let _ = windows_script;
        std::fs::write(dir.join("verify.sh"), unix_script).unwrap();
    }
}

/// The user-facing phrase the goal text uses. The declared *target* may be the
/// native Windows equivalent, but the source quote still has to come from the
/// user's own text.
const VERIFY_QUOTE: &str = "sh ./verify.sh";

fn verification_tool_call() -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!({
            "program": "cmd",
            "args": ["/C", ".\\verify.cmd"],
            "reason": "run the acceptance checks after the last change"
        })
    } else {
        serde_json::json!({
            "program": "sh",
            "args": ["./verify.sh"],
            "reason": "run the acceptance script after the last change"
        })
    }
}

struct MockRuntime {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

/// Append the answer a real model must write after it resolves its goal.
///
/// The runtime takes one delivery round after `update_goal` when the resolving
/// round carried no text: resolving a goal settles it, but the person still has
/// to be told what happened. A script that ends on the `update_goal` call is
/// exactly that shape, so the scripted model says what it summarized — the
/// fixture states the contract instead of relying on the turn ending on a tool
/// call.
fn with_delivery(mut responses: Vec<ModelResponse>) -> Vec<ModelResponse> {
    let summary = responses.last().and_then(|response| {
        if !response.message.text_content().trim().is_empty() {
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
        let answer = if summary.is_empty() {
            "Done: the goal is resolved and reported.".to_string()
        } else {
            summary
        };
        responses.push(text(&answer));
    }
    responses
}

impl MockRuntime {
    fn new(responses: Vec<ModelResponse>) -> Self {
        let responses = with_delivery(responses);
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl ModelRuntime for MockRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        // A compaction summary request is the runtime's own call, not a
        // scripted model step: answer it without consuming the conversation.
        let is_summary = request.tool_choice == leveler_model::ToolChoice::None;
        self.requests.lock().unwrap().push(request);
        if is_summary {
            return Ok(ModelResponse {
                request_id: RequestId::generate(),
                message: Message::text(Role::Assistant, "briefing about earlier rounds"),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage::default(),
            });
        }
        self.responses.lock().unwrap().pop_front().ok_or_else(|| {
            ModelError::new(leveler_model::ModelErrorKind::Other, "no more responses")
        })
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        // One shared definition of response→stream semantics (phase 6).
        let response = self.generate(request, cancellation).await?;
        Ok(leveler_model::stream_from_response(response))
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
            },
            // Priced, so a run exercises the cost half of spend accounting
            // rather than leaving every row unpriced and every cost zero.
            "pricing": {
                "input_usd_per_mtok": 1.0,
                "output_usd_per_mtok": 4.0,
                "cached_input_usd_per_mtok": 0.1
            }
        }))
        .unwrap())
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

fn text(value: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, value),
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    }
}

/// The model's structured scope declaration: `(kind, text, target, quote)` per
/// requirement, where `quote` must occur verbatim in the user's newest message.
/// The harness never derives requirements from the goal's prose.
fn declare_requirements(id: &str, requirements: &[(&str, &str, &str, &str)]) -> ModelResponse {
    let operations: Vec<serde_json::Value> = requirements
        .iter()
        .map(|(kind, text, target, quote)| {
            serde_json::json!({
                "op": "add",
                "kind": kind,
                "text": text,
                "target": target,
                "source_quote": quote,
            })
        })
        .collect();
    tool_call(
        id,
        "declare_scope",
        serde_json::json!({"operations": operations}),
    )
}

/// The three staged files most goal-mode fixtures ask for (R1..R3).
fn declare_stages(id: &str) -> ModelResponse {
    declare_requirements(
        id,
        &[
            (
                "artifact",
                "stage-1.txt exists with stage 1",
                "stage-1.txt",
                "stage-1.txt",
            ),
            (
                "artifact",
                "stage-2.txt exists with stage 2",
                "stage-2.txt",
                "stage-2.txt",
            ),
            (
                "artifact",
                "stage-3.txt exists with stage 3",
                "stage-3.txt",
                "stage-3.txt",
            ),
        ],
    )
}

fn patch_then_resolve() -> Vec<ModelResponse> {
    vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n pub fn old() {}\n+pub fn added() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the function", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
    ]
}

/// Understand JSON with a required AC that greps the patch fixture (`pub fn added`).
fn understand_met_required_ac() -> ModelResponse {
    let hint = grep_hint("pub fn added", "src/lib.rs");
    text(&format!(
        r#"{{"goal":"add a function","task_type":"feature","constraints":[],
        "acceptance_criteria":[{{"id":"AC-1","description":"added() exists",
        "verification_hint":"{hint}","required":true}}],
        "out_of_scope":[],"risk":"low","uncertainties":[]}}"#
    ))
}

/// Goal turn + understand that proves required acceptance (impl-class Verified path).
fn patch_resolve_and_proven_ac() -> Vec<ModelResponse> {
    let mut v = patch_then_resolve();
    v.push(understand_met_required_ac());
    v
}

struct Harness {
    engine: CodingRuntime,
    db: Database,
    dir: tempfile::TempDir,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

async fn harness(responses: Vec<ModelResponse>) -> Harness {
    harness_with(responses, PermissionProfile::Assisted, |_| {}).await
}

/// [`harness`], with the workspace profile and an extra setup pass over the
/// fresh workspace directory. Repository-operation fixtures need both: a real
/// git repo to move HEAD in, and the unrestricted profile that a `.git` write
/// only ever runs under.
async fn harness_with(
    responses: Vec<ModelResponse>,
    profile: PermissionProfile,
    setup: impl FnOnce(&std::path::Path),
) -> Harness {
    harness_with_overrides(responses, profile, setup, None).await
}

/// [`harness_with`] plus the executor overrides a policy-shaped fixture needs
/// (the context threshold is one: it comes from the resolved policy, not from
/// a task field).
async fn harness_with_overrides(
    responses: Vec<ModelResponse>,
    profile: PermissionProfile,
    setup: impl FnOnce(&std::path::Path),
    overrides: Option<leveler_agent::coding::policy::ExecutionOverrides>,
) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    setup(dir.path());
    let workspace = Workspace::new(dir.path()).unwrap();
    let tool_context = ToolContext::with_environment(
        workspace,
        profile,
        Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )),
    )
    .trust_all_definitions_for_tests();
    let runtime = Arc::new(MockRuntime::new(responses));
    let requests = runtime.requests.clone();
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
            context_usage_anchor: None,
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
            commit_co_author: true,
            overrides,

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
    }
}

/// A running turn left by a process that died: opened under the ownership of a
/// boot of this runtime that has since ended.
async fn crashed_turn(
    db: &Database,
    session: &leveler_core::SessionId,
    kind: &str,
) -> leveler_storage::TurnRecord {
    let stores = leveler_storage::EngineStores::from_database(db);
    let dead = TaskEngine {
        stores: stores.clone(),
        runtime_id: leveler_core::RuntimeId::new("rt-test"),
        boot: leveler_engine::EngineBoot {
            id: leveler_core::BootId::generate(),
            liveness: std::sync::Arc::new(leveler_test_support::TestBoots::new()),
        },
    };
    let token = dead.acquire_ownership(session).await.unwrap();
    stores
        .turns
        .start_owned(&token, session, kind, None, leveler_core::now())
        .await
        .unwrap()
}

#[tokio::test]
async fn factory_reasoning_override_reaches_every_model_request() {
    let mut h = harness(vec![tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "done", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
    )])
    .await;
    h.engine.factory.overrides = Some(leveler_agent::coding::ExecutionOverrides {
        reasoning_effort: Some(leveler_model::ReasoningEffort::High),
        ..leveler_agent::coding::ExecutionOverrides::default()
    });
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    h.engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    let requests = h.requests.lock().unwrap();
    assert!(!requests.is_empty());
    assert!(
        requests.iter().all(|request| {
            request.reasoning_effort == Some(leveler_model::ReasoningEffort::High)
        })
    );
}

#[tokio::test]
async fn main_reasoning_override_reaches_parent_requests_but_not_child_requests() {
    let mut h = harness(vec![
        tool_call(
            "s1",
            "spawn_agent",
            serde_json::json!({"task": "read src/lib.rs and report", "run_in_background": false}),
        ),
        text("child report: one function"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "done", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
    ])
    .await;
    h.engine.factory.overrides = Some(leveler_agent::coding::ExecutionOverrides {
        main_reasoning_effort: Some(leveler_model::ReasoningEffort::High),
        ..leveler_agent::coding::ExecutionOverrides::default()
    });
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    h.engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    // Children never advertise spawn_agent; that is how the lanes separate.
    let requests = h.requests.lock().unwrap();
    let (parent, child): (Vec<_>, Vec<_>) = requests
        .iter()
        .partition(|request| request.tools.iter().any(|t| t.name == "spawn_agent"));
    assert!(!parent.is_empty() && !child.is_empty(), "both lanes ran");
    assert!(
        parent
            .iter()
            .all(|r| r.reasoning_effort == Some(leveler_model::ReasoningEffort::High))
    );
    // The mock profile declares no effort: a child keeps that default.
    assert!(child.iter().all(|r| r.reasoning_effort.is_none()));
}

/// A TerminalStore that always refuses to commit — engine-level failure
/// injection for "the terminal fact is atomic or absent".
#[derive(Clone, Copy)]
enum TerminalFailure {
    Task,
    Turn,
}

struct FailingTerminal {
    inner: Database,
    failure: TerminalFailure,
}

#[async_trait]
impl leveler_storage::TerminalStore for FailingTerminal {
    async fn finish_task(
        &self,
        session_id: &leveler_core::SessionId,
        event_type: &str,
        payload: &str,
        outcome: leveler_engine::TaskOutcome,
        status: leveler_lifecycle::SessionStatus,
        state: leveler_coding_workflow::AgentState,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::EventRecord, leveler_storage::StorageError> {
        if matches!(self.failure, TerminalFailure::Task) {
            return Err(leveler_storage::StorageError::InvalidData(
                "injected task terminal failure".into(),
            ));
        }
        leveler_storage::TerminalStore::finish_task(
            &self.inner,
            session_id,
            event_type,
            payload,
            outcome,
            status,
            state,
            now,
        )
        .await
    }

    async fn finish_turn(
        &self,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
        event_type: &str,
        payload: &str,
        outcome: leveler_engine::TurnOutcome,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::EventRecord, leveler_storage::StorageError> {
        if matches!(self.failure, TerminalFailure::Turn) {
            return Err(leveler_storage::StorageError::InvalidData(
                "injected turn terminal failure".into(),
            ));
        }
        leveler_storage::TerminalStore::finish_turn(
            &self.inner,
            session_id,
            turn_id,
            event_type,
            payload,
            outcome,
            now,
        )
        .await
    }

    async fn finish_task_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &leveler_core::SessionId,
        event_type: &str,
        payload: &str,
        outcome: leveler_engine::TaskOutcome,
        status: leveler_lifecycle::SessionStatus,
        state: leveler_coding_workflow::AgentState,
        goal: Option<&leveler_storage::GoalTerminalUpdate>,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::TaskTerminalCommit, leveler_storage::OwnershipError> {
        if matches!(self.failure, TerminalFailure::Task) {
            return Err(leveler_storage::OwnershipError::Storage(
                leveler_storage::StorageError::InvalidData("injected task terminal failure".into()),
            ));
        }
        leveler_storage::TerminalStore::finish_task_owned(
            &self.inner,
            token,
            session_id,
            event_type,
            payload,
            outcome,
            status,
            state,
            goal,
            now,
        )
        .await
    }

    async fn finish_turn_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &leveler_core::SessionId,
        turn_id: &leveler_core::TurnId,
        event_type: &str,
        payload: &str,
        outcome: leveler_engine::TurnOutcome,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::TurnTerminalCommit, leveler_storage::OwnershipError> {
        if matches!(self.failure, TerminalFailure::Turn) {
            return Err(leveler_storage::OwnershipError::Storage(
                leveler_storage::StorageError::InvalidData("injected turn terminal failure".into()),
            ));
        }
        leveler_storage::TerminalStore::finish_turn_owned(
            &self.inner,
            token,
            session_id,
            turn_id,
            event_type,
            payload,
            outcome,
            now,
        )
        .await
    }
}

/// A MessageStore whose appends fail — the transcript is not durable and the
/// runtime must never pretend it is.
struct FailingMessages;

#[async_trait]
impl leveler_storage::MessageStore for FailingMessages {
    async fn append_in_turn(
        &self,
        _: &leveler_core::SessionId,
        _: &leveler_core::TurnId,
        _: &[String],
        _: leveler_core::Timestamp,
    ) -> Result<(), leveler_storage::StorageError> {
        Err(leveler_storage::StorageError::InvalidData(
            "injected transcript failure".into(),
        ))
    }

    async fn load(
        &self,
        _: &leveler_core::SessionId,
    ) -> Result<Vec<String>, leveler_storage::StorageError> {
        Ok(Vec::new())
    }

    async fn load_for_turn(
        &self,
        _: &leveler_core::SessionId,
        _: &leveler_core::TurnId,
    ) -> Result<Vec<String>, leveler_storage::StorageError> {
        Ok(Vec::new())
    }

    async fn append_in_turn_owned(
        &self,
        _: &leveler_core::OwnershipToken,
        _: &leveler_core::SessionId,
        _: &leveler_core::TurnId,
        _: &[String],
        _: leveler_core::Timestamp,
    ) -> Result<(), leveler_storage::OwnershipError> {
        Err(leveler_storage::OwnershipError::Storage(
            leveler_storage::StorageError::InvalidData("injected transcript failure".into()),
        ))
    }

    async fn ensure_initiating_message_owned(
        &self,
        _: &leveler_core::OwnershipToken,
        _: &leveler_core::SessionId,
        _: &leveler_core::TurnId,
        _: &str,
        _: leveler_core::Timestamp,
    ) -> Result<bool, leveler_storage::OwnershipError> {
        Err(leveler_storage::OwnershipError::Storage(
            leveler_storage::StorageError::InvalidData("injected transcript failure".into()),
        ))
    }

    async fn append_input_in_turn_owned(
        &self,
        _: &leveler_core::OwnershipToken,
        _: &leveler_core::SessionId,
        _: &leveler_core::TurnId,
        _: &str,
        _: &str,
        _: leveler_core::Timestamp,
    ) -> Result<Option<u64>, leveler_storage::OwnershipError> {
        Err(leveler_storage::OwnershipError::Storage(
            leveler_storage::StorageError::InvalidData("injected transcript failure".into()),
        ))
    }
}

/// Failure injection A/B at the engine level: when the atomic terminal commit
/// fails after the turn has settled, the run errors, and NEITHER TaskFinished
/// NOR the task outcome projection is visible — no half-commit.
#[tokio::test]
async fn a_failed_terminal_commit_leaves_no_half_visible_task_fact() {
    let mut h = harness(vec![tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "done", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
    )])
    .await;
    h.engine.engine.stores.terminal = Arc::new(FailingTerminal {
        inner: h.db.clone(),
        failure: TerminalFailure::Task,
    });
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let result = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await;
    assert!(
        matches!(
            result,
            Err(leveler_engine::EngineError::TerminalCommitFailed(_))
        ),
        "a failed terminal commit must propagate as a nonterminal recovery fault: {result:?}"
    );

    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, None, "no outcome projection without its event");
    let rows = EventRepository::new(&h.db).load(&session).await.unwrap();
    assert_eq!(
        rows.iter()
            .filter(|event| event.event_type == "task_finished")
            .count(),
        0,
        "no task terminal event without its projection"
    );
    assert_eq!(
        rows.iter()
            .filter(|event| event.event_type == "turn_finished")
            .count(),
        1,
        "the already committed turn boundary remains truthful"
    );
}

/// A turn that cannot commit its own durable terminal leaves an open recovery
/// boundary. The task authority must not paper over that hole with Failed.
#[tokio::test]
async fn an_uncommitted_turn_terminal_prevents_the_task_terminal() {
    let mut h = harness(patch_resolve_and_proven_ac()).await;
    h.engine.engine.stores.terminal = Arc::new(FailingTerminal {
        inner: h.db.clone(),
        failure: TerminalFailure::Turn,
    });
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let result = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await;
    assert!(
        matches!(
            result,
            Err(leveler_engine::EngineError::UnclosedTerminalBoundary(_))
        ),
        "the open turn must remain a recovery fault: {result:?}"
    );

    let rows = EventRepository::new(&h.db).load(&session).await.unwrap();
    assert!(
        rows.iter().all(|event| event.event_type != "turn_finished"
            && event.event_type != "task_finished"),
        "no terminal may be synthesized past the open turn: {rows:?}"
    );
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].status, "running");
}

/// Failure injection C: when the transcript append fails, the turn fails
/// loudly (AgentError::Persistence) and the task lands Failed — the runtime
/// never continues as if the transcript were durable.
#[tokio::test]
async fn a_failed_transcript_append_fails_the_turn_loudly() {
    let mut h = harness(vec![tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "done", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
    )])
    .await;
    h.engine.engine.stores.messages = Arc::new(FailingMessages);
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let result = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await;
    let error = result.expect_err("an un-durable transcript must fail the run");
    assert!(
        error.to_string().contains("injected transcript failure"),
        "the persistence cause must be named: {error}"
    );
    // The terminal store still works, so the failure is committed honestly.
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Failed));
}

/// A model runtime that hijacks task ownership (CAS to another runtime)
/// before answering with a mutating tool call — Scenario H's deterministic
/// "stale before dispatch" injection.
struct HijackingRuntime {
    inner: MockRuntime,
    db: Database,
    session: Arc<std::sync::OnceLock<leveler_core::SessionId>>,
    hijacked: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl ModelRuntime for HijackingRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        if !self
            .hijacked
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            // Steal ownership via legitimate CAS: read current, acquire as a
            // different runtime. The engine's token is now stale.
            let session = self.session.get().expect("session registered").clone();
            let task = leveler_storage::TaskStore::task_for_session(&self.db, &session)
                .await
                .unwrap()
                .expect("task exists");
            let current = leveler_storage::OwnershipStore::current(&self.db, &task)
                .await
                .unwrap()
                .unwrap();
            leveler_storage::OwnershipStore::acquire(
                &self.db,
                &task,
                &leveler_core::RuntimeId::new("rt-hijacker"),
                &leveler_core::BootId::new("test-boot"),
                current.epoch,
            )
            .await
            .unwrap();
        }
        self.inner.generate(request, cancellation).await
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
        self.inner.profile(model).await
    }
}

/// Scenario H: ownership is lost between acquisition and the first tool
/// dispatch. ToolHost's fence must refuse the dispatch — the mutating tool
/// never runs — and the stale runtime writes no terminal fact.
#[tokio::test]
async fn stale_ownership_prevents_tool_dispatch() {
    let mut h = harness(patch_then_resolve()).await;
    let session_cell = Arc::new(std::sync::OnceLock::new());
    h.engine.factory.runtime = Arc::new(HijackingRuntime {
        inner: MockRuntime::new(patch_then_resolve()),
        db: h.db.clone(),
        session: session_cell.clone(),
        hijacked: std::sync::atomic::AtomicBool::new(false),
    });
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    session_cell.set(session.clone()).unwrap();

    let result = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await;
    let error = result.expect_err("a stale runtime must abort");
    // Two independent gates can fire first, both typed stale: the fenced
    // canonical append (persist-before-side-effect already refuses to record
    // the call) or the ToolHost ownership fence. Either way the run aborts
    // with a named ownership failure.
    let text = error.to_string();
    assert!(
        text.contains("stale runtime ownership") || text.contains("stale ownership for task"),
        "the failure must be a named ownership fence, got: {error}"
    );
    // The mutating tool NEVER executed.
    let source = std::fs::read_to_string(h.dir.path().join("src/lib.rs")).unwrap();
    assert!(
        !source.contains("pub fn added"),
        "apply_patch must not have run: {source}"
    );
    // The stale runtime wrote no terminal fact.
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, None, "a stale runtime stamps no outcome");
}

/// Scenario J: same runtime restarts — reacquire advances the epoch, the old
/// token is fenced, and recovery proceeds under the new token.
#[tokio::test]
async fn restart_reacquires_a_fresh_epoch_and_fences_the_old_token() {
    let h = harness(Vec::new()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let task = h
        .engine
        .engine
        .task_for_session(&session)
        .await
        .unwrap()
        .unwrap();
    let rt = leveler_core::RuntimeId::new("rt-test");
    let old = leveler_storage::OwnershipStore::acquire(
        &h.db,
        &task,
        &rt,
        &leveler_core::BootId::new("test-boot"),
        leveler_core::OwnerEpoch::UNOWNED,
    )
    .await
    .unwrap();
    // A crash left a running turn started under the old incarnation.
    leveler_storage::TurnStore::start_owned(
        &h.db,
        &old,
        &session,
        "user",
        None,
        leveler_core::now(),
    )
    .await
    .unwrap();
    let reap = leveler_engine::reap_after_restart(
        &h.engine.engine,
        None,
        leveler_engine::ReapScope::EndedBoots,
    )
    .await
    .unwrap();
    assert_eq!(reap.events.len(), 1, "the orphan turn is reaped");
    assert!(reap.conflicts.is_empty());
    // The old token is now stale (epoch advanced by the reacquire).
    assert!(
        leveler_storage::EventStore::append_owned(
            &h.db,
            &old,
            &session,
            None,
            "task_started",
            "{}",
            leveler_core::now()
        )
        .await
        .is_err(),
        "the pre-restart token must be powerless"
    );
}

/// Scenario K: a task owned by another runtime is never reaped or run —
/// explicit conflict, no mutation.
#[tokio::test]
async fn a_foreign_owned_task_is_reported_not_touched() {
    let h = harness(Vec::new()).await;
    let mut spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let task = h
        .engine
        .engine
        .task_for_session(&session)
        .await
        .unwrap()
        .unwrap();
    let other = leveler_core::RuntimeId::new("rt-other");
    let foreign = leveler_storage::OwnershipStore::acquire(
        &h.db,
        &task,
        &other,
        &leveler_core::BootId::new("test-boot"),
        leveler_core::OwnerEpoch::UNOWNED,
    )
    .await
    .unwrap();
    leveler_storage::TurnStore::start_owned(
        &h.db,
        &foreign,
        &session,
        "user",
        None,
        leveler_core::now(),
    )
    .await
    .unwrap();
    spec.coding.mode = PermissionProfile::FullAccess;
    spec.coding.sandbox = true;

    // Restart reap as rt-test: conflict reported, turn untouched.
    let reap = leveler_engine::reap_after_restart(
        &h.engine.engine,
        None,
        leveler_engine::ReapScope::EndedBoots,
    )
    .await
    .unwrap();
    assert!(reap.events.is_empty());
    assert_eq!(reap.conflicts.len(), 1);
    assert_eq!(
        leveler_storage::TurnStore::list_running(&h.db, Some(&session))
            .await
            .unwrap()
            .len(),
        1,
        "the foreign turn must still be running"
    );
    // Running the task from this engine is an explicit conflict, not a steal.
    let error = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect_err("must refuse a foreign-owned task");
    assert!(
        error.to_string().contains("owned by runtime"),
        "conflict must be named: {error}"
    );
    assert!(
        leveler_storage::GoalStore::unfinished(&h.db)
            .await
            .unwrap()
            .is_empty(),
        "ownership rejection must happen before the Coding harness opens a goal"
    );
    assert_eq!(
        leveler_storage::SessionStore::execution(&h.db, &session)
            .await
            .unwrap(),
        Some(("assisted".into(), false, "direct".into(), None)),
        "ownership rejection must happen before execution config changes"
    );
}

#[tokio::test]
async fn create_task_records_the_durable_task_association() {
    let h = harness(Vec::new()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let task = h
        .engine
        .engine
        .task_for_session(&session)
        .await
        .unwrap()
        .expect("create_task must record the task association");
    assert_eq!(
        leveler_storage::TaskStore::session_for_task(&h.db, &task)
            .await
            .unwrap()
            .as_ref(),
        Some(&session),
        "the association must read back in both directions"
    );
}

#[tokio::test]
async fn running_a_legacy_session_backfills_its_task_and_stamps_task_started() {
    let mut h = harness(vec![tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "done", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
    )])
    .await;
    h.engine.factory.allow_delegation = false;
    let spec = spec(&h);
    // A session written by an older binary: session row only, no task row.
    let record = leveler_storage::SessionRecord::new(
        h.dir.path().display().to_string(),
        "add a function",
        "mock/m",
        leveler_core::now(),
    );
    SessionRepository::new(&h.db).create(&record).await.unwrap();
    let session = leveler_core::SessionId::new(record.id);
    assert_eq!(
        h.engine.engine.task_for_session(&session).await.unwrap(),
        None
    );

    let mut events = Vec::new();
    h.engine
        .run(
            &session,
            &spec,
            &mut |e| events.push(e),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let task = h
        .engine
        .engine
        .task_for_session(&session)
        .await
        .unwrap()
        .expect("running must ensure the task association");
    let stamped = events.iter().find_map(|e| match e {
        EngineEvent::TaskStarted { task_id, .. } => Some(task_id.clone()),
        _ => None,
    });
    assert_eq!(
        stamped,
        Some(Some(task)),
        "TaskStarted must carry the durable task id"
    );
}

fn spec(h: &Harness) -> TaskSpec {
    TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: "add a function".to_string(),
            kind: ExecutionKind::Direct,
            continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
            limits: leveler_agent::StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: Some(h.dir.path().to_path_buf()),
            mode: PermissionProfile::Assisted,
            sandbox: false,
        },
    }
}

/// `grep`-style acceptance hint for the platform's shell (`sh -c` on Unix,
/// `cmd /c` on Windows), already JSON-escaped for the understand fixture.
fn grep_hint(needle: &str, file: &str) -> String {
    if cfg!(windows) {
        // findstr parses `/` in the file argument as option switches, and the
        // JSON fixture escapes both the quotes and the path backslashes.
        format!("findstr \\\"{needle}\\\" {}", file.replace('/', "\\\\"))
    } else {
        format!("grep -q '{needle}' {file}")
    }
}

#[tokio::test]
async fn direct_run_persists_turns_messages_events_and_outcome() {
    // Impl-class Verified requires proven Met required AC (not empty fallback).
    let h = harness(patch_resolve_and_proven_ac()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let mut seen: Vec<EngineEvent> = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &spec,
            &mut |e| seen.push(e),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(report.modified_files, vec!["src/lib.rs".to_string()]);

    // Session row: execution config + terminal outcome.
    let (mode, sandbox, kind, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (mode.as_str(), sandbox, kind.as_str(), outcome),
        ("assisted", false, "direct", Some(TaskOutcome::Completed))
    );

    // One user turn, completed, owning the transcript messages.
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(
        (turns[0].kind.as_str(), turns[0].status.as_str()),
        ("user", "completed")
    );
    assert!(turns[0].finished_at.is_some());
    let turn_id = leveler_core::TurnId::new(turns[0].id.clone());
    let turn_messages = MessageRepository::new(&h.db)
        .load_for_turn(&session, &turn_id)
        .await
        .unwrap();
    assert!(
        !turn_messages.is_empty(),
        "the transcript must be stamped with the turn id"
    );

    // The event log: ordered, persisted, and shaped as expected.
    let rows = EventRepository::new(&h.db).load(&session).await.unwrap();
    let types: Vec<&str> = rows.iter().map(|r| r.event_type.as_str()).collect();
    assert_eq!(types.first(), Some(&"task_started"));
    assert_eq!(types.last(), Some(&"task_finished"));
    for expected in [
        "turn_started",
        "tool_call_started",
        "tool_call_finished",
        "turn_finished",
    ] {
        assert!(types.contains(&expected), "missing {expected} in {types:?}");
    }
    let sequences: Vec<i64> = rows.iter().map(|r| r.sequence).collect();
    assert_eq!(
        sequences,
        (1..=rows.len() as i64).collect::<Vec<_>>(),
        "sequences must be gapless"
    );

    // The observer saw the same terminal event (persist-before-forward held).
    assert!(seen.iter().any(|e| matches!(
        e,
        EngineEvent::TaskFinished {
            outcome: TaskOutcome::Completed,
            ..
        }
    )));
}

#[cfg(any())]
#[tokio::test]
async fn no_gates_means_completed_with_verification_not_run() {
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.outcome, TaskOutcome::Completed);
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Completed));
}

/// Pure Q&A (no mutations) with a green gate plan: the run completed and no
/// check ran — the repo being healthy is not a verdict about the answer.
#[cfg(any())]
#[tokio::test]
async fn pure_qa_with_green_gates_is_completed_with_verification_not_run() {
    let h = harness(vec![tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "auth uses JWT sessions", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
    )])
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "explain how auth works".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        report.modified_files.is_empty(),
        "Q&A must not leave mutations: {:?}",
        report.modified_files
    );
    assert!(
        report.verification.is_none(),
        "no mutation: the checks are not run"
    );
    assert_eq!(
        report.verification_status,
        leveler_coding_workflow::VerificationStatus::NotRun
    );
}

/// The reported defect, end to end: a branch switch succeeds, the project has
/// a RED test gate, and the run must still finish with no verdict — because a
/// repository operation authors nothing, so the project's source checks were
/// never owed.
///
/// Before the fix the tree diff around `git switch` reported every file that
/// differs between the branches, the engine read that as a source change, ran
/// the plan, and the turn ended `⚠ 已完成 · 验证未通过 · test` on a task that
/// had written nothing.
#[cfg(unix)]
#[cfg(any())]
#[tokio::test]
async fn a_branch_switch_does_not_inherit_the_projects_test_gate() {
    let h = harness_with(
        vec![
            tool_call(
                "c1",
                "run_command",
                serde_json::json!({"program": "git", "args": ["switch", "feat"]}),
            ),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "switched to feat", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
            ),
        ],
        PermissionProfile::FullAccess,
        |dir| {
            use leveler_test_support::git::{init_repo, run};
            init_repo(dir);
            run(dir, &["add", "-A"]);
            run(dir, &["commit", "-qm", "init"]);
            run(dir, &["switch", "-qc", "feat"]);
            std::fs::write(dir.join("src/lib.rs"), "pub fn new() {}\n").unwrap();
            std::fs::write(dir.join("src/extra.rs"), "pub fn extra() {}\n").unwrap();
            run(dir, &["add", "-A"]);
            run(dir, &["commit", "-qm", "feat"]);
            run(dir, &["switch", "-q", "main"]);
        },
    )
    .await;
    let mut s = spec(&h);
    s.coding.mode = PermissionProfile::FullAccess;
    s.runtime.goal = "切换到 feat 分支".to_string();

    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("src/lib.rs")).unwrap(),
        "pub fn new() {}\n",
        "the switch must actually have happened"
    );
    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        report.modified_files.is_empty(),
        "a branch switch authors nothing: {:?}",
        report.modified_files
    );
    assert_eq!(
        report.verification_status,
        leveler_coding_workflow::VerificationStatus::NotRun,
        "a red source gate is not owed by a repository operation"
    );
}

/// Case 2: real edits, the project's checks pass over the final tree, and
/// the model declared completion → Completed with checks Passed. No hidden
/// judge, reviewer, or repair turn runs.
#[cfg(any())]
#[tokio::test]
async fn edits_with_green_gates_complete_with_checks_passed() {
    let h = harness(patch_resolve_and_proven_ac()).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(
        report.verification_status,
        leveler_coding_workflow::VerificationStatus::Passed
    );
    assert!(!report.modified_files.is_empty());
    assert!(report.verification.is_some());
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(
        turns.iter().map(|t| t.kind.as_str()).collect::<Vec<_>>(),
        vec!["user"],
        "exactly one turn: no repair turn was opened on the model's behalf"
    );
}

/// Green gates + real mutation is Verified even when the model never produced
/// usable acceptance criteria.
///
/// The gate ran the project's own checks against the edited tree — that is the
/// evidence. Requiring a *proven* criterion on top of it meant a model that
/// merely failed to restate its goal turned a correct, fully green turn into
/// "有改动但缺少系统级验收背书".
#[cfg(any())]
#[tokio::test]
async fn impl_green_gates_are_verified_without_proven_acceptance() {
    // No understand response → fallback optional AC → no proven required Met.
    let h = harness(patch_then_resolve()).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(
        report.verification_status,
        leveler_coding_workflow::VerificationStatus::Passed
    );
}

/// Delete a workspace file; understand fails (no response) → mutation-derived
/// `test ! -e` proves absence → Verified despite optional fallback AC.
#[cfg(any())]
#[tokio::test]
async fn delete_file_with_green_gates_and_no_understand_is_verified() {
    let responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Delete File: quicksort.py\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "deleted quicksort.py", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // no understand response → fallback + mutation-derived AC
    ];
    let h = harness(responses).await;
    std::fs::write(h.dir.path().join("quicksort.py"), "def qs(): pass\n").unwrap();
    let mut s = spec(&h);
    s.runtime.goal = "delete quicksort.py".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert!(
        !std::path::Path::new(&h.dir.path().join("quicksort.py")).exists(),
        "file must be gone on disk"
    );
    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(
        report.verification_status,
        leveler_coding_workflow::VerificationStatus::Passed
    );
    assert!(
        report
            .modified_files
            .iter()
            .any(|p| p.contains("quicksort.py")),
        "modified_files should track delete: {:?}",
        report.modified_files
    );
    assert!(report.outcome.is_completed());
}

#[tokio::test]
async fn top_level_goal_runs_until_terminal_past_the_old_model_round_budget() {
    let h = harness(vec![
        tool_call("c1", "command", serde_json::json!({"command": "ls ."})),
        tool_call("c2", "command", serde_json::json!({"command": "ls src"})),
        tool_call("c3", "read", serde_json::json!({"path": "src/lib.rs"})),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "inspection complete", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.stop_reason, StopReason::Completed);
    // The resolving round carried no sentence, so the delivery round is one
    // more model step than the work rounds alone.
    assert_eq!(report.model_steps, 5);
}

#[tokio::test]
async fn bounded_eval_goal_still_stops_at_the_case_round_limit() {
    let h = harness(vec![
        tool_call("c1", "command", serde_json::json!({"command": "ls ."})),
        tool_call("c2", "command", serde_json::json!({"command": "ls src"})),
        tool_call("c3", "read", serde_json::json!({"path": "src/lib.rs"})),
    ])
    .await;
    let mut spec = spec(&h);
    spec.runtime.continuation = leveler_agent::ContinuationPolicy::bounded(2);
    let session = h.engine.create_task(&spec).await.unwrap();

    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::BudgetLimited);
    assert_eq!(report.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(report.model_steps, 2);
}

#[tokio::test]
async fn direct_budget_stop_preserves_the_executor_detail() {
    let h = harness(vec![text("never reached")]).await;
    let mut spec = spec(&h);
    spec.runtime.limits.max_duration = Some(std::time::Duration::ZERO);
    let session = h.engine.create_task(&spec).await.unwrap();

    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::BudgetLimited);
    assert_eq!(report.stop_reason, StopReason::BudgetExhausted);
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("dimension=duration") && detail.contains("cap=0")),
        "executor budget detail must survive into TaskReport: {report:?}"
    );
}

#[tokio::test]
async fn agent_failure_persists_terminal_task_and_turn_events() {
    // No scripted response makes the first model request fail inside the turn.
    // The query projections already become failed; the canonical log must carry
    // the same terminal facts so replay cannot disagree with those projections.
    let h = harness(Vec::new()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let error = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect_err("an exhausted model runtime must fail the task");
    assert!(matches!(
        error,
        leveler_engine::EngineError::Execution { .. }
    ));

    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Failed));
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].status, "failed");

    let events = EventRepository::new(&h.db)
        .load(&session)
        .await
        .unwrap()
        .into_iter()
        .map(|row| EngineEvent::from_payload(&row.payload).unwrap())
        .collect::<Vec<_>>();
    assert!(
        events.iter().any(|event| matches!(
            event,
            EngineEvent::TurnFinished {
                turn_id,
                outcome: leveler_engine::TurnOutcome::Failed,
                ..
            } if turn_id.as_str() == turns[0].id
        )),
        "a failed turn must have a canonical terminal event: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Failed,
                ..
            }
        )),
        "a failed task must have a canonical terminal event: {events:?}"
    );
}

#[tokio::test]
async fn cancellation_is_recorded_as_interrupted() {
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let token = CancellationToken::new();
    token.cancel();
    let err = h
        .engine
        .run(&session, &spec, &mut |_| {}, token)
        .await
        .expect_err("a pre-cancelled run must not succeed");
    assert!(matches!(err, leveler_engine::EngineError::Cancelled));

    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Interrupted));
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(turns[0].status, "interrupted");
}

/// `leveler run`'s default 200-round window changes only where a run that
/// never resolves stops: completion and cancellation keep their own terminals.
#[tokio::test]
async fn a_wide_round_window_keeps_completion_and_cancellation_terminals() {
    let window = |h: &Harness| {
        let mut s = spec(h);
        s.runtime.continuation = leveler_agent::ContinuationPolicy::bounded(200);
        s
    };

    let h = harness(patch_then_resolve()).await;
    let spec = window(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    h.engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Completed));

    let h = harness(patch_then_resolve()).await;
    let spec = window(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let err = h
        .engine
        .run(&session, &spec, &mut |_| {}, token)
        .await
        .expect_err("a cancelled run must not succeed");
    assert!(matches!(err, leveler_engine::EngineError::Cancelled));
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Interrupted));
}

#[tokio::test]
async fn cancellation_at_the_terminal_publish_boundary_wins_over_completion() {
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let cancellation = CancellationToken::new();
    let signal = cancellation.clone();
    let mut reached_publish = false;
    let err = h
        .engine
        .run(
            &session,
            &spec,
            &mut |event| {
                if matches!(
                    event,
                    EngineEvent::FinalizationPhaseStarted { ref phase, .. }
                        if phase == "publishing_terminal"
                ) {
                    reached_publish = true;
                    signal.cancel();
                }
            },
            cancellation,
        )
        .await
        .expect_err("a cancellation observed immediately before commit must win");
    assert!(matches!(err, leveler_engine::EngineError::Cancelled));
    assert!(reached_publish, "test must reach the final commit boundary");

    let events = EventRepository::new(&h.db)
        .load(&session)
        .await
        .unwrap()
        .into_iter()
        .map(|row| EngineEvent::from_payload(&row.payload).unwrap())
        .collect::<Vec<_>>();
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::TaskFinished {
            outcome: TaskOutcome::Interrupted,
            ..
        }
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        EngineEvent::TaskFinished {
            outcome: TaskOutcome::Completed,
            ..
        }
    )));
}

/// Kill -9 / unclean TUI exit can leave a permanent `running` turn. Starting a
/// new turn must reap that zombie before inserting the next row.
#[tokio::test]
async fn starting_a_turn_reaps_orphan_running_siblings() {
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    // Simulate a zombie left by process kill: status running, no finished_at.
    let zombie = crashed_turn(&h.db, &session, "chat").await;
    assert_eq!(zombie.status, "running");
    assert!(zombie.finished_at.is_none());

    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.outcome, TaskOutcome::Completed);

    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert!(
        turns.len() >= 2,
        "zombie + at least one new turn, got {}",
        turns.len()
    );
    let zombie_row = turns.iter().find(|t| t.id == zombie.id).unwrap();
    assert_eq!(
        zombie_row.status, "interrupted",
        "orphan running turn must be reaped before the next turn starts"
    );
    assert!(zombie_row.finished_at.is_some());
    assert!(
        turns.iter().any(|t| t.status == "completed"),
        "new turn must complete: {:?}",
        turns
            .iter()
            .map(|t| (t.kind.as_str(), t.status.as_str()))
            .collect::<Vec<_>>()
    );
    assert!(
        turns
            .iter()
            .all(|t| t.status != "running" || t.finished_at.is_some()),
        "no permanent running zombies should remain"
    );
    let events = EventRepository::new(&h.db)
        .load(&session)
        .await
        .unwrap()
        .into_iter()
        .map(|row| EngineEvent::from_payload(&row.payload).unwrap())
        .collect::<Vec<_>>();
    assert!(
        events.iter().any(|event| matches!(
            event,
            EngineEvent::TurnFinished {
                turn_id,
                outcome: leveler_engine::TurnOutcome::Interrupted,
                ..
            } if turn_id.as_str() == zombie.id
        )),
        "reaping must leave a canonical interruption event: {events:?}"
    );
}

#[tokio::test]
async fn interrupted_direct_task_resumes_from_the_persisted_transcript() {
    // Phase 1: interrupt immediately — the seed transcript persists, the
    // session ends `interrupted`.
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let _ = h
        .engine
        .run(&session, &spec, &mut |_| {}, token)
        .await
        .expect_err("pre-cancelled");
    let before = MessageRepository::new(&h.db).load(&session).await.unwrap();
    assert!(!before.is_empty(), "the seed must have been persisted");
    let owed = GoalStore::unfinished(&h.db).await.unwrap();
    assert_eq!(owed.len(), 1, "the interrupted run leaves one owed goal");
    let goal_id = owed[0].id.clone();
    let task_id = owed[0].task_id.clone();
    assert_eq!(owed[0].windows_run, 1);

    // Phase 2: resume on the same database with a fresh scripted runtime.
    let dir2 = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir2.path().join("src")).unwrap();
    std::fs::write(dir2.path().join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(dir2.path()).unwrap();
    let engine2 = CodingRuntime {
        engine: TaskEngine {
            stores: leveler_storage::EngineStores::from_database(&h.db),
            runtime_id: leveler_core::RuntimeId::new("rt-test"),
            boot: leveler_engine::EngineBoot {
                id: leveler_core::BootId::generate(),
                liveness: std::sync::Arc::new(leveler_test_support::TestBoots::new()),
            },
        },
        factory: ExecutorFactory {
            session_brief: None,
            session_reminder: None,
            context_usage_anchor: None,
            soft_fold_retry_at: None,
            browser_scope_cleanup: None,
            tool_discovery: None,
            resource_grants: std::sync::Arc::new(
                leveler_storage::MemoryResourceGrantStore::default(),
            ),
            runtime: Arc::new(MockRuntime::new(patch_then_resolve())),
            registry: Arc::new(default_registry()),
            tool_context: ToolContext::with_environment(
                workspace,
                PermissionProfile::Assisted,
                Arc::new(leveler_core::EnvSnapshot::new(
                    std::env::vars_os(),
                    std::env::current_dir().unwrap_or_default(),
                    std::env::temp_dir(),
                )),
            )
            .trust_all_definitions_for_tests(),
            model: ModelRef::new("mock", "m"),
            model_switch: None,
            commit_co_author: true,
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
    let spec2 = TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: "add a function".to_string(),
            kind: ExecutionKind::Direct,
            continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
            limits: leveler_agent::StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: Some(dir2.path().to_path_buf()),
            mode: PermissionProfile::Assisted,
            sandbox: false,
        },
    };

    let report = engine2
        .resume(&session, &spec2, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.outcome, TaskOutcome::Completed);

    // Two turns: the interrupted original and the completed resume.
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    let statuses: Vec<&str> = turns.iter().map(|t| t.status.as_str()).collect();
    assert_eq!(statuses, vec!["interrupted", "completed"]);
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Completed));
    let goals = GoalStore::for_task(&h.db, &task_id).await.unwrap();
    assert_eq!(goals.len(), 1, "resume must reuse the existing goal");
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert_eq!(
        goals[0].windows_run, 2,
        "the explicit resume consumes exactly one additional work window"
    );
}

#[tokio::test]
async fn resume_refuses_a_successfully_completed_session() {
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    h.engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    let err = h
        .engine
        .resume(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect_err("a finished session must not be re-driven");
    assert!(err.to_string().contains("already completed"), "{err}");
}

/// The bad-dogfood shape: `sessions.outcome` is `completed`, but the durable
/// terminal stopped with `answered` — the model emitted a phase summary and
/// never declared the goal complete. That is not a proven completion, so the
/// remaining work must stay reachable through resume/reopen.
///
/// The counterpart above (`resume_refuses_a_successfully_completed_session`)
/// protects the other half: a declared `update_goal(complete)` stop stays
/// terminal.
#[tokio::test]
async fn resume_allows_a_session_that_only_answered() {
    let h = harness(vec![
        text("phase 1 done; A3/A4 and D/F still remain"),
        text("continued; still working on the remainder"),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    // A conversational turn: it goes quiet with text and no goal terminal.
    h.engine
        .chat(
            &session,
            &spec,
            vec![ContentPart::Text {
                text: "finish the whole task".to_string(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let row = EventRepository::new(&h.db)
        .load_last_by_type(&session, "task_finished", None)
        .await
        .unwrap()
        .expect("a terminal was committed");
    let EngineEvent::TaskFinished { stop, .. } = EngineEvent::from_payload(&row.payload).unwrap()
    else {
        panic!("expected TaskFinished");
    };
    assert_eq!(stop, Some(StopReason::Answered));
    let (_, _, _, outcome) = SessionRepository::new(&h.db)
        .execution(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        outcome,
        Some(TaskOutcome::Completed),
        "the session column still reads completed — which is exactly why the stop decides"
    );

    let report = h
        .engine
        .resume(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect("an answered terminal is not a proven completion");
    assert_eq!(report.stop_reason, StopReason::Answered);
}

/// A parallel multi-agent parent session is written by the launcher, not run by
/// the engine. Resume must refuse it by its kind, not incidentally because its
/// transcript is empty (§18.11).
#[tokio::test]
async fn resume_refuses_a_parallel_parent_session() {
    let h = harness(patch_then_resolve()).await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    SessionRepository::new(&h.db)
        .set_execution(
            &session,
            "assisted",
            false,
            ExecutionKind::Parallel.as_str(),
            leveler_core::now(),
        )
        .await
        .unwrap();

    let err = h
        .engine
        .resume(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect_err("a parallel parent session must not be resumable");
    assert!(err.to_string().contains("parallel parent"), "{err}");
}

/// Quiet text without `update_goal` must not read as a successful task finish.
///
/// Headless `engine.run` always uses the Goal turn profile (direct tool loop).
/// Going quiet exhausts closeout / continuation and must land on a non-success
/// outcome — never Verified / CompletedUnverified "as if done".
#[tokio::test]
async fn quiet_without_update_goal_is_not_task_success() {
    // Enough quiet rounds to burn goal nudge + engine continuation budget.
    let mut responses = Vec::new();
    for _ in 0..12 {
        responses.push(text("看起来做完了。"));
    }
    let h = harness(responses).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_ne!(
        report.outcome,
        TaskOutcome::Completed,
        "quiet must never read as a completed run: {:?}",
        report.outcome
    );
    assert!(
        matches!(
            report.outcome,
            TaskOutcome::Failed | TaskOutcome::BudgetLimited | TaskOutcome::Interrupted
        ),
        "expected non-success terminal for unresolved goal, got {:?}",
        report.outcome
    );
}

/// Direct must not spend an extra model call inventing acceptance criteria.
///
/// The scripted runtime here supplies exactly the turn's responses and nothing
/// more, so any additional `understand` round would exhaust the queue and fail
/// the run. This is the regression guard for the removed
/// `direct_extract_and_evaluate_acceptance` step.
#[tokio::test]
async fn direct_spends_no_extra_model_call_on_acceptance() {
    let h = harness(patch_then_resolve()).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
}

/// A goal the model lets go quiet past the continuation bound ends where the
/// model stopped. The runtime records the stall; it does not open a second
/// turn on the model's behalf.
#[tokio::test]
async fn a_stalled_goal_ends_after_one_turn() {
    let h = harness(vec![
        text("still working 1"),
        text("still working 2"),
        text("still working 3"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "reached after an explicit resume", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();

    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    // The goal was never resolved, and nothing re-drove it into a second turn.
    assert_eq!(report.stop_reason, StopReason::Stalled);
    assert_eq!(report.outcome, TaskOutcome::Interrupted);
    assert_eq!(GoalStore::unfinished(&h.db).await.unwrap().len(), 1);
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(
        turns.len(),
        1,
        "the runtime must not open a second turn on the model's behalf: {turns:?}"
    );
    let resumed = h
        .engine
        .resume(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect("the unresolved goal remains resumable");
    assert_eq!(resumed.outcome, TaskOutcome::Completed);
    assert!(GoalStore::unfinished(&h.db).await.unwrap().is_empty());
}

#[tokio::test]
async fn independent_review_required_launches_on_an_ordinary_change() {
    let mut responses = patch_then_resolve();
    responses.push(text("ordinary change: no blocking defect"));
    responses.push(text("ordinary change: no blocking defect"));
    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    h.engine
        .run(
            &session,
            &s,
            &mut |event| seen.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let reviewers: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            EngineEvent::SubAgentStarted { id, role, .. } if role == "reviewer" => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        reviewers.len(),
        1,
        "required must launch a reviewer after any product mutation"
    );
}

struct RejectReviewTerminalEvents {
    inner: Database,
}

#[async_trait]
impl leveler_storage::EventStore for RejectReviewTerminalEvents {
    async fn append(
        &self,
        session_id: &leveler_core::SessionId,
        turn_id: Option<&leveler_core::TurnId>,
        event_type: &str,
        payload: &str,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::EventRecord, leveler_storage::StorageError> {
        if event_type == "sub_agent_finished" {
            return Err(leveler_storage::StorageError::InvalidData(
                "review terminal unavailable (injected)".to_string(),
            ));
        }
        leveler_storage::EventStore::append(
            &self.inner,
            session_id,
            turn_id,
            event_type,
            payload,
            now,
        )
        .await
    }

    async fn load(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<Vec<leveler_storage::EventRecord>, leveler_storage::StorageError> {
        leveler_storage::EventStore::load(&self.inner, session_id).await
    }

    async fn load_after(
        &self,
        session_id: &leveler_core::SessionId,
        after: i64,
    ) -> Result<Vec<leveler_storage::EventRecord>, leveler_storage::StorageError> {
        leveler_storage::EventStore::load_after(&self.inner, session_id, after).await
    }

    async fn load_last_by_type(
        &self,
        session_id: &leveler_core::SessionId,
        event_type: &str,
        turn_id: Option<&leveler_core::TurnId>,
    ) -> Result<Option<leveler_storage::EventRecord>, leveler_storage::StorageError> {
        leveler_storage::EventStore::load_last_by_type(&self.inner, session_id, event_type, turn_id)
            .await
    }

    async fn append_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &leveler_core::SessionId,
        turn_id: Option<&leveler_core::TurnId>,
        event_type: &str,
        payload: &str,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::EventRecord, leveler_storage::OwnershipError> {
        if event_type == "sub_agent_finished" {
            return Err(leveler_storage::OwnershipError::Storage(
                leveler_storage::StorageError::InvalidData(
                    "review terminal unavailable (injected)".to_string(),
                ),
            ));
        }
        leveler_storage::EventStore::append_owned(
            &self.inner,
            token,
            session_id,
            turn_id,
            event_type,
            payload,
            now,
        )
        .await
    }
}

#[tokio::test]
async fn an_unsettled_started_review_prevents_the_task_terminal() {
    let mut responses = patch_then_resolve();
    responses.push(text("review completed without findings"));
    responses.push(text("review completed without findings"));
    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    h.engine.engine.stores.events = Arc::new(RejectReviewTerminalEvents {
        inner: h.db.clone(),
    });

    let error = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .expect_err("an open review activation must prevent task terminal publication");
    assert!(
        matches!(
            error,
            leveler_engine::EngineError::UnclosedTerminalBoundary(_)
        ),
        "unexpected error: {error}"
    );

    let events = EventRepository::new(&h.db)
        .load(&session)
        .await
        .unwrap()
        .into_iter()
        .map(|row| EngineEvent::from_payload(&row.payload).unwrap())
        .collect::<Vec<_>>();
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::SubAgentStarted { role, .. } if role == "reviewer"
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        EngineEvent::SubAgentFinished { nickname, .. } if nickname == "reviewer"
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, EngineEvent::TaskFinished { .. }))
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        EngineEvent::ReviewStage { action, .. } if action == "launch_failed"
    )));
}

/// A harness-launched reviewer judges the change; it must not become a second
/// author of it. The role is physically read-only (no write tools in its
/// registry), so an attempt to patch is refused rather than merely discouraged.
#[tokio::test]
async fn harness_reviewer_cannot_modify_the_code_it_reviews() {
    let mut responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added the login entry point"),
    ];
    // The reviewer's first move is to "fix" what it is reviewing.
    responses.push(tool_call(
        "r1",
        "apply_patch",
        serde_json::json!({
            "patch": "*** Begin Patch\n*** Update File: src/auth.rs\n-pub fn login() {}\n+pub fn login() { todo!() }\n*** End Patch"
        }),
    ));
    responses.push(text("reviewed src/auth.rs: login() has no rate limiting"));
    responses.push(text("reviewed src/auth.rs: login() has no rate limiting"));

    let mut h = harness(responses).await;
    h.engine.approver = Arc::new(leveler_execution::AutoDeny);
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    let written = std::fs::read_to_string(h.dir.path().join("src/auth.rs")).unwrap();
    assert_eq!(
        written, "pub fn login() {}\n",
        "the reviewer must not be able to edit the change it is judging"
    );
}

// ── R011-F1: window progress must recognise refinement ──────────────────────
//
// R011 measured: turn 1 touched 9 new files; turns 2–3 touched 0 new files but
// performed 5 real write operations (compile-fix-test refinement). The window
// judge counted only modified-file-set growth, so two refinement windows read
// as no progress and the goal died with `outcome=failed` while work was landing.

fn spec_windowed(h: &Harness, goal: &str, rounds_per_window: u32) -> TaskSpec {
    let mut s = spec(h);
    s.runtime.goal = goal.to_string();
    // UntilTerminal keeps the round budget UNPINNED, so hitting the per-turn
    // ceiling ends a WORK WINDOW (policy opens the next one), not the goal.
    s.runtime.continuation = leveler_agent::ContinuationPolicy::UntilTerminal;
    s.runtime.limits = leveler_agent::StepLimits {
        max_model_steps: Some(rounds_per_window),
        ..leveler_agent::StepLimits::default()
    };
    s
}

fn patch_add(id: &str, path: &str, line: &str) -> ModelResponse {
    tool_call(
        id,
        "apply_patch",
        serde_json::json!({
            "patch": format!("*** Begin Patch\n*** Add File: {path}\n+{line}\n*** End Patch")
        }),
    )
}

fn read_call_named(id: &str, path: &str) -> ModelResponse {
    tool_call(id, "read", serde_json::json!({"path": path}))
}

// ── R011-F2 / R013-F1: reviewer reach and observability ─────────────────────

/// Collect persisted review_stage events for one session.
async fn review_stage_rows(
    db: &Database,
    session: &leveler_core::SessionId,
) -> Vec<(bool, String, String)> {
    let store = leveler_storage::EngineStores::from_database(db);
    let mut out = Vec::new();
    for row in store.events.load(session).await.unwrap() {
        if row.event_type == "review_stage"
            && let Ok(leveler_engine::EngineEvent::ReviewStage {
                required,
                action,
                detail,
            }) = leveler_engine::EngineEvent::from_payload(&row.payload)
        {
            out.push((required, action, detail));
        }
    }
    out
}

/// R011's accident: a security-shaped, wide diff whose goal dies at the round
/// ceiling. The review that policy requires must still run before the terminal
/// fact is written — a failed high-risk change needs eyes more, not less.
#[tokio::test]
async fn required_review_runs_even_when_the_goal_fails_at_the_ceiling() {
    let mut h = harness(vec![
        // Window 1 (the only one this spec allows): touch a security path,
        // then keep "working" until the 2-round ceiling.
        patch_add("c1", "src/auth.rs", "pub fn login() {}"),
        read_call_named("c2", "src/auth.rs"),
        // The reviewer child answers once launched.
        text("reviewed the auth change: no blocking defect"),
        text("reviewed the auth change: no blocking defect"),
        text("unused"),
    ])
    .await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let mut s = spec_windowed(&h, "harden the login path", 2);
    // Pin the round budget so the ceiling is the GOAL terminal (no next window)
    // — exactly R011's ending, minus the wait.
    s.runtime.continuation = leveler_agent::ContinuationPolicy::bounded(2);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |e| seen.push(e),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        !report.outcome.is_completed(),
        "the goal still fails — review must not launder a ceiling stop: {:?}",
        report.outcome
    );
    let reviewers = seen
        .iter()
        .filter(|e| matches!(e, EngineEvent::SubAgentStarted { role, .. } if role == "reviewer"))
        .count();
    assert_eq!(
        reviewers, 1,
        "a required review must run before the failed terminal is sealed"
    );
}

/// R013's accident, made loud: when the review cannot even be launched, the
/// failure must persist as a review_stage event — never a silent downgrade.
struct FailingProfileRuntime {
    inner: MockRuntime,
    profile_calls: std::sync::atomic::AtomicUsize,
    fail_from: usize,
}

#[async_trait]
impl ModelRuntime for FailingProfileRuntime {
    async fn generate(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        self.inner.generate(request, cancellation).await
    }
    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        self.inner.stream(request, cancellation).await
    }
    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        let n = self
            .profile_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n >= self.fail_from {
            return Err(ModelError::new(
                leveler_model::ModelErrorKind::Other,
                "profile store unavailable (injected)",
            ));
        }
        self.inner.profile(model).await
    }
}

#[tokio::test]
async fn unlaunchable_review_leaves_a_persisted_trace() {
    // Same shape as the passing security review, but the reviewer's executor
    // cannot be built: the SECOND profile fetch (run_review's factory.build)
    // fails while the main turn's succeeds.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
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
    let runtime = Arc::new(FailingProfileRuntime {
        inner: MockRuntime::new(vec![
            tool_call(
                "c1",
                "apply_patch",
                serde_json::json!({
                    "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
                }),
            ),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "login added", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
            ),
        ]),
        profile_calls: std::sync::atomic::AtomicUsize::new(0),
        fail_from: 1,
    });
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
            context_usage_anchor: None,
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
            commit_co_author: true,
            overrides: None,

            background_tasks: std::sync::Arc::new(leveler_execution::BackgroundTaskRegistry::new()),
            permission_rules: leveler_execution::PermissionRuleSet::default(),
            permission_rules_path: None,
            hook_runner: leveler_execution::HookRunner::empty(std::path::PathBuf::from(".")),
            steering: None,
            allow_delegation: true,
            allow_host_input: true,
            capabilities: None,
            independent_review: leveler_agent::coding::IndependentReviewPolicy::Required,
        },
        approver: Arc::new(AutoApprove),
        clarifier: Arc::new(AutoClarify),
        task_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        turn_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let s = TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: "add a login entry point".to_string(),
            kind: ExecutionKind::Direct,
            continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
            limits: leveler_agent::StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: Some(dir.path().to_path_buf()),
            mode: PermissionProfile::Assisted,
            sandbox: false,
        },
    };
    let session = engine.create_task(&s).await.unwrap();
    let report = engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        TaskOutcome::Completed,
        "an unlaunchable required review still refuses Verified"
    );
    let stages = review_stage_rows(&db, &session).await;
    assert!(
        stages.iter().any(|(req, action, detail)| *req
            && action == "launch_failed"
            && detail.contains("profile store unavailable")),
        "the launch failure must be persisted with its cause — silence was the \
         R013 defect; got {stages:?}"
    );
}

/// The cheap half of observability: even a change that needs no review leaves
/// an eligibility record, so \"no reviewer\" is always explainable.
#[tokio::test]
async fn not_required_review_is_still_recorded() {
    let h = harness(patch_then_resolve()).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let _ = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    let stages = review_stage_rows(&h.db, &session).await;
    assert!(
        stages
            .iter()
            .any(|(req, action, _)| !req && action == "not_required"),
        "eligibility must be evaluated and persisted even when review is not \
         required; got {stages:?}"
    );
}

/// R013r's production finding: an unbounded reviewer burned the FULL 100-round
/// turn ceiling, and when the ceiling stopped it the synthetic stop sentence
/// replaced the findings it had already voiced. A reviewer reading a diff must
/// be cheaply bounded, and a ceilinged review must keep what it established.
#[tokio::test]
async fn ceilinged_reviewer_is_bounded_and_keeps_partial_findings() {
    let mut responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "login added", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent's delivery round answers before the reviewer starts.
        text("login added"),
    ];
    // The reviewer voices a finding in its first round, then wanders: reads
    // forever without concluding. Without a bound it would consume every
    // response below; with one it stops early and the finding survives.
    responses.push(ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![
                ContentPart::Text {
                    text: "FINDING: login() accepts empty credentials".to_string(),
                },
                ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new("r1"),
                        name: "read".to_string(),
                        arguments: serde_json::json!({"path": "src/auth.rs"}),
                    },
                },
            ],
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    });
    for i in 0..60 {
        responses.push(tool_call(
            &format!("r{}", i + 2),
            "read",
            serde_json::json!({"path": "src/auth.rs"}),
        ));
    }
    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    let _ = h
        .engine
        .run(
            &session,
            &s,
            &mut |e| seen.push(e),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let total_requests = h.requests.lock().unwrap().len();
    assert!(
        total_requests <= 30,
        "a reviewer reading a diff must be bounded, not free to burn the full \
         turn ceiling: {total_requests} model calls"
    );
    let summary = seen
        .iter()
        .find_map(|e| match e {
            EngineEvent::SubAgentFinished { summary, .. } => Some(summary.clone()),
            _ => None,
        })
        .expect("the reviewer must reach a terminal event");
    assert!(
        summary.contains("FINDING: login() accepts empty credentials"),
        "a ceilinged review must keep the findings it voiced, not just the \
         stop sentence: {summary}"
    );
}

// ── Multi-agent product closure: reviewer findings + blocking closure truth ──

/// The last persisted EvidenceLedger snapshot for one session.
async fn persisted_ledger(
    db: &Database,
    session: &leveler_core::SessionId,
) -> Option<leveler_coding_workflow::EvidenceLedger> {
    let store = leveler_storage::EngineStores::from_database(db);
    let mut out = None;
    for row in store.events.load(session).await.unwrap() {
        if row.event_type == "evidence_ledger_updated"
            && let Ok(leveler_engine::EngineEvent::EvidenceLedgerUpdated { ledger }) =
                leveler_engine::EngineEvent::from_payload(&row.payload)
        {
            out = Some(ledger);
        }
    }
    out
}

/// A reviewer's correctness finding is adopted durably and attributed — and
/// the model's declared completion stands beside it. The finding used to
/// carry a `blocking` flag that refused the closure until the parent walked it
/// through a resolution lifecycle; a reviewer's sentence of English was never
/// a mechanical fact the runtime could hold a task on.
#[tokio::test]
async fn a_reviewer_finding_is_adopted_without_gating_the_closure() {
    let responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added the login entry point"),
        // Reviewer child rounds: one typed blocking finding, then prose.
        tool_call(
            "rf1",
            "report_finding",
            serde_json::json!({
                "kind": "correctness",
                "summary": "login() accepts any password",
                "file": "src/auth.rs",
                "blocking": true
            }),
        ),
        text("reviewed src/auth.rs: one blocking defect reported"),
        text("reviewed src/auth.rs: one blocking defect reported"),
    ];

    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        TaskOutcome::Completed,
        "the model's declared end stands; the finding is recorded beside it"
    );

    let stages = review_stage_rows(&h.db, &session).await;
    assert!(
        !stages
            .iter()
            .any(|(_, action, _)| action == "blocking_finding_open"),
        "no stage may refuse a closure over a finding: {stages:?}"
    );

    let ledger = persisted_ledger(&h.db, &session)
        .await
        .expect("adoption must persist a ledger snapshot");
    assert_eq!(ledger.findings.len(), 1);
    let f = &ledger.findings[0];
    assert_eq!(f.role, "reviewer");
    assert!(f.source_child.starts_with("reviewer-"));
    assert_eq!(f.summary, "login() accepts any password");
}

/// An observation from a reviewer is knowledge: adopted durably, and the
/// closure stands.
#[tokio::test]
async fn a_reviewer_observation_does_not_refuse_the_closure() {
    let responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added the login entry point"),
        tool_call(
            "rf1",
            "report_finding",
            serde_json::json!({
                "kind": "observation",
                "summary": "consider rate limiting later",
                "file": "src/auth.rs"
            }),
        ),
        text("reviewed src/auth.rs: nothing blocking"),
        text("reviewed src/auth.rs: nothing blocking"),
    ];

    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    let ledger = persisted_ledger(&h.db, &session)
        .await
        .expect("the finding must still be adopted durably");
    assert_eq!(ledger.findings.len(), 1);
    assert_eq!(ledger.findings[0].summary, "consider rate limiting later");
}

/// EventLog replay: reloading the last EvidenceLedgerUpdated after a
/// reviewer adoption returns the same single finding. Resume of a completed
/// session is refused by the engine (start a new task); the durable contract
/// is the snapshot, not a second drive.
#[tokio::test]
async fn persisted_findings_reload_without_duplication() {
    let responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added login", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added login"),
        tool_call(
            "rf1",
            "report_finding",
            serde_json::json!({
                "kind": "correctness",
                "summary": "login() accepts any password",
                "file": "src/auth.rs",
                "blocking": true
            }),
        ),
        text("reviewed: one blocking defect"),
        text("reviewed: one blocking defect"),
    ];
    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    let first = persisted_ledger(&h.db, &session).await.unwrap();
    let second = persisted_ledger(&h.db, &session).await.unwrap();
    assert_eq!(first.findings.len(), 1);
    assert_eq!(first, second, "reload must be identical, not duplicated");
}

// ── Phase 1: contribution trace closure on the independent-review path ──

/// The last `SubAgentFinished` contribution projection for one session.
fn terminal_contribution(
    seen: &[EngineEvent],
) -> Option<Option<leveler_coding_workflow::ChildResultProjection>> {
    seen.iter().rev().find_map(|e| match e {
        EngineEvent::SubAgentFinished { contribution, .. } => Some(contribution.clone()),
        _ => None,
    })
}

/// MA-VALUE-REVIEWER-PILOT found the treatment arm unscorable: the reviewer
/// adopted findings into the parent ledger, then the terminal event reported
/// `contribution: null`. Nothing could join "a reviewer ran" to "and this is
/// what the parent did with what it found".
#[tokio::test]
async fn a_reviewer_finding_reaches_the_terminal_contribution_trace() {
    let responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added the login entry point"),
        tool_call(
            "rf1",
            "report_finding",
            serde_json::json!({
                "kind": "correctness",
                "summary": "login() accepts any password",
                "file": "src/auth.rs",
                "blocking": true
            }),
        ),
        text("reviewed src/auth.rs: one blocking defect reported"),
        text("reviewed src/auth.rs: one blocking defect reported"),
    ];

    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    let _ = h
        .engine
        .run(
            &session,
            &s,
            &mut |e| seen.push(e),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let contribution = terminal_contribution(&seen)
        .expect("the reviewer must reach a terminal event")
        .expect("a reviewer that adopted findings must not report `not measured`");
    assert_eq!(
        contribution.findings_total, 1,
        "the adopted finding must be counted: {contribution:?}"
    );
    assert_eq!(contribution.role, "reviewer");
    assert_eq!(
        contribution.profile_id.as_deref(),
        Some("reviewer"),
        "the trace must name the capability contract that produced it"
    );
    let typed = seen.iter().rev().find_map(|e| match e {
        EngineEvent::SubAgentFinished { outcome, stop, .. } => Some((*outcome, *stop)),
        _ => None,
    });
    assert_eq!(
        typed,
        Some((
            Some(leveler_coding_workflow::ChildStatus::CompletedWithFindings),
            Some(leveler_lifecycle::ChildStop::Completed)
        )),
        "the reviewer terminal is typed like every other child's"
    );
}

/// A reviewer that reports no structured finding contributed a measured zero.
/// That is not the same fact as "no projection exists", and the difference is
/// exactly what made the pilot report claim five zero-finding reviewers that
/// had in fact all reported.
#[tokio::test]
async fn a_reviewer_without_findings_reports_a_measured_zero_not_null() {
    let mut responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added the login entry point"),
    ];
    responses.push(text("reviewed src/auth.rs: no blocking defect found"));
    responses.push(text("reviewed src/auth.rs: no blocking defect found"));

    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    let _ = h
        .engine
        .run(
            &session,
            &s,
            &mut |e| seen.push(e),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let contribution = terminal_contribution(&seen)
        .expect("the reviewer must reach a terminal event")
        .expect("a reviewer that ran must report a projection, even an empty one");
    assert_eq!(contribution.findings_total, 0);
    assert_eq!(contribution.role, "reviewer");
    assert!(
        contribution.profile_id.is_some(),
        "the capability contract must travel with the trace"
    );
}

#[tokio::test]
async fn completion_does_not_run_a_host_owned_verification_gate() {
    let h = harness(patch_resolve_and_proven_ac()).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    let rows = EventRepository::new(&h.db).load(&session).await.unwrap();
    let verification_rows: Vec<_> = rows
        .iter()
        .filter(|row| row.event_type.starts_with("verification_"))
        .collect();
    assert!(
        verification_rows.is_empty(),
        "completion must not run or persist a host-owned verification gate: {verification_rows:?}"
    );
}

/// F7-C TEST B. A failing gate is equally an observation, and its record has
/// to say it failed rather than being absent — an absent record reads as "no
/// check ran", which is a different and softer fact.
#[cfg(any())]
#[tokio::test]
async fn a_failed_engine_gate_is_recorded_as_a_failed_observation() {
    // A red gate buys one repair turn (DIRECT_REPAIR_ATTEMPTS), so the script
    // has to carry a second pass through the loop.
    let mut responses = patch_resolve_and_proven_ac();
    responses.extend(patch_resolve_and_proven_ac());
    let h = harness(responses).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    // Case 3: the model declared completion, the project's checks failed.
    // Both facts are reported; no repair turn is opened on the model's behalf.
    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(
        report.verification_status,
        leveler_coding_workflow::VerificationStatus::Failed
    );
    assert_eq!(
        TurnRepository::new(&h.db)
            .list(&session)
            .await
            .unwrap()
            .len(),
        1,
        "a failed check must not open an automatic repair turn"
    );
    let rows = EventRepository::new(&h.db).load(&session).await.unwrap();
    let check = rows
        .iter()
        .find(|row| row.event_type == "verification_check")
        .expect("the failed check must be durable");
    let payload: serde_json::Value = serde_json::from_str(&check.payload).unwrap();
    assert_eq!(payload["payload"]["observation"]["kind"], "failed");
    assert_ne!(payload["payload"]["execution"]["exit_code"], 0);
}

/// F7-C TEST I. A completion attempt may be made more than once. The ledger
/// must not grow a fresh copy of the same observation each time.
#[cfg(any())]
#[tokio::test]
async fn one_verification_attempt_has_one_canonical_check_fact() {
    let h = harness(patch_resolve_and_proven_ac()).await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    let rows = EventRepository::new(&h.db).load(&session).await.unwrap();
    let engine_records: Vec<_> = rows
        .iter()
        .filter(|row| row.event_type == "verification_check")
        .collect();
    assert_eq!(
        engine_records.len(),
        1,
        "one observation per check per attempt: {engine_records:?}"
    );
}

/// The harness-launched closure reviewer is a model consumer like any child:
/// every call it makes is a `model_requests` row under its own agent id, and
/// its rounds land in the session's persisted progress. Before this, six
/// reviews across the C2 batches ran for minutes each and left no row and no
/// round behind — invisible to the bill and to the task budget.
#[tokio::test]
async fn a_harness_launched_review_is_accounted_and_folded_into_the_session() {
    let mut responses = vec![
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        // The parent resolved without a sentence, so its delivery round writes
        // one before the reviewer child runs.
        text("added the login entry point"),
    ];
    responses.push(text("reviewed src/auth.rs: no blocking defect found"));
    responses.push(text("reviewed src/auth.rs: no blocking defect found"));
    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    h.engine
        .run(
            &session,
            &s,
            &mut |event| seen.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let reviewer = seen
        .iter()
        .find_map(|event| match event {
            EngineEvent::SubAgentStarted { id, role, .. } if role == "reviewer" => Some(id.clone()),
            _ => None,
        })
        .expect("a security-shaped change launches a reviewer");

    // Accounting: the reviewer's calls are rows under its id.
    let rows = leveler_storage::ModelRequestRepository::new(&h.db)
        .load_for_session(&session)
        .await
        .unwrap();
    let reviewer_rows = rows
        .iter()
        .filter(|r| r.agent_id.as_deref() == Some(reviewer.as_str()))
        .count();
    let root_rows = rows.iter().filter(|r| r.agent_id.is_none()).count();
    assert!(
        reviewer_rows >= 1,
        "the reviewer made model calls and none is on the books: {rows:?}"
    );
    assert!(root_rows >= 1, "the root's own rows are still its own");

    // Budget: the session's persisted progress absorbed the reviewer's rounds.
    let started_at = seen
        .iter()
        .position(|e| matches!(e, EngineEvent::SubAgentStarted { .. }))
        .unwrap();
    let before = seen[..started_at]
        .iter()
        .filter_map(|e| match e {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger.cumulative_model_steps),
            _ => None,
        })
        .next_back()
        .unwrap_or(0);
    let after = seen[started_at..]
        .iter()
        .filter_map(|e| match e {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger.cumulative_model_steps),
            _ => None,
        })
        .next_back()
        .unwrap_or(before);
    assert!(
        after >= before + reviewer_rows as u32,
        "the reviewer's {reviewer_rows} round(s) must be in the session's cumulative rounds: before={before} after={after}"
    );
}

/// Stamp provider-reported usage onto a scripted response.
fn with_usage(mut response: ModelResponse, input: u64, cached: u64, output: u64) -> ModelResponse {
    response.usage = TokenUsage {
        input_tokens: input,
        cache_creation_input_tokens: 0,
        cached_input_tokens: cached,
        cached_input_tokens_reported: true,
        reasoning_tokens: None,
        output_tokens: output,
    };
    response
}

/// RCP-A. The number a budget guard admits on and the number the bill
/// reconciles to must be the same number.
///
/// `model_requests` is the durable factual authority for what a session spent.
/// The runtime used to compute its own spend beside it — from the same
/// provider usage, but only for the main loop's own rounds — so a session's
/// advisory calls, its folds and its reviewer were on the books and invisible
/// to admission, while a child's tokens arrived twice by two paths that did
/// not agree. Two authorities that disagree is not an accounting nicety: it is
/// a cost cap that binds at the wrong time, in whichever direction the drift
/// happens to run.
///
/// This pins the projection to the ledger field by field over a run that
/// spends in every lane it has: root rounds with reported usage, a
/// contract-derivation advisory the mock answers with none, and a
/// harness-launched reviewer.
#[tokio::test]
async fn runtime_spend_admission_reconciles_with_the_durable_ledger() {
    let mut responses = vec![
        // Deliberately unstamped: a gateway that reports no usage at all.
        tool_call(
            "c1",
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
            }),
        ),
        with_usage(
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "added the login entry point", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
            ),
            5_000,
            4_500,
            80,
        ),
    ];
    responses.push(with_usage(
        text("reviewed src/auth.rs: no blocking defect found"),
        900,
        0,
        40,
    ));
    responses.push(with_usage(
        text("reviewed src/auth.rs: no blocking defect found"),
        950,
        0,
        30,
    ));
    let mut h = harness(responses).await;
    // The reviewer is the child lane this reconciliation is about, and
    // `IndependentReviewPolicy` defaults to `Off`: a run that spends in one
    // lane only cannot prove the two authorities agree, so ask for it.
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen: Vec<EngineEvent> = Vec::new();
    h.engine
        .run(
            &session,
            &s,
            &mut |event| seen.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let durable = leveler_storage::ModelRequestRepository::new(&h.db)
        .reconcile_session(&session)
        .await
        .unwrap();
    let ledger = seen
        .iter()
        .filter_map(|e| match e {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger.clone()),
            _ => None,
        })
        .next_back()
        .expect("a run that spent anything publishes its ledger");

    assert!(
        !durable.by_agent.is_empty(),
        "the run must spend in a child lane too, or this proves nothing: {durable:?}"
    );
    assert!(
        durable.total.requests > durable.root.requests,
        "root and child rows must both be present: {durable:?}"
    );
    assert_eq!(
        ledger.cumulative_model_tokens - ledger.cumulative_estimated_model_tokens,
        durable.total.input_tokens + durable.total.output_tokens,
        "the audited share of runtime token admission must BE the durable \
         ledger's own total (durable={:?}, runtime={}, estimated={})",
        durable.total,
        ledger.cumulative_model_tokens,
        ledger.cumulative_estimated_model_tokens,
    );
    assert_eq!(
        ledger.cumulative_cost_usd_micros, durable.total.cost_usd_micros,
        "runtime cost admission must be the durable ledger's own total \
         (durable={:?}, runtime={})",
        durable.total, ledger.cumulative_cost_usd_micros,
    );
    assert_eq!(
        durable.total.rows_without_cost, 1,
        "the missing usage remains unpriced even when the model has pricing: {:?}",
        durable.total
    );
    assert!(ledger.has_unpriced_model_attempt);
    assert!(
        ledger.cumulative_estimated_model_tokens > 0,
        "the first round reports no usage at all; the estimate standing in for \
         it is what keeps a token budget binding, and it must stay visible as \
         an estimate rather than blend into the audited total"
    );
}

// ── Model-step semantics: budget correctness, not a task budget ─────────────

/// The last `ProgressUpdated` ledger the session persisted.
async fn last_ledger(
    db: &Database,
    session: &leveler_core::SessionId,
) -> leveler_coding_workflow::ProgressLedger {
    let store = leveler_storage::EngineStores::from_database(db);
    let mut latest = None;
    for row in store.events.load(session).await.unwrap() {
        if let Ok(leveler_engine::EngineEvent::ProgressUpdated { ledger }) =
            leveler_engine::EngineEvent::from_payload(&row.payload)
        {
            latest = Some(ledger);
        }
    }
    latest.expect("a run persists its progress ledger")
}

/// §F: a goal task that needs MORE model steps than the small task-level counts
/// the old wiring used (10/15) must still complete normally. The product's
/// shape is `UntilTerminal` + a generous mechanical safety ceiling, so a model
/// step count can never stand in for "the task is done".
#[tokio::test]
async fn a_goal_task_longer_than_a_small_step_count_still_completes() {
    const READS: usize = 11;
    let mut responses: Vec<ModelResponse> = (0..READS)
        .map(|i| {
            tool_call(
                &format!("r{i}"),
                "read",
                serde_json::json!({"path": format!("src/f{i}.rs")}),
            )
        })
        .collect();
    responses.push(patch_add("p1", "src/added.rs", "pub fn added() {}"));
    responses.push(tool_call(
        "g1",
        "update_goal",
        serde_json::json!({"status": "complete", "summary": "inspected and added a function", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
    ));

    // Distinct files so every read is novel progress: the run is long because
    // the WORK is long, which is exactly the case a step count must not cut.
    let h = harness_with(responses, PermissionProfile::Assisted, |dir| {
        for i in 0..READS {
            std::fs::write(
                dir.join("src").join(format!("f{i}.rs")),
                format!("pub fn f{i}() {{}}\n"),
            )
            .unwrap();
        }
    })
    .await;

    let mut s = spec(&h);
    s.runtime.continuation = leveler_agent::ContinuationPolicy::UntilTerminal;
    s.runtime.limits = leveler_agent::StepLimits {
        max_model_steps: Some(leveler_agent::DEFAULT_MODEL_STEP_CEILING),
        ..leveler_agent::StepLimits::default()
    };
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        TaskOutcome::Completed,
        "a >10 step task must complete, not be truncated: {report:?}"
    );
    assert_eq!(report.stop_reason, StopReason::Completed);
    assert!(
        report.model_steps as usize > 10,
        "this task deliberately needs more than 10 model steps, got {}",
        report.model_steps
    );
    assert!(
        report.model_steps < leveler_agent::DEFAULT_MODEL_STEP_CEILING,
        "the safety ceiling must not be what ended this run: {}",
        report.model_steps
    );
}

/// P1-B: resolving the goal is not delivering to the person.
///
/// The dogfood run ended with `Goal: completed` / `Runtime: completed` and the
/// TUI's `⚠ 执行已结束，但未提交最终回答`, because the model's last action was the
/// `update_goal` call itself. The goal still settles; the turn now spends one
/// delivery round so the person gets an answer in the model's own words.
#[tokio::test]
async fn a_resolution_without_a_sentence_gets_one_delivery_round() {
    let h = harness(vec![
        read_call_named("c1", "src/lib.rs"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "read the library", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        text("I read src/lib.rs; the function is unchanged and needs no edit."),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(report.stop_reason, StopReason::Completed);
    assert!(
        report
            .final_text
            .contains("the function is unchanged and needs no edit"),
        "the person gets the model's own answer, not the goal summary: {:?}",
        report.final_text
    );
    assert!(
        report.completion_warnings.is_empty(),
        "an answer was delivered, so there is nothing to warn about: {:?}",
        report.completion_warnings
    );
}

/// The fallback stays honest: a model that never writes the answer leaves the
/// goal summary as the delivery, and the terminal says so instead of pretending.
#[tokio::test]
async fn a_resolution_that_never_produces_an_answer_is_reported_as_such() {
    let h = harness(vec![
        read_call_named("c1", "src/lib.rs"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "read the library", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        text(""),
        text(""),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(report.final_text, "read the library");
    assert!(
        report
            .completion_warnings
            .iter()
            .any(|warning| warning.contains("wrote no final answer")),
        "the terminal must state that the answer is missing: {:?}",
        report.completion_warnings
    );
}

fn prose_and_tools(prose: &str, calls: Vec<(&str, &str, serde_json::Value)>) -> ModelResponse {
    let mut content = Vec::new();
    if !prose.is_empty() {
        content.push(ContentPart::Text {
            text: prose.to_string(),
        });
    }
    for (id, name, arguments) in calls {
        content.push(ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new(id),
                name: name.to_string(),
                arguments,
            },
        });
    }
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content,
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

/// A tool round after the goal is accepted is wrap-up, not the delivery.
///
/// The observed failure spent both post-acceptance rounds on checks. The turn
/// then ended on the second tool result, so the model never saw those results
/// in a request that could still write the answer. The answer after that
/// second check is the delivery.
#[tokio::test]
async fn a_second_post_settlement_tool_round_still_gets_a_delivery() {
    let h = harness(vec![
        read_call_named("c1", "src/lib.rs"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "read the library", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        read_call_named("c2", "src/lib.rs"),
        read_call_named("c3", "src/lib.rs"),
        text("完整结论：库已读过，没有需要改的地方。"),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(report.stop_reason, StopReason::Completed);
    assert!(
        report.final_text.contains("完整结论"),
        "the answer written after the wrap-up checks is the delivery: {:?}",
        report.final_text
    );
    assert!(
        report.completion_warnings.is_empty(),
        "an answer was delivered: {:?}",
        report.completion_warnings
    );
    let persisted = MessageRepository::new(&h.db).load(&session).await.unwrap();
    let notice_at = persisted
        .iter()
        .position(|payload| payload.contains("this round is the delivery"));
    let answer_at = persisted
        .iter()
        .position(|payload| payload.contains("完整结论"));
    assert!(
        answer_at.is_some_and(|answer| notice_at.is_some_and(|notice| answer > notice)),
        "two wrap-up checks still leave the answer in session_messages after the delivery notice; answer={answer_at:?} notice={notice_at:?} rows={}",
        persisted.len()
    );
}

/// One check between acceptance and the answer still delivers, and does not
/// spend a second model request after the answer itself.
#[tokio::test]
async fn one_post_settlement_check_then_the_answer_is_the_delivery() {
    let h = harness(vec![
        read_call_named("c1", "src/lib.rs"),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "read the library", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        read_call_named("c2", "src/lib.rs"),
        text("完整结论：再读了一次，函数没变。"),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        report.final_text.contains("完整结论"),
        "one wrap-up check must not consume the delivery: {:?}",
        report.final_text
    );
    assert!(
        report.completion_warnings.is_empty(),
        "{:?}",
        report.completion_warnings
    );
    {
        let requests = h.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            4,
            "read, resolve, one check, the answer — no extra request: {}",
            requests.len()
        );
        let notice = requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .map(Message::text_content)
            .find(|text| text.contains("this round is the delivery"))
            .unwrap_or_default();
        assert!(
            notice.contains("still owed after that result returns"),
            "a check after acceptance must not be described as the same round as the answer: {notice}"
        );
        assert!(
            !notice.contains("run it in this round and then answer"),
            "the notice must not tell the model to answer before the check returns: {notice}"
        );
        assert!(
            !notice.contains("nohup does not"),
            "the notice must not send the model to rewrite process groups: {notice}"
        );
    };
    // The live turn can show the answer while session_messages still ends on
    // the delivery notice. Resume reloads the sink, so the answer has to be
    // the row after that notice.
    let persisted = MessageRepository::new(&h.db).load(&session).await.unwrap();
    let notice_at = persisted
        .iter()
        .position(|payload| payload.contains("this round is the delivery"));
    let answer_at = persisted
        .iter()
        .position(|payload| payload.contains("完整结论"));
    assert!(
        answer_at.is_some_and(|answer| notice_at.is_some_and(|notice| answer > notice)),
        "the answer after acceptance must be stored after the delivery notice; answer={answer_at:?} notice={notice_at:?} rows={}",
        persisted.len()
    );
}

/// Prose written before a tool call is progress. When the post-acceptance
/// checks never turn into an answer, the goal summary is the fallback and the
/// terminal says the answer is missing. The progress sentence is not that answer.
#[tokio::test]
async fn a_process_sentence_is_not_the_final_answer_when_tools_follow() {
    let h = harness(vec![
        prose_and_tools(
            "先看一下文件，还没结论。",
            vec![("c1", "read", serde_json::json!({"path": "src/lib.rs"}))],
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "read the library", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
        ),
        read_call_named("c2", "src/lib.rs"),
        read_call_named("c3", "src/lib.rs"),
        read_call_named("c4", "src/lib.rs"),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert_eq!(
        report.final_text, "read the library",
        "the goal summary is the fallback, not the process sentence: {:?}",
        report.final_text
    );
    assert!(
        !report.final_text.contains("先看一下"),
        "progress prose must not be reported as the answer: {:?}",
        report.final_text
    );
    assert!(
        report
            .completion_warnings
            .iter()
            .any(|warning| warning.contains("wrote no final answer")),
        "the terminal must say the answer is missing: {:?}",
        report.completion_warnings
    );
}

/// An answer the model declares in the same round as `update_goal`, with no
/// later work tool, is the delivery. The turn ends on it.
#[tokio::test]
async fn an_answer_beside_update_goal_is_the_delivery() {
    let h = harness(vec![
        read_call_named("c1", "src/lib.rs"),
        prose_and_tools(
            "完整结论：库已读过，函数没变。",
            vec![(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "read the library",
                    "deliver_answer": true,
                }),
            )],
        ),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        report.final_text.contains("完整结论"),
        "the answer written with the resolution is the delivery: {:?}",
        report.final_text
    );
    assert!(
        report.completion_warnings.is_empty(),
        "{:?}",
        report.completion_warnings
    );
    let requests = h.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "the resolution round already answered, so no delivery request follows: {}",
        requests.len()
    );
}

/// Process prose beside `update_goal` and a real tool is not the delivery.
/// The tool result has to come back, and the later answer is what the person gets.
#[tokio::test]
async fn prose_beside_a_work_tool_does_not_end_the_turn() {
    let h = harness(vec![
        prose_and_tools(
            "先核对一下再收尾。",
            vec![
                (
                    "g1",
                    "update_goal",
                    serde_json::json!({"status": "complete", "summary": "read the library", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
                ),
                ("c1", "read", serde_json::json!({"path": "src/lib.rs"})),
            ],
        ),
        text("完整结论：核对过了，函数没变。"),
    ])
    .await;
    let spec = spec(&h);
    let session = h.engine.create_task(&spec).await.unwrap();
    let report = h
        .engine
        .run(&session, &spec, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        report.final_text.contains("完整结论"),
        "the post-check answer is the delivery, not the process sentence: {:?}",
        report.final_text
    );
    assert!(
        !report.final_text.contains("先核对"),
        "{:?}",
        report.final_text
    );
    assert!(
        report.completion_warnings.is_empty(),
        "{:?}",
        report.completion_warnings
    );
}

/// §G + §E end-to-end: the safety ceiling ends a drive honestly (resumable,
/// `TurnLimitReached`, not a resource budget), and a resume continues the
/// task's spend while getting a fresh per-drive step counter.
#[tokio::test]
async fn the_step_ceiling_is_per_drive_and_resume_continues_task_spend() {
    // Drive 1: the ceiling stops it after two model steps.
    let h = harness(vec![
        read_call_named("c1", "src/lib.rs"),
        read_call_named("c2", "src/lib.rs"),
        read_call_named("c3", "src/lib.rs"),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.continuation = leveler_agent::ContinuationPolicy::UntilTerminal;
    s.runtime.limits = leveler_agent::StepLimits {
        max_model_steps: Some(2),
        ..leveler_agent::StepLimits::default()
    };
    let session = h.engine.create_task(&s).await.unwrap();
    let first = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(first.stop_reason, StopReason::TurnLimitReached);
    assert_eq!(
        first.model_steps, 2,
        "the pinned ceiling is exactly what fired"
    );
    let detail = first.stop_detail.as_deref().unwrap_or("");
    assert!(
        detail.contains("model_step_ceiling=2"),
        "the detail must name the ceiling that fired: {detail:?}"
    );
    let after_first = last_ledger(&h.db, &session).await;

    // Drive 2: resume on the same database with a generous ceiling.
    let dir2 = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir2.path().join("src")).unwrap();
    std::fs::write(dir2.path().join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let workspace = Workspace::new(dir2.path()).unwrap();
    let engine2 = CodingRuntime {
        engine: TaskEngine {
            stores: leveler_storage::EngineStores::from_database(&h.db),
            runtime_id: leveler_core::RuntimeId::new("rt-test"),
            boot: leveler_engine::EngineBoot {
                id: leveler_core::BootId::generate(),
                liveness: std::sync::Arc::new(leveler_test_support::TestBoots::new()),
            },
        },
        factory: ExecutorFactory {
            session_brief: None,
            session_reminder: None,
            context_usage_anchor: None,
            soft_fold_retry_at: None,
            browser_scope_cleanup: None,
            tool_discovery: None,
            resource_grants: std::sync::Arc::new(
                leveler_storage::MemoryResourceGrantStore::default(),
            ),
            runtime: Arc::new(MockRuntime::new(vec![
                patch_add("p1", "src/added.rs", "pub fn added() {}"),
                tool_call(
                    "g1",
                    "update_goal",
                    serde_json::json!({"status": "complete", "summary": "done", "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}}),
                ),
            ])),
            registry: Arc::new(default_registry()),
            tool_context: ToolContext::with_environment(
                workspace,
                PermissionProfile::Assisted,
                Arc::new(leveler_core::EnvSnapshot::new(
                    std::env::vars_os(),
                    std::env::current_dir().unwrap_or_default(),
                    std::env::temp_dir(),
                )),
            )
            .trust_all_definitions_for_tests(),
            model: ModelRef::new("mock", "m"),
            model_switch: None,
            commit_co_author: true,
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
    let mut s2 = spec(&h);
    s2.coding.repository = Some(dir2.path().to_path_buf());
    s2.runtime.continuation = leveler_agent::ContinuationPolicy::UntilTerminal;
    s2.runtime.limits = leveler_agent::StepLimits {
        max_model_steps: Some(leveler_agent::DEFAULT_MODEL_STEP_CEILING),
        ..leveler_agent::StepLimits::default()
    };

    let second = engine2
        .resume(&session, &s2, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(second.outcome, TaskOutcome::Completed);

    // §G: the second drive's count is its OWN (a fresh per-drive ceiling), and
    // the task epoch carries the sum. Neither number is a "task budget left".
    let after_second = last_ledger(&h.db, &session).await;
    assert_eq!(after_second.cumulative_model_steps, 2 + second.model_steps);
    assert!(
        after_second.cumulative_model_tokens > after_first.cumulative_model_tokens,
        "task-level token spend must keep accumulating across a resume: {} -> {}",
        after_first.cumulative_model_tokens,
        after_second.cumulative_model_tokens
    );
}

#[tokio::test]
async fn harness_reviewer_uses_parent_residual_token_budget() {
    let responses = vec![
        with_usage(
            tool_call(
                "edit",
                "apply_patch",
                serde_json::json!({
                    "patch": "*** Begin Patch\n*** Add File: src/auth.rs\n+pub fn login() {}\n*** End Patch"
                }),
            ),
            49_980,
            0,
            20,
        ),
        with_usage(
            tool_call(
                "done",
                "update_goal",
                serde_json::json!({
                    "status": "complete", "summary": "added login",
                    "verification": {"status": "not_applicable", "detail": "test fixture: no executable check"}
                }),
            ),
            99_980,
            0,
            20,
        ),
        // The resolution ran without a sentence, so the delivery round answers
        // here; it is also the round whose spend must fit the parent's residual
        // budget instead of a fresh cap.
        with_usage(text("added login"), 0, 0, 0),
        with_usage(
            tool_call(
                "inspect",
                "read",
                serde_json::json!({"path": "src/auth.rs"}),
            ),
            59_980,
            0,
            20,
        ),
        with_usage(
            text("This response must not be requested after the shared budget is spent."),
            30,
            0,
            20,
        ),
    ];
    let mut h = harness(responses).await;
    h.engine.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let mut s = spec(&h);
    s.runtime.limits.max_model_tokens = Some(200_000);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut seen = Vec::new();
    h.engine
        .run(
            &session,
            &s,
            &mut |event| seen.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        h.requests.lock().unwrap().len(),
        4,
        "the parent's edit, its resolution, its delivery round, and then ONE \
         reviewer round under the remaining 50,000 tokens — not a fresh 200,000 cap"
    );
    let rows = leveler_storage::ModelRequestRepository::new(&h.db)
        .load_for_session(&session)
        .await
        .unwrap();
    assert_eq!(
        rows.len(),
        4,
        "every actual request must be durable exactly once"
    );
    assert_eq!(rows.iter().filter(|r| r.agent_id.is_some()).count(), 1);
    let ledger = seen
        .iter()
        .rev()
        .find_map(|event| match event {
            EngineEvent::ProgressUpdated { ledger } => Some(ledger),
            _ => None,
        })
        .unwrap();
    // The fixture reports 210,000 tokens of usage across the parent rounds and
    // the reviewer's own round. The remainder of the ledger is the projection
    // for the request that the spent budget refused. That projection tracks the
    // host's prompt (tool catalog and rules), so the contract is its bound: it
    // stays inside the parent's remaining 50,000 tokens, not a fresh 200,000
    // cap. The request count above is what proves the refusal.
    let observed = 210_000;
    assert!(
        ledger.cumulative_model_tokens >= observed,
        "the ledger must carry the fixture's reported spend: {}",
        ledger.cumulative_model_tokens
    );
    assert!(
        ledger.cumulative_model_tokens <= observed + 50_000,
        "the refused request's projection must stay inside the parent's remaining 50,000 tokens: {}",
        ledger.cumulative_model_tokens
    );
}

#[tokio::test]
async fn a_multimodal_goal_requires_resolution_and_keeps_its_original_wal_content() {
    let h = harness(vec![
        text("I looked at the image."),
        text("The image has been inspected."),
        tool_call(
            "finish",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"implemented the pictured change"}),
        ),
    ])
    .await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let content = vec![
        ContentPart::Text {
            text: s.runtime.goal.clone(),
        },
        ContentPart::Image {
            source: leveler_model::ImageSource::Url {
                url: "https://example.invalid/task.png".into(),
            },
        },
    ];
    let report = h
        .engine
        .run_with_content(
            &session,
            &s,
            content.clone(),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        report.stop_reason,
        StopReason::Completed,
        "an image cannot turn a Goal into an ordinary answered chat: the quiet rounds \
         continue until the model actually resolves the goal"
    );
    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        GoalStore::unfinished(&h.db).await.unwrap().is_empty(),
        "the goal is settled by the model's own terminal, not by an answer"
    );
    let turns = TurnRepository::new(&h.db).list(&session).await.unwrap();
    assert_eq!(
        turns.len(),
        1,
        "still one turn: continuation buys rounds, not turns"
    );
    assert_eq!(turns[0].kind, "user");
    let continuation =
        leveler_engine::decode_turn_continuation(turns[0].payload.as_deref().unwrap()).unwrap();
    assert!(
        continuation.goal_id.is_some(),
        "the Goal identity is durable from the first turn"
    );
    assert_eq!(continuation.initiating_message.unwrap().content, content);
    {
        let requests = h.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            4,
            "two continued quiet rounds, the resolving call, and the delivery round"
        );
        assert!(
            requests[0]
                .tools
                .iter()
                .any(|tool| tool.name == "update_goal")
        );
        assert!(
            requests[0]
                .messages
                .iter()
                .any(|message| message.role == Role::User && message.content == content)
        );
    }
}

struct FailingCheckpointWrites {
    db: Database,
    fail: std::sync::atomic::AtomicBool,
}
#[async_trait]
impl leveler_storage::GoalCheckpointStore for FailingCheckpointWrites {
    async fn create(
        &self,
        new: leveler_storage::NewGoalCheckpoint,
        now: leveler_core::Timestamp,
    ) -> Result<leveler_storage::GoalCheckpointRecord, leveler_storage::StorageError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(leveler_storage::StorageError::InvalidData(
                "checkpoint disk unavailable".into(),
            ));
        }
        leveler_storage::GoalCheckpointStore::create(&self.db, new, now).await
    }
    async fn get(
        &self,
        id: &leveler_core::GoalCheckpointId,
    ) -> Result<Option<leveler_storage::GoalCheckpointRecord>, leveler_storage::StorageError> {
        leveler_storage::GoalCheckpointStore::get(&self.db, id).await
    }
    async fn latest_for_goal(
        &self,
        id: &leveler_core::GoalId,
    ) -> Result<Option<leveler_storage::GoalCheckpointRecord>, leveler_storage::StorageError> {
        leveler_storage::GoalCheckpointStore::latest_for_goal(&self.db, id).await
    }
    async fn for_goal(
        &self,
        id: &leveler_core::GoalId,
    ) -> Result<Vec<leveler_storage::GoalCheckpointRecord>, leveler_storage::StorageError> {
        leveler_storage::GoalCheckpointStore::for_goal(&self.db, id).await
    }
}

#[tokio::test]
async fn a_failed_continuation_checkpoint_preserves_owed_goal_and_live_services_for_resume() {
    let mut h = harness(vec![
        text("Still inspecting."),
        text("Work remains."),
        text("More work remains."),
        tool_call(
            "finish",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"finished after storage recovered"}),
        ),
    ])
    .await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let checkpoints = Arc::new(FailingCheckpointWrites {
        db: h.db.clone(),
        fail: std::sync::atomic::AtomicBool::new(true),
    });
    h.engine.engine.stores.goal_checkpoints = checkpoints.clone();
    h.engine.factory.tool_context = h
        .engine
        .factory
        .tool_context
        .clone()
        .with_session_scope(session.as_str());
    let tasks = h.engine.factory.background_tasks.clone();
    let bg = tasks
        .spawn_owned(
            leveler_execution::ProcessRequest::new(
                "sleep",
                vec!["30".into()],
                h.dir.path().to_path_buf(),
            ),
            None,
            Some(session.as_str()),
        )
        .await
        .unwrap();
    let mut seen = Vec::new();
    let result = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| seen.push(event),
            CancellationToken::new(),
        )
        .await;
    let retained = tasks
        .active_snapshots_for_scope(session.as_str())
        .await
        .iter()
        .any(|task| task.id == bg);
    // Always reap the test process before assertions, including the red run.
    tasks.kill(&bg).await.unwrap();
    tasks
        .wait(
            &bg,
            Some(std::time::Duration::from_secs(5)),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        result.is_err(),
        "checkpoint failure remains visible to the caller"
    );
    let row = SessionRepository::new(&h.db)
        .get(&session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        SessionRepository::new(&h.db)
            .execution(&session)
            .await
            .unwrap()
            .unwrap()
            .3,
        Some(TaskOutcome::Interrupted)
    );
    assert_eq!(row.status, leveler_lifecycle::SessionStatus::Interrupted);
    assert_eq!(row.state, leveler_coding_workflow::AgentState::Execute);
    assert!(
        retained,
        "a failed derived checkpoint must not reap the owed goal's service"
    );
    assert_eq!(GoalStore::unfinished(&h.db).await.unwrap().len(), 1);
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, EngineEvent::GoalCheckpointCreated { .. }))
    );
    assert!(seen.iter().any(|event| matches!(event, EngineEvent::TaskFinished { outcome: TaskOutcome::Interrupted, reason: Some(reason), .. } if reason.contains("checkpoint disk unavailable"))));
    checkpoints
        .fail
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let resumed = h
        .engine
        .resume(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resumed.stop_reason, StopReason::Completed);
    assert!(GoalStore::unfinished(&h.db).await.unwrap().is_empty());
}

#[tokio::test]
async fn progressive_same_round_enable_does_not_authorize_unadvertised_calls() {
    use leveler_agent::capability::{CapabilityDisclosure, CapabilityId};
    let mut enable = tool_call(
        "enable",
        "capability",
        serde_json::json!({"action":"enable","id":"skills"}),
    );
    enable.message.content.push(ContentPart::ToolCall {
        call: ToolCall {
            id: ToolCallId::new("hidden"),
            name: "load_skill".into(),
            arguments: serde_json::json!({"content":"must not write"}),
        },
    });
    let mut h = harness(vec![
        enable,
        tool_call(
            "done",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"done"}),
        ),
    ])
    .await;
    h.engine.factory.capabilities = Some(Arc::new(
        CapabilityDisclosure::new(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            vec![],
        )
        .unwrap(),
    ));
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    let requests = h.requests.lock().unwrap();
    assert!(
        !requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "load_skill")
    );
    assert!(
        requests[1]
            .tools
            .iter()
            .any(|tool| tool.name == "load_skill")
    );
    assert!(requests[1].messages.iter().flat_map(|message| &message.content).any(|part| matches!(part, ContentPart::ToolResult { result } if result.call_id.as_str() == "hidden" && result.is_error && (result.content.contains("following request") || result.content.contains("not enabled")))));
}

#[tokio::test]
async fn progressive_resume_restores_pack_and_new_goal_starts_small() {
    use leveler_agent::capability::{CapabilityDisclosure, CapabilityId};
    let mut h = harness(vec![
        tool_call(
            "enable",
            "capability",
            serde_json::json!({"action":"enable","id":"skills"}),
        ),
        tool_call(
            "resume_done",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"done"}),
        ),
        // The resumed goal resolved without a sentence: its delivery round
        // answers before the new goal starts.
        text("done"),
        tool_call(
            "new_done",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"done"}),
        ),
    ])
    .await;
    let fresh = || {
        Arc::new(
            CapabilityDisclosure::new(
                CapabilityId::ALL.to_vec(),
                CapabilityId::ALL.to_vec(),
                vec![],
            )
            .unwrap(),
        )
    };
    h.engine.factory.capabilities = Some(fresh());
    let mut s = spec(&h);
    s.runtime.continuation = leveler_agent::ContinuationPolicy::bounded(1);
    let session = h.engine.create_task(&s).await.unwrap();
    let stopped = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stopped.outcome, TaskOutcome::BudgetLimited);
    h.engine.factory.capabilities = Some(fresh());
    s.runtime.continuation = leveler_agent::ContinuationPolicy::UntilTerminal;
    h.engine
        .resume(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    s.runtime.goal = "new unrelated goal".into();
    let new_session = h.engine.create_task(&s).await.unwrap();
    h.engine
        .run(&new_session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    let requests = h.requests.lock().unwrap();
    // Five requests: the enabling round, the resumed drive's resolution and its
    // delivery round, then the new goal's resolution and its delivery round.
    assert_eq!(requests.len(), 5);
    assert!(
        !requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "load_skill")
    );
    assert!(
        requests[1]
            .tools
            .iter()
            .any(|tool| tool.name == "load_skill")
    );
    assert!(
        !requests[3]
            .tools
            .iter()
            .any(|tool| tool.name == "load_skill"),
        "a new goal starts from the small pack again"
    );
}

#[tokio::test]
async fn progressive_capability_control_rejects_malformed_arguments() {
    use leveler_agent::capability::{CapabilityDisclosure, CapabilityId};
    for args in [
        serde_json::json!({"action":"list","id":123}),
        serde_json::json!({"action":"enable","id":""}),
        serde_json::json!({"action":"status","unexpected":true}),
    ] {
        let mut h = harness(vec![
            tool_call("malformed", "capability", args.clone()),
            tool_call(
                "done",
                "update_goal",
                serde_json::json!({"status":"complete","summary":"done"}),
            ),
        ])
        .await;
        h.engine.factory.capabilities = Some(Arc::new(
            CapabilityDisclosure::new(
                CapabilityId::ALL.to_vec(),
                CapabilityId::ALL.to_vec(),
                vec![],
            )
            .unwrap(),
        ));
        let s = spec(&h);
        let session = h.engine.create_task(&s).await.unwrap();
        h.engine
            .run(&session, &s, &mut |_| {}, CancellationToken::new())
            .await
            .unwrap();
        let requests = h.requests.lock().unwrap();
        assert!(requests[1].messages.iter().flat_map(|message| &message.content).any(|part| matches!(part, ContentPart::ToolResult {result} if result.call_id.as_str() == "malformed" && result.is_error)), "malformed control was accepted: {args}");
        assert_eq!(requests[0].tools, requests[1].tools);
        assert!(
            h.engine
                .factory
                .capabilities
                .as_ref()
                .unwrap()
                .active()
                .is_empty()
        );
    }
}

/// The completion gate is wired, not just a pure predicate: a `complete`
/// that cites a command the runtime never ran is refused, and the model can
/// then declare the honest alternative.
#[tokio::test]
async fn a_completion_that_cites_an_unrun_command_is_refused_then_not_applicable_is_accepted() {
    let h = harness(vec![
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "done",
                "verification": {
                    "status": "passed",
                    "detail": "go test ./..."
                }
            }),
        ),
        tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "done",
                "verification": {
                    "status": "not_applicable",
                    "detail": "read-only investigation for this fixture"
                }
            }),
        ),
    ])
    .await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut intercepted = Vec::new();
    let mut refused = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| match event {
                leveler_engine::EngineEvent::GoalIntercepted { kind, detail } => {
                    intercepted.push((kind, detail));
                }
                leveler_engine::EngineEvent::ToolCallFinished {
                    name,
                    is_error: true,
                    preview,
                    ..
                } if name == "update_goal" => refused.push(preview),
                _ => {}
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed);
    assert!(
        intercepted
            .iter()
            .any(|(kind, detail)| kind == "verification_refused" && detail.contains("never ran")),
        "the unrun citation must be refused with the fact: {intercepted:?}"
    );
    assert!(report.completion_warnings.is_empty());
    let verification = report.verification.as_ref().expect("verification report");
    assert_eq!(
        verification.status,
        leveler_coding_workflow::VerificationStatus::Reported,
        "a read-only goal's not_applicable is model judgement, not missing evidence: \
         {verification:?}"
    );
    assert!(verification.records.is_empty());
    assert!(verification.notes.is_empty());
    // The UI projects this same refusal: the preview names the gate, so a
    // client can state the reason without re-reading the model-facing prose.
    assert!(
        refused
            .iter()
            .any(|preview| preview.starts_with("[goal_refused:verification_refused]")),
        "the refusal preview must name its gate: {refused:?}"
    );
}

/// A later block can supersede an accepted completion during delivery. Check
/// the first receipt independently of the final outcome.
async fn failed_verification_attempt(
    verification: serde_json::Value,
) -> (leveler_agent::coding::TaskReport, Vec<EngineEvent>) {
    let (program, args, script_name, script) = if cfg!(windows) {
        (
            "cmd",
            vec!["/c", "verify.cmd"],
            "verify.cmd",
            "exit /b 1\r\n",
        )
    } else {
        ("sh", vec!["./verify.sh"], "verify.sh", "exit 1\n")
    };
    let h = harness_with(
        vec![
            tool_call(
                "v1",
                "run_command",
                serde_json::json!({
                    "program": program,
                    "args": args,
                    "reason": "run the acceptance check"
                }),
            ),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "done",
                    "verification": verification
                }),
            ),
            tool_call(
                "g2",
                "update_goal",
                serde_json::json!({"status": "blocked", "summary": "acceptance check fails"}),
            ),
        ],
        PermissionProfile::Assisted,
        move |dir| std::fs::write(dir.join(script_name), script).unwrap(),
    )
    .await;
    let s = spec(&h);
    let session = h.engine.create_task(&s).await.unwrap();
    let mut events = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if matches!(
                    event,
                    EngineEvent::ToolCallFinished { .. } | EngineEvent::GoalIntercepted { .. }
                ) {
                    events.push(event);
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Blocked, "{report:?}");
    assert_eq!(report.stop_reason, StopReason::Blocked);
    assert!(
        matches!(
            events.first(),
            Some(EngineEvent::ToolCallFinished { call_id, name, is_error: true, exit_code: Some(1), .. })
                if call_id == "v1" && name == "command"
        ),
        "{events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(EngineEvent::ToolCallFinished { call_id, name, is_error: false, preview, .. })
                if call_id == "g2" && name == "update_goal" && preview == "Goal blocked."
        ),
        "{events:?}"
    );
    (report, events)
}

#[tokio::test]
async fn a_failed_verification_cannot_be_closed_as_complete() {
    let (report, events) = failed_verification_attempt(serde_json::json!({
        "status": "passed", "citations": [{"call_id": "v1"}]
    }))
    .await;

    assert!(
        matches!(
            events.as_slice(),
            [_, EngineEvent::GoalIntercepted { kind, detail },
                EngineEvent::ToolCallFinished { call_id, name, is_error: true, preview, .. }, _]
                if kind == "verification_refused" && detail.contains("command failed")
                    && detail.contains("v1") && call_id == "g1" && name == "update_goal"
                    && preview.starts_with("[goal_refused:verification_refused]")
        ),
        "{events:?}"
    );
    assert!(report.verification.is_none(), "{report:?}");
}

/// A failed command outside a declared scope or citation does not become
/// a required check merely because the model described it as one.
#[tokio::test]
async fn an_uncited_failed_verification_is_reported_before_a_later_block() {
    let (report, events) = failed_verification_attempt(serde_json::json!({
        "status": "not_applicable", "detail": "treat it as done"
    }))
    .await;

    assert!(
        matches!(
            events.as_slice(),
            [_, EngineEvent::ToolCallFinished {call_id, name, is_error: false, preview, ..}, _]
                if call_id == "g1" && name == "update_goal" && preview == "Goal completed."
        ),
        "{events:?}"
    );
    let verification = report.verification.expect("model judgement");
    assert_eq!(
        verification.status,
        leveler_coding_workflow::VerificationStatus::Reported
    );
    assert!(verification.records.is_empty());
    assert!(verification.notes.is_empty());
}

/// A completion can precede a scope change in the same batch or in its
/// delivery round. In either case the new requirement outlives a step limit.
#[tokio::test]
async fn a_scope_change_before_delivery_reopens_the_goal() {
    for (same_batch, interrupt) in [(true, false), (false, false), (false, true)] {
        let complete = |id| {
            tool_call(
                id,
                "update_goal",
                serde_json::json!({"status":"complete", "summary":"done"}),
            )
        };
        let mut script = vec![
            declare_requirements("d1", &[("artifact", "library", "src/lib.rs", "src/lib.rs")]),
            complete("g1"),
        ];
        let change =
            declare_requirements("d2", &[("artifact", "report", "report.txt", "report.txt")]);
        if same_batch {
            script[1].message.content.extend(change.message.content);
        } else {
            script.push(change);
        }
        if !interrupt {
            script.push(text("initial delivery"));
        }
        script.extend([
            tool_call(
                "w1",
                "write",
                serde_json::json!({"path":"report.txt","content":"ready"}),
            ),
            complete("g2"),
            text("both delivered"),
        ]);
        let h = harness(script).await;
        let mut s = spec(&h);
        s.runtime.goal = "Ensure src/lib.rs and report.txt exist.".to_string();
        let session = h.engine.create_task(&s).await.unwrap();
        if interrupt {
            s.runtime.limits.max_model_steps = Some(3);
        }
        let mut report = h
            .engine
            .run(&session, &s, &mut |_| {}, CancellationToken::new())
            .await
            .unwrap();
        if interrupt {
            assert_eq!(report.stop_reason, StopReason::TurnLimitReached);
            assert!(!h.dir.path().join("report.txt").exists());
            s.runtime.limits.max_model_steps = Some(8);
            report = h
                .engine
                .resume(&session, &s, &mut |_| {}, CancellationToken::new())
                .await
                .unwrap();
        }
        assert_eq!(report.outcome, TaskOutcome::Completed, "{report:?}");
        let verification = report.verification.unwrap();
        assert_eq!(verification.records.len(), 2, "{verification:?}");
        assert_eq!(
            std::fs::read_to_string(h.dir.path().join("report.txt")).unwrap(),
            "ready"
        );
    }
}

/// A `/goal` turn (not a Chat `commit_task`) is bound to the same scope
/// contract: the model declares the three deliverables from the objective, and
/// a completion that claims all three while only one exists is refused.
#[tokio::test]
async fn a_goal_turn_cannot_complete_part_of_an_enumerated_scope() {
    let h = harness(vec![
        declare_stages("d1"),
        tool_call(
            "w1",
            "write",
            serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "all stages done",
                "verification": {"status": "not_applicable", "detail": "fixture"},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created"}
                ]
            }),
        ),
        tool_call(
            "g2",
            "update_goal",
            serde_json::json!({"status": "blocked", "summary": "stages 2-3 are missing"}),
        ),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt。".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut intercepted = Vec::new();
    let mut refused = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| match event {
                leveler_engine::EngineEvent::GoalIntercepted { kind, detail } => {
                    intercepted.push((kind, detail));
                }
                leveler_engine::EngineEvent::ToolCallFinished {
                    name,
                    is_error: true,
                    preview,
                    ..
                } if name == "update_goal" => refused.push(preview),
                _ => {}
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        TaskOutcome::Blocked,
        "the goal must not complete on a third of its named scope"
    );
    assert!(
        intercepted.iter().any(|(kind, detail)| {
            kind == "requirements_refused" && detail.contains("stage-2.txt")
        }),
        "{intercepted:?}"
    );
    assert!(
        refused
            .iter()
            .any(|preview| preview.starts_with("[goal_refused:requirements_refused]")),
        "the refusal preview must name its gate: {refused:?}"
    );
}

/// The same scope, fully declared and delivered: the gate accepts it, so the
/// protection is not a blanket refusal of multi-deliverable goals.
#[tokio::test]
async fn a_goal_turn_completes_when_every_named_deliverable_exists() {
    let h = harness(vec![
        declare_stages("d1"),
        tool_call(
            "w1",
            "write",
            serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
        ),
        tool_call(
            "w2",
            "write",
            serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
        ),
        tool_call(
            "w3",
            "write",
            serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "all three stages are delivered",
                "verification": {"status": "not_applicable", "detail": "fixture"},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created"},
                    {"id": "R2", "status": "done", "evidence": "created"},
                    {"id": "R3", "status": "done", "evidence": "created"}
                ]
            }),
        ),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt。".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let report = h
        .engine
        .run(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed, "{report:?}");
    assert!(h.dir.path().join("stage-3.txt").exists());
}

/// DF-24: the whole recovery chain in one run. The model delivers stage 1,
/// tries to close the goal on that third of the user's scope, is refused with
/// the exact missing deliverables, then — with no new user input — creates the
/// rest, runs the acceptance script, and completes once.
#[tokio::test]
async fn a_refused_premature_completion_recovers_within_the_same_run() {
    let h = harness_with(
        vec![
            declare_requirements(
                "d1",
                &[
                    (
                        "artifact",
                        "stage-1.txt exists",
                        "stage-1.txt",
                        "stage-1.txt",
                    ),
                    (
                        "artifact",
                        "stage-2.txt exists",
                        "stage-2.txt",
                        "stage-2.txt",
                    ),
                    (
                        "artifact",
                        "stage-3.txt exists",
                        "stage-3.txt",
                        "stage-3.txt",
                    ),
                    (
                        "command",
                        "run the acceptance script",
                        VERIFY_COMMAND,
                        VERIFY_QUOTE,
                    ),
                ],
            ),
            tool_call(
                "w1",
                "write",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            // Premature completion: claims the whole goal, accounts for one
            // deliverable, and never ran the acceptance script.
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage 1 is done",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"}
                    ]
                }),
            ),
            // The refusal was accepted as feedback: finish what is missing.
            tool_call(
                "w2",
                "write",
                serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
            ),
            tool_call(
                "w3",
                "write",
                serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
            ),
            tool_call("v1", "run_command", verification_tool_call()),
            tool_call(
                "g2",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all three stages delivered and verified",
                    "verification": {"status": "passed", "detail": VERIFY_COMMAND},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"},
                        {"id": "R2", "status": "done", "evidence": "created"},
                        {"id": "R3", "status": "done", "evidence": "created"},
                        {"id": "R4", "status": "done", "evidence": "call_id:v1"}
                    ]
                }),
            ),
        ],
        PermissionProfile::Assisted,
        |dir| {
            write_verify_fixture(dir, VERIFY_UNIX_EXISTS, VERIFY_WINDOWS_EXISTS);
        },
    )
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段的文件交付：\n\
         1. 创建 stage-1.txt，写入 stage 1。\n\
         2. 创建 stage-2.txt，写入 stage 2。\n\
         3. 创建 stage-3.txt，写入 stage 3。\n\
         三个阶段全部完成后，执行 sh ./verify.sh。\n\
         只有三个文件全部满足要求，并且验收脚本真实运行成功，才能结束任务。\n\
         不需要每完成一个阶段就询问用户，也不需要等待用户再次输入「继续」。"
        .to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut intercepted = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event {
                    intercepted.push((kind, detail));
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        TaskOutcome::Completed,
        "the model must recover from the refusal and finish: {report:?}"
    );
    assert_eq!(report.stop_reason, StopReason::Completed);
    let refusals: Vec<&String> = intercepted
        .iter()
        .filter(|(kind, _)| kind == "requirements_refused")
        .map(|(_, detail)| detail)
        .collect();
    assert_eq!(
        refusals.len(),
        1,
        "exactly one premature completion is refused: {intercepted:?}"
    );
    assert!(refusals[0].contains("stage-2.txt"), "{refusals:?}");
    assert!(refusals[0].contains("stage-3.txt"), "{refusals:?}");
    // The refusal is not only recorded: the model's NEXT request carries it as
    // an errored tool result, which is what makes recovery possible without a
    // new user message.
    let requests = h.requests.lock().unwrap().clone();
    let refusal_reached_the_model = requests.iter().skip(2).any(|request| {
        request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| {
                matches!(part, ContentPart::ToolResult { result }
                if result.is_error
                    && result.content.contains("update_goal(complete) was refused")
                    && result.content.contains("stage-2.txt"))
            })
    });
    assert!(
        refusal_reached_the_model,
        "the missing deliverables must reach the model as feedback"
    );
    for stage in ["stage-1.txt", "stage-2.txt", "stage-3.txt"] {
        assert!(
            h.dir.path().join(stage).exists(),
            "{stage} must exist after recovery"
        );
    }
}

/// DF-24 negative: a model that answers every refusal with the SAME
/// incomplete completion makes no durable progress. The existing no-progress
/// bound must stop the turn — not the scripted runtime running dry and not an
/// unbounded `UntilTerminal` loop.
#[tokio::test]
async fn repeated_refused_completions_are_bounded() {
    let premature = |id: &str| {
        tool_call(
            id,
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "stage 1 is done",
                "verification": {"status": "not_applicable", "detail": "fixture"},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created"}
                ]
            }),
        )
    };
    let h = harness(vec![
        declare_stages("d1"),
        premature("g1"),
        premature("g2"),
        premature("g3"),
        text("should not be reached"),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt。".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = 0;
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, .. } = event
                    && kind == "requirements_refused"
                {
                    refusals += 1;
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.stop_reason,
        StopReason::Incomplete,
        "a repeating refusal must hard-stop on the no-progress bound: {report:?}"
    );
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("no-progress")),
        "expected the no-progress stop detail, got {:?}",
        report.stop_detail
    );
    assert_eq!(
        refusals, 2,
        "two consecutive refused completions are the mechanical bound"
    );
    assert_eq!(
        h.requests.lock().unwrap().len(),
        3,
        "the declaration, then exactly two refused completions, are all that is requested"
    );
}

/// GR-07: a requirements refusal is feedback the model can answer. When the
/// NEXT completion is judged differently, the model is correcting itself, not
/// "only repeating refused calls" — the turn must not hard-stop after two such
/// rounds while a satisfiable accounting is still one call away.
///
/// The real DevOrder run died here: the first refusal was answered with a more
/// precise accounting, the second verdict changed too, and the no-progress
/// bound ended the turn anyway.
#[tokio::test]
async fn a_changing_requirements_verdict_keeps_the_goal_recoverable() {
    let accounting = |ids: &[&str], summary: &str| {
        let entries: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id,
                    "status": "done",
                    "evidence": format!("{id} created and verified")
                })
            })
            .collect();
        serde_json::json!({
            "status": "complete",
            "summary": summary,
            "verification": {"status": "not_applicable", "detail": "fixture"},
            "requirements": entries
        })
    };
    let h = harness(vec![
        declare_stages("d1"),
        // First attempt: no deliverable exists yet. The runtime accounts the
        // mechanical requirements itself and refuses on the missing fact.
        tool_call("g1", "update_goal", accounting(&["R1"], "part 1")),
        tool_call(
            "w1",
            "write",
            serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
        ),
        // Second attempt: one fact changed; the verdict is different.
        tool_call("g2", "update_goal", accounting(&["R1", "R2"], "parts 1-2")),
        tool_call(
            "w2",
            "write",
            serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
        ),
        // Third attempt: another real fact changed; still one missing.
        tool_call(
            "g3",
            "update_goal",
            accounting(&["R1", "R2", "R3"], "all three stages"),
        ),
        tool_call(
            "w3",
            "write",
            serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
        ),
        // Fourth attempt: every mechanical fact holds. This must be reachable.
        tool_call(
            "g4",
            "update_goal",
            accounting(&["R1", "R2", "R3"], "all three stages"),
        ),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt。".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && kind == "requirements_refused"
                {
                    refusals.push(detail);
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        refusals.len(),
        3,
        "each incomplete workspace state is refused: {refusals:?}"
    );
    assert_ne!(
        refusals[0], refusals[1],
        "the verdict changed because a real fact changed"
    );
    assert_ne!(
        refusals[1], refusals[2],
        "the verdict changed again because another real fact changed"
    );
    assert_eq!(
        report.outcome,
        TaskOutcome::Completed,
        "a corrected workspace must be reachable: {report:?}"
    );
    assert_eq!(report.stop_reason, StopReason::Completed);
    let requests = h.requests.lock().unwrap().len();
    assert!(
        requests >= 8,
        "the final completion was not cut off: {requests} requests"
    );
}

/// A gate that keeps returning DIFFERENT verdicts is still bounded: the
/// changed verdict is feedback, not unlimited recovery. The third changed
/// verdict exhausts the recovery budget and the window stops honestly.
#[tokio::test]
async fn changing_verdicts_stop_at_the_recovery_bound() {
    let h = harness(vec![
        declare_requirements(
            "d1",
            &[
                (
                    "named",
                    "first deliverable",
                    "first.txt",
                    "first deliverable",
                ),
                (
                    "named",
                    "second deliverable",
                    "second.txt",
                    "second deliverable",
                ),
                (
                    "named",
                    "third deliverable",
                    "third.txt",
                    "third deliverable",
                ),
            ],
        ),
        // Three different model-judgement verdicts, with no executed tool
        // between them: the recovery counter accumulates.
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete", "summary": "first only",
                "requirements": [
                    {"id": "R1", "status": "not_done", "evidence": "not yet"},
                    {"id": "R2", "status": "done", "evidence": "delivered"},
                    {"id": "R3", "status": "done", "evidence": "delivered"}
                ]
            }),
        ),
        tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "complete", "summary": "first and second",
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "delivered"},
                    {"id": "R2", "status": "not_done", "evidence": "not yet"},
                    {"id": "R3", "status": "done", "evidence": "delivered"}
                ]
            }),
        ),
        tool_call(
            "g3",
            "update_goal",
            serde_json::json!({
                "status": "complete", "summary": "first and second",
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "delivered"},
                    {"id": "R2", "status": "done", "evidence": "delivered"},
                    {"id": "R3", "status": "not_done", "evidence": "not yet"}
                ]
            }),
        ),
        text("should not be reached"),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.goal =
        "完成三项交付：first deliverable、second deliverable、third deliverable。".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = 0;
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, .. } = event
                    && kind == "requirements_refused"
                {
                    refusals += 1;
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(refusals, 3, "the recovery budget is three changed verdicts");
    assert_eq!(report.stop_reason, StopReason::Incomplete, "{report:?}");
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("refused 3 times")),
        "the stop names the recovery bound, got {:?}",
        report.stop_detail
    );
    let requests = h.requests.lock().unwrap().len();
    assert_eq!(
        requests, 4,
        "the declaration and exactly three refused completions are requested"
    );
}

/// Unrelated work between refusals is real progress for the no-progress
/// streak, but it must not refill the requirements-recovery grant: a repeated
/// identical verdict still runs into the bounded stop.
#[tokio::test]
async fn unrelated_work_does_not_refill_the_recovery_grant() {
    let incomplete = |id: &str| {
        tool_call(
            id,
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "part 1 only",
                "verification": {"status": "not_applicable", "detail": "fixture"},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "stage-1.txt created"}
                ]
            }),
        )
    };
    let h = harness(vec![
        declare_stages("d1"),
        incomplete("g1"),
        tool_call("c1", "command", serde_json::json!({"command": "ls ."})),
        incomplete("g2"),
        incomplete("g3"),
        text("should not be reached"),
    ])
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt。".to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = 0;
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, .. } = event
                    && kind == "requirements_refused"
                {
                    refusals += 1;
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        refusals, 3,
        "the same verdict is refused again after real work"
    );
    assert_eq!(report.stop_reason, StopReason::Incomplete, "{report:?}");
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("no-progress")),
        "the repeated identical verdict ends on the no-progress bound, got {:?}",
        report.stop_detail
    );
    assert_eq!(
        h.requests.lock().unwrap().len(),
        5,
        "declaration, refusal, unrelated work, and two repeated refusals"
    );
}

/// Production regression (session 127d4780): the model wrote its final answer,
/// the runtime asked it to resolve the Goal, and its first `update_goal`
/// claimed a command requirement before that command had run. The refusal is
/// correctable feedback — the model must get one round to run the declared
/// command. The quiet answer already ticked the no-progress streak once; the
/// refusal must not be the second tick that ends the turn before the model can
/// act.
#[tokio::test]
async fn a_first_requirements_refusal_after_a_quiet_answer_keeps_the_goal_recoverable() {
    let h = harness_with(
        vec![
            declare_requirements(
                "d1",
                &[(
                    "command",
                    "run the acceptance script",
                    VERIFY_COMMAND,
                    VERIFY_QUOTE,
                )],
            ),
            text("实现完成，先给结论。"),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "done",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "will run the command next"}
                    ]
                }),
            ),
            tool_call("v1", "run_command", verification_tool_call()),
            tool_call(
                "g2",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "done after running the declared command",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "the declared command ran"}
                    ]
                }),
            ),
            text("完成。"),
        ],
        PermissionProfile::Assisted,
        |dir| {
            // The proof under test is about the command's execution identity,
            // not about the fixture's acceptance content: a trivial passing
            // script keeps `sh ./verify.sh` green.
            write_verify_fixture(dir, "exit 0\n", "@echo off\r\nexit /b 0\r\n");
        },
    )
    .await;
    let mut s = spec(&h);
    s.runtime.goal = format!(
        "修复并验证：{VERIFY_QUOTE} 必须通过。\n\
         先给出结论，然后运行命令补齐验收证据。"
    );
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = 0;
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, .. } = event
                    && kind == "requirements_refused"
                {
                    refusals += 1;
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        refusals, 1,
        "exactly the first, correctable requirements refusal is recorded: {report:?}"
    );
    assert_eq!(
        report.outcome,
        TaskOutcome::Completed,
        "the recovery round must let the model run the declared command and complete: {report:?}"
    );
    assert_eq!(report.stop_reason, StopReason::Completed);
    assert!(
        h.requests.lock().unwrap().len() >= 5,
        "the refusal must reach the model and buy the command round"
    );
}

/// DF-24 negative: a completion that claims a deliverable exists when it does
/// not is refused, and so is one whose named acceptance command never ran. The
/// model is only allowed to close after the files exist AND the script passed.
#[tokio::test]
async fn a_false_delivery_claim_is_refused_until_the_work_and_check_exist() {
    let h = harness_with(
        vec![
            declare_requirements(
                "d1",
                &[
                    (
                        "artifact",
                        "stage-1.txt exists",
                        "stage-1.txt",
                        "stage-1.txt",
                    ),
                    (
                        "artifact",
                        "stage-2.txt exists",
                        "stage-2.txt",
                        "stage-2.txt",
                    ),
                    (
                        "artifact",
                        "stage-3.txt exists",
                        "stage-3.txt",
                        "stage-3.txt",
                    ),
                    (
                        "command",
                        "run the acceptance script",
                        VERIFY_COMMAND,
                        VERIFY_QUOTE,
                    ),
                ],
            ),
            tool_call(
                "w1",
                "write",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all stages are done",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"},
                        {"id": "R2", "status": "done", "evidence": "created"},
                        {"id": "R3", "status": "done", "evidence": "created"},
                        {"id": "R4", "status": "done", "evidence": "exit 0"}
                    ]
                }),
            ),
            tool_call(
                "w2",
                "write",
                serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
            ),
            tool_call(
                "w3",
                "write",
                serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
            ),
            // The files exist now, but the user's script has not run: still refused.
            tool_call(
                "g2",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all stages are done",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"},
                        {"id": "R2", "status": "done", "evidence": "created"},
                        {"id": "R3", "status": "done", "evidence": "created"},
                        {"id": "R4", "status": "done", "evidence": "exit 0"}
                    ]
                }),
            ),
            tool_call("v1", "run_command", verification_tool_call()),
            tool_call(
                "g3",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all three stages delivered and verified",
                    "verification": {"status": "passed", "detail": VERIFY_COMMAND},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"},
                        {"id": "R2", "status": "done", "evidence": "created"},
                        {"id": "R3", "status": "done", "evidence": "created"},
                        {"id": "R4", "status": "done", "evidence": "call_id:v1"}
                    ]
                }),
            ),
        ],
        PermissionProfile::Assisted,
        |dir| {
            write_verify_fixture(dir, VERIFY_UNIX_EXISTS, VERIFY_WINDOWS_EXISTS);
        },
    )
    .await;
    let mut s = spec(&h);
    s.runtime.goal = "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt，\
                      最后运行 sh ./verify.sh，全部做完再结束。"
        .to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && kind == "requirements_refused"
                {
                    refusals.push(detail);
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed, "{report:?}");
    assert_eq!(
        refusals.len(),
        2,
        "both incomplete completions are refused: {refusals:?}"
    );
    assert!(
        refusals[0].contains("stage-2.txt") && refusals[0].contains("does not exist"),
        "a claimed artifact that does not exist must be named: {refusals:?}"
    );
    assert!(
        refusals[1].contains(VERIFY_COMMAND),
        "the acceptance script must have run: {refusals:?}"
    );
}

/// DF-24 negative: a real acceptance script that fails is hard evidence, so the
/// goal cannot close; after the model fixes the artifact and re-runs the script
/// past the last change, it completes.
#[tokio::test]
async fn a_failed_acceptance_script_blocks_completion_until_it_really_passes() {
    let h = harness_with(
        vec![
            tool_call(
                "w1",
                "write",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            tool_call(
                "w2",
                "write",
                serde_json::json!({"path": "stage-2.txt", "content": "wrong\n"}),
            ),
            tool_call(
                "w3",
                "write",
                serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
            ),
            tool_call("v1", "run_command", verification_tool_call()),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all stages are done",
                    "verification": {"status": "passed", "detail": VERIFY_COMMAND}
                }),
            ),
            tool_call(
                "w4",
                "write",
                serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
            ),
            tool_call("v2", "run_command", verification_tool_call()),
            tool_call(
                "g2",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all three stages delivered and verified",
                    "verification": {"status": "passed", "detail": VERIFY_COMMAND}
                }),
            ),
        ],
        PermissionProfile::Assisted,
        |dir| {
            write_verify_fixture(dir, VERIFY_UNIX_CONTENT, VERIFY_WINDOWS_CONTENT);
        },
    )
    .await;
    let mut s = spec(&h);
    s.runtime.goal = format!(
        "完成三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt，\
         最后运行 {VERIFY_COMMAND}，全部做完再结束。"
    );
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && kind == "verification_refused"
                {
                    refusals.push(detail);
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed, "{report:?}");
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        refusals[0].contains(VERIFY_COMMAND) && refusals[0].contains("failed"),
        "a failed acceptance script is named as the obstruction: {refusals:?}"
    );
    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("stage-2.txt")).unwrap(),
        "stage 2\n",
        "the completion must rest on the corrected artifact"
    );
}

/// DF-24B: the recoverable checkpoint is a real turn boundary. The first
/// process ends right after the premature completion was refused; a fresh
/// engine resumes the same session and goal, and the model gets the refusal
/// plus the durable objective — no new goal, no narrowed acceptance.
#[tokio::test]
async fn a_refused_completion_survives_a_process_restart_and_completes_on_resume() {
    let responses_a = vec![
        declare_requirements(
            "d1",
            &[
                (
                    "artifact",
                    "stage-1.txt exists",
                    "stage-1.txt",
                    "stage-1.txt",
                ),
                (
                    "artifact",
                    "stage-2.txt exists",
                    "stage-2.txt",
                    "stage-2.txt",
                ),
                (
                    "artifact",
                    "stage-3.txt exists",
                    "stage-3.txt",
                    "stage-3.txt",
                ),
                (
                    "command",
                    "run the acceptance script",
                    VERIFY_COMMAND,
                    VERIFY_QUOTE,
                ),
            ],
        ),
        tool_call(
            "w1",
            "write",
            serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
        ),
        tool_call(
            "g1",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "stage 1 is done",
                "verification": {"status": "not_applicable", "detail": "fixture"},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created"}
                ]
            }),
        ),
    ];
    let h = harness_with(responses_a, PermissionProfile::Assisted, |dir| {
        write_verify_fixture(dir, VERIFY_UNIX_EXISTS, VERIFY_WINDOWS_EXISTS);
    })
    .await;
    let mut s = spec(&h);
    let objective = "完成三个阶段的文件交付：\n\
         1. 创建 stage-1.txt，写入 stage 1。\n\
         2. 创建 stage-2.txt，写入 stage 2。\n\
         3. 创建 stage-3.txt，写入 stage 3。\n\
         三个阶段全部完成后，执行 sh ./verify.sh。\n\
         只有三个文件全部满足要求，并且验收脚本真实运行成功，才能结束任务。";
    s.runtime.goal = objective.to_string();
    let session = h.engine.create_task(&s).await.unwrap();

    // Kill the process the moment the premature completion is refused: the
    // refusal is a durable tool result, the goal is still owed.
    let cancel = CancellationToken::new();
    let cancel_on_refusal = cancel.clone();
    let mut refusals = Vec::new();
    let killed = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && kind == "requirements_refused"
                {
                    refusals.push(detail);
                    cancel_on_refusal.cancel();
                }
            },
            cancel,
        )
        .await;
    assert!(
        matches!(killed, Err(leveler_engine::EngineError::Cancelled)),
        "the scripted process exit must be a cancellation: {killed:?}"
    );
    assert_eq!(refusals.len(), 1, "{refusals:?}");

    let before = GoalStore::unfinished(&h.db).await.unwrap();
    assert_eq!(before.len(), 1, "the refused goal is still owed");
    let goal = before[0].clone();
    assert_eq!(goal.objective, objective, "the objective is durable");
    let task_id = goal.task_id.clone();

    // A fresh engine on the same database and workspace: the process restarts.
    let workspace = Workspace::new(h.dir.path()).unwrap();
    let runtime2 = Arc::new(MockRuntime::new(vec![
        tool_call(
            "w2",
            "write",
            serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
        ),
        tool_call(
            "w3",
            "write",
            serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
        ),
        tool_call("v1", "run_command", verification_tool_call()),
        tool_call(
            "g2",
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "all three stages delivered and verified",
                "verification": {"status": "passed", "detail": VERIFY_COMMAND},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created"},
                    {"id": "R2", "status": "done", "evidence": "created"},
                    {"id": "R3", "status": "done", "evidence": "created"},
                    {"id": "R4", "status": "done", "evidence": "call_id:v1"}
                ]
            }),
        ),
    ]));
    let engine2 = CodingRuntime {
        engine: TaskEngine {
            stores: leveler_storage::EngineStores::from_database(&h.db),
            runtime_id: leveler_core::RuntimeId::new("rt-test"),
            boot: leveler_engine::EngineBoot {
                id: leveler_core::BootId::generate(),
                liveness: std::sync::Arc::new(leveler_test_support::TestBoots::new()),
            },
        },
        factory: ExecutorFactory {
            session_brief: None,
            session_reminder: None,
            context_usage_anchor: None,
            soft_fold_retry_at: None,
            browser_scope_cleanup: None,
            tool_discovery: None,
            resource_grants: std::sync::Arc::new(
                leveler_storage::MemoryResourceGrantStore::default(),
            ),
            runtime: runtime2.clone(),
            registry: Arc::new(default_registry()),
            tool_context: ToolContext::with_environment(
                workspace,
                PermissionProfile::Assisted,
                Arc::new(leveler_core::EnvSnapshot::new(
                    std::env::vars_os(),
                    std::env::current_dir().unwrap_or_default(),
                    std::env::temp_dir(),
                )),
            )
            .trust_all_definitions_for_tests(),
            model: ModelRef::new("mock", "m"),
            model_switch: None,
            commit_co_author: true,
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

    let report = engine2
        .resume(&session, &s, &mut |_| {}, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.outcome, TaskOutcome::Completed, "{report:?}");

    for stage in ["stage-1.txt", "stage-2.txt", "stage-3.txt"] {
        assert!(h.dir.path().join(stage).exists(), "{stage} after resume");
    }
    let goals = GoalStore::for_task(&h.db, &task_id).await.unwrap();
    assert_eq!(goals.len(), 1, "resume must not open a second goal");
    assert_eq!(goals[0].id, goal.id, "the resumed goal keeps its identity");
    assert_eq!(goals[0].objective, objective);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert_eq!(goals[0].windows_run, 2);

    // The resumed model request carries the durable objective AND the refusal
    // it must recover from — resume did not rebuild a narrower task.
    let requests = runtime2.requests.lock().unwrap().clone();
    let carries_refusal = requests[0]
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .any(|part| {
            matches!(part, ContentPart::ToolResult { result }
            if result.is_error && result.content.contains("update_goal(complete) was refused"))
        });
    assert!(
        carries_refusal,
        "the resumed transcript must still carry the refused completion"
    );
    let carries_objective = requests[0]
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .any(|part| {
            matches!(part, ContentPart::Text { text }
            if text.contains("只有三个文件全部满足要求"))
        });
    assert!(
        carries_objective,
        "the resumed model must still see the user's original objective"
    );
}

/// DF-24A: a real context fold in the middle of the recovery chain does not
/// touch the authority. After compaction the model tries to close again and is
/// refused again — the durable goal row, not the folded transcript, defines
/// the scope — and only full delivery plus a fresh script run completes it.
#[tokio::test]
async fn a_compacted_context_still_owes_the_users_full_scope() {
    let h = harness_with_overrides(
        vec![
            declare_requirements(
                "d1",
                &[
                    (
                        "artifact",
                        "stage-1.txt exists",
                        "stage-1.txt",
                        "stage-1.txt",
                    ),
                    (
                        "artifact",
                        "stage-2.txt exists",
                        "stage-2.txt",
                        "stage-2.txt",
                    ),
                    (
                        "artifact",
                        "stage-3.txt exists",
                        "stage-3.txt",
                        "stage-3.txt",
                    ),
                    (
                        "command",
                        "run the acceptance script",
                        VERIFY_COMMAND,
                        VERIFY_QUOTE,
                    ),
                ],
            ),
            tool_call(
                "w1",
                "write",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            tool_call(
                "g1",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage 1 is done",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"}
                    ]
                }),
            ),
            tool_call(
                "w2",
                "write",
                serde_json::json!({"path": "stage-2.txt", "content": "stage 2\n"}),
            ),
            // After the fold, the model again claims a narrowed scope.
            tool_call(
                "g2",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "both stages are done",
                    "verification": {"status": "not_applicable", "detail": "fixture"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"},
                        {"id": "R2", "status": "done", "evidence": "created"}
                    ]
                }),
            ),
            tool_call(
                "w3",
                "write",
                serde_json::json!({"path": "stage-3.txt", "content": "stage 3\n"}),
            ),
            tool_call("v1", "run_command", verification_tool_call()),
            tool_call(
                "g3",
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all three stages delivered and verified",
                    "verification": {"status": "passed", "detail": VERIFY_COMMAND},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created"},
                        {"id": "R2", "status": "done", "evidence": "created"},
                        {"id": "R3", "status": "done", "evidence": "created"},
                        {"id": "R4", "status": "done", "evidence": "call_id:v1"}
                    ]
                }),
            ),
        ],
        PermissionProfile::Assisted,
        |dir| {
            write_verify_fixture(dir, VERIFY_UNIX_EXISTS, VERIFY_WINDOWS_EXISTS);
        },
        Some(leveler_agent::coding::policy::ExecutionOverrides {
            // A one-percent soft threshold: the fold fires early, in the
            // middle of the recovery chain, so this is a real compaction and
            // not a threshold that never crosses.
            context_soft_percent: Some(1),
            ..Default::default()
        }),
    )
    .await;
    let mut s = spec(&h);
    let objective = "完成三个阶段的文件交付：\n\
         1. 创建 stage-1.txt，写入 stage 1。\n\
         2. 创建 stage-2.txt，写入 stage 2。\n\
         3. 创建 stage-3.txt，写入 stage 3。\n\
         三个阶段全部完成后，执行 sh ./verify.sh。";
    s.runtime.goal = objective.to_string();
    let session = h.engine.create_task(&s).await.unwrap();
    let mut refusals = Vec::new();
    let report = h
        .engine
        .run(
            &session,
            &s,
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && kind == "requirements_refused"
                {
                    refusals.push(detail);
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, TaskOutcome::Completed, "{report:?}");
    assert_eq!(
        refusals.len(),
        2,
        "the folded context did not shrink the durable scope: {refusals:?}"
    );
    assert!(
        refusals[1].contains("stage-3.txt"),
        "the second refusal still names the missing deliverable: {refusals:?}"
    );

    // The fold is real, and it happened before the second narrowed attempt.
    let requests = h.requests.lock().unwrap().clone();
    let fold_at = requests
        .iter()
        .position(|request| request.tool_choice == leveler_model::ToolChoice::None)
        .expect("the run must fold its context at least once");
    let second_claim_at = requests
        .iter()
        .position(|request| {
            request.messages.iter().flat_map(|m| &m.content).any(
                |part| matches!(part, ContentPart::ToolCall { call } if call.id.as_str() == "g2"),
            )
        })
        .expect("the second completion attempt must be requested");
    assert!(
        fold_at < second_claim_at,
        "compaction must precede the second attempt: fold={fold_at} claim={second_claim_at}"
    );

    let goals = GoalStore::unfinished(&h.db).await.unwrap();
    assert!(
        goals.is_empty(),
        "the goal is settled only after full delivery"
    );
}

#[tokio::test]
async fn recovery_goal_checkpoint_keeps_visible_cutoff_and_tool_results_on_resume() {
    for ceiling in [2, 3] {
        let mut cutoff = text("visible prefix");
        cutoff.finish_reason = FinishReason::Length;
        let mut responses = vec![read_call_named("inspect", "src/lib.rs")];
        responses.extend(vec![cutoff; ceiling - 1]);
        responses.push(tool_call(
            "g",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"done"}),
        ));
        let h = harness(responses).await;
        let mut s = spec(&h);
        s.runtime.limits.max_model_steps = Some(ceiling as u32);
        let session = h.engine.create_task(&s).await.unwrap();
        let first = h
            .engine
            .run(&session, &s, &mut |_| {}, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(first.stop_reason, StopReason::TurnLimitReached);
        s.runtime.limits.max_model_steps = Some(5);
        h.engine
            .resume(&session, &s, &mut |_| {}, CancellationToken::new())
            .await
            .unwrap();
        let requests = h.requests.lock().unwrap();
        let resumed = &requests[ceiling];
        assert!(
            resumed
                .messages
                .iter()
                .any(|m| m.text_content() == "visible prefix")
        );
        assert!(resumed.messages.iter().any(|m| m.role == Role::Tool));
    }
}
