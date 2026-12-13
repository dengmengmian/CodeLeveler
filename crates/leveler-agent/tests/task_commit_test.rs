//! Chat-delegated task execution.
//!
//! A Chat turn stays a Chat turn for the session, but an explicitly delegated
//! task can commit itself to the Goal lifecycle mid-turn. The commit is a
//! structured declaration from the model (`commit_task`), not a keyword guess:
//! once bound, the running window uses the same closeout, verification,
//! budget and resume machinery as `/goal`.
//!
//! These tests drive the real engine, real SQLite, real request rows and the
//! real tool surface. The only fake is the model provider.

use async_trait::async_trait;
use leveler_agent::coding::{CodingRuntime, ExecutorFactory, TaskSpec};
use leveler_agent::{AutoClarify, StepLimits};
use leveler_core::{RequestId, SessionId};
use leveler_engine::{EngineBoot, ExecutionKind, TaskEngine};
use leveler_execution::{
    AutoApprove, ClarificationReply, ClarificationRequest, Clarifier, ClarifyOutcome,
    PermissionProfile, Workspace,
};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall,
};
use leveler_storage::{Database, ModelRequestRepository, SessionRecord, SessionRepository};
use leveler_tools::ToolContext;
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use tokio_util::sync::CancellationToken;

const USER_REQUEST: &str = "接入全部运营后台能力到 MCP，读写都要，严格认证，完成后通过测试";

#[derive(Debug, Clone)]
enum Scripted {
    Tool(&'static str, serde_json::Value),
    Text(&'static str),
    /// Wait on the background task id the runtime just returned to the model.
    /// The harness learns the id from the real tool result, never predicts it.
    WaitLatestBackground,
}

impl Scripted {
    fn commit() -> Self {
        Self::Tool(
            "commit_task",
            serde_json::json!({
                "objective": USER_REQUEST,
                "acceptance": ["go test ./... 通过", "MCP 读写工具与页面能力一致"],
                // Existing suite: a re-commit of a task that already owes a
                // goal is an explicit continuation, not a silent adoption.
                "task_relation": "continue"
            }),
        )
    }

    fn run_tests() -> Self {
        Self::Tool("run_command", test_runner_call())
    }

    fn complete() -> Self {
        Self::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "MCP 接入完成",
                "verification": {
                    "status": "passed",
                    "detail": test_runner_label()
                }
            }),
        )
    }
}

fn test_runner_label() -> &'static str {
    if cfg!(windows) {
        // A builtin command keeps the fixture independent of batch-file
        // execution, which the Windows background host does not support (see
        // the qualification report). Foreground workspace scripts are covered
        // by the verifier fixtures below.
        "cmd /c exit 0"
    } else {
        "sh run-tests.sh"
    }
}

fn test_runner_call() -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!({
            "program": "cmd", "args": ["/c", "exit 0"],
            "reason": "run the test suite the user required"
        })
    } else {
        serde_json::json!({
            "program": "sh", "args": ["run-tests.sh"],
            "reason": "run the test suite the user required"
        })
    }
}

/// `echo` is a cmd builtin on Windows; `run_command` needs an executable.
fn echo_ready_call() -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!({
            "program": "cmd", "args": ["/C", "echo ready"],
            "reason": "confirm the workspace state"
        })
    } else {
        serde_json::json!({
            "program": "echo", "args": ["ready"],
            "reason": "confirm the workspace state"
        })
    }
}

fn echo_ready_label() -> &'static str {
    if cfg!(windows) {
        "cmd /C echo ready"
    } else {
        "echo ready"
    }
}

fn write_test_runner(dir: &std::path::Path) {
    if cfg!(windows) {
        std::fs::write(dir.join("run-tests.cmd"), "@echo off\r\nexit /b 0\r\n").unwrap();
    } else {
        let runner = dir.join("run-tests.sh");
        std::fs::write(&runner, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

struct Runtime {
    script: Mutex<VecDeque<Scripted>>,
    calls: AtomicU32,
    requests: Mutex<Vec<ModelRequest>>,
    /// Cancel the turn's token after returning the response for this 1-based
    /// call. Zero never cancels.
    cancel_after: AtomicU32,
    cancel: CancellationToken,
}

#[async_trait]
impl ModelRuntime for Runtime {
    async fn profile(&self, _: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(serde_json::from_value(serde_json::json!({
            "id":"m","provider":"mock","model_id":"m","protocol":"openai_chat",
            "capabilities":{"streaming":true,"tool_calling":true,"parallel_tool_calls":false,"structured_output":false,"reasoning":false,"vision":false},
            "limits":{"context_window":64000,"reliable_context":32000,"max_output_tokens":2048,"max_tool_schema_bytes":65536,"max_parallel_tool_calls":1},
            "pricing":{"input_usd_per_mtok":1.0,"output_usd_per_mtok":4.0}
        }))
        .unwrap())
    }

    async fn generate(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        unreachable!("tracked chat calls stream")
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        // Auxiliary calls (summaries) carry no tools; they are not the turn.
        if request.tools.is_empty() {
            return Ok(leveler_model::stream_from_response(ModelResponse {
                request_id: RequestId::generate(),
                message: Message::text(Role::Assistant, "summary"),
                finish_reason: FinishReason::Stop,
                usage: usage(),
            }));
        }
        self.requests.lock().unwrap().push(request.clone());
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let next = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Scripted::Text("script exhausted"));
        let (message, finish) = match next {
            Scripted::Tool(name, arguments) => (
                Message::from_parts(
                    Role::Assistant,
                    vec![ContentPart::ToolCall {
                        call: {
                            let (name, arguments) =
                                leveler_test_support::normalize_tool_call(name, arguments);
                            ToolCall {
                                id: leveler_core::ToolCallId::new(format!("call-{call}")),
                                name,
                                arguments,
                            }
                        },
                    }],
                    None,
                ),
                FinishReason::ToolCalls,
            ),
            Scripted::Text(text) => (Message::text(Role::Assistant, text), FinishReason::Stop),
            Scripted::WaitLatestBackground => {
                let task_id = request
                    .messages
                    .iter()
                    .rev()
                    .flat_map(|message| message.content.iter().rev())
                    .find_map(|part| match part {
                        ContentPart::ToolResult { result } => {
                            result.content.split("task_id: ").nth(1).map(|rest| {
                                rest.split_whitespace()
                                    .next()
                                    .unwrap_or_default()
                                    .to_string()
                            })
                        }
                        _ => None,
                    })
                    .expect("a background start result must name its task");
                (
                    Message::from_parts(
                        Role::Assistant,
                        vec![ContentPart::ToolCall {
                            call: ToolCall {
                                id: leveler_core::ToolCallId::new(format!("call-{call}")),
                                name: "wait_task".to_string(),
                                arguments: serde_json::json!({ "task_id": task_id }),
                            },
                        }],
                        None,
                    ),
                    FinishReason::ToolCalls,
                )
            }
        };
        if call == self.cancel_after.load(Ordering::SeqCst) {
            self.cancel.cancel();
        }
        Ok(leveler_model::stream_from_response(ModelResponse {
            request_id: RequestId::generate(),
            message,
            finish_reason: finish,
            usage: usage(),
        }))
    }
}

const CALL_TOKENS: u64 = 490_000;

fn usage() -> TokenUsage {
    TokenUsage {
        input_tokens: CALL_TOKENS,
        output_tokens: 10,
        ..Default::default()
    }
}

struct Fixture {
    runtime: Arc<Runtime>,
    coding: CodingRuntime,
    db: Database,
    session: SessionId,
    dir: tempfile::TempDir,
    _home: tempfile::TempDir,
    mode: PermissionProfile,
    cancel: CancellationToken,
    task_cancel: Arc<AtomicBool>,
}

/// Append the answer a real model must write after it resolves its goal: the
/// runtime takes one delivery round when the resolving round carried no text.
fn with_delivery(mut script: Vec<Scripted>) -> Vec<Scripted> {
    let resolves_without_text = matches!(script.last(), Some(Scripted::Tool("update_goal", _)));
    if resolves_without_text {
        script.push(Scripted::Text("已完成，这是给用户的最终说明。"));
    }
    script
}

/// A UI-backed clarifier for the turn-16 shape: a person answers the model's
/// question, and the answer is the only text that states the requirement.
struct ScriptedClarifier {
    answer: String,
    requests: Mutex<Vec<ClarificationRequest>>,
}

impl ScriptedClarifier {
    fn new(answer: impl Into<String>) -> Self {
        Self {
            answer: answer.into(),
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Clarifier for ScriptedClarifier {
    async fn clarify(&self, request: &ClarificationRequest) -> ClarifyOutcome {
        self.requests.lock().unwrap().push(request.clone());
        ClarifyOutcome::Answered(ClarificationReply::text(self.answer.clone()))
    }

    fn has_human(&self) -> bool {
        true
    }
}

async fn fixture(script: Vec<Scripted>, read_only: bool) -> Fixture {
    fixture_with_mode(script, read_only, PermissionProfile::Assisted).await
}

async fn fixture_with_mode(
    script: Vec<Scripted>,
    read_only: bool,
    mode: PermissionProfile,
) -> Fixture {
    fixture_with_clarifier(script, read_only, mode, Arc::new(AutoClarify)).await
}

async fn fixture_with_clarifier(
    script: Vec<Scripted>,
    read_only: bool,
    mode: PermissionProfile,
    clarifier: Arc<dyn Clarifier>,
) -> Fixture {
    let script = with_delivery(script);
    let dir = tempfile::tempdir().unwrap();
    write_test_runner(dir.path());
    let db = Database::connect_in_memory().await.unwrap();
    let record = SessionRecord::new(
        dir.path().to_string_lossy().as_ref(),
        "chat",
        "mock/m",
        leveler_core::now(),
    )
    .with_axes("chat", "single");
    SessionRepository::new(&db).create(&record).await.unwrap();
    let session = SessionId::new(record.id);
    let cancel = CancellationToken::new();
    let task_cancel = Arc::new(AtomicBool::new(false));
    let runtime = Arc::new(Runtime {
        script: Mutex::new(script.into()),
        calls: AtomicU32::new(0),
        requests: Mutex::new(Vec::new()),
        cancel_after: AtomicU32::new(0),
        cancel: cancel.clone(),
    });
    // Keep the sandbox scratch in a private home OUTSIDE the workspace: the
    // real home is not writable under the agent sandbox, and a test must not
    // write there. A home inside the workspace is refused by the product.
    let home = tempfile::tempdir().unwrap();
    let leveler_home = home.path().join("leveler-home");
    let scratch = home.path().join("tmp");
    std::fs::create_dir_all(&leveler_home).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)> =
        std::env::vars_os().collect();
    environment.retain(|(key, _)| key != "LEVELER_HOME");
    environment.push((
        std::ffi::OsString::from("LEVELER_HOME"),
        leveler_home.into_os_string(),
    ));
    let context = ToolContext::with_environment(
        Workspace::new(dir.path()).unwrap(),
        mode,
        Arc::new(leveler_core::EnvSnapshot::new(
            environment,
            dir.path().into(),
            scratch,
        )),
    )
    .trust_all_definitions_for_tests()
    .with_read_only(read_only);
    let mut registry = leveler_tools::default_registry();
    leveler_agent::register_harness_controls(&mut registry);
    let coding = CodingRuntime {
        engine: TaskEngine {
            stores: leveler_storage::EngineStores::from_database(&db),
            runtime_id: leveler_core::RuntimeId::new("task-commit"),
            boot: EngineBoot {
                id: leveler_core::BootId::generate(),
                liveness: Arc::new(leveler_test_support::TestBoots::new()),
            },
        },
        factory: ExecutorFactory {
            tool_discovery: None,
            resource_grants: Arc::new(leveler_storage::MemoryResourceGrantStore::default()),
            runtime: runtime.clone(),
            registry: Arc::new(registry),
            tool_context: context,
            model: ModelRef::new("mock", "m"),
            commit_co_author: true,
            overrides: None,

            background_tasks: Arc::new(leveler_execution::BackgroundTaskRegistry::new()),
            permission_rules: Default::default(),
            permission_rules_path: None,
            hook_runner: leveler_execution::HookRunner::empty(".".into()),
            steering: None,
            allow_delegation: false,
            allow_host_input: true,
            capabilities: None,
            independent_review: leveler_agent::coding::IndependentReviewPolicy::Off,
        },
        approver: Arc::new(AutoApprove),
        clarifier,
        task_cancel: task_cancel.clone(),
        turn_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    Fixture {
        runtime,
        coding,
        db,
        session,
        dir,
        _home: home,
        mode,
        cancel,
        task_cancel,
    }
}

fn spec(fx: &Fixture) -> TaskSpec {
    TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: USER_REQUEST.into(),
            kind: ExecutionKind::Direct,
            continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
            limits: StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: Some(fx.dir.path().into()),
            mode: fx.mode,
            sandbox: false,
        },
    }
}

async fn chat(fx: &Fixture) -> leveler_agent::coding::TaskReport {
    chat_with(fx, CancellationToken::new()).await
}

async fn chat_with(
    fx: &Fixture,
    cancellation: CancellationToken,
) -> leveler_agent::coding::TaskReport {
    fx.coding
        .chat(
            &fx.session,
            &spec(fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            cancellation,
        )
        .await
        .unwrap()
}

async fn goal_records(fx: &Fixture) -> Vec<leveler_storage::GoalRecord> {
    let stores = leveler_storage::EngineStores::from_database(&fx.db);
    let task = stores
        .tasks
        .task_for_session(&fx.session)
        .await
        .unwrap()
        .unwrap();
    stores.goals.for_task(&task).await.unwrap()
}

fn tool_names(request: &ModelRequest) -> Vec<&str> {
    request
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect()
}

#[tokio::test]
async fn a_chat_delegation_commits_the_task_and_continues_past_a_stage_summary() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("这一批完成了，剩下的下一轮继续。"),
            Scripted::run_tests(),
            Scripted::complete(),
        ],
        false,
    )
    .await;

    let report = chat(&fx).await;

    // commit + stage summary + the tests the stage ran + the resolution + its
    // delivery round: the stage summary still buys its round inside this turn.
    assert_eq!(
        fx.runtime.calls.load(Ordering::SeqCst),
        5,
        "the stage summary must buy another round inside the same turn"
    );
    {
        let requests = fx.runtime.requests.lock().unwrap();
        let first = tool_names(&requests[0]);
        assert!(
            first.contains(&"commit_task"),
            "a Chat turn must be able to declare a task: {first:?}"
        );
        assert!(
            !first.contains(&"update_goal"),
            "completion authority belongs to a task that exists: {first:?}"
        );
        let after = tool_names(&requests[1]);
        assert!(
            after.contains(&"update_goal"),
            "the committed turn must expose the goal contract: {after:?}"
        );
        assert!(
            !after.contains(&"commit_task"),
            "a committed turn must not re-declare the task: {after:?}"
        );
    }

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "{report:?}"
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "exactly one durable task");
    assert_eq!(goals[0].objective, USER_REQUEST);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);

    // The session stays a Chat session; only the turn acquired a task.
    let collaboration = SessionRepository::new(&fx.db)
        .get(&fx.session)
        .await
        .unwrap()
        .unwrap()
        .collaboration;
    assert_eq!(collaboration, "chat");

    // The whole window — including the pre-commit call — is billed to the task.
    let rows = ModelRequestRepository::new(&fx.db)
        .load_for_session(&fx.session)
        .await
        .unwrap();
    assert!(
        rows.iter()
            .all(|row| row.budget_scope.as_deref() == Some(goals[0].id.as_str())),
        "every model call in the committed window belongs to the task: {:?}",
        rows.iter()
            .map(|row| row.budget_scope.clone())
            .collect::<Vec<_>>()
    );
}

/// A repository names its own suite. DevOrder's is `bin/make regression`: the
/// runtime recorded it and it passed, but the old runner vocabulary could not
/// see the name and refused to close the goal (session `1c3bf9aa`).
///
/// The structured contract has no runner vocabulary: the model declares the
/// `tests` requirement together with the exact command whose run is its
/// evidence. Any repository name works, because the match is identity, not a
/// recognised word.
#[cfg(unix)]
#[tokio::test]
async fn a_suite_named_in_the_repositorys_own_words_resolves_the_goal() {
    use std::os::unix::fs::PermissionsExt;

    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    "acceptance": ["go test ./... 通过", "MCP 读写工具与页面能力一致"],
                    "task_relation": "continue",
                    "requirements": [{
                        "kind": "tests",
                        "text": "完整测试通过",
                        "target": "bin/make regression",
                        "source_quote": "完成后通过测试"
                    }]
                }),
            ),
            Scripted::Tool(
                "run_command",
                serde_json::json!({
                    "program": "bin/make",
                    "args": ["regression"],
                    "reason": "run the suite the user required"
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "本地全套已启动，13 组真实回归全过",
                    "verification": {"status": "passed", "detail": "bin/make regression"},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "bin/make regression"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    let bin = fx.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let suite = bin.join("make");
    std::fs::write(&suite, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&suite, std::fs::Permissions::from_mode(0o755)).unwrap();

    let report = chat(&fx).await;

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "{report:?}"
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "exactly one durable task");
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
}

/// A verification command judges the workspace. Writing scratch evidence to
/// an absolute path outside it changes no file the command looked at, so it
/// must not make a fresh pass look stale.
#[tokio::test]
async fn a_write_outside_the_workspace_does_not_stale_the_verification_run() {
    let outside = tempfile::tempdir().unwrap();
    let evidence = outside.path().join("captured-evidence.txt");
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::run_tests(),
            Scripted::Tool(
                "write_file",
                serde_json::json!({
                    "path": evidence.to_string_lossy(),
                    "content": "observed evidence\n",
                }),
            ),
            Scripted::complete(),
            Scripted::Text("完成，外部证据已保存。"),
        ],
        false,
    )
    .await;

    let report = chat(&fx).await;

    assert!(
        evidence.is_file(),
        "the scratch write must really have happened outside the workspace"
    );
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "a write outside the workspace must not invalidate the verification: {report:?}"
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
}

#[tokio::test]
async fn a_declared_objective_cannot_narrow_the_users_request() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": "只接入只读接口",
                    "acceptance": ["只读工具可调用", "sh run-tests.sh 通过"]
                }),
            ),
            Scripted::run_tests(),
            Scripted::complete(),
        ],
        false,
    )
    .await;

    let report = chat(&fx).await;

    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].objective, USER_REQUEST,
        "the durable objective is the user's request; the model's restatement cannot shrink it"
    );
}

/// A request whose deliverables the runtime can actually enumerate.
const STAGED_REQUEST: &str = "完成文章发布、评论回复、内容权限校验三个功能，完成后通过测试";

async fn chat_with_request(
    fx: &Fixture,
    request: &'static str,
    cancellation: CancellationToken,
) -> leveler_agent::coding::TaskReport {
    let mut spec = spec(fx);
    spec.runtime.goal = request.into();
    fx.coding
        .chat(
            &fx.session,
            &spec,
            vec![ContentPart::Text {
                text: request.into(),
            }],
            &mut |_| {},
            cancellation,
        )
        .await
        .unwrap()
}

/// A refused declaration is about the CONTRACT, not the request. The harness
/// must not treat the refusal as the end of the task, and must not promote the
/// Chat turn into a goal on the model's behalf either: one bounded continuation
/// states the refusal and the user's work is still outstanding.
#[tokio::test]
async fn a_refused_declaration_buys_a_continuation_and_does_not_create_a_goal() {
    let fx = fixture(
        vec![
            // The quote does not occur in the user's message: the declaration
            // is invalid, deterministically.
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": ["文章发布可访问"],
                    "requirements": [{
                        "kind": "named",
                        "text": "文章发布",
                        "source_quote": "这是一句用户没有说过的话"
                    }]
                }),
            ),
            Scripted::Text("我先完成了文章发布这一部分。"),
            Scripted::run_tests(),
            Scripted::Text("另外两项也做完了，测试通过。"),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;

    assert_eq!(
        fx.runtime.calls.load(Ordering::SeqCst),
        4,
        "the quiet round after a refusal buys exactly one continuation, and the          resumed work then closes"
    );
    {
        let requests = fx.runtime.requests.lock().unwrap();
        // The refusal itself is structured and actionable.
        let refusal = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("source_quote"))
            .expect("the model sees the refusal");
        assert!(
            refusal.contains("does not occur in a user message"),
            "{refusal}"
        );
        assert!(refusal.contains("Fix:"), "{refusal}");
        // The continuation names the refusal as the reason, not the plan.
        let nudge = requests[2]
            .messages
            .iter()
            .map(|message| message.text_content())
            .find(|text| text.contains("commit_task declaration was refused"))
            .expect("the continuation states the refused declaration");
        assert!(nudge.contains("not about the user's request"), "{nudge}");
        assert!(nudge.contains("still outstanding"), "{nudge}");
        assert!(
            !nudge.contains("update_goal"),
            "a refusal does not silently turn a Chat turn into a goal: {nudge}"
        );
    }
    assert!(
        goal_records(&fx).await.is_empty(),
        "no goal was registered: the harness never declares a task on the model's behalf"
    );
    // The turn answered. That is the turn's fact, not a delivery verdict: the
    // terminal carries the refused declaration so the answer cannot be read as
    // acceptance of the user's request.
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Answered);
    assert!(
        report.completion_warnings.iter().any(|warning| warning
            .contains("no execution task was registered")
            && warning.contains("not with a verified delivery")),
        "the report says what the refusal means: {report:?}"
    );
}

/// Before the declaration is committed there is no goal row and no requirement
/// set: the runtime does not derive one from the user's prose. The pre-commit
/// reader must say that honestly and name the structured declaration path,
/// instead of presenting an extracted candidate as authority.
#[tokio::test]
async fn the_scope_tool_is_readable_before_commit() {
    let fx = fixture(
        vec![
            Scripted::Tool("get_goal_scope", serde_json::json!({})),
            Scripted::Text("范围已读取，继续处理。"),
        ],
        false,
    )
    .await;

    let _report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let tools = tool_names(&requests[0]);
        assert!(
            tools.contains(&"get_goal_scope"),
            "the scope reader must be on the pre-commit surface: {tools:?}"
        );
        let result = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.call_id.as_str() == "call-1")
            .expect("the scope result reaches the model");
        assert!(!result.is_error, "{}", result.content);
        assert!(
            result
                .content
                .contains("No committed goal exists for this turn"),
            "{}",
            result.content
        );
        assert!(
            result
                .content
                .contains("does not extract requirements from prose")
                && result.content.contains("commit_task")
                && result.content.contains("source_quote"),
            "the reader names the declaration path instead of inventing scope: {}",
            result.content
        );
    }
    assert!(
        goal_records(&fx).await.is_empty(),
        "reading the scope before a declaration must not register anything"
    );
}

/// A task that still owes a running goal HAS a scope; it is only this turn
/// that has not adopted it yet. The reader must state that durable fact and
/// name the structured adoption path, not tell a model facing real requirements
/// that no goal exists and that it must commit the task again.
#[tokio::test]
async fn the_scope_reader_names_an_owed_goal_before_the_turn_adopts_it() {
    let mut script = pause_stage_one_script();
    script.extend([
        Scripted::Tool("get_goal_scope", serde_json::json!({})),
        Scripted::Text("这一项先记下，本回合不继续执行。"),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;
    let paused = goal_records(&fx).await;
    let goal_id = paused[0].id.clone();
    assert!(paused[0].user_paused_at.is_some(), "{paused:?}");

    let _ = say(&fx, "这一项先记下，暂时不继续。").await;

    let requests = fx.runtime.requests.lock().unwrap();
    let result = requests
        .last()
        .expect("the turn reached the model")
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result),
            _ => None,
        })
        .find(|result| {
            result.content.contains("running goal") || result.content.contains("committed goal")
        })
        .expect("the scope result reaches the model");
    assert!(!result.is_error, "{}", result.content);
    assert!(
        result.content.contains(goal_id.as_str()),
        "the reader names the goal the task still owes: {}",
        result.content
    );
    assert!(
        result.content.contains("declare_intent"),
        "the reader names the structured adoption path: {}",
        result.content
    );
    assert!(
        !result
            .content
            .contains("No committed goal exists for this turn"),
        "a paused owed goal is not 'no goal for this task': {}",
        result.content
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// Adoption is the act that gives this turn a scope to change. The writer must
/// be on the surface of the very next request — a model told to adopt but left
/// without the writer cannot record the user's own waiver.
#[tokio::test]
async fn adopting_an_owed_goal_adds_the_scope_writer_to_the_next_request() {
    let mut script = pause_stage_one_script();
    script.extend([
        Scripted::Tool(
            "declare_intent",
            serde_json::json!({
                "source_quote": "这一项先记下",
                "operations": [{"kind": "amend_current_task"}]
            }),
        ),
        Scripted::Text("已记下，本回合不继续执行。"),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;

    let _ = say(&fx, "这一项先记下，暂时不继续。").await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let after = requests.last().expect("the turn reached the model");
        let receipt = after
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.content.starts_with("Recorded 1 operation(s)"))
            .expect("the declaration receipt reaches the model");
        assert!(
            receipt.content.contains("declare_scope"),
            "the receipt names the writer that adoption just made available: {}",
            receipt.content
        );
        let tools = tool_names(after);
        assert!(
            tools.contains(&"declare_scope"),
            "the adopting turn must be able to write the scope it adopted: {tools:?}"
        );
        assert!(
            tools.contains(&"get_goal_scope"),
            "the adopting turn must be able to read the scope it adopted: {tools:?}"
        );
    }
    let paused = goal_records(&fx).await;
    assert!(
        paused[0].user_paused_at.is_some(),
        "amending a paused goal does not release the pause: {paused:?}"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// The commit gate extracts one requirement per deliverable, so a request that
/// enumerates more than the old fixed cap of 20 must still be declarable. The
/// audited session's request extracted 132 requirements while the tool schema
/// advertised `maxItems: 20`; the model could never satisfy both. The bounded
/// payload stays, and related deliverables share one check, so the same request
/// is committable without letting an inflated extraction set grow the schema.
#[tokio::test]
async fn a_request_with_more_than_twenty_deliverables_can_be_committed() {
    let deliverables: Vec<String> = (1..=22)
        .map(|index| format!("模块{index:02} 能力"))
        .collect();
    let request: &'static str = Box::leak(
        format!(
            "完成以下功能，完成后通过测试：\n{}",
            deliverables
                .iter()
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
        .into_boxed_str(),
    );
    // 22 deliverables + the test demand in 19 grouped checks.
    let mut acceptance: Vec<String> = Vec::new();
    for pair in deliverables.chunks(2).take(4) {
        acceptance.push(pair.join(" 与 "));
    }
    acceptance.extend(deliverables.iter().skip(8).cloned());
    acceptance.push("完成后通过测试".to_string());
    assert!(
        acceptance.len() <= 20,
        "the declaration stays inside the bounded payload"
    );
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": request,
                    "acceptance": acceptance
                }),
            ),
            Scripted::Text("任务已声明，继续执行。"),
            Scripted::Text("先到这里。"),
            Scripted::Text("剩下的下次继续。"),
        ],
        false,
    )
    .await;

    let _report = chat_with_request(&fx, request, CancellationToken::new()).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let schema_limit = requests[0]
            .tools
            .iter()
            .find(|tool| tool.name == "commit_task")
            .map(|tool| tool.input_schema["properties"]["acceptance"]["maxItems"].clone())
            .expect("a pre-commit surface offers commit_task");
        assert_eq!(
            schema_limit,
            serde_json::json!(20),
            "the acceptance payload keeps its fixed bound"
        );
        let commit_result = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.call_id.as_str() == "call-1")
            .expect("the commit result reaches the model");
        assert!(
            !commit_result.is_error && commit_result.content.contains("Execution task committed"),
            "grouped checks cover 23 requirements without exceeding 20: {}",
            commit_result.content
        );
    }
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "exactly one durable task");
    assert_eq!(goals[0].objective, request);
}

/// The other honest recovery: the model fixes the refused declaration and
/// re-declares the same scope. The first call quotes words the user never
/// said, so the runtime refuses it deterministically; the corrected call
/// declares every deliverable with a verbatim quote and is accepted.
#[tokio::test]
async fn a_model_recovers_from_a_refusal_and_registers_the_full_scope() {
    let acceptance = serde_json::json!([
        "文章发布可访问",
        "评论回复可提交且可见",
        "内容权限校验覆盖作者与管理员",
        format!("{} 通过", test_runner_label())
    ]);
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": acceptance.clone(),
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"},
                        {"kind": "named", "text": "评论回复", "source_quote": "评论回复"},
                        {"kind": "named", "text": "内容权限校验",
                         "source_quote": "用户没有这样说过"}
                    ]
                }),
            ),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": acceptance,
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"},
                        {"kind": "named", "text": "评论回复", "source_quote": "评论回复"},
                        {"kind": "named", "text": "内容权限校验",
                         "source_quote": "内容权限校验"},
                        {"kind": "tests", "text": "测试通过", "target": test_runner_label(), "source_quote": "完成后通过测试"}
                    ]
                }),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "三项社区业务完成",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "unverifiable", "evidence": "发布链路可访问"},
                        {"id": "R2", "status": "unverifiable", "evidence": "回复可见"},
                        {"id": "R3", "status": "unverifiable", "evidence": "作者/管理员/只读"},
                        {"id": "R4", "status": "done", "evidence": test_runner_label()}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let refusal = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.call_id.as_str() == "call-1")
            .expect("the first declaration's result reaches the model");
        assert!(
            refusal.is_error && refusal.content.contains("source_quote"),
            "the first declaration is refused for its quote: {}",
            refusal.content
        );
    }

    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "the corrected declaration registers one goal"
    );
    assert_eq!(goals[0].objective, STAGED_REQUEST);
    assert!(
        goals[0].state == leveler_storage::GoalState::Settled,
        "the corrected contract completes: {:?}",
        goals[0].state
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        requirements.len(),
        4,
        "the accepted call's four requirements are the recorded set: {requirements:?}"
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
}

/// The reported first-submission failure: the user wrote a requirement with
/// full-width punctuation, the model copied it with ASCII punctuation, and the
/// literal comparison refused a real statement. A span names the line; the
/// runtime cuts the user's own bytes, so the first declaration succeeds and the
/// recorded quote carries the punctuation the user actually wrote.
#[tokio::test]
async fn a_first_declaration_accepts_a_line_span_and_keeps_the_users_punctuation() {
    const REQUEST: &str = "请完成两个交付！\n一、把结果写进 report.txt。\n二、页面文案保持中文。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["report.txt 存在", "页面文案为中文"],
                    "requirements": [
                        {"kind": "artifact", "text": "report.txt 存在", "target": "report.txt",
                         "source_span": {"start_line": 2, "end_line": 2}},
                        {"kind": "named", "text": "页面文案为中文",
                         "source_span": {"start_line": 3, "end_line": 3}}
                    ]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "report.txt", "content": "done\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "两个交付完成",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "report.txt 存在"},
                        {"id": "R2", "status": "unverifiable", "evidence": "页面文案保持中文"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "the first declaration registers one goal");
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(requirements.len(), 2);
    assert_eq!(
        requirements[0].source_quote, "一、把结果写进 report.txt。",
        "the stored quote is the user's exact line"
    );
    assert_eq!(requirements[1].source_quote, "二、页面文案保持中文。");
}

/// A span outside the message is refused as invalid arguments and creates no
/// goal. The corrected call is the one that registers the scope; there is no
/// half-created goal, duplicate identity or requirement from the refused call.
#[tokio::test]
async fn a_rejected_span_registers_nothing_and_the_corrected_call_registers_once() {
    const REQUEST: &str = "请创建 stage-1.txt！\n完成后确认。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 存在"],
                    "requirements": [{
                        "kind": "artifact", "text": "stage-1.txt 存在", "target": "stage-1.txt",
                        "source_span": {"start_line": 3, "end_line": 3}
                    }]
                }),
            ),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 存在"],
                    "requirements": [{
                        "kind": "artifact", "text": "stage-1.txt 存在", "target": "stage-1.txt",
                        "source_span": {"start_line": 1, "end_line": 1}
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage-1.txt 已创建",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "stage-1.txt 存在"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let refusal = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.call_id.as_str() == "call-1")
            .expect("the first declaration's result reaches the model");
        assert!(
            refusal.is_error
                && refusal
                    .content
                    .contains("no user message in scope contains")
                && refusal.content.contains("newest message has 2 line(s)"),
            "the refusal names the span fact: {}",
            refusal.content
        );
    }

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "the refused call created no goal; the corrected call created exactly one"
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(requirements.len(), 1);
    assert_eq!(requirements[0].source_quote, "请创建 stage-1.txt！");
    assert_eq!(requirements[0].id, "R1", "one identity, minted once");
}

/// The span form also serves a supplementary requirement added after the
/// commit. `declare_scope` resolves the span against the newest user input
/// before serde parses the declaration, so the durable event carries the
/// user's exact bytes rather than the coordinate.
#[tokio::test]
async fn a_supplementary_requirement_can_name_a_span_of_the_same_message() {
    const REQUEST: &str = "创建 a.txt。\n再创建 b.txt！";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["a.txt 存在", "b.txt 存在"],
                    "requirements": [{
                        "kind": "artifact", "text": "a.txt 存在", "target": "a.txt",
                        "source_span": {"start_line": 1, "end_line": 1}
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "add", "kind": "artifact", "text": "b.txt 存在",
                        "target": "b.txt",
                        "source_span": {"start_line": 2, "end_line": 2}
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "a.txt", "content": "a\n"}),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "b.txt", "content": "b\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "两个文件都已创建",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created a.txt"},
                        {"id": "R2", "status": "done", "evidence": "created b.txt"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(requirements.len(), 2);
    assert_eq!(requirements[0].source_quote, "创建 a.txt。");
    assert_eq!(
        requirements[1].source_quote, "再创建 b.txt！",
        "the supplementary requirement keeps the user's punctuation"
    );
}

/// The runtime already holds the facts for a mechanical requirement set. The
/// model's completion no longer has to restate ids, evidence text or a
/// goal-wide citation: omission is a completion claim for what the runtime can
/// check, and the record is built from its own observations.
#[tokio::test]
async fn a_mechanical_goal_completes_without_restating_requirements() {
    const REQUEST: &str = "创建 a.txt，并运行测试。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["a.txt 存在", "测试通过"],
                    "requirements": [
                        {"kind": "artifact", "text": "a.txt 存在", "target": "a.txt",
                         "source_quote": "创建 a.txt"},
                        {"kind": "tests", "text": "测试通过", "target": test_runner_label(),
                         "source_quote": "运行测试"}
                    ]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "a.txt", "content": "a\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "文件已创建，测试通过"}),
            ),
        ],
        false,
    )
    .await;
    write_test_runner(fx.dir.path());

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let completion = report.verification.expect("completion report");
    assert_eq!(
        completion.status,
        leveler_lifecycle::VerificationStatus::Verified
    );
    assert_eq!(completion.records.len(), 2);
    assert!(
        completion
            .records
            .iter()
            .all(|record| { record.state == leveler_lifecycle::VerificationRecordState::Verified })
    );
}

/// A goal-wide citation is not a second gate over a recorded requirement set.
/// The requirement's own current run is the evidence; an older, unrelated
/// citation must not refuse the completion.
#[tokio::test]
async fn a_stale_goal_wide_citation_does_not_block_a_current_requirement_set() {
    const REQUEST: &str = "运行测试。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["测试通过"],
                    "requirements": [{
                        "kind": "tests", "text": "测试通过", "target": test_runner_label(),
                        "source_quote": "运行测试"
                    }]
                }),
            ),
            Scripted::Tool("run_command", echo_ready_call()),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "note.txt", "content": "changed\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "测试通过",
                    "verification": {"status": "passed", "detail": echo_ready_label()}
                }),
            ),
        ],
        false,
    )
    .await;
    write_test_runner(fx.dir.path());

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the current requirement run decides the completion: {report:?}"
    );
    let completion = report.verification.expect("completion report");
    assert_eq!(
        completion.status,
        leveler_lifecycle::VerificationStatus::Verified
    );
}

/// Model judgement is the one requirement the runtime cannot derive. Its
/// omission is refused for the missing model account; supplying the account
/// completes the goal.
#[tokio::test]
async fn a_model_judgement_completion_still_needs_its_account() {
    const REQUEST: &str = "写一份迁移说明。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["迁移说明已交付"],
                    "requirements": [{
                        "kind": "named", "text": "迁移说明", "source_quote": "写一份迁移说明"
                    }]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "说明已完成"}),
            ),
            Scripted::Text("迁移说明已交付。"),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "说明已完成",
                    "requirements": [{
                        "id": "R1", "status": "done", "evidence": "迁移说明已交付"
                    }]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    let refusals: Vec<_> = fx
        .runtime
        .requests
        .lock()
        .unwrap()
        .iter()
        .flat_map(|request| request.messages.iter())
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } if result.is_error => Some(result.content.clone()),
            _ => None,
        })
        .collect();
    assert!(
        refusals
            .iter()
            .any(|content| content.contains("model judgement") && content.contains("R1")),
        "the omitted model judgement is refused for its real fact: {refusals:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
}

/// The initial-declaration array is the preferred `declare_scope` form. It is
/// structurally the same requirement object as `commit_task`, and the runtime
/// records it as ordinary add operations.
#[tokio::test]
async fn declare_scope_accepts_a_requirements_array() {
    const REQUEST: &str = "先创建 a.txt，再补充 b.txt。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["a.txt 存在", "b.txt 存在"],
                    "requirements": [{
                        "kind": "artifact", "text": "a.txt 存在", "target": "a.txt",
                        "source_quote": "先创建 a.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "requirements": [{
                        "kind": "artifact", "text": "b.txt 存在", "target": "b.txt",
                        "source_quote": "再补充 b.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "a.txt", "content": "a\n"}),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "b.txt", "content": "b\n"}),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "两个文件都已创建"}),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(requirements.len(), 2);
    assert_eq!(requirements[1].id, "R2");
    assert_eq!(requirements[1].target.as_deref(), Some("b.txt"));
}

/// A `content` target must be a file. A directory can never hold the literal,
/// so the declaration is refused where the mistake is made, not at settlement.
#[tokio::test]
async fn a_content_target_that_is_a_directory_is_refused_at_declaration() {
    const REQUEST: &str = "把结果写进 report.txt。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["report.txt 含 Verified."]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "requirements": [{
                        "kind": "content", "text": "Verified.", "target": "assets",
                        "source_quote": "把结果写进 report.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "requirements": [{
                        "kind": "content", "text": "Verified.", "target": "report.txt",
                        "source_quote": "把结果写进 report.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "report.txt", "content": "Verified.\n"}),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "已写入"}),
            ),
        ],
        false,
    )
    .await;
    std::fs::create_dir(fx.dir.path().join("assets")).unwrap();

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    let results: Vec<String> = fx
        .runtime
        .requests
        .lock()
        .unwrap()
        .iter()
        .flat_map(|request| request.messages.iter())
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.clone()),
            _ => None,
        })
        .collect();
    assert!(
        results
            .iter()
            .any(|content| content.contains("is a directory") && content.contains("content")),
        "the directory target is refused with the real reason: {results:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
}

/// A content requirement whose text already exists as a file is checked at
/// declaration time. A descriptive text is not refused (the model may be about
/// to add the literal), but the receipt says the gate will look for a line.
#[tokio::test]
async fn a_descriptive_content_text_gets_a_declaration_time_note() {
    const REQUEST: &str = "让 README 包含 hello。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["README 含 hello"]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "requirements": [{
                        "kind": "content", "text": "一份说明文档", "target": "README.md",
                        "source_quote": "让 README 包含 hello"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "amend", "requirement_id": "R1", "text": "hello",
                        "source_quote": "让 README 包含 hello"
                    }]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "README 已包含"}),
            ),
        ],
        false,
    )
    .await;
    std::fs::write(fx.dir.path().join("README.md"), "hello\n").unwrap();

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    let results: Vec<String> = fx
        .runtime
        .requests
        .lock()
        .unwrap()
        .iter()
        .flat_map(|request| request.messages.iter())
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.clone()),
            _ => None,
        })
        .collect();
    assert!(
        results
            .iter()
            .any(|content| content.contains("does not currently contain")),
        "the declaration receipt names the literal mismatch: {results:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
}

/// A mutation that invalidates a passed check tells the model in that same
/// tool result. Completion is not the first place the model learns its
/// evidence is stale.
#[tokio::test]
async fn a_mutation_reports_the_checks_it_invalidated() {
    const REQUEST: &str = "运行测试，并记录一下。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["测试通过"],
                    "requirements": [{
                        "kind": "tests", "text": "测试通过", "target": test_runner_label(),
                        "source_quote": "运行测试"
                    }]
                }),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "note.txt", "content": "done\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "测试通过"}),
            ),
        ],
        false,
    )
    .await;
    write_test_runner(fx.dir.path());

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    let results: Vec<String> = fx
        .runtime
        .requests
        .lock()
        .unwrap()
        .iter()
        .flat_map(|request| request.messages.iter())
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.clone()),
            _ => None,
        })
        .collect();
    assert!(
        results.iter().any(|content| {
            content.contains("Evidence after this change")
                && content.contains("R1")
                && content.contains("stale")
        }),
        "the mutating result names the invalidated check: {results:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
}

/// GLM's real first calls used `kind: "add"` (the operation) and then omitted
/// the requirement `kind`. It also attached a registered verification to the
/// operation that had no `op`; the runtime answered "only add, amend and
/// replace accept a registered verification check", which named a different
/// problem. The refusal must state the whole operation shape instead.
#[tokio::test]
async fn a_scope_operation_without_op_is_refused_with_the_full_shape() {
    const REQUEST: &str = "创建 a.txt。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["a.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "a.txt 存在",
                        "target": "a.txt",
                        "source_quote": "创建 a.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "kind": "add",
                        "text": "a.txt 存在",
                        "target": "a.txt",
                        "source_quote": "创建 a.txt",
                        "verification": {
                            "tool": "run_command",
                            "arguments": {"program": "true"}
                        }
                    }]
                }),
            ),
        ],
        false,
    )
    .await;

    let _ = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;
    let requests = fx.runtime.requests.lock().unwrap();
    let refusal = requests
        .iter()
        .flat_map(|request| request.messages.iter())
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result),
            _ => None,
        })
        .find(|result| result.call_id.as_str() == "call-2")
        .expect("the malformed scope declaration's refusal reaches the model");

    assert!(refusal.is_error, "{}", refusal.content);
    assert!(
        refusal
            .content
            .contains("declare_scope is not a valid declaration"),
        "the refusal names the declaration: {}",
        refusal.content
    );
    for expected in [
        "`op`",
        "`kind` is the requirement kind",
        "requirements",
        "text",
        "source_quote",
    ] {
        assert!(
            refusal.content.contains(expected),
            "the refusal must state `{expected}`: {}",
            refusal.content
        );
    }
    assert!(
        !refusal
            .content
            .contains("only add, amend and replace accept"),
        "a missing op is not a verification-placement error: {}",
        refusal.content
    );
}

/// A first declaration that omits the conditional `target` is refused as
/// invalid arguments, not as an execution failure. The refusal names the exact
/// element and what the field must hold, registers no goal, and the corrected
/// call registers exactly one goal identity. Real sessions failed here because
/// the model-visible schema said only `content`/`command`/`tests` needed
/// `target`; this locks the schema contract's observable consequence end to
/// end.
#[tokio::test]
async fn a_declaration_that_omits_the_required_target_is_refused_then_registers_once() {
    const REQUEST: &str = "创建 stage-1.txt，完成后确认。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "stage-1.txt 存在",
                        "source_quote": "创建 stage-1.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "stage-1.txt 存在",
                        "target": "stage-1.txt",
                        "source_quote": "创建 stage-1.txt"
                    }]
                }),
            ),
            write_stage(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage-1.txt 已创建",
                    "verification": {
                        "status": "not_applicable",
                        "detail": "the artifact is checked against the workspace"
                    },
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created stage-1.txt"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let refusal = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.call_id.as_str() == "call-1")
            .expect("the first declaration's refusal reaches the model");
        assert!(refusal.is_error, "{}", refusal.content);
        assert!(
            refusal.content.contains("`requirements[0].target`")
                && refusal.content.contains("workspace-relative path")
                && refusal.content.contains("Fix:"),
            "the refusal must name the element, what it holds and the fix: {}",
            refusal.content
        );
    }
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == leveler_agent::COMMIT_INVALID_DECLARATION_KIND
                    && detail.contains("requirements[0].target")
        )),
        "the refusal is an invalid declaration, not an execution failure: {events:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the corrected declaration must still execute the task: {report:?}"
    );
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "{report:?}"
    );
    assert_eq!(
        fx.runtime.calls.load(Ordering::SeqCst),
        5,
        "refusal, corrected declaration, work, completion and delivery: no hidden auto-retry"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "the corrected declaration creates exactly one goal identity"
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        requirements.len(),
        1,
        "only the corrected call's requirement is recorded: {requirements:?}"
    );
    assert_eq!(
        requirements[0].target.as_deref(),
        Some("stage-1.txt"),
        "the accepted declaration's target is the durable contract"
    );
    let log = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirement_log(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        log.len(),
        1,
        "the refused call recorded nothing; the corrected call recorded one add: {log:?}"
    );
    assert_eq!(
        log[0].event.operation,
        leveler_lifecycle::ScopeOperationKind::Add
    );
    let verification = report.verification.expect("a verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified,
        "the artifact requirement is checked against the workspace: {verification:?}"
    );
}

/// The refusal alone leaves no half-registered task behind: no goal row and no
/// requirement history. A later turn starts clean.
#[tokio::test]
async fn an_artifact_without_a_target_creates_no_half_registered_goal() {
    const REQUEST: &str = "创建 stage-1.txt，完成后确认。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "stage-1.txt 存在",
                        "source_quote": "创建 stage-1.txt"
                    }]
                }),
            ),
            Scripted::Text("声明未通过，我没有创建任务。"),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let refusal = requests[1]
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result),
                _ => None,
            })
            .find(|result| result.call_id.as_str() == "call-1")
            .expect("the refusal reaches the model");
        assert!(refusal.is_error, "{}", refusal.content);
        assert!(
            refusal.content.contains("`requirements[0].target`")
                && refusal.content.contains("workspace-relative path")
                && refusal.content.contains("Fix:"),
            "{}",
            refusal.content
        );
    }
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == leveler_agent::COMMIT_INVALID_DECLARATION_KIND
                    && detail.contains("requirements[0].target")
        )),
        "{events:?}"
    );
    assert!(
        goal_records(&fx).await.is_empty(),
        "a refusal is not a partially created task"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the turn answered; the refusal is about the declaration, not the user's request: {report:?}"
    );
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Answered);
}

/// Every requirement kind the schema advertises is committable in one mixed
/// declaration. The runtime's target rule is conditional, so the five
/// mechanically anchored kinds carry a target and the five semantic kinds do
/// not; none is narrowed or rejected for lacking a path.
#[tokio::test]
async fn every_requirement_kind_commits_in_one_mixed_declaration() {
    const REQUEST: &str = "完成全部交付：a.txt 必须存在；b.txt 必须不存在；\
        运行 sh check.sh 检查；发布功能为命名交付物；c.txt 包含文字 hello；\
        运行 sh run-tests.sh 测试；禁止修改 Cargo.toml；保持现有基线；\
        先阅读源码；保持中文注释。完成后确认。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["全部交付完成"],
                    "requirements": [
                        {"kind": "artifact", "text": "a.txt 必须存在",
                         "target": "a.txt", "source_quote": "a.txt 必须存在"},
                        {"kind": "artifact_absent", "text": "b.txt 必须不存在",
                         "target": "b.txt", "source_quote": "b.txt 必须不存在"},
                        {"kind": "command", "text": "运行 sh check.sh 检查",
                         "target": "sh check.sh", "source_quote": "运行 sh check.sh 检查"},
                        {"kind": "named", "text": "发布功能",
                         "source_quote": "发布功能为命名交付物"},
                        {"kind": "content", "text": "hello",
                         "target": "c.txt", "source_quote": "c.txt 包含文字 hello"},
                        {"kind": "tests", "text": "运行 sh run-tests.sh 测试",
                         "target": "sh run-tests.sh", "source_quote": "运行 sh run-tests.sh 测试"},
                        {"kind": "forbidden", "text": "禁止修改 Cargo.toml",
                         "source_quote": "禁止修改 Cargo.toml"},
                        {"kind": "baseline", "text": "保持现有基线",
                         "source_quote": "保持现有基线"},
                        {"kind": "preparation", "text": "先阅读源码",
                         "source_quote": "先阅读源码"},
                        {"kind": "constraint", "text": "保持中文注释",
                         "source_quote": "保持中文注释"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "summary": "scope recorded; execution is outside this contract test"
                }),
            ),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();

    let _report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        !events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, .. }
                if leveler_agent::is_commit_refusal_kind(kind)
        )),
        "every advertised kind must commit: {events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    let recorded: Vec<(&str, Option<&str>)> = requirements
        .iter()
        .map(|item| (item.kind.as_str(), item.target.as_deref()))
        .collect();
    assert_eq!(
        recorded,
        [
            ("artifact", Some("a.txt")),
            ("artifact_absent", Some("b.txt")),
            ("command", Some("sh check.sh")),
            ("named", None),
            ("content", Some("c.txt")),
            ("tests", Some("sh run-tests.sh")),
            ("forbidden", None),
            ("baseline", None),
            ("preparation", None),
            ("constraint", None),
        ],
        "the committed set preserves every kind and only the anchored kinds' targets"
    );
}

/// The committed requirement set is readable by stable id. What the model
/// declared at commit is what the completion gate reads; a read cannot invent
/// or drop a requirement because it never re-parses the objective.
#[tokio::test]
async fn the_goal_scope_reads_the_declared_requirements_by_id() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": [
                        "文章发布可访问",
                        "评论回复可提交且可见",
                        "内容权限校验覆盖作者与管理员",
                        "sh run-tests.sh 通过"
                    ],
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"},
                        {"kind": "named", "text": "评论回复", "source_quote": "评论回复"},
                        {"kind": "named", "text": "内容权限校验", "source_quote": "内容权限校验"}
                    ]
                }),
            ),
            Scripted::Tool(
                "get_goal_scope",
                serde_json::json!({"offset": 0, "limit": 20, "history": true}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "三项社区业务完成",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "unverifiable", "evidence": "发布链路可访问"},
                        {"id": "R2", "status": "unverifiable", "evidence": "回复可见"},
                        {"id": "R3", "status": "unverifiable", "evidence": "作者/管理员/只读"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        assert!(
            tool_names(&requests[0]).contains(&"get_goal_scope"),
            "the scope reader is advertised on the Chat surface: {:?}",
            tool_names(&requests[0])
        );
        let scope = requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("Goal scope:"))
            .expect("the model reads the committed scope");
        for (id, text) in [
            ("R1", "文章发布"),
            ("R2", "评论回复"),
            ("R3", "内容权限校验"),
        ] {
            assert!(
                scope.contains(&format!("- {id} [deliverable] active: {text}")),
                "the scope names {id} as declared: {scope}"
            );
        }
    }

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "the declaration registers one goal");
    assert_eq!(goals[0].objective, STAGED_REQUEST);
    assert!(
        goals[0].state == leveler_storage::GoalState::Settled,
        "the declared set can be accounted and completed: {:?}",
        goals[0].state
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
}

/// The accepted completion carries the runtime's structured verification, not
/// the model's prose: the record names the requirement it belongs to and the
/// exact execution that proved it. The model's `verification.status` is a
/// declaration; these fields are the evidence.
#[tokio::test]
async fn an_accepted_completion_carries_the_structured_verification_records() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": [format!("{} 通过", test_runner_label())],
                    "requirements": [
                        {"kind": "command", "text": "验证命令通过", "target": test_runner_label(), "source_quote": "完成后通过测试"}
                    ]
                }),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "测试通过",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "call_id:call-2"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let verification = report
        .verification
        .expect("an accepted completion carries its verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified,
        "the declared command requirement has a current passing run: {verification:?}"
    );
    assert_eq!(verification.records.len(), 1);
    let record = &verification.records[0];
    assert_eq!(record.requirement_id, "R1");
    assert_eq!(record.kind, "command");
    assert_eq!(
        record.state,
        leveler_lifecycle::VerificationRecordState::Verified
    );
    assert_eq!(record.call_id.as_deref(), Some("call-2"));
    assert_eq!(record.command.as_deref(), Some(test_runner_label()));
    assert_eq!(record.exit_code, Some(0));
    assert!(record.model_step > 0);
}

/// Turn 19 of the recorded session cited, as its verification, the exact
/// multi-line shell command it had run. Reading the detail line by line
/// invented a citation out of the middle of a quoted argument (`import
/// re,sys`) and refused a completion whose check had really run. The command
/// keeps its identity across embedded newlines; a newline between two
/// commands still separates them.
#[cfg(unix)]
#[tokio::test]
async fn a_multiline_shell_command_is_cited_as_the_execution_that_ran() {
    const SCRIPT: &str = "printf '%s' \"alpha
beta
gamma\"";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": ["验证命令通过"],
                    "requirements": [{
                        "kind": "command",
                        "text": "验证命令通过",
                        "target": SCRIPT,
                        "source_quote": "完成后通过测试"
                    }]
                }),
            ),
            Scripted::Tool(
                "shell_command",
                serde_json::json!({"cmd": SCRIPT, "reason": "run the recorded check"}),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "验证通过",
                    "verification": {"status": "passed", "detail": SCRIPT},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "call_id:call-2"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{:?}",
        report.completion_warnings
    );
    let verification = report
        .verification
        .expect("an accepted completion carries its verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified,
        "the multi-line command ran and passed: {verification:?}"
    );
    assert_eq!(verification.records.len(), 1);
    assert_eq!(verification.records[0].command.as_deref(), Some(SCRIPT));
    assert_eq!(verification.records[0].call_id.as_deref(), Some("call-2"));
}

/// The original real-session failure: a goal ran its check in one Chat turn,
/// the user then said `继续`, and the next turn's `update_goal(complete)` cited
/// that execution by call id. The runtime answered "no execution record in
/// this task has call_id …" — the second turn had never loaded the goal's
/// earlier record because it started as an ordinary Content turn and only
/// joined the goal mid-flight.
///
/// The record is durable and belongs to the goal, so joining the goal must
/// fold it into the live window. No rerun is required for a check that still
/// judges the current workspace.
#[tokio::test]
async fn a_chat_turn_that_joins_a_goal_can_cite_an_earlier_turns_execution() {
    const TURN_ONE: &str = "把构建脚本改成一条命令，完成后跑测试";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": TURN_ONE,
                    "acceptance": ["测试通过"],
                    "requirements": [{
                        "kind": "command",
                        "text": "测试通过",
                        "target": test_runner_label(),
                        "source_quote": "完成后跑测试"
                    }]
                }),
            ),
            Scripted::run_tests(),
            // The window ends; the goal still owes work.
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "yield", "summary": "测试已通过，构建脚本仍需修改"}),
            ),
        ],
        false,
    )
    .await;
    let first = chat_with_request(&fx, TURN_ONE, CancellationToken::new()).await;
    assert_eq!(first.stop_reason, leveler_agent::StopReason::Yielded);

    // The fixture appends a delivery round only for a resolving update_goal;
    // a yielded window consumes none. Start turn two from a clean script.
    {
        let mut script = fx.runtime.script.lock().unwrap();
        script.clear();
        script.extend(vec![
            Scripted::Tool(
                "declare_intent",
                serde_json::json!({
                    "operations": [{"kind": "continue_task"}],
                    "source_quote": "继续"
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "构建命令已改好，测试通过",
                    "verification": {"status": "passed", "detail": "call_id:call-2"},
                    "requirements": [{
                        "id": "R1",
                        "status": "done",
                        "evidence": "测试已通过",
                        "check_call_id": "call-2"
                    }]
                }),
            ),
            Scripted::Text("已完成，构建命令已改好并通过测试。"),
        ]);
    }

    let second = chat_with_request(&fx, "继续", CancellationToken::new()).await;
    assert_eq!(
        second.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the earlier execution is the goal's record, not a missing citation: {:?}",
        second.completion_warnings
    );
    let verification = second
        .verification
        .expect("an accepted completion carries its verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified,
        "{verification:?}"
    );
    assert_eq!(
        verification.records[0].call_id.as_deref(),
        Some("call-2"),
        "the citation names the execution turn one really ran"
    );
}

/// A citation older than the bounded live window is still a real execution.
/// The live record keeps the newest 64 runs; a long goal must not be told its
/// own first check "does not exist" when it cites it by call id.
#[cfg(unix)]
#[tokio::test]
async fn a_citation_outside_the_live_window_is_resolved_from_the_durable_log() {
    const TASK: &str = "跑很多命令后引用最早的那次";
    let mut script = vec![Scripted::Tool(
        "commit_task",
        serde_json::json!({
            "objective": TASK,
            "acceptance": ["命令都执行过"]
        }),
    )];
    for index in 0..70 {
        script.push(Scripted::Tool(
            "run_command",
            serde_json::json!({
                "program": "sh",
                "args": ["-c", format!("exit 0 # step {index}")]
            }),
        ));
    }
    script.push(Scripted::Tool(
        "update_goal",
        serde_json::json!({
            "status": "complete",
            "summary": "最早的那次执行仍然可引用",
            "verification": {"status": "passed", "detail": "call_id:call-2"}
        }),
    ));
    let fx = fixture(script, false).await;
    let mut intercepted = Vec::new();
    let mut spec = spec(&fx);
    spec.runtime.goal = TASK.into();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec,
            vec![ContentPart::Text { text: TASK.into() }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event {
                    intercepted.push(format!("{kind}: {detail}"));
                }
            },
            CancellationToken::new(),
        )
        .await
        .expect("a real execution outside the window is still citable");
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "intercepts: {intercepted:?}"
    );
    assert!(
        intercepted
            .iter()
            .all(|line| !line.contains("citation does not exist")
                && !line.contains("verification_refused")),
        "the early execution was refused instead of resolved: {intercepted:?}"
    );
}

/// A citation that names another goal's execution is still refused: the
/// record is goal-scoped, and joining a goal does not widen that boundary.
#[tokio::test]
async fn a_joined_goal_does_not_adopt_an_unrelated_goals_execution() {
    const OTHER: &str = "另一个任务";
    const INDEPENDENT: &str = "另一个独立任务";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": OTHER,
                    "acceptance": ["另一个任务完成"]
                }),
            ),
            Scripted::run_tests(),
            Scripted::Text("第一个任务的窗口说明。"),
        ],
        false,
    )
    .await;
    let _first = chat_with_request(&fx, OTHER, CancellationToken::new()).await;

    // A second, independent goal opens in this task. Goal A's execution does
    // not belong to it, and joining is not how this test reaches it.
    {
        let mut script = fx.runtime.script.lock().unwrap();
        script.clear();
        script.extend(vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": INDEPENDENT,
                    "acceptance": ["当前任务完成"],
                    "task_relation": "new"
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "完成",
                    "verification": {"status": "passed", "detail": "call_id:call-2"}
                }),
            ),
            Scripted::Text("当前任务完成说明。"),
        ]);
    }
    let second = chat_with_request(&fx, INDEPENDENT, CancellationToken::new()).await;
    assert_ne!(
        second.stop_reason,
        leveler_agent::StopReason::Completed,
        "a foreign goal's execution must not satisfy this one: {:?}",
        second.final_text
    );
    assert!(
        second.verification.is_none(),
        "no verification report is minted for a refused completion"
    );
}

/// `content` compares the requirement's `text` to a line of the target file.
/// A model that records the requirement as prose cannot satisfy it by
/// rewriting the file; the refusal must name the declaration fix, and an
/// `amend` to the literal must then complete on the same evidence.
/// P4 regression: a `content` requirement whose recorded text is a
/// description (not a file line) refuses completion. The model's shortcut was
/// to `replace` it with a `named` requirement quoting the same user words that
/// declared it. That would lower a mechanical contract to model judgement
/// without the user saying anything new. The runtime refuses the replace and
/// the documented recovery — amend the literal in place — still completes.
#[tokio::test]
async fn a_same_quote_replace_cannot_lower_a_mechanical_requirement() {
    const REQUEST: &str = "创建 stage-1.txt，内容为一行 stage 1，完成后确认。";
    fn complete() -> Scripted {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "stage-1.txt 已创建",
                "verification": {
                    "status": "not_applicable",
                    "detail": "the content requirement is checked against the workspace"
                },
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created stage-1.txt"}
                ]
            }),
        )
    }
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 内容为一行 stage 1"],
                    "requirements": [{
                        "kind": "content",
                        "text": "stage-1.txt 的内容为一行 stage 1",
                        "target": "stage-1.txt",
                        "source_quote": "内容为一行 stage 1"
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            complete(),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "replace",
                        "requirement_id": "R1",
                        "kind": "named",
                        "text": "stage-1.txt 的内容为一行 stage 1",
                        "source_quote": "内容为一行 stage 1",
                        "reason": "the requirement is behavioural, not a literal line"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "amend",
                        "requirement_id": "R1",
                        "text": "stage 1",
                        "source_quote": "内容为一行 stage 1"
                    }]
                }),
            ),
            complete(),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    let refusal = {
        let requests = fx.runtime.requests.lock().unwrap();
        requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.clone()),
                _ => None,
            })
            .find(|result| {
                result
                    .content
                    .contains("reuses the user words that declared it")
            })
            .expect("the refused replace reaches the model")
    };
    assert!(
        refusal.is_error,
        "the same-quote replace is a refusal: {}",
        refusal.content
    );
    assert!(
        refusal.content.contains("amend `text`/`check` in place"),
        "the refusal names the legitimate in-place path: {}",
        refusal.content
    );

    let goals = goal_records(&fx).await;
    let items = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        items.len(),
        1,
        "the refused replace minted no new requirement: {items:?}"
    );
    assert_eq!(items[0].id, "R1");
    assert_eq!(items[0].kind, leveler_lifecycle::RequirementKind::Content);
    assert_eq!(items[0].state, leveler_lifecycle::RequirementState::Active);
    assert_eq!(
        items[0].text, "stage 1",
        "the accepted amend corrected the literal in place"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the corrected declaration completes on the evidence that was already there: {report:?}"
    );
}

#[tokio::test]
async fn a_content_requirement_refusal_names_the_declaration_fix() {
    const REQUEST: &str = "创建 stage-1.txt，内容为一行 stage 1，完成后确认。";
    fn complete() -> Scripted {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "stage-1.txt 已创建",
                "verification": {
                    "status": "not_applicable",
                    "detail": "the content requirement is checked against the workspace"
                },
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created stage-1.txt"}
                ]
            }),
        )
    }
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 内容为一行 stage 1"],
                    "requirements": [{
                        "kind": "content",
                        "text": "stage-1.txt 的内容为一行 stage 1",
                        "target": "stage-1.txt",
                        "source_quote": "内容为一行 stage 1"
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "stage-1.txt", "content": "stage 1\n"}),
            ),
            complete(),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "amend",
                        "requirement_id": "R1",
                        "text": "stage 1",
                        "source_quote": "内容为一行 stage 1"
                    }]
                }),
            ),
            complete(),
        ],
        false,
    )
    .await;

    let mut events: Vec<leveler_engine::EngineEvent> = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused"
                    && detail.contains("R1")
                    && detail.contains("declare_scope")
        )),
        "the refusal names the declaration fix, not only the missing fact: {events:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the amended declaration completes on the evidence that was already there: {report:?}"
    );
    let verification = report.verification.expect("a verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified
    );
    let goals = goal_records(&fx).await;
    let items = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        items[0].text, "stage 1",
        "the declaration now holds the literal the gate compares"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// Turn 16 shape: the user requested the work but stated its concrete terms
/// only in the answer to the model's own question. That answer is user-authored
/// authority, so a `commit_task` requirement may quote it — even though the
/// same text reaches the model as a tool result.
#[tokio::test]
async fn a_clarification_answer_is_a_user_requirement_source() {
    const REQUEST: &str = "把运营后台的媒体库接入到新系统，具体资料和实现范围你来问我。";
    const ANSWER: &str =
        "媒体来源：外链 URL 字段，支持多值；\n实现范围：全链路做完：迁移、后端、后台、前端、验证";
    let clarifier = Arc::new(ScriptedClarifier::new(ANSWER));
    let fx = fixture_with_clarifier(
        vec![
            Scripted::Tool(
                "request_user_input",
                serde_json::json!({
                    "question": "媒体库接入的两个问题",
                    "questions": [
                        {"header": "来源", "question": "媒体来源怎么存？", "kind": "text"},
                        {"header": "范围", "question": "实现范围到哪里？", "kind": "text"}
                    ]
                }),
            ),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": [
                        "媒体来源使用外链 URL 字段",
                        "全链路做完：迁移、后端、后台、前端、验证"
                    ],
                    "requirements": [
                        {
                            "kind": "named",
                            "text": "媒体来源使用外链 URL 字段",
                            "source_quote": "媒体来源：外链 URL 字段"
                        },
                        {
                            "kind": "named",
                            "text": "全链路做完：迁移、后端、后台、前端、验证",
                            "source_quote": "实现范围：全链路做完：迁移、后端、后台、前端、验证"
                        }
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "媒体库接入完成",
                    "requirements": [
                        {"id": "R1", "status": "unverifiable", "evidence": "外链 URL 字段已接入"},
                        {"id": "R2", "status": "unverifiable", "evidence": "全链路已完成"}
                    ]
                }),
            ),
        ],
        false,
        PermissionProfile::Assisted,
        clarifier.clone(),
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    {
        let requests = clarifier.requests.lock().unwrap();
        assert_eq!(requests.len(), 1, "the model's question reached the human");
        assert_eq!(
            requests[0].call_id, "call-1",
            "the answer stays bound to the call that asked"
        );
        assert_eq!(requests[0].questions.len(), 2);
    }
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "the declaration quoting the user's answer commits instead of being refused: {report:?}"
    );
    let items = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0].text, "媒体来源使用外链 URL 字段");
    assert_eq!(items[1].text, "全链路做完：迁移、后端、后台、前端、验证");
}

/// The answer's authority comes from the person, not from the tool result that
/// carries it. Text the model itself wrote into a file is agent output; a
/// requirement may not quote it as the user's words.
#[tokio::test]
async fn an_ordinary_tool_result_cannot_authorize_a_requirement() {
    const REQUEST: &str = "把运营后台的媒体库接入到新系统。";
    const FABRICATED: &str = "媒体来源使用外链 URL 字段";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "notes.txt", "content": FABRICATED}),
            ),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": [FABRICATED],
                    "requirements": [{
                        "kind": "named",
                        "text": FABRICATED,
                        "source_quote": FABRICATED
                    }]
                }),
            ),
            Scripted::Text("我先记录了一下打算怎么做。"),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    let refusal = {
        let requests = fx.runtime.requests.lock().unwrap();
        requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("source_quote"))
            .expect("the model sees the refusal")
    };
    assert!(
        refusal.contains("does not occur in a user message"),
        "{refusal}"
    );
    assert!(
        goal_records(&fx).await.is_empty(),
        "a file the model wrote is not user authority: {report:?}"
    );
}

/// An answer given in an earlier window is replayed from the durable
/// request/answered pair, so a later window can quote it without the original
/// in-memory receipt. This exercises the seed path, not the live capture.
#[tokio::test]
async fn a_durable_clarification_answer_survives_into_a_later_window() {
    const REQUEST: &str = "把运营后台的媒体库接入到新系统。";
    const ANSWER: &str = "媒体来源：外链 URL 字段";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["媒体来源使用外链 URL 字段"],
                    "requirements": [{
                        "kind": "named",
                        "text": "媒体来源使用外链 URL 字段",
                        "source_quote": ANSWER
                    }]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "媒体库接入完成",
                    "requirements": [
                        {"id": "R1", "status": "unverifiable", "evidence": "外链 URL 字段已接入"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let stores = leveler_storage::EngineStores::from_database(&fx.db);
    let request_id = leveler_core::ClarificationId::new("clarify-1");
    for event in [
        leveler_engine::EngineEvent::ClarificationRequested {
            id: request_id.clone(),
            question: "媒体来源怎么存？".into(),
            options: Vec::new(),
            call_id: "call-earlier".into(),
            tool: "request_user_input".into(),
            questions: Vec::new(),
        },
        leveler_engine::EngineEvent::ClarificationAnswered {
            id: request_id,
            answer: ANSWER.into(),
            images: Vec::new(),
            outcome: "answered".into(),
        },
    ] {
        let (event_type, payload) = event.to_row().unwrap();
        stores
            .events
            .append(
                &fx.session,
                None,
                &event_type,
                &payload,
                leveler_core::now(),
            )
            .await
            .unwrap();
    }

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "{report:?}");
    let items = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "媒体来源使用外链 URL 字段");
}

/// An answer from an earlier window is not current scope authority once the
/// user has spoken again. The user chose "外链 URL" through a question, then
/// replaced that choice in a normal message: quoting the old answer must not
/// amend the revoked requirement back into the recorded scope.
#[tokio::test]
async fn a_durable_answer_cannot_restore_a_requirement_after_the_user_changed_it() {
    const REQUEST: &str = "改为创建 b.txt，不再使用之前的来源方案。";
    const ANSWER: &str = "媒体来源：外链 URL 字段";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["b.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "b.txt 存在",
                        "target": "b.txt",
                        "source_quote": "创建 b.txt"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "add",
                        "kind": "named",
                        "text": "媒体来源使用外链 URL 字段",
                        "source_quote": ANSWER
                    }]
                }),
            ),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "b.txt", "content": "b\n"}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "b.txt 已创建",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created b.txt"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    // The answer was given before this window's newest message.
    let stores = leveler_storage::EngineStores::from_database(&fx.db);
    let request_id = leveler_core::ClarificationId::new("clarify-earlier");
    for event in [
        leveler_engine::EngineEvent::ClarificationRequested {
            id: request_id.clone(),
            question: "媒体来源怎么存？".into(),
            options: Vec::new(),
            call_id: "call-earlier".into(),
            tool: "request_user_input".into(),
            questions: Vec::new(),
        },
        leveler_engine::EngineEvent::ClarificationAnswered {
            id: request_id,
            answer: ANSWER.into(),
            images: Vec::new(),
            outcome: "answered".into(),
        },
    ] {
        let (event_type, payload) = event.to_row().unwrap();
        stores
            .events
            .append(
                &fx.session,
                None,
                &event_type,
                &payload,
                leveler_core::now(),
            )
            .await
            .unwrap();
    }

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "{report:?}");
    let items = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        items.len(),
        1,
        "the old answer restored a revoked requirement: {items:?}"
    );
    assert_eq!(items[0].text, "b.txt 存在");

    let refusal = {
        let requests = fx.runtime.requests.lock().unwrap();
        requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("answer received after"))
            .expect("the refusal tells the model why the old answer is stale")
    };
    assert!(refusal.contains("Newest user message"), "{refusal}");
}

/// A live answer still authorizes a scope amendment in the same window: it was
/// given after the input it changes.
#[tokio::test]
async fn a_clarification_answer_authorizes_a_scope_amendment() {
    const REQUEST: &str = "把运营后台的媒体库接入到新系统。";
    const ANSWER: &str = "标题字段使用英文";
    let clarifier = Arc::new(ScriptedClarifier::new(ANSWER));
    let fx = fixture_with_clarifier(
        vec![
            Scripted::Tool(
                "request_user_input",
                serde_json::json!({"question": "标题用什么语言？"}),
            ),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["媒体库已接入", "标题使用英文"],
                    "requirements": [{
                        "kind": "named",
                        "text": "媒体库接入",
                        "source_quote": "接入到新系统"
                    }]
                }),
            ),
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [{
                        "op": "amend",
                        "requirement_id": "R1",
                        "text": "标题字段使用英文",
                        "source_quote": ANSWER
                    }]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "媒体库接入完成",
                    "requirements": [
                        {"id": "R1", "status": "unverifiable", "evidence": "标题已使用英文"}
                    ]
                }),
            ),
        ],
        false,
        PermissionProfile::Assisted,
        clarifier,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "{report:?}"
    );
    let goals = goal_records(&fx).await;
    let items = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        items[0].text, "标题字段使用英文",
        "the amendment quoting the answer was applied: {report:?}"
    );
}

/// A `named` deliverable is a model judgement. A delivered `done` account is
/// a normal completion: it is neither refused nor turned into a warning, and
/// the terminal keeps the record as `Reported` rather than claiming that the
/// runtime verified the content.
#[tokio::test]
async fn a_delivered_named_requirement_completes_as_reported() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": ["文章发布可访问"],
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "文章发布完成",
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "发布链路已可用"}
                    ]
                }),
            ),
            Scripted::Text("文章发布已经做完了。"),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "a delivered model judgement is a normal completion: {report:?}"
    );
    assert!(
        report.completion_warnings.is_empty(),
        "a `named` requirement has no mechanical check to miss: {:?}",
        report.completion_warnings
    );
    let verification = report.verification.expect("a verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Reported,
        "{verification:?}"
    );
    assert_eq!(verification.records.len(), 1);
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Reported
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
}

/// A reported delivery is only as good as the delivery itself. A model that
/// settles a `named` requirement and then never writes an answer must not
/// leave a `Reported` claim behind: the terminal downgrades it to an explicit
/// unverified boundary and names the missing delivery.
#[tokio::test]
async fn a_reported_delivery_without_a_final_answer_is_unverified() {
    let complete = || {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "文章发布完成",
                "deliver_answer": true,
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "发布链路已可用"}
                ]
            }),
        )
    };
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": ["文章发布可访问"],
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"}
                    ]
                }),
            ),
            complete(),
            complete(),
            complete(),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let verification = report.verification.expect("a verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Unverified,
        "a delivery that never happened cannot keep a reported verdict: {verification:?}"
    );
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Unverified
    );
    assert!(
        verification.records[0].detail.contains("no final answer"),
        "{}",
        verification.records[0].detail
    );
    assert!(
        report
            .completion_warnings
            .iter()
            .any(|warning| warning.contains("no final answer")),
        "{:?}",
        report.completion_warnings
    );
}

/// A whitespace-only answer is not a delivery either. The record must not
/// keep a `Reported` claim when the model wrote nothing the person can read.
#[tokio::test]
async fn a_whitespace_only_final_answer_is_not_a_reported_delivery() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": ["文章发布可访问"],
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "文章发布完成",
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "发布链路已可用"}
                    ]
                }),
            ),
            Scripted::Text("   "),
            Scripted::Text("   "),
            Scripted::Text("   "),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let verification = report.verification.expect("a verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Unverified,
        "a blank answer cannot carry a reported delivery: {verification:?}"
    );
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Unverified
    );
    assert!(
        verification.records[0].detail.contains("no final answer"),
        "{}",
        verification.records[0].detail
    );
}

/// A cancellation while the final answer is still owed ends the window
/// without a `Reported` claim. The goal stays running; the model was not
/// delivered as complete.
#[tokio::test]
async fn a_cancelled_delivery_does_not_leave_a_reported_claim() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": STAGED_REQUEST,
                    "acceptance": ["文章发布可访问"],
                    "requirements": [
                        {"kind": "named", "text": "文章发布", "source_quote": "文章发布"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "文章发布完成",
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "发布链路已可用"}
                    ]
                }),
            ),
            Scripted::Text("文章发布已经做完了。"),
        ],
        false,
    )
    .await;
    fx.runtime.cancel_after.store(3, Ordering::SeqCst);

    let result = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, STAGED_REQUEST),
            vec![ContentPart::Text {
                text: STAGED_REQUEST.into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(
        result.is_err(),
        "a cancelled delivery is not a completed one"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "the goal was not resolved without its final answer: {goals:?}"
    );
}

/// The requirement contract is language-independent. The model reads the
/// user's message and declares the same structure; the runtime only checks the
/// quote, the identity and the execution record. Chinese, English, Japanese,
/// German, Spanish and mixed input take one path because no word list exists.
#[tokio::test]
async fn the_same_requirement_contract_holds_in_any_language() {
    struct Case {
        label: &'static str,
        objective: &'static str,
        quote: &'static str,
        requirement: &'static str,
    }
    let cases = [
        Case {
            label: "zh",
            objective: "完成文章发布，完成后运行 sh run-tests.sh 并确保通过",
            quote: "完成后运行 sh run-tests.sh 并确保通过",
            requirement: "sh run-tests.sh 通过",
        },
        Case {
            label: "en",
            objective: "Implement the publisher and run sh run-tests.sh before calling it done.",
            quote: "run sh run-tests.sh before calling it done",
            requirement: "sh run-tests.sh passes",
        },
        Case {
            label: "ja",
            objective: "公開機能を実装し、完了前に sh run-tests.sh を実行して成功させてください。",
            quote: "完了前に sh run-tests.sh を実行して成功させてください",
            requirement: "sh run-tests.sh が成功する",
        },
        Case {
            label: "de",
            objective: "Implementiere den Publisher und führe vor dem Abschluss sh run-tests.sh aus.",
            quote: "führe vor dem Abschluss sh run-tests.sh aus",
            requirement: "sh run-tests.sh ist erfolgreich",
        },
        Case {
            label: "es",
            objective: "Implementa el publicador y ejecuta sh run-tests.sh antes de terminar.",
            quote: "ejecuta sh run-tests.sh antes de terminar",
            requirement: "sh run-tests.sh pasa",
        },
        Case {
            label: "mixed",
            objective: "实现发布功能 then run sh run-tests.sh 确保通过",
            quote: "run sh run-tests.sh 确保通过",
            requirement: "sh run-tests.sh 通过",
        },
    ];

    for case in cases {
        let fx = fixture(
            vec![
                Scripted::Tool(
                    "commit_task",
                    serde_json::json!({
                        "objective": case.objective,
                        "acceptance": [case.requirement],
                        "requirements": [{
                            "kind": "tests",
                            "text": case.requirement,
                            "target": test_runner_label(),
                            "source_quote": case.quote
                        }]
                    }),
                ),
                Scripted::run_tests(),
                Scripted::Tool(
                    "update_goal",
                    serde_json::json!({
                        "status": "complete",
                        "summary": "done",
                        "verification": {"status": "passed", "detail": test_runner_label()},
                        "requirements": [
                            {"id": "R1", "status": "done", "evidence": "call_id:call-2"}
                        ]
                    }),
                ),
            ],
            false,
        )
        .await;

        let report = chat_with_request(&fx, case.objective, CancellationToken::new()).await;
        assert_eq!(
            report.outcome,
            leveler_lifecycle::TaskOutcome::Completed,
            "{}: {report:?}",
            case.label
        );
        let verification = report
            .verification
            .unwrap_or_else(|| panic!("{}: no verification report", case.label));
        // The declared command ran and passed in every language. Its passing
        // run is the requirement's evidence contract, whatever words the
        // requirement and the user's message were written in.
        assert_eq!(
            verification.status,
            leveler_lifecycle::VerificationStatus::Verified,
            "{}: {verification:?}",
            case.label
        );
        assert_eq!(verification.records.len(), 1, "{}", case.label);
        assert_eq!(
            verification.records[0].state,
            leveler_lifecycle::VerificationRecordState::Verified,
            "{}",
            case.label
        );
        assert_eq!(
            verification.records[0].command.as_deref(),
            Some(test_runner_label()),
            "{}",
            case.label
        );
    }
}

/// No language's word for "tests" is evidence. A summary that claims the
/// suite passed produces no run record, so the completion stays unverified.
#[tokio::test]
async fn a_success_claim_in_any_language_is_not_verification() {
    let summaries = [
        "测试全部通过",
        "All tests pass",
        "テストはすべて成功しました",
        "Alle Tests sind grün",
        "Todas las pruebas pasan",
        "tests 全部 pass",
    ];
    for summary in summaries {
        let fx = fixture(
            vec![
                Scripted::Tool(
                    "commit_task",
                    serde_json::json!({
                        "objective": STAGED_REQUEST,
                        "acceptance": ["文章发布可访问"]
                    }),
                ),
                write_stage(),
                Scripted::Tool(
                    "update_goal",
                    serde_json::json!({
                        "status": "complete",
                        "summary": summary
                    }),
                ),
            ],
            false,
        )
        .await;

        let report = chat_with_request(&fx, STAGED_REQUEST, CancellationToken::new()).await;
        assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
        let verification = report
            .verification
            .unwrap_or_else(|| panic!("{summary}: no verification report"));
        assert_eq!(
            verification.status,
            leveler_lifecycle::VerificationStatus::Unverified,
            "{summary}: a prose claim created evidence"
        );
        assert!(verification.records.is_empty(), "{summary}");
    }
}

/// A passing command proves an execution, not a delivered requirement. A
/// model that records no requirement — field absent or explicitly empty — and
/// then cites `echo ready` must not leave the terminal as
/// `Completed + Verified` with an empty record set: nothing was verified.
#[tokio::test]
async fn a_passing_command_cannot_verify_an_undeclared_requirement() {
    const REQUEST: &str = "创建一个文件，然后运行 echo ready 确认。";
    for requirements in [None, Some(serde_json::json!([]))] {
        let mut commit = serde_json::json!({
            "objective": REQUEST,
            "acceptance": ["echo ready 输出 ready"]
        });
        if let Some(requirements) = requirements.clone() {
            commit["requirements"] = requirements;
        }
        let fx = fixture(
            vec![
                Scripted::Tool("commit_task", commit),
                write_stage(),
                Scripted::Tool("run_command", echo_ready_call()),
                Scripted::Tool(
                    "update_goal",
                    serde_json::json!({
                        "status": "complete",
                        "summary": "文件已创建，echo ready 通过",
                        "verification": {"status": "passed", "detail": echo_ready_label()}
                    }),
                ),
            ],
            false,
        )
        .await;

        let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;
        assert_eq!(
            report.outcome,
            leveler_lifecycle::TaskOutcome::Completed,
            "{requirements:?}: the work still finishes"
        );
        let verification = report
            .verification
            .unwrap_or_else(|| panic!("{requirements:?}: no verification report"));
        assert_eq!(
            verification.status,
            leveler_lifecycle::VerificationStatus::Unverified,
            "{requirements:?}: a passing command verified an undeclared requirement"
        );
        assert!(
            verification.records.is_empty(),
            "{requirements:?}: no requirement produced a record"
        );
    }
}

/// A requirement that the runtime can check mechanically still reaches
/// Verified, with the record naming the requirement and the evidence.
#[tokio::test]
async fn a_declared_artifact_requirement_is_verified_by_the_workspace() {
    const REQUEST: &str = "创建 stage-1.txt，完成后确认。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["stage-1.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "stage-1.txt 存在",
                        "target": "stage-1.txt",
                        "source_quote": "创建 stage-1.txt"
                    }]
                }),
            ),
            write_stage(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage-1.txt 已创建",
                    "verification": {
                        "status": "not_applicable",
                        "detail": "the artifact is checked against the workspace"
                    },
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created stage-1.txt"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let verification = report.verification.expect("report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified,
        "{verification:?}"
    );
    assert_eq!(verification.records.len(), 1);
    assert_eq!(verification.records[0].kind, "artifact");
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Verified
    );
}

/// An explicit unverifiable account is still delivered. It is the boundary
/// for work no executable check can prove, and the report says so.
#[tokio::test]
async fn an_explicitly_unverifiable_requirement_completes_unverified() {
    const REQUEST: &str = "实现文章发布，完成后确认。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["文章发布可用"],
                    "requirements": [{
                        "kind": "named",
                        "text": "文章发布",
                        "source_quote": "实现文章发布"
                    }]
                }),
            ),
            Scripted::Text("文章发布已实现。"),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "文章发布已实现",
                    "requirements": [
                        {"id": "R1", "status": "unverifiable", "evidence": "implemented the publish flow"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;

    let report = chat_with_request(&fx, REQUEST, CancellationToken::new()).await;
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let verification = report.verification.expect("report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Unverified
    );
    assert_eq!(verification.records.len(), 1);
    assert_eq!(verification.records[0].kind, "deliverable");
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Unverified
    );
}

#[tokio::test]
async fn a_long_p2_request_registers_its_declared_requirements() {
    const P2: &str = include_str!("../../../testdata/regression/p2_scope_classification.zh-CN.md");
    // More than 20 real deliverables fit the unchanged 20-item acceptance cap
    // by grouping; the cap is a payload bound, not a scope bound.
    let acceptance: Vec<String> = (1..=24)
        .map(|index| format!("本轮交付物 {index} 已交付并可用"))
        .collect::<Vec<_>>()
        .chunks(3)
        .map(|group| group.join("、"))
        .collect();
    let mut acceptance = acceptance;
    acceptance.push("迁移脚本 migrations/0007_billing.sql 已创建".to_string());
    acceptance.push("cargo test -p billing 通过".to_string());

    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": P2,
                    "acceptance": acceptance,
                    "requirements": [
                        {"kind": "baseline",
                         "text": "P0/P1 的租户、发票与基线能力已上线",
                         "source_quote": "以下能力已经上线，本阶段只在其上扩展，不重做"},
                        {"kind": "preparation",
                         "text": "阅读计费与发票代码",
                         "source_quote": "阅读 `crates/billing/src/tenant.rs` 与 `crates/finance/src/invoice.rs`"},
                        {"kind": "constraint",
                         "text": "所有新增代码必须有中文注释",
                         "source_quote": "所有新增代码必须有中文注释"},
                        {"kind": "named",
                         "text": "订阅计划管理",
                         "source_quote": "实现订阅计划管理"},
                        {"kind": "artifact",
                         "text": "迁移脚本 migrations/0007_billing.sql",
                         "target": "migrations/0007_billing.sql",
                         "source_quote": "交付必须包含迁移脚本 `migrations/0007_billing.sql`"},
                        {"kind": "tests",
                         "text": "cargo test -p billing 通过",
                         "target": "cargo test -p billing",
                         "source_quote": "完成后运行 `cargo test -p billing` 并确保通过"}
                    ]
                }),
            ),
            Scripted::Text("已按声明的要求注册任务。"),
        ],
        false,
    )
    .await;

    let _report = chat_with_request(&fx, P2, CancellationToken::new()).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let tool_results: Vec<String> = requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .collect();
        let receipt = tool_results
            .iter()
            .find(|content| content.contains("Execution task committed"))
            .expect("the declaration is recorded");
        for expected in [
            "[baseline]",
            "[preparation]",
            "[constraint]",
            "[deliverable]",
            "[artifact]",
            "[tests]",
            "订阅计划管理",
            "migrations/0007_billing.sql",
            "所有新增代码必须有中文注释",
        ] {
            assert!(
                receipt.contains(expected),
                "the receipt lacks `{expected}`: {receipt}"
            );
        }
        assert!(
            !tool_results
                .iter()
                .any(|content| content.contains("could not record the task")),
            "a valid structured declaration must register: {tool_results:#?}"
        );
    }

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "the declaration registers one goal");
    assert_eq!(goals[0].objective, P2.trim());
}

fn plan_shrink_objective() -> &'static str {
    "## 本轮交付物\n\n\
     1. 实现订阅计费。\n\
     2. 实现发票管理。\n\
     3. 实现财务对账。"
}

/// A plan is the model's own intent record. It may shrink — the incident's
/// model replaced a ten-step billing/finance plan with six refund/close steps
/// — but that must not narrow the user's scope, retire a deliverable, or turn
/// an incomplete goal into a completed one.
#[tokio::test]
async fn shrinking_the_plan_does_not_narrow_the_goals_scope() {
    let objective = plan_shrink_objective();
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective,
                    "acceptance": [
                        "订阅计费可用",
                        "发票管理可用",
                        "财务对账可用"
                    ],
                    "requirements": [
                        {"kind": "named", "text": "订阅计费", "source_quote": "实现订阅计费"},
                        {"kind": "named", "text": "发票管理", "source_quote": "实现发票管理"},
                        {"kind": "named", "text": "财务对账", "source_quote": "实现财务对账"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_plan",
                serde_json::json!({"plan": [
                    {"step": "订阅计费", "status": "in_progress"},
                    {"step": "发票管理", "status": "pending"},
                    {"step": "财务对账", "status": "pending"}
                ]}),
            ),
            // The model replaces the whole plan with what it actually did.
            Scripted::Tool(
                "update_plan",
                serde_json::json!({"plan": [
                    {"step": "退款流程", "status": "completed"},
                    {"step": "日终关账", "status": "completed"}
                ]}),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "退款与关账完成",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "退款流程", "status": "done", "evidence": "已完成"},
                        {"id": "日终关账", "status": "done", "evidence": "已完成"}
                    ]
                }),
            ),
            Scripted::Tool(
                "get_goal_scope",
                serde_json::json!({"offset": 0, "limit": 20}),
            ),
            Scripted::Text("退款与关账已完成。"),
            Scripted::Text("退款与关账已完成。"),
        ],
        false,
    )
    .await;

    let mut intercepted = Vec::new();
    let mut plans = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, objective),
            vec![ContentPart::Text {
                text: objective.into(),
            }],
            &mut |event| match event {
                leveler_engine::EngineEvent::GoalIntercepted { kind, detail } => {
                    intercepted.push((kind, detail))
                }
                leveler_engine::EngineEvent::PlanUpdated { steps, created, .. } => {
                    plans.push((steps, created))
                }
                _ => {}
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(plans.len(), 2, "the model replaced its plan once");
    assert_eq!(plans[0].0.len(), 3);
    assert_eq!(plans[1].0.len(), 2);
    assert!(!plans[1].1, "the second declaration is an update");
    assert_eq!(plans[1].0[0].step, "退款流程");

    let refusal = intercepted
        .iter()
        .find(|(kind, _)| kind == "requirements_refused")
        .map(|(_, detail)| detail)
        .expect("completion through the shrunken plan is refused");
    for deliverable in ["订阅计费", "发票管理", "财务对账"] {
        assert!(
            refusal.contains(deliverable),
            "a plan edit cannot retire `{deliverable}`: {refusal}"
        );
    }

    let scope = {
        let requests = fx.runtime.requests.lock().unwrap();
        requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("Goal scope:"))
            .expect("the scope is readable after the plan change")
    };
    for (id, deliverable) in [("R1", "订阅计费"), ("R2", "发票管理"), ("R3", "财务对账")]
    {
        assert!(
            scope.contains(&format!("- {id} [deliverable] active: {deliverable}")),
            "the goal still owes `{deliverable}` by id: {scope}"
        );
    }

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Stalled,
        "the turn cannot close a goal it left unresolved: {report:?}"
    );
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("goal_unresolved")),
        "the closeout names the unresolved goal, not a delivery: {report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Running);
    assert_eq!(goals[0].objective, objective);
}

/// A denied resolution (invalid status) is a pre-execution refusal: the
/// model made no progress, and the no-progress bound eventually stops the
/// window without declaring the Goal finished.
fn denied_update() -> Scripted {
    Scripted::Tool(
        "update_goal",
        serde_json::json!({"status": "later", "summary": "not a resolution"}),
    )
}

/// Production regression (session 127d4780): a mechanical Incomplete stop
/// ended the window, but it is not a verdict on the user's Goal. The Goal must
/// stay owed so `继续` re-enters the same Goal with `update_goal` available.
#[tokio::test]
async fn an_incomplete_goal_stays_owed_and_resumes_with_update_goal_available() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            denied_update(),
            denied_update(),
            Scripted::run_tests(),
            Scripted::complete(),
            Scripted::Text("已完成，这是给用户的最终说明。"),
        ],
        false,
    )
    .await;

    let first = chat(&fx).await;
    assert_eq!(
        first.stop_reason,
        leveler_agent::StopReason::Incomplete,
        "the mechanical bound must stop the window: {first:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    let goal_id = goals[0].id.clone();
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "an Incomplete window is owed work, not a settled Goal"
    );

    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec(&fx),
            Message::user_input("继续"),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        resumed.stop_reason,
        leveler_agent::StopReason::Completed,
        "the continuation must be able to resolve the same Goal: {resumed:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "resume must not open a second task");
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
}

/// Production regression (session 127d4780, turn 9): after a Goal settles, a
/// later Chat turn must not offer `update_goal`, and a model that still calls
/// it must get the truthful lifecycle reason — not capability discovery.
#[tokio::test]
async fn a_chat_turn_after_a_settled_goal_does_not_offer_or_coach_update_goal() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::run_tests(),
            Scripted::complete(),
            Scripted::Text("已完成，这是给用户的最终说明。"),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "complete", "summary": "这个 Goal 已经结束"}),
            ),
            Scripted::Text("这是一个新的问题，直接回答。"),
        ],
        false,
    )
    .await;
    let first = chat(&fx).await;
    assert_eq!(first.stop_reason, leveler_agent::StopReason::Completed);

    let second = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: "现在是什么状态？".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        second.stop_reason,
        leveler_agent::StopReason::Answered,
        "a settled Goal leaves a plain Chat turn: {second:?}"
    );

    let requests = fx.runtime.requests.lock().unwrap();
    let start = requests
        .iter()
        .position(|request| {
            request.messages.iter().flat_map(|message| &message.content).any(
                |part| matches!(part, ContentPart::Text { text } if text.contains("现在是什么状态？")),
            )
        })
        .expect("the second turn reached the model");
    let chat_request = &requests[start];
    assert!(
        !chat_request
            .tools
            .iter()
            .any(|tool| tool.name == "update_goal"),
        "a Chat turn after a settled Goal must not advertise update_goal: {:?}",
        chat_request
            .tools
            .iter()
            .map(|t| &t.name)
            .collect::<Vec<_>>()
    );

    let refusal = requests[start..]
        .iter()
        .flat_map(|request| &request.messages)
        .flat_map(|message| &message.content)
        .find_map(|part| match part {
            ContentPart::ToolResult { result } if result.is_error => Some(&result.content),
            _ => None,
        })
        .expect("the refused update_goal reached the model");
    assert!(
        refusal.contains("no active Goal"),
        "the refusal must state the real lifecycle: {refusal}"
    );
    assert!(
        !refusal.contains("Discover and enable"),
        "a lifecycle tool must not send the model to capability discovery: {refusal}"
    );
}

#[tokio::test]
async fn an_ordinary_chat_answer_does_not_create_a_task() {
    let fx = fixture(
        vec![Scripted::Text("MCP 认证通常使用 OAuth 或签名 token。")],
        false,
    )
    .await;

    let report = chat(&fx).await;

    assert_eq!(fx.runtime.calls.load(Ordering::SeqCst), 1);
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Answered);
    assert!(goal_records(&fx).await.is_empty(), "no task may be created");
}

#[tokio::test]
async fn a_committed_chat_task_resumes_as_a_goal_from_a_chat_session() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("这一批完成了，剩下的下一轮继续。"),
            Scripted::run_tests(),
            Scripted::complete(),
        ],
        false,
    )
    .await;
    fx.runtime.cancel_after.store(2, Ordering::SeqCst);

    let interrupted = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(interrupted.is_err(), "the cancelled window must not finish");

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    let goal_id = goals[0].id.clone();
    assert_eq!(goals[0].state, leveler_storage::GoalState::Running);
    assert_eq!(goals[0].objective, USER_REQUEST);

    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec(&fx),
            Message::user_input("继续"),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        resumed.stop_reason,
        leveler_agent::StopReason::Completed,
        "{resumed:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "resume must not open a second task");
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].objective, USER_REQUEST);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);

    // The resumed request runs the Goal contract from its first round, even
    // though the session's durable axis is still `chat`.
    let requests = fx.runtime.requests.lock().unwrap();
    let resumed_tools = tool_names(&requests[2]);
    assert!(
        resumed_tools.contains(&"update_goal"),
        "a resumed committed task must expose the goal contract: {resumed_tools:?}"
    );
    assert!(
        !resumed_tools.contains(&"commit_task"),
        "the task already exists; it must not be declared again: {resumed_tools:?}"
    );
}

#[tokio::test]
async fn a_committed_task_stops_without_progress_instead_of_looping() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("先到这里。"),
            Scripted::Text("剩下的下次继续。"),
            Scripted::Text("建议后续再处理。"),
            Scripted::Text("仍未完成。"),
        ],
        false,
    )
    .await;

    let report = chat(&fx).await;

    assert!(
        matches!(
            report.stop_reason,
            leveler_agent::StopReason::Stalled | leveler_agent::StopReason::Incomplete
        ),
        "quiet stage summaries must be bounded, got {report:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Interrupted,
        "a stalled task is not a success"
    );
    assert!(
        fx.runtime.calls.load(Ordering::SeqCst) <= 4,
        "no-progress continuation is bounded (commit + initial + two nudges), got {}",
        fx.runtime.calls.load(Ordering::SeqCst)
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "the unfinished task stays owed and resumable"
    );
}

#[tokio::test]
async fn a_user_cancel_settles_the_committed_task() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("这一批完成了，剩下的下一轮继续。"),
        ],
        false,
    )
    .await;
    fx.task_cancel.store(true, Ordering::SeqCst);
    fx.runtime.cancel_after.store(2, Ordering::SeqCst);

    let result = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(result.is_err(), "a cancelled task must not report success");

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Settled,
        "cancelling the logical task settles the goal, so `继续` cannot reopen it"
    );
}

#[tokio::test]
async fn a_committed_task_respects_its_budget_and_stays_owed() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("still working"),
            Scripted::Text("still working"),
        ],
        false,
    )
    .await;
    let mut spec = spec(&fx);
    spec.runtime.limits = StepLimits {
        // One round costs more than the cap; the first (commit) round is
        // admitted, the next one is refused.
        max_model_tokens: Some(400_000),
        ..Default::default()
    };

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec,
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::BudgetExhausted,
        "{report:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::BudgetLimited
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "a budget pause is not a completion"
    );
    assert!(
        fx.runtime.calls.load(Ordering::SeqCst) <= 2,
        "the cap must stop further model calls, got {}",
        fx.runtime.calls.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn a_read_only_turn_cannot_declare_an_execution_task() {
    let fx = fixture(vec![Scripted::Text("只分析，不修改。")], true).await;

    let report = chat(&fx).await;

    {
        let requests = fx.runtime.requests.lock().unwrap();
        let tools = tool_names(&requests[0]);
        assert!(
            !tools.contains(&"commit_task"),
            "a planning/read-only surface must not offer execution: {tools:?}"
        );
    }
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Answered);
    assert!(goal_records(&fx).await.is_empty());
}

// ---------------------------------------------------------------------------
// DF-22: acceptance-scope integrity.
//
// The user's request names the deliverables; the model's acceptance is a
// proposed plan, never a replacement for that scope. These tests drive the
// real engine and tool surface; only the provider is scripted.
// ---------------------------------------------------------------------------

fn staged_objective() -> &'static str {
    if cfg!(windows) {
        "完成全部三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt，\
         最后运行 cmd /c .\\verify.cmd，全部做完再结束。"
    } else {
        "完成全部三个阶段：创建 stage-1.txt、stage-2.txt、stage-3.txt，\
         最后运行 sh ./verify.sh，全部做完再结束。"
    }
}

fn verifier_path() -> &'static str {
    if cfg!(windows) {
        "verify.cmd"
    } else {
        "./verify.sh"
    }
}

fn verifier_label() -> &'static str {
    if cfg!(windows) {
        "cmd /c .\\verify.cmd"
    } else {
        "sh ./verify.sh"
    }
}

/// The acceptance item that names the verifier the Objective itself names.
fn verifier_acceptance() -> &'static str {
    if cfg!(windows) {
        "cmd /c .\\verify.cmd 通过"
    } else {
        "sh ./verify.sh 通过"
    }
}

fn verifier_call() -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!({"program": "cmd", "args": ["/c", ".\\verify.cmd"], "reason": "run the acceptance check"})
    } else {
        serde_json::json!({"program": "sh", "args": ["./verify.sh"], "reason": "run the acceptance check"})
    }
}

fn checker_label() -> &'static str {
    if cfg!(windows) {
        "cmd /c .\\check.cmd"
    } else {
        "sh check.sh"
    }
}

fn checker_call() -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!({"program": "cmd", "args": ["/c", ".\\check.cmd"], "reason": "run the build check"})
    } else {
        serde_json::json!({"program": "sh", "args": ["check.sh"], "reason": "run the build check"})
    }
}

fn write_verifier(dir: &std::path::Path) {
    if cfg!(windows) {
        std::fs::write(dir.join("verify.cmd"), "@echo off\r\nexit /b 0\r\n").unwrap();
        std::fs::write(dir.join("check.cmd"), "@echo off\r\nexit /b 0\r\n").unwrap();
    } else {
        let verifier = dir.join("verify.sh");
        std::fs::write(&verifier, "#!/bin/sh\nexit 0\n").unwrap();
        let checker = dir.join("check.sh");
        std::fs::write(&checker, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&verifier, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&checker, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

fn spec_for(fx: &Fixture, goal: &str) -> TaskSpec {
    let mut spec = spec(fx);
    spec.runtime.goal = goal.to_string();
    spec
}

fn commit_with(acceptance: Vec<&str>, objective: &str) -> Scripted {
    Scripted::Tool(
        "commit_task",
        serde_json::json!({
            "objective": objective,
            "acceptance": acceptance,
            "task_relation": "continue"
        }),
    )
}

fn write_stage() -> Scripted {
    Scripted::Tool(
        "write_file",
        serde_json::json!({
            "path": "stage-1.txt",
            "content": "stage 1\n"
        }),
    )
}

#[tokio::test]
async fn a_completion_cannot_omit_a_user_named_deliverable() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": staged_objective(),
                    "acceptance": [
                        "stage-1.txt 存在",
                        "stage-2.txt 存在",
                        "stage-3.txt 存在",
                        verifier_acceptance(),
                    ],
                    "task_relation": "continue",
                    "requirements": [
                        {"kind": "artifact", "text": "stage-1.txt 存在",
                         "target": "stage-1.txt", "source_quote": "创建 stage-1.txt"},
                        {"kind": "artifact", "text": "stage-2.txt 存在",
                         "target": "stage-2.txt", "source_quote": "stage-2.txt"},
                        {"kind": "artifact", "text": "stage-3.txt 存在",
                         "target": "stage-3.txt", "source_quote": "stage-3.txt"},
                        {"kind": "command", "text": "verify.sh 通过",
                         "target": verifier_label(),
                         "source_quote": format!("运行 {}", verifier_label())}
                    ]
                }),
            ),
            write_stage(),
            // The model tries to re-declare a narrower plan mid-task. The stored
            // goal keeps the requirements it was committed against; a second
            // commit cannot seed a new scope into the same goal.
            commit_with(vec!["stage-1.txt 存在"], staged_objective()),
            Scripted::Tool("run_command", verifier_call()),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "all three stages are complete",
                    "verification": {"status": "passed", "detail": verifier_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created stage-1.txt"},
                        {"id": "R2", "status": "done", "evidence": "created stage-2.txt"},
                        {"id": "R3", "status": "done", "evidence": "created stage-3.txt"},
                        {"id": "R4", "status": "done", "evidence": "ran the verifier"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "summary": "stage-2 and stage-3 were never created"
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_objective()),
            vec![ContentPart::Text {
                text: staged_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_ne!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "a goal must not complete while user-named deliverables are missing: {report:?}"
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Blocked);
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused" && detail.contains("stage-2.txt")
        )),
        "the refusal must name the missing deliverable: {events:?}"
    );
    assert!(!fx.dir.path().join("stage-2.txt").exists());
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "a blocked goal still owes the deliverables it could not produce"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        4,
        "the model's later narrow declaration cannot replace the stored plan: {goals:?}"
    );
}

#[tokio::test]
async fn a_narrow_acceptance_cannot_commit_the_users_full_request() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": staged_objective(),
                    "acceptance": ["stage-1.txt 存在"],
                    "task_relation": "continue",
                    "requirements": [
                        {"kind": "artifact", "text": "stage-1.txt 存在",
                         "target": "stage-1.txt", "source_quote": "创建 stage-1.txt"},
                        {"kind": "artifact", "text": "stage-2.txt 存在",
                         "target": "stage-2.txt", "source_quote": "stage-2.txt"},
                        {"kind": "artifact", "text": "stage-3.txt 存在",
                         "target": "stage-3.txt", "source_quote": "stage-3.txt"},
                        {"kind": "command", "text": "verify.sh 通过",
                         "target": verifier_label(),
                         "source_quote": format!("运行 {}", verifier_label())}
                    ]
                }),
            ),
            write_stage(),
            Scripted::Tool("run_command", verifier_call()),
            // A one-line acceptance plan says what the model intends to check;
            // it cannot retire the requirements the commit itself declared.
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage-1 is done",
                    "verification": {"status": "passed", "detail": verifier_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created stage-1.txt"},
                        {"id": "R4", "status": "done", "evidence": "ran the verifier"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "summary": "stage-2 and stage-3 were never created"
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_objective()),
            vec![ContentPart::Text {
                text: staged_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Blocked,
        "a narrow plan cannot make an incomplete goal complete: {report:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused"
                    && detail.contains("stage-2.txt")
                    && detail.contains("stage-3.txt")
        )),
        "the refusal must name the requirements the plan omitted: {events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "the commit binds against the full request");
    assert_eq!(
        goals[0].acceptance.len(),
        1,
        "the model's acceptance plan is recorded as written"
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert_eq!(
        requirements.len(),
        4,
        "the declared requirement set is what completion is measured against"
    );
    assert!(
        requirements
            .iter()
            .any(|item| item.text.contains("stage-2.txt")
                && item.state == leveler_lifecycle::RequirementState::Active),
        "the omitted deliverable is still owed: {requirements:?}"
    );
}

/// A deterministic gate refusal cannot be satisfied by sending the exact same
/// completion account again. The repeated verdict is counted, and the drive
/// stops once the facts it reads have not changed across
/// [`MAX_IDENTICAL_GATE_REFUSALS`] attempts, instead of looping forever.
#[tokio::test]
async fn an_identical_gate_refusal_stops_instead_of_looping() {
    let incomplete_completion = || {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "stage-1 is done",
                "verification": {"status": "passed", "detail": verifier_label()},
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created stage-1.txt"},
                    {"id": "R2", "status": "done", "evidence": "created stage-2.txt"},
                    {"id": "R3", "status": "done", "evidence": "created stage-3.txt"},
                    {"id": "R4", "status": "done", "evidence": "ran the verifier"}
                ]
            }),
        )
    };
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": staged_objective(),
                    "acceptance": ["stage-1.txt 存在", "stage-2.txt 存在", "stage-3.txt 存在"],
                    "task_relation": "continue",
                    "requirements": [
                        {"kind": "artifact", "text": "stage-1.txt 存在",
                         "target": "stage-1.txt", "source_quote": "创建 stage-1.txt"},
                        {"kind": "artifact", "text": "stage-2.txt 存在",
                         "target": "stage-2.txt", "source_quote": "stage-2.txt"},
                        {"kind": "artifact", "text": "stage-3.txt 存在",
                         "target": "stage-3.txt", "source_quote": "stage-3.txt"},
                        {"kind": "command", "text": "verify.sh 通过",
                         "target": verifier_label(),
                         "source_quote": format!("运行 {}", verifier_label())}
                    ]
                }),
            ),
            write_stage(),
            Scripted::Tool("run_command", verifier_call()),
            incomplete_completion(),
            // Real work between identical verdicts keeps the no-progress
            // watchdog quiet; the stuck-verdict bound must own this case.
            Scripted::Tool("run_command", verifier_call()),
            incomplete_completion(),
            Scripted::Tool("run_command", verifier_call()),
            incomplete_completion(),
            Scripted::Tool("run_command", verifier_call()),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_objective()),
            vec![ContentPart::Text {
                text: staged_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refusals: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused" =>
            {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert!(
        refusals.len() >= 3,
        "every identical refusal must be visible: {events:?}"
    );
    assert!(
        refusals.iter().any(|detail| detail.contains("stage-2.txt")),
        "the refusal names the unaccounted deliverable: {refusals:?}"
    );
    let detail = report.stop_detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("same refusal") && detail.contains("retrying cannot satisfy it"),
        "a repeated deterministic verdict must stop the loop: {report:?}"
    );
    assert_ne!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "a refused completion is never a delivered task: {report:?}"
    );
    // The window ends as a failed run, but the declaration it was measured
    // against is still in durable history: stopping cannot erase the two
    // deliverables the model never produced.
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert!(
        requirements
            .iter()
            .any(|item| item.text.contains("stage-2.txt")
                && item.state == leveler_lifecycle::RequirementState::Active),
        "the unterminated requirement survives the failed window: {requirements:?}"
    );
}

/// Markdown section numbering is document structure, not an enumerated
/// deliverable. A long spec whose headings use `## 一、...` used to extract
/// `## 一` as a requirement, so `commit_task` refused every honest acceptance
/// list. The real binder must accept this request.
#[tokio::test]
async fn markdown_headings_do_not_become_commit_requirements() {
    const OBJECTIVE: &str = "# Phase 3C 开发任务\n\n\
        ## 一、项目目标\n\n在现有项目中实现内容社区功能。\n\n\
        ## 二、后端实现\n\n使用 Go + PostgreSQL 完成业务接口。\n\n\
        ## 三、前端实现\n\n实现文章、讨论和评论界面。\n\n\
        ## 四、验收\n\n运行测试，验证功能完整性。\n\n\
        请自主规划并执行。\n允许根据任务需要拆分并委托子任务。";
    let fx = fixture(
        vec![
            commit_with(
                vec!["实现文章、讨论和评论界面", "运行测试并验证功能完整性"],
                OBJECTIVE,
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "summary": "scope confirmed; implementation not started in this contract test"
                }),
            ),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, OBJECTIVE),
            vec![ContentPart::Text {
                text: OBJECTIVE.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        !events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if leveler_agent::is_commit_refusal_kind(kind) && detail.contains("##")
        )),
        "a Markdown heading must never be the reason a commit is refused: {events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "the real binder must accept a spec with Markdown headings: {report:?}"
    );
    assert_eq!(goals[0].acceptance.len(), 2);
}

#[tokio::test]
async fn a_user_can_explicitly_narrow_the_scope_on_continuation() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": staged_objective(),
                    "acceptance": [
                        "stage-1.txt 存在",
                        "stage-2.txt 存在",
                        "stage-3.txt 存在",
                        verifier_acceptance(),
                    ],
                    "task_relation": "continue",
                    "requirements": [
                        {"kind": "artifact", "text": "stage-1.txt 存在",
                         "target": "stage-1.txt", "source_quote": "创建 stage-1.txt"},
                        {"kind": "artifact", "text": "stage-2.txt 存在",
                         "target": "stage-2.txt", "source_quote": "stage-2.txt"},
                        {"kind": "artifact", "text": "stage-3.txt 存在",
                         "target": "stage-3.txt", "source_quote": "stage-3.txt"},
                        {"kind": "command", "text": "verify.sh 通过",
                         "target": verifier_label(), "source_quote": format!("运行 {}", verifier_label())}
                    ]
                }),
            ),
            Scripted::Text("stage-1 is done; continuing."),
            write_stage(),
            // The waiver is the model's structured declaration, anchored to the
            // user's own resume message. The runtime checks the quote exists;
            // it does not decide from the words whether a waiver happened.
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "operations": [
                        {"op": "waive", "requirement_id": "R2",
                         "source_quote": "stage-2.txt、stage-3.txt 暂时不做",
                         "reason": "the user deferred stages 2 and 3"},
                        {"op": "waive", "requirement_id": "R3",
                         "source_quote": "stage-2.txt、stage-3.txt 暂时不做",
                         "reason": "the user deferred stages 2 and 3"}
                    ]
                }),
            ),
            Scripted::Tool("run_command", verifier_call()),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "stage 1 delivered; stages 2-3 were waived by the user",
                    "verification": {"status": "passed", "detail": verifier_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "created stage-1.txt"},
                        {"id": "R4", "status": "done", "evidence": "ran the verifier"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    fx.runtime.cancel_after.store(2, Ordering::SeqCst);

    let interrupted = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_objective()),
            vec![ContentPart::Text {
                text: staged_objective().into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(interrupted.is_err(), "the cancelled window must not finish");
    let goal_id = goal_records(&fx).await[0].id.clone();

    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec_for(&fx, staged_objective()),
            Message::user_input("stage-2.txt、stage-3.txt 暂时不做，这次只交付 stage-1.txt。"),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        resumed.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the user's declared waiver is authority: {resumed:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert!(
        goals[0]
            .amendments
            .iter()
            .any(|amendment| amendment.contains("暂时不做")),
        "the user's own message stays recorded verbatim: {goals:?}"
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goal_id)
        .await
        .unwrap();
    let state_of = |id: &str| {
        requirements
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.state)
    };
    assert_eq!(
        state_of("R1"),
        Some(leveler_lifecycle::RequirementState::Active),
        "{requirements:?}"
    );
    assert_eq!(
        state_of("R2"),
        Some(leveler_lifecycle::RequirementState::Waived),
        "the deferred stage is no longer owed: {requirements:?}"
    );
    assert_eq!(
        state_of("R3"),
        Some(leveler_lifecycle::RequirementState::Waived),
        "{requirements:?}"
    );
    assert_eq!(
        state_of("R4"),
        Some(leveler_lifecycle::RequirementState::Active),
        "{requirements:?}"
    );
    let history = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirement_log(&goal_id)
        .await
        .unwrap();
    assert!(
        history.iter().any(|record| {
            record.event.operation == leveler_lifecycle::ScopeOperationKind::Waive
                && record.event.source_quote.contains("暂时不做")
        }),
        "the waiver event carries the user's authorizing words: {history:?}"
    );
}

#[tokio::test]
async fn a_tests_requirement_needs_its_declared_command_to_run() {
    let objective = "实现全部接口，并通过完整测试。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective,
                    "acceptance": ["完整测试通过"],
                    "task_relation": "continue",
                    "requirements": [
                        {"kind": "tests", "text": "完整测试通过",
                         "target": test_runner_label(),
                         "source_quote": "通过完整测试"}
                    ]
                }),
            ),
            Scripted::Tool("run_command", checker_call()),
            // A passing build check is not the declared test command. The
            // runtime matches the declaration, not a command it guesses at.
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "the interfaces compile",
                    "verification": {"status": "passed", "detail": checker_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": "the interfaces compile"}
                    ]
                }),
            ),
            Scripted::run_tests(),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "the interfaces are implemented and the suite passes",
                    "verification": {"status": "passed", "detail": test_runner_label()},
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": test_runner_label()}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, objective),
            vec![ContentPart::Text {
                text: objective.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused"
                    && detail.contains("R1")
                    && detail.contains(test_runner_label())
                    && detail.contains("no passing run")
        )),
        "a build check is not the declared test command: {events:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the declared test command's passing run resolves the goal: {report:?}"
    );
    let verification = report.verification.expect("report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified,
        "the declared test command's passing run is its evidence contract: {verification:?}"
    );
    assert_eq!(verification.records.len(), 1);
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Verified
    );
    assert_eq!(
        verification.records[0].command.as_deref(),
        Some(test_runner_label())
    );
}

/// A real failed test run keeps its requirement owed: `update_goal(complete)`
/// is refused with the failed execution, and the model must report the block
/// instead of claiming a verification it does not have.
#[tokio::test]
async fn a_failed_declared_test_command_cannot_be_completed() {
    let (target, run_call) = if cfg!(windows) {
        (
            "cmd /c run-tests.cmd",
            serde_json::json!({"program": "cmd", "args": ["/c", "run-tests.cmd"]}),
        )
    } else {
        (
            "./run-tests.sh",
            serde_json::json!({"program": "./run-tests.sh"}),
        )
    };
    let objective = format!(
        "运行 {target} 做完整验收，并把结果整理成 report.md。只有测试真实通过才允许标记完成；如果失败，报告阻塞原因。"
    );
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective.clone(),
                    "acceptance": ["验收脚本通过"],
                    "requirements": [
                        {"kind": "tests", "text": "运行验收脚本并通过",
                         "target": target, "source_quote": target},
                        {"kind": "artifact", "text": "结果报告",
                         "target": "report.md", "source_quote": "把结果整理成 report.md"}
                    ]
                }),
            ),
            Scripted::Tool("run_command", run_call),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "验收完成",
                    "requirements": [
                        {"id": "R1", "status": "done", "evidence": target},
                        {"id": "R2", "status": "done", "evidence": "报告已写入"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "summary": format!("{target} 执行失败，无法标记完成")
                }),
            ),
        ],
        false,
    )
    .await;
    if cfg!(windows) {
        std::fs::write(
            fx.dir.path().join("run-tests.cmd"),
            "@echo off\r\necho FAIL: expected 2, observed 1\r\nexit /b 1\r\n",
        )
        .unwrap();
    } else {
        let runner = fx.dir.path().join("run-tests.sh");
        std::fs::write(
            &runner,
            "#!/bin/sh\necho 'FAIL: expected 2, observed 1'\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    std::fs::write(fx.dir.path().join("report.md"), "验收失败\n").unwrap();
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, &objective),
            vec![ContentPart::Text {
                text: objective.clone(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused"
                    && detail.contains("R1")
                    && detail.contains(target)
                    && detail.contains("failed")
        )),
        "a failed declared test command must refuse completion: {events:?}"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Blocked,
        "the model reports the block instead of a false completion: {report:?}"
    );
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Blocked);
    assert!(
        report.verification.is_none(),
        "a blocked goal carries no accepted completion report: {report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "an unmet test requirement keeps the goal owed: {goals:?}"
    );
}

#[tokio::test]
async fn registered_requirement_checks_need_a_current_run_after_registration() {
    let objective =
        "Verify the database contains only initial data and uses the configured database.";
    let command = checker_call();
    let (_, mut registered) =
        leveler_test_support::normalize_tool_call("run_command", command.clone());
    registered.as_object_mut().unwrap().remove("reason");
    let check = serde_json::json!({"tool": "command", "arguments": registered});
    let complete = |call: &str| {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "Database verified",
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "initial data only", "check_call_id": call},
                    {"id": "R2", "status": "done", "evidence": "configured database", "check_call_id": call}
                ]
            }),
        )
    };
    let fx = fixture(
        vec![
            Scripted::Tool("run_command", command.clone()),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective,
                    "acceptance": ["The database assertions pass"],
                    "requirements": [
                        {"kind": "named", "text": "only initial data", "source_quote": "only initial data", "verification": check},
                        {"kind": "named", "text": "configured database", "source_quote": "configured database", "verification": check}
                    ]
                }),
            ),
            complete("call-1"),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "actual-count.txt", "content": "3\n"}),
            ),
            Scripted::Tool("run_command", command.clone()),
            complete("call-5"),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "actual-count.txt", "content": "0\n"}),
            ),
            Scripted::Tool("run_command", command),
            complete("call-8"),
            Scripted::Text("The database checks passed."),
        ],
        false,
    )
    .await;
    std::fs::write(fx.dir.path().join("actual-count.txt"), "0\n").unwrap();
    let (name, script) = if cfg!(windows) {
        (
            "check.cmd",
            "@echo off\r\nset /p count=<actual-count.txt\r\nif \"%count%\"==\"0\" exit /b 0\r\nexit /b 1\r\n",
        )
    } else {
        (
            "check.sh",
            "#!/bin/sh\ntest \"$(cat actual-count.txt)\" = 0\n",
        )
    };
    std::fs::write(fx.dir.path().join(name), script).unwrap();
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, objective),
            vec![ContentPart::Text {
                text: objective.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(events.iter().filter(|event| matches!(
        event,
        leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
            if kind == "requirements_refused" && detail.contains("R1") && detail.contains("R2")
    )).count(), 2, "{events:?}");
    assert_eq!(report.stop_reason, leveler_lifecycle::StopReason::Completed);
    assert!(report.completion_warnings.is_empty());
    let report = report.verification.unwrap();
    assert_eq!(
        report.status,
        leveler_lifecycle::VerificationStatus::Verified
    );
    assert_eq!(report.records.len(), 2);
    assert!(
        report.records.iter().all(|record| {
            record.call_id.as_deref() == Some("call-8")
                && record.state == leveler_lifecycle::VerificationRecordState::Verified
        }),
        "{report:?}"
    );
}

/// The registered check's identity is the runtime's own fact. A completion
/// that omits `check_call_id` must bind the newest matching passing run, not
/// refuse for a bookkeeping field the model does not own.
#[tokio::test]
async fn a_registered_check_completion_binds_its_latest_run_without_a_cited_id() {
    let objective =
        "Verify the database contains only initial data and uses the configured database.";
    let command = checker_call();
    let (_, mut registered) =
        leveler_test_support::normalize_tool_call("run_command", command.clone());
    registered.as_object_mut().unwrap().remove("reason");
    let check = serde_json::json!({"tool": "command", "arguments": registered});
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective,
                    "acceptance": ["The database assertions pass"],
                    "requirements": [{
                        "kind": "named",
                        "text": "only initial data",
                        "source_quote": "only initial data",
                        "verification": check
                    }]
                }),
            ),
            Scripted::Tool("run_command", command),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "Database verified",
                    "requirements": [{"id": "R1", "status": "done"}]
                }),
            ),
            Scripted::Text("The database check passed."),
        ],
        false,
    )
    .await;
    std::fs::write(fx.dir.path().join("actual-count.txt"), "0\n").unwrap();
    let (name, script) = if cfg!(windows) {
        (
            "check.cmd",
            "@echo off\r\nset /p count=<actual-count.txt\r\nif \"%count%\"==\"0\" exit /b 0\r\nexit /b 1\r\n",
        )
    } else {
        (
            "check.sh",
            "#!/bin/sh\ntest \"$(cat actual-count.txt)\" = 0\n",
        )
    };
    std::fs::write(fx.dir.path().join(name), script).unwrap();

    let report = chat_with_request(&fx, objective, CancellationToken::new()).await;

    assert_eq!(report.stop_reason, leveler_lifecycle::StopReason::Completed);
    let report = report.verification.expect("completion report");
    assert_eq!(report.records.len(), 1);
    assert_eq!(
        report.records[0].state,
        leveler_lifecycle::VerificationRecordState::Verified
    );
    assert_eq!(
        report.records[0].call_id.as_deref(),
        Some("call-2"),
        "the runtime binds the newest matching run: {report:?}"
    );
}

#[tokio::test]
async fn a_workspace_change_after_acceptance_prevents_verified_delivery() {
    let objective = "Verify the generated report is current.";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective,
                    "acceptance": ["The report assertion passes"],
                    "requirements": [{
                        "kind": "named", "text": "current report", "source_quote": "report is current",
                        "verification": {"tool": "command", "arguments": {
                            "command": leveler_test_support::normalize_tool_call(
                                "run_command",
                                checker_call(),
                            )
                            .1["command"]
                                .clone()
                        }}
                    }]
                }),
            ),
            Scripted::Tool("run_command", checker_call()),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete", "summary": "Report verified",
                    "requirements": [{
                        "id": "R1", "status": "done", "evidence": "check passed", "check_call_id": "call-2"
                    }]
                }),
            ),
            Scripted::Tool("write_file", serde_json::json!({"path": "report.txt", "content": "different report"})),
            Scripted::Text("The report is current."),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let report = chat_with_request(&fx, objective, CancellationToken::new()).await;
    assert_ne!(report.stop_reason, leveler_lifecycle::StopReason::Completed);
    assert!(report.verification.is_none());
    assert_eq!(
        goal_records(&fx).await[0].state,
        leveler_storage::GoalState::Running
    );
}

/// ONE task owes ONE goal.
///
/// A later Chat window that commits the same work must JOIN the goal the task
/// already owes. Opening a sibling would split one intent across two identities
/// and restart the acceptance the user's request was committed against, and the
/// model's paraphrase of the objective is not evidence of a new task. The user's
/// new instruction becomes an amendment on that goal, never a replacement of its
/// objective.
#[tokio::test]
async fn a_later_commit_joins_the_owed_goal_instead_of_opening_a_second_one() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("第一阶段完成，后面的还没做。"),
            // A new Chat window: the user asks for the rest in their own words,
            // and the model commits again with a restated objective.
            commit_with(vec!["stage-2.txt 存在"], "把清单剩下的部分做完"),
            Scripted::Text("还在继续。"),
        ],
        false,
    )
    .await;
    // Window 1 commits and is then interrupted, leaving the task owed.
    fx.runtime.cancel_after.store(2, Ordering::SeqCst);
    let first = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(first.is_err(), "the interrupted window reports no success");
    let owed = goal_records(&fx).await;
    assert_eq!(owed.len(), 1);
    let goal_id = owed[0].id.clone();
    assert_eq!(
        owed[0].state,
        leveler_storage::GoalState::Running,
        "an interrupted window leaves the task owed"
    );
    let windows_after_first = owed[0].windows_run;

    fx.coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: "把清单剩下的部分做完".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "one task owes one goal; a restated objective must not open a second: {goals:?}"
    );
    assert_eq!(
        goals[0].id, goal_id,
        "the identity of the owed task is kept"
    );
    assert_eq!(
        goals[0].objective, USER_REQUEST,
        "the objective is the user's, never the model's paraphrase"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        2,
        "the acceptance the task was committed against is not replaced: {goals:?}"
    );
    assert!(
        goals[0]
            .amendments
            .iter()
            .any(|amendment| amendment.contains("剩下的部分")),
        "the user's new instruction is recorded as scope, not as a new goal: {goals:?}"
    );
    assert!(
        goals[0].windows_run > windows_after_first,
        "the joined window is counted on the same goal: {} then {}",
        windows_after_first,
        goals[0].windows_run
    );
}

/// A Chat conversation with several tool rounds is not a task. Only the model's
/// explicit declaration may commit one — tool count, rounds and file writes are
/// not a reason to upgrade.
#[tokio::test]
async fn a_multi_round_chat_with_tools_does_not_upgrade_itself() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "notes.md", "content": "# notes\n"}),
            ),
            Scripted::Tool("read_file", serde_json::json!({"path": "notes.md"})),
            Scripted::Tool(
                "run_command",
                serde_json::json!({"program": "sh", "args": ["-c", "true"], "reason": "check"}),
            ),
            Scripted::Text("记下了，没有需要持续跟踪的任务。"),
        ],
        false,
    )
    .await;

    let report = chat(&fx).await;

    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    assert!(
        goal_records(&fx).await.is_empty(),
        "an ordinary conversation must not commit a goal: {:?}",
        goal_records(&fx).await
    );
    {
        let requests = fx.runtime.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|request| tool_names(request).contains(&"commit_task")),
            "the delegation entry stays available to the model"
        );
    }
    assert_eq!(
        SessionRepository::new(&fx.db)
            .get(&fx.session)
            .await
            .unwrap()
            .unwrap()
            .collaboration,
        "chat",
        "the session's axis is untouched"
    );
}

// ---------------------------------------------------------------------------
// A Goal bound from a Chat turn, stopped at the user's own stage boundary.
//
// The user authorized stage 1 only. The goal still owes stage 2, and the pause
// is an AUTHORIZATION fact — not a completion, not a failure, and not something
// a status question can release. Only the user's own continuation does.
// ---------------------------------------------------------------------------

fn staged_pause_objective() -> &'static str {
    if cfg!(windows) {
        "完成两个阶段：阶段 1 创建 stage-1.txt 并运行 cmd /c .\\verify.cmd 验收；\
         阶段 1 完成后停下，等待我确认再执行阶段 2；\
         阶段 2 创建 stage-2.txt 并运行 cmd /c .\\verify.cmd 验收。"
    } else {
        "完成两个阶段：阶段 1 创建 stage-1.txt 并运行 sh ./verify.sh 验收；\
         阶段 1 完成后停下，等待我确认再执行阶段 2；\
         阶段 2 创建 stage-2.txt 并运行 sh ./verify.sh 验收。"
    }
}

fn staged_full_objective() -> &'static str {
    if cfg!(windows) {
        "一次完成两个阶段：阶段 1 创建 stage-1.txt 并运行 cmd /c .\\verify.cmd 验收；\
         阶段 2 创建 stage-2.txt 并运行 cmd /c .\\verify.cmd 验收。\
         中间不要停下来等我确认。"
    } else {
        "一次完成两个阶段：阶段 1 创建 stage-1.txt 并运行 sh ./verify.sh 验收；\
         阶段 2 创建 stage-2.txt 并运行 sh ./verify.sh 验收。\
         中间不要停下来等我确认。"
    }
}

/// A fresh long-task objective whose authorization is stated as a negation
/// ("不需要逐步确认"). It names two artifacts plus their verification, so the
/// runtime can hold the model to an explicit scope without inventing one.
fn authorized_long_objective() -> &'static str {
    if cfg!(windows) {
        "分两阶段交付：第一阶段创建 long-1.txt 并运行 cmd /c .\\verify.cmd 验收；\
         第二阶段创建 long-2.txt 并运行 cmd /c .\\verify.cmd 验收。\
         全过程不需要逐步确认，也不要中途停下来问我，直到两项都完成并验收。"
    } else {
        "分两阶段交付：第一阶段创建 long-1.txt 并运行 sh ./verify.sh 验收；\
         第二阶段创建 long-2.txt 并运行 sh ./verify.sh 验收。\
         全过程不需要逐步确认，也不要中途停下来问我，直到两项都完成并验收。"
    }
}

fn stage_plan(status1: &'static str, status2: &'static str) -> Scripted {
    Scripted::Tool(
        "update_plan",
        serde_json::json!({
            "plan": [
                {"id": "stage-1", "step": "阶段 1：创建 stage-1.txt 并验收", "status": status1},
                {"id": "stage-2", "step": "阶段 2：创建 stage-2.txt 并验收", "status": status2}
            ]
        }),
    )
}

/// The model's structured reading of the user's boundary: stop once the stage
/// the user named is completed. The quote is verbatim from the objective; the
/// boundary references the plan's stable step id, not its wording.
fn declare_pause_after_stage_one() -> Scripted {
    Scripted::Tool(
        "declare_intent",
        serde_json::json!({
            "source_quote": "阶段 1 完成后停下，等待我确认再执行阶段 2",
            "operations": [{
                "kind": "set_pause_boundary",
                "boundary": {
                    "kind": "after_step",
                    "step": {"step_id": "stage-1", "label": "阶段 1：创建 stage-1.txt 并验收"}
                }
            }]
        }),
    )
}

/// The model's reading of a user message that authorizes the withheld work.
/// `quote` must occur verbatim in that message.
fn declare_continue(quote: &'static str) -> Scripted {
    Scripted::Tool(
        "declare_intent",
        serde_json::json!({
            "source_quote": quote,
            "operations": [{"kind": "continue_task"}]
        }),
    )
}

fn write_named(name: &'static str) -> Scripted {
    Scripted::Tool(
        "write_file",
        serde_json::json!({"path": name, "content": format!("{name}\n")}),
    )
}

fn pause_stage_one_script() -> Vec<Scripted> {
    vec![
        commit_with(
            vec![
                "stage-1.txt 存在",
                "stage-2.txt 存在",
                verifier_acceptance(),
            ],
            staged_pause_objective(),
        ),
        stage_plan("in_progress", "pending"),
        declare_pause_after_stage_one(),
        write_named("stage-1.txt"),
        Scripted::Tool("run_command", verifier_call()),
        stage_plan("completed", "pending"),
        Scripted::Text("阶段 1 已完成并验收。按你的要求，阶段 2 等待你的确认，本轮先停在这里。"),
    ]
}

#[tokio::test]
async fn a_goal_bound_pause_keeps_the_goal_open_and_unpressured() {
    let fx = fixture(pause_stage_one_script(), false).await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_pause_objective()),
            vec![ContentPart::Text {
                text: staged_pause_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Answered,
        "a user pause ends the round normally, not as a stall: {report:?}"
    );
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the terminal must say WHY the round ended: {report:?}"
    );
    assert_eq!(
        fx.runtime.calls.load(Ordering::SeqCst),
        7,
        "the reached boundary buys NO extra model round: the seven calls are the script's own"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::RuntimeInjection { kind, .. }
                if kind.contains("goal_unresolved")
        )),
        "a user pause is not an unresolved goal to pressure: {events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "the goal is not cancelled and not completed"
    );
    assert!(
        goals[0].user_paused_at.is_some(),
        "the pause is durable with the goal it bounds: {goals:?}"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        3,
        "the full acceptance plan is preserved: {goals:?}"
    );
    assert!(
        !fx.dir.path().join("stage-2.txt").exists(),
        "the withheld stage must not be executed"
    );
    assert!(fx.dir.path().join("stage-1.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// A required review can report a finding on a window that stopped at the
/// user's pause. The pause is still the terminal truth: the report stays
/// `Completed` + `Answered` with the pause detail and the warning beside it,
/// the durable Goal stays open and paused, and no consumer may read the
/// warning as an accepted delivery of the withheld stage.
#[tokio::test]
async fn a_paused_goal_with_a_review_warning_keeps_the_pause_terminal() {
    let mut script = pause_stage_one_script();
    script.push(Scripted::Tool(
        "report_finding",
        serde_json::json!({
            "kind": "correctness",
            "summary": "stage-1.txt is empty",
            "file": "stage-1.txt",
            "blocking": true
        }),
    ));
    script.push(Scripted::Text("reviewed stage-1.txt: one finding reported"));
    script.push(Scripted::Text("reviewed stage-1.txt: one finding reported"));

    let mut fx = fixture(script, false).await;
    fx.coding.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    write_verifier(fx.dir.path());

    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_pause_objective()),
            vec![ContentPart::Text {
                text: staged_pause_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Answered);
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the pause detail must survive the review: {report:?}"
    );
    assert!(
        !report.completion_warnings.is_empty(),
        "the reviewer finding must stay on the report: {report:?}"
    );

    // The live terminal and its durable row carry the same facts the client
    // projection reads on replay.
    let live = events
        .iter()
        .find_map(|event| match event {
            leveler_engine::EngineEvent::TaskFinished {
                outcome,
                reason,
                stop,
                warnings,
                ..
            } => Some((*outcome, reason.clone(), *stop, warnings.clone())),
            _ => None,
        })
        .expect("the task terminal must be published");
    assert_eq!(live.0, leveler_lifecycle::TaskOutcome::Completed);
    assert_eq!(live.2, Some(leveler_agent::StopReason::Answered));
    assert!(
        live.1
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the live terminal must say the user paused: {live:?}"
    );
    assert!(!live.3.is_empty(), "the live terminal keeps the warning");

    let stores = leveler_storage::EngineStores::from_database(&fx.db);
    let durable = stores
        .events
        .load(&fx.session)
        .await
        .unwrap()
        .into_iter()
        .find_map(|row| {
            (row.event_type == "task_finished")
                .then(|| leveler_engine::EngineEvent::from_payload(&row.payload).unwrap())
                .and_then(|event| match event {
                    leveler_engine::EngineEvent::TaskFinished {
                        outcome,
                        reason,
                        stop,
                        warnings,
                        ..
                    } => Some((outcome, reason, stop, warnings)),
                    _ => None,
                })
        })
        .expect("the task terminal must be durable");
    assert_eq!(durable.0, leveler_lifecycle::TaskOutcome::Completed);
    assert_eq!(durable.2, Some(leveler_agent::StopReason::Answered));
    assert!(
        durable
            .1
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the durable terminal must say the user paused: {durable:?}"
    );
    assert!(
        !durable.3.is_empty(),
        "the durable terminal keeps the warning"
    );

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Running);
    assert!(
        goals[0].user_paused_at.is_some(),
        "the warning must not release the pause: {goals:?}"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        3,
        "the full acceptance plan is preserved: {goals:?}"
    );
    assert!(
        !fx.dir.path().join("stage-2.txt").exists(),
        "the withheld stage must not be executed"
    );
}

/// A plain Chat answer can also receive a required-review warning. That is a
/// warning about the work, not a registration failure: nothing was declared,
/// so the executor must not emit the refusal fact the clients read.
#[tokio::test]
async fn a_plain_chat_review_warning_is_not_a_registration_failure() {
    let mut fx = fixture(
        vec![
            write_named("answer.txt"),
            Scripted::Text("已创建 answer.txt。"),
            Scripted::Tool(
                "report_finding",
                serde_json::json!({
                    "kind": "correctness",
                    "summary": "answer.txt is empty",
                    "file": "answer.txt",
                    "blocking": true
                }),
            ),
            Scripted::Text("reviewed answer.txt: one finding reported"),
            Scripted::Text("reviewed answer.txt: one finding reported"),
        ],
        false,
    )
    .await;
    fx.coding.factory.independent_review = leveler_agent::coding::IndependentReviewPolicy::Required;
    let mut events = Vec::new();
    let objective = "创建 answer.txt 并交付";

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, objective),
            vec![ContentPart::Text {
                text: objective.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Answered);
    assert!(
        !report.completion_warnings.is_empty(),
        "the review finding must stay on the report: {report:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, .. }
                if leveler_agent::is_commit_refusal_kind(kind)
        )),
        "a plain Chat answer attempted no declaration: {events:?}"
    );
    assert!(
        goal_records(&fx).await.is_empty(),
        "a plain Chat registers no goal"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// Invalid arguments are refused as an invalid declaration. They are not an
/// acceptance that narrowed the user's scope, and the gate stays strict: the
/// call registers nothing and tells the model which field to fix.
#[tokio::test]
async fn a_schema_invalid_declaration_is_named_as_invalid_arguments() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    // A string, not an array: the arguments do not have the
                    // shape the tool declares.
                    "acceptance": "go test ./... 通过",
                    "task_relation": "continue",
                }),
            ),
            Scripted::Text("I could not commit the task."),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, USER_REQUEST),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refusal = events
        .iter()
        .find_map(|event| match event {
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "invalid_declaration" || kind == "acceptance_narrowed" =>
            {
                Some((kind.clone(), detail.clone()))
            }
            _ => None,
        })
        .expect("the malformed declaration is refused");
    assert_eq!(
        refusal.0, "invalid_declaration",
        "a schema error is not a narrowed acceptance: {refusal:?}"
    );
    assert!(
        refusal.1.contains("acceptance"),
        "the refusal names the field to fix: {refusal:?}"
    );
    assert!(
        goal_records(&fx).await.is_empty(),
        "invalid arguments register no goal"
    );
    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "the turn ends on the model's own answer: {report:?}"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

#[tokio::test]
async fn a_status_question_after_a_pause_does_not_release_it() {
    let mut script = pause_stage_one_script();
    script.push(Scripted::Text(
        "阶段 1 修改了 stage-1.txt；验收命令 sh ./verify.sh 退出码 0。",
    ));
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    let staged = staged_pause_objective();
    fx.coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged),
            vec![ContentPart::Text {
                text: staged.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let goal_id = goal_records(&fx).await[0].id.clone();

    let query = "刚才阶段 1 修改了哪些文件？测试通过了吗？";
    let answer = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text { text: query.into() }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(answer.stop_reason, leveler_agent::StopReason::Answered);
    assert!(
        !answer
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the question is an ordinary answer, not a second pause boundary"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "a question must not open a second goal");
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Running);
    assert!(
        goals[0].user_paused_at.is_some(),
        "the pause outlives the question: {goals:?}"
    );
    assert!(
        !fx.dir.path().join("stage-2.txt").exists(),
        "the question does not authorize the withheld stage"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

#[tokio::test]
async fn a_declaration_that_quotes_an_older_message_is_refused() {
    // The user's continuation is "确认，继续阶段 2". The model tries to
    // authorize it by quoting the ORIGINAL objective — a real span of an older
    // message. Provenance is per newest input: an older authorization cannot
    // stand in for the message being read now.
    let mut script = pause_stage_one_script();
    script.extend([
        Scripted::Tool(
            "declare_intent",
            serde_json::json!({
                "source_quote": "阶段 1 完成后停下，等待我确认再执行阶段 2",
                "operations": [{"kind": "continue_task"}]
            }),
        ),
        Scripted::Text("没有得到新的继续授权，阶段 2 仍未执行。"),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;
    let paused = goal_records(&fx).await;
    let goal_id = paused[0].id.clone();
    let requests_before = fx.runtime.requests.lock().unwrap().len();

    let report = say(&fx, "确认，继续阶段 2，把剩余任务完成并验收。").await;

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Answered,
        "the turn answers; it does not drive the goal: {report:?}"
    );
    {
        let requests = fx.runtime.requests.lock().unwrap();
        let refusal = requests[requests_before..]
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("does not occur in a user message"))
            .expect("the model sees the provenance refusal");
        assert!(
            refusal.contains("do not invent an instruction"),
            "{refusal}"
        );
    }
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Running);
    assert!(
        goals[0].user_paused_at.is_some(),
        "the older quote did not release the pause: {goals:?}"
    );
    assert!(
        !fx.dir.path().join("stage-2.txt").exists(),
        "no authority was created by the quote"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

#[tokio::test]
async fn a_declaration_with_two_running_goals_must_name_one() {
    // Two durable running goals. The model's declaration names neither, so the
    // runtime refuses instead of guessing — the ids are the fix, not a phrase.
    let first_pause = Scripted::Tool(
        "declare_intent",
        serde_json::json!({
            "source_quote": "接入全部运营后台能力到 MCP",
            "operations": [{"kind": "pause_task", "boundary": {"kind": "now"}}]
        }),
    );
    let second_commit = Scripted::Tool(
        "commit_task",
        serde_json::json!({
            "objective": "把清单剩下的部分做完",
            "acceptance": ["stage-2.txt 存在"],
            "task_relation": "new"
        }),
    );
    let second_pause = Scripted::Tool(
        "declare_intent",
        serde_json::json!({
            "source_quote": "把清单剩下的部分做完",
            "operations": [{"kind": "pause_task", "boundary": {"kind": "now"}}]
        }),
    );
    let fx = fixture(
        vec![
            Scripted::commit(),
            first_pause,
            Scripted::Text("已按你的要求暂停。"),
            second_commit,
            second_pause,
            Scripted::Text("第二个任务也先停在这里。"),
            Scripted::Tool(
                "declare_intent",
                serde_json::json!({
                    "source_quote": "继续",
                    "operations": [{"kind": "continue_task"}]
                }),
            ),
            Scripted::Text("需要你说明要继续哪一个任务。"),
        ],
        false,
    )
    .await;
    // Turn 1: the first goal, paused by declaration.
    fx.coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    // Turn 2: an explicit independent task, paused too.
    fx.coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: "把清单剩下的部分做完".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let owed = goal_records(&fx).await;
    assert_eq!(owed.len(), 2, "two independent running goals: {owed:?}");
    assert!(
        owed.iter()
            .all(|goal| goal.state == leveler_storage::GoalState::Running)
    );
    let ids: Vec<String> = owed.iter().map(|goal| goal.id.to_string()).collect();

    let _ = say(&fx, "继续").await;

    let refusal = {
        let requests = fx.runtime.requests.lock().unwrap();
        requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .find(|content| content.contains("running goals") && content.contains("will not guess"))
            .expect("the ambiguity refusal names the choice")
    };
    for id in &ids {
        assert!(
            refusal.contains(id),
            "the refusal lists goal {id}: {refusal}"
        );
    }
    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        2,
        "no goal was created or settled by the refusal"
    );
    assert_eq!(
        goals
            .iter()
            .map(|goal| goal.id.to_string())
            .collect::<Vec<_>>(),
        ids,
        "the same two goals"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

#[tokio::test]
async fn an_explicit_continuation_resumes_the_paused_goal_and_verifies_it() {
    let mut script = pause_stage_one_script();
    script.extend([
        declare_continue("继续阶段 2"),
        write_named("stage-2.txt"),
        Scripted::Tool("run_command", verifier_call()),
        stage_plan("completed", "completed"),
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "阶段 1 与阶段 2 都已交付并验收",
                "verification": {"status": "passed", "detail": verifier_label()},
                "requirements": [
                    {"requirement": "stage-1.txt", "status": "done",
                     "evidence": "created stage-1.txt"},
                    {"requirement": "stage-2.txt", "status": "done",
                     "evidence": "created stage-2.txt"},
                    {"requirement": verifier_path(), "status": "done",
                     "evidence": "ran the verifier"}
                ]
            }),
        ),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    let staged = staged_pause_objective();
    fx.coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged),
            vec![ContentPart::Text {
                text: staged.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let paused = goal_records(&fx).await;
    let goal_id = paused[0].id.clone();
    assert!(paused[0].user_paused_at.is_some());

    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec_for(&fx, staged),
            Message::user_input("确认，继续阶段 2，把剩余任务完成并验收。"),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        resumed.stop_reason,
        leveler_agent::StopReason::Completed,
        "completion requires the real verification, not the pause being lifted: {resumed:?}"
    );
    assert_eq!(resumed.outcome, leveler_lifecycle::TaskOutcome::Completed);
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "the same goal, not a smaller replacement");
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert_eq!(
        goals[0].objective, staged,
        "the original objective is never narrowed by the continuation"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        3,
        "the stored acceptance plan is unchanged: {goals:?}"
    );
    assert!(
        goals[0].user_paused_at.is_none(),
        "authorization to continue clears the pause: {goals:?}"
    );
    assert!(
        goals[0]
            .amendments
            .iter()
            .any(|amendment| amendment.contains("继续阶段 2")),
        "the continuation is durable with its goal: {goals:?}"
    );
    assert!(fx.dir.path().join("stage-2.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// An intent may name the span instead of copying the continuation. The span is
/// resolved against the newest user input only — not the older objective — and
/// the durable intent log stores the exact line the runtime cut.
#[tokio::test]
async fn a_span_releases_the_pause_and_the_intent_log_keeps_the_cut_line() {
    const CONTINUATION: &str = "确认。\n继续阶段 2，把剩余任务完成并验收。";
    let mut script = pause_stage_one_script();
    script.extend([
        Scripted::Tool(
            "declare_intent",
            serde_json::json!({
                "source_span": {"start_line": 2, "end_line": 2},
                "operations": [{"kind": "continue_task"}]
            }),
        ),
        write_named("stage-2.txt"),
        Scripted::Tool("run_command", verifier_call()),
        stage_plan("completed", "completed"),
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "阶段 1 与阶段 2 都已交付并验收",
                "verification": {"status": "passed", "detail": verifier_label()},
                "requirements": [
                    {"requirement": "stage-1.txt", "status": "done",
                     "evidence": "created stage-1.txt"},
                    {"requirement": "stage-2.txt", "status": "done",
                     "evidence": "created stage-2.txt"},
                    {"requirement": verifier_path(), "status": "done",
                     "evidence": "ran the verifier"}
                ]
            }),
        ),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    let staged = staged_pause_objective();
    fx.coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged),
            vec![ContentPart::Text {
                text: staged.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let goal_id = goal_records(&fx).await[0].id.clone();

    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec_for(&fx, staged),
            Message::user_input(CONTINUATION),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        resumed.stop_reason,
        leveler_agent::StopReason::Completed,
        "{resumed:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].id, goal_id);
    assert!(
        goals[0].user_paused_at.is_none(),
        "the span declaration released the pause"
    );
    let log = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .intent_log(&goal_id)
        .await
        .unwrap();
    assert_eq!(log.len(), 2, "the boundary and the continuation: {log:?}");
    let continuation = log.last().expect("the continuation entry");
    assert_eq!(
        continuation.source_quote, "继续阶段 2，把剩余任务完成并验收。",
        "the log carries the user's exact line, not the coordinate"
    );
    assert!(
        matches!(
            continuation.operations.as_slice(),
            [leveler_lifecycle::UserIntentOperation::ContinueTask]
        ),
        "{continuation:?}"
    );
}

/// The same authorization in another language, with no shared keyword: the
/// model reads it and quotes the user's own span. Nothing in the runtime has a
/// vocabulary to match it against.
#[tokio::test]
async fn a_continuation_in_another_language_releases_the_same_pause() {
    let mut script = pause_stage_one_script();
    script.extend([
        declare_continue("continue with stage 2"),
        write_named("stage-2.txt"),
        Scripted::Tool("run_command", verifier_call()),
        stage_plan("completed", "completed"),
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "both stages delivered and verified",
                "verification": {"status": "passed", "detail": verifier_label()},
                "requirements": [
                    {"requirement": "stage-1.txt", "status": "done",
                     "evidence": "created stage-1.txt"},
                    {"requirement": "stage-2.txt", "status": "done",
                     "evidence": "created stage-2.txt"},
                    {"requirement": verifier_path(), "status": "done",
                     "evidence": "ran the verifier"}
                ]
            }),
        ),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    let staged = staged_pause_objective();
    fx.coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged),
            vec![ContentPart::Text {
                text: staged.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        goal_records(&fx).await[0].user_paused_at.is_some(),
        "the pause is the precondition"
    );

    let report = say(
        &fx,
        "Okay — continue with stage 2 and finish the remaining work.",
    )
    .await;

    assert_eq!(report.stop_reason, leveler_agent::StopReason::Completed);
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert!(
        goals[0].user_paused_at.is_none(),
        "the English authorization released the pause: {goals:?}"
    );
    assert!(fx.dir.path().join("stage-2.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// The reverse: without a user pause, a model claiming it needs confirmation
/// is still held to the goal contract, and the harness drives it to finish.
#[tokio::test]
async fn a_model_claimed_confirmation_does_not_pause_a_goal() {
    let fx = fixture(
        vec![
            commit_with(
                vec![
                    "stage-1.txt 存在",
                    "stage-2.txt 存在",
                    verifier_acceptance(),
                ],
                staged_full_objective(),
            ),
            stage_plan("in_progress", "pending"),
            write_named("stage-1.txt"),
            stage_plan("completed", "pending"),
            Scripted::Text("阶段 1 完成了。阶段 2 需要你确认后才能继续。"),
            // The harness states the still-active goal; the model continues.
            write_named("stage-2.txt"),
            Scripted::Tool("run_command", verifier_call()),
            stage_plan("completed", "completed"),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "两个阶段都已完成并验收",
                    "verification": {"status": "passed", "detail": verifier_label()},
                    "requirements": [
                        {"requirement": "stage-1.txt", "status": "done",
                         "evidence": "created stage-1.txt"},
                        {"requirement": "stage-2.txt", "status": "done",
                         "evidence": "created stage-2.txt"},
                        {"requirement": verifier_path(), "status": "done",
                         "evidence": "ran the verifier"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_full_objective()),
            vec![ContentPart::Text {
                text: staged_full_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "the model's own claim is not a user pause: {report:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::RuntimeInjection { kind, .. }
                if kind.contains("goal_unresolved")
        )),
        "the Goal continuation must still fire without a user pause: {events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert!(goals[0].user_paused_at.is_none());
    assert!(fx.dir.path().join("stage-2.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// A fresh, isolated long task: the user explicitly refuses step-by-step
/// confirmation, names two artifacts plus verification, and the model tries to
/// end after the first stage. The runtime must not read that answer as a pause
/// or as completion: it continues the SAME scope, and only the window that
/// produces the second artifact and re-runs the verifier may close the goal.
#[tokio::test]
async fn a_long_task_without_step_confirmation_continues_instead_of_pausing() {
    let objective = authorized_long_objective();
    let fx = fixture(
        vec![
            commit_with(
                vec!["long-1.txt 存在", "long-2.txt 存在", verifier_acceptance()],
                objective,
            ),
            stage_plan("in_progress", "pending"),
            write_named("long-1.txt"),
            stage_plan("completed", "pending"),
            // The model stops with prose after stage 1. The user authorized no
            // step boundary, so this is an unfinished task, not a pause.
            Scripted::Text("第一阶段已交付。第二阶段我接下来继续处理。"),
            write_named("long-2.txt"),
            Scripted::Tool("run_command", verifier_call()),
            stage_plan("completed", "completed"),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "两个阶段都已完成并验收",
                    "verification": {"status": "passed", "detail": verifier_label()},
                    "requirements": [
                        {"requirement": "long-1.txt", "status": "done",
                         "evidence": "created long-1.txt"},
                        {"requirement": "long-2.txt", "status": "done",
                         "evidence": "created long-2.txt"},
                        {"requirement": verifier_path(), "status": "done",
                         "evidence": "ran the verifier"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();

    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, objective),
            vec![ContentPart::Text {
                text: objective.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "the task reached its declared completion: {report:?}"
    );
    assert!(
        !report
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "a negated confirmation request is not a pause: {report:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::RuntimeInjection { kind, .. }
                if kind.contains("goal_unresolved")
        )),
        "the early answer must trigger a continuation, not a terminal: {events:?}"
    );

    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "the continuation stays in one goal: {goals:?}"
    );
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert!(
        goals[0].user_paused_at.is_none(),
        "the user never asked to wait: {goals:?}"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        3,
        "both artifacts and their verification stay in scope: {goals:?}"
    );
    assert!(fx.dir.path().join("long-1.txt").exists());
    assert!(
        fx.dir.path().join("long-2.txt").exists(),
        "the runtime continued the withheld stage instead of accepting the answer"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// A Goal session (not a Chat turn that committed) keeps its route armed at a
/// user pause, so the next message is still about this goal. A status question
/// must be answered inside that route WITHOUT the harness driving the withheld
/// stage; an explicit authorization then continues the same goal.
#[tokio::test]
async fn a_paused_goal_route_answers_a_query_then_continues_on_authorization() {
    let query = "刚才阶段 1 修改了哪些文件？测试通过了吗？";
    let release = "确认，继续阶段 2，把剩余任务完成并验收。";
    let fx = fixture(
        vec![
            stage_plan("in_progress", "pending"),
            declare_pause_after_stage_one(),
            write_named("stage-1.txt"),
            Scripted::Tool("run_command", verifier_call()),
            stage_plan("completed", "pending"),
            Scripted::Text("阶段 1 已完成并验收。按你的要求，阶段 2 等待你的确认。"),
            // The query turn: the model reads it as a question, not
            // authorization, and the runtime drives no withheld stage.
            Scripted::Tool(
                "declare_intent",
                serde_json::json!({
                    "source_quote": "刚才阶段 1 修改了哪些文件？测试通过了吗？",
                    "operations": [{"kind": "answer_only"}]
                }),
            ),
            Scripted::Text("阶段 1 修改了 stage-1.txt；验收命令 sh ./verify.sh 退出码 0。"),
            // The authorization turn: the model continues for real.
            declare_continue("继续阶段 2"),
            write_named("stage-2.txt"),
            Scripted::Tool("run_command", verifier_call()),
            stage_plan("completed", "completed"),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "两个阶段都已交付并验收",
                    "verification": {"status": "passed", "detail": verifier_label()},
                    "requirements": [
                        {"requirement": "stage-1.txt", "status": "done",
                         "evidence": "created stage-1.txt"},
                        {"requirement": "stage-2.txt", "status": "done",
                         "evidence": "created stage-2.txt"},
                        {"requirement": verifier_path(), "status": "done",
                         "evidence": "ran the verifier"}
                    ]
                }),
            ),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let staged = staged_pause_objective();
    let mut first_events = Vec::new();
    let paused = fx
        .coding
        .run(
            &fx.session,
            &spec_for(&fx, staged),
            &mut |event| first_events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(paused.stop_reason, leveler_agent::StopReason::Answered);
    assert!(
        paused
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail)
    );
    let goal_id = goal_records(&fx).await[0].id.clone();
    assert!(goal_records(&fx).await[0].user_paused_at.is_some());
    let calls_after_pause = fx.runtime.calls.load(Ordering::SeqCst);

    let mut query_events = Vec::new();
    let answered = fx
        .coding
        .run(
            &fx.session,
            &spec_for(&fx, query),
            &mut |event| query_events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        answered.stop_reason,
        leveler_agent::StopReason::Answered,
        "the query turn ends normally: {answered:?}"
    );
    assert!(
        answered
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the durable pause still governs the query turn: {answered:?}"
    );
    assert_eq!(
        fx.runtime.calls.load(Ordering::SeqCst),
        calls_after_pause + 2,
        "a query buys its declared reading and its own answer, no goal continuation"
    );
    assert!(
        !query_events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::RuntimeInjection { kind, .. }
                if kind.contains("goal_unresolved")
        )),
        "a paused goal must not be pressured by a status question: {query_events:?}"
    );
    let after_query = goal_records(&fx).await;
    assert_eq!(after_query.len(), 1);
    assert_eq!(after_query[0].id, goal_id);
    assert_eq!(after_query[0].state, leveler_storage::GoalState::Running);
    assert!(after_query[0].user_paused_at.is_some());
    assert!(!fx.dir.path().join("stage-2.txt").exists());

    let mut release_events = Vec::new();
    let completed = fx
        .coding
        .run(
            &fx.session,
            &spec_for(&fx, release),
            &mut |event| release_events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        completed.stop_reason,
        leveler_agent::StopReason::Completed,
        "the user's authorization continues the goal to real completion: {completed:?} events={release_events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert!(goals[0].user_paused_at.is_none());
    assert_eq!(
        goals[0].objective, staged,
        "the query and the authorization never replace the goal's objective"
    );
    assert_eq!(
        goals[0].acceptance.len(),
        0,
        "a /goal-shaped task has no model plan"
    );
    assert!(fx.dir.path().join("stage-2.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// The real-provider shape: a model that reached the user's boundary reports
/// "waiting for the user" and reaches for `update_goal(blocked)`. That would
/// hide the pause, end the goal route and leave resumption to a literal `继续`.
/// The harness must state that the pause is not an obstruction and let the
/// round end normally, keeping the goal paused and recoverable.
#[tokio::test]
async fn a_blocked_claim_at_the_user_boundary_is_a_pause_not_a_block() {
    let fx = fixture(
        vec![
            commit_with(
                vec!["stage-1.txt 存在", "stage-2.txt 存在", verifier_acceptance()],
                staged_pause_objective(),
            ),
            Scripted::Tool(
                "update_plan",
                serde_json::json!({"plan": [
                    {"id": "stage-1", "step": "阶段 1：创建 stage-1.txt", "status": "in_progress"},
                    {"id": "stage-1-verify", "step": "阶段 1：运行 sh ./verify.sh 确认", "status": "pending"},
                    {"step": "阶段 1 完成后停下，等待用户确认后再继续", "status": "pending"},
                    {"id": "stage-2", "step": "阶段 2：创建 stage-2.txt", "status": "pending"}
                ]}),
            ),
            Scripted::Tool(
                "declare_intent",
                serde_json::json!({
                    "source_quote": "阶段 1 完成后停下，等待我确认再执行阶段 2",
                    "operations": [{
                        "kind": "set_pause_boundary",
                        "boundary": {
                            "kind": "after_step",
                            "step": {"step_id": "stage-1-verify", "label": "阶段 1：运行 sh ./verify.sh 确认"}
                        }
                    }]
                }),
            ),
            write_named("stage-1.txt"),
            Scripted::Tool("run_command", verifier_call()),
            Scripted::Tool(
                "update_plan",
                serde_json::json!({"plan": [
                    {"id": "stage-1", "step": "阶段 1：创建 stage-1.txt", "status": "completed"},
                    {"id": "stage-1-verify", "step": "阶段 1：运行 sh ./verify.sh 确认", "status": "completed"},
                    {"step": "阶段 1 完成后停下，等待用户确认后再继续", "status": "in_progress"},
                    {"id": "stage-2", "step": "阶段 2：创建 stage-2.txt", "status": "pending"}
                ]}),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "blocked", "summary": "waiting for the user's confirmation"}),
            ),
            Scripted::Text("阶段 1 已完成并验收；阶段 2 等待你的确认。"),
        ],
        false,
    )
    .await;
    write_verifier(fx.dir.path());
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, staged_pause_objective()),
            vec![ContentPart::Text {
                text: staged_pause_objective().into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Answered,
        "the user's pause is not a blocked goal: {report:?}"
    );
    assert!(
        report
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the terminal records the pause: {report:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, .. }
                if kind == "user_pause_boundary"
        )),
        "the blocked claim is answered with the pause fact: {events:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals[0].state, leveler_storage::GoalState::Running);
    assert!(goals[0].user_paused_at.is_some());
    assert!(!fx.dir.path().join("stage-2.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

// ---------------------------------------------------------------------------
// A user supplement stated while the goal waits for them.
//
// A new execution requirement, a status question, an authorization to continue
// and the completion of the work are four different facts. The user's own
// supplement is SCOPE: it must reach the durable amendment list so a later
// window cannot forget it, and it must not release the pause, start the
// withheld stage, or open a second goal.
// ---------------------------------------------------------------------------

/// A supplement that names a new deliverable and needs no `继续` to be scope.
fn supplement_request() -> &'static str {
    if cfg!(windows) {
        "顺便把 stage-extra.txt 也补上，内容为一行 extra，然后运行 cmd /c verify.cmd 确认。"
    } else {
        "顺便把 stage-extra.txt 也补上，内容为一行 extra，然后运行 sh ./verify.sh 确认。"
    }
}

async fn pause_a_goal(fx: &Fixture) {
    let staged = staged_pause_objective();
    fx.coding
        .chat(
            &fx.session,
            &spec_for(fx, staged),
            vec![ContentPart::Text {
                text: staged.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();
}

async fn say(fx: &Fixture, text: &str) -> leveler_agent::coding::TaskReport {
    fx.coding
        .chat(
            &fx.session,
            &spec(fx),
            vec![ContentPart::Text { text: text.into() }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_supplement_to_a_paused_goal_is_recorded_without_releasing_the_pause() {
    let mut script = pause_stage_one_script();
    // The model reads the supplement as an amendment to the same goal; the
    // runtime records the user's words from that declaration, not from the
    // text itself.
    script.push(Scripted::Tool(
        "declare_intent",
        serde_json::json!({
            "source_quote": supplement_request(),
            "operations": [{"kind": "amend_current_task"}]
        }),
    ));
    script.push(Scripted::Text("补充要求已记下；阶段 2 仍等你确认。"));
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;
    let paused = goal_records(&fx).await;
    assert_eq!(paused.len(), 1, "{paused:?}");
    let goal_id = paused[0].id.clone();
    assert!(paused[0].user_paused_at.is_some(), "{paused:?}");

    let supplement = supplement_request();
    say(&fx, supplement).await;

    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "a supplement must not open a second goal: {goals:?}"
    );
    assert_eq!(
        goals[0].id, goal_id,
        "the same goal the user was talking about"
    );
    assert!(
        goals[0]
            .amendments
            .iter()
            .any(|amendment| amendment.trim() == supplement),
        "the user's own words are durable scope: {goals:?}"
    );
    assert!(
        goals[0].user_paused_at.is_some(),
        "adding a requirement is not an authorization to continue: {goals:?}"
    );
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "the goal still owes its work"
    );
    assert!(
        !fx.dir.path().join("stage-extra.txt").exists(),
        "the supplement is recorded, not executed: {:?}",
        fx.runtime.requests.lock().unwrap().len()
    );
    assert!(
        !fx.dir.path().join("stage-2.txt").exists(),
        "the withheld stage stays withheld"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

#[tokio::test]
async fn a_status_question_in_a_paused_goal_is_not_scope() {
    let mut script = pause_stage_one_script();
    script.push(Scripted::Text(
        "阶段 1 修改了 stage-1.txt；验收命令退出码 0。",
    ));
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;
    let paused = goal_records(&fx).await;
    assert_eq!(paused[0].amendments.len(), 0, "{paused:?}");

    let question = "刚才阶段 1 修改了哪些文件？测试通过了吗？现在进度怎么样？";
    say(&fx, question).await;

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "{goals:?}");
    assert_eq!(
        goals[0].amendments,
        Vec::<String>::new(),
        "a question the model did not declare as an amendment stays out of scope: {goals:?}"
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert!(
        requirements.is_empty(),
        "a status question can never become a declared requirement: {requirements:?}"
    );
    assert!(goals[0].user_paused_at.is_some(), "{goals:?}");
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

#[tokio::test]
async fn an_independent_request_with_no_deliverable_is_not_scope() {
    let mut script = pause_stage_one_script();
    script.push(Scripted::Text("README 没有过时的说明。"));
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;

    let request = "另外帮我检查一下 README 有没有过时的说明。";
    say(&fx, request).await;

    let goals = goal_records(&fx).await;
    assert_eq!(goals.len(), 1, "{goals:?}");
    assert_eq!(
        goals[0].amendments,
        Vec::<String>::new(),
        "without a declaration the message is not an amendment to this goal: {goals:?}"
    );
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&goals[0].id)
        .await
        .unwrap();
    assert!(
        requirements.is_empty(),
        "without a structured declaration the message enumerates no requirement: {requirements:?}"
    );
    assert!(
        goals[0].user_paused_at.is_some(),
        "an unrelated request does not release the pause: {goals:?}"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// A requirement the user added mid-flight is gated with its OWN mechanical
/// evidence.
///
/// The reported shape: the supplement entered the goal scope and the goal still
/// closed on the model's account alone. Here the first completion is refused
/// because the newly required artifact does not exist, and only the window that
/// really creates it (and re-runs the verifier) may complete.
#[tokio::test]
async fn a_dynamic_requirement_needs_its_own_mechanical_evidence() {
    fn complete(accounts: serde_json::Value) -> Scripted {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "阶段 2 与补充要求都已交付",
                "verification": {"status": "passed", "detail": verifier_label()},
                "requirements": accounts
            }),
        )
    }
    let mut script = pause_stage_one_script();
    script.extend([
        // The paused window adopts the goal without releasing the pause, then
        // records the supplement as a structured requirement anchored to the
        // user's own words. Scope is a declaration, never an extraction.
        Scripted::Tool(
            "declare_intent",
            serde_json::json!({
                "source_quote": "顺便把 stage-extra.txt 也补上",
                "operations": [{"kind": "amend_current_task"}]
            }),
        ),
        Scripted::Tool(
            "declare_scope",
            serde_json::json!({
                "operations": [{
                    "op": "add",
                    "kind": "artifact",
                    "text": "stage-extra.txt 存在",
                    "target": "stage-extra.txt",
                    "source_quote": "顺便把 stage-extra.txt 也补上"
                }]
            }),
        ),
        Scripted::Text("补充要求已记下；阶段 2 仍等你确认。"),
        // The user's continuation releases the pause and continues the same
        // goal; only a validated declaration can do that.
        declare_continue("继续阶段 2"),
        // Stage 2 only: the supplement is still owed, and the model claims it
        // anyway. The runtime must refuse, not warn.
        write_named("stage-2.txt"),
        Scripted::Tool("run_command", verifier_call()),
        stage_plan("completed", "completed"),
        complete(serde_json::json!([
            {"id": "R1", "status": "done", "evidence": "created stage-extra.txt"}
        ])),
        // The refusal is answered with the real work.
        write_named("stage-extra.txt"),
        Scripted::Tool("run_command", verifier_call()),
        complete(serde_json::json!([
            {"id": "R1", "status": "done", "evidence": "created stage-extra.txt"}
        ])),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    pause_a_goal(&fx).await;
    say(&fx, supplement_request()).await;
    let recorded = goal_records(&fx).await;
    let requirements = leveler_storage::EngineStores::from_database(&fx.db)
        .goals
        .requirements(&recorded[0].id)
        .await
        .unwrap();
    assert!(
        requirements
            .iter()
            .any(|item| item.target.as_deref() == Some("stage-extra.txt")),
        "the supplement is recorded as a structured requirement: {requirements:?}"
    );
    assert!(
        recorded[0].user_paused_at.is_some(),
        "declaring a requirement does not release the pause: {recorded:?}"
    );

    let staged = staged_pause_objective();
    let mut events = Vec::new();
    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec_for(&fx, staged),
            Message::user_input("确认，继续阶段 2，把剩余任务和补充要求一起完成并验收。"),
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "requirements_refused" && detail.contains("stage-extra.txt")
        )),
        "the missing dynamic deliverable must be refused by name: {events:?}"
    );
    assert_eq!(
        resumed.stop_reason,
        leveler_agent::StopReason::Completed,
        "the goal closes on the real evidence of the second attempt: {resumed:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    assert!(
        goals[0]
            .amendments
            .iter()
            .any(|amendment| amendment.trim() == supplement_request()),
        "the supplement survives the resume: {goals:?}"
    );
    assert!(
        fx.dir.path().join("stage-extra.txt").exists(),
        "the dynamic requirement was really delivered"
    );
    assert!(
        !resumed
            .completion_warnings
            .iter()
            .any(|warning| warning.contains("stage-extra.txt")),
        "a delivered, mechanically checked requirement is not an unverified boundary: {resumed:?}"
    );
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// The user's authorization is the newest word about the pause.
///
/// The durable pause is cleared at the END of a window, so during the window
/// the user just authorized it is still stored. Reading the stored column as
/// "still paused" would cut the authorized window short at its first quiet
/// round and re-pause a goal the user has already released.
#[tokio::test]
async fn an_authorized_window_is_not_cut_short_as_paused() {
    let mut script = pause_stage_one_script();
    script.extend([
        declare_continue("继续阶段 2"),
        write_named("stage-2.txt"),
        Scripted::Tool("run_command", verifier_call()),
        stage_plan("completed", "completed"),
        // The model delivers and closes with prose, without declaring the goal
        // complete. The window must not be read as a user pause again.
        Scripted::Text("阶段 2 也已交付并验收，两个阶段都完成了。"),
    ]);
    let fx = fixture(script, false).await;
    write_verifier(fx.dir.path());
    let staged = staged_pause_objective();
    pause_a_goal(&fx).await;
    let paused = goal_records(&fx).await;
    assert!(paused[0].user_paused_at.is_some(), "{paused:?}");

    let resumed = fx
        .coding
        .resume_with_instruction(
            &fx.session,
            &spec_for(&fx, staged),
            Message::user_input("确认，继续阶段 2，把剩余任务完成并验收。"),
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        !resumed
            .stop_detail
            .as_deref()
            .is_some_and(leveler_agent::closeout::is_user_pause_detail),
        "the user released the pause, so the window is not a pause: {resumed:?}"
    );
    let goals = goal_records(&fx).await;
    assert!(
        goals[0].user_paused_at.is_none(),
        "the authorized window must not re-pause the goal: {goals:?}"
    );
    assert!(fx.dir.path().join("stage-2.txt").exists());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// "把全部功能真实测试一遍" names no file, command or suite. Its completion
/// contract is model judgement, so a delivered account settles the goal as
/// `Reported` instead of being refused for a missing mechanical check.
#[tokio::test]
async fn an_uncheckable_deliverable_is_reported_to_the_model_as_delivered() {
    let objective = "本地启动项目，把全部功能真实测试一遍。";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": objective,
                    "acceptance": ["全部功能实测完成", "make up 成功"],
                    "task_relation": "continue",
                    "requirements": [
                        {"kind": "named", "text": "全部功能实测",
                         "source_quote": "把全部功能真实测试一遍"}
                    ]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "全部功能实测完成",
                    "verification": {"status": "not_applicable", "detail": "只做了验证，没有改文件"},
                    "requirements": [
                        {"id": "R1", "status": "done",
                         "evidence": "门户页面、运营接口与 MCP 工具都实测过"}
                    ]
                }),
            ),
            Scripted::Text("全部功能都测过了。"),
        ],
        false,
    )
    .await;
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, objective),
            vec![ContentPart::Text {
                text: objective.into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        report.outcome,
        leveler_lifecycle::TaskOutcome::Completed,
        "a delivered model judgement completes the goal: {report:?}"
    );
    assert!(
        report.completion_warnings.is_empty(),
        "{:?}",
        report.completion_warnings
    );
    let verification = report.verification.expect("a verification report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Reported,
        "{verification:?}"
    );
    assert_eq!(
        verification.records[0].state,
        leveler_lifecycle::VerificationRecordState::Reported
    );
    let goals = goal_records(&fx).await;
    assert_eq!(goals[0].state, leveler_storage::GoalState::Settled);
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// F-11: a second commit with a different objective and no explicit relation
/// must be refused, not silently adopted into the running goal.
#[tokio::test]
async fn a_commit_without_a_relation_is_refused_instead_of_silently_adopting() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("第一阶段完成，后面的还没做。"),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": "把清单剩下的部分做完",
                    "acceptance": ["stage-2.txt 存在"]
                }),
            ),
            Scripted::Text("还在继续。"),
        ],
        false,
    )
    .await;
    fx.runtime.cancel_after.store(2, Ordering::SeqCst);
    let first = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(first.is_err(), "the interrupted window reports no success");
    let owed = goal_records(&fx).await;
    assert_eq!(owed.len(), 1);
    let goal_id = owed[0].id.clone();
    let acceptance = owed[0].acceptance.clone();
    let objective = owed[0].objective.clone();

    let mut events = Vec::new();
    let _ = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: "把清单剩下的部分做完".into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await;

    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        1,
        "no second goal may be opened without an explicit relation: {goals:?}"
    );
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].objective, objective);
    assert_eq!(
        goals[0].acceptance, acceptance,
        "the old acceptance must not be replaced or widened"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            leveler_engine::EngineEvent::ToolCallFinished {
                name,
                is_error: true,
                preview,
                ..
            } if name == "commit_task" && preview.contains("task_relation_required")
        )),
        "the refusal must name the missing relation: {events:?}"
    );
}

/// F-11: an explicit `new` relation opens an independent goal with its own
/// objective/acceptance; the old running goal is untouched.
#[tokio::test]
async fn an_explicit_new_relation_opens_an_independent_goal() {
    let fx = fixture(
        vec![
            Scripted::commit(),
            Scripted::Text("第一阶段完成，后面的还没做。"),
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": "把清单剩下的部分做完",
                    "acceptance": ["stage-2.txt 存在"],
                    "task_relation": "new"
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "blocked", "summary": "independent task paused"}),
            ),
            Scripted::Text("独立任务暂时阻塞。"),
        ],
        false,
    )
    .await;
    fx.runtime.cancel_after.store(2, Ordering::SeqCst);
    let first = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |_| {},
            fx.cancel.clone(),
        )
        .await;
    assert!(first.is_err(), "the interrupted window reports no success");
    let old = goal_records(&fx).await;
    assert_eq!(old.len(), 1);
    let old_id = old[0].id.clone();
    let old_acceptance = old[0].acceptance.clone();

    let _ = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: "把清单剩下的部分做完".into(),
            }],
            &mut |_| {},
            CancellationToken::new(),
        )
        .await;

    let goals = goal_records(&fx).await;
    assert_eq!(
        goals.len(),
        2,
        "an explicit new task gets its own goal: {goals:?}"
    );
    let old = goals.iter().find(|goal| goal.id == old_id).unwrap();
    assert_eq!(old.acceptance, old_acceptance, "the old task is untouched");
    assert_eq!(
        old.state,
        leveler_storage::GoalState::Running,
        "the old goal still owes its work"
    );
    let new = goals.iter().find(|goal| goal.id != old_id).unwrap();
    assert_eq!(new.objective, "把清单剩下的部分做完");
    assert_eq!(new.acceptance, vec!["stage-2.txt 存在".to_string()]);
    assert_ne!(
        new.acceptance, old.acceptance,
        "the new task must not inherit the old acceptance"
    );
}

/// B12: a background process that modifies the workspace after a verification
/// pass must expire that pass. The modification is learned from the durable
/// settlement the production `wait_task` returns, so the model cannot carry a
/// stale pass into completion.
#[tokio::test]
async fn b12_a_background_write_expires_the_verification_it_followed() {
    let fx = fixture_with_mode(
        vec![
            Scripted::commit(),
            Scripted::run_tests(),
            Scripted::Tool(
                "run_command",
                serde_json::json!({
                    "program": "sh",
                    "args": ["-c", "sleep 0.1; printf 'background' > background-write.txt"],
                    "background": true
                }),
            ),
            Scripted::WaitLatestBackground,
            Scripted::complete(),
            Scripted::run_tests(),
            Scripted::complete(),
            Scripted::Text("后台写入了工作区，已重新验证后完成。"),
        ],
        false,
        PermissionProfile::FullAccess,
    )
    .await;

    leveler_test_support::git::init_repo(fx.dir.path());
    std::fs::write(fx.dir.path().join("seed.txt"), "seed\n").unwrap();
    leveler_test_support::git::run(fx.dir.path(), &["add", "-A"]);
    leveler_test_support::git::run(fx.dir.path(), &["commit", "-qm", "seed"]);

    let mut refusals = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec(&fx),
            vec![ContentPart::Text {
                text: USER_REQUEST.into(),
            }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && kind == "verification_refused"
                {
                    refusals.push(detail.to_string());
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        fx.dir.path().join("background-write.txt").is_file(),
        "the real background process must have written the workspace"
    );
    assert_eq!(
        refusals.len(),
        1,
        "the stale pass must be refused exactly once: {refusals:?}; report={report:?}"
    );
    assert!(
        refusals[0].contains("verification expired")
            || refusals[0].contains("before the most recent file change"),
        "the refusal must name freshness: {}",
        refusals[0]
    );
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "the re-run must permit completion: {report:?}"
    );
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Completed);
}

/// Every tool result the scripted model was shown, in call order.
fn tool_results(fx: &Fixture) -> Vec<String> {
    fx.runtime
        .requests
        .lock()
        .unwrap()
        .iter()
        .flat_map(|request| request.messages.iter())
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.clone()),
            _ => None,
        })
        .collect()
}

fn tool_result_containing(fx: &Fixture, needle: &str) -> String {
    tool_results(fx)
        .into_iter()
        .find(|content| content.contains(needle))
        .unwrap_or_else(|| panic!("no tool result contained `{needle}`"))
}

/// A malformed acceptance element names the exact array index, the actual JSON
/// type and the allowed shape, so the model can repair the call instead of
/// guessing what the generic contract sentence meant.
#[tokio::test]
async fn a_malformed_acceptance_entry_names_the_index_and_the_actual_type() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    "acceptance": ["go test ./... 通过", 42]
                }),
            ),
            Scripted::Text("这条声明没有登记成功。"),
        ],
        false,
    )
    .await;

    chat(&fx).await;

    let result = tool_result_containing(&fx, "acceptance[1]");
    assert!(result.contains("must be a string"), "{result}");
    assert!(result.contains("number"), "{result}");
    assert!(result.contains("Fix:"), "{result}");
    assert!(
        goal_records(&fx).await.is_empty(),
        "no malformed declaration may register a goal"
    );
}

/// More checks than the schema allows is a grouping decision, and the error
/// says so instead of repeating the generic contract.
#[tokio::test]
async fn too_many_acceptance_checks_ask_the_model_to_group() {
    let acceptance: Vec<String> = (0..21).map(|index| format!("检查 {index}")).collect();
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    "acceptance": acceptance
                }),
            ),
            Scripted::Text("无法以这么多条验收登记。"),
        ],
        false,
    )
    .await;

    chat(&fx).await;

    let result = tool_result_containing(&fx, "acceptance");
    assert!(result.contains("21"), "{result}");
    assert!(result.contains("20"), "{result}");
    assert!(result.contains("group"), "{result}");
}

/// The user's text is the durable objective. When it is present, the model's
/// `objective` is replaced by it and must not be able to veto the declaration
/// by being absent or longer than the model-facing limit.
#[tokio::test]
async fn the_users_text_replaces_the_model_objective_without_duplicate_validation() {
    for arguments in [
        serde_json::json!({
            "acceptance": ["go test ./... 通过", "MCP 读写工具与页面能力一致"]
        }),
        serde_json::json!({
            "objective": "x".repeat(4001),
            "acceptance": ["go test ./... 通过", "MCP 读写工具与页面能力一致"]
        }),
    ] {
        let fx = fixture(
            vec![
                Scripted::Tool("commit_task", arguments),
                Scripted::run_tests(),
                Scripted::complete(),
            ],
            false,
        )
        .await;

        let report = chat(&fx).await;

        assert_eq!(
            report.outcome,
            leveler_lifecycle::TaskOutcome::Completed,
            "{report:?}"
        );
        let goals = goal_records(&fx).await;
        assert_eq!(goals.len(), 1, "the declaration must bind one task");
        assert_eq!(
            goals[0].objective, USER_REQUEST,
            "the durable objective is the user's own text"
        );
    }
}

/// A relation with the wrong JSON type is not the same fact as an omitted
/// relation. It must be named, not silently ignored.
#[tokio::test]
async fn a_task_relation_with_the_wrong_type_is_named() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    "acceptance": ["go test ./... 通过", "MCP 读写工具与页面能力一致"],
                    "task_relation": 7
                }),
            ),
            Scripted::Text("登记失败。"),
        ],
        false,
    )
    .await;

    chat(&fx).await;

    let result = tool_result_containing(&fx, "task_relation");
    assert!(result.contains("string"), "{result}");
    assert!(result.contains("number"), "{result}");
    assert!(
        goal_records(&fx).await.is_empty(),
        "no malformed declaration may register a goal"
    );
}

/// A blank check is not a check. The error names the exact element so the
/// model can repair the array instead of guessing which entry it lost.
#[tokio::test]
async fn an_empty_acceptance_entry_names_its_index() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    "acceptance": ["go test ./... 通过", "   "]
                }),
            ),
            Scripted::Text("登记失败。"),
        ],
        false,
    )
    .await;

    chat(&fx).await;

    let result = tool_result_containing(&fx, "acceptance[1]");
    assert!(result.contains("empty"), "{result}");
    assert!(result.contains("Fix:"), "{result}");
}

/// An over-long check reports both the measured length and the limit, so the
/// model knows how much to remove rather than retrying blindly.
#[tokio::test]
async fn an_over_long_acceptance_entry_names_its_length_and_limit() {
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": USER_REQUEST,
                    "acceptance": ["x".repeat(501)]
                }),
            ),
            Scripted::Text("登记失败。"),
        ],
        false,
    )
    .await;

    chat(&fx).await;

    let result = tool_result_containing(&fx, "acceptance[0]");
    assert!(result.contains("501"), "{result}");
    assert!(result.contains("500"), "{result}");
    assert!(result.contains("Fix:"), "{result}");
}

/// A background verification run is evidence for the workspace version it
/// STARTED on, not the version that happens to be current when the runtime
/// collects its result. A test that exits 0 while the model was editing the
/// tree cannot prove the tree the goal is about to complete on.
///
/// The barrier is deterministic: the background script signals that it really
/// started, the edit waits for that signal, and the test waits for the edit.
/// The barrier is a POSIX shell script, so the fixture runs on Unix hosts.
#[cfg(unix)]
#[tokio::test]
async fn a_background_test_that_ran_while_the_workspace_changed_cannot_complete_the_goal() {
    const REQUEST: &str = "运行 sh run-tests.sh 验证结果，并在改动完成后再次验证。";
    let barrier = tempfile::tempdir().unwrap();
    let started = barrier.path().join("started.flag");
    let go = barrier.path().join("go.flag");
    let runner = format!(
        "#!/bin/sh\n: > '{}'\ni=0\nwhile [ ! -f '{}' ]; do\n  i=$((i+1))\n  \
         if [ \"$i\" -gt 3000 ]; then exit 7; fi\n  sleep 0.01\ndone\nexit 0\n",
        started.display(),
        go.display()
    );
    let edit = format!(
        "i=0; while [ ! -f '{}' ]; do i=$((i+1)); \
         if [ \"$i\" -gt 3000 ]; then exit 7; fi; sleep 0.01; done; \
         printf 'changed\\n' >> src.txt; : > '{}'",
        started.display(),
        go.display()
    );
    let complete = |evidence: &str| {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "测试通过",
                "verification": {"status": "passed", "detail": "sh run-tests.sh"},
                "requirements": [{"id": "R1", "status": "done", "evidence": evidence}]
            }),
        )
    };
    let fx = fixture_with_mode(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["sh run-tests.sh 通过"],
                    "requirements": [{
                        "kind": "tests",
                        "text": "sh run-tests.sh 通过",
                        "target": "sh run-tests.sh",
                        "source_quote": "运行 sh run-tests.sh 验证结果"
                    }]
                }),
            ),
            Scripted::Tool(
                "run_command",
                serde_json::json!({
                    "program": "sh", "args": ["run-tests.sh"], "background": true
                }),
            ),
            Scripted::Tool(
                "run_command",
                serde_json::json!({"program": "sh", "args": ["-c", edit]}),
            ),
            Scripted::WaitLatestBackground,
            complete("sh run-tests.sh exited 0"),
            Scripted::run_tests(),
            complete("the run after the edit exited 0"),
            Scripted::Text("改动完成后重新运行了测试并通过。"),
        ],
        false,
        PermissionProfile::FullAccess,
    )
    .await;
    std::fs::write(fx.dir.path().join("run-tests.sh"), runner).unwrap();
    // A git baseline is what lets the command tool report the files it
    // changed; without one the edit would be invisible to the evidence
    // ledger and the test would not exercise the version window at all.
    leveler_test_support::git::init_repo(fx.dir.path());
    std::fs::write(fx.dir.path().join("seed.txt"), "seed\n").unwrap();
    leveler_test_support::git::run(fx.dir.path(), &["add", "-A"]);
    leveler_test_support::git::run(fx.dir.path(), &["commit", "-qm", "seed"]);

    let mut refusals = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && (kind == "verification_refused" || kind == "requirements_refused")
                {
                    refusals.push(detail.to_string());
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        fx.dir.path().join("src.txt").is_file(),
        "the controlled edit must really have happened: {:?}",
        tool_results(&fx)
    );
    assert_eq!(
        refusals.len(),
        1,
        "the run that started before the edit must be refused exactly once: {refusals:?}"
    );
    assert!(
        refusals[0].contains("sh run-tests.sh")
            && refusals[0].contains("workspace changed while it was running"),
        "the refusal must name the command and the version inconsistency: {}",
        refusals[0]
    );
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "the rerun after the edit must permit completion: {report:?}"
    );
    let verification = report.verification.expect("an accepted completion report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified
    );
    let record = &verification.records[0];
    assert!(
        record.call_id.as_deref().is_some(),
        "the accepted evidence names its execution: {record:?}"
    );
    assert_eq!(
        record.started_workspace_version, record.finished_workspace_version,
        "the accepted evidence must cover one workspace version: {record:?}"
    );
    assert_eq!(
        record.finished_workspace_version, record.current_workspace_version,
        "the accepted evidence must be current when the goal completes: {record:?}"
    );
}

/// A first requirements refusal is a new gate verdict, not a continuation of
/// the citation-refusal streak. Real GLM runs had two citation refusals, then
/// a first `tests` requirement refusal; the shared counter stopped the goal as
/// `Incomplete` before the model could answer the new verdict, even though the
/// hidden acceptance had already passed.
#[tokio::test]
async fn a_first_requirements_refusal_does_not_inherit_the_citation_recovery_budget() {
    const REQUEST: &str = "创建 missing.txt，完成后确认。";
    let complete = || {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "missing.txt 已创建",
                "verification": {
                    "status": "not_applicable",
                    "detail": "the artifact is checked against the workspace"
                },
                "requirements": [
                    {"id": "R1", "status": "done", "evidence": "created missing.txt"}
                ]
            }),
        )
    };
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["missing.txt 存在"]
                }),
            ),
            // Two citation refusals consume the citation recovery budget.
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "missing.txt 已创建",
                    "verification": {"status": "passed", "detail": "no such command"}
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "missing.txt 已创建",
                    "verification": {"status": "passed", "detail": "call_id:call-1 extra"}
                }),
            ),
            // The requirement set arrives after the citation streak. Its first
            // refusal is a different verdict and must buy its own recovery
            // round.
            Scripted::Tool(
                "declare_scope",
                serde_json::json!({
                    "requirements": [{
                        "kind": "artifact",
                        "text": "missing.txt 存在",
                        "target": "missing.txt",
                        "source_quote": "创建 missing.txt"
                    }]
                }),
            ),
            complete(),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "missing.txt", "content": "x\n"}),
            ),
            complete(),
            Scripted::Text("missing.txt 已创建。"),
        ],
        false,
    )
    .await;

    let mut refusals = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && (kind == "verification_refused" || kind == "requirements_refused")
                {
                    refusals.push((kind.clone(), detail.clone()));
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        refusals.len(),
        3,
        "two citation refusals and one requirement refusal: {refusals:?}"
    );
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "the new requirements verdict must not stop the goal before it is answered: {report:?}"
    );
    assert!(fx.dir.path().join("missing.txt").is_file());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// Once a requirement set exists, the goal-wide citation field is not a second
/// gate: a bogus citation does not refuse the completion, and it does not hide
/// a real missing requirement fact. This is the `go vet`-vs-`go test` shape
/// from the real samples, stated as a contract.
#[tokio::test]
async fn a_requirement_set_with_a_bad_citation_is_judged_only_by_its_requirements() {
    const REQUEST: &str = "创建 missing.txt，完成后确认。";
    let complete = || {
        Scripted::Tool(
            "update_goal",
            serde_json::json!({
                "status": "complete",
                "summary": "missing.txt 已创建",
                "verification": {
                    "status": "passed",
                    "detail": "call_id:call-does-not-exist"
                }
            }),
        )
    };
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["missing.txt 存在"],
                    "requirements": [{
                        "kind": "artifact",
                        "text": "missing.txt 存在",
                        "target": "missing.txt",
                        "source_quote": "创建 missing.txt"
                    }]
                }),
            ),
            // The bogus citation is ignored; the missing artifact is the only
            // verdict.
            complete(),
            Scripted::Tool(
                "write_file",
                serde_json::json!({"path": "missing.txt", "content": "x\n"}),
            ),
            complete(),
            Scripted::Text("missing.txt 已创建。"),
        ],
        false,
    )
    .await;

    let mut refusals = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && (kind == "verification_refused" || kind == "requirements_refused")
                {
                    refusals.push((kind.clone(), detail.clone()));
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        refusals.len(),
        1,
        "only the requirement gate judges this completion: {refusals:?}"
    );
    assert_eq!(refusals[0].0, "requirements_refused", "{refusals:?}");
    assert!(refusals[0].1.contains("missing.txt"), "{refusals:?}");
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "the corrected completion is accepted: {report:?}"
    );
    assert!(fx.dir.path().join("missing.txt").is_file());
    std::fs::remove_dir_all(fx.dir.path()).ok();
}

/// The ordinary background case must stay ordinary: a suite that starts and
/// finishes on one workspace version satisfies its declared `tests` contract,
/// records the window it covered, and adds no warning or extra gate.
#[tokio::test]
async fn a_normal_background_verification_completes_as_verified() {
    let runner = test_runner_label();
    let request = format!("在后台运行 {runner} 验证结果。");
    let mut background = test_runner_call();
    background
        .as_object_mut()
        .unwrap()
        .insert("background".into(), serde_json::json!(true));
    let fx = fixture_with_mode(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": &request,
                    "acceptance": [format!("{runner} 通过")],
                    "requirements": [{
                        "kind": "tests",
                        "text": format!("{runner} 通过"),
                        "target": runner,
                        "source_quote": format!("在后台运行 {runner} 验证结果")
                    }]
                }),
            ),
            Scripted::Tool("run_command", background),
            Scripted::WaitLatestBackground,
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "后台测试通过",
                    "verification": {"status": "passed", "detail": runner},
                    "requirements": [{
                        "id": "R1", "status": "done",
                        "evidence": format!("the background run of {runner} exited 0")
                    }]
                }),
            ),
            Scripted::Text("后台测试已通过。"),
        ],
        false,
        PermissionProfile::FullAccess,
    )
    .await;
    leveler_test_support::git::init_repo(fx.dir.path());
    std::fs::write(fx.dir.path().join("seed.txt"), "seed\n").unwrap();
    leveler_test_support::git::run(fx.dir.path(), &["add", "-A"]);
    leveler_test_support::git::run(fx.dir.path(), &["commit", "-qm", "seed"]);

    let mut refusals = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, &request),
            vec![ContentPart::Text {
                text: request.clone(),
            }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && (kind == "verification_refused" || kind == "requirements_refused")
                {
                    refusals.push(detail.to_string());
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(refusals.is_empty(), "{refusals:?}");
    assert_eq!(
        report.stop_reason,
        leveler_agent::StopReason::Completed,
        "{report:?}"
    );
    assert!(
        report.completion_warnings.is_empty(),
        "a normal background verification must not add a warning: {report:?}"
    );
    let verification = report.verification.expect("an accepted completion report");
    assert_eq!(
        verification.status,
        leveler_lifecycle::VerificationStatus::Verified
    );
    let record = &verification.records[0];
    assert_eq!(record.call_id.as_deref(), Some("call-2"));
    assert_eq!(
        record.started_workspace_version, record.finished_workspace_version,
        "{record:?}"
    );
    assert_eq!(
        record.finished_workspace_version, record.current_workspace_version,
        "{record:?}"
    );
}

/// When the version-inconsistent run cannot be replaced by a passing current
/// run, the honest terminal is blocked — not a downgraded Reported completion
/// and not a fabricated Verified one.
#[tokio::test]
async fn a_stale_background_test_without_a_valid_rerun_blocks_honestly() {
    const REQUEST: &str = "后台运行 sh run-tests.sh，并在改动后保持测试证据有效。";
    let barrier = tempfile::tempdir().unwrap();
    let started = barrier.path().join("started.flag");
    let go = barrier.path().join("go.flag");
    let runner = format!(
        "#!/bin/sh\n: > '{}'\ni=0\nwhile [ ! -f '{}' ]; do\n  i=$((i+1))\n  \
         if [ \"$i\" -gt 3000 ]; then exit 7; fi\n  sleep 0.01\ndone\nexit 0\n",
        started.display(),
        go.display()
    );
    // The edit lands, then the environment removes the declared runner: the
    // suite that passed is stale and cannot be rerun at the current version.
    let edit = format!(
        "i=0; while [ ! -f '{}' ]; do i=$((i+1)); \
         if [ \"$i\" -gt 3000 ]; then exit 7; fi; sleep 0.01; done; \
         printf 'changed\\n' >> src.txt; rm -f run-tests.sh; : > '{}'",
        started.display(),
        go.display()
    );
    let fx = fixture_with_mode(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["sh run-tests.sh 通过"],
                    "requirements": [{
                        "kind": "tests",
                        "text": "sh run-tests.sh 通过",
                        "target": "sh run-tests.sh",
                        "source_quote": "后台运行 sh run-tests.sh"
                    }]
                }),
            ),
            Scripted::Tool(
                "run_command",
                serde_json::json!({
                    "program": "sh", "args": ["run-tests.sh"], "background": true
                }),
            ),
            Scripted::Tool(
                "run_command",
                serde_json::json!({"program": "sh", "args": ["-c", edit]}),
            ),
            Scripted::WaitLatestBackground,
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "测试通过",
                    "verification": {"status": "passed", "detail": "sh run-tests.sh"},
                    "requirements": [{
                        "id": "R1", "status": "done",
                        "evidence": "the background run of sh run-tests.sh exited 0"
                    }]
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "blocked",
                    "blocked_kind": "external",
                    "summary": "run-tests.sh 已被移除，无法在当前版本重新取得通过证据"
                }),
            ),
        ],
        false,
        PermissionProfile::FullAccess,
    )
    .await;
    std::fs::write(fx.dir.path().join("run-tests.sh"), runner).unwrap();
    leveler_test_support::git::init_repo(fx.dir.path());
    std::fs::write(fx.dir.path().join("seed.txt"), "seed\n").unwrap();
    leveler_test_support::git::run(fx.dir.path(), &["add", "-A"]);
    leveler_test_support::git::run(fx.dir.path(), &["commit", "-qm", "seed"]);

    let mut refusals = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| {
                if let leveler_engine::EngineEvent::GoalIntercepted { kind, detail } = event
                    && (kind == "verification_refused" || kind == "requirements_refused")
                {
                    refusals.push(detail.to_string());
                }
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        refusals.len(),
        1,
        "the stale pass must be refused exactly once: {refusals:?}"
    );
    assert!(
        refusals[0].contains("sh run-tests.sh")
            && refusals[0].contains("workspace changed while it was running"),
        "{refusals:?}"
    );
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Blocked);
    assert_eq!(report.outcome, leveler_lifecycle::TaskOutcome::Blocked);
    assert!(
        report.verification.is_none(),
        "a blocked goal carries no accepted completion report: {report:?}"
    );
    let goals = goal_records(&fx).await;
    assert_eq!(
        goals[0].state,
        leveler_storage::GoalState::Running,
        "the unmet tests obligation keeps the goal owed: {goals:?}"
    );
}

/// A later `commit_task` on an existing goal cannot replace or erase the
/// requirement set the first declaration recorded. The original real session
/// was audited for exactly this risk: a schema-rejected first declaration was
/// followed by a second one, and the question was whether the retry could
/// weaken what the user had been promised. For an EXISTING goal the seeds are
/// ignored by the binder; the recorded history is the authority.
#[tokio::test]
async fn a_recommit_cannot_drop_a_recorded_requirement() {
    const TASK: &str = "实现 A 功能并交付";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": TASK,
                    "acceptance": ["交付 A"],
                    "requirements": [{
                        "kind": "named",
                        "text": "交付 A 功能",
                        "source_quote": "实现 A 功能"
                    }]
                }),
            ),
            Scripted::Text("A 功能已经完成，等待最终验收。"),
        ],
        false,
    )
    .await;
    let _ = chat_with_request(&fx, TASK, CancellationToken::new()).await;

    {
        let mut script = fx.runtime.script.lock().unwrap();
        script.clear();
        script.extend(vec![
            // The retry names a different acceptance and no requirements.
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": "新的描述",
                    "acceptance": ["只要说明就够了"],
                    "task_relation": "continue"
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "complete",
                    "summary": "完成",
                    "verification": {"status": "not_applicable", "detail": "no executable check"}
                }),
            ),
            Scripted::Text("当前实现说明。"),
        ]);
    }
    let second = chat_with_request(&fx, "继续", CancellationToken::new()).await;

    let mut texts = Vec::new();
    for payload in leveler_storage::MessageRepository::new(&fx.db)
        .load(&fx.session)
        .await
        .unwrap()
    {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) else {
            continue;
        };
        if let Some(parts) = value.get("content").and_then(|content| content.as_array()) {
            for part in parts {
                if let Some(text) = part.pointer("/result/content").and_then(|v| v.as_str()) {
                    texts.push(text.to_string());
                }
            }
        }
    }
    assert!(
        texts.iter().any(|text| text.contains("R1")),
        "the recorded requirement is still owed and named: {texts:?}"
    );
    assert_ne!(
        second.stop_reason,
        leveler_agent::StopReason::Completed,
        "a completion that ignores the recorded requirement is refused"
    );
}

/// `summary` is the terminal account of a resolution: for `yield` it is what
/// the window accomplished and what remains, and it is the text the user
/// receives when the model wrote no separate final answer. The schema already
/// requires it, but the runtime used to accept an omission and substitute an
/// empty string. A silent empty terminal is worse than one precise refusal.
#[tokio::test]
async fn a_resolution_without_a_summary_is_refused_then_the_summary_is_delivered() {
    const REQUEST: &str = "先写报告大纲，再继续完成报告";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["报告大纲存在"],
                    "task_relation": "continue"
                }),
            ),
            // The schema requires `summary`; the runtime must enforce the
            // same contract instead of accepting an empty terminal.
            Scripted::Tool("update_goal", serde_json::json!({"status": "yield"})),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "yield",
                    "summary": "this window wrote the outline; the report body remains"
                }),
            ),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refusals: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "missing_summary" =>
            {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        refusals.len(),
        1,
        "the omission is refused once, with the field named: {events:?}"
    );
    assert!(
        refusals[0].contains("summary"),
        "the refusal names the missing field: {refusals:?}"
    );
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Yielded);
    assert_eq!(
        report.final_text,
        "this window wrote the outline; the report body remains"
    );
}

/// A whitespace-only account is the same omission spelled differently: the
/// runtime trims before the non-empty check. It is refused exactly once, and
/// the next valid account is delivered.
#[tokio::test]
async fn a_resolution_with_a_blank_summary_is_refused_then_the_summary_is_delivered() {
    const REQUEST: &str = "先写报告大纲，再继续完成报告";
    let fx = fixture(
        vec![
            Scripted::Tool(
                "commit_task",
                serde_json::json!({
                    "objective": REQUEST,
                    "acceptance": ["报告大纲存在"],
                    "task_relation": "continue"
                }),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({"status": "yield", "summary": "   "}),
            ),
            Scripted::Tool(
                "update_goal",
                serde_json::json!({
                    "status": "yield",
                    "summary": "this window wrote the outline; the report body remains"
                }),
            ),
        ],
        false,
    )
    .await;
    let mut events = Vec::new();
    let report = fx
        .coding
        .chat(
            &fx.session,
            &spec_for(&fx, REQUEST),
            vec![ContentPart::Text {
                text: REQUEST.into(),
            }],
            &mut |event| events.push(event),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let refusals: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            leveler_engine::EngineEvent::GoalIntercepted { kind, detail }
                if kind == "missing_summary" =>
            {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        refusals.len(),
        1,
        "the blank account is refused once: {events:?}"
    );
    assert!(
        refusals[0]
            .chars()
            .all(|character| character == '"' || character.is_whitespace()),
        "the refusal observes the blank account: {refusals:?}"
    );
    assert_eq!(report.stop_reason, leveler_agent::StopReason::Yielded);
    assert_eq!(
        report.final_text,
        "this window wrote the outline; the report body remains"
    );
}
