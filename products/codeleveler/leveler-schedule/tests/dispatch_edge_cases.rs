//! The dispatcher's terminal-state and observation edges.
//!
//! Correlation is a delivery identity, not an event order: the dispatcher
//! polls the runtime's snapshot and selects the execution that carries its own
//! `CommandId`. These tests pin the consequences — an execution that starts
//! after the first observation is still found, a foreign look-alike seen
//! first never wins, and a snapshot that does not answer is not a terminal
//! outcome. The action is not sent a second time. `Unknown` is recorded only
//! when the run deadline passes without an authoritative terminal, or when
//! delivery itself did not settle.

#![cfg(unix)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use leveler_client_protocol::{
    ClientCommand, ClientError, CommandEnvelope, CommandId, InteractiveRuntimeClient,
    PermissionProfile, RuntimeEvent, SessionId, UiSessionSnapshot, UiUserShell,
};
use leveler_local_transport::{CreateSessionRequest, LocalRuntimeService, SessionBootstrap};
use leveler_schedule::{
    Dispatcher, NewScheduleDefinition, RunState, RuntimeConnector, ScheduleStore, ScheduleTrigger,
    UnattendedRequest,
};
use tokio::sync::{Barrier, broadcast};

const COMMAND: &str = "printf 'edge\\n'";

type SnapshotFn = Box<
    dyn FnMut(&[CommandEnvelope]) -> Result<Vec<UiUserShell>, ClientError> + Send + Sync + 'static,
>;

struct ScriptedRuntime {
    session: SessionId,
    delivered: Mutex<Vec<CommandEnvelope>>,
    snapshots: Mutex<SnapshotFn>,
    /// The first delivery is accepted but its acknowledgement is lost.
    lose_ack_once: AtomicBool,
    /// When set, a run delivery waits until every claim in the pass delivered.
    deliver_barrier: Option<Arc<Barrier>>,
    events: broadcast::Sender<RuntimeEvent>,
}

impl ScriptedRuntime {
    fn new<F>(snapshots: F) -> Self
    where
        F: FnMut(&[CommandEnvelope]) -> Result<Vec<UiUserShell>, ClientError>
            + Send
            + Sync
            + 'static,
    {
        let (events, _) = broadcast::channel(8);
        Self {
            session: SessionId::new("sess-edge"),
            delivered: Mutex::new(Vec::new()),
            snapshots: Mutex::new(Box::new(snapshots)),
            lose_ack_once: AtomicBool::new(false),
            deliver_barrier: None,
            events,
        }
    }

    fn with_deliver_barrier(mut self, barrier: Arc<Barrier>) -> Self {
        self.deliver_barrier = Some(barrier);
        self
    }

    fn with_lost_ack(self) -> Self {
        self.lose_ack_once.store(true, Ordering::SeqCst);
        self
    }

    fn shell(origin: &CommandId, status: &str, exit_code: Option<i32>) -> UiUserShell {
        UiUserShell {
            id: leveler_core::UserShellId::new("ush-scripted"),
            origin_command_id: Some(origin.clone()),
            command: COMMAND.into(),
            cwd: "/tmp".into(),
            status: status.into(),
            elapsed_secs: 1,
            exit_code,
            output_tail: String::new(),
            output_truncated: false,
            full_output: None,
            task_id: None,
        }
    }

    fn snapshot_with(session: &SessionId, shells: Vec<UiUserShell>) -> UiSessionSnapshot {
        UiSessionSnapshot {
            identity: None,
            history: None,
            id: session.clone(),
            execution_workspace: None,
            repository: None,
            goal: "Scheduled action: edge".into(),
            title: None,
            task_status: None,
            task_terminal: None,
            model: None,
            configured_model: None,
            model_switch: None,
            mode: PermissionProfile::Assisted,
            permission_contract: leveler_client_protocol::PermissionContract::V1,
            branch: None,
            status: "idle".into(),
            finalization_stage: None,
            messages: Vec::new(),
            pending_interactions: Vec::new(),
            available_models: Vec::new(),
            vision: false,
            last_sequence: None,
            latest_turn_ordinal: None,
            active_tools: Vec::new(),
            interrupted_tool_calls: Vec::new(),
            active_background_tasks: Vec::new(),
            background_tasks: Vec::new(),
            plan: None,
            diff: None,
            checkpoints: Vec::new(),
            recaps: Vec::new(),
            user_shells: shells,
            completion_report: None,
            thinking: None,
            work_profile: None,
            collaboration: None,
            execution_task: None,
            children: Vec::new(),
            foreign_origin: None,
            startup_recovery: None,
        }
    }

    fn run_envelopes(&self) -> Vec<CommandEnvelope> {
        self.delivered
            .lock()
            .unwrap()
            .iter()
            .filter(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
            .cloned()
            .collect()
    }

    fn cancel_envelopes(&self) -> Vec<CommandEnvelope> {
        self.delivered
            .lock()
            .unwrap()
            .iter()
            .filter(|envelope| matches!(envelope.command, ClientCommand::CancelUserShell { .. }))
            .cloned()
            .collect()
    }
}

#[async_trait]
impl InteractiveRuntimeClient for ScriptedRuntime {
    async fn send(&self, _command: ClientCommand) -> Result<(), ClientError> {
        Ok(())
    }

    async fn deliver(&self, envelope: CommandEnvelope) -> Result<(), ClientError> {
        let is_run = matches!(envelope.command, ClientCommand::RunUserShell { .. });
        self.delivered.lock().unwrap().push(envelope);
        if is_run && let Some(barrier) = &self.deliver_barrier {
            barrier.wait().await;
        }
        if is_run && self.lose_ack_once.swap(false, Ordering::SeqCst) {
            // The runtime accepted and started the action; only the
            // acknowledgement back to the dispatcher was lost.
            return Err(ClientError::OutcomeUnknown(
                "the connection closed before the acknowledgement".into(),
            ));
        }
        Ok(())
    }

    fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.events.subscribe()
    }

    async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
        if session_id != &self.session {
            return Err(ClientError::SessionNotFound(session_id.clone()));
        }
        let delivered = self.delivered.lock().unwrap().clone();
        let shells = (self.snapshots.lock().unwrap())(&delivered)?;
        Ok(Self::snapshot_with(session_id, shells))
    }
}

#[async_trait]
impl LocalRuntimeService for ScriptedRuntime {
    async fn create_session(
        &self,
        _request: CreateSessionRequest,
    ) -> Result<SessionBootstrap, ClientError> {
        Ok(SessionBootstrap {
            session: Self::snapshot_with(&self.session, Vec::new()),
            context_window: 0,
            notice: None,
        })
    }
}

struct StaticConnector {
    runtime: Arc<ScriptedRuntime>,
}

#[async_trait]
impl RuntimeConnector for StaticConnector {
    async fn connect(&self, _workspace: &Path) -> Result<Arc<dyn LocalRuntimeService>, String> {
        Ok(self.runtime.clone())
    }
}

/// Connects for the first dispatch, then behaves as a runtime that crashed:
/// the run was delivered but observation can no longer reach it.
struct FlakyConnector {
    runtime: Arc<ScriptedRuntime>,
    calls: AtomicUsize,
    fail_after: usize,
}

#[async_trait]
impl RuntimeConnector for FlakyConnector {
    async fn connect(&self, _workspace: &Path) -> Result<Arc<dyn LocalRuntimeService>, String> {
        if self.calls.fetch_add(1, Ordering::SeqCst) >= self.fail_after {
            return Err("the runtime is gone".into());
        }
        Ok(self.runtime.clone())
    }
}

struct Fixture {
    store: ScheduleStore,
    definition_id: leveler_schedule::ScheduleId,
    _tmp: tempfile::TempDir,
}

async fn fixture(runtime: &ScriptedRuntime, timeout: Duration) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let store = ScheduleStore::open(&tmp.path().join("schedules.db"))
        .await
        .unwrap();
    let definition = store
        .create_definition(NewScheduleDefinition {
            name: "edge".into(),
            // The runtime connector ignores the workspace; the definition's
            // bound session is the one the dispatcher verifies.
            workspace: Some(workspace),
            action: leveler_schedule::ScheduleAction::Shell {
                command: COMMAND.into(),
            },
            trigger: ScheduleTrigger::Once {
                at: leveler_core::now() - chrono::Duration::seconds(1),
            },
            session_policy: leveler_schedule::SessionPolicy::Continue,
            overlap: leveler_schedule::OverlapPolicy::SkipIfRunning,
            mode: PermissionProfile::Assisted,
            permission_contract: leveler_client_protocol::PermissionContract::V2,
            model: None,
            timeout,
            misfire: leveler_schedule::MisfirePolicy::Skip,
            misfire_grace: Duration::from_secs(300),
            unattended: Some(UnattendedRequest {
                allow_external_side_effects: true,
            }),
        })
        .await
        .unwrap();
    store
        .set_session(&definition.id, &runtime.session)
        .await
        .unwrap();
    Fixture {
        definition_id: definition.id,
        store,
        _tmp: tmp,
    }
}

fn dispatcher(runtime: &Arc<ScriptedRuntime>, store: ScheduleStore) -> Dispatcher {
    Dispatcher::new(
        store,
        Arc::new(StaticConnector {
            runtime: runtime.clone(),
        }),
    )
    .with_lease(Duration::from_secs(30))
    .with_poll_interval(Duration::from_millis(10))
}

/// A run-now exercised the way the TUI, Desktop and agent tool do it: one
/// dispatcher scoped to the explicit occurrence, following its run. The shell
/// is visible as `running` first and reports `success` later; the run must
/// settle without any further dispatch pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_now_follow_settles_the_run_without_a_second_pass() {
    let observed = Arc::new(AtomicUsize::new(0));
    let counter = observed.clone();
    let runtime = Arc::new(ScriptedRuntime::new(
        move |delivered: &[CommandEnvelope]| {
            let Some(envelope) = delivered
                .iter()
                .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
            else {
                return Ok(Vec::new());
            };
            let seen = counter.fetch_add(1, Ordering::SeqCst);
            let status = if seen < 2 { "running" } else { "success" };
            Ok(vec![ScriptedRuntime::shell(
                &envelope.command_id,
                status,
                (seen >= 2).then_some(0),
            )])
        },
    ));
    let fixture = fixture(&runtime, Duration::from_secs(30)).await;
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();

    let state = dispatcher(&runtime, fixture.store.clone())
        .with_follow(true)
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();

    assert_eq!(state, Some(RunState::Succeeded));
    let run = fixture
        .store
        .run_for_occurrence(&occurrence.id)
        .await
        .unwrap()
        .expect("the run-now slot produced a run");
    assert_eq!(run.state, RunState::Succeeded);
    assert_eq!(run.exit_code, Some(0));
    assert!(run.finished_at.is_some());
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "following must observe the run, not deliver the action again"
    );
    assert!(
        observed.load(Ordering::SeqCst) >= 3,
        "the follower must observe past the first running snapshot"
    );
}

/// A followed run that outlives its timeout still ends in a terminal fact:
/// the shared deadline path cancels the execution and records `unknown`. The
/// action is not delivered again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_now_that_outlives_its_timeout_settles_unknown() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "running",
            None,
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(1)).await;
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();

    let state = dispatcher(&runtime, fixture.store.clone())
        .with_follow(true)
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();

    assert_eq!(state, Some(RunState::Unknown));
    let run = fixture
        .store
        .run_for_occurrence(&occurrence.id)
        .await
        .unwrap()
        .expect("the run-now slot produced a run");
    assert_eq!(run.state, RunState::Unknown);
    assert!(run.finished_at.is_some());
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "a timed-out run must not be delivered again"
    );
    assert_eq!(
        runtime.cancel_envelopes().len(),
        1,
        "the deadline must request one cancellation"
    );
}

/// A runtime that disappears after taking the run leaves no terminal record.
/// The follower cannot observe it, so the explicit request ends as `unknown`
/// at its factual deadline instead of staying `running` forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_now_whose_runtime_disappears_settles_unknown() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "running",
            None,
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(1)).await;
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();
    let dispatcher = Dispatcher::new(
        fixture.store.clone(),
        Arc::new(FlakyConnector {
            runtime: runtime.clone(),
            calls: AtomicUsize::new(0),
            // The dispatch connects once; every observation after it fails.
            fail_after: 1,
        }),
    )
    .with_lease(Duration::from_secs(30))
    .with_poll_interval(Duration::from_millis(10))
    .with_follow(true);

    let state = dispatcher
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();

    assert_eq!(state, Some(RunState::Unknown));
    let run = fixture
        .store
        .run_for_occurrence(&occurrence.id)
        .await
        .unwrap()
        .expect("the run-now slot produced a run");
    assert_eq!(run.state, RunState::Unknown);
    assert!(run.finished_at.is_some());
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "a run whose outcome is unknown must not be delivered again"
    );
}

/// A cancel request on a followed run reaches the runtime and settles the
/// shared `cancelled` fact; the shell is delivered once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_now_cancel_request_settles_cancelled() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        let cancelled = delivered
            .iter()
            .any(|envelope| matches!(envelope.command, ClientCommand::CancelUserShell { .. }));
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            if cancelled { "cancelled" } else { "running" },
            None,
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(30)).await;
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();
    let definition_id = fixture.definition_id.clone();
    let store = fixture.store.clone();
    let dispatcher = dispatcher(&runtime, store.clone()).with_follow(true);
    let occurrence_id = occurrence.id.clone();
    let running = tokio::spawn(async move { dispatcher.dispatch_occurrence(&occurrence_id).await });
    let mut run = None;
    for _ in 0..200 {
        run = store.run_for_occurrence(&occurrence.id).await.unwrap();
        if run.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(run.is_some(), "the claim must create a run");
    store
        .request_cancel_definition(&definition_id)
        .await
        .unwrap();
    let state = running.await.unwrap().unwrap();
    assert_eq!(state, Some(RunState::Cancelled));
    let run = store
        .run_for_occurrence(&occurrence.id)
        .await
        .unwrap()
        .expect("the run-now slot produced a run");
    assert_eq!(run.state, RunState::Cancelled);
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "cancel must not deliver the action a second time"
    );
    assert_eq!(
        runtime.cancel_envelopes().len(),
        1,
        "cancel must reach the runtime exactly once"
    );
}

/// Dispatching the same explicit slot again observes its existing terminal
/// run; it never creates a second execution.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settled_run_now_slot_is_not_executed_twice() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "success",
            Some(0),
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(30)).await;
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();

    let first = dispatcher(&runtime, fixture.store.clone())
        .with_follow(true)
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();
    let second = dispatcher(&runtime, fixture.store.clone())
        .with_follow(true)
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();

    assert_eq!(first, Some(RunState::Succeeded));
    assert_eq!(second, Some(RunState::Succeeded));
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "a second request for the same settled slot must not deliver again"
    );
    assert_eq!(
        fixture
            .store
            .runs(Some(&fixture.definition_id), 10)
            .await
            .unwrap()
            .len(),
        1,
        "the slot owns exactly one run"
    );
}

/// When a background pass has already claimed the run-now slot, the manual
/// follower adopts that run instead of claiming a second one. This is the
/// background-scheduling-on race the shared store must resolve without a
/// duplicate delivery.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_now_follow_adopts_a_run_another_dispatcher_claimed() {
    let observed = Arc::new(AtomicUsize::new(0));
    let counter = observed.clone();
    let runtime = Arc::new(ScriptedRuntime::new(
        move |delivered: &[CommandEnvelope]| {
            let Some(envelope) = delivered
                .iter()
                .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
            else {
                return Ok(Vec::new());
            };
            let seen = counter.fetch_add(1, Ordering::SeqCst);
            let status = if seen < 2 { "running" } else { "success" };
            Ok(vec![ScriptedRuntime::shell(
                &envelope.command_id,
                status,
                (seen >= 2).then_some(0),
            )])
        },
    ));
    let fixture = fixture(&runtime, Duration::from_secs(30)).await;
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();

    // The background-style pass claims and hands off; its run is still open.
    let handed_off = dispatcher(&runtime, fixture.store.clone())
        .dispatch_run_now(&occurrence.id)
        .await
        .unwrap();
    assert_eq!(handed_off, Some(RunState::Running));

    let followed = dispatcher(&runtime, fixture.store.clone())
        .with_follow(true)
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();

    assert_eq!(followed, Some(RunState::Succeeded));
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "adopting an existing run must not deliver the action a second time"
    );
    let run = fixture
        .store
        .run_for_occurrence(&occurrence.id)
        .await
        .unwrap()
        .expect("the run-now slot produced a run");
    assert_eq!(run.state, RunState::Succeeded);
}

/// A run-now dispatcher claims exactly its explicit slot. Another schedule
/// with an overdue slot must stay pending: Run Now is not a general pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_now_dispatcher_never_claims_another_schedules_due_slot() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "success",
            Some(0),
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(30)).await;
    let workspace = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap()
        .workspace;
    let other = fixture
        .store
        .create_definition(NewScheduleDefinition {
            name: "unrelated".into(),
            workspace,
            action: leveler_schedule::ScheduleAction::Shell {
                command: "printf 'unrelated\\n'".into(),
            },
            trigger: ScheduleTrigger::Once {
                at: leveler_core::now() - chrono::Duration::seconds(1),
            },
            session_policy: leveler_schedule::SessionPolicy::Continue,
            overlap: leveler_schedule::OverlapPolicy::SkipIfRunning,
            mode: PermissionProfile::Assisted,
            permission_contract: leveler_client_protocol::PermissionContract::V2,
            model: None,
            timeout: Duration::from_secs(30),
            misfire: leveler_schedule::MisfirePolicy::Skip,
            misfire_grace: Duration::from_secs(300),
            unattended: Some(UnattendedRequest {
                allow_external_side_effects: true,
            }),
        })
        .await
        .unwrap();
    let definition = fixture
        .store
        .definition(&fixture.definition_id)
        .await
        .unwrap()
        .unwrap();
    let occurrence = fixture.store.create_run_now(&definition).await.unwrap();

    let state = dispatcher(&runtime, fixture.store.clone())
        .with_follow(true)
        .dispatch_occurrence(&occurrence.id)
        .await
        .unwrap();

    assert_eq!(state, Some(RunState::Succeeded));
    let other_occurrences = fixture.store.occurrences(&other.id, 10).await.unwrap();
    assert_eq!(other_occurrences.len(), 1);
    assert_eq!(
        other_occurrences[0].state,
        leveler_schedule::OccurrenceState::Pending,
        "the unrelated overdue slot must not be claimed"
    );
    assert!(
        fixture
            .store
            .runs(Some(&other.id), 10)
            .await
            .unwrap()
            .is_empty(),
        "the unrelated schedule must not start a run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_shell_settles_failed_with_its_exit_code() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            // The session verification read happens before delivery.
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "failed",
            Some(7),
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(5)).await;

    let summary = dispatcher(&runtime, fixture.store.clone())
        .dispatch_due(1)
        .await
        .unwrap();
    assert_eq!(summary.failed, 1, "{summary:?}");
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(run.state, RunState::Failed);
    assert_eq!(run.exit_code, Some(7));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_shell_settles_cancelled() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "cancelled",
            None,
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(5)).await;

    let summary = dispatcher(&runtime, fixture.store.clone())
        .dispatch_due(1)
        .await
        .unwrap();
    assert_eq!(summary.cancelled, 1, "{summary:?}");
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    // Cancellation is the runtime's observed terminal fact, not a failure
    // this schedule invents or a success it cannot claim.
    assert_eq!(run.state, RunState::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_that_outlives_its_timeout_is_cancelled_and_unknown() {
    let runtime = Arc::new(ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
        let Some(envelope) = delivered
            .iter()
            .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![ScriptedRuntime::shell(
            &envelope.command_id,
            "running",
            None,
        )])
    }));
    let fixture = fixture(&runtime, Duration::from_secs(1)).await;
    let dispatcher = dispatcher(&runtime, fixture.store.clone());

    // Seeing `running` releases the pass. The deadline has not elapsed, so
    // this is not yet unknown and the shell is not cancelled.
    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.handed_off, 1, "{summary:?}");
    assert_eq!(summary.unknown, 0, "{summary:?}");
    assert!(runtime.cancel_envelopes().is_empty());

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.unknown, 1, "{summary:?}");
    assert_eq!(summary.claimed, 0, "{summary:?}");

    let cancels = runtime.cancel_envelopes();
    assert_eq!(cancels.len(), 1, "a timed-out shell must be cancelled once");
    match &cancels[0].command {
        ClientCommand::CancelUserShell { execution_id, .. } => {
            assert_eq!(execution_id.as_str(), "ush-scripted");
        }
        other => panic!("unexpected cancel shape: {other:?}"),
    }
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(run.state, RunState::Unknown);
    assert_eq!(
        runtime.run_envelopes().len(),
        1,
        "an uncertain run must not be sent a second time"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_acknowledgement_is_unknown_even_when_the_shell_completed() {
    let runtime = Arc::new(
        ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
            let Some(envelope) = delivered
                .iter()
                .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
            else {
                return Ok(Vec::new());
            };
            Ok(vec![ScriptedRuntime::shell(
                &envelope.command_id,
                "success",
                Some(0),
            )])
        })
        .with_lost_ack(),
    );
    let fixture = fixture(&runtime, Duration::from_secs(5)).await;
    let dispatcher = dispatcher(&runtime, fixture.store.clone());

    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.unknown, 1, "{summary:?}");
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(
        run.state,
        RunState::Unknown,
        "a lost acknowledgement must never become a success claim"
    );

    // The action really did run; a later dispatch must not run it again.
    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.claimed, 0);
    assert_eq!(runtime.run_envelopes().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn losing_the_connection_after_delivery_is_unknown_and_not_retried() {
    let delivered_seen = Arc::new(AtomicBool::new(false));
    let seen = delivered_seen.clone();
    let runtime = Arc::new(ScriptedRuntime::new(
        move |delivered: &[CommandEnvelope]| {
            let has_run = delivered
                .iter()
                .any(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }));
            if has_run {
                seen.store(true, Ordering::SeqCst);
                return Err(ClientError::Runtime("connection reset".into()));
            }
            Ok(Vec::new())
        },
    ));
    let fixture = fixture(&runtime, Duration::from_secs(3)).await;
    let dispatcher = dispatcher(&runtime, fixture.store.clone());

    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert!(delivered_seen.load(Ordering::SeqCst));
    assert_eq!(summary.handed_off, 1, "{summary:?}");
    assert_eq!(summary.unknown, 0, "{summary:?}");
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert!(
        !run.state.is_terminal(),
        "a snapshot miss inside the deadline is not a terminal outcome: {run:?}"
    );
    assert!(run.delivered_at.is_some(), "{run:?}");

    tokio::time::sleep(Duration::from_secs(2)).await;
    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.unknown, 1, "{summary:?}");
    assert_eq!(summary.claimed, 0, "an unknown occurrence was re-claimed");
    assert_eq!(runtime.run_envelopes().len(), 1);
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(run.state, RunState::Unknown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_execution_starting_after_the_first_observation_is_still_found() {
    let polls = Arc::new(Mutex::new(0usize));
    let counter = polls.clone();
    let runtime = Arc::new(ScriptedRuntime::new(
        move |delivered: &[CommandEnvelope]| {
            // The verification read happens first, then one empty poll while the
            // runtime has not emitted the start yet. Correlation must not depend
            // on having subscribed before the start.
            let mut polls = counter.lock().unwrap();
            *polls += 1;
            if *polls <= 2 {
                return Ok(Vec::new());
            }
            let origin = delivered
                .iter()
                .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
                .expect("delivery precedes polling")
                .command_id
                .clone();
            Ok(vec![ScriptedRuntime::shell(&origin, "success", Some(0))])
        },
    ));
    let fixture = fixture(&runtime, Duration::from_secs(5)).await;

    let summary = dispatcher(&runtime, fixture.store.clone())
        .dispatch_due(1)
        .await
        .unwrap();
    assert_eq!(summary.succeeded, 1, "{summary:?}");
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(run.state, RunState::Succeeded);
    assert_eq!(run.execution_id.as_deref(), Some("ush-scripted"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreign_look_alike_seen_first_never_wins_over_our_own_execution() {
    let polls = Arc::new(Mutex::new(0usize));
    let counter = polls.clone();
    let runtime = Arc::new(ScriptedRuntime::new(
        move |delivered: &[CommandEnvelope]| {
            let mut polls = counter.lock().unwrap();
            *polls += 1;
            // Verification, then the foreign client's execution with identical
            // text, then our own. The dispatcher must skip the look-alike.
            if *polls <= 2 {
                return Ok(vec![UiUserShell {
                    id: leveler_core::UserShellId::new("ush-foreign"),
                    origin_command_id: Some(CommandId::new("another-client-command")),
                    command: COMMAND.into(),
                    cwd: "/tmp".into(),
                    status: "success".into(),
                    elapsed_secs: 1,
                    exit_code: Some(0),
                    output_tail: String::new(),
                    output_truncated: false,
                    full_output: None,
                    task_id: None,
                }]);
            }
            let origin = delivered
                .iter()
                .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
                .expect("delivery precedes polling")
                .command_id
                .clone();
            Ok(vec![ScriptedRuntime::shell(&origin, "success", Some(0))])
        },
    ));
    let fixture = fixture(&runtime, Duration::from_secs(5)).await;

    let summary = dispatcher(&runtime, fixture.store.clone())
        .dispatch_due(1)
        .await
        .unwrap();
    assert_eq!(summary.succeeded, 1, "{summary:?}");
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(
        run.execution_id.as_deref(),
        Some("ush-scripted"),
        "the run adopted the foreign execution"
    );
}

/// A snapshot error after a successful delivery stays open. A later pass that
/// can read the terminal record settles that record, and the shell is not
/// delivered again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_snapshot_miss_is_reread_inside_the_deadline_without_redelivery() {
    let release = Arc::new(AtomicBool::new(false));
    let gate = release.clone();
    let runtime = Arc::new(ScriptedRuntime::new(
        move |delivered: &[CommandEnvelope]| {
            let has_run = delivered
                .iter()
                .any(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }));
            if !has_run {
                return Ok(Vec::new());
            }
            // The admitting pass only sees read failures. The test opens the
            // terminal record after that pass has returned.
            if !gate.load(Ordering::SeqCst) {
                return Err(ClientError::Runtime(
                    "local runtime did not answer snapshot within 30000ms".into(),
                ));
            }
            let origin = delivered
                .iter()
                .find(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
                .expect("delivery precedes the later read")
                .command_id
                .clone();
            Ok(vec![ScriptedRuntime::shell(&origin, "success", Some(0))])
        },
    ));
    let fixture = fixture(&runtime, Duration::from_secs(30)).await;
    let dispatcher = dispatcher(&runtime, fixture.store.clone());

    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.handed_off, 1, "{summary:?}");
    assert_eq!(summary.unknown, 0, "{summary:?}");
    assert_eq!(summary.succeeded, 0, "{summary:?}");
    assert_eq!(runtime.run_envelopes().len(), 1);
    release.store(true, Ordering::SeqCst);

    let summary = dispatcher.dispatch_due(1).await.unwrap();
    assert_eq!(summary.succeeded, 1, "{summary:?}");
    assert_eq!(summary.claimed, 0, "{summary:?}");
    assert_eq!(runtime.run_envelopes().len(), 1);
    let run = &fixture
        .store
        .runs(Some(&fixture.definition_id), 10)
        .await
        .unwrap()[0];
    assert_eq!(run.state, RunState::Succeeded);
    assert_eq!(run.exit_code, Some(0));
}

/// Two due occurrences in one pass must be in flight at the same time. The
/// scripted runtime holds the first delivery until the second arrives, so a
/// pass that executes claims one after another can never pass this test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_due_actions_are_delivered_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let runtime = Arc::new(
        ScriptedRuntime::new(|delivered: &[CommandEnvelope]| {
            Ok(delivered
                .iter()
                .filter(|envelope| matches!(envelope.command, ClientCommand::RunUserShell { .. }))
                .map(|envelope| UiUserShell {
                    id: leveler_core::UserShellId::new(format!(
                        "ush-{}",
                        envelope.command_id.as_str()
                    )),
                    origin_command_id: Some(envelope.command_id.clone()),
                    command: COMMAND.into(),
                    cwd: "/tmp".into(),
                    status: "success".into(),
                    elapsed_secs: 1,
                    exit_code: Some(0),
                    output_tail: String::new(),
                    output_truncated: false,
                    full_output: None,
                    task_id: None,
                })
                .collect())
        })
        .with_deliver_barrier(barrier),
    );
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let store = ScheduleStore::open(&tmp.path().join("schedules.db"))
        .await
        .unwrap();
    for name in ["concurrent-a", "concurrent-b"] {
        store
            .create_definition(NewScheduleDefinition {
                name: name.into(),
                workspace: Some(workspace.clone()),
                action: leveler_schedule::ScheduleAction::Shell {
                    command: COMMAND.into(),
                },
                trigger: ScheduleTrigger::Once {
                    at: leveler_core::now() - chrono::Duration::seconds(1),
                },
                session_policy: leveler_schedule::SessionPolicy::Continue,
                overlap: leveler_schedule::OverlapPolicy::SkipIfRunning,
                mode: PermissionProfile::Assisted,
                permission_contract: leveler_client_protocol::PermissionContract::V2,
                model: None,
                timeout: Duration::from_secs(10),
                misfire: leveler_schedule::MisfirePolicy::Skip,
                misfire_grace: Duration::from_secs(300),
                unattended: Some(UnattendedRequest {
                    allow_external_side_effects: true,
                }),
            })
            .await
            .unwrap();
    }

    let summary = tokio::time::timeout(
        Duration::from_secs(5),
        dispatcher(&runtime, store).dispatch_due(10),
    )
    .await
    .expect("both deliveries must be in flight at the same time")
    .unwrap();
    assert_eq!(summary.claimed, 2, "{summary:?}");
    assert_eq!(summary.succeeded, 2, "{summary:?}");
}
