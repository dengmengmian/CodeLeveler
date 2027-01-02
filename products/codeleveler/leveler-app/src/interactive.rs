//! [`InProcessRuntimeClient`] — the first [`InteractiveRuntimeClient`], bridging
//! the runtime's synchronous observer callbacks, cancellation tokens, and
//! approver into the async, broadcast-shaped client protocol the TUI consumes
//! .
//!
//! The runtime exposes progress as a synchronous `&mut (dyn FnMut(AgentEvent) + Send)`
//! observer with no channel. This client wraps that callback in a closure that
//! forwards each event into a `tokio::sync::broadcast`, and drives the turn on a
//! blocking thread (the turn future is not `Send`). Embedded `send` returns
//! after dispatch; the daemon composition waits for durable turn admission
//! before its transport writes an ACK.
//!
//! Approvals round-trip over the protocol: [`ChannelApprover`] emits an
//! `ApprovalRequested` event and awaits the matching `ApprovalDecision` command
//! via a per-request oneshot . Model/mode switches update the fields
//! used for subsequent turns and refresh the header via `SessionUpdated`.
//!
//! Assistant text arrives as whole-round `AgentEvent::AssistantText` (the
//! executor uses the non-streaming path today), republished as
//! `Started → TextDelta → Completed` so the protocol stays streaming-shaped for
//! when token streaming lands later.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod bot_automation_host;
mod bot_host;
mod bot_work_host;
mod idle_eviction;
#[cfg(target_os = "macos")]
mod recordings;
pub(crate) mod review;
mod review_git;
mod review_memory;
mod review_prefetch;
mod session_history;
mod session_wakeups;

use async_trait::async_trait;
use tokio::sync::{broadcast, oneshot};
use tokio_util::sync::CancellationToken;

use leveler_core::{
    BootId, BootLiveness, BootLivenessProbe, CheckpointId, ClarificationId, CommandId, SessionId,
    TurnId,
};
use leveler_execution::{
    AdoptedTaskSpec, Approver, AutoApprove, BackgroundTaskLifetime, OutputStream,
    PermissionProfile, StreamOutcome,
};
use leveler_media::{MediaError, MediaStore};
use leveler_model::{
    ContentPart, ImageSource, Message, ModelProfile, ModelRef, ModelRequest, ModelRuntime, Role,
    ThinkingAccess, ThinkingCapabilities, ThinkingLevel, ToolChoice, TranscriptOrigin,
};
use leveler_storage::{
    Database, EventStore, ForeignSessionOriginRepository, MessageRepository, SessionInputMutation,
    SessionInputRepository, SessionInputState, SessionRecapRepository, SessionRepository,
    TurnRepository,
};

use leveler_client_protocol::{
    ApprovalDecision as UiApprovalDecision, ApprovalPolicy, AttachmentId, AttachmentKind,
    AttachmentRef, ClientCommand, ClientError, CommandEnvelope, InteractiveRuntimeClient,
    MemoryDreamControl, MessageId, NotificationLevel, RuntimeEvent, UiCheckpoint, UiForeignOrigin,
    UiForeignTool, UiInputState, UiInterruptedCallState, UiInterruptedToolCall,
    UiMemoryActionResult, UiMessage, UiMessageKind, UiPlan, UiPlanState, UiRole, UiSessionSnapshot,
    UiSessionSummary, UiThinkingAccess, UiThinkingState,
};

/// Whether a turn auto-approves risky actions. True when the session opted in
/// (`AutoApprove`), or the daemon was started with a global `--auto-approve`
/// (backward-compatible fallback). Keeping the global as an OR means a plain
/// daemon can host a per-session unattended goal AND interactive sessions at the
/// same time, while `serve --auto-approve` still auto-approves everything.
fn should_auto_approve(session_policy: Option<ApprovalPolicy>, global_auto_approve: bool) -> bool {
    matches!(session_policy, Some(ApprovalPolicy::AutoApprove)) || global_auto_approve
}

/// Project the session's Thinking Level for a client, in the user's own words.
///
/// Every field comes from a canonical source: the configured level the model
/// profile carries (per-model override, else the global default), and the
/// session's stored override. Nothing here is derived by reading back a
/// provider's resolved parameter, which would lose the user's intent — the same
/// `xhigh` can come from `max`, from an internal override, or from a harness
/// call, and only the canonical side knows which.
///
/// `effective` is what is actually in use: equal to `current` when this model
/// can express it, else `auto`, because a level the model cannot express is
/// never rounded into a neighbouring one and the request then carries no
/// reasoning override at all.
pub fn ui_thinking_state(
    profile: Option<&ModelProfile>,
    session_override: Option<ThinkingLevel>,
) -> Option<UiThinkingState> {
    let profile = profile?;
    let caps = ThinkingCapabilities::of(profile.capabilities.reasoning, &profile.reasoning);
    let configured = profile.thinking.unwrap_or(ThinkingLevel::Auto);
    let current = session_override.unwrap_or(configured);
    let effective = if caps.project(current).is_some() {
        current
    } else {
        ThinkingLevel::Auto
    };
    let effective_caps = profile.effective_route_capabilities();
    Some(UiThinkingState {
        configured,
        session_override,
        current,
        effective,
        access: match caps.access() {
            ThinkingAccess::Unsupported => UiThinkingAccess::Unsupported,
            ThinkingAccess::Fixed => UiThinkingAccess::Fixed,
            ThinkingAccess::Adjustable => UiThinkingAccess::Adjustable,
        },
        choices: caps.levels().to_vec(),
        off_mode: effective_caps.thinking_off,
    })
}

fn unresolvable(command_id: &CommandId) -> ClientError {
    ClientError::Unresolvable(format!(
        "command {} was admitted, but the boot dispatching it ended before its outcome was \
         recorded",
        command_id.as_str()
    ))
}

fn execution_decision(value: UiApprovalDecision) -> leveler_execution::ApprovalDecision {
    match value {
        UiApprovalDecision::ApproveOnce => leveler_execution::ApprovalDecision::ApproveOnce,
        UiApprovalDecision::ApproveSession => leveler_execution::ApprovalDecision::ApproveSession,
        UiApprovalDecision::ApproveProject => leveler_execution::ApprovalDecision::ApproveProject,
        UiApprovalDecision::ApproveAlways => leveler_execution::ApprovalDecision::ApproveAlways,
        UiApprovalDecision::Deny => leveler_execution::ApprovalDecision::Deny,
    }
}

/// A command ACK means the engine has committed the turn's write-ahead input
/// record. The model loop may still be running, but a process death after this
/// point can reconstruct the transcript from durable state.
///
/// This is the one ACK contract for every interactive client: an in-process
/// (embedded) TUI and the daemon `serve` exposes both wait on the same
/// acceptance.
/// It is not a completion signal — only `leveler_engine::EngineEvent::TurnStarted`
/// reaching this receiver, which the engine emits after `TurnStore::start_owned` has
/// committed the turn row.
async fn await_turn_acceptance(
    accepted: oneshot::Receiver<Result<(), ClientError>>,
) -> Result<(), ClientError> {
    accepted.await.map_err(|_| {
        ClientError::Runtime("turn worker stopped before durable admission".to_string())
    })?
}

/// A refusal because another process owns the session, in the user's words.
fn ownership_conflict(error: &crate::AppError) -> ClientError {
    ClientError::OwnershipConflict(error.to_string())
}

/// Why a fresh turn was never durably admitted, as its caller hears it.
fn turn_rejection<T>(result: &Result<T, crate::AppError>) -> ClientError {
    match result {
        Err(
            error @ (crate::AppError::SessionRunningElsewhere
            | crate::AppError::SessionOwnershipUnknown),
        ) => ownership_conflict(error),
        Err(error @ crate::AppError::RecoveryConfirmationRequired { .. }) => {
            ClientError::RecoveryRequired(error.to_string())
        }
        Err(error) => ClientError::Runtime(error.to_string()),
        Ok(_) => ClientError::Runtime("turn ended before durable admission".to_string()),
    }
}

#[cfg(test)]
mod turn_rejection_tests {
    use super::turn_rejection;
    use leveler_client_protocol::ClientError;

    /// The crash-window gate has its own wire category: a client that received
    /// it must not present it as an ordinary runtime failure.
    #[test]
    fn a_recovery_gate_is_typed_not_a_generic_runtime_error() {
        let result: Result<(), crate::AppError> =
            Err(crate::AppError::RecoveryConfirmationRequired {
                call_id: "call-7".to_string(),
                tool: "run_command".to_string(),
            });
        match turn_rejection(&result) {
            ClientError::RecoveryRequired(message) => {
                assert!(message.contains("call-7"), "{message}");
            }
            other => panic!("unexpected rejection: {other:?}"),
        }
    }
}

/// Integration-test-only crash barrier. It is inert unless a daemon process
/// was built with the non-default `test-crash-barrier` feature and receives a
/// unique marker path directly under its isolated `LEVELER_HOME`. The test
/// kills the process after the marker is created, so this thread deliberately
/// never resumes.
#[cfg(feature = "test-crash-barrier")]
fn hit_after_turn_started_test_barrier() {
    hit_test_crash_barrier(
        "LEVELER_TEST_AFTER_TURN_STARTED_BARRIER",
        b"after_turn_started\n",
    );
}

/// Deliver a first-window refusal only after the rejected attempt released its
/// admission slot. The client's recovery evidence comes from a snapshot taken
/// after this reply; while the failed attempt still occupied the slot, that
/// snapshot would report the session as running and hide the crash window.
fn send_deferred_rejection(
    deferred: &mut Option<(oneshot::Sender<Result<(), ClientError>>, ClientError)>,
) {
    if let Some((sender, error)) = deferred.take() {
        let _ = sender.send(Err(error));
    }
}

/// Same contract, between a successful dispatch and its receipt being settled:
/// the exact window that leaves a `dispatching` receipt behind a dead boot.
#[cfg(feature = "test-crash-barrier")]
fn hit_before_receipt_settled_test_barrier() {
    hit_test_crash_barrier(
        "LEVELER_TEST_BEFORE_RECEIPT_SETTLED_BARRIER",
        b"before_receipt_settled\n",
    );
}

#[cfg(feature = "test-crash-barrier")]
fn hit_test_crash_barrier(variable: &str, marker: &[u8]) {
    let Some(raw_path) = std::env::var_os(variable) else {
        return;
    };
    let Some(raw_home) = std::env::var_os("LEVELER_HOME") else {
        return;
    };
    let path = PathBuf::from(raw_path);
    let home = PathBuf::from(raw_home);
    let valid_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".test-crash-barrier-"));
    if path.parent() != Some(home.as_path()) || !valid_name {
        tracing::warn!(path = %path.display(), "ignored invalid test crash barrier path");
        return;
    }
    let write_result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, marker));
    if let Err(error) = write_result {
        tracing::warn!(%error, path = %path.display(), "could not announce test crash barrier");
        return;
    }
    loop {
        std::thread::park();
    }
}

/// Production/default builds contain no environment-controlled crash path.
#[cfg(not(feature = "test-crash-barrier"))]
fn hit_after_turn_started_test_barrier() {}

#[cfg(not(feature = "test-crash-barrier"))]
fn hit_before_receipt_settled_test_barrier() {}

/// Global management/query commands that carry `requester_session_id` only as
/// a reply-routing address. See the cross-host admission path in
/// `admit_and_dispatch`.
fn is_requester_global_command(command: &ClientCommand) -> bool {
    matches!(
        command,
        ClientCommand::ManageBots { .. }
            | ClientCommand::ManageSchedule { .. }
            | ClientCommand::ManageMcp { .. }
            | ClientCommand::QuerySettings { .. }
            | ClientCommand::QueryGlobalTasks { .. }
            | ClientCommand::QueryDiagnostics { .. }
            | ClientCommand::RequestSessionListFor { .. }
            | ClientCommand::ListForeignSessionsFor { .. }
            | ClientCommand::ImportForeignSession { .. }
            | ClientCommand::NewSessionFor { .. }
            | ClientCommand::OpenSessionFor { .. }
            | ClientCommand::DeleteSessionFor { .. }
    )
}

fn execution_mode(value: leveler_client_protocol::PermissionProfile) -> PermissionProfile {
    match value {
        leveler_client_protocol::PermissionProfile::RequestApproval => {
            PermissionProfile::RequestApproval
        }
        leveler_client_protocol::PermissionProfile::Assisted => PermissionProfile::Assisted,
        leveler_client_protocol::PermissionProfile::FullAccess => PermissionProfile::FullAccess,
    }
}

fn protocol_mode(value: PermissionProfile) -> leveler_client_protocol::PermissionProfile {
    match value {
        PermissionProfile::RequestApproval => {
            leveler_client_protocol::PermissionProfile::RequestApproval
        }
        PermissionProfile::Assisted => leveler_client_protocol::PermissionProfile::Assisted,
        PermissionProfile::FullAccess => leveler_client_protocol::PermissionProfile::FullAccess,
    }
}

fn execution_contract(
    value: leveler_client_protocol::PermissionContract,
) -> leveler_execution::PermissionContract {
    match value {
        leveler_client_protocol::PermissionContract::V1 => {
            leveler_execution::PermissionContract::V1
        }
        leveler_client_protocol::PermissionContract::V2 => {
            leveler_execution::PermissionContract::V2
        }
    }
}

fn protocol_contract(
    value: leveler_execution::PermissionContract,
) -> leveler_client_protocol::PermissionContract {
    match value {
        leveler_execution::PermissionContract::V1 => {
            leveler_client_protocol::PermissionContract::V1
        }
        leveler_execution::PermissionContract::V2 => {
            leveler_client_protocol::PermissionContract::V2
        }
    }
}

/// Storage keeps the contract as an integer so a row can be read without the
/// execution crate. Anything other than 2 is the legacy contract.
fn contract_code(value: leveler_client_protocol::PermissionContract) -> i64 {
    match value {
        leveler_client_protocol::PermissionContract::V1 => 1,
        leveler_client_protocol::PermissionContract::V2 => 2,
    }
}

fn contract_from_code(value: i64) -> leveler_execution::PermissionContract {
    if value == 2 {
        leveler_execution::PermissionContract::V2
    } else {
        leveler_execution::PermissionContract::V1
    }
}

use crate::event_bridge::{EventBridge, turn_runtime_event};
use crate::prompt_assist::{self, AssistKind};
use crate::prompt_bridge::{
    ChannelApprover, ChannelClarifier, PendingApprovals, PendingClarifications,
    resolve_clarification, supersede_pending_approvals, validate_pending_session,
};
use crate::session::{MAX_GOAL_RECOVERY_ATTEMPTS, MAX_GOAL_WINDOWS_WITHOUT_WORK};
use crate::workspace_view::{compute_diff, detect_branch_label};

fn spawn_auxiliary_assist(
    app: Arc<Application>,
    active: Arc<crate::active_turns::ActiveTurns>,
    assists: Arc<AuxiliaryAssists>,
    session_id: SessionId,
    model: ModelRef,
    events: crate::event_bridge::RuntimeEventSender,
    kind: AssistKind,
) {
    if active.is_running(&session_id) {
        return;
    }
    // Track before admission. A newer suggestion can supersede this slot
    // while its cancelled provider call is still being accounted for.
    let driver = assists.drivers.token();
    let (generation, cancellation) = assists.begin(&session_id, kind);
    if assists.drivers.is_closed() {
        assists.finish(&session_id, kind, generation);
        return;
    }
    tokio::spawn(async move {
        let _driver = driver;
        // The user's `[assist]` setting is the authority for the affordance.
        // It also gates the durable-text shortcut below: a switched-off review
        // must not appear just because its text already exists in the store.
        if !app.assist_enabled(kind) {
            assists.finish(&session_id, kind, generation);
            return;
        }
        // A suggestion describes one conversation state. Reopening or
        // restoring the same unchanged conversation replays the cached text
        // without another model call.
        let suggestion_key = if matches!(kind, AssistKind::PromptSuggestion) {
            prompt_assist::conversation_state_key(&app, &session_id, &model).await
        } else {
            None
        };
        if let Some(key) = suggestion_key
            && let Some(text) = assists.cached_suggestion(&session_id, key)
        {
            let publish = assists.is_current(&session_id, kind, generation)
                && !active.is_running(&session_id);
            assists.finish(&session_id, kind, generation);
            if publish {
                let _ = events.send(RuntimeEvent::PromptSuggestion { text });
            }
            return;
        }
        // A review belongs to the turn it describes. Read the settled turn
        // BEFORE the model call so a turn that starts later cannot be credited
        // with this text; the `active.is_running` guard below already refuses
        // to publish after such a turn started.
        let recap_turn = if matches!(kind, AssistKind::AwaySummary) {
            settled_turn_id(&app, &session_id).await
        } else {
            None
        };
        // One review per turn. If this turn already has its durable review,
        // publish exactly that text without a model call: the request exists
        // because the client's transcript lacks the row, not because the turn
        // needs a second, differently worded review.
        if let Some(turn_id) = recap_turn.as_deref()
            && let Some(text) = existing_session_recap(&app, &session_id, turn_id).await
        {
            let publish = assists.is_current(&session_id, kind, generation)
                && !active.is_running(&session_id);
            assists.finish(&session_id, kind, generation);
            if publish {
                let _ = events.send(RuntimeEvent::AwaySummary { text });
            }
            return;
        }
        let Some(generated) =
            prompt_assist::generate(&app, &session_id, model, kind, cancellation).await
        else {
            assists.finish(&session_id, kind, generation);
            return;
        };
        if !assists.is_current(&session_id, kind, generation)
            || active.is_running(&session_id)
            || prompt_assist::transcript_len(&app, &session_id).await
                != Some(generated.transcript_len)
        {
            assists.finish(&session_id, kind, generation);
            return;
        }
        if let Some(key) = suggestion_key {
            assists.cache_suggestion(&session_id, key, generated.text.clone());
        }
        let event = match kind {
            AssistKind::PromptSuggestion => RuntimeEvent::PromptSuggestion {
                text: generated.text,
            },
            AssistKind::AwaySummary => {
                // Durable BEFORE the client sees it: a reconnect must replay
                // this exact review instead of regenerating one, and a crash
                // after delivery must not lose it. The store returns the row's
                // authoritative text, so a retried generation publishes the
                // review replay will show — never a second version that only
                // this client saw. A storage failure leaves the generated text
                // visible for this session but not replayable; it is reported
                // rather than silently turning into an empty row.
                let text = match recap_turn {
                    Some(turn_id) => {
                        record_session_recap(&app, &session_id, &turn_id, &generated.text)
                            .await
                            .unwrap_or(generated.text)
                    }
                    None => generated.text,
                };
                RuntimeEvent::AwaySummary { text }
            }
        };
        let publish =
            assists.is_current(&session_id, kind, generation) && !active.is_running(&session_id);
        assists.finish(&session_id, kind, generation);
        if publish {
            let _ = events.send(event);
        }
    });
}

/// The newest settled turn of a session, or `None` when the turn table has
/// nothing to attach a review to.
async fn settled_turn_id(app: &Arc<Application>, session_id: &SessionId) -> Option<String> {
    let db = app.open_database().await.ok()?;
    let turns = TurnRepository::new(&db);
    let latest = turns.latest_settled(session_id).await.ok()??;
    let log = leveler_engine::EventLog::new(&db, session_id.clone());
    let cuts = log.conversation_cuts().await.ok()?;
    let discarded = log.discarded_conversation_turns(&cuts).await.ok()?;
    if !discarded.contains(&latest.id) {
        return Some(latest.id);
    }
    turns
        .list(session_id)
        .await
        .ok()?
        .into_iter()
        .rev()
        .find(|turn| turn.status != "running" && !discarded.contains(&turn.id))
        .map(|turn| turn.id)
}

/// The review already persisted for a turn, if any.
async fn existing_session_recap(
    app: &Arc<Application>,
    session_id: &SessionId,
    turn_id: &str,
) -> Option<String> {
    let db = app.open_database().await.ok()?;
    SessionRecapRepository::new(&db)
        .text_for_turn(session_id, turn_id)
        .await
        .ok()
        .flatten()
}

/// Persist the review a client is about to see. Idempotent by turn identity.
///
/// Returns the row's authoritative text (`None` when it could not be read or
/// written; the caller then keeps the generated text visible for this session).
async fn record_session_recap(
    app: &Arc<Application>,
    session_id: &SessionId,
    turn_id: &str,
    text: &str,
) -> Option<String> {
    let db = match app.open_database().await {
        Ok(db) => db,
        Err(error) => {
            tracing::warn!(
                session = session_id.as_str(),
                error = %error,
                "the review could not be persisted for replay"
            );
            return None;
        }
    };
    match SessionRecapRepository::new(&db)
        .record(session_id, turn_id, text, leveler_core::now())
        .await
    {
        Ok(stored) => Some(stored),
        Err(error) => {
            tracing::warn!(
                session = session_id.as_str(),
                error = %error,
                "the review could not be persisted for replay"
            );
            None
        }
    }
}

/// The instruction used to summarize a conversation for compaction (spec §53).
const COMPACT_PROMPT: &str = "Summarize the conversation so far into a concise \
    briefing that preserves the task, decisions made, key facts learned, and \
    open questions, so work can continue without the full history. Reply with \
    ONLY the summary.";

/// Goal text interactive entry points create sessions with before any real
/// message exists. Replaced by [`title_from_first_message`] on first submit.
const PLACEHOLDER_GOAL: &str = "interactive session";

/// Session title from the first message: the first sentence of the first
/// non-empty line (CJK/latin sentence-final punctuation only — `.` would
/// mangle paths and version numbers), capped at 40 chars.
fn title_from_first_message(content: &str) -> Option<String> {
    crate::session_projection::title_from_first_message(content)
}

fn session_status_wire(
    status: leveler_lifecycle::SessionStatus,
    task_status: leveler_client_protocol::UiTaskStatus,
    live: bool,
) -> &'static str {
    use leveler_client_protocol::UiTaskStatus;
    if status == leveler_lifecycle::SessionStatus::Running {
        return match task_status {
            // `running` means a turn is executing here. A durable question
            // with no live turn is waiting for the user after a restart, not
            // running; the precise state travels in `task_status`.
            UiTaskStatus::Running => "running",
            UiTaskStatus::WaitingUser if live => "running",
            // An owner that cannot be probed is not the same fact as a proven
            // dead boot. Collapsing Unknown into interrupted would state more
            // than the runtime knows.
            UiTaskStatus::Unknown => "unknown",
            _ => "interrupted",
        };
    }
    status.as_str()
}

#[cfg(test)]
mod session_status_wire_tests {
    use super::*;
    use leveler_client_protocol::UiTaskStatus;
    use leveler_lifecycle::SessionStatus;

    #[test]
    fn a_durable_wait_is_not_running_without_a_live_turn() {
        assert_eq!(
            session_status_wire(SessionStatus::Running, UiTaskStatus::WaitingUser, false),
            "interrupted",
            "a restart leaves only the durable question; no turn is executing"
        );
        assert_eq!(
            session_status_wire(SessionStatus::Running, UiTaskStatus::WaitingUser, true),
            "running",
            "a live turn waiting for its answer still owns the session"
        );
        assert_eq!(
            session_status_wire(SessionStatus::Running, UiTaskStatus::Running, true),
            "running"
        );
    }

    #[test]
    fn an_unknown_owner_is_not_reported_as_a_proven_interruption() {
        assert_eq!(
            session_status_wire(SessionStatus::Running, UiTaskStatus::Unknown, false),
            "unknown"
        );
        assert_eq!(
            session_status_wire(SessionStatus::Running, UiTaskStatus::Interrupted, false),
            "interrupted"
        );
    }

    #[test]
    fn a_terminal_session_keeps_its_own_status() {
        assert_eq!(
            session_status_wire(SessionStatus::Completed, UiTaskStatus::Completed, false),
            "completed"
        );
        assert_eq!(
            session_status_wire(SessionStatus::Failed, UiTaskStatus::Failed, false),
            "failed"
        );
    }
}

fn emit_project_rules(events: &crate::event_bridge::RuntimeEventSender, repo: Option<&Path>) {
    let Some(repo) = repo else {
        return;
    };
    let home = leveler_core::LevelerHome::resolve(leveler_core::environment());
    let trust = leveler_definition_trust::DefinitionTrustView::load(home.root(), Some(repo));
    let loaded = leveler_coding_context::load_rules(repo, &trust);
    for entry in &loaded.untrusted {
        // Present but refused: it is not a loaded source, and the UI must not
        // count it as one. The boot notice and `leveler trust` own the user
        // decision.
        tracing::warn!(
            event = "project_definition_untrusted",
            display = %entry.display,
            state = %entry.state
        );
    }
    for error in &loaded.errors {
        // This channel only names loaded sources to the UI; a failed read is
        // evidence, not a source, so it goes to the operator log rather than
        // being counted as a loaded rule.
        tracing::warn!(
            event = "project_rule_unreadable",
            source = %error.source,
            kind = error.kind.as_key(),
            detail = %error.detail
        );
    }
    let sources = loaded
        .documents
        .into_iter()
        .map(|rule| rule.source)
        .collect::<Vec<_>>();
    if !sources.is_empty() {
        let _ = events.send(RuntimeEvent::ProjectRulesLoaded { sources });
    }
}

/// Whether a plain Enter / SubmitMessage should use the Goal turn profile
/// (`update_goal` / goal_mode) instead of Chat content turn.
///
/// Pure policy: the collaboration dispatch owns the answer, so TUI, remote
/// clients, tests and the runtime cannot disagree about which axis is Goal.
pub(crate) fn collaboration_routes_submit_to_goal(collaboration: &str) -> bool {
    crate::CollaborationExecution::of_wire(collaboration).runs_goal_lifecycle()
}

/// Whether a persisted task terminal is one a `继续` may re-enter through the
/// resume path.
///
/// Resumable work windows: a user interruption (Esc / force-cancel) and an
/// explicit resource boundary (a task stopped at its budget still owes work).
/// A `failed` run is resumable only when the runtime typed the failure as a
/// recoverable provider/network fault — a schema defect, a protocol violation
/// or an internal invariant has no repaired path that another model round
/// follows.
///
/// `blocked` is a statement about one work window, not a verdict on the
/// user's intent: the goal is still owed, so `继续` re-enters the same
/// recorded goal as a retry (the original objective is the resume lineage's
/// objective, never the continuation word). An explicitly cancelled task
/// stays terminal — retrying it would reopen work the user ended.
///
/// `completed` is resumable **only** when the durable stop reason was
/// [`leveler_lifecycle::StopReason::Answered`]: a turn that ended with an
/// answer never declared the goal complete, and the model's own text may say
/// the work is unfinished — the exact shape of a prematurely-closed long task.
/// `StopReason::Completed` (or a legacy row with no stop at all) IS the
/// declaration, and stays terminal.
pub(crate) fn task_outcome_is_resumable(
    outcome: &leveler_lifecycle::TaskOutcome,
    stop: Option<leveler_lifecycle::StopReason>,
    failure: Option<&leveler_model::ModelError>,
) -> bool {
    // The agent owns the resume rule; this reader must never grow its own copy
    // (the terminal that keeps a session's Goal route uses the same one).
    leveler_agent::coding::task_outcome_is_resumable(*outcome, stop, failure)
}

/// What a continuation intent means for a session's persisted terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContinuationState {
    /// An interrupted, budget-stopped, blocked or recoverably-failed task
    /// with a transcript to rebuild from. A `继续` resumes it.
    Resumable,
    /// The user explicitly cancelled the task. A `继续` must not reopen it.
    Cancelled,
    /// Nothing to resume: completed, non-recoverably failed, already running,
    /// or no terminal at all. A `继续` is an ordinary message.
    NotResumable,
}

use crate::Application;
use crate::active_turns::{ActiveTurns, RetireAdmission};

/// A session's `/btw` side thread: its own model conversation and the cancel
/// handle of its in-flight answer.
///
/// `history` is deliberately separate from the session's stored messages. A
/// side thread observes the main run but never becomes part of it, so a long
/// side chat cannot grow the main turn's context.
#[derive(Default)]
struct BtwSession {
    /// The side thread's own user/assistant turns, oldest first.
    history: Vec<Message>,
    /// Cancel handle of the answer being generated right now, if any. `None`
    /// when the side thread is idle.
    cancel: Option<CancellationToken>,
    /// Monotonic per-session side-question ordinal, used ONLY to correlate
    /// diagnostic traces of one question end to end. Never a state machine:
    /// nothing reads it to decide behavior.
    seq: u64,
}

/// Per-session side threads, keyed by session. Wrapped in `Arc<Mutex<..>>`
/// because a detached answer worker clears its own handle on completion.
type BtwThreads = Arc<Mutex<HashMap<SessionId, BtwSession>>>;

/// One runtime-quiescence reading.
///
/// The retire drain and `runtime_info` both build it from [`runtime_quiescence`],
/// so "the runtime is idle" means exactly one thing: no main turn and no
/// runtime-owned background task left. Goal work belongs to this generation
/// even when supervised by a host. Independently owned services stay alive.
struct RuntimeQuiescence {
    active_turns: u32,
    turn_capacity: u32,
    background_tasks: Vec<leveler_execution::BackgroundTaskSnapshot>,
}

impl RuntimeQuiescence {
    fn quiescent(&self) -> bool {
        self.active_turns == 0 && self.background_tasks.is_empty()
    }

    /// The reading available without asking the Execution Host: this process's
    /// own turns and locally held tasks. It is a lower bound, never an idle
    /// proof, and callers mark the hosted side unknown.
    async fn local(
        active: &ActiveTurns,
        background: &leveler_execution::BackgroundTaskRegistry,
    ) -> Self {
        let (turns, capacity) = active.load();
        Self {
            active_turns: turns as u32,
            turn_capacity: capacity as u32,
            background_tasks: background.local_active_snapshots().await,
        }
    }
}

/// The ONE runtime-quiescence computation. `runtime_info` (what a client
/// reads) and the retire drain (what the process waits on) both go through
/// this, so a client can never be told "idle" by an accounting the drain
/// disagrees with.
async fn runtime_quiescence(
    active: &ActiveTurns,
    background: &leveler_execution::BackgroundTaskRegistry,
) -> Result<RuntimeQuiescence, ClientError> {
    let background_tasks = background
        .try_update_blockers()
        .await
        .map_err(ClientError::Runtime)?;
    let (turns, capacity) = active.load();
    Ok(RuntimeQuiescence {
        active_turns: turns as u32,
        turn_capacity: capacity as u32,
        background_tasks,
    })
}

#[derive(Default)]
struct SessionStreams {
    streams: Mutex<HashMap<SessionId, SessionStream>>,
    shutdown: CancellationToken,
}

struct SessionStream {
    events: crate::event_bridge::RuntimeEventSender,
    cancellation: CancellationToken,
    /// When this stream was last handed to a producer. A stream is derived
    /// state — the durable event log is the authority — so an idle one can be
    /// dropped and recreated on the next publish.
    last_used: std::time::Instant,
}

/// How many idle session streams one runtime keeps. A stream reserves a full
/// 2048-slot ring of `RuntimeEvent` (936 bytes, measured), about 1.9 MiB, plus
/// one background-registry bridge task. A schedule that creates a fresh
/// session per run would otherwise grow that set for the life of a resident
/// runtime. Thirty-two streams bound the rings near 61 MiB — eight times the
/// runtime's four-turn admission capacity — while staying far below the
/// 24-hour soak's 512 MiB growth budget.
///
/// This is a resource bound, not a visibility bound: a reconnecting client
/// replays durable history and the next publish recreates the stream.
const SESSION_STREAM_CACHE_CAPACITY: usize = 32;

/// A stream younger than this is never evicted, so a client that has just
/// attached has time to subscribe before its ring is reclaimed.
const SESSION_STREAM_IDLE_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

impl Drop for SessionStreams {
    fn drop(&mut self) {
        self.shutdown.cancel();
        for stream in self.streams.get_mut().unwrap().values() {
            stream.events.close();
        }
    }
}

/// An in-process runtime client backed by an [`Application`].
///
/// Cloning yields another handle to the SAME runtime: every mutable field is
/// shared, so a detached turn can publish a fact it committed (the session's
/// Goal route ending, say) through the same event streams and projection as the
/// command that started it.
#[derive(Clone)]
pub struct InProcessRuntimeClient {
    app: Arc<Application>,
    /// Defaults for sessions created by this runtime service.
    default_runtime: SessionRuntimeConfig,
    /// Model/mode/path selected independently by each live or restored session.
    session_runtime: Arc<Mutex<HashMap<SessionId, SessionRuntimeConfig>>>,
    // Serialize committed settings with their live permission projection.
    settings_edits: Arc<tokio::sync::Mutex<()>>,
    /// One MCP management mutation at a time. The config file and the live
    /// connection cache must change together; two clients interleaving their
    /// read-modify-write would lose one server or apply a stale generation.
    mcp_manage: Arc<tokio::sync::Mutex<()>>,
    /// When true, skip the approval overlay (AutoApprove) so unattended TUI
    /// PTY drivers and CI dogfood can run interactive turns.
    auto_approve: bool,
    /// Root of the content-addressed image store (`<state_dir>/media`, under the
    /// global home — not the project).
    media_root: PathBuf,
    /// Compatibility stream containing events from every session.
    events: broadcast::Sender<RuntimeEvent>,
    /// Session-scoped streams used by daemon/socket clients.
    session_events: Arc<SessionStreams>,
    pending: PendingApprovals,
    pending_clarify: PendingClarifications,
    /// Tool calls waiting for the user to admit untrusted definition content.
    /// Separate from permission approvals: the decision and its persistence
    /// rules differ.
    pending_trust: crate::definition_trust_bridge::PendingDefinitionTrusts,
    /// Serializes durable clarification settlement with turn admission.
    ///
    /// A client answer settles the request and then starts the continuation.
    /// A new turn must not slip between those steps and steal the session, and
    /// an answer must not race a new turn's admission check. One lock makes
    /// "the question is gone" and "the continuation owns the session" one
    /// ordered decision.
    durable_clarify: Arc<tokio::sync::Mutex<()>>,
    /// User shell executions (`!command`): active + bounded history.
    /// Arc so detached shell workers update it directly.
    user_shells: Arc<crate::user_shell::UserShellStore>,
    /// Conversation checkpoints, isolated by owning session (spec §68).
    /// Arc so the async compact worker can drop them after a successful rewrite.
    checkpoints: Arc<crate::checkpoints::CheckpointStore>,
    /// Live client-facing state that is not part of the message transcript.
    /// A reconnecting UI receives this through `snapshot()`.
    live_views: Arc<crate::live_view::LiveViews>,
    /// Per-session `/btw` side threads: their own conversation and the cancel
    /// handle of an in-flight side answer. Never merged into a main turn.
    btw: BtwThreads,
    /// Per-session ownership and cancellation of active main turns.
    active: Arc<ActiveTurns>,
    /// Sessions this host has resolved as Bot-owned (SessionId → BotId).
    /// Used to keep Bot auto-approval disabled and to attach interaction
    /// persistence without a second database read on synchronous paths.
    bot_sessions: Arc<Mutex<HashMap<SessionId, leveler_client_protocol::BotId>>>,
    /// Set when the runtime owner begins an explicit shutdown (Quit);
    /// reported in health and never bypasses ownership fencing.
    shutting_down: Arc<std::sync::atomic::AtomicBool>,
    /// Why this runtime is retiring, when a client asked it to hand over. Set
    /// once alongside `shutting_down`; read by `runtime_info` so a waiting
    /// client can say WHICH generation change asked for the handover.
    retiring_reason: Arc<std::sync::Mutex<Option<leveler_client_protocol::RestartReason>>>,
    /// Cancelled to retire the process once work has drained. `None` for an
    /// in-process runtime, which has no process of its own to retire.
    process_shutdown: Option<CancellationToken>,
    /// Attached local UI count, shared with the transport's RAII guard so a
    /// dropped client decrements it even after an abrupt disconnect. `None`
    /// for an in-process runtime, which has no transport to count.
    client_presence: Option<leveler_local_transport::LocalWaiters>,
    idle_eviction: idle_eviction::IdleEviction,
    /// Commands this boot is handling. A command enters before its receipt is
    /// written and leaves only once the receipt is settled — or once the path
    /// handling it has ended without settling it — so a `dispatching` receipt
    /// of this boot that is not in here will never be settled by this boot.
    in_flight: InFlightCommands,
    /// A `/goal` declaration that arrived while a turn was already running.
    /// The durable axis is written first; this is the in-flight handoff that
    /// lets the RUNNING executor pick the declaration up at its next round
    /// instead of finishing as Chat and making the user type `继续`.
    goal_steering: Arc<Mutex<HashMap<SessionId, Arc<Mutex<GoalSteer>>>>>,
    /// Sessions with a promotion driver running, so a repeated interrupt
    /// cannot start two next turns. The durable promoted rows are the
    /// authority; this only deduplicates the in-process starters.
    promotion_drivers: Arc<Mutex<std::collections::HashSet<SessionId>>>,
    /// The cancellation handle of every child running in a session's turn,
    /// by child id, so a user can stop one child without stopping the turn.
    child_cancels: ChildCancels,
    /// Cancellation handles of follow-up activations on settled delegated
    /// children. Independent of the parent turn; one activation per child at
    /// a time, so a second submit is refused until the first terminates.
    followup_cancels: ChildCancels,
    /// Cancellation handles of running MANUAL reviews, by session and review
    /// id. A review is not a turn: it owns its own token and never enters the
    /// session's active-turn map.
    review_cancels: ChildCancels,
    /// The cancellation handle of every tool call executing in a session's
    /// turn, by call id, so a user can stop one command without the turn.
    tool_call_cancels: ChildCancels,
    #[cfg(target_os = "macos")]
    recordings: recordings::LiveRecordings,
    /// The attention handle of every tool call executing in a session's turn.
    /// Cancelling one is not a stop: it asks an observation-only call
    /// (`wait_task`) to return what it has so the user's message is answered
    /// now instead of after the wait's own bound.
    tool_call_yields: ChildCancels,
    /// Optional prompt/recap generation, cancelled before a real turn starts.
    auxiliary_assists: Arc<AuxiliaryAssists>,
    /// Highest configuration generation whose effects (session refresh,
    /// notification) were already announced, so a watcher and an explicit
    /// `/reload` observing the same generation announce it once.
    config_announced: Arc<std::sync::atomic::AtomicU64>,
    /// Guards spawning one session-wakeup driver loop for this runtime.
    session_wakeups_started: Arc<std::sync::atomic::AtomicBool>,
    /// Guards spawning the single Bot work driver loop.
    bot_work_driver_started: Arc<std::sync::atomic::AtomicBool>,
    /// Guards spawning the peer-Host Bot change watcher for this runtime.
    bot_authority_watcher_started: Arc<std::sync::atomic::AtomicBool>,
    bot_projection_version: Arc<Mutex<Option<(i64, i64)>>>,

    /// Active Worker sessions that already have a terminal-event watcher.
    bot_worker_watchers: Arc<Mutex<std::collections::HashSet<SessionId>>>,
    /// Active automation-run sessions with a usage/terminal watcher.
    bot_automation_watchers: Arc<Mutex<std::collections::HashSet<SessionId>>>,
    /// Serializes internal Bot event delivery within this host.
    bot_event_delivery: Arc<tokio::sync::Mutex<()>>,
    /// Serializes Worker creation, admission and observation transitions so
    /// reader-triggered reconciliation cannot race the background driver.
    bot_worker_transition: Arc<tokio::sync::Mutex<()>>,
    /// Serializes controlled Worker-to-main-workspace file delivery.
    bot_delivery_lock: Arc<tokio::sync::Mutex<()>>,
    /// Serializes R3 automation rule mutations that touch both the Bot store
    /// and the linked schedule definition.
    bot_automation_lock: Arc<tokio::sync::Mutex<()>>,
}

type ChildCancels = Arc<Mutex<HashMap<SessionId, HashMap<String, CancellationToken>>>>;

/// Manual reviews that are running right now, by session and review id.
pub(crate) type LiveReviews =
    Arc<Mutex<HashMap<SessionId, HashMap<String, crate::review_live::LiveReview>>>>;

/// Per-session ownership of optional model chrome. A recap and a next-step
/// suggestion are different calls and keep their own slots. A real user turn
/// still preempts both before they can compete for provider capacity.
#[derive(Default)]
struct AuxiliaryAssists {
    drivers: tokio_util::task::TaskTracker,
    next_generation: std::sync::atomic::AtomicU64,
    active: Mutex<HashMap<(SessionId, AssistKind), (u64, CancellationToken)>>,
    /// Last generated prompt suggestion per session, keyed by the
    /// conversation-state hash it was generated for. Reopening or restoring
    /// the unchanged conversation replays this text without a model call.
    suggestions: Mutex<HashMap<SessionId, CachedSuggestion>>,
}

#[derive(Clone)]
struct CachedSuggestion {
    state_key: u64,
    text: String,
}

impl AuxiliaryAssists {
    async fn shutdown(&self) {
        self.drivers.close();
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (_, (_, token)) in active.drain() {
                token.cancel();
            }
        }
        self.drivers.wait().await;
    }

    fn cached_suggestion(&self, session_id: &SessionId, state_key: u64) -> Option<String> {
        self.suggestions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .filter(|cached| cached.state_key == state_key)
            .map(|cached| cached.text.clone())
    }

    fn cache_suggestion(&self, session_id: &SessionId, state_key: u64, text: String) {
        let mut cache = self
            .suggestions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= 128 && !cache.contains_key(session_id) {
            cache.clear();
        }
        cache.insert(session_id.clone(), CachedSuggestion { state_key, text });
    }
    fn begin(&self, session_id: &SessionId, kind: AssistKind) -> (u64, CancellationToken) {
        let generation = self
            .next_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let cancellation = CancellationToken::new();
        if let Some((_, previous)) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                (session_id.clone(), kind),
                (generation, cancellation.clone()),
            )
        {
            previous.cancel();
        }
        (generation, cancellation)
    }

    fn cancel(&self, session_id: &SessionId) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active.retain(|(id, _), (_, cancellation)| {
            if id == session_id {
                cancellation.cancel();
                false
            } else {
                true
            }
        });
    }

    fn is_current(&self, session_id: &SessionId, kind: AssistKind, generation: u64) -> bool {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(session_id.clone(), kind))
            .is_some_and(|(current, token)| *current == generation && !token.is_cancelled())
    }

    fn finish(&self, session_id: &SessionId, kind: AssistKind, generation: u64) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (session_id.clone(), kind);
        if active
            .get(&key)
            .is_some_and(|(current, _)| *current == generation)
        {
            active.remove(&key);
        }
    }
}

#[cfg(test)]
mod auxiliary_assist_tests {
    use super::{AssistKind, AuxiliaryAssists};
    use leveler_core::SessionId;

    #[test]
    fn suggestion_and_recap_keep_separate_slots() {
        let assists = AuxiliaryAssists::default();
        let session = SessionId::new("s");
        let (suggestion, suggestion_token) = assists.begin(&session, AssistKind::PromptSuggestion);
        let (recap, recap_token) = assists.begin(&session, AssistKind::AwaySummary);

        assert!(assists.is_current(&session, AssistKind::PromptSuggestion, suggestion));
        assert!(assists.is_current(&session, AssistKind::AwaySummary, recap));
        assert!(!suggestion_token.is_cancelled());
        assert!(!recap_token.is_cancelled());

        assists.cancel(&session);
        assert!(suggestion_token.is_cancelled());
        assert!(recap_token.is_cancelled());
        assert!(!assists.is_current(&session, AssistKind::PromptSuggestion, suggestion));
    }
}

/// Command id → number of deliveries of it this boot is handling.
pub(crate) type InFlightCommands = Arc<Mutex<HashMap<String, usize>>>;

/// One delivery's membership in [`InProcessRuntimeClient::in_flight`].
struct InFlightDelivery {
    registry: InFlightCommands,
    command_id: String,
}

impl InFlightDelivery {
    fn enter(registry: &InFlightCommands, command_id: &CommandId) -> Self {
        *registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(command_id.as_str().to_string())
            .or_default() += 1;
        Self {
            registry: registry.clone(),
            command_id: command_id.as_str().to_string(),
        }
    }

    /// Register, then write the receipt (`admit`). The order is the invariant:
    /// a `dispatching` receipt of this boot is never observable while its
    /// command is missing from the registry.
    async fn admit<T>(
        registry: &InFlightCommands,
        command_id: &CommandId,
        admit: impl std::future::Future<Output = T>,
    ) -> (Self, T) {
        let entry = Self::enter(registry, command_id);
        (entry, admit.await)
    }

    /// The receipt could not be settled although the dispatch finished: stay
    /// registered for the rest of this boot rather than let the receipt read
    /// as abandoned by a path that did not abandon it. A later boot judges it.
    fn keep_for_this_boot(self) {
        std::mem::forget(self);
    }
}

impl Drop for InFlightDelivery {
    fn drop(&mut self) {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = registry.get_mut(&self.command_id) {
            *count -= 1;
            if *count == 0 {
                registry.remove(&self.command_id);
            }
        }
    }
}

/// In-flight `/goal` state for one session.
///
/// `requested` survives for the rest of the running turn: once a goal is
/// declared, the executor must keep the goal contract for every later round
/// of that turn. `pending` holds declarations not yet injected; the executor
/// drains it at the top of a round, which also persists the text as a normal
/// user-input row.
#[derive(Default)]
struct GoalSteer {
    requested: bool,
    pending: Vec<String>,
}

/// Makes the journal visible to the running lineage and routes its wake-ups.
struct SessionSteering {
    app: Arc<Application>,
    session_id: SessionId,
    /// The process media store root; a journaled row's pictures are loaded
    /// from here at the round that delivers it.
    media_root: PathBuf,
    active: Arc<crate::active_turns::ActiveSteering>,
    /// Session-scoped stream that receives the delivered settlement. The
    /// executor appends the transcript row; this is how the client learns the
    /// exact input it drew reached the model.
    events: crate::event_bridge::RuntimeEventSender,
    /// The accepted input this turn consumes as its opening message, when the
    /// host promoted one. It must not also be drained as a steer.
    seed: Option<String>,
    goal: Arc<Mutex<GoalSteer>>,
    children: ChildCancels,
    tool_calls: ChildCancels,
    #[cfg(target_os = "macos")]
    recordings: recordings::LiveRecordings,
    /// Paired with `tool_calls`: the same call ids, holding the "hand the round
    /// back" handle instead of the "stop this call" handle.
    tool_yields: ChildCancels,
}

impl SessionSteering {
    fn note_window(&self, event: &leveler_engine::EngineEvent) {
        if let leveler_engine::EngineEvent::TurnStarted { turn_id, .. } = event {
            *self.active.window.lock().unwrap() = Some(turn_id.clone());
        }
    }

    async fn pending_rows(
        &self,
    ) -> Result<Vec<leveler_storage::SessionInputRecord>, leveler_engine::ports::PortError> {
        use leveler_engine::ports::PortError;
        let window =
            self.active.window.lock().unwrap().clone().ok_or_else(|| {
                PortError::Persistence("steering window has no durable turn".into())
            })?;
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))?;
        let pending = SessionInputRepository::new(&db)
            .pending(&self.session_id)
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))?;
        if pending.is_empty() {
            return Ok(pending);
        }
        let turns = TurnRepository::new(&db)
            .list(&self.session_id)
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))?;
        let current = turns
            .iter()
            .find(|turn| turn.id == window.as_str())
            .ok_or_else(|| {
                PortError::Persistence("steering window disappeared from the turn journal".into())
            })?;
        let current_lineage = steer_lineage(current)?;
        let mut eligible = Vec::new();
        for row in pending {
            if self.seed.as_deref() == Some(row.id.as_str()) {
                continue;
            }
            let origin = match row.origin_turn_id.as_ref().or(row.turn_id.as_ref()) {
                Some(id) => turns.iter().find(|turn| turn.id == id.as_str()),
                None => {
                    // Legacy rows had no origin. Only a window whose recorded
                    // lifetime contains admission can claim them on resume.
                    let admitted = chrono::DateTime::parse_from_rfc3339(&row.created_at)
                        .map_err(|error| PortError::Persistence(error.to_string()))?;
                    turns.iter().rev().find(|turn| {
                        chrono::DateTime::parse_from_rfc3339(&turn.created_at)
                            .is_ok_and(|start| start <= admitted)
                            && turn.finished_at.as_deref().is_none_or(|end| {
                                chrono::DateTime::parse_from_rfc3339(end)
                                    .is_ok_and(|end| admitted <= end)
                            })
                    })
                }
            };
            if let Some(origin) = origin {
                let origin_lineage = steer_lineage(origin)?;
                let same_lineage = match (&origin_lineage.1, &current_lineage.1) {
                    (Some(old_goal), Some(goal)) => old_goal == goal,
                    _ => origin_lineage.0 == current_lineage.0,
                };
                if same_lineage {
                    eligible.push(row);
                }
            }
        }
        Ok(eligible)
    }

    /// Whether this session already holds user input the next round will
    /// consume. Read-only on purpose: it must not take the text, only tell a
    /// newly started observation call that there is nothing to wait for.
    fn input_is_waiting(&self) -> bool {
        self.active
            .input_signal
            .load(std::sync::atomic::Ordering::Acquire)
            || !self
                .goal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending
                .is_empty()
    }
}

fn steer_lineage(
    turn: &leveler_storage::TurnRecord,
) -> Result<(TurnId, Option<leveler_core::GoalId>), leveler_engine::ports::PortError> {
    let root = TurnId::new(turn.id.clone());
    if let Some(payload) = turn.payload.as_deref()
        && serde_json::from_str::<serde_json::Value>(payload)
            .is_ok_and(|value| value.get("version").and_then(serde_json::Value::as_u64) == Some(2))
    {
        let lineage = leveler_engine::decode_turn_continuation(payload)
            .map_err(|error| leveler_engine::ports::PortError::Persistence(error.to_string()))?;
        return Ok((lineage.root_turn_id.unwrap_or(root), lineage.goal_id));
    }
    Ok((root, None))
}

impl leveler_agent::SteeringSource for SessionSteering {
    #[cfg(target_os = "macos")]
    fn recording_started(&self, activity: leveler_tools::tools::RecordingActivity) {
        self.recordings
            .track(self.session_id.clone(), activity, self.events.clone());
    }

    fn take_pending(&self) -> Vec<String> {
        Vec::new()
    }

    fn pending_inputs_for_round(
        &self,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<leveler_agent::PendingUserInput>, leveler_engine::ports::PortError>,
    > {
        Box::pin(async {
            let admission = self.active.admission_closed.lock().await;
            // Admission closed means this turn is being stopped. Nothing that
            // arrives from here on may enter its model context: the message
            // belongs to the next turn.
            if *admission {
                return Ok(Vec::new());
            }
            *self.active.model_interrupt.lock().unwrap() = CancellationToken::new();
            let mut rows = self.pending_rows().await?;
            // Input a stopped turn carried forward belongs to THIS turn. Bind
            // it before reading it so a crash leaves the same binding for the
            // resumed round, and a dying executor (bound to the old turn) can
            // never consume it.
            let window = self.active.window.lock().unwrap().clone();
            if let Some(window) = window {
                let db = self.app.open_database().await.map_err(|error| {
                    leveler_engine::ports::PortError::Persistence(error.to_string())
                })?;
                let promoted = SessionInputRepository::new(&db)
                    .claim_promoted(&self.session_id, &window)
                    .await
                    .map_err(|error| {
                        leveler_engine::ports::PortError::Persistence(error.to_string())
                    })?;
                rows.extend(
                    promoted
                        .into_iter()
                        .filter(|row| self.seed.as_deref() != Some(row.id.as_str())),
                );
                // Admission order stays the FIFO the user created; the
                // journal stores every row with the same timestamp format.
                rows.sort_by(|left, right| left.created_at.cmp(&right.created_at));
            }
            self.active
                .input_signal
                .store(false, std::sync::atomic::Ordering::Release);
            let now = leveler_core::now();
            let mut inputs = Vec::new();
            for row in rows.into_iter().take_while(|row| !row.editing_at(now)) {
                let model_text = self.app.plaintext_disclosures().input_text(
                    self.session_id.as_str(),
                    &row.id,
                    row.revision,
                );
                let attachments = parse_attachment_refs(&row.attachments).map_err(|error| {
                    leveler_engine::ports::PortError::Persistence(format!(
                        "input {} has unreadable attachments: {error}",
                        row.id
                    ))
                })?;
                let images =
                    load_steer_images(&self.media_root, &attachments).map_err(|error| {
                        leveler_engine::ports::PortError::Persistence(format!(
                            "input {} pictures could not be loaded: {error}",
                            row.id
                        ))
                    })?;
                inputs.push(leveler_agent::PendingUserInput {
                    id: Some(row.id),
                    text: row.content,
                    images,
                    model_text,
                });
            }
            Ok(inputs)
        })
    }

    fn input_consumed(&self, id: &str, ordinal: Option<u64>) {
        // The admission decision is spent once this exact input reached the
        // transcript. A later round or turn cannot inherit it.
        self.app
            .plaintext_disclosures()
            .remove_input(self.session_id.as_str(), id);
        self.events.note_consumed_input();
        let _ = self.events.send(RuntimeEvent::InputSettled {
            message_id: MessageId::new(id),
            state: UiInputState::Delivered,
            reason: String::new(),
            ordinal,
        });
    }

    fn take_seed_model_text(&self, seed_input_id: Option<&str>) -> Option<String> {
        self.app
            .plaintext_disclosures()
            .take_seed(self.session_id.as_str(), seed_input_id)
    }

    fn goal_declaration_model_text(&self, declaration: &str) -> Option<String> {
        self.app
            .plaintext_disclosures()
            .take_goal_if_matches(self.session_id.as_str(), declaration)
    }

    fn model_attempt_interrupt(&self) -> Option<CancellationToken> {
        Some(self.active.model_interrupt.lock().unwrap().clone())
    }

    fn try_close_input_admission(
        &self,
        cancellation: CancellationToken,
    ) -> futures::future::BoxFuture<'_, Result<bool, leveler_engine::ports::PortError>> {
        Box::pin(async move {
            loop {
                let mut closed = self.active.admission_closed.lock().await;
                if !self.goal.lock().unwrap().pending.is_empty() {
                    return Ok(false);
                }
                let rows = self.pending_rows().await?;
                if let Some(head) = rows.first() {
                    let now = leveler_core::now();
                    let Some(deadline) = head.edit_expires_ms.filter(|_| head.editing_at(now))
                    else {
                        return Ok(false);
                    };
                    // The turn can continue once the oldest steer becomes
                    // available. Avoid spending model rounds while it is reserved.
                    let changed = self.active.changed.notified();
                    drop(closed);
                    let remaining = (deadline - now.timestamp_millis()) as u64;
                    tokio::select! {
                        _ = cancellation.cancelled() => return Ok(false),
                        _ = changed => {},
                        _ = tokio::time::sleep(std::time::Duration::from_millis(remaining)) => {},
                    }
                    continue;
                }
                // No ordinary steer is waiting. A carried-forward input is
                // owed to this turn too: keep admission open so the next round
                // delivers it instead of leaving it for a turn that may never
                // start.
                let db = self.app.open_database().await.map_err(|error| {
                    leveler_engine::ports::PortError::Persistence(error.to_string())
                })?;
                if !SessionInputRepository::new(&db)
                    .promoted(&self.session_id)
                    .await
                    .map_err(|error| {
                        leveler_engine::ports::PortError::Persistence(error.to_string())
                    })?
                    .is_empty()
                {
                    return Ok(false);
                }
                *closed = true;
                return Ok(true);
            }
        })
    }

    fn seed_input_id(&self) -> Option<String> {
        self.seed.clone()
    }

    fn goal_requested(&self) -> bool {
        self.goal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requested
    }

    fn take_goal_declaration(&self) -> Option<String> {
        let mut goal = self
            .goal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if goal.pending.is_empty() {
            None
        } else {
            let declaration = goal.pending.remove(0);
            drop(goal);
            self.events.note_consumed_input();
            Some(declaration)
        }
    }

    fn child_started(&self, id: &str, cancel: CancellationToken) {
        self.children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(self.session_id.clone())
            .or_default()
            .insert(id.to_string(), cancel);
    }

    fn child_ended(&self, id: &str) {
        release_cancel(&self.children, &self.session_id, id);
    }

    fn tool_call_started(&self, id: &str, cancel: CancellationToken, yield_now: CancellationToken) {
        for (handles, token) in [
            (&self.tool_calls, cancel),
            (&self.tool_yields, yield_now.clone()),
        ] {
            handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(self.session_id.clone())
                .or_default()
                .insert(id.to_string(), token);
        }
        // Input that arrived BEFORE this call registered is not lost: the
        // message is answered at the top of the next round whether or not the
        // call was already running, so an observation call that starts here
        // has nothing left to observe for.
        if self.input_is_waiting() {
            yield_now.cancel();
        }
    }

    fn tool_call_ended(&self, id: &str) {
        release_cancel(&self.tool_calls, &self.session_id, id);
        release_cancel(&self.tool_yields, &self.session_id, id);
    }
}

/// The `/btw` mode contract, with the person's question quoted inside it.
///
/// The contract bounds SIDE EFFECTS, not tool calls: read-only investigation is
/// allowed (the surface handed to the model holds no mutating tool), while
/// workspace mutation and any change to the main task stay forbidden. The row
/// is a runtime notice. It is not submitted user input, and it is not appended
/// to the main transcript.
///
/// `runtime_context` is the binding read-only projection of the main task
/// ([`crate::side_question`]): the ids and facts needed to answer a status
/// question from the runtime instead of from unbound files.
fn side_question_message(question: &str, runtime_context: &str) -> Message {
    Message::user(
        format!(
            "【旁问 / btw】这是主任务之外的旁问。回答需要时可以使用只读工具。\n\n不要修改工作区，不要推进或改变主任务，也不要改动它的目标、计划、完成状态或执行状态。\n\n独立回答这个旁问，然后回到主任务，不改变主任务。\n\n{runtime_context}\n\n【旁问】{question}"
        ),
        TranscriptOrigin::RuntimeNotice {
            notice: leveler_model::RuntimeNoticeKind::SideQuestion,
        },
    )
}

/// One streamed user-shell chunk: the store tail and the persisted/forwarded
/// transient event move together, so live and reconnect views cannot drift.
async fn append_user_shell_chunk(
    store: &crate::user_shell::UserShellStore,
    log: &leveler_engine::EventLog<'_>,
    forward: &mut (dyn FnMut(leveler_engine::EngineEvent) + Send),
    session_id: &SessionId,
    id: &leveler_core::UserShellId,
    chunk: leveler_execution::OutputChunk,
) {
    store.append_output(session_id, id, &chunk.text);
    let _ = log
        .append(
            None,
            leveler_engine::EngineEvent::UserShellOutput {
                execution_id: id.clone(),
                stream: crate::user_shell::stream_tag(chunk.stream).to_string(),
                chunk: chunk.text,
            },
            forward,
        )
        .await;
}

/// Persist the terminal result of a background process task as a durable engine
/// fact.
///
/// The starting call's own `ToolCallFinished` recorded only that the process
/// STARTED. When the task finally exits, that result has to be attributable to
/// the same call — otherwise a test moved to the background after 15 seconds
/// runs, passes, and is invisible to `update_goal(complete)` both live and after
/// a resume. The registry owns the task→call link; this writes the fact that
/// call_id, the argv, and the exit decided.
///
/// The terminal state is observable even when it provides no verification
/// evidence. The lifecycle bridge and turn-boundary reconcile share the same
/// fenced, idempotent append.
pub(crate) async fn persist_background_task_finished(
    app: &Application,
    session_id: SessionId,
    task: &leveler_execution::BackgroundTaskSnapshot,
) {
    if !task.status.is_terminal() || task.owner_scope.as_deref() != Some(session_id.as_str()) {
        return;
    }
    let origin = if task.id.starts_with("host-") {
        app.background_tasks()
            .hosted_task_origin(&task.id, session_id.as_str())
    } else {
        Some(leveler_execution::BackgroundTaskOrigin {
            call_id: task.origin_call_id.clone(),
            goal_id: task.goal_id.clone(),
        })
    };
    let Some(leveler_execution::BackgroundTaskOrigin {
        call_id: Some(call_id),
        goal_id,
    }) = origin
    else {
        // User shells and internal services have no tool call to attribute.
        return;
    };
    const OUTPUT_TAIL_BYTES: usize = 4096;
    let output_start = leveler_core::ceil_char_boundary(
        &task.log,
        task.log.len().saturating_sub(OUTPUT_TAIL_BYTES),
    );
    let task_id = &task.id;
    // The observed change set belongs to the terminal execution fact, not to
    // whichever route later reads the result. Persisting it here is what lets
    // an auto-delivered notice and a `wait_task` read account the same
    // workspace change, including after this runtime is gone.
    let registry = app.background_tasks();
    let mut modified = match registry
        .settlement_changes_for(task_id, session_id.as_str(), false)
        .await
    {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                %error,
                task = task_id,
                "could not read the background task's settlement change set"
            );
            None
        }
    };
    if modified.is_none() && task_id.starts_with("host-") {
        // The owning runtime may have died before it observed the exit, so the
        // journal settlement was never committed. Only a durable record that
        // proves the exit authorizes the diff: an `Unknown` fact whose process
        // may still exist keeps its write reservation, so this publication must
        // not settle it (and its change set is honestly unknown).
        match registry.reconcile_settlement(task_id).await {
            Ok(Some(_)) | Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    task = task_id,
                    "could not reconcile the hosted task settlement"
                );
            }
        }
        modified = match registry
            .settlement_changes_for(task_id, session_id.as_str(), false)
            .await
        {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(
                    %error,
                    task = task_id,
                    "could not read the background task's settlement change set after reconcile"
                );
                None
            }
        };
    }
    // The start must be durable before the result. A task handed off from a
    // foreground call can exit before the live start row reaches the log, and
    // a lifecycle replayed from the log must still pair this result with what
    // ran, under which call and lifetime. The insert is a no-op when the live
    // start is already recorded.
    let start = leveler_engine::EngineEvent::BackgroundTaskStarted {
        call_id: call_id.clone(),
        task_id: task.id.clone(),
        program: task.program.clone(),
        args: task.args.clone(),
        lifetime: task.lifetime.as_str().to_string(),
    };
    let event = leveler_engine::EngineEvent::BackgroundTaskFinished {
        call_id,
        task_id: task_id.clone(),
        goal_id,
        program: task.program.clone(),
        args: task.args.clone(),
        // A zero exit is the only pass. An exit whose code could not be
        // established is not a pass either.
        is_error: task.status != leveler_execution::BackgroundTaskStatus::Exited
            || task.exit_code != Some(0),
        exit_code: task.exit_code,
        status: Some(task.status),
        output: task.log[output_start..].to_owned(),
        output_truncated: task.log_truncated || output_start != 0,
        modified,
    };
    // The result belongs to the call that started it, not to whichever turn
    // happens to be open now; the goal reader scopes by call identity.
    let result = async {
        let db = app.open_database().await?;
        let runtime = app.runtime_id()?;
        let boot = app.boot_id()?;
        let now = leveler_core::now();
        let (_, start_payload) = start
            .to_row()
            .map_err(crate::session::app_error_from_engine)?;
        // The start is required before the terminal fact; if it cannot be
        // written, the finish is not written either and the reconcile path
        // retries both later. A terminal row without a start would be an
        // orphan that replay has to guess at.
        db.append_background_task_started_if_missing(
            &session_id,
            &runtime,
            &boot,
            task_id,
            &start_payload,
            now,
        )
        .await?;
        let (_, payload) = event
            .to_row()
            .map_err(crate::session::app_error_from_engine)?;
        db.append_background_task_finished(&session_id, &runtime, &boot, task_id, &payload, now)
            .await?;
        Ok::<_, crate::AppError>(())
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, %task_id, "could not persist background terminal fact");
    }
}

/// Record background results that finished while nothing was watching.
///
/// A client-attached session gets these facts live from the lifecycle bridge. A
/// headless run, or a runtime that was busy elsewhere, has no such stream, so
/// the turn boundary is where the durable record catches up — including the
/// turn that RESUMES after a crash. Idempotent: an already-recorded task is
/// skipped, so a result is never counted twice.
pub(crate) async fn reconcile_background_evidence(app: &Application, session_id: &SessionId) {
    let registry = app.background_tasks();
    let mut snapshots = registry
        .local_terminal_snapshots_for_scope(Some(session_id.as_str()), |_| true, usize::MAX)
        .await;
    match registry.hosted_terminal_snapshots_for_scope(session_id.as_str()) {
        Ok(hosted) => snapshots.extend(hosted),
        Err(error) => tracing::warn!(%error, "cannot reconcile hosted background facts"),
    }
    for task in snapshots {
        persist_background_task_finished(app, session_id.clone(), &task).await;
    }
}

/// Terminal process facts the Execution Host kept for this session.
///
/// The host outlives the runtime that admitted a task, so its archive can prove
/// what an engine event has not recorded yet — a task that finished while no
/// runtime was attached. Reading it claims no process and acknowledges no
/// result; the projection only reports what the fact proves. An unreadable
/// archive is reported and then treated as absent: a projection must not fail
/// a reconnect over diagnostics it could not collect, and it must never invent
/// the missing states either.
fn hosted_terminal_facts(
    app: &Application,
    session_id: &SessionId,
) -> Vec<leveler_execution::BackgroundTaskSnapshot> {
    match app
        .background_tasks()
        .hosted_terminal_snapshots_for_scope(session_id.as_str())
    {
        Ok(tasks) => tasks,
        Err(error) => {
            tracing::warn!(
                %error,
                session = session_id.as_str(),
                "cannot read Execution Host terminal facts"
            );
            Vec::new()
        }
    }
}

/// Live goal tasks whose admitting runtime generation is proven gone.
///
/// The Execution Host still owns the process, but the generation that asked
/// for the work cannot receive its result. The projection reports the task as
/// Lost even when the engine never wrote a start row, so a crash inside the
/// spawn call does not erase the work from view. Reading the archive claims no
/// process; an unreadable archive is reported and treated as absent.
fn hosted_owner_lost_facts(
    app: &Application,
    session_id: &SessionId,
) -> Vec<leveler_execution::BackgroundTaskSnapshot> {
    match app
        .background_tasks()
        .hosted_owner_lost_snapshots_for_scope(session_id.as_str())
    {
        Ok(tasks) => tasks,
        Err(error) => {
            tracing::warn!(
                %error,
                session = session_id.as_str(),
                "cannot read Execution Host owner-loss facts"
            );
            Vec::new()
        }
    }
}

/// Persist the terminal fact for an execution that completed in the background.
///
/// The original foreground ownership token is stale once another turn acquires
/// the session, so this takes the CURRENT token only when it still belongs to
/// this runtime. If another runtime owns the session, the live event is still
/// delivered but nothing is written: a stale runtime must never extend the log.
async fn persist_background_user_shell_finished(
    app: Arc<Application>,
    session_id: SessionId,
    execution_id: leveler_core::UserShellId,
    exit_code: Option<i32>,
    duration_ms: u64,
    status: String,
    output_tail: String,
    output_truncated: bool,
    full_output: Option<String>,
) {
    let Ok(db) = app.open_database().await else {
        return;
    };
    let Ok(engine) = app.task_engine(&db) else {
        return;
    };
    // A live turn from this runtime already owns the session: reuse its token.
    // An idle session has no writer, so acquire the unowned epoch briefly and
    // release it after the append. A foreign owner means this runtime must not
    // write; the live event remains the only delivery.
    let (token, acquired) = match engine.current_ownership(&session_id).await {
        Ok(Some(token)) => (token, false),
        Ok(None) => match engine.acquire_if_unowned(&session_id).await {
            Ok(Some(token)) => (token, true),
            Ok(None) | Err(_) => return,
        },
        Err(_) => return,
    };
    let log = leveler_engine::EventLog::new_owned(&db, session_id, token.clone());
    let mut forward = |_event: leveler_engine::EngineEvent| {};
    let _ = log
        .append(
            None,
            leveler_engine::EngineEvent::UserShellFinished {
                execution_id,
                exit_code,
                duration_ms,
                status,
                output_tail,
                output_truncated,
                full_output,
            },
            &mut forward,
        )
        .await;
    if acquired {
        let _ = engine.release_ownership(&token).await;
    }
}

/// The runtime's background status as the observer projection names it. One
/// mapping, so the side question and the Background Tasks page cannot describe
/// the same task differently.
fn background_status_label(status: leveler_execution::BackgroundTaskStatus) -> &'static str {
    use leveler_execution::BackgroundTaskStatus as Status;
    match status {
        Status::Running => "running",
        Status::Killing => "killing",
        Status::Exited => "exited",
        Status::Killed => "stopped",
        Status::Unknown => "unknown",
    }
}

/// Keep the newest `max` bytes of a log tail, on a char boundary. An injected
/// context must stay bounded even when a task retained hundreds of kilobytes.
fn truncate_tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let cut = leveler_core::ceil_char_boundary(text, text.len() - max);
    text[cut..].to_string()
}

/// Drop a settled child's or call's handle.
fn release_cancel(handles: &ChildCancels, session_id: &SessionId, id: &str) {
    if let Some(running) = handles
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(session_id)
    {
        running.remove(id);
    }
}

#[derive(Debug, Clone)]
struct SessionRuntimeConfig {
    /// `None` is a deterministic-only session: host commands run, agent turns
    /// fail with a clear configuration error. Never a placeholder model.
    model: Option<ModelRef>,
    mode: PermissionProfile,
    /// The contract this session was created under. Read from the session row
    /// on hydration; a fresh/unknown client defaults to V2 for new sessions.
    permission_contract: leveler_execution::PermissionContract,
    sandbox: bool,
    collaboration: String,
    /// Per-session approval policy. `AutoApprove` skips the approval overlay for
    /// this session only; the daemon-wide `auto_approve` still applies as a
    /// fallback (see `approver`). Not persisted: a restored session falls back to
    /// `Interactive` (daemon-crash continuation is out of scope for this gate).
    approval_policy: ApprovalPolicy,
    /// This session's Thinking Level override, in CodeLeveler's own vocabulary.
    /// `None` means the session inherits the configured level — which is not the
    /// same as `Some(Auto)`, a session that explicitly asked for no override.
    thinking: Option<ThinkingLevel>,
}

// This cache owns only the transient approval policy. Hydration must never
// overwrite an explicit attach that occurred while durable fields were read.
fn install_persisted_config(
    configs: &Mutex<HashMap<SessionId, SessionRuntimeConfig>>,
    session_id: &SessionId,
    mut config: SessionRuntimeConfig,
) -> SessionRuntimeConfig {
    let mut configs = configs.lock().unwrap();
    if let Some(current) = configs.get(session_id) {
        config.approval_policy = current.approval_policy;
    }
    configs.insert(session_id.clone(), config.clone());
    config
}

/// Why an agent turn cannot start on a session that has no model.
///
/// A deterministic session is legitimate: `!command` and scheduled shell
/// actions are real host executions that never call a model. Only the agent
/// surfaces require one, and they say so instead of inventing a default.
fn no_model_message(session_id: &SessionId) -> String {
    format!(
        "session {session_id} has no model configured; host commands still run, but an agent turn needs a provider and model — run `leveler init`, then choose one with /model"
    )
}

fn require_model(
    config: &SessionRuntimeConfig,
    session_id: &SessionId,
) -> Result<ModelRef, ClientError> {
    config
        .model
        .clone()
        .ok_or_else(|| ClientError::Runtime(no_model_message(session_id)))
}

/// A Space-level Knowledge window channel (no chat session row).
fn knowledge_channel(session_id: &SessionId) -> bool {
    matches!(
        session_id.as_str(),
        leveler_client_protocol::mindspace::WORKSPACE_CHANNEL
            | leveler_client_protocol::bot::WORKSPACE_CHANNEL
    )
}

/// The action name a Dream result carries; batch Dream is a distinct command.
fn mindspace_optional_space(space_id: &Option<String>) -> Result<Option<String>, String> {
    match space_id.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) if mindspace_id_ok(value) => Ok(Some(value.to_owned())),
        Some(_) => Err("invalid space_id".to_owned()),
    }
}

fn mindspace_optional_directory(directory: &Option<String>) -> Result<Option<String>, String> {
    match directory.as_deref() {
        None => Ok(None),
        Some(value) if value.trim().is_empty() => Ok(None),
        Some(value) if value.len() <= 512 && !value.contains('\0') => {
            Ok(Some(value.trim().to_owned()))
        }
        Some(_) => Err("invalid directory".to_owned()),
    }
}

fn mindspace_id_ok(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn mindspace_hash_ok(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn mindspace_failed_action(
    action: &str,
    message: &str,
) -> leveler_client_protocol::UiMindSpaceActionResult {
    leveler_client_protocol::UiMindSpaceActionResult {
        action: action.to_owned(),
        status: "failed".to_owned(),
        ok: false,
        message: message.to_owned(),
        ..Default::default()
    }
}

fn dream_action_name(batch: bool) -> &'static str {
    if batch { "batch_dream" } else { "dream" }
}

/// Whether `answer` is the decision this request already recorded.
///
/// An empty wire answer is an explicit skip. Only the identical decision may
/// be treated as a retried submission whose acknowledgement was lost; a
/// different choice belongs to a request that is over.
fn clarification_answer_matches(
    terminal: &leveler_engine::SettledClarification,
    answer: &str,
    images: &[leveler_execution::ClarificationImageRef],
    vault: &leveler_execution::secret_vault::SecretVault,
    session: Option<&SessionId>,
) -> bool {
    if answer.trim().is_empty() && images.is_empty() {
        return terminal.outcome == "skipped";
    }
    if terminal.outcome != "answered" || terminal.images != images {
        return false;
    }
    let result_text = leveler_execution::answered_result_text(answer, images.len());
    if terminal.result_text == result_text {
        return true;
    }
    // A captured answer is durable as references, so a retry of the same
    // answer recaptures the same values under fresh ids. Compare everything
    // except the reference ids, then the values themselves when this runtime
    // still holds the first capture.
    let (stored_text, stored_refs) = neutralize_secret_references(&terminal.result_text);
    let (retry_text, retry_refs) = neutralize_secret_references(&result_text);
    if stored_refs.is_empty() || stored_refs.len() != retry_refs.len() || stored_text != retry_text
    {
        return false;
    }
    let Some(session) = session else {
        return false;
    };
    stored_refs.iter().zip(&retry_refs).all(|(stored, retry)| {
        let stored_value = vault.with_value(session.as_str(), stored, str::to_string);
        let retry_value = vault.with_value(session.as_str(), retry, str::to_string);
        match (stored_value, retry_value) {
            (Ok(stored_value), Ok(retry_value)) => stored_value == retry_value,
            // The first capture expired or this runtime restarted, so its
            // value is no longer comparable. Every non-secret byte and the
            // number of references match, and the terminal is immutable
            // either way; the retry is this request's own decision rather
            // than a conflicting second answer.
            _ => true,
        }
    })
}

/// Blank every complete `[secret:sec_…]` token, preserving byte offsets, and
/// return the references in order. Used to compare a durable answer with a
/// retry that captured the same values under fresh references.
fn neutralize_secret_references(
    text: &str,
) -> (String, Vec<leveler_execution::secret_vault::SecretRef>) {
    let mut out = String::with_capacity(text.len());
    let mut references = Vec::new();
    let mut copied = 0usize;
    let mut search = 0usize;
    while let Some(relative) = text[search..].find("[secret:") {
        let start = search + relative;
        let Some(close) = text[start..].find(']') else {
            break;
        };
        let end = start + close + 1;
        if let Some(reference_text) = leveler_core::parse_secret_reference_token(&text[start..end])
            && let Ok(reference) = leveler_execution::secret_vault::SecretRef::parse(reference_text)
        {
            out.push_str(&text[copied..start]);
            out.push_str(&" ".repeat(end - start));
            references.push(reference);
            copied = end;
            search = end;
        } else {
            search = start + 1;
        }
    }
    out.push_str(&text[copied..]);
    (out, references)
}

/// The honest answer to a submission the request can no longer accept.
fn stale_clarification_answer(terminal: &leveler_engine::SettledClarification) -> ClientError {
    let state = match terminal.outcome.as_str() {
        "cancelled" => "该问题已随任务取消而关闭",
        "answered" | "skipped" => "该问题已由其他客户端处理",
        "unattended" | "timed_out" => "该问题已按无人应答结束",
        _ => "该问题已结束",
    };
    ClientError::Runtime(format!("{state}，本次回答未生效"))
}

/// Whether a durable user answer still has no continuation.
///
/// `settle_clarification` commits the decision and the tool result that
/// carries it as one batch; the runtime then admits the next window. A process
/// that dies between those writes leaves a goal that still owes work with
/// nobody driving it — the answer is durable, so it must not be lost.
///
/// Only that exact tail qualifies. Once any event other than the reaper's own
/// bookkeeping follows the tool result, the answered window moved on: the
/// interrupted turn is ordinary work the user resumes explicitly, not an
/// answer waiting for the runtime.
async fn clarification_continuation_is_owed(
    db: &leveler_storage::Database,
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
) -> Result<bool, ClientError> {
    let storage_error = |error: leveler_storage::StorageError| {
        ClientError::Runtime(format!("owed clarification: {error}"))
    };
    let turns = stores
        .turns
        .list_for_session(session_id)
        .await
        .map_err(storage_error)?;
    let Some(latest) = turns.last() else {
        return Ok(false);
    };
    if latest.status != "interrupted" {
        return Ok(false);
    }
    // A goal paused by the user waits for the user's explicit authorization;
    // a decision recorded before the pause does not lift that boundary.
    if let Some(task) = stores
        .tasks
        .task_for_session(session_id)
        .await
        .map_err(storage_error)?
    {
        let goals = stores.goals.for_task(&task).await.map_err(storage_error)?;
        if goals.iter().any(|goal| {
            goal.state == leveler_storage::GoalState::Running && goal.user_paused_at.is_some()
        }) {
            return Ok(false);
        }
    }
    let log = leveler_engine::EventLog::new(stores.events.as_ref(), session_id.clone());
    // An unanswered question is already waiting for the user; it is not an
    // answer whose continuation is owed.
    if !log
        .pending_clarifications()
        .await
        .map_err(|error| ClientError::Runtime(format!("owed clarification: {error}")))?
        .is_empty()
    {
        return Ok(false);
    }
    let rows = stores
        .events
        .load_by_types(
            session_id,
            &[
                "clarification_requested",
                "clarification_answered",
                "tool_call_finished",
            ],
        )
        .await
        .map_err(storage_error)?;
    let decode = |row: &leveler_storage::EventRecord| {
        if row.schema_version > leveler_storage::EVENT_SCHEMA_VERSION {
            return Err(ClientError::Runtime(format!(
                "owed clarification: event {} has schema_version {} > supported {}",
                row.id,
                row.schema_version,
                leveler_storage::EVENT_SCHEMA_VERSION
            )));
        }
        leveler_engine::EngineEvent::from_payload(&row.payload)
            .map_err(|error| ClientError::Runtime(format!("owed clarification: {error}")))
    };
    let mut asked: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    let mut answered: Option<(i64, ClarificationId, String, Option<String>)> = None;
    for row in &rows {
        match decode(row)? {
            leveler_engine::EngineEvent::ClarificationRequested {
                id, call_id, tool, ..
            } => {
                asked.insert(id.as_str().to_string(), (call_id, tool));
            }
            leveler_engine::EngineEvent::ClarificationAnswered { id, outcome, .. } => {
                answered = Some((row.sequence, id, outcome, row.turn_id.clone()));
            }
            _ => {}
        }
    }
    let Some((answer_sequence, id, outcome, answer_turn)) = answered else {
        return Ok(false);
    };
    // The question must belong to the turn whose interruption is being
    // recovered. An answered question in an older turn is history.
    if answer_turn.as_deref() != Some(latest.id.as_str()) {
        return Ok(false);
    }
    // Cancellation and non-user outcomes never continue a window.
    if outcome != "answered" && outcome != "skipped" {
        return Ok(false);
    }
    let Some((call_id, tool)) = asked.get(id.as_str()) else {
        return Ok(false);
    };
    // A request from before the tool identity was persisted cannot be routed
    // back to a model; it stays readable history.
    if call_id.is_empty() || tool.is_empty() {
        return Ok(false);
    }
    let mut closure = None;
    for row in &rows {
        if row.sequence <= answer_sequence || row.turn_id.as_deref() != answer_turn.as_deref() {
            continue;
        }
        if let leveler_engine::EngineEvent::ToolCallFinished {
            call_id: closed, ..
        } = decode(row)?
            && &closed == call_id
        {
            closure = Some(row.sequence);
        }
    }
    // The terminal and its tool result are one atomic batch. A missing result
    // means this is not the shape the durable path wrote; never drive from it.
    let Some(closure_sequence) = closure else {
        return Ok(false);
    };
    let after = leveler_storage::EventRepository::new(db)
        .first_after_except_types(
            session_id,
            closure_sequence,
            &[
                "turn_finished",
                "goal_checkpoint_created",
                "sub_agent_interrupted",
                "sub_agent_finished",
            ],
        )
        .await
        .map_err(storage_error)?;
    Ok(after.is_none())
}

impl InProcessRuntimeClient {
    /// Build a client that runs turns with the given model, mode, and sandbox
    /// setting.
    pub fn new(
        app: Arc<Application>,
        model: ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
    ) -> Self {
        Self::new_with_options(app, model, mode, sandbox, false)
    }

    /// Hand the runtime the token that retires its process, so
    /// `ShutdownWhenIdle` can actually end the daemon once work drains. An
    /// in-process runtime leaves this unset: it does not own a process.
    pub fn with_process_shutdown(mut self, token: CancellationToken) -> Self {
        self.process_shutdown = Some(token);
        self
    }

    /// Share the transport's attached-UI counter with this runtime, so idle
    /// eviction can tell `no client` from `a client is watching`.
    pub fn with_client_presence(mut self, waiters: leveler_local_transport::LocalWaiters) -> Self {
        self.client_presence = Some(waiters);
        self
    }

    /// Retire the process once there is no attached client and nothing is
    /// owed, for `idle_timeout`.
    ///
    /// This is resource reclamation, NOT generation handover: a daemon exists
    /// to outlive the TUI that started its work, so the countdown only starts
    /// when `active_turns == 0`, `active_background_tasks == 0`, and no local
    /// UI is attached. Any of those becoming true again resets it. A runtime
    /// already retiring (`ShutdownWhenIdle`) or quitting owns shutdown, so
    /// this supervisor stands down rather than racing it.
    ///
    /// A runtime with no process token or no client counter (the embedded
    /// path) has nothing to evict and this is a no-op.
    pub fn spawn_idle_eviction(&self, idle_timeout: std::time::Duration) {
        let Some(token) = self.process_shutdown.clone() else {
            return;
        };
        let Some(clients) = self.client_presence.clone() else {
            return;
        };
        self.idle_eviction.spawn(
            token,
            clients,
            self.active.clone(),
            self.app.background_tasks().clone(),
            idle_timeout,
        );
    }

    /// Complete a daemon retirement after the transport has drained accepted requests.
    pub async fn finish_daemon_retirement(&self) -> Result<(), ClientError> {
        self.finish_shutdown(false).await
    }

    /// Read the persisted permission mode for a session without opening a
    /// snapshot. Product hosts (Server Mode) use this to enforce a deployment
    /// permission ceiling on sessions that predate the host process.
    pub async fn persisted_permission_mode(
        &self,
        session_id: &SessionId,
    ) -> Result<leveler_client_protocol::PermissionProfile, ClientError> {
        let config = self.runtime_config(session_id).await?;
        Ok(protocol_mode(config.mode))
    }

    async fn finish_shutdown(&self, cancel_owned_work: bool) -> Result<(), ClientError> {
        if cancel_owned_work {
            self.active.cancel_all();
        }
        // A released admission is not a join. Give blocking turn drivers a
        // bounded chance to finish their database work while Tokio is live.
        if tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                self.active.drain_drivers(),
                self.auxiliary_assists.shutdown()
            );
        })
        .await
        .is_err()
        {
            tracing::warn!("turn or assist drivers did not finish cleanup before shutdown");
        }
        // Only reconcile this boot. Other owners may still use the repository.
        let reap = self
            .reap_running_turns(None, leveler_engine::ReapScope::OwnBoot)
            .await;
        if cancel_owned_work {
            let killed = self.app.background_tasks().kill_all().await;
            if killed > 0 {
                tracing::info!("shutdown reaped {killed} background task(s)");
            }
        }
        let terminal = self
            .app
            .background_tasks()
            .local_terminal_snapshots_for_scope(None, |_| true, usize::MAX)
            .await;
        for task in terminal {
            if let Some(owner) = &task.owner_scope {
                persist_background_task_finished(&self.app, SessionId::new(owner.clone()), &task)
                    .await;
            }
        }
        self.app.browser().shutdown().await;
        self.app.memory().shutdown_workers().await;
        self.app.mindspace().shutdown_workers().await;
        reap.map(|_| ())
    }

    /// Whether this process currently holds a main-turn or context-op lease
    /// for `session_id`.
    ///
    /// Distinct from a durable `turns.status = running` row: EventBridge
    /// releases the lease *after* the terminal client event is enqueued, so
    /// the row can commit while this is still true. A follow-up command
    /// (`RestoreCheckpoint`, `SubmitMessage`, compact) that admits the same
    /// session must wait for this to go false, not only for `list_running`.
    pub fn has_live_turn(&self, session_id: &SessionId) -> bool {
        self.active.is_running(session_id)
    }

    /// Start the continuation a durable user answer is still owed, if this
    /// session is in exactly that state.
    ///
    /// Idempotent with the answer and admission paths through the same gate:
    /// whichever caller arrives first admits the window, and every later caller
    /// sees a live turn and stops.
    async fn resume_owed_clarification(&self, session_id: &SessionId) -> Result<bool, ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let _gate = self.durable_clarify.lock().await;
        if self.active.is_running(session_id) {
            return Ok(false);
        }
        if !clarification_continuation_is_owed(&db, &stores, session_id).await? {
            return Ok(false);
        }
        self.continue_after_durable_answer(session_id).await?;
        Ok(true)
    }

    /// Start every continuation a crash between a durable answer and its next
    /// window left owed.
    ///
    /// The scan is bounded by goals that still owe work, not by session
    /// history. One session that cannot continue (for example its model was
    /// removed) is reported and does not stop the recovery of the others.
    pub async fn reconcile_owed_clarification_continuations(&self) -> Result<usize, ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let goals = stores
            .goals
            .unfinished()
            .await
            .map_err(|error| ClientError::Runtime(format!("owed clarification: {error}")))?;
        let mut started = 0;
        for goal in goals {
            let Some(session_id) = stores
                .tasks
                .session_for_task(&goal.task_id)
                .await
                .map_err(|error| ClientError::Runtime(format!("owed clarification: {error}")))?
            else {
                continue;
            };
            match self.resume_owed_clarification(&session_id).await {
                Ok(true) => started += 1,
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    %error,
                    session = %session_id,
                    "an owed clarification continuation could not start"
                ),
            }
        }
        Ok(started)
    }

    /// Run the owed-continuation scan without making readiness wait for it.
    ///
    /// A continuation starts a live goal window; the scan itself is local DB
    /// work, but starting windows is real side-effecting work that must not
    /// gate the first client frame. Its result is part of the same structured
    /// startup-recovery projection as Execution Host reconciliation.
    pub fn spawn_owed_clarification_recovery(self: &Arc<Self>) {
        let runtime = self.clone();
        let app = self.app.clone();
        self.app
            .startup_recovery()
            .begin(crate::startup_recovery::OWED_CONTINUATIONS);
        tokio::spawn(async move {
            let result = runtime
                .reconcile_owed_clarification_continuations()
                .await
                .map(|_| ())
                .map_err(|error| error.to_string());
            app.startup_recovery()
                .finish(crate::startup_recovery::OWED_CONTINUATIONS, result);
        });
    }

    /// Start every recovery stage this runtime owns, then tell already-attached
    /// session streams when the whole set settles.
    ///
    /// The initial snapshot carries the same state. This notification exists for
    /// the failure that lands AFTER a client has opened: without it, a stalled
    /// Execution Host would leave the first frame healthy and the failure
    /// invisible until the next reconnect.
    pub fn spawn_startup_recovery(self: &Arc<Self>, include_owed_continuations: bool) {
        self.app.spawn_execution_services_recovery();
        if include_owed_continuations {
            self.spawn_owed_clarification_recovery();
        }
        let runtime = self.clone();
        tokio::spawn(async move {
            let mut changes = runtime.app.startup_recovery().subscribe();
            let settled = changes.wait_for(|state| !state.running).await;
            let Ok(settled) = settled else {
                return;
            };
            let Some(recovery) = settled.to_wire() else {
                return;
            };
            // Only streams a client actually attached to exist here; a session
            // whose stream was never created owes nothing and will read the
            // state from its first snapshot instead.
            let streams = runtime.session_events.streams.lock().unwrap();
            for stream in streams.values() {
                let _ = stream.events.send(RuntimeEvent::StartupRecovery {
                    recovery: recovery.clone(),
                });
            }
        });
    }

    /// Like [`Self::new`], with an explicit auto-approve switch for unattended
    /// interactive TUI sessions.
    pub fn new_with_options(
        app: Arc<Application>,
        model: ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
        auto_approve: bool,
    ) -> Self {
        Self::build(app, Some(model), mode, sandbox, auto_approve)
    }

    /// Build a runtime with no default model.
    ///
    /// Deterministic execution (`RunUserShell`, scheduled actions) never
    /// consults a model, so the runtime that serves it does not require one.
    /// Creating a session is still a legitimate operation; every agent turn on
    /// such a session fails with an accurate model-configuration error.
    pub fn new_without_model(
        app: Arc<Application>,
        mode: PermissionProfile,
        sandbox: bool,
        auto_approve: bool,
    ) -> Self {
        Self::build(app, None, mode, sandbox, auto_approve)
    }

    fn build(
        app: Arc<Application>,
        model: Option<ModelRef>,
        mode: PermissionProfile,
        sandbox: bool,
        auto_approve: bool,
    ) -> Self {
        let (events, _) = broadcast::channel(2048);
        let session_events = Arc::new(SessionStreams::default());
        let media_root = app.layout.state_dir.join("media");
        let in_flight = app.in_flight_commands();
        // One flag, shared: the runtime reports it and admission enforces it.
        let shutting_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
        Self {
            app,
            default_runtime: SessionRuntimeConfig {
                model,
                mode,
                permission_contract: leveler_execution::PermissionContract::V2,
                sandbox,
                // A session the transport creates resolves its axis from the
                // request; this is the fallback for a session attached without
                // one. Same product default as a fresh Application: Chat.
                collaboration: leveler_coding_workflow::CollaborationMode::default()
                    .as_str()
                    .to_string(),
                // Per-session default; the daemon-wide `auto_approve` still
                // applies as the fallback in `approver`.
                approval_policy: ApprovalPolicy::Interactive,
                thinking: None,
            },
            session_runtime: Arc::new(Mutex::new(HashMap::new())),
            settings_edits: Arc::new(tokio::sync::Mutex::new(())),
            mcp_manage: Arc::new(tokio::sync::Mutex::new(())),
            auto_approve,
            media_root,
            events,
            session_events,
            pending: Arc::new(Mutex::new(HashMap::new())),
            pending_clarify: Arc::new(Mutex::new(HashMap::new())),
            pending_trust: Arc::new(Mutex::new(HashMap::new())),
            durable_clarify: Arc::new(tokio::sync::Mutex::new(())),
            goal_steering: Arc::new(Mutex::new(HashMap::new())),
            promotion_drivers: Arc::new(Mutex::new(std::collections::HashSet::new())),
            child_cancels: Arc::new(Mutex::new(HashMap::new())),
            followup_cancels: Arc::new(Mutex::new(HashMap::new())),
            review_cancels: Arc::new(Mutex::new(HashMap::new())),
            tool_call_cancels: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(target_os = "macos")]
            recordings: Default::default(),
            tool_call_yields: Arc::new(Mutex::new(HashMap::new())),
            auxiliary_assists: Arc::new(AuxiliaryAssists::default()),
            config_announced: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            session_wakeups_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bot_work_driver_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bot_authority_watcher_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bot_projection_version: Arc::new(Mutex::new(None)),
            bot_worker_watchers: Arc::new(Mutex::new(std::collections::HashSet::new())),
            bot_automation_watchers: Arc::new(Mutex::new(std::collections::HashSet::new())),
            bot_event_delivery: Arc::new(tokio::sync::Mutex::new(())),
            bot_worker_transition: Arc::new(tokio::sync::Mutex::new(())),
            bot_delivery_lock: Arc::new(tokio::sync::Mutex::new(())),
            bot_automation_lock: Arc::new(tokio::sync::Mutex::new(())),
            user_shells: Arc::new(crate::user_shell::UserShellStore::default()),
            checkpoints: Arc::new(crate::checkpoints::CheckpointStore::default()),
            live_views: Arc::new(crate::live_view::LiveViews::default()),
            btw: Arc::new(Mutex::new(HashMap::new())),
            active: Arc::new(ActiveTurns::with_retiring(shutting_down.clone())),
            bot_sessions: Arc::new(Mutex::new(HashMap::new())),
            shutting_down: shutting_down.clone(),
            retiring_reason: Arc::new(std::sync::Mutex::new(None)),
            process_shutdown: None,
            client_presence: None,
            idle_eviction: idle_eviction::IdleEviction::default(),
            in_flight,
        }
    }

    /// Relay structured MindSpace change boundaries (external edits, other
    /// clients/processes, capture, Dream) to every attached client stream so
    /// memory/knowledge views refresh on real changes instead of polling.
    /// Called by the composition roots that also start the watcher.
    pub fn spawn_mindspace_change_bridge(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut changes = self.app.mindspace().subscribe_changes();
        let weak = Arc::downgrade(self);
        handle.spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(change) => {
                        let Some(client) = weak.upgrade() else {
                            break;
                        };
                        client.broadcast_event(RuntimeEvent::MindSpaceChanged {
                            space_id: change.space_id,
                            version: change.version,
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "MindSpace change stream lagged");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    /// Relay automatically applied configuration generations to every attached
    /// client: one event, one refreshed snapshot per open session. Called by
    /// the composition roots that also start the watcher.
    pub fn spawn_config_bridge(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut applied = self.app.config_manager().subscribe();
        let mut failures = self.app.config_manager().subscribe_failures();
        let weak = Arc::downgrade(self);
        handle.spawn(async move {
            loop {
                tokio::select! {
                    received = applied.recv() => match received {
                        Ok(applied) => {
                            let Some(client) = weak.upgrade() else {
                                break;
                            };
                            client.announce_applied_config(&applied, None).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(skipped, "config change stream lagged");
                            // A missed generation still leaves the runtime on the
                            // latest one; ask it for the truth rather than replaying
                            // a stale event.
                            let Some(client) = weak.upgrade() else {
                                break;
                            };
                            let snapshot = client.app.config_snapshot();
                            let applied = crate::config_manager::ConfigApplied {
                                version: snapshot.version,
                                previous_version: snapshot.version,
                                change: Default::default(),
                                provider: None,
                                model: snapshot.loaded.default_model.clone(),
                                thinking: None,
                            };
                            client.announce_applied_config(&applied, None).await;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    received = failures.recv() => match received {
                        Ok((version, error)) => {
                            let Some(client) = weak.upgrade() else {
                                break;
                            };
                            client.announce_reload_failure(version, error, None);
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
        });
    }

    /// Publish one applied generation to every attached client. Effects are
    /// announced at most once per version, so a watcher reload and a `/reload`
    /// that observed the same generation do not notify twice.
    async fn announce_applied_config(
        &self,
        applied: &crate::config_manager::ConfigApplied,
        query_id: Option<CommandId>,
    ) {
        let fresh = self
            .config_announced
            .swap(applied.version, std::sync::atomic::Ordering::SeqCst)
            != applied.version;
        let running = self.active.load().0 > 0;
        let event = RuntimeEvent::ConfigReloaded {
            query_id,
            outcome: "applied".to_string(),
            version: applied.version,
            error: None,
            provider: applied.provider.clone(),
            model: applied.model.clone(),
            thinking: applied.thinking.clone(),
            changed: applied
                .change
                .labels()
                .into_iter()
                .map(str::to_string)
                .collect(),
            deferred_to_next_turn: running,
            restart_required: Self::restart_required(applied),
        };
        self.broadcast_event(event);
        if !fresh {
            return;
        }
        if applied.change.mindspace
            && let Err(error) = self.app.mindspace().refresh_watcher().await
        {
            tracing::warn!(%error, "MindSpace watcher could not follow the new configuration");
        }
        if applied.change.default_model || applied.change.models || applied.change.thinking {
            self.refresh_open_sessions().await;
        }
    }

    /// Settings that the applied generation changed but that cannot be applied
    /// to a live process. Named facts, never a silent success.
    fn restart_required(applied: &crate::config_manager::ConfigApplied) -> Vec<String> {
        let mut components = Vec::new();
        if applied.change.ui {
            components.push("ui_language".to_string());
        }
        // Browser configuration is applied to the shared capability handle on
        // reload/turn boundary without restarting the runtime.
        components
    }

    /// Report a load that kept the previous generation. Deliberately NOT a
    /// success with a warning: the outcome string is `failed` and the reason
    /// is the load error.
    fn announce_reload_failure(&self, version: u64, error: String, query_id: Option<CommandId>) {
        self.broadcast_event(RuntimeEvent::ConfigReloaded {
            query_id,
            outcome: "failed".to_string(),
            version,
            error: Some(error),
            provider: None,
            model: None,
            thinking: None,
            changed: Vec::new(),
            deferred_to_next_turn: false,
            restart_required: Vec::new(),
        });
    }

    /// Send one runtime event to the global compatibility stream AND every
    /// open session stream: a configuration fact belongs to the runtime, and a
    /// client watching any session must learn it.
    fn broadcast_event(&self, event: RuntimeEvent) {
        let _ = self.events.send(event.clone());
        let streams = self
            .session_events
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for stream in streams.values() {
            let _ = stream.events.send(event.clone());
        }
    }

    /// Republish metadata for every session this runtime already knows, so a
    /// client adopts the model/thinking/available-model list the NEXT turn will
    /// use. A running turn's snapshot still names the model it is using.
    async fn refresh_open_sessions(&self) {
        let mut ids: Vec<SessionId> = self
            .session_events
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        ids.extend(
            self.session_runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .cloned(),
        );
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids.dedup();
        for session_id in ids {
            if let Ok(session) = self.snapshot(&session_id).await {
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::SessionUpdated { session });
            }
        }
    }

    /// `/reload`: force a fresh read of every configured source and report what
    /// actually happened. A running turn is never interrupted; it keeps the
    /// generation it started with.
    async fn reload_runtime_config(&self, query_id: Option<CommandId>) -> Result<(), ClientError> {
        let outcome = self
            .app
            .reload_config(crate::config_manager::ReloadOrigin::Command, true)
            .await;
        match outcome {
            crate::config_manager::ReloadOutcome::Applied(applied) => {
                self.announce_applied_config(&applied, query_id).await;
            }
            crate::config_manager::ReloadOutcome::Unchanged { version } => {
                self.broadcast_event(RuntimeEvent::ConfigReloaded {
                    query_id,
                    outcome: "unchanged".to_string(),
                    version,
                    error: None,
                    provider: None,
                    model: None,
                    thinking: None,
                    changed: Vec::new(),
                    deferred_to_next_turn: false,
                    restart_required: Vec::new(),
                });
            }
            crate::config_manager::ReloadOutcome::Failed { error, version } => {
                self.announce_reload_failure(version, error, query_id);
            }
        }
        Ok(())
    }

    /// Answer a delivery that found its command's receipt `dispatching`.
    ///
    /// Settled meanwhile → that answer. Admitted by an unknown boot (a row
    /// from before boots were recorded) → no answer. Admitted by this boot →
    /// still being handled while it is in flight, abandoned otherwise.
    /// Admitted by another boot → still being handled while that boot holds
    /// its lease, abandoned once the lease is free. Only an abandoned receipt
    /// becomes unresolvable, durably, so later deliveries need no probe.
    async fn answer_unsettled(
        &self,
        receipts: &leveler_storage::CommandReceiptRepository<'_>,
        envelope: &CommandEnvelope,
        fingerprint: &str,
    ) -> Result<(), ClientError> {
        let command_id = &envelope.command_id;
        let unknown = || {
            ClientError::OutcomeUnknown(format!(
                "command {} is still being dispatched, or its outcome is not yet known",
                command_id.as_str()
            ))
        };
        let abandoned = match receipts
            .dispatching_boot(command_id)
            .await
            .map_err(|e| ClientError::OutcomeUnknown(e.to_string()))?
        {
            leveler_storage::DispatchingBoot::NotDispatching => false,
            leveler_storage::DispatchingBoot::Unknown => return Err(unknown()),
            leveler_storage::DispatchingBoot::Boot(boot)
                if self.app.started_boot_id().as_ref() == Some(&boot) =>
            {
                !self
                    .in_flight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(command_id.as_str())
            }
            leveler_storage::DispatchingBoot::Boot(boot) => {
                crate::runtime_boot::boot_liveness(&self.app.layout.state_dir, &boot)
                    == leveler_core::BootLiveness::Dead
            }
        };
        if abandoned
            && receipts
                .mark_unresolvable(command_id)
                .await
                .map_err(|e| ClientError::OutcomeUnknown(e.to_string()))?
        {
            return Err(unresolvable(command_id));
        }
        // Not abandoned, or it settled between the read and the write: answer
        // from whatever the receipt says now.
        match receipts
            .classify_terminal(command_id, &envelope.session_id, fingerprint)
            .await
            .map_err(|e| ClientError::OutcomeUnknown(e.to_string()))?
        {
            Some(leveler_storage::Admission::AlreadyCompleted) => Ok(()),
            Some(leveler_storage::Admission::Unresolvable) => Err(unresolvable(command_id)),
            _ => Err(unknown()),
        }
    }

    /// Session settings are read from the same durable authority as snapshots.
    async fn session_model(&self, session_id: &SessionId) -> Result<ModelRef, ClientError> {
        let config = self.runtime_config(session_id).await?;
        require_model(&config, session_id)
    }

    /// Everything a memory management action attributes its model call to: the
    /// real session database and the session's configured route.
    async fn memory_action_context(
        &self,
        session_id: &SessionId,
    ) -> Result<(Database, ModelRef), String> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| format!("memory action database unavailable: {error}"))?;
        let model = match self.session_model(session_id).await {
            Ok(model) => model,
            // The Knowledge window is a Space-level channel with no chat
            // session row. Memory Dream started from it uses the configured
            // default route (the same default `leveler memory dream` uses).
            Err(_error) if knowledge_channel(session_id) => {
                let snapshot = self.app.config_manager().snapshot();
                if let Some(default) = snapshot
                    .loaded
                    .default_model
                    .as_deref()
                    .and_then(leveler_model::ModelRef::parse)
                {
                    default
                } else {
                    snapshot
                        .loaded
                        .models
                        .first()
                        .map(|entry| {
                            leveler_model::ModelRef::new(
                                entry.profile.provider.as_str(),
                                entry.profile.id.as_str(),
                            )
                        })
                        .ok_or_else(|| {
                            "no configured model is available for memory Dream".to_owned()
                        })?
                }
            }
            Err(error) => return Err(error.to_string()),
        };
        Ok((db, model))
    }

    /// Why this session may not be deleted right now.
    ///
    /// Deletion is not cancellation: a session with a running turn or live
    /// background work must be stopped by its owner first. Silently killing
    /// that work would leave a task terminal nobody asked for; deleting the
    /// row while the work continues would leave executables with no session
    /// identity. Both are worse than asking the user to stop first.
    async fn session_delete_blocker(&self, session_id: &SessionId) -> Option<String> {
        if self.active.is_running(session_id) {
            return Some("会话仍在运行；请先停止当前任务，再删除会话".to_string());
        }
        match self
            .app
            .background_tasks()
            .try_active_snapshots_for_scope(session_id.as_str())
            .await
        {
            Ok(tasks) if !tasks.is_empty() => Some(format!(
                "会话仍有 {} 个运行中的后台任务；请先在后台任务页停止它们，再删除会话",
                tasks.len()
            )),
            Ok(_) => None,
            // Treat an unreadable execution host as "not proven idle": the
            // delete would otherwise kill work whose state we could not see.
            Err(error) => Some(format!(
                "无法确认会话的后台任务是否已停止，暂不删除：{error}"
            )),
        }
    }

    fn forget_session(&self, session_id: &SessionId) {
        if let Some(stream) = self
            .session_events
            .streams
            .lock()
            .unwrap()
            .remove(session_id)
        {
            stream.cancellation.cancel();
            stream.events.close();
        }
        self.session_runtime.lock().unwrap().remove(session_id);
        self.live_views.clear(session_id);
        self.checkpoints.drop_session(session_id);
        self.drop_btw_thread(session_id);
        self.user_shells.drop_session(session_id);
        self.goal_steering.lock().unwrap().remove(session_id);
        // The session's cached prompt index and activity outlive the turn that
        // produced them; a deleted session must not keep either in memory.
        self.app.memory().forget_session(session_id.as_str());
        self.app.secret_vault().revoke_session(session_id.as_str());
    }

    /// Drop session streams nobody is watching once the cache is over its
    /// cap, oldest first.
    ///
    /// A stream is only evicted when it has no subscriber of its own (the
    /// compatibility broadcast does not count — it carries one copy globally,
    /// not one per session), no main turn is running for it, and it has been
    /// idle for the grace period. Eviction closes the stream and cancels its
    /// background bridge task; the next publish for that session recreates
    /// both. The durable event log, not the ring, is what a later client
    /// replays.
    fn evict_idle_session_streams(&self, now: std::time::Instant) {
        let mut streams = self.session_events.streams.lock().unwrap();
        if streams.len() <= SESSION_STREAM_CACHE_CAPACITY {
            return;
        }
        let mut idle: Vec<(std::time::Instant, SessionId)> = streams
            .iter()
            .filter(|(session_id, stream)| {
                stream.events.session_receiver_count() == 0
                    && !self.active.is_running(session_id)
                    && now.saturating_duration_since(stream.last_used) >= SESSION_STREAM_IDLE_GRACE
            })
            .map(|(session_id, stream)| (stream.last_used, session_id.clone()))
            .collect();
        idle.sort_by_key(|(last_used, _)| *last_used);
        let excess = streams.len() - SESSION_STREAM_CACHE_CAPACITY;
        for (_, session_id) in idle.into_iter().take(excess) {
            if let Some(stream) = streams.remove(&session_id) {
                stream.cancellation.cancel();
                stream.events.close();
            }
        }
    }

    fn events_for(&self, session_id: &SessionId) -> crate::event_bridge::RuntimeEventSender {
        let mut streams = self.session_events.streams.lock().unwrap();
        if let Some(stream) = streams.get_mut(session_id) {
            stream.last_used = std::time::Instant::now();
            return stream.events.clone();
        }
        let (sender, _) = broadcast::channel(2048);
        // The knowledge window has no chat, replay view or global chat broadcast.
        let knowledge = matches!(
            session_id.as_str(),
            leveler_client_protocol::mindspace::WORKSPACE_CHANNEL
                | leveler_client_protocol::bot::WORKSPACE_CHANNEL
        );
        let events = if knowledge {
            crate::event_bridge::RuntimeEventSender::from(sender)
        } else {
            crate::event_bridge::RuntimeEventSender::projected(
                sender,
                self.events.clone(),
                self.live_views.clone(),
                session_id.clone(),
            )
        };
        let cancellation = self.session_events.shutdown.child_token();
        streams.insert(
            session_id.clone(),
            SessionStream {
                events: events.clone(),
                cancellation: cancellation.clone(),
                last_used: std::time::Instant::now(),
            },
        );
        drop(streams);
        self.evict_idle_session_streams(std::time::Instant::now());
        if knowledge {
            return events;
        }
        #[cfg(target_os = "macos")]
        let recordings = self.recordings.clone();
        let background_registry = self.app.background_tasks().clone();
        let mut background_events = background_registry.subscribe();
        let background_session_id = session_id.clone();
        let background_sender = events.clone();
        let background_user_shells = self.user_shells.clone();
        // Weak: the bridge task must not keep the whole application (and its
        // database pool) alive for the life of the registry subscription.
        let background_app = std::sync::Arc::downgrade(&self.app);
        tokio::spawn(async move {
            loop {
                match tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => break,
                    event = background_events.recv() => event,
                } {
                    Ok(leveler_execution::BackgroundTaskEvent::Started { owner_scope, task })
                        if owner_scope.as_deref() == Some(background_session_id.as_str()) =>
                    {
                        let _ = background_sender.send(RuntimeEvent::BackgroundTaskStarted {
                            task_id: task.id,
                            program: task.program,
                            args: task.args,
                            pid: task.pid,
                        });
                    }
                    Ok(leveler_execution::BackgroundTaskEvent::Output {
                        owner_scope,
                        task_id,
                        chunk,
                    }) if owner_scope.as_deref() == Some(background_session_id.as_str()) => {
                        let _ = background_sender
                            .send(RuntimeEvent::BackgroundTaskOutput { task_id, chunk });
                    }
                    // Readiness observed while the process keeps running. It is
                    // forwarded as its own fact so the client can collapse the
                    // log without ever treating the task as finished.
                    Ok(leveler_execution::BackgroundTaskEvent::Ready {
                        owner_scope,
                        task_id,
                        evidence,
                        elapsed_ms,
                    }) if owner_scope.as_deref() == Some(background_session_id.as_str()) => {
                        let _ = background_sender.send(RuntimeEvent::BackgroundTaskReady {
                            task_id,
                            evidence,
                            elapsed_ms,
                        });
                    }
                    Ok(leveler_execution::BackgroundTaskEvent::Exited { owner_scope, task })
                        if owner_scope.as_deref() == Some(background_session_id.as_str()) =>
                    {
                        // The runtime status is the authority, never the exit
                        // code: a killed task can read either way, and a user
                        // or session cleanup stop is not a failure.
                        let stopped =
                            task.status == leveler_execution::BackgroundTaskStatus::Killed;
                        let ok = task.status == leveler_execution::BackgroundTaskStatus::Exited
                            && task.exit_code == Some(0);
                        // An adopted user shell keeps its own execution record
                        // and gets the same terminal facts. The background
                        // registry is the lifecycle authority; this projection
                        // does not create a second task.
                        let shell_status = match task.status {
                            leveler_execution::BackgroundTaskStatus::Exited
                                if task.exit_code == Some(0) =>
                            {
                                "success"
                            }
                            leveler_execution::BackgroundTaskStatus::Exited => "failed",
                            leveler_execution::BackgroundTaskStatus::Killed => "cancelled",
                            leveler_execution::BackgroundTaskStatus::Unknown => "unknown",
                            leveler_execution::BackgroundTaskStatus::Running
                            | leveler_execution::BackgroundTaskStatus::Killing => "unknown",
                        };
                        let registry_output = task.log.clone();
                        let registry_truncated = task.log_truncated;
                        if let Some(execution_id) = background_user_shells
                            .execution_for_task(&background_session_id, &task.id)
                        {
                            // The registry log tags every chunk with its
                            // stream. The user-shell record is raw source
                            // output, so a complete capture replaces it; the
                            // registry log is only the fallback when no capture
                            // finished.
                            let capture = background_app.upgrade().and_then(|app| {
                                crate::user_shell::complete_capture_tail(
                                    &crate::user_shell::output_directory(
                                        &app.layout.state_dir,
                                        &background_session_id,
                                        &execution_id,
                                    ),
                                    crate::user_shell::OUTPUT_TAIL_CAP,
                                )
                            });
                            let (shell_output, shell_truncated) = match capture {
                                Some((text, truncated)) => (text, truncated),
                                None => (registry_output, registry_truncated),
                            };
                            let finished = background_user_shells.finish_background(
                                &background_session_id,
                                &task.id,
                                task.exit_code,
                                shell_status,
                                task.duration_ms,
                                Some(&shell_output),
                            );
                            if let Some(shell) = &finished {
                                // The live background view may have dropped
                                // chunks too; replace it with the retained
                                // record before the terminal event.
                                let _ =
                                    background_sender.send(RuntimeEvent::UserShellOutputReplaced {
                                        execution_id: execution_id.clone(),
                                        output_tail: shell.output_tail.clone(),
                                        output_truncated: shell.output_truncated,
                                    });
                                // The registry's retained log is capped. The
                                // exact capture lives beside it; announce it
                                // as a structured fact rather than injecting a
                                // path line into the output text.
                                if let Some(directory) = &shell.full_output {
                                    let _ = background_sender.send(
                                        RuntimeEvent::UserShellCaptureReady {
                                            execution_id: execution_id.clone(),
                                            directory: directory.clone(),
                                        },
                                    );
                                }
                                let _ = background_sender.send(RuntimeEvent::UserShellExited {
                                    execution_id: execution_id.clone(),
                                    exit_code: shell.exit_code,
                                    duration_ms: task.duration_ms,
                                    status: shell_status.to_string(),
                                });
                            }
                            if let Some(app) = background_app.upgrade() {
                                let session = background_session_id.clone();
                                let exit_code = task.exit_code;
                                let duration_ms = task.duration_ms;
                                let status = shell_status.to_string();
                                let full_output = finished
                                    .as_ref()
                                    .and_then(|shell| shell.full_output.clone());
                                tokio::spawn(async move {
                                    persist_background_user_shell_finished(
                                        app,
                                        session,
                                        execution_id,
                                        exit_code,
                                        duration_ms,
                                        status,
                                        shell_output,
                                        shell_truncated,
                                        full_output,
                                    )
                                    .await;
                                });
                            }
                        }
                        // Keep the terminal fact for resume even when no
                        // observer is waiting for the originating tool.
                        if let Some(app) = background_app.upgrade() {
                            persist_background_task_finished(
                                &app,
                                background_session_id.clone(),
                                &task,
                            )
                            .await;
                        }
                        if task.status == leveler_execution::BackgroundTaskStatus::Unknown {
                            let _ = background_sender.send(RuntimeEvent::BackgroundTaskUnknown {
                                task_id: task.id,
                                duration_ms: task.duration_ms,
                                output: task.log,
                            });
                        } else {
                            let _ = background_sender.send(RuntimeEvent::BackgroundTaskExited {
                                task_id: task.id,
                                exit_code: task.exit_code,
                                duration_ms: task.duration_ms,
                                ok,
                                stopped,
                                output: task.log,
                            });
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "background lifecycle stream lagged");
                        // Drop the lagged cursor first. Events after this
                        // subscription either appear in the snapshot or remain
                        // queued for the next receive, so the replacement
                        // cannot leave a stale active id behind.
                        background_events = background_registry.subscribe();
                        let snapshots = match background_registry.try_all_snapshots().await {
                            Ok(tasks) => tasks,
                            Err(error) => {
                                let _ = background_sender.send(RuntimeEvent::Notification {
                                    level: NotificationLevel::Error,
                                    message: format!("无法读取后台任务状态: {error}"),
                                });
                                continue;
                            }
                        };
                        let owned = snapshots.into_iter().filter(|task| {
                            task.owner_scope.as_deref() == Some(background_session_id.as_str())
                        });
                        let mut tasks = Vec::new();
                        let app = background_app.upgrade();
                        for task in owned {
                            if task.status.is_terminal() {
                                if let Some(app) = &app {
                                    persist_background_task_finished(
                                        app,
                                        background_session_id.clone(),
                                        &task,
                                    )
                                    .await;
                                }
                            } else {
                                tasks.push(task);
                            }
                        }
                        let tasks = tasks
                            .into_iter()
                            .map(|task| leveler_client_protocol::UiActiveBackgroundTask {
                                task_id: task.id,
                                program: task.program,
                                args: task.args,
                                elapsed_ms: task.duration_ms,
                                pid: task.pid,
                                ready_evidence: task.ready.map(|ready| ready.evidence),
                                lifetime: Some(task.lifetime.as_str().to_string()),
                            })
                            .collect();
                        #[cfg(target_os = "macos")]
                        let tasks = recordings.extend(&background_session_id, tasks);
                        let _ = background_sender
                            .send(RuntimeEvent::BackgroundTasksReconciled { tasks });
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        events
    }

    /// Associate an externally created session with this client's defaults.
    /// Legacy in-process entry points create the session through `Application`
    /// before constructing the runtime client.
    ///
    /// It only SEEDS a session this client has no live config for. A session
    /// whose config was already written by `persist_runtime_config` (create,
    /// `/clear`, `SetPermissionProfile`) keeps that value: re-inserting the
    /// client's launch defaults would overwrite the durable mode with a stale
    /// one — a second truth source for the same session.
    pub fn attach_session(&self, session_id: SessionId) {
        self.session_runtime
            .lock()
            .unwrap()
            .entry(session_id)
            .or_insert_with(|| self.default_runtime.clone());
    }

    /// The effective approval policy the daemon would use for `session_id` —
    /// the live per-session config if present, else the DB-restored config
    /// (which never carries a persisted policy, so it falls back to
    /// `Interactive`). A read-only diagnostic: lets a caller (and a regression)
    /// confirm a restored session is fail-closed and never silently auto-approves.
    pub async fn effective_approval_policy(&self, session_id: &SessionId) -> ApprovalPolicy {
        self.runtime_config(session_id)
            .await
            .map(|config| config.approval_policy)
            .unwrap_or(ApprovalPolicy::Interactive)
    }

    async fn runtime_config(
        &self,
        session_id: &SessionId,
    ) -> Result<SessionRuntimeConfig, ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let settings = SessionRepository::new(&db)
            .settings_snapshot(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .ok_or_else(|| ClientError::SessionNotFound(session_id.clone()))?;
        let mut config = self.config_from_settings(session_id, &settings)?;
        if let Ok(Some(identity)) = SessionRepository::new(&db).identity(session_id).await
            && identity.kind == "bot"
        {
            self.bot_sessions.lock().unwrap().insert(
                session_id.clone(),
                leveler_client_protocol::BotId::new(identity.id.clone()),
            );
            config.approval_policy = ApprovalPolicy::Interactive;
        }
        Ok(install_persisted_config(
            &self.session_runtime,
            session_id,
            config,
        ))
    }

    /// Publish the session row after a turn that may have changed its routes.
    ///
    /// Two facts live only in the durable session projection:
    ///
    /// - the collaboration axis. The terminal commit ends Goal mode in the
    ///   SAME transaction as the terminal fact (a goal nothing can continue
    ///   ends the route), so no client may keep painting a Goal turn: the next
    ///   submit would be predicted as Goal while the runtime runs Chat.
    /// - the goal the session still owes. A turn that did not drive it (an
    ///   ordinary question in a Chat session that owes a paused goal) must not
    ///   make clients forget it: the row is how a client re-reads the goal's
    ///   own pause state, and it is the same projection another client, a
    ///   reconnect and a replay read.
    ///
    /// A turn whose axis did not move and which owes no goal — the
    /// overwhelming majority — pays one indexed read and no snapshot.
    async fn publish_routes_after_turn(&self, session_id: &SessionId, axis_at_start: &str) {
        let axis_moved = self
            .app
            .session_product_axes(session_id)
            .await
            .is_ok_and(|axis| axis.as_str() != axis_at_start);
        if !axis_moved
            && self
                .owed_goals(session_id)
                .await
                .is_ok_and(|goals| goals.is_empty())
        {
            return;
        }
        if let Ok(session) = self.snapshot(session_id).await {
            let _ = self
                .events_for(session_id)
                .send(RuntimeEvent::SessionUpdated { session });
        }
    }

    /// The turn-scoped live model switch channel, with the runtime's own
    /// reporting attached.
    ///
    /// On adoption the runtime records the executing model (the snapshot names
    /// it) and broadcasts the refreshed snapshot; a selection that cannot be
    /// used in this turn is reported as an explicit notice. The persisted row
    /// remains the authority for the choice either way.
    fn attach_model_switch_host(
        &self,
        admission: &crate::active_turns::TurnLease,
        session_id: &SessionId,
        events: &crate::event_bridge::RuntimeEventSender,
    ) -> Arc<leveler_agent::LiveModelSwitch> {
        let switch = admission.model_switch();
        let generation = admission.generation();
        let active = self.active.clone();
        let applied_client = self.clone();
        let applied_events = events.clone();
        let applied_session = session_id.clone();
        let rejected_client = self.clone();
        let rejected_events = events.clone();
        let rejected_session = session_id.clone();
        let notification_events = events.clone();
        switch.attach_host(leveler_agent::LiveModelSwitchHost {
            applied: Box::new(move |model| {
                // Generation-bound: a late adoption report from an older turn
                // must not overwrite a newer turn's executing model.
                active.note_model_for(&applied_session, generation, model);
                let client = applied_client.clone();
                let session = applied_session.clone();
                let events = applied_events.clone();
                tokio::spawn(async move {
                    if let Ok(snapshot) = client.snapshot(&session).await {
                        let _ = events.send(RuntimeEvent::SessionUpdated { session: snapshot });
                    }
                });
            }),
            rejected: Box::new(move |model, reason| {
                let detail = switch_rejection_detail(&reason);
                let _ = notification_events.send(RuntimeEvent::Notification {
                    level: NotificationLevel::Warning,
                    message: format!(
                        "模型未切换：{detail}。已保存对 {model} 的选择；本轮继续使用原模型"
                    ),
                });
                // Publish the refreshed snapshot too: the structured
                // `model_switch` rejection is what clears the client's waiting
                // state; clients never infer it from notification text.
                let client = rejected_client.clone();
                let session = rejected_session.clone();
                let events = rejected_events.clone();
                tokio::spawn(async move {
                    if let Ok(snapshot) = client.snapshot(&session).await {
                        let _ = events.send(RuntimeEvent::SessionUpdated { session: snapshot });
                    }
                });
            }),
        });
        switch
    }

    /// Project the running turn's structured live-switch state for a snapshot.
    ///
    /// Only an explicit pending/rejected fact from the turn-scoped channel is
    /// reported; `configured_model != model` alone never implies a wait.
    fn model_switch_state(
        &self,
        session_id: &SessionId,
        executing: &Option<ModelRef>,
        configured: &Option<ModelRef>,
    ) -> Option<leveler_client_protocol::UiModelSwitch> {
        let (Some(executing), Some(configured)) = (executing.as_ref(), configured.as_ref()) else {
            return None;
        };
        if executing == configured {
            return None;
        }
        match self.active.model_switch_status(session_id, configured)? {
            leveler_agent::ModelSwitchStatus::Pending(model)
            | leveler_agent::ModelSwitchStatus::Applying(model) => {
                Some(leveler_client_protocol::UiModelSwitch {
                    model,
                    state: leveler_client_protocol::UiModelSwitchState::Pending,
                    rejection: None,
                })
            }
            leveler_agent::ModelSwitchStatus::Rejected(model, reason) => {
                Some(leveler_client_protocol::UiModelSwitch {
                    model,
                    state: leveler_client_protocol::UiModelSwitchState::Rejected,
                    rejection: Some(ui_model_switch_rejection(&reason)),
                })
            }
        }
    }

    /// Tell every client that this session now has a live turn.
    ///
    /// A client that did not submit the turn — the Desktop watching a TUI
    /// turn, a terminal reopened mid-run — otherwise keeps the previous
    /// session status and offers a NEW submission; the runtime then refuses it
    /// as busy instead of accepting it at the next round as a steer. The
    /// status is the runtime's fact, so the runtime broadcasts the refreshed
    /// snapshot at durable admission rather than waiting for a terminal.
    fn publish_turn_running(
        &self,
        session_id: SessionId,
        events: crate::event_bridge::RuntimeEventSender,
    ) {
        let runtime = self.clone();
        tokio::spawn(async move {
            if let Ok(session) = runtime.snapshot(&session_id).await {
                let _ = events.send(RuntimeEvent::SessionUpdated { session });
            }
        });
    }

    async fn owed_goals(
        &self,
        session_id: &SessionId,
    ) -> anyhow::Result<Vec<leveler_storage::GoalRecord>> {
        let db = self.app.open_database().await?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let Some(task) = stores.tasks.task_for_session(session_id).await? else {
            return Ok(Vec::new());
        };
        let mut goals = stores.goals.for_task(&task).await?;
        goals.retain(|goal| goal.state == leveler_storage::GoalState::Running);
        Ok(goals)
    }

    fn config_from_settings(
        &self,
        session_id: &SessionId,
        settings: &leveler_storage::SessionSettingsSnapshot,
    ) -> Result<SessionRuntimeConfig, ClientError> {
        let record = &settings.session;
        self.app
            .validate_session_workspace(record.repository.as_deref())
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let approval_policy = self
            .session_runtime
            .lock()
            .unwrap()
            .get(session_id)
            .map(|config| config.approval_policy)
            .unwrap_or(ApprovalPolicy::Interactive);
        Self::decode_settings(
            session_id,
            settings,
            approval_policy,
            self.app.configured_default_model(),
        )
    }

    fn decode_settings(
        session_id: &SessionId,
        settings: &leveler_storage::SessionSettingsSnapshot,
        approval_policy: ApprovalPolicy,
        configured_default: Option<ModelRef>,
    ) -> Result<SessionRuntimeConfig, ClientError> {
        let record = &settings.session;
        let stored = match record.model.as_deref() {
            Some(raw) => Some(ModelRef::parse(raw).ok_or_else(|| {
                ClientError::Runtime(format!(
                    "session {session_id} stores invalid model reference `{raw}`"
                ))
            })?),
            // A deterministic-only session. It has no model to inherit: a
            // later default must not turn it into an agent session behind the
            // user's back.
            None => None,
        };
        // An explicit `/model` choice is durable and wins. Otherwise the session
        // INHERITS the current configured default, so editing `default_model`
        // reaches the next turn without a restart. A default this environment
        // cannot resolve leaves the session on the model it already had — an
        // unusable global default must never strand a working session.
        let model = match (stored, settings.model_pinned) {
            (Some(stored), true) => Some(stored),
            (Some(stored), false) => Some(configured_default.unwrap_or(stored)),
            (None, _) => None,
        };
        let mode = crate::session::mode_from_str(&settings.mode).ok_or_else(|| {
            ClientError::Runtime(format!(
                "session {session_id} stores invalid execution mode `{}`",
                settings.mode
            ))
        })?;
        if !matches!(
            settings.kind.as_str(),
            "direct" | "orchestrate" | "orchestrated"
        ) {
            return Err(ClientError::Runtime(format!(
                "session {session_id} stores invalid execution kind `{}`",
                settings.kind
            )));
        }
        let thinking = settings
            .thinking
            .as_deref()
            .map(|raw| {
                ThinkingLevel::parse(raw).ok_or_else(|| {
                    ClientError::Runtime(format!(
                        "session {session_id} stores invalid thinking level `{raw}`"
                    ))
                })
            })
            .transpose()?;
        Ok(SessionRuntimeConfig {
            model,
            mode,
            permission_contract: contract_from_code(settings.permission_contract),
            sandbox: settings.sandbox,
            collaboration: record.collaboration.clone(),
            approval_policy,
            thinking,
        })
    }

    /// A Bot session's explicit Thinking Choice must be expressible by the
    /// model that will serve the request. Reject an incompatible switch with
    /// the model's real options instead of sending an invalid parameter or
    /// silently falling back to another level.
    async fn validate_bot_session_thinking(
        &self,
        session_id: &SessionId,
        bot_name: &str,
        model: &ModelRef,
        level: ThinkingLevel,
    ) -> Result<(), ClientError> {
        if level == ThinkingLevel::Auto {
            return Ok(());
        }
        let profile = self.app.registry().profile(model).await.map_err(|error| {
            ClientError::Runtime(format!(
                "model `{model}` cannot be resolved in this environment: {error}"
            ))
        })?;
        crate::model_resolver::validate_thinking_level(&model.to_string(), &profile, level)
            .map_err(|error| {
                ClientError::Runtime(format!(
                    "Bot {bot_name} session {session_id} cannot use thinking = \"{level}\" with model `{model}`: {error}; clear the Bot/session Thinking level to inherit or choose a compatible model/level"
                ))
            })
    }

    /// Only the CAS transaction authorizes replacing a setting. Runtime views
    /// read the committed row; they never persist a cached full-row replacement.
    async fn edit_session_settings(
        &self,
        command: &ClientCommand,
        expected: i64,
    ) -> Result<bool, ClientError> {
        use leveler_storage::{SessionEdit, SessionEditResult};
        let _projection_guard = self.settings_edits.lock().await;
        let selected_model = match &command {
            ClientCommand::SelectModel { model, .. }
            | ClientCommand::SetDefaultModel { model, .. } => Some(model.clone()),
            _ => None,
        };
        let session_id = command
            .session_id()
            .ok_or_else(|| ClientError::Runtime("setting command requires a session".into()))?;
        let bot_identity_check = matches!(
            command,
            ClientCommand::SelectModel { .. }
                | ClientCommand::SetDefaultModel { .. }
                | ClientCommand::SetThinkingLevel { .. }
                | ClientCommand::SetPermissionProfile { .. }
        );
        // A dangling Bot identity is a definite refusal before any write; it
        // must never collapse to `None` and take the ordinary-Chat path.
        let bot_session = if bot_identity_check {
            self.app
                .session_bot_record(session_id)
                .await
                .map_err(|error| match error {
                    crate::AppError::Bot(message) => ClientError::Rejected(message),
                    other => ClientError::Runtime(other.to_string()),
                })?
        } else {
            None
        };
        let bot_session_thinking = if bot_session.is_some() {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            SessionRepository::new(&db)
                .settings_snapshot(session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
                .and_then(|settings| settings.thinking)
        } else {
            None
        };
        let edit = match command {
            ClientCommand::RenameSession { name, .. } => {
                let name = name.trim();
                if name.is_empty() {
                    return Err(ClientError::Runtime("名称不能为空".into()));
                }
                SessionEdit::Title(name.to_string())
            }
            ClientCommand::SelectModel { model, .. }
            | ClientCommand::SetDefaultModel { model, .. } => {
                if !self.app.model_refs().contains(model) {
                    return Err(ClientError::Runtime(format!(
                        "model `{model}` is not configured"
                    )));
                }
                if let Some(bot) = &bot_session
                    && let Some(raw) = bot_session_thinking.as_deref()
                {
                    let level = ThinkingLevel::parse(raw).ok_or_else(|| {
                        ClientError::Runtime(format!(
                            "session {session_id} stores invalid thinking level `{raw}`"
                        ))
                    })?;
                    self.validate_bot_session_thinking(session_id, &bot.name, model, level)
                        .await?;
                }
                SessionEdit::Model(model.to_string())
            }
            ClientCommand::SetPermissionProfile { mode, contract, .. } => {
                if let Some(bot) = &bot_session
                    && crate::bot::policy::mode_rank(*mode)
                        > crate::bot::policy::mode_rank(bot.config.permission_mode)
                {
                    return Err(ClientError::Runtime(format!(
                        "Bot {} policy caps this session at {}; a session cannot widen its Bot's permission ceiling",
                        bot.name,
                        bot.config.permission_mode.as_str()
                    )));
                }
                SessionEdit::Permission {
                    mode: execution_mode(*mode).as_str().to_string(),
                    // Changing the tier alone keeps the stored contract; only an
                    // explicit Some(V2) adopts V2 in the same write.
                    contract: contract.map(contract_code),
                }
            }
            ClientCommand::SetThinkingLevel { level, .. } => {
                if let Some(bot) = &bot_session
                    && let Some(level) = level
                    && *level != ThinkingLevel::Auto
                {
                    let config = self.runtime_config(session_id).await?;
                    if let Some(model) = config.model.as_ref() {
                        self.validate_bot_session_thinking(session_id, &bot.name, model, *level)
                            .await?;
                    }
                }
                SessionEdit::Thinking(level.map(|level| level.as_str().to_string()))
            }
            ClientCommand::SetProductAxes { collaboration, .. } => {
                if !matches!(collaboration.as_str(), "chat" | "plan" | "goal") {
                    return Err(ClientError::Runtime(format!(
                        "invalid collaboration `{collaboration}`"
                    )));
                }
                SessionEdit::Collaboration(collaboration.clone())
            }
            _ => {
                return Err(ClientError::Runtime(
                    "version policy command has no setting implementation".into(),
                ));
            }
        };
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        match SessionRepository::new(&db)
            .edit_at_version(session_id, expected, &edit, leveler_core::now())
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
        {
            SessionEditResult::Conflict(_) => return Ok(false),
            SessionEditResult::Applied(_) => {}
        }
        if let Some(model) = selected_model {
            self.app.schedule_capability_discovery_for_model(&model);
        }
        // Leaving Goal mode through the general axis command must also drop
        // the in-flight declaration. Otherwise a Goal declared while a turn
        // ran would keep `goal_requested()` true and upgrade a LATER Chat turn
        // — a second, invisible writer for the axis.
        if let ClientCommand::SetProductAxes { collaboration, .. } = command
            && collaboration == "chat"
        {
            let goal = self.goal_state_for(session_id);
            let mut goal = goal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            goal.requested = false;
            goal.pending.clear();
        }
        if matches!(
            command,
            ClientCommand::SelectModel { .. } | ClientCommand::SetDefaultModel { .. }
        ) {
            // The resolved context policy is per-model: the published accounting
            // names the previous model's window, reservation and soft threshold.
            // Keeping it would show a denominator the next request never uses,
            // so drop it. The next assembled request republishes it under the
            // new policy; until then the client shows nothing.
            self.live_views.clear_context(session_id);
            // The row above is committed. Hand the newest selection to the LIVE
            // turn (if one is running): it adopts at its next request boundary
            // instead of waiting for the turn to end. The model-scoped config
            // facts are resolved HERE, outside the loop — the loop must not read
            // the configuration database itself.
            let model = match command {
                ClientCommand::SelectModel { model, .. }
                | ClientCommand::SetDefaultModel { model, .. } => model,
                _ => unreachable!("this arm only runs for a model edit"),
            };
            match self
                .app
                .execution_overrides_for_session(Some(session_id.as_str()), Some(model))
                .await
            {
                Ok(overrides) => {
                    self.active.offer_model(
                        session_id,
                        leveler_agent::ModelSwitchRequest {
                            model: model.clone(),
                            overrides,
                        },
                    );
                }
                Err(error) => {
                    // The choice is still committed and applies to the next
                    // turn. Keep this turn on the model it is already using
                    // rather than re-resolving under facts nobody could read,
                    // and report the structured failure for THIS turn.
                    tracing::warn!(
                        %error,
                        session = %session_id,
                        "live model switch overrides could not be resolved; the running turn \
                         keeps its model"
                    );
                    self.active.reject_model_offer(
                        session_id,
                        model,
                        leveler_agent::SwitchRejection::ExecutionOverridesUnavailable(
                            error.to_string(),
                        ),
                    );
                }
            }
        }
        if matches!(command, ClientCommand::SetPermissionProfile { .. }) {
            let config = self.runtime_config(session_id).await?;
            let mode = match &bot_session {
                Some(bot) => {
                    crate::bot::policy::clamp_runtime_mode(config.mode, bot.config.permission_mode)
                }
                None => config.mode,
            };
            self.app.set_live_permission_state(
                session_id.as_str(),
                config.permission_contract,
                mode,
            );
            supersede_pending_approvals(&self.pending, session_id);
        }
        // A Bot session's model picker must never rewrite the user's global
        // default model: Bot model selection is scoped to the Bot/session.
        if let ClientCommand::SetDefaultModel { model, .. } = command
            && bot_session.is_none()
        {
            // A persistent default is read by the NEXT bare launch, whose
            // environment may not contain a model that only a `--config-dir`
            // bundle offered. Writing it anyway is how a temporary environment
            // bricks the default one (`model … is not configured` at startup),
            // so the choice stays session-scoped and the user is told why.
            if self.app.model_is_in_default_environment(model) {
                crate::global_config::GlobalConfig::save_default_model(model).map_err(|error| {
                    ClientError::Runtime(format!(
                        "已切换到 {model}，但默认模型保存失败：{error}；下次启动可能恢复原模型"
                    ))
                })?;
                // The file write is not application. Reconcile the RUNNING
                // runtime now so this process never serves a generation older
                // than the file it just wrote (the watcher would get there a
                // moment later; a turn started in between must not miss it).
                if let crate::config_manager::ReloadOutcome::Failed { error, .. } = self
                    .app
                    .reload_config(crate::config_manager::ReloadOrigin::Write, true)
                    .await
                {
                    return Err(ClientError::Runtime(format!(
                        "已切换到 {model} 并写入默认模型，但运行时应用失败：{error}；\
                         运行时仍在使用上一版有效配置"
                    )));
                }
            } else {
                let _ = self
                    .events_for(session_id)
                    .send(RuntimeEvent::Notification {
                        level: leveler_client_protocol::NotificationLevel::Warning,
                        message: format!(
                            "已切换模型 {model}，但未写入默认：它只在自定义配置目录里，\
                             写入会让下次普通启动失败"
                        ),
                    });
            }
        }
        let session = self.snapshot(session_id).await?;
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::SessionUpdated { session });
        if matches!(command, ClientCommand::RenameSession { .. }) {
            let _ = self.events.send(RuntimeEvent::SessionList {
                sessions: self.list_sessions(true).await?,
            });
        }
        Ok(true)
    }

    async fn persist_turn_collaboration(
        &self,
        session_id: &SessionId,
        collaboration: &str,
    ) -> Result<(), ClientError> {
        let _projection_guard = self.settings_edits.lock().await;
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        SessionRepository::new(&db)
            .set_turn_collaboration(session_id, collaboration, leveler_core::now())
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))
    }

    /// Enter Goal mode and record the declaration in one durable write.
    ///
    /// The Goal axis without an objective is a state no client can explain
    /// and no recovery can repair; this is the only writer for `/goal <task>`.
    async fn persist_goal_declaration(
        &self,
        session_id: &SessionId,
        objective: &str,
    ) -> Result<(), ClientError> {
        let _projection_guard = self.settings_edits.lock().await;
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        // Store the objective trimmed: the bind step compares this exact
        // text, and surrounding whitespace would make the CAS miss.
        SessionRepository::new(&db)
            .set_goal_declaration(
                session_id,
                leveler_coding_workflow::CollaborationMode::Goal.as_str(),
                objective.trim(),
                leveler_core::now(),
            )
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))
    }

    /// `/resume-claude` / `/resume-codex` with no id: list this project's
    /// sessions from the source agent's local store for the picker.
    ///
    /// Discovery is bounded by the adapter crate (newest first, age and count
    /// caps) and reads the source store without writing to it.
    async fn handle_list_foreign_sessions(
        &self,
        requester_session_id: SessionId,
        tool: UiForeignTool,
    ) -> Result<(), ClientError> {
        let adapter = crate::foreign_import::adapter_tool(tool);
        let environment = self.app.environment.clone();
        let cwd = self
            .app
            .layout
            .primary_workspace()
            .map(|path| path.to_path_buf());
        let listed = tokio::task::spawn_blocking(move || {
            let root = leveler_foreign_session::default_root(adapter, &environment)
                .ok_or_else(|| "无法确定用户主目录（HOME / USERPROFILE 未设置）".to_string())?;
            leveler_foreign_session::discover(
                adapter,
                &root,
                cwd.as_deref(),
                leveler_foreign_session::MAX_SESSIONS_PER_SOURCE,
                std::time::SystemTime::now(),
            )
            .map_err(|error| error.to_string())
        })
        .await;
        let event = match listed {
            Ok(Ok(sessions)) => RuntimeEvent::ForeignSessionList {
                tool,
                sessions: sessions
                    .iter()
                    .map(crate::foreign_import::ui_session)
                    .collect(),
                error: None,
            },
            Ok(Err(error)) => RuntimeEvent::ForeignSessionList {
                tool,
                sessions: Vec::new(),
                error: Some(error),
            },
            Err(error) => RuntimeEvent::ForeignSessionList {
                tool,
                sessions: Vec::new(),
                error: Some(format!("本地扫描线程失败: {error}")),
            },
        };
        let _ = self.events_for(&requester_session_id).send(event);
        Ok(())
    }

    /// Import one foreign session and continue it in a NEW native session.
    ///
    /// The source is read once in a blocking thread (find + bounded digest),
    /// then never trusted again: the history tool re-reads the exact file on
    /// demand. Nothing is replayed and no source file is written.
    async fn handle_import_foreign_session(
        &self,
        requester_session_id: SessionId,
        tool: UiForeignTool,
        native_id: String,
    ) -> Result<(), ClientError> {
        let adapter = crate::foreign_import::adapter_tool(tool);
        let environment = self.app.environment.clone();
        let id = native_id.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            let root = leveler_foreign_session::default_root(adapter, &environment)
                .ok_or_else(|| "无法确定用户主目录（HOME / USERPROFILE 未设置）".to_string())?;
            let summary = leveler_foreign_session::find(adapter, &root, &id)
                .map_err(|error| error.to_string())?;
            let digest =
                leveler_foreign_session::digest(&summary).map_err(|error| error.to_string())?;
            Ok::<_, String>((summary, digest))
        })
        .await;
        let (summary, digest) = match loaded {
            Ok(Ok(loaded)) => loaded,
            Ok(Err(message)) => {
                self.send_foreign_import_failure(&requester_session_id, tool, native_id, message);
                return Ok(());
            }
            Err(error) => {
                self.send_foreign_import_failure(
                    &requester_session_id,
                    tool,
                    native_id,
                    format!("读取线程失败: {error}"),
                );
                return Ok(());
            }
        };

        let mut config = match self.runtime_config(&requester_session_id).await {
            Ok(config) => config,
            Err(error) => {
                self.send_foreign_import_failure(
                    &requester_session_id,
                    tool,
                    native_id,
                    format!("无法读取当前会话配置: {error}"),
                );
                return Ok(());
            }
        };
        let Some(model) = config
            .model
            .clone()
            .or_else(|| self.app.configured_default_model())
        else {
            self.send_foreign_import_failure(
                &requester_session_id,
                tool,
                native_id,
                "当前没有可用模型；先配置模型再导入".to_string(),
            );
            return Ok(());
        };
        config.model = Some(model.clone());
        // Imported work is evidence, not a goal declaration: the continuation
        // starts in Chat and the person can promote it with `/goal`.
        config.collaboration = leveler_coding_workflow::CollaborationMode::Chat
            .as_str()
            .to_string();
        let title: String = digest
            .summary
            .title
            .trim()
            .chars()
            .take(80)
            .collect::<String>()
            .trim()
            .to_string();
        let title = if title.is_empty() {
            format!("继续 {} 会话", tool.display_name())
        } else {
            title
        };
        let session_id = match self
            .app
            .create_daemon_session(
                Some(&model),
                &title,
                leveler_execution::PermissionContract::V2,
                config.mode,
                leveler_coding_workflow::CollaborationMode::Chat,
                false,
            )
            .await
        {
            Ok(session_id) => session_id,
            Err(error) => {
                self.send_foreign_import_failure(
                    &requester_session_id,
                    tool,
                    native_id,
                    format!("新建会话失败: {error}"),
                );
                return Ok(());
            }
        };

        let warning = crate::foreign_import::cwd_mismatch(
            summary.cwd.as_deref(),
            self.app.layout.primary_workspace(),
        );
        let source_cwd = summary.cwd.as_ref().map(|cwd| cwd.display().to_string());
        let prepared: Result<(), String> = async {
            self.persist_runtime_config(&session_id, config.clone())
                .await
                .map_err(|error| error.to_string())?;
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| error.to_string())?;
            ForeignSessionOriginRepository::new(&db)
                .insert(
                    session_id.as_str(),
                    tool.as_str(),
                    &summary.native_id,
                    &summary.source_path.display().to_string(),
                    source_cwd.as_deref(),
                    leveler_core::now(),
                )
                .await
                .map_err(|error| error.to_string())?;
            let text = crate::foreign_import::briefing(
                &digest,
                &leveler_core::now().to_rfc3339(),
                warning.as_deref(),
            );
            let message = Message::user(
                text,
                TranscriptOrigin::RuntimeNotice {
                    notice: leveler_model::RuntimeNoticeKind::ImportedContext,
                },
            );
            let payload = serde_json::to_string(&message).map_err(|error| error.to_string())?;
            MessageRepository::new(&db)
                .append(&session_id, &[payload], leveler_core::now())
                .await
                .map_err(|error| error.to_string())?;
            Ok(())
        }
        .await;
        if let Err(message) = prepared {
            self.discard_session(&session_id).await;
            self.send_foreign_import_failure(&requester_session_id, tool, native_id, message);
            return Ok(());
        }

        let _ = self
            .events_for(&requester_session_id)
            .send(RuntimeEvent::ForeignSessionImported {
                tool,
                native_id,
                session_id: session_id.clone(),
                warning,
            });
        let _ = self.events.send(RuntimeEvent::SessionList {
            sessions: self.list_sessions(true).await?,
        });
        match self.snapshot(&session_id).await {
            Ok(session) => {
                let _ = self
                    .events_for(&requester_session_id)
                    .send(RuntimeEvent::SessionOpened { session });
            }
            Err(error) => {
                self.notify_error(
                    &requester_session_id,
                    format!("会话已导入，但无法打开新会话: {error}；它已保留在会话列表中"),
                );
                return Ok(());
            }
        }

        // The continuation turn carries only the harness directive; the
        // briefing above is already durable and arrives as prior context.
        let admission = match self.active.admit(&session_id) {
            Ok(admission) => admission,
            Err(error) => {
                self.notify_error(
                    &session_id,
                    format!("会话已导入，但接续回合无法启动: {error}；新会话已保留，可手动继续"),
                );
                return Ok(());
            }
        };
        self.checkpoint_before_turn(&session_id, "导入会话").await;
        let parts = vec![ContentPart::Text {
            text: crate::foreign_import::CONTINUATION_DIRECTIVE.to_string(),
        }];
        let accepted = self.spawn_content_turn(
            session_id.clone(),
            parts,
            TranscriptOrigin::RuntimeNotice {
                notice: leveler_model::RuntimeNoticeKind::ImportedContext,
            },
            admission,
            config,
            model,
        );
        if let Err(error) = await_turn_acceptance(accepted).await {
            self.notify_error(
                &session_id,
                format!("会话已导入，但接续回合启动失败: {error}；新会话已保留，可手动继续"),
            );
        }
        Ok(())
    }

    fn send_foreign_import_failure(
        &self,
        requester_session_id: &SessionId,
        tool: UiForeignTool,
        native_id: String,
        message: String,
    ) {
        let _ =
            self.events_for(requester_session_id)
                .send(RuntimeEvent::ForeignSessionImportFailed {
                    tool,
                    native_id,
                    message,
                });
    }

    async fn persist_runtime_config(
        &self,
        session_id: &SessionId,
        config: SessionRuntimeConfig,
    ) -> Result<(), ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let sessions = SessionRepository::new(&db);
        if sessions
            .get(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .is_none()
        {
            return Err(ClientError::SessionNotFound(session_id.clone()));
        }
        // A deterministic-only session has no model to persist. Writing `NULL`
        // over an existing model would also erase an explicit choice; the row
        // already says what it is.
        if let Some(model) = &config.model {
            sessions
                .update_model(session_id, &model.to_string(), leveler_core::now())
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
        }
        sessions
            .set_execution(
                session_id,
                config.mode.as_str(),
                config.sandbox,
                "direct",
                leveler_core::now(),
            )
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        sessions
            .set_axes(
                session_id,
                &config.collaboration,
                "single",
                leveler_core::now(),
            )
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        sessions
            .set_thinking(
                session_id,
                config.thinking.map(|level| level.as_str()),
                leveler_core::now(),
            )
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        // One permission change, both projections: the row above is the
        // durable record, this is the same value as RUNNING state. Without
        // it a turn already executing keeps authorizing under the profile it
        // started with while the UI and the row show the new one.
        self.app
            .set_live_permission_profile(session_id.as_str(), config.mode);
        self.session_runtime
            .lock()
            .unwrap()
            .insert(session_id.clone(), config);
        Ok(())
    }

    /// Record a checkpoint at the current transcript length, before a turn runs.
    ///
    /// When the transcript length cannot be determined the checkpoint is
    /// skipped entirely — a fallback ordinal of 0 would restore to an empty
    /// transcript, silently wiping the whole conversation.
    async fn checkpoint_before_turn(&self, session_id: &SessionId, label: &str) {
        let loaded = match self.app.open_database().await {
            Ok(db) => db
                .conversation_checkpoint_boundary(session_id)
                .await
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        let Ok((ordinal, event_cursor)) = loaded else {
            tracing::warn!(
                session_id = %session_id.as_str(),
                "skipping checkpoint: transcript length unavailable (a 0-ordinal \
                 fallback would restore to an empty conversation)"
            );
            return;
        };
        let label: String = label.chars().take(40).collect();
        let checkpoint = UiCheckpoint {
            id: CheckpointId::generate(),
            label,
            ordinal,
        };
        // Capture the workspace too (git repos only), so restoring the
        // checkpoint rolls back the files the turn changed — including
        // command-driven mutations (plan B9 on top of A8).
        let snapshot = match self.app.layout.primary_workspace() {
            None => None,
            Some(root) => match leveler_execution::WorkspaceSnapshot::capture(root).await {
                Ok(snapshot) => snapshot, // None: not a git repo (transcript-only)
                Err(error) => {
                    tracing::warn!("checkpoint workspace snapshot failed: {error}");
                    None
                }
            },
        };
        self.checkpoints.record(
            session_id,
            crate::checkpoints::Checkpoint {
                view: checkpoint.clone(),
                event_cursor,
                workspace: snapshot,
            },
        );
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::CheckpointCreated { checkpoint });
    }

    /// Tell the user a direct shell command was rejected, or return the
    /// rejection to the caller.
    ///
    /// A scheduled delivery has no user watching the session. Answering `Ok`
    /// for work the runtime refused would acknowledge a delivery that no
    /// execution will ever carry, leaving the dispatcher to discover the loss
    /// only by timing out into `unknown`. Delivery callers therefore get a
    /// definite error; interactive callers keep the notice-only behaviour.
    fn reject_user_shell(
        &self,
        session_id: &SessionId,
        origin: &Option<CommandId>,
        message: String,
    ) -> Result<(), ClientError> {
        if origin.is_some() {
            Err(ClientError::Runtime(message))
        } else {
            self.notify_error(session_id, message);
            Ok(())
        }
    }

    /// Run one explicit user shell command (`!command`). USER-ORIGINATED
    /// DIRECT EXECUTION: no model, no agent loop, no tool registry. The
    /// ActiveTurns slot enforces the Idle/AgentTurn/UserShell foreground
    /// mutex; host safety (confinement, sandbox, env scrub, tree kill) rides
    /// the same substrate as agent shell execution.
    async fn handle_run_user_shell(
        &self,
        session_id: SessionId,
        command: String,
        origin: Option<CommandId>,
    ) -> Result<(), ClientError> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return self.reject_user_shell(
                &session_id,
                &origin,
                "在 ! 后输入要执行的命令".to_string(),
            );
        }
        // The hang guard protects the user too (backgrounding via `&`,
        // credential-file reads, comment-swallowed commands) — same rules as
        // the agent's shell tool, stated to the user instead of the model.
        if let Some(reason) = leveler_tools::tools::refuse_shell_script(trimmed) {
            return self.reject_user_shell(&session_id, &origin, format!("命令被拒绝: {reason}"));
        }
        // Hydrate/validate the session before taking the foreground slot. The
        // user shell does not read the Agent profile from it: `!command` is
        // the person's own execution, not an Agent tool call.
        self.runtime_config(&session_id).await?;
        let admission = match self.active.admit(&session_id) {
            Ok(admission) => admission,
            Err(crate::active_turns::TurnAdmissionError::Busy(_)) => {
                return self.reject_user_shell(
                    &session_id,
                    &origin,
                    "Agent 正在运行 · 等待完成或先取消当前任务".to_string(),
                );
            }
            Err(error) => {
                return self.reject_user_shell(&session_id, &origin, error.to_string());
            }
        };
        let cancel = admission.cancellation();
        let (runner, request, cwd) = match self.app.user_shell_execution(trimmed) {
            Ok(parts) => parts,
            Err(error) => {
                self.active.finish(&admission);
                return self.reject_user_shell(
                    &session_id,
                    &origin,
                    format!("无法构造执行环境: {error}"),
                );
            }
        };
        let id = leveler_core::UserShellId::new(format!("ush-{}", leveler_core::new_uuid_string()));
        let cwd_display = cwd.display().to_string();
        let handoff = CancellationToken::new();
        self.user_shells.begin(
            &session_id,
            id.clone(),
            trimmed.to_string(),
            cwd_display.clone(),
            origin.clone(),
            cancel.clone(),
            handoff.clone(),
            false,
            None,
        );

        let app = self.app.clone();
        let events = self.events_for(&session_id);
        let store = self.user_shells.clone();
        let active = self.active.clone();
        let command_text = trimmed.to_string();
        // spawn_blocking + block_on (the turn-spawn pattern): the worker's
        // future borrows a `&mut dyn FnMut` observer across awaits, so it is
        // !Send by construction; the blocking-thread bridge sidesteps that
        // without loosening the EventLog observer contract.
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                // Canonical facts go through the session EventLog with no turn
                // attribution (persist-before-forward; transient output chunks
                // skip the store automatically) and are projected by the SAME
                // exhaustive EventBridge every other client fact uses.
                let mut bridge = crate::event_bridge::EventBridge::new(events.clone());
                let db = match app.open_database().await {
                    Ok(db) => db,
                    Err(error) => {
                        store.finish(&session_id, &id, None, "failed", None, None);
                        active.finish(&admission);
                        let _ = events.send(RuntimeEvent::Notification {
                            level: NotificationLevel::Error,
                            message: format!("无法打开会话数据库: {error}"),
                        });
                        return;
                    }
                };
                // A stale runtime must never stamp user shell facts into a
                // session another runtime now owns — and if this runtime may
                // not own the session, it must not run a shell there at all.
                let fenced = async {
                    let engine = app.task_engine(&db)?;
                    engine
                        .acquire_ownership(&session_id)
                        .await
                        .map_err(crate::session::app_error_from_engine)
                }
                .await;
                let token = match fenced {
                    Ok(token) => token,
                    Err(error) => {
                        store.finish(&session_id, &id, None, "failed", None, None);
                        active.finish(&admission);
                        let _ = events.send(RuntimeEvent::Notification {
                            level: NotificationLevel::Error,
                            message: format!("无法获得会话执行所有权: {error}"),
                        });
                        return;
                    }
                };
                let log =
                    leveler_engine::EventLog::new_owned(&db, session_id.clone(), token.clone());
                let mut forward = |event: leveler_engine::EngineEvent| bridge.forward(event);
                let _ = log
                    .append(
                        None,
                        crate::user_shell::started_event(
                            &id,
                            &command_text,
                            &cwd_display,
                            origin.as_ref(),
                        ),
                        &mut forward,
                    )
                    .await;

                let shell_write_scope = request.write_scope.clone();
                let shell_cwd = request.cwd.clone();
                let shell_program = command_text.clone();
                let runner_for_resume = runner.clone();
                // The in-memory tail is bounded by design. This directory is
                // the exact byte copy that makes a capped result still
                // completely retrievable, before and after a background handoff.
                let tee_directory = crate::user_shell::prepare_output_directory(
                    &app.layout.state_dir,
                    &session_id,
                    &id,
                );
                let run_tee = tee_directory.clone();
                // The execution runner installs the owner-death guard before the
                // child can do work (it survives a SIGKILL of this runtime) and
                // disarms it once the foreground outcome is known or the
                // process is handed to the background registry.
                let (tx, mut rx) = tokio::sync::mpsc::channel(64);
                let mut run = tokio::spawn({
                    let cancel = cancel.clone();
                    let handoff = handoff.clone();
                    async move {
                        runner
                            .run_streaming_handoff_tee(
                                request,
                                cancel,
                                tx,
                                handoff,
                                Some(leveler_execution::OutputTee { directory: run_tee }),
                            )
                            .await
                    }
                });
                let joined = loop {
                    tokio::select! {
                        joined = &mut run => break joined,
                        chunk = rx.recv() => match chunk {
                            Some(chunk) => {
                                append_user_shell_chunk(
                                    &store,
                                    &log,
                                    &mut forward,
                                    &session_id,
                                    &id,
                                    chunk,
                                )
                                .await;
                            }
                            None => break run.await,
                        },
                    }
                };
                let outcome = match joined {
                    Ok(outcome) => outcome,
                    Err(join_error) => {
                        StreamOutcome::Completed(Err(leveler_execution::ProcessError::Io {
                            program: "user-shell".into(),
                            source: std::io::Error::other(join_error.to_string()),
                        }))
                    }
                };
                let result = if let StreamOutcome::HandedOff(parts) = outcome {
                    let parts = *parts;
                    if cancel.is_cancelled() {
                        // Cancellation won before the transfer committed.
                        store.complete_background_request(
                            &session_id,
                            &id,
                            Err("命令已取消".to_string()),
                        );
                        runner_for_resume
                            .finish_handoff(parts, cancel.clone())
                            .await
                    } else {
                        let started = store
                            .active_started(&session_id, &id)
                            .unwrap_or_else(std::time::Instant::now);
                        let (initial_output, initial_truncated) = store
                            .foreground_output(&session_id, &id)
                            .unwrap_or_default();
                        let observer_events = events.clone();
                        let observer_store = store.clone();
                        let observer_session = session_id.clone();
                        let observer_id = id.clone();
                        let observer =
                            std::sync::Arc::new(move |stream: OutputStream, text: &str| {
                                observer_store.append_background_output(
                                    &observer_session,
                                    &observer_id,
                                    text,
                                );
                                let stream = match stream {
                                    OutputStream::Stdout => "stdout",
                                    OutputStream::Stderr => "stderr",
                                };
                                let _ = observer_events.send(RuntimeEvent::UserShellOutput {
                                    execution_id: observer_id.clone(),
                                    stream: stream.to_string(),
                                    chunk: text.to_string(),
                                });
                            });
                        // The registry calls this before its reaper can emit
                        // a terminal event, so the live view always learns the
                        // task link before the exit of the same execution.
                        let moved_slot: Arc<Mutex<Option<crate::user_shell::BackgroundedActive>>> =
                            Arc::new(Mutex::new(None));
                        let link_store = store.clone();
                        let link_events = events.clone();
                        let link_session = session_id.clone();
                        let link_id = id.clone();
                        let link_slot = moved_slot.clone();
                        let capture_dir = tee_directory.clone();
                        let on_adopted: Arc<dyn Fn(&str) + Send + Sync> =
                            Arc::new(move |task_id: &str| {
                                let moved = link_store.background(
                                    &link_session,
                                    &link_id,
                                    task_id.to_string(),
                                    capture_dir.clone(),
                                );
                                let _ = link_events.send(RuntimeEvent::UserShellBackgrounded {
                                    execution_id: link_id.clone(),
                                    task_id: task_id.to_string(),
                                });
                                *link_slot.lock().unwrap() = moved;
                            });
                        let shell_deadline = parts.request.timeout;
                        let spec = AdoptedTaskSpec {
                            goal_id: None,
                            owner_scope: Some(session_id.as_str().to_string()),
                            writer_scope: "user-shell".to_string(),
                            // The registry row is a display fact for a process
                            // that is already running; the shell string is the
                            // useful label, not a respawn recipe.
                            program: shell_program,
                            args: Vec::new(),
                            cwd: shell_cwd,
                            write_scope: shell_write_scope,
                            lifetime: BackgroundTaskLifetime::Runtime,
                            started,
                            // A user shell that left the foreground keeps the
                            // execution window its own request carried; the
                            // handoff adds no second budget and removes none.
                            deadline: Some(shell_deadline),
                            initial_output: initial_output.clone(),
                            observer: Some(observer),
                            on_adopted: Some(on_adopted),
                            mutation_baseline: None,
                            // A user shell is not a tool call: it has its own
                            // execution record and never enters the model's
                            // verification evidence.
                            origin_call_id: None,
                        };
                        match app
                            .background_tasks()
                            .adopt(parts, rx, spec, CancellationToken::new())
                            .await
                        {
                            Ok(task_id) => {
                                let moved = moved_slot.lock().unwrap().take();
                                let backgrounded =
                                    leveler_engine::EngineEvent::UserShellBackgrounded {
                                        execution_id: id.clone(),
                                        task_id: task_id.clone(),
                                        output_tail: initial_output,
                                        output_truncated: initial_truncated,
                                    };
                                // Persist for cold resume, but deliver the live
                                // fact on the session stream directly: the
                                // foreground's bridge has already served its
                                // role and must not become a second delivery
                                // authority for this transfer.
                                let mut persist_only = |_event: leveler_engine::EngineEvent| {};
                                let _ = log.append(None, backgrounded, &mut persist_only).await;
                                active.finish(&admission);
                                let released = async {
                                    app.task_engine(&db)?
                                        .release_ownership(&token)
                                        .await
                                        .map_err(crate::session::app_error_from_engine)
                                }
                                .await;
                                if let Err(error) = released {
                                    tracing::warn!(
                                        %error,
                                        session = session_id.as_str(),
                                        "background user shell could not release the session"
                                    );
                                }
                                if let Some(moved) = moved {
                                    moved.reply(Ok(task_id));
                                }
                                return;
                            }
                            Err(error) => {
                                store.complete_background_request(
                                    &session_id,
                                    &id,
                                    Err(error.error.clone()),
                                );
                                rx = error.chunks;
                                let mut finish = Box::pin(
                                    runner_for_resume.finish_handoff(error.handoff, cancel.clone()),
                                );
                                let result = loop {
                                    tokio::select! {
                                        result = &mut finish => break result,
                                        chunk = rx.recv() => match chunk {
                                            Some(chunk) => {
                                                append_user_shell_chunk(
                                                    &store,
                                                    &log,
                                                    &mut forward,
                                                    &session_id,
                                                    &id,
                                                    chunk,
                                                )
                                                .await;
                                            }
                                            None => break finish.await,
                                        },
                                    }
                                };
                                while let Some(chunk) = rx.recv().await {
                                    append_user_shell_chunk(
                                        &store,
                                        &log,
                                        &mut forward,
                                        &session_id,
                                        &id,
                                        chunk,
                                    )
                                    .await;
                                }
                                result
                            }
                        }
                    }
                } else {
                    match outcome {
                        StreamOutcome::Completed(result) => result,
                        StreamOutcome::HandedOff(_) => unreachable!("handled above"),
                    }
                };
                // Any pending transfer request lost the race with a natural
                // exit. Answer it explicitly; it must not wait for a timeout.
                store.complete_background_request(&session_id, &id, Err("命令已结束".to_string()));
                // Drain chunks that were buffered before the receivers closed.
                while let Some(chunk) = rx.recv().await {
                    append_user_shell_chunk(&store, &log, &mut forward, &session_id, &id, chunk)
                        .await;
                }
                let status = crate::user_shell::terminal_status(&result);
                // The live channel is bounded and drops rather than block the
                // child, so the tail this store streamed can be missing bytes
                // — including the end of the output. When that happened, the
                // runner's own capture is the real head+tail and the completed
                // record uses it; its drop marker already reports retained
                // truncation, so the separate note is not added on top.
                let authoritative = match &result {
                    Ok(output) if output.live_dropped_bytes > 0 => {
                        Some(crate::user_shell::authoritative_tail(output))
                    }
                    _ => None,
                };
                if authoritative.is_none()
                    && let Ok(output) = &result
                    && output.truncated
                {
                    store.mark_output_truncated(&session_id, &id);
                }
                let exit_code = match &result {
                    Ok(output) => output.exit_code,
                    Err(_) => None,
                };
                if let Err(error) = &result
                    && !matches!(
                        error,
                        leveler_execution::ProcessError::Cancelled
                            | leveler_execution::ProcessError::CancelUnconfirmed
                    )
                {
                    // Spawn/sandbox failures never produced output — put the host
                    // error where the user will look for it. The live view is a
                    // separate projection of this same fact: the store keeps it
                    // for reconnect and the terminal record, the event makes the
                    // refusal legible while the command is still on screen.
                    let reason = format!("{error}\n");
                    store.append_output(&session_id, &id, &reason);
                    let _ = events.send(RuntimeEvent::UserShellOutput {
                        execution_id: id.clone(),
                        stream: "stderr".to_string(),
                        chunk: reason,
                    });
                }
                let (retained_tail, retained_truncated) = store
                    .foreground_output(&session_id, &id)
                    .unwrap_or_default();
                let output_tail = authoritative.clone().unwrap_or(retained_tail);
                // A live-channel drop alone is not truncation: the authoritative
                // capture may still hold every byte. Only a capture that dropped
                // its middle, or a tail longer than the store can retain, is
                // reported as truncated.
                let capture_dropped = match &result {
                    Ok(output) => output.dropped_bytes > output.live_dropped_bytes,
                    Err(_) => false,
                };
                let output_truncated = retained_truncated
                    || authoritative.as_ref().is_some_and(|text| {
                        capture_dropped || text.len() > crate::user_shell::OUTPUT_TAIL_CAP
                    });
                if authoritative.is_some() {
                    // The live channel dropped bytes. Replace the client's
                    // accumulated chunks with the runtime's real view before
                    // the terminal event, so the finished record is not a
                    // hole-punched stream.
                    let _ = events.send(RuntimeEvent::UserShellOutputReplaced {
                        execution_id: id.clone(),
                        output_tail: output_tail.clone(),
                        output_truncated,
                    });
                }
                // The complete capture is a separate fact. It is advertised
                // only when every stream's sidecar says the copy finished;
                // never as a path line mixed into the output text.
                let full_output = crate::user_shell::complete_output_directory(&tee_directory);
                let finish_tail = authoritative.as_ref().map(|_| output_tail.as_str());
                let duration_ms = store
                    .finish(
                        &session_id,
                        &id,
                        exit_code,
                        status,
                        finish_tail,
                        full_output.clone(),
                    )
                    .unwrap_or(0);
                // Release the session BEFORE the terminal event is published.
                // A client enables its composer on `UserShellExited`, so the
                // next `SubmitMessage` can arrive within microseconds; holding
                // the slot past the event leaves a window where the command is
                // visibly finished and the session still answers "already has
                // an active turn". Nothing below needs the slot: the process
                // has exited, its output is drained, and `store.finish` has
                // already made `CancelUserShell` a no-op. This matches the
                // failure paths above, which release before they notify.
                // The terminal event is persisted with the ownership token,
                // but it is published only after the durable owner is released.
                // A client enables its composer on `UserShellExited` and may
                // submit immediately; publishing first leaves a window where
                // the command is visibly finished and the session still
                // answers "already has an active turn". The append still uses
                // the token so a stale runtime cannot extend the log.
                active.finish(&admission);
                let mut terminal_event = None;
                {
                    let mut persist_only = |event: leveler_engine::EngineEvent| {
                        terminal_event = Some(event);
                    };
                    let _ = log
                        .append(
                            None,
                            leveler_engine::EngineEvent::UserShellFinished {
                                execution_id: id.clone(),
                                exit_code,
                                duration_ms,
                                status: status.to_string(),
                                output_tail,
                                output_truncated,
                                full_output,
                            },
                            &mut persist_only,
                        )
                        .await;
                }
                // The shell has exited and its terminal fact is written: the
                // session is nobody's until the next execution acquires it. A
                // crash before this line leaves the task to a dead boot, which
                // the next acquire takes over.
                let released = async {
                    app.task_engine(&db)?
                        .release_ownership(&token)
                        .await
                        .map_err(crate::session::app_error_from_engine)
                }
                .await;
                if let Err(error) = released {
                    tracing::warn!(
                        %error,
                        session = session_id.as_str(),
                        "user shell could not release the session"
                    );
                }
                if let Some(event) = terminal_event {
                    bridge.forward(event);
                }
            });
        });
        Ok(())
    }

    /// Run one explicit user shell command with a real PTY (`!command` from a
    /// client that can hand over its terminal).
    ///
    /// This is the same user-originated direct execution as
    /// [`Self::handle_run_user_shell`], with three deliberate differences:
    /// the child owns a terminal, the person's input bytes are written to it
    /// exactly once, and neither the input nor the terminal output is
    /// persisted. The start and terminal facts remain durable audit rows.
    async fn handle_run_interactive_shell(
        &self,
        session_id: SessionId,
        command: String,
        cols: u16,
        rows: u16,
        origin: Option<CommandId>,
    ) -> Result<(), ClientError> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return self.reject_user_shell(
                &session_id,
                &origin,
                "在 ! 后输入要执行的命令".to_string(),
            );
        }
        if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
            return self.reject_user_shell(
                &session_id,
                &origin,
                "终端尺寸必须在 1..1000 之间".to_string(),
            );
        }
        if let Some(reason) = leveler_tools::tools::refuse_shell_script(trimmed) {
            return self.reject_user_shell(&session_id, &origin, format!("命令被拒绝: {reason}"));
        }
        self.runtime_config(&session_id).await?;
        let admission = match self.active.admit(&session_id) {
            Ok(admission) => admission,
            Err(crate::active_turns::TurnAdmissionError::Busy(_)) => {
                return self.reject_user_shell(
                    &session_id,
                    &origin,
                    "Agent 正在运行 · 等待完成或先取消当前任务".to_string(),
                );
            }
            Err(error) => {
                return self.reject_user_shell(&session_id, &origin, error.to_string());
            }
        };
        let cancel = admission.cancellation();
        let (runner, mut request, cwd) = match self.app.user_shell_execution(trimmed) {
            Ok(parts) => parts,
            Err(error) => {
                self.active.finish(&admission);
                return self.reject_user_shell(
                    &session_id,
                    &origin,
                    format!("无法构造执行环境: {error}"),
                );
            }
        };
        request.pty = Some(leveler_execution::command::PtySize { cols, rows });
        let id = leveler_core::UserShellId::new(format!("ush-{}", leveler_core::new_uuid_string()));
        let cwd_display = cwd.display().to_string();
        // Input is memory-only: the sender dies with the active execution, so
        // a client that keeps typing after exit gets "already ended" instead
        // of silently queued bytes. Nothing here is replayed or persisted.
        let (input_tx, input_rx) = tokio::sync::mpsc::channel(64);
        self.user_shells.begin(
            &session_id,
            id.clone(),
            trimmed.to_string(),
            cwd_display.clone(),
            origin.clone(),
            cancel.clone(),
            CancellationToken::new(),
            true,
            Some(input_tx),
        );

        let app = self.app.clone();
        let events = self.events_for(&session_id);
        let store = self.user_shells.clone();
        let active = self.active.clone();
        let command_text = trimmed.to_string();
        tokio::spawn(async move {
            let db = match app.open_database().await {
                Ok(db) => db,
                Err(error) => {
                    store.finish(&session_id, &id, None, "failed", Some(""), None);
                    active.finish(&admission);
                    let _ = events.send(RuntimeEvent::Notification {
                        level: NotificationLevel::Error,
                        message: format!("无法打开会话数据库: {error}"),
                    });
                    return;
                }
            };
            let fenced = async {
                let engine = app.task_engine(&db)?;
                engine
                    .acquire_ownership(&session_id)
                    .await
                    .map_err(crate::session::app_error_from_engine)
            }
            .await;
            let token = match fenced {
                Ok(token) => token,
                Err(error) => {
                    store.finish(&session_id, &id, None, "failed", Some(""), None);
                    active.finish(&admission);
                    let _ = events.send(RuntimeEvent::Notification {
                        level: NotificationLevel::Error,
                        message: format!("无法获得会话执行所有权: {error}"),
                    });
                    return;
                }
            };
            let log = leveler_engine::EventLog::new_owned(&db, session_id.clone(), token.clone());
            let mut bridge = crate::event_bridge::EventBridge::new(events.clone());
            let mut forward = |event: leveler_engine::EngineEvent| bridge.forward(event);
            let _ = log
                .append(
                    None,
                    crate::user_shell::started_event(
                        &id,
                        &command_text,
                        &cwd_display,
                        origin.as_ref(),
                    ),
                    &mut forward,
                )
                .await;

            let (chunks_tx, mut chunks_rx) = tokio::sync::mpsc::channel(64);
            let mut run = tokio::spawn(async move {
                runner
                    .run_pty_streaming(request, cancel, chunks_tx, input_rx)
                    .await
            });
            let terminal = |bytes: &[u8]| {
                use base64::Engine as _;
                let _ = events.send(RuntimeEvent::UserShellTerminalOutput {
                    execution_id: id.clone(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                });
            };
            let result = loop {
                tokio::select! {
                    joined = &mut run => break match joined {
                        Ok(result) => result,
                        Err(join_error) => Err(leveler_execution::ProcessError::Io {
                            program: "user-shell".into(),
                            source: std::io::Error::other(join_error.to_string()),
                        }),
                    },
                    chunk = chunks_rx.recv() => match chunk {
                        Some(bytes) => terminal(&bytes),
                        None => break match run.await {
                            Ok(result) => result,
                            Err(join_error) => Err(leveler_execution::ProcessError::Io {
                                program: "user-shell".into(),
                                source: std::io::Error::other(join_error.to_string()),
                            }),
                        },
                    },
                }
            };
            // Drain bytes the child wrote before the channel closed.
            while let Some(bytes) = chunks_rx.recv().await {
                terminal(&bytes);
            }
            if let Err(error) = &result
                && !matches!(
                    error,
                    leveler_execution::ProcessError::Cancelled
                        | leveler_execution::ProcessError::CancelUnconfirmed
                )
            {
                // The attached terminal is where the person is looking; a
                // spawn or sandbox refusal must be legible there.
                terminal(format!("{error}\r\n").as_bytes());
            }
            let status = crate::user_shell::terminal_status(&result);
            let exit_code = match &result {
                Ok(output) => output.exit_code,
                Err(_) => None,
            };
            // Interactive terminal bytes are not retained. The durable
            // terminal row records the execution and its status, never the
            // screen: input may have been a password and echo-off is not a
            // persistence policy.
            let duration_ms = store
                .finish(&session_id, &id, exit_code, status, Some(""), None)
                .unwrap_or(0);
            active.finish(&admission);
            let mut terminal_event = None;
            {
                let mut persist_only = |event: leveler_engine::EngineEvent| {
                    terminal_event = Some(event);
                };
                let _ = log
                    .append(
                        None,
                        leveler_engine::EngineEvent::UserShellFinished {
                            execution_id: id.clone(),
                            exit_code,
                            duration_ms,
                            status: status.to_string(),
                            output_tail: String::new(),
                            output_truncated: false,
                            full_output: None,
                        },
                        &mut persist_only,
                    )
                    .await;
            }
            let released = async {
                app.task_engine(&db)?
                    .release_ownership(&token)
                    .await
                    .map_err(crate::session::app_error_from_engine)
            }
            .await;
            if let Err(error) = released {
                tracing::warn!(
                    %error,
                    session = session_id.as_str(),
                    "interactive user shell could not release the session"
                );
            }
            if let Some(event) = terminal_event {
                bridge.forward(event);
            }
        });
        Ok(())
    }

    /// Write one interactive input step to a live user shell PTY.
    ///
    /// This command is an input event, not a durable request: it is validated,
    /// handed to the running execution exactly once, and never journaled.
    async fn handle_user_shell_input(
        &self,
        session_id: SessionId,
        execution_id: leveler_core::UserShellId,
        input: leveler_client_protocol::UserShellPtyInput,
    ) -> Result<(), ClientError> {
        use base64::Engine as _;
        use leveler_client_protocol::UserShellPtyInput;
        let input = match input {
            UserShellPtyInput::Write { data_base64 } => {
                // Reject an oversized payload before allocating its decoded
                // form; 64 KiB of input is at most ~88 KiB in base64.
                if data_base64.len() > 90 * 1024 {
                    return Err(ClientError::Runtime(
                        "终端输入必须为 1..65536 字节".to_string(),
                    ));
                }
                let data = base64::engine::general_purpose::STANDARD
                    .decode(data_base64.as_bytes())
                    .map_err(|_| ClientError::Runtime("终端输入编码无效".to_string()))?;
                if data.is_empty() || data.len() > 64 * 1024 {
                    return Err(ClientError::Runtime(
                        "终端输入必须为 1..65536 字节".to_string(),
                    ));
                }
                leveler_execution::PtyInput::Write(data)
            }
            UserShellPtyInput::Resize { cols, rows } => {
                if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
                    return Err(ClientError::Runtime(
                        "终端尺寸必须在 1..1000 之间".to_string(),
                    ));
                }
                leveler_execution::PtyInput::Resize(leveler_execution::command::PtySize {
                    cols,
                    rows,
                })
            }
        };
        self.user_shells
            .send_input(&session_id, &execution_id, input)
            .await
            .map_err(ClientError::Runtime)
    }

    /// Answer a clarification from a client.
    ///
    /// A live waiter is the fast path: the parked turn continues by itself and
    /// records its own terminal through the recorder. With no live waiter —
    /// the runtime restarted, or the turn that asked was already reaped — the
    /// durable request is the authority: one client answer settles it exactly
    /// once and the goal continues in a fresh window without the user typing
    /// anything.
    async fn handle_answer_clarification(
        &self,
        request_id: ClarificationId,
        answer: String,
        attachments: Vec<AttachmentRef>,
        session_id: Option<SessionId>,
    ) -> Result<(), ClientError> {
        // The answer reaches the model as the clarifier's result. The
        // clarification surface has no credential review, so a detected value
        // is projected here; the redacted answer is also what a retry is
        // compared against, keeping the decision deterministic.
        // The live waiter's binding is the authority on which session the
        // question belongs to; a client-supplied session is only a fallback
        // for the durable path (no waiter survived a restart). A different
        // session cannot be used to answer someone else's live question or to
        // bypass that turn's model capability.
        let live_session = self
            .pending_clarify
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&request_id)
            .map(|pending| pending.binding.session_id.clone());
        if let (Some(provided), Some(owner)) = (&session_id, &live_session)
            && provided != owner
        {
            // The live waiter's session is authority; a caller that names a
            // different session cannot answer it, and the waiter stays live.
            return Err(ClientError::Runtime(
                "clarification does not belong to this session".to_string(),
            ));
        }
        let answer_session = live_session.or_else(|| session_id.clone());
        // Pictures are only meaningful to a model that can read them. Check
        // before the answer settles: a refusal must leave the question live.
        Self::refuse_unsupported_attachments(&attachments)?;
        if !attachments.is_empty() {
            let Some(session) = answer_session.as_ref() else {
                return Err(ClientError::Runtime(
                    "an answer with pictures must name the session that owns the question".into(),
                ));
            };
            let config = self.runtime_config(session).await?;
            let model = require_model(&config, session)?;
            self.refuse_unreadable_images(&model, &attachments).await?;
            self.authorize_image_attachments(session, &attachments)
                .await?;
        }
        let mut capture_refs = Vec::new();
        let answer = match answer_session.as_ref() {
            Some(session) => {
                let detected = leveler_core::detect_secrets(&answer);
                if detected.is_empty() {
                    // Ordinary answer. The projection still redacts a pasted
                    // credential shape the detector did not classify (for
                    // example a provider key inside an unusual sentence).
                    let (text, found) = leveler_core::sanitize_model_visible(&answer);
                    if !found.is_empty() {
                        leveler_core::register_session_secrets(session.as_str(), &found);
                    }
                    leveler_core::scrub_registered_secrets(session.as_str(), &text)
                } else {
                    // A clarification has no credential review surface. Take
                    // custody before the answer settles: the model receives a
                    // reference, and no plaintext reaches the durable
                    // terminal, the tool result, tool arguments or a provider
                    // request. A capture that cannot complete refuses the
                    // answer and leaves the question live.
                    let admission = crate::secret_input::admit_clarification_answer(
                        self.app.secret_vault().as_ref(),
                        session,
                        &answer,
                    )
                    .map_err(|error| {
                        ClientError::Runtime(format!(
                            "回答中的凭据无法安全接管，问题仍未结算：{error}"
                        ))
                    })?;
                    leveler_core::register_session_secrets(session.as_str(), &admission.registered);
                    capture_refs = admission.references;
                    leveler_core::scrub_registered_secrets(session.as_str(), &admission.text)
                }
            }
            None => {
                // No session means no vault scope; a credential cannot be
                // captured, so the honest outcome is a refusal that keeps the
                // question live rather than a plaintext durable answer.
                if !leveler_core::detect_secrets(&answer).is_empty() {
                    return Err(ClientError::Runtime(
                        "回答疑似包含凭据，但无法确定所属会话，无法安全接管；问题仍未结算".into(),
                    ));
                }
                answer
            }
        };
        // Captures this attempt created are live only if this attempt is the
        // answer that settles the question. Any other outcome (a retry of an
        // already-settled decision, a stale answer, a failed settlement) must
        // not leave an orphan in the vault.
        let vault = self.app.secret_vault();
        let revoke_retry_captures =
            |references: &[leveler_execution::secret_vault::SecretRef]| {
                if let Some(session) = answer_session.as_ref() {
                    for reference in references {
                        vault.revoke(session.as_str(), reference);
                    }
                }
            };
        let (images, image_refs) = self.load_clarification_images(&attachments)?;
        let reply = leveler_execution::ClarificationReply {
            text: answer.clone(),
            images,
        };
        if resolve_clarification(&self.pending_clarify, &request_id, reply).is_ok() {
            return Ok(());
        }
        let Some(session_id) = session_id else {
            revoke_retry_captures(&capture_refs);
            return Err(ClientError::Runtime(
                "pending clarification not found or already resolved".to_string(),
            ));
        };
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let log = leveler_engine::EventLog::new(stores.events.as_ref(), session_id.clone());
        let missing = || {
            ClientError::Runtime("pending clarification not found or already resolved".to_string())
        };
        // Serialize with turn admission: the question's terminal and the
        // continuation's admission are one ordered decision.
        let _gate = self.durable_clarify.lock().await;
        // A live turn owns the session; its waiter was consumed (another
        // client answered first) or is about to be. A durable terminal here
        // would race the recorder's own. A retry of the answer that landed is
        // a success even while its continuation runs — but a decision this
        // request never recorded is not this client's answer.
        if self.active.is_running(&session_id) {
            let terminal = match log.clarification_settlement(&request_id).await {
                Ok(Some(terminal)) => terminal,
                Ok(None) => {
                    revoke_retry_captures(&capture_refs);
                    return Err(missing());
                }
                Err(error) => {
                    revoke_retry_captures(&capture_refs);
                    return Err(ClientError::Runtime(error.to_string()));
                }
            };
            let matched = clarification_answer_matches(
                &terminal,
                &answer,
                &image_refs,
                self.app.secret_vault().as_ref(),
                answer_session.as_ref(),
            );
            revoke_retry_captures(&capture_refs);
            return if matched {
                Ok(())
            } else {
                Err(stale_clarification_answer(&terminal))
            };
        }
        match log
            .settle_clarification(&request_id, &answer, &image_refs)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
        {
            leveler_engine::ClarificationSettlement::Settled(_) => {
                self.continue_after_durable_answer(&session_id).await
            }
            // Another answer already settled it. A retry of that same decision
            // may be the moment the goal gets the window a crash left owed;
            // any other answer changed nothing and must not read as success,
            // and no answer may start a second continuation.
            leveler_engine::ClarificationSettlement::AlreadySettled(terminal) => {
                let matched = clarification_answer_matches(
                    &terminal,
                    &answer,
                    &image_refs,
                    self.app.secret_vault().as_ref(),
                    answer_session.as_ref(),
                );
                revoke_retry_captures(&capture_refs);
                if !matched {
                    return Err(stale_clarification_answer(&terminal));
                }
                if clarification_continuation_is_owed(&db, &stores, &session_id).await? {
                    self.continue_after_durable_answer(&session_id).await
                } else {
                    Ok(())
                }
            }
            leveler_engine::ClarificationSettlement::Unknown => {
                revoke_retry_captures(&capture_refs);
                Err(missing())
            }
        }
    }

    /// Admit and start the goal window that the answered question was holding.
    ///
    /// Called with the durable settlement already written and the answer gate
    /// held. The command returns before the turn is accepted; the acceptance
    /// error is surfaced as a notification because the answer itself is
    /// durable and must not be reported as failed.
    async fn continue_after_durable_answer(
        &self,
        session_id: &SessionId,
    ) -> Result<(), ClientError> {
        let config = self.runtime_config(session_id).await?;
        let model = require_model(&config, session_id)?;
        let admission = self
            .active
            .admit(session_id)
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let accepted = self.spawn_goal_continuation(session_id.clone(), admission, config, model);
        let events = self.events_for(session_id);
        tokio::spawn(async move {
            if let Err(error) = await_turn_acceptance(accepted).await {
                let _ = events.send(RuntimeEvent::Notification {
                    level: NotificationLevel::Error,
                    message: format!("回答后无法继续目标：{error}"),
                });
            }
        });
        Ok(())
    }

    /// Refuse to start a new turn while an answerable question is pending.
    ///
    /// The question is the decision the task is waiting on; a new turn would
    /// overlap the work the answer belongs to. Rows from before the request
    /// carried its turn/tool identity are history, not a card: they must not
    /// block a session forever.
    async fn refuse_if_clarification_pending(
        &self,
        session_id: &SessionId,
    ) -> Result<(), ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let log = leveler_engine::EventLog::new(stores.events.as_ref(), session_id.clone());
        let pending = log
            .pending_clarifications()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let Some(request) = pending.into_iter().find(|request| request.is_actionable()) else {
            return Ok(());
        };
        Err(ClientError::Runtime(format!(
            "该会话仍在等待用户回答一个问题：{}；请先回答或跳过，或取消任务。",
            request.question
        )))
    }

    /// The shared turn-launch preamble: admit the session (one active main
    /// turn), optionally name a placeholder session after its first message,
    /// capture the pre-turn checkpoint, and emit the optimistic user-message
    /// notification. Every path that starts a main turn goes through here so
    /// the sequence cannot drift between commands. This client notification is
    /// not a persistence witness; daemon ACKs wait on the turn record instead.
    /// Take custody of every value a client captured and replace its
    /// placeholder with the opaque reference. Refuses a message that still
    /// carries an unacknowledged high-confidence credential.
    ///
    /// The returned captures belong to the caller: commit them by admitting
    /// the turn, or revoke them when the submission is definitively refused.
    fn prepare_secrets(
        &self,
        session_id: &SessionId,
        content: &str,
        captures: &[leveler_client_protocol::secret::SecretCapture],
        plaintext_ack: bool,
    ) -> Result<crate::secret_input::PreparedSecretInput, ClientError> {
        crate::secret_input::prepare_secret_input(
            self.app.secret_vault().as_ref(),
            session_id,
            content,
            captures,
            plaintext_ack,
        )
    }

    /// Drop captures a refused submission created. Only called where the
    /// runtime proved that no turn or journal row adopted them: an unknown
    /// outcome must leave them to the vault's TTL, because revoking on an
    /// unproven outcome could destroy a credential a running turn is using.
    fn revoke_secret_refs(
        &self,
        session_id: &SessionId,
        refs: &[leveler_execution::secret_vault::SecretRef],
    ) {
        let vault = self.app.secret_vault();
        for reference in refs {
            vault.revoke(session_id.as_str(), reference);
        }
    }

    /// Whether the ordinary projection would change `text`: a credential
    /// shape the sanitizer redacts, or a value this session already had
    /// registered. Shape findings are registered here, so the same value is
    /// scrubbed from later durable writes even though this one input was
    /// explicitly disclosed.
    fn plaintext_projection_differs(&self, session_id: &SessionId, text: &str) -> bool {
        let (sanitized, found) = leveler_core::sanitize_model_visible(text);
        if !found.is_empty() {
            leveler_core::register_session_secrets(session_id.as_str(), &found);
        }
        sanitized != text
            || leveler_core::scrub_registered_secrets(session_id.as_str(), text) != text
    }

    /// The opening message of the turn being started. Only the explicitly
    /// acknowledged input gets a permit; the store is one-shot and cleared
    /// when the next turn is admitted.
    fn grant_seed_plaintext(&self, session_id: &SessionId, text: &str) {
        if self.plaintext_projection_differs(session_id, text) {
            self.app
                .plaintext_disclosures()
                .grant_seed(session_id.as_str(), text);
        }
    }

    /// A `/goal` declaration delivered to a running turn.
    fn grant_goal_plaintext(&self, session_id: &SessionId, text: &str) {
        if self.plaintext_projection_differs(session_id, text) {
            self.app
                .plaintext_disclosures()
                .grant_goal(session_id.as_str(), text);
        }
    }

    /// A journaled steer, bound to the revision it was admitted at.
    fn grant_input_plaintext(
        &self,
        session_id: &SessionId,
        input_id: &str,
        revision: i64,
        text: &str,
    ) {
        if self.plaintext_projection_differs(session_id, text) {
            self.app.plaintext_disclosures().grant_input(
                session_id.as_str(),
                input_id,
                revision,
                text,
            );
        }
    }

    /// Revoke one capture by reference. The vault is the authority; a forged
    /// or foreign reference is simply "not found".
    async fn handle_revoke_secret(
        &self,
        session_id: SessionId,
        secret_ref: String,
    ) -> Result<(), ClientError> {
        let revoked =
            leveler_execution::secret_vault::SecretRef::parse(&secret_ref).is_ok_and(|reference| {
                self.app
                    .secret_vault()
                    .revoke(session_id.as_str(), &reference)
            });
        let _ = self
            .events_for(&session_id)
            .send(RuntimeEvent::Notification {
                level: if revoked {
                    leveler_client_protocol::NotificationLevel::Info
                } else {
                    leveler_client_protocol::NotificationLevel::Warning
                },
                message: if revoked {
                    "已撤销该凭据；后续使用会被拒绝".to_string()
                } else {
                    "没有可撤销的凭据（可能已过期或不属于本会话）".to_string()
                },
            });
        Ok(())
    }

    /// Hand one captured value to the runtime vault without submitting a
    /// message. The answer is an event, never a return value: a transport ACK
    /// only says the command arrived.
    async fn handle_capture_secret(
        &self,
        session_id: SessionId,
        request_id: CommandId,
        value: leveler_client_protocol::secret::SecretValue,
        key_hint: Option<String>,
    ) -> Result<(), ClientError> {
        let vault = self.app.secret_vault();
        let event = match vault.capture(
            session_id.as_str(),
            value.expose().to_string(),
            key_hint.clone(),
        ) {
            Ok(reference) => RuntimeEvent::SecretCaptured {
                session_id: session_id.clone(),
                request_id,
                secret_ref: reference.as_str().to_string(),
                masked: leveler_core::masked_secret(value.expose()),
                key_hint,
            },
            Err(error) => RuntimeEvent::SecretCaptureFailed {
                session_id: session_id.clone(),
                request_id,
                error: error.to_string(),
            },
        };
        let _ = self.events_for(&session_id).send(event);
        Ok(())
    }

    async fn stage_turn(
        &self,
        session_id: &SessionId,
        text: &str,
        retitle: bool,
        image_refs: Vec<leveler_model::StoredImageRef>,
        origin: &TranscriptOrigin,
        seed_input_id: Option<String>,
    ) -> Result<crate::active_turns::TurnLease, ClientError> {
        // Admission and durable clarification settlement are one ordered
        // decision: a new turn must not start while a question is answerable,
        // and an answer's continuation must not race a turn that is starting.
        let admission = {
            let _gate = self.durable_clarify.lock().await;
            if !self.active.is_running(session_id) {
                self.refuse_if_clarification_pending(session_id).await?;
            }
            self.active
                .admit(session_id)
                .map_err(|error| ClientError::Runtime(error.to_string()))?
        };
        if !text.trim().is_empty() || !image_refs.is_empty() {
            let workspace_ready = match self.app.prepare_managed_workspace(session_id).await {
                Ok(changed) => changed,
                Err(error) => {
                    self.active.finish(&admission);
                    return Err(ClientError::Runtime(error.to_string()));
                }
            };
            if workspace_ready && let Ok(session) = self.snapshot(session_id).await {
                let _ = self
                    .events_for(session_id)
                    .send(RuntimeEvent::SessionUpdated { session });
            }
        }
        // One session has one live turn. A seed or goal permit that the
        // previous turn never consumed must not reach this one; pending input
        // permits stay because they belong to journal rows this turn may
        // deliver.
        self.app
            .plaintext_disclosures()
            .clear_turn_slots(session_id.as_str());
        self.auxiliary_assists.cancel(session_id);
        if retitle && *origin == TranscriptOrigin::UserInput {
            self.retitle_placeholder_session(session_id, text).await;
        }
        self.checkpoint_before_turn(session_id, text).await;
        // The lease knows which accepted input this turn consumes before the
        // executor exists. A retry of the same submission can then tell
        // "already promoted" from "still waiting as a steer".
        self.active
            .set_seed_input(session_id, seed_input_id.clone());
        let kind = if matches!(origin, TranscriptOrigin::DomainNotice { .. }) {
            Some(UiMessageKind::RuntimeNotice)
        } else {
            seed_input_id.as_ref().map(|_| UiMessageKind::PendingInput)
        };
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::UserMessageAdded {
                message: UiMessage {
                    id: seed_input_id
                        .map(MessageId::new)
                        .unwrap_or_else(|| MessageId::new(leveler_core::new_uuid_string())),
                    role: UiRole::User,
                    text: text.to_string(),
                    ordinal: None,
                    kind,
                    images: image_refs.len(),
                    image_refs,
                },
            });
        Ok(admission)
    }

    /// Persist one accepted append. The ACK for its command is written only
    /// after this returns, so a crash after acknowledgement always leaves a
    /// row Resume can find.
    async fn admit_input(
        &self,
        session_id: &SessionId,
        id: &str,
        content: &str,
        attachments: &[AttachmentRef],
        window: Option<&TurnId>,
    ) -> Result<(leveler_storage::SessionInputRecord, bool), ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let refs = attachment_refs_json(attachments)?;
        SessionInputRepository::new(&db)
            .admit_with_attachments(id, session_id, window, content, &refs, leveler_core::now())
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))
    }

    fn emit_input_admitted(
        &self,
        session_id: &SessionId,
        id: &str,
        text: &str,
        attachments: &[AttachmentRef],
    ) {
        let image_refs = attachment_image_refs(attachments);
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::InputAdmitted {
                message: UiMessage {
                    id: MessageId::new(id),
                    role: UiRole::User,
                    text: text.to_string(),
                    ordinal: None,
                    kind: Some(UiMessageKind::PendingInput),
                    images: image_refs.len(),
                    image_refs,
                },
            });
    }

    fn emit_input_settled(
        &self,
        session_id: &SessionId,
        id: &str,
        state: UiInputState,
        reason: &str,
        ordinal: Option<u64>,
    ) {
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::InputSettled {
                message_id: MessageId::new(id),
                state,
                reason: reason.to_string(),
                ordinal,
            });
    }
    /// Settle one pending input as cancelled. `None` means it was already
    /// delivered or cancelled: a late cancel must not rewrite history.
    async fn cancel_input(
        &self,
        session_id: &SessionId,
        id: &str,
        reason: &str,
    ) -> Result<Option<leveler_storage::SessionInputRecord>, ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let settled = SessionInputRepository::new(&db)
            .cancel(session_id, id, reason, leveler_core::now())
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        if settled.is_some() {
            self.app
                .plaintext_disclosures()
                .remove_input(session_id.as_str(), id);
        }
        Ok(settled)
    }

    /// Close live admission and settle the cancelled lineage's pending rows.
    /// The same commit boundary decides a race with input delivery.
    async fn cancel_pending_inputs(&self, session_id: &SessionId, reason: &str) {
        let Some(active) = self.active.steering(session_id) else {
            return;
        };
        let mut closed = active.admission_closed.lock().await;
        *closed = true;
        if active.window.lock().unwrap().is_none() {
            return;
        }
        let settled: anyhow::Result<_> = async {
            let steering = self.steering_for(session_id, active.clone());
            let mut pending = steering.pending_rows().await?;
            if let Some(seed) = steering.seed.as_ref() {
                let db = self.app.open_database().await?;
                if let Some(row) = SessionInputRepository::new(&db)
                    .load(session_id, seed)
                    .await?
                {
                    pending.push(row);
                }
            }
            let ids: Vec<_> = pending.iter().map(|row| row.id.as_str()).collect();
            let db = self.app.open_database().await?;
            Ok(SessionInputRepository::new(&db)
                .cancel_scoped(session_id, &ids, reason, leveler_core::now())
                .await?)
        }
        .await;
        active.changed.notify_waiters();
        match settled {
            Ok(rows) => {
                for row in rows {
                    self.app
                        .plaintext_disclosures()
                        .remove_input(session_id.as_str(), &row.id);
                    self.emit_input_settled(
                        session_id,
                        &row.id,
                        UiInputState::Cancelled,
                        &row.reason,
                        None,
                    );
                }
            }
            Err(error) => tracing::warn!(
                session = session_id.as_str(),
                error = %error,
                "could not settle pending input after a cancel"
            ),
        }
    }

    /// Explicit "cancel everything still awaiting delivery" in this session.
    /// Unlike settling one cancelled lineage, this also reaches rows a
    /// stopped turn carried forward and rows left by a dead process.
    async fn cancel_awaiting_inputs(
        &self,
        session_id: &SessionId,
        reason: &str,
    ) -> anyhow::Result<()> {
        let db = self.app.open_database().await?;
        let rows = SessionInputRepository::new(&db)
            .cancel_awaiting(session_id, reason, leveler_core::now())
            .await?;
        self.publish_cancelled_inputs(session_id, rows);
        Ok(())
    }

    fn publish_cancelled_inputs(
        &self,
        session_id: &SessionId,
        rows: Vec<leveler_storage::SessionInputRecord>,
    ) {
        for row in rows {
            self.app
                .plaintext_disclosures()
                .remove_input(session_id.as_str(), &row.id);
            self.emit_input_settled(
                session_id,
                &row.id,
                UiInputState::Cancelled,
                &row.reason,
                None,
            );
        }
    }

    /// Stop a turn without discarding text the user already sent.
    ///
    /// The accepted-but-undelivered inputs of this turn are reserved durably
    /// (`promoted`) under the same admission lock the round-top collector
    /// takes, so the race with delivery settles on one side or the other:
    /// already-collected input is settled by its consume transaction, and
    /// everything still pending belongs to the next turn. `origin_turn_id`
    /// stays untouched; only the delivery binding is cleared.
    ///
    /// With `start_next`, a driver starts the next turn from the oldest
    /// carried-forward input once this turn has released its admission slot.
    /// A client exit passes `false`: it stops work but must not open a task.
    async fn promote_pending_inputs(
        &self,
        session_id: &SessionId,
        start_next: bool,
    ) -> Result<(), ClientError> {
        let Some(active) = self.active.steering(session_id) else {
            return Ok(());
        };
        let mut closed = active.admission_closed.lock().await;
        *closed = true;
        leveler_core::test_crash::point("before_promotion_transaction");
        let promoted = async {
            let steering = self.steering_for(session_id, active.clone());
            let mut candidates = match steering.pending_rows().await {
                Ok(rows) => rows,
                Err(error) => {
                    // The turn was admitted but has no durable window yet.
                    // Only the seed, if any, can have been accepted.
                    tracing::debug!(
                        session = session_id.as_str(),
                        error = %error,
                        "promotion found no durable steering window"
                    );
                    Vec::new()
                }
            };
            if let Some(seed) = steering.seed.as_ref() {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                if let Some(row) = SessionInputRepository::new(&db)
                    .load(session_id, seed)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?
                    && row.state == SessionInputState::Pending
                {
                    candidates.push(row);
                }
            }
            let ids: Vec<_> = candidates.iter().map(|row| row.id.as_str()).collect();
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            SessionInputRepository::new(&db)
                .promote_scoped(session_id, &ids)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))
                .inspect(|_| leveler_core::test_crash::point("after_promotion_committed"))
        }
        .await?;
        drop(closed);
        for row in promoted {
            self.emit_pending_steer(session_id, row);
        }
        active
            .input_signal
            .store(true, std::sync::atomic::Ordering::Release);
        active.changed.notify_waiters();
        if start_next {
            self.spawn_promotion_driver(session_id.clone(), active);
        }
        Ok(())
    }

    /// Start the next turn from carried-forward input once the stopped turn
    /// has released its admission slot.
    fn spawn_promotion_driver(
        &self,
        session_id: SessionId,
        steering: Arc<crate::active_turns::ActiveSteering>,
    ) {
        if !self
            .promotion_drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.clone())
        {
            return;
        }
        let client = self.clone();
        tokio::spawn(async move {
            let client = client;
            loop {
                if !client.active.is_running(&session_id) {
                    break;
                }
                let finished = steering.finished.notified();
                if !client.active.is_running(&session_id) {
                    break;
                }
                finished.await;
            }
            let outcome = client.start_promoted_turn(&session_id).await;
            client
                .promotion_drivers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&session_id);
            if let Err(error) = outcome {
                // Another client may have started the next turn first; its
                // round collector delivers the carried-forward input, so the
                // promotion is not lost and this is not a failure.
                if client.active.is_running(&session_id) {
                    return;
                }
                let _ = client
                    .events_for(&session_id)
                    .send(RuntimeEvent::Notification {
                        level: NotificationLevel::Warning,
                        message: format!(
                            "未能自动继续已提交的消息：{error}。消息仍保留在待发送中。"
                        ),
                    });
            }
        });
    }

    /// Start a turn whose opening message is the oldest carried-forward input.
    ///
    /// The seed path consumes the journal row atomically with the transcript
    /// insert; a failed start leaves the row promoted, so a later turn or a
    /// retry delivers it instead of losing it.
    async fn start_promoted_turn(&self, session_id: &SessionId) -> Result<(), ClientError> {
        if self.active.is_running(session_id) {
            return Ok(());
        }
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let promoted = SessionInputRepository::new(&db)
            .promoted(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let Some(seed) = promoted.into_iter().next() else {
            return Ok(());
        };
        leveler_core::test_crash::point("before_promoted_turn_start");
        // The opening message is the row the user accepted, pictures
        // included. Dropping them here would answer with a message the person
        // never sent.
        let attachments = attachment_refs_from_json(&seed.attachments)?;
        match self
            .handle_submit_message(
                session_id.clone(),
                seed.content,
                attachments,
                None,
                Some(seed.id),
                Vec::new(),
                false,
            )
            .await
        {
            // Another client started the next turn between our idle check and
            // admission. That turn's round collector delivers the carried
            // input; this is not a failure and must not start a sibling.
            Err(error) if self.active.is_running(session_id) => {
                let _ = error;
                Ok(())
            }
            result => result,
        }
    }

    /// Apply an explicit Goal declaration that arrived after the last round.
    async fn deliver_pending_goal_declaration(&self, session_id: &SessionId) {
        // Read the slot without creating one: a session that never declared a
        // goal must not gain an empty entry just because a turn ended.
        let declaration = {
            let slots = self
                .goal_steering
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slots.get(session_id).and_then(|slot| {
                let mut goal = slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if goal.pending.is_empty() {
                    return None;
                }
                goal.requested = true;
                Some(goal.pending.remove(0))
            })
        };
        if let Some(task) = declaration {
            let result = Box::pin(self.send(ClientCommand::RunGoal {
                session_id: session_id.clone(),
                content: task.clone(),
                attachments: Vec::new(),
                require_new_turn: false,
            }))
            .await;
            if result.is_err() {
                let slot = self
                    .goal_steering
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(session_id)
                    .cloned();
                if let Some(slot) = slot {
                    let mut goal = slot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    goal.pending.insert(0, task);
                    goal.requested = true;
                }
            }
        }
    }

    /// New user input is waiting for a session's running turn.
    ///
    /// The text itself is consumed at the top of the next model round, so the
    /// only thing that has to happen NOW is that an observation call gives the
    /// round back. A `wait_task` watching a live service returns what it has
    /// instead of holding the turn for its own bound; the process is untouched.
    /// The queue is written before this runs, so an input that arrives between
    /// the call returning and the next round is still seen.
    fn signal_pending_input(&self, session_id: &SessionId) {
        let tokens: Vec<CancellationToken> = self
            .tool_call_yields
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|calls| calls.values().cloned().collect())
            .unwrap_or_default();
        for token in tokens {
            token.cancel();
        }
    }

    /// Steering for one session. Cloned into the executor, which drains it at
    /// the top of every round.
    /// Remove a session that was created but never handed to a client, so a
    /// failure partway through setup does not leave an orphan row the user
    /// sees in the session list and cannot explain.
    async fn discard_session(&self, session_id: &SessionId) {
        let removed: Result<(), anyhow::Error> = async {
            let db = self.app.open_database().await?;
            SessionRepository::new(&db).delete(session_id).await?;
            Ok(())
        }
        .await;
        if let Err(error) = removed {
            tracing::warn!(
                session_id = %session_id,
                error = %error,
                "could not roll back a half-created session"
            );
        }
    }

    fn steering_for(
        &self,
        session_id: &SessionId,
        active: Arc<crate::active_turns::ActiveSteering>,
    ) -> Arc<SessionSteering> {
        Arc::new(SessionSteering {
            session_id: session_id.clone(),
            app: self.app.clone(),
            media_root: self.media_root.clone(),
            active,
            events: self.events_for(session_id),
            seed: self.active.seed_input_id(session_id),
            goal: self.goal_state_for(session_id),
            children: self.child_cancels.clone(),
            tool_calls: self.tool_call_cancels.clone(),
            #[cfg(target_os = "macos")]
            recordings: self.recordings.clone(),
            tool_yields: self.tool_call_yields.clone(),
        })
    }

    fn emit_pending_steer(&self, session_id: &SessionId, row: leveler_storage::SessionInputRecord) {
        let attachments = parse_attachment_refs(&row.attachments).unwrap_or_else(|error| {
            // The delivery path reads the same row and fails loudly; this
            // projection cannot block the client, but it must not pretend the
            // input had no pictures.
            tracing::error!(
                session = session_id.as_str(),
                input = row.id.as_str(),
                error = %error,
                "accepted input attachments could not be projected"
            );
            Vec::new()
        });
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::SteerUpdated {
                steer: leveler_client_protocol::UiPendingSteer {
                    message_id: MessageId::new(row.id),
                    text: row.content,
                    attachments,
                    revision: row.revision,
                    edit_expires_ms: row.edit_expires_ms,
                    priority: row.priority,
                    promoted: row.state == SessionInputState::Promoted,
                },
            });
    }

    async fn manage_steer(
        &self,
        session_id: SessionId,
        action: leveler_client_protocol::SteerAction,
    ) -> Result<(), ClientError> {
        use leveler_client_protocol::{SteerAction, SteerConflict};
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let journal = SessionInputRepository::new(&db);
        if action == SteerAction::List {
            let mut rows = journal
                .pending(&session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            rows.extend(
                journal
                    .promoted(&session_id)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?,
            );
            rows.sort_by(|left, right| left.created_at.cmp(&right.created_at));
            for row in rows {
                self.emit_pending_steer(&session_id, row);
            }
            return Ok(());
        }
        let unavailable = || ClientError::SteerConflict(SteerConflict::Unavailable);
        if action == SteerAction::ResumePromoted {
            // Starting work is a new turn, never a mutation of one. A turn
            // that is already running delivers the carried-forward queue at
            // its next round, so this action is only valid while idle.
            if self.active.is_running(&session_id) {
                return Err(unavailable());
            }
            let pending = journal
                .pending(&session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            let ids: Vec<_> = pending.iter().map(|row| row.id.as_str()).collect();
            for row in journal
                .promote_scoped(&session_id, &ids)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
            {
                self.emit_pending_steer(&session_id, row);
            }
            return self.start_promoted_turn(&session_id).await;
        }
        if !self.active.is_running(&session_id) {
            // Withdraw is the person deleting their own text; it does not
            // need a live turn, and it is the least destructive way out of a
            // queue whose automatic start failed.
            if let SteerAction::Withdraw {
                message_id,
                revision,
            } = &action
            {
                let now = leveler_core::now();
                let updated = journal
                    .mutate(
                        &session_id,
                        message_id.as_str(),
                        *revision,
                        SessionInputMutation::Withdraw,
                        now,
                    )
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                let Some(updated) = updated else {
                    return Err(unavailable());
                };
                self.app
                    .plaintext_disclosures()
                    .remove_input(session_id.as_str(), &updated.id);
                self.emit_input_settled(
                    &session_id,
                    &updated.id,
                    UiInputState::Cancelled,
                    &updated.reason,
                    None,
                );
                return Ok(());
            }
            return Err(unavailable());
        }
        if let SteerAction::Prioritize { message_id, .. } = &action
            && journal
                .load(&session_id, message_id.as_str())
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
                .is_some_and(|row| row.priority && row.state != SessionInputState::Cancelled)
        {
            return Ok(());
        }
        let active = self.active.steering(&session_id).ok_or_else(unavailable)?;
        let admission = active.admission_closed.lock().await;
        if *admission
            || !self
                .active
                .steering(&session_id)
                .is_some_and(|live| Arc::ptr_eq(&active, &live))
        {
            return Err(unavailable());
        }
        let steering = self.steering_for(&session_id, active.clone());
        let mut rows = steering
            .pending_rows()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let now = leveler_core::now();
        let valid_lease = |id: &str| {
            id.len() == 36
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        };
        if action == SteerAction::PrioritizeAll {
            let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
            for row in journal
                .prioritize(&session_id, &ids)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
            {
                self.emit_pending_steer(&session_id, row);
            }
            rows.iter_mut().for_each(|row| row.priority = true);
        } else {
            let (id, revision, mutation) = match &action {
                SteerAction::BeginEdit {
                    message_id,
                    revision,
                    lease_id,
                } if valid_lease(lease_id) => (
                    message_id,
                    *revision,
                    SessionInputMutation::BeginEdit {
                        lease_id,
                        expires_ms: now.timestamp_millis() + 90_000,
                    },
                ),
                SteerAction::SaveEdit {
                    message_id,
                    revision,
                    lease_id,
                    content,
                } if valid_lease(lease_id)
                    && !content.trim().is_empty()
                    && content.len() <= 256 * 1024 =>
                {
                    (
                        message_id,
                        *revision,
                        SessionInputMutation::SaveEdit {
                            lease_id,
                            content: content.trim(),
                        },
                    )
                }
                SteerAction::CancelEdit {
                    message_id,
                    revision,
                    lease_id,
                } if valid_lease(lease_id) => (
                    message_id,
                    *revision,
                    SessionInputMutation::CancelEdit { lease_id },
                ),
                SteerAction::Withdraw {
                    message_id,
                    revision,
                } => (message_id, *revision, SessionInputMutation::Withdraw),
                SteerAction::Prioritize {
                    message_id,
                    revision,
                } => (message_id, *revision, SessionInputMutation::Prioritize),
                _ => return Err(ClientError::Runtime("无效的追加指令操作".into())),
            };
            let index = rows.iter().position(|row| row.id == id.as_str());
            let row = match index {
                Some(index) => rows[index].clone(),
                // A carried-forward row is not part of the live lineage, but
                // the person may still withdraw it.
                None => journal
                    .load(&session_id, id.as_str())
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?
                    .ok_or_else(unavailable)?,
            };
            if matches!(mutation, SessionInputMutation::Prioritize) && row.priority {
                return Ok(());
            }
            if row.state == SessionInputState::Promoted
                && !matches!(mutation, SessionInputMutation::Withdraw)
            {
                return Err(unavailable());
            }
            if row.revision != revision {
                return Err(ClientError::SteerConflict(SteerConflict::StaleRevision));
            }
            // Only prioritization keeps the exact text the person authorized.
            // A withdraw, an edit lease or a saved edit changes what would be
            // delivered, so the old plaintext decision stops here even before
            // the row is read again.
            let keeps_disclosure = matches!(mutation, SessionInputMutation::Prioritize);
            let updated = match journal
                .mutate(&session_id, id.as_str(), revision, mutation, now)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
            {
                Some(updated) => updated,
                None => {
                    let current = journal
                        .load(&session_id, id.as_str())
                        .await
                        .map_err(|error| ClientError::Runtime(error.to_string()))?;
                    let reason = match current {
                        Some(row)
                            if row.state == SessionInputState::Pending
                                && row.revision != revision =>
                        {
                            SteerConflict::StaleRevision
                        }
                        Some(row) if row.state == SessionInputState::Pending => {
                            SteerConflict::EditLease
                        }
                        _ => SteerConflict::Unavailable,
                    };
                    return Err(ClientError::SteerConflict(reason));
                }
            };
            if !keeps_disclosure {
                self.app
                    .plaintext_disclosures()
                    .remove_input(session_id.as_str(), id.as_str());
            }
            if updated.state == SessionInputState::Cancelled {
                if let Some(index) = index {
                    rows.remove(index);
                }
                self.emit_input_settled(
                    &session_id,
                    &updated.id,
                    UiInputState::Cancelled,
                    &updated.reason,
                    None,
                );
            } else {
                if let Some(index) = index {
                    rows[index] = updated.clone();
                }
                self.emit_pending_steer(&session_id, updated);
            }
        }
        active.changed.notify_waiters();
        if rows
            .into_iter()
            .take_while(|row| !row.editing_at(now))
            .any(|row| row.priority)
        {
            active.model_interrupt.lock().unwrap().cancel();
        }
        Ok(())
    }

    /// The one in-flight `/goal` slot for a session, shared between the
    /// command handler that writes it and the running executor that drains it.
    fn goal_state_for(&self, session_id: &SessionId) -> Arc<Mutex<GoalSteer>> {
        self.goal_steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.clone())
            .or_default()
            .clone()
    }

    fn clarifier(
        &self,
        session_id: &SessionId,
        cancel: CancellationToken,
    ) -> Arc<ChannelClarifier> {
        Arc::new(ChannelClarifier {
            events: self.events_for(session_id),
            pending: self.pending_clarify.clone(),
            cancel,
            session_id: session_id.clone(),
            recorder: self.bot_interaction_recorder(session_id),
        })
    }

    /// Best-effort reaper for zombie `running` turns left by kill / unclean exit.
    ///
    /// `Some(session)` reaps that session only (cancel / force-cancel).
    /// `None` reaps every still-running turn in `scope` (process quit settles
    /// only this boot's own). Returns the running turns it had to leave alone:
    /// ones another live boot runs, or whose boot cannot be probed — this
    /// process has no way to reach them.
    async fn reap_running_turns(
        &self,
        session: Option<&SessionId>,
        scope: leveler_engine::ReapScope,
    ) -> Result<Vec<leveler_engine::ReapConflict>, ClientError> {
        let engine = match self
            .app
            .open_database()
            .await
            .and_then(|db| self.app.task_engine(&db))
        {
            Ok(engine) => engine,
            Err(error) => {
                tracing::warn!("cannot reap running turns: {error}");
                return Err(ClientError::Runtime(error.to_string()));
            }
        };
        match leveler_engine::reap_after_restart(&engine, session, scope).await {
            Ok(outcome) => {
                if let Err(error) =
                    crate::session::checkpoint_reaped_sessions(&engine, &outcome.reaped_sessions)
                        .await
                {
                    return Err(ClientError::Runtime(error.to_string()));
                }
                for conflict in &outcome.conflicts {
                    tracing::warn!(
                        session = conflict.session_id.as_str(),
                        refusal = ?conflict.refusal,
                        "not reaping running turns without proof their boot has ended"
                    );
                }
                if !outcome.events.is_empty() {
                    tracing::warn!(
                        reaped = outcome.events.len(),
                        session = session.map(|s| s.as_str()),
                        "reaped zombie running turns"
                    );
                }
                Ok(outcome.conflicts)
            }
            Err(error) => {
                tracing::warn!("failed to reap running turns: {error}");
                Err(ClientError::Runtime(error.to_string()))
            }
        }
    }

    /// Cancel a session with nothing of this boot running in it: settle what
    /// this boot or a dead boot left behind. A turn another live boot runs is
    /// out of this process's reach — the answer says so rather than claiming
    /// a cancel that did not happen.
    async fn cancel_orphaned(&self, session_id: &SessionId) -> Result<(), ClientError> {
        let conflicts = self
            .reap_running_turns(
                Some(session_id),
                leveler_engine::ReapScope::OwnAndEndedBoots,
            )
            .await?;
        if conflicts
            .iter()
            .any(|conflict| conflict.refusal == leveler_engine::ReapRefusal::LiveBoot)
        {
            return Err(ownership_conflict(
                &crate::AppError::SessionRunningElsewhere,
            ));
        }
        if !conflicts.is_empty() {
            return Err(ownership_conflict(
                &crate::AppError::SessionOwnershipUnknown,
            ));
        }
        Ok(())
    }

    /// Build the first user message's content parts from text and image
    /// attachments, loading (and base64-encoding) each image from the store.
    ///
    /// An image that cannot be loaded fails the whole turn. Sending the text
    /// without it would hand the model a question about a picture it was never
    /// shown, and the answer would read exactly like a real one.
    fn content_parts(
        &self,
        text: &str,
        attachments: &[AttachmentRef],
    ) -> Result<Vec<ContentPart>, String> {
        let store = MediaStore::new(&self.media_root);
        // The text part is always first, even when empty: the input journal's
        // consume transaction identifies a message by `content[0].text`, and
        // an attachment-only message must match its admitted empty text.
        let mut parts = vec![ContentPart::Text {
            text: text.to_string(),
        }];
        for att in attachments {
            if att.kind != AttachmentKind::Image {
                continue;
            }
            let (media_type, data) = store
                .load_base64(&att.sha256)
                .map_err(|e| format!("{}: {e}", att.name))?;
            parts.push(ContentPart::Image {
                source: ImageSource::Base64 { media_type, data },
            });
        }
        Ok(parts)
    }

    /// Refuse a submit that carries an image the chosen model cannot read.
    ///
    /// Declared capability is the only thing that can be checked before the
    /// request is built; the alternative is a provider 400 the user has to
    /// decode, or worse, an answer about a picture that was dropped.
    async fn refuse_unreadable_images(
        &self,
        model: &ModelRef,
        attachments: &[AttachmentRef],
    ) -> Result<(), ClientError> {
        if !attachments.iter().any(|a| a.kind == AttachmentKind::Image) {
            return Ok(());
        }
        // A failed lookup is not evidence that the model cannot read images:
        // it is the absence of the fact. Refuse (fail closed) but say so, and
        // let the caller retry instead of telling the user the model is blind.
        let profile = self.app.registry().profile(model).await.map_err(|error| {
            ClientError::Runtime(format!(
                "无法读取模型 {model} 的能力信息，图片未发送，请稍后重试：{error}"
            ))
        })?;
        if profile.capabilities.vision {
            return Ok(());
        }
        Err(ClientError::Runtime(format!(
            "模型 {model} 不支持图片输入；请换一个支持视觉的模型，或移除图片后重发"
        )))
    }

    /// Refuse an image attachment this session does not own.
    ///
    /// A sha256 is a content address, not an authorization token: the media
    /// store is shared, so knowing another session's hash must not make its
    /// picture part of this session's input. An import recorded for THIS
    /// session, or a picture already in THIS session's transcript, is a real
    /// ownership source. The check runs before any journal row or turn row is
    /// written, so a refusal leaves no partial admission behind.
    async fn authorize_image_attachments(
        &self,
        session_id: &SessionId,
        attachments: &[AttachmentRef],
    ) -> Result<(), ClientError> {
        if !attachments
            .iter()
            .any(|attachment| attachment.kind == AttachmentKind::Image)
        {
            return Ok(());
        }
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        crate::session_media::authorize_image_attachments(&db, session_id, attachments)
            .await
            .map_err(ClientError::Runtime)
    }

    /// Refuse an attachment kind the model path cannot deliver. Today only
    /// pictures reach the model; accepting a text file here would silently
    /// drop it from the sentence the model reads.
    fn refuse_unsupported_attachments(attachments: &[AttachmentRef]) -> Result<(), ClientError> {
        match attachments
            .iter()
            .find(|attachment| attachment.kind != AttachmentKind::Image)
        {
            Some(attachment) => Err(ClientError::Runtime(format!(
                "附件 {} 目前不支持发送给模型；请移除后重试",
                attachment.name
            ))),
            None => Ok(()),
        }
    }

    /// Load an answer's pictures from the media store, with the durable refs
    /// that settlement records. The store's real media type wins over the
    /// client's declaration.
    fn load_clarification_images(
        &self,
        attachments: &[AttachmentRef],
    ) -> Result<
        (
            Vec<leveler_execution::ClarificationImage>,
            Vec<leveler_execution::ClarificationImageRef>,
        ),
        ClientError,
    > {
        let store = MediaStore::new(&self.media_root);
        let mut images = Vec::new();
        let mut refs = Vec::new();
        for attachment in attachments
            .iter()
            .filter(|attachment| attachment.kind == AttachmentKind::Image)
        {
            let (media_type, data) = store.load_base64(&attachment.sha256).map_err(|error| {
                ClientError::Runtime(format!("附件读取失败 {}: {error}", attachment.name))
            })?;
            images.push(leveler_execution::ClarificationImage {
                media_type: media_type.clone(),
                data,
                sha256: Some(attachment.sha256.clone()),
                name: Some(attachment.name.clone()),
            });
            refs.push(leveler_execution::ClarificationImageRef {
                sha256: attachment.sha256.clone(),
                media_type,
                name: Some(attachment.name.clone()),
            });
        }
        Ok((images, refs))
    }

    fn cancel_active(&self, session_id: &SessionId) -> bool {
        self.active.cancel(session_id)
    }

    /// Surface an error to the UI's status line.
    fn notify_error(&self, session_id: &SessionId, message: String) {
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::Notification {
                level: NotificationLevel::Error,
                message,
            });
    }

    fn notify_info(&self, session_id: &SessionId, message: String) {
        let _ = self
            .events_for(session_id)
            .send(RuntimeEvent::Notification {
                level: NotificationLevel::Info,
                message,
            });
    }

    /// Move one running foreground shell to the background registry. The
    /// transfer is performed by the worker that owns the streaming driver; this
    /// command only asks and waits for the authoritative answer. No process is
    /// spawned or restarted here.
    async fn handle_background_user_shell(
        &self,
        session_id: SessionId,
        execution_id: leveler_core::UserShellId,
    ) -> Result<(), ClientError> {
        if self.user_shells.is_interactive(&session_id, &execution_id) {
            // An interactive terminal stays in the foreground by design: its
            // input channel is bound to the person's attached client, and a
            // background task has no terminal to write to.
            self.notify_error(
                &session_id,
                "交互式终端不能转入后台 · 请退出终端或按 Ctrl+C".to_string(),
            );
            return Ok(());
        }
        match self
            .user_shells
            .request_background(&session_id, &execution_id)
        {
            crate::user_shell::BackgroundRequest::NotFound => {
                self.notify_error(&session_id, "该命令已结束或不存在,无需转后台".to_string())
            }
            crate::user_shell::BackgroundRequest::AlreadyBackground(task_id) => {
                self.notify_info(&session_id, format!("该命令已在后台运行: {task_id}"))
            }
            crate::user_shell::BackgroundRequest::Pending => {
                self.notify_info(&session_id, "正在转后台,请稍候".to_string())
            }
            crate::user_shell::BackgroundRequest::Requested(reply) => {
                match tokio::time::timeout(std::time::Duration::from_secs(10), reply).await {
                    Ok(Ok(Ok(task_id))) => {
                        self.notify_info(&session_id, format!("已转后台: {task_id}"))
                    }
                    Ok(Ok(Err(error))) => {
                        self.notify_error(&session_id, format!("转后台失败: {error}"))
                    }
                    Ok(Err(_)) => {
                        self.notify_error(&session_id, "转后台请求未完成,命令仍在运行".to_string())
                    }
                    Err(_) => self.notify_error(&session_id, "转后台超时,命令仍在运行".to_string()),
                }
            }
        }
        Ok(())
    }

    /// Truncate a session's stored messages after `ordinal`, propagating any
    /// database failure to the caller (never swallowed).
    async fn truncate_messages(
        &self,
        session_id: &SessionId,
        ordinal: usize,
    ) -> Result<(), anyhow::Error> {
        let db = self.app.open_database().await?;
        MessageRepository::new(&db)
            .truncate_after(session_id, ordinal)
            .await?;
        Ok(())
    }

    /// After /clear, /compact, or checkpoint restore: cut Plan/Evidence/Progress
    /// inheritance so the next turn is a fresh task epoch.
    async fn reset_task_epoch(&self, session_id: &SessionId) -> Result<(), anyhow::Error> {
        reset_session_task_epoch(self.app.as_ref(), session_id).await
    }

    /// Refuse context ops while a model turn (or another context op) owns the
    /// session — concurrent clear/compact/restore would race the transcript.
    fn admit_context_op(
        &self,
        session_id: &SessionId,
        op: &str,
    ) -> Result<crate::active_turns::TurnLease, ClientError> {
        self.active.admit(session_id).map_err(|error| match error {
            crate::active_turns::TurnAdmissionError::Busy(_) => {
                ClientError::Runtime(format!("当前有进行中的回合，请先等待完成或取消后再{op}"))
            }
            other => ClientError::Runtime(other.to_string()),
        })
    }

    /// Drop all UI checkpoints (and their workspace snapshots) for a session.
    /// Used after /clear and /compact when the transcript is no longer aligned
    /// with prior checkpoint ordinals.
    fn drop_session_checkpoints(&self, session_id: &SessionId) {
        self.checkpoints.drop_session(session_id);
    }

    /// Name a placeholder interactive session after its first real message:
    /// the sidebars (desktop + TUI resume) show the display title, and a wall of
    /// "interactive session" rows is unreadable. Only a session with no title
    /// yet is named — a rename always wins.
    async fn retitle_placeholder_session(&self, session_id: &SessionId, content: &str) {
        let Some(title) = title_from_first_message(content) else {
            return;
        };
        // The display title is a durable, list-visible copy of the first
        // message. It is never a place to keep a credential.
        let (title, found) = leveler_core::sanitize_model_visible(&title);
        if !found.is_empty() {
            leveler_core::register_session_secrets(session_id.as_str(), &found);
        }
        let title = leveler_core::scrub_registered_secrets(session_id.as_str(), &title);
        let Ok(db) = self.app.open_database().await else {
            return;
        };
        let repo = SessionRepository::new(&db);
        if let Ok(Some(record)) = repo.get(session_id).await
            && (record.goal == PLACEHOLDER_GOAL || record.goal.trim().is_empty())
        {
            let _ = repo
                .set_title_if_absent(session_id, &title, leveler_core::now())
                .await;
        }
    }

    /// List stored sessions, most-recent first, as UI summaries. Sessions
    /// whose goal is still the interactive placeholder display the first
    /// sentence of their first user message instead — this also names the
    /// history created before placeholder retitling existed.
    async fn list_sessions(
        &self,
        include_archived: bool,
    ) -> Result<Vec<UiSessionSummary>, ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let facts = db
            .session_facts(include_archived)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let probe = crate::runtime_boot::StateDirBootLiveness::new(&self.app.layout.state_dir);
        let mut summaries = Vec::with_capacity(facts.len());
        for facts in facts {
            let id = SessionId::new(facts.session.id.clone());
            let live = self.active.is_running(&id);
            let waiting = self
                .pending
                .lock()
                .unwrap()
                .values()
                .any(|p| p.binding.session_id == id)
                || self
                    .pending_clarify
                    .lock()
                    .unwrap()
                    .values()
                    .any(|p| p.binding.session_id == id);
            let (task_status, terminal) =
                crate::session_projection::project_task(&facts, &probe, live, waiting)?;
            let declaration =
                terminal
                    .as_ref()
                    .and_then(|terminal| match terminal.stop.as_deref() {
                        Some("answered") => {
                            Some(leveler_client_protocol::UiTaskDeclaration::Answered)
                        }
                        Some("completed") => {
                            Some(leveler_client_protocol::UiTaskDeclaration::Completed)
                        }
                        _ => None,
                    });
            let goal = crate::session_projection::project_title(
                facts.session.title.as_deref(),
                &facts.session.goal,
                facts.first_user_text.as_deref(),
            );
            let r = facts.session;
            summaries.push(UiSessionSummary {
                id,
                goal: goal.clone(),
                title: Some(goal),
                original_request: Some(r.goal.clone()),
                status: session_status_wire(r.status, task_status, live).into(),
                task_status: Some(task_status),
                task_terminal: terminal,
                declaration,
                // Display-only list projection: empty means no model. The
                // authoritative snapshot carries the `None`.
                model: r.model.unwrap_or_default(),
                updated_at: facts.last_activity_at,
                repository: crate::session_projection::project_workspace_path(
                    r.repository.as_deref(),
                ),
                archived: facts.archived_at.is_some(),
            });
        }
        Ok(summaries)
    }

    fn approver(&self, session_id: &SessionId, cancel: CancellationToken) -> Arc<dyn Approver> {
        // A Bot approval never auto-approves, even when the daemon was started
        // with --auto-approve: the Bot's default is RequestApproval and human
        // consent cannot be delegated to a host flag. It also stays parked
        // while no client is attached, so the user can reconnect and answer.
        if let Some(recorder) = self.bot_interaction_recorder(session_id) {
            return Arc::new(ChannelApprover {
                events: self.events_for(session_id),
                pending: self.pending.clone(),
                cancel,
                session_id: session_id.clone(),
                recorder: Some(recorder),
                wait_without_clients: true,
            });
        }
        let session_policy = self
            .session_runtime
            .lock()
            .unwrap()
            .get(session_id)
            .map(|config| config.approval_policy);
        if should_auto_approve(session_policy, self.auto_approve) {
            Arc::new(AutoApprove)
        } else {
            Arc::new(ChannelApprover {
                events: self.events_for(session_id),
                pending: self.pending.clone(),
                cancel,
                session_id: session_id.clone(),
                recorder: None,
                wait_without_clients: false,
            })
        }
    }

    fn bot_interaction_recorder(
        &self,
        session_id: &SessionId,
    ) -> Option<Arc<dyn crate::prompt_bridge::InteractionRecorder>> {
        let bot_id = self.bot_sessions.lock().ok()?.get(session_id).cloned()?;
        let store = self.app.bot_store().ok()?;
        let (workspace, workspace_kind) = match self.app.bot_workspace_key() {
            Some(workspace) => (
                Some(workspace),
                leveler_client_protocol::bot::BotWorkspaceKind::Project,
            ),
            None => {
                let managed = rusqlite::Connection::open_with_flags(
                    self.app.layout.database_path(),
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .ok()
                .and_then(|conn| {
                    conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM session_execution_workspaces WHERE session_id = ?1)",
                        [session_id.as_str()],
                        |row| row.get::<_, bool>(0),
                    )
                    .ok()
                })
                .unwrap_or(false);
                (
                    None,
                    if managed {
                        leveler_client_protocol::bot::BotWorkspaceKind::Managed
                    } else {
                        leveler_client_protocol::bot::BotWorkspaceKind::Projectless
                    },
                )
            }
        };
        Some(Arc::new(
            crate::bot::service::StoreInteractionRecorder::new(
                store,
                bot_id,
                self.app.bot_work_notify(),
                workspace,
                workspace_kind,
                self.app.host_source_id(),
            ),
        ))
    }

    fn definition_trust_authorizer(
        &self,
        session_id: &SessionId,
        events: crate::event_bridge::RuntimeEventSender,
        cancel: CancellationToken,
        fallback_mode: PermissionProfile,
    ) -> Arc<dyn leveler_tools::DefinitionTrustAuthorizer> {
        Arc::new(
            crate::definition_trust_bridge::ChannelDefinitionTrustAuthorizer {
                app: self.app.clone(),
                events,
                pending: self.pending_trust.clone(),
                cancel,
                session_id: session_id.clone(),
                fallback_mode,
                serial: Arc::new(tokio::sync::Mutex::new(())),
            },
        )
    }

    fn spawn_turn(
        &self,
        session_id: SessionId,
        content: String,
        attachments: Vec<AttachmentRef>,
        origin: TranscriptOrigin,
        admission: crate::active_turns::TurnLease,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        let parts = match self.content_parts(&content, &attachments) {
            Ok(parts) => parts,
            Err(error) => {
                let message = format!("附件读取失败，本轮未发送: {error}");
                self.notify_error(&session_id, message.clone());
                self.active.finish(&admission);
                let (tx, rx) = oneshot::channel();
                let _ = tx.send(Err(ClientError::Runtime(message)));
                return rx;
            }
        };
        self.spawn_content_turn(session_id, parts, origin, admission, config, model)
    }

    fn spawn_goal_turn(
        &self,
        session_id: SessionId,
        content: String,
        admission: crate::active_turns::TurnLease,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        // Single interactive path: direct goal loop (update_goal + tools +
        // spawn_agent). Orchestrate is not used for sessions.
        self.spawn_direct_goal_turn(session_id, content, admission, config, model)
    }

    fn spawn_direct_goal_turn(
        &self,
        session_id: SessionId,
        content: String,
        admission: crate::active_turns::TurnLease,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        self.spawn_goal_windows(session_id, Some(content), admission, config, model)
    }

    /// Continue an owed goal after a durable user decision, with no new user
    /// message and a fresh admission: the answered question is the instruction.
    fn spawn_goal_continuation(
        &self,
        session_id: SessionId,
        admission: crate::active_turns::TurnLease,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        self.spawn_goal_windows(session_id, None, admission, config, model)
    }

    /// Drive a Goal turn as one LOGICAL turn made of one or more work windows.
    ///
    /// A window ends through `update_goal(yield)`: the objective still owes
    /// work, nothing obstructs it, and the model chose to close the window.
    /// The runtime continues the SAME goal in a fresh window with no user
    /// message and no new admission — the cancellation token, task-cancel
    /// flag, approver, clarifier and steering all belong to the logical turn,
    /// not to a window. Every other terminal (completed, blocked, cancelled,
    /// failed, budget-limited) ends the logical turn here.
    ///
    /// `content = None` starts directly in continuation mode: the first window
    /// is the runtime re-entering an owed goal after a durable user answer.
    /// The continuation decision is made from the structured `StopReason` the
    /// engine returned, never from model text or a projected event.
    fn spawn_goal_windows(
        &self,
        session_id: SessionId,
        content: Option<String>,
        admission: crate::active_turns::TurnLease,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        let app = self.app.clone();
        let client = self.clone();
        let events = self.events_for(&session_id);
        let active = self.active.clone();
        self.active.note_model(&session_id, &model);
        let mode = config.mode;
        let sandbox = config.sandbox;
        let axis_at_start = config.collaboration.clone();
        let repo = self.app.layout.repo_root.clone();
        let cancel = admission.cancellation();
        let approver = self.approver(&session_id, cancel.clone());
        let clarifier = self.clarifier(&session_id, cancel.clone());
        // Text the user sends while this turn runs lands here and is injected
        // at the top of the next round.
        let steering = self.steering_for(&session_id, admission.steering());
        let trust_authorizer =
            self.definition_trust_authorizer(&session_id, events.clone(), cancel.clone(), mode);
        // A committed `/model` choice reaches this turn at its next request
        // boundary; adoption and rejection are reported by the runtime.
        let model_switch = self.attach_model_switch_host(&admission, &session_id, &events);
        let (accepted_tx, accepted_rx) = oneshot::channel();

        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                emit_project_rules(&events, repo.as_deref());
                let accepted_tx = Arc::new(Mutex::new(Some(accepted_tx)));
                // The user's own message opens the first window only; every
                // later window is the runtime continuing an owed goal. A
                // `None` content means the answer that resumed the goal IS the
                // opening of its continuation window.
                let mut content = content;
                let mut first_window = true;
                let mut deferred_rejection: Option<(
                    oneshot::Sender<Result<(), ClientError>>,
                    ClientError,
                )> = None;
                let mut started = false;
                let mut user_cancelled = false;
                // A transient provider failure does not end an owed goal. The
                // context names the typed failure for the resumed window; the
                // count is also durable, so this is a presentation-side view.
                let mut recovery_context: Option<leveler_agent::coding::GoalRecoveryContext> = None;
                let mut recovery_attempts: u32 = 0;
                // Consecutive yielded windows that executed no work at all. A
                // window that acts (any tool other than the goal-resolution
                // declaration) proves the continuation is buying something;
                // an empty window does not, and two in a row end the automatic
                // loop instead of letting a model that always yields spin it.
                let mut windows_without_work: u32 = 0;
                loop {
                    // Each window owns its bridge: the terminal publisher is
                    // single-use. The terminal event is held in the slot so
                    // this loop, not the engine callback, decides whether it
                    // ends the logical turn (publish inside the admission
                    // boundary) or only closes a window (publish now; the
                    // logical turn stays admitted for its next window).
                    let terminal: Arc<Mutex<Option<RuntimeEvent>>> = Arc::new(Mutex::new(None));
                    let mut bridge = EventBridge::new(events.clone())
                        .with_progress(active.clone(), session_id.clone())
                        .with_terminal_publisher({
                            let terminal = terminal.clone();
                            move |event| {
                                *terminal
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Some(event);
                            }
                        });
                    let observer_acceptance = accepted_tx.clone();
                    // Whether THIS window executed anything that can justify
                    // opening another one. A continuation that only declares
                    // `update_goal(yield)` again has nothing new to carry.
                    let mut window_executed_work = false;
                    let result = {
                        let mut observer = |event: leveler_engine::EngineEvent| {
                            if let leveler_engine::EngineEvent::ToolCallStarted {
                                name,
                                agent_id,
                                ..
                            } = &event
                                && agent_id.is_none()
                                && name != leveler_agent::UPDATE_GOAL_TOOL
                            {
                                window_executed_work = true;
                            }
                            steering.note_window(&event);
                            if matches!(event, leveler_engine::EngineEvent::TurnStarted { .. }) {
                                client.publish_turn_running(session_id.clone(), events.clone());
                                if let Some(tx) = observer_acceptance
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .take()
                                {
                                    let _ = tx.send(Ok(()));
                                    hit_after_turn_started_test_barrier();
                                }
                            }
                            bridge.forward(event);
                        };
                        if let Some(text) = content.take() {
                            app.run_in_session_with_clarifier(
                                &session_id,
                                &model,
                                mode,
                                &text,
                                approver.clone(),
                                clarifier.clone(),
                                sandbox,
                                Some(steering.clone() as Arc<dyn leveler_agent::SteeringSource>),
                                admission.task_cancel(),
                                admission.turn_cancel(),
                                &mut observer,
                                cancel.clone(),
                                Some(model_switch.clone()),
                            )
                            .await
                        } else {
                            // No instruction: continue the goal the previous
                            // window yielded. A goal that settled since (the
                            // user cancelled the logical task) is not reopened
                            // and writes nothing — see `AppError::GoalSettled`.
                            app.resume_in_session_continuation(
                                &session_id,
                                approver.clone(),
                                clarifier.clone(),
                                Some(steering.clone() as Arc<dyn leveler_agent::SteeringSource>),
                                admission.task_cancel(),
                                admission.turn_cancel(),
                                recovery_context.take(),
                                &mut observer,
                                cancel.clone(),
                                Some(trust_authorizer.clone()),
                                Some(model_switch.clone()),
                            )
                            .await
                        }
                    };
                    if first_window {
                        first_window = false;
                        // `TurnStarted` is the only consumer of the acceptance
                        // sender. Still holding it after the turn returned
                        // means the turn never reached durable admission.
                        let mut slot = accepted_tx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        started = match slot.take() {
                            Some(tx) => {
                                // Hold the refusal until this attempt's
                                // admission is released. A client that asks
                                // for a snapshot while the rejected attempt
                                // still owns the slot would see a "running"
                                // session with its crash evidence suppressed.
                                deferred_rejection = Some((tx, turn_rejection(&result)));
                                false
                            }
                            None => true,
                        };
                    }
                    let terminal = terminal
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    let yielded = matches!(
                        &result,
                        Ok(outcome) if outcome.stop_reason == leveler_agent::StopReason::Yielded
                    );
                    if yielded && started {
                        // The window ended inside the goal: its terminal is a
                        // durable fact and is published now, while the logical
                        // turn keeps its admission for the next window.
                        if let Some(event) = terminal {
                            let _ = events.send(event);
                        }
                        if admission
                            .task_cancel()
                            .load(std::sync::atomic::Ordering::SeqCst)
                        {
                            // The user ended the LOGICAL task between windows.
                            // No window is running, so this commits the
                            // cancelled terminal exactly like the idle path
                            // the command handler uses when nothing is active.
                            match app.cancel_task(&session_id).await {
                                Ok(Some(event)) => {
                                    // The idle cancel path returns the durable
                                    // terminal fact; project it through a fresh
                                    // bridge, inside the admission boundary.
                                    let projection_events = events.clone();
                                    active.finish_with(&admission, || {
                                        let mut cancel_bridge = EventBridge::new(projection_events);
                                        cancel_bridge.forward(event);
                                    });
                                }
                                Ok(None) => {
                                    active.finish(&admission);
                                }
                                Err(error) => {
                                    active.finish_with(&admission, || {
                                        let _ = events.send(RuntimeEvent::Notification {
                                            level: NotificationLevel::Error,
                                            message: format!("任务取消失败：{error}"),
                                        });
                                    });
                                }
                            }
                            user_cancelled = true;
                            break;
                        }
                        if cancel.is_cancelled() {
                            // Esc ended the turn after its window had already
                            // yielded. Nothing more is owed to publish: the
                            // goal keeps its resumable truth.
                            user_cancelled = true;
                            active.finish(&admission);
                            break;
                        }
                        // An automatic continuation is only worth spending
                        // when the window it follows actually did something.
                        // A window that executed no tool other than its own
                        // `update_goal(yield)` declaration carries the same
                        // objective and no new facts into the next one; enough
                        // of those in a row is a model↔runtime loop, not work.
                        // The last window's yielded terminal is already
                        // published, so the person sees the truth: the window
                        // ended, the goal still owes its work, and automatic
                        // continuation stopped here.
                        if window_executed_work {
                            windows_without_work = 0;
                        } else {
                            windows_without_work = windows_without_work.saturating_add(1);
                        }
                        if windows_without_work >= MAX_GOAL_WINDOWS_WITHOUT_WORK {
                            let _ = events.send(RuntimeEvent::GoalContinuationStopped {
                                consecutive_windows_without_work: windows_without_work,
                            });
                            active.finish(&admission);
                            break;
                        }
                        continue;
                    }
                    // A transient provider failure is not the end of an owed
                    // goal. Continue the same goal from the last durable
                    // boundary, bounded by its recorded failure streak. The
                    // failed window's terminal stays durable, but it is not
                    // this logical turn's outcome while the runtime is
                    // recovering.
                    if started
                        && !cancel.is_cancelled()
                        && !admission
                            .task_cancel()
                            .load(std::sync::atomic::Ordering::SeqCst)
                        && recovery_attempts < MAX_GOAL_RECOVERY_ATTEMPTS
                        && let Err(crate::AppError::Model(error)) = &result
                        && leveler_agent::coding::task_outcome_is_resumable(
                            leveler_lifecycle::TaskOutcome::Failed,
                            None,
                            Some(error),
                        )
                    {
                        match app.goal_accepts_automatic_recovery(&session_id).await {
                            Ok(true) => {
                                recovery_attempts = recovery_attempts.saturating_add(1);
                                let attempt = recovery_attempts;
                                let _ = events.send(RuntimeEvent::GoalRecovery {
                                    attempt,
                                    max_attempts: MAX_GOAL_RECOVERY_ATTEMPTS,
                                });
                                recovery_context =
                                    Some(leveler_agent::coding::GoalRecoveryContext {
                                        attempt,
                                        max_attempts: MAX_GOAL_RECOVERY_ATTEMPTS,
                                        failure: error.clone(),
                                    });
                                continue;
                            }
                            Ok(false) => {}
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "goal recovery eligibility could not be read; the failure is \
                                     published instead"
                                );
                            }
                        }
                    }
                    // A cancel is the user saying stop: pending text is not
                    // delivered as a new turn. Every other ending owes the
                    // person an answer to what they typed.
                    user_cancelled = user_cancelled
                        || matches!(
                            &result,
                            Err(crate::AppError::Agent(leveler_agent::AgentError::Cancelled))
                        );
                    if matches!(&result, Err(crate::AppError::GoalSettled(_))) {
                        // The goal settled before this continuation could
                        // start. The last durable terminal is the authority and
                        // this window wrote nothing: stop silently.
                        active.finish(&admission);
                        send_deferred_rejection(&mut deferred_rejection);
                        break;
                    }
                    // TaskFinished is the normal path's one terminal authority.
                    // Publish it inside the admission boundary; only failures
                    // that never reached that commit need the wrapper fallback.
                    active.finish_with(&admission, || match terminal {
                        Some(event) => {
                            let _ = events.send(event);
                        }
                        None => {
                            let _ = events.send(turn_runtime_event(result));
                        }
                    });
                    send_deferred_rejection(&mut deferred_rejection);
                    break;
                }
                // The goal's terminal may have ended this session's Goal route;
                // publish the row so the UI stops claiming a Goal that is over.
                client
                    .publish_routes_after_turn(&session_id, &axis_at_start)
                    .await;
                // An explicit Goal declaration can outlive the window that
                // received it. Plain steers remain with their own lineage.
                if started && !user_cancelled {
                    client.deliver_pending_goal_declaration(&session_id).await;
                }
                // Session-owned background reap moved to the engine's terminal
                // settlement (finish_from_result) so chat-routed continuations
                // are covered too — one reap site, not one per spawn function
                // (R006 R6-P4).
            });
        });
        accepted_rx
    }

    /// Start (or re-open) Goal mode from `/goal <task>`.
    ///
    /// The durable axis is written before the turn starts, so ordinary
    /// submissions after it — and after a resume — stay in the goal profile
    /// until an explicit `/goal clear` flips the axis back. This is the
    /// runtime's single mapping; no client carries its own goal flag.
    async fn run_goal_turn(
        &self,
        session_id: SessionId,
        content: String,
        attachments: Vec<AttachmentRef>,
        require_new_turn: bool,
        secret_captures: Vec<leveler_client_protocol::secret::SecretCapture>,
        plaintext_secret_ack: bool,
    ) -> Result<(), ClientError> {
        let prepared = self.prepare_secrets(
            &session_id,
            &content,
            &secret_captures,
            plaintext_secret_ack,
        )?;
        let created = prepared.created;
        let content = prepared.text;
        // Every refusal below is definite: no turn and no journal row adopted
        // these captures, so they are revoked here instead of waiting for the
        // vault's TTL sweep.
        let refused = |error: ClientError| {
            self.revoke_secret_refs(&session_id, &created);
            error
        };
        Self::refuse_unsupported_attachments(&attachments).map_err(refused)?;
        // A client that sends the explicit command while a turn already runs
        // must get the same upgrade as a text steer. Refusing with "session is
        // busy" would make Goal entry depend on which command shape a client
        // happened to send. An unattended delivery is different: it must own
        // the turn it starts, because its terminal is attributed to that one
        // delivery. Joining another client's work would make the schedule
        // settle (and charge) work it did not start.
        if self.active.is_running(&session_id) {
            if !attachments.is_empty() {
                return Err(refused(ClientError::Runtime(
                    "运行中切换 Goal 暂不支持图片；请移除图片后重试，或等待当前任务结束后再以图片开始 Goal"
                        .into(),
                )));
            }
            if require_new_turn {
                return Err(refused(ClientError::Runtime(
                    "the session already has an active turn; this delivery requires a new \
                     turn and does not join another client's work"
                        .into(),
                )));
            }
            let result = self
                .steer_into_goal(
                    session_id.clone(),
                    content,
                    Vec::new(),
                    plaintext_secret_ack,
                )
                .await;
            if result.is_err() {
                self.revoke_secret_refs(&session_id, &created);
            }
            return result;
        }
        let config = self.runtime_config(&session_id).await.map_err(refused)?;
        // A Goal turn is an agent turn. Refuse before the declaration is
        // persisted: a deterministic session must not be given a goal it can
        // never execute.
        let model = require_model(&config, &session_id).map_err(refused)?;
        self.refuse_unreadable_images(&model, &attachments)
            .await
            .map_err(refused)?;
        self.authorize_image_attachments(&session_id, &attachments)
            .await
            .map_err(refused)?;
        let axis_changed =
            config.collaboration != leveler_coding_workflow::CollaborationMode::Goal.as_str();
        // The axis and the declaration are one durable fact. Writing the axis
        // first and leaving the text in this process's memory is the window
        // this closes: a crash there used to leave a Goal session whose
        // objective had never been persisted anywhere.
        self.persist_goal_declaration(&session_id, &content)
            .await
            .map_err(refused)?;
        if axis_changed && let Ok(session) = self.snapshot(&session_id).await {
            let _ = self
                .events_for(&session_id)
                .send(RuntimeEvent::SessionUpdated { session });
        }
        let config = self.runtime_config(&session_id).await.map_err(refused)?;
        let model = require_model(&config, &session_id).map_err(refused)?;
        let cancel = self
            .stage_turn(
                &session_id,
                &content,
                true,
                attachment_image_refs(&attachments),
                &TranscriptOrigin::UserInput,
                None,
            )
            .await
            .map_err(refused)?;
        if plaintext_secret_ack {
            self.grant_seed_plaintext(&session_id, &content);
        }
        // The axis is already `goal`; the content entry runs the SAME
        // session-owned goal profile with every attachment preserved. The
        // text-only goal entry cannot carry pictures.
        let session_for_revoke = session_id.clone();
        let accepted = if attachments.is_empty() {
            self.spawn_goal_turn(session_id, content, cancel, config, model)
        } else {
            self.spawn_turn(
                session_id,
                content,
                attachments,
                TranscriptOrigin::UserInput,
                cancel,
                config,
                model,
            )
        };
        let outcome = await_turn_acceptance(accepted).await;
        if outcome.is_err() {
            self.revoke_secret_refs(&session_for_revoke, &created);
        }
        outcome
    }

    /// Hand a `/goal <task>` declaration to the turn that is already running.
    ///
    /// Writing the axis alone would leave the running Chat executor to finish
    /// on its next stage summary, and the user would have to say `继续` — the
    /// exact behavior this path exists to remove. The declaration is queued
    /// for the executor, which turns Goal mode on at its next round, injects
    /// the user's text as an ordinary user row, and continues until
    /// `update_goal(complete|blocked)`.
    async fn steer_into_goal(
        &self,
        session_id: SessionId,
        task: String,
        secret_captures: Vec<leveler_client_protocol::secret::SecretCapture>,
        plaintext_secret_ack: bool,
    ) -> Result<(), ClientError> {
        let prepared =
            self.prepare_secrets(&session_id, &task, &secret_captures, plaintext_secret_ack)?;
        let created = prepared.created;
        let task = prepared.text;
        // The durable form and the in-memory copy must be byte-identical:
        // the executor consumes the durable declaration by compare-and-swap
        // on this text.
        let task = task.trim().to_string();
        // Durable before in-memory: if this process dies before the running
        // executor drains the declaration, the session's Goal axis and its
        // objective are still one consistent pair on disk, and the next Goal
        // turn adopts it.
        if let Err(error) = self.persist_goal_declaration(&session_id, &task).await {
            self.revoke_secret_refs(&session_id, &created);
            return Err(error);
        }
        if plaintext_secret_ack {
            self.grant_goal_plaintext(&session_id, &task);
        }
        {
            let goal = self.goal_state_for(&session_id);
            let mut goal = goal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            goal.requested = true;
            goal.pending.push(task);
        }
        self.signal_pending_input(&session_id);
        let events = self.events_for(&session_id);
        if let Ok(session) = self.snapshot(&session_id).await {
            let _ = events.send(RuntimeEvent::SessionUpdated { session });
        }
        let _ = events.send(RuntimeEvent::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: "已切换到 Goal 模式 · 当前这一轮会继续到目标达成或阻塞".to_string(),
        });
        Ok(())
    }

    /// A text cancellation must not migrate from a Goal to an unrelated Chat
    /// turn. Keep both the durable window and the live admission it addressed.
    async fn cancel_goal_window(
        &self,
        session_id: &SessionId,
        active: Arc<crate::active_turns::ActiveSteering>,
    ) -> anyhow::Result<()> {
        let mut closed = active.admission_closed.lock().await;
        let window = active
            .window
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("当前没有已绑定目标的回合"))?;
        let db = self.app.open_database().await?;
        let journal = SessionInputRepository::new(&db);
        // Explicit task cancellation includes carried-forward inputs, as in
        // CancelTask. Freeze their IDs before checking the target window so
        // input accepted for a replacement turn can never be swept up.
        let mut pending = journal.pending(session_id).await?;
        pending.extend(journal.promoted(session_id).await?);
        let ids: Vec<_> = pending.iter().map(|row| row.id.as_str()).collect();
        anyhow::ensure!(
            self.app
                .request_active_task_cancel(session_id, Some(&window))
                .await?,
            "当前回合未绑定该目标或已结束，请重新确认要取消的目标"
        );
        *closed = true;
        let rows = journal
            .cancel_scoped(session_id, &ids, "任务已取消", leveler_core::now())
            .await;
        // The durable cancellation won. Signal that lease even when the
        // input journal failed, then propagate the journal error.
        self.active.cancel_task_for(session_id, Some(&active));
        active.changed.notify_waiters();
        self.publish_cancelled_inputs(session_id, rows?);
        Ok(())
    }

    /// The TUI sends CancelTask when a Goal is owed. Text-only clients
    /// reach the same task terminal without selecting an arbitrary Goal.
    async fn clear_goal_axis(&self, session_id: SessionId) -> Result<(), ClientError> {
        // Reserve idle admission until settlement and publication. Dropping
        // a client's future also releases the slot, including on I/O error.
        struct IdleCancel<'a> {
            turns: &'a ActiveTurns,
            lease: crate::active_turns::TurnLease,
            events: crate::event_bridge::RuntimeEventSender,
            terminal: Option<leveler_engine::EngineEvent>,
        }
        impl Drop for IdleCancel<'_> {
            fn drop(&mut self) {
                self.turns.finish_with(&self.lease, || {
                    if let Some(event) = self.terminal.take() {
                        EventBridge::new(self.events.clone()).forward(event);
                    }
                });
            }
        }
        let active = self.active.steering(&session_id);
        let mut idle = if active.is_none() {
            Some(IdleCancel {
                turns: &self.active,
                lease: self.admit_context_op(&session_id, "取消目标")?,
                events: self.events_for(&session_id),
                terminal: None,
            })
        } else {
            None
        };
        let owed = self
            .owed_goals(&session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        if !owed.is_empty() {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            if SessionRepository::new(&db)
                .pending_goal(&session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
                .is_some()
            {
                return Err(ClientError::Runtime(
                    "有新的目标尚未绑定，请确认目标后重试".into(),
                ));
            }
        }
        if owed.is_empty() {
            self.clear_goal_mode(&session_id).await?;
        } else if let Some(active) = active {
            self.cancel_goal_window(&session_id, active)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
        } else if let Some(idle) = idle.as_mut() {
            if owed.len() != 1 {
                return Err(ClientError::Runtime(
                    "有多个未完成的目标，请先恢复要取消的目标".into(),
                ));
            }
            idle.terminal = self
                .app
                .cancel_task(&session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            if idle.terminal.is_none() {
                return Err(ClientError::Runtime(
                    "未取消当前目标，请确认目标状态".into(),
                ));
            }
            self.cancel_awaiting_inputs(&session_id, "任务已取消")
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "could not settle input after cancelling the goal");
                    ClientError::Runtime("目标已取消，但未能清理待处理输入".into())
                })?;
        }
        drop(idle);
        if let Ok(session) = self.snapshot(&session_id).await {
            let _ = self
                .events_for(&session_id)
                .send(RuntimeEvent::SessionUpdated { session });
        }
        Ok(())
    }

    async fn clear_goal_mode(&self, session_id: &SessionId) -> Result<(), ClientError> {
        self.persist_turn_collaboration(
            session_id,
            leveler_coding_workflow::CollaborationMode::Chat.as_str(),
        )
        .await?;
        {
            let goal = self.goal_state_for(session_id);
            let mut goal = goal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            goal.requested = false;
            goal.pending.clear();
        }
        let events = self.events_for(session_id);
        let _ = events.send(RuntimeEvent::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: "已退出 Goal 模式 · 后续消息按 Chat 处理".to_string(),
        });
        Ok(())
    }

    async fn goal_status(&self, session_id: SessionId) -> Result<(), ClientError> {
        let config = self.runtime_config(&session_id).await?;
        let label =
            if config.collaboration == leveler_coding_workflow::CollaborationMode::Goal.as_str() {
                "Goal"
            } else {
                "Chat"
            };
        let _ = self
            .events_for(&session_id)
            .send(RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Info,
                message: format!("当前协作模式：{label}"),
            });
        Ok(())
    }

    /// Route an ordinary user message through the vision gate, then
    /// a chat/content or goal turn chosen by the session's collaboration axis.
    /// Confirm a declared Plan proposal and execute it in the ordinary Chat
    /// loop.
    ///
    /// The authorization is a structured state transition, not a natural
    /// language heuristic: only a Plan session with a current declared plan and
    /// no running turn can confirm it. A Chat/Goal session is refused and
    /// never downgraded; a Goal is a separate user decision and is never
    /// created here. The runtime reads the plan from its own durable log and
    /// refuses a client-supplied body that no longer matches it.
    async fn handle_confirm_plan(
        &self,
        session_id: SessionId,
        content: String,
        origin: Option<&CommandId>,
    ) -> Result<(), ClientError> {
        let submitted = content.trim();
        if submitted.is_empty() {
            return Err(ClientError::Runtime(
                "a confirmed plan needs the plan body it confirms".into(),
            ));
        }
        if self.active.is_running(&session_id) {
            return Err(ClientError::Runtime(
                "cannot confirm a plan while a turn is running".into(),
            ));
        }
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let record = SessionRepository::new(&db)
            .get(&session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .ok_or_else(|| ClientError::Runtime("session not found".into()))?;
        if record.collaboration != "plan" {
            return Err(ClientError::Runtime(format!(
                "plan confirmation requires Plan mode (session is in `{}` mode); \
                 switch to Chat to implement or choose Goal explicitly",
                record.collaboration
            )));
        }
        let stores = leveler_storage::EngineStores::from_database(&db);
        let live_plan = self.live_views.view(&session_id).plan;
        let plan = projected_plan(&stores, &session_id, live_plan)
            .await?
            .filter(|plan| !plan.steps.is_empty())
            .ok_or_else(|| {
                ClientError::Runtime(
                    "there is no declared plan to confirm; ask the model to declare \
                     the plan with update_plan first"
                        .into(),
                )
            })?;
        let confirmed = format_plan_confirmation(&plan);
        if submitted != confirmed {
            return Err(ClientError::Runtime(
                "the plan changed or does not match the current declared plan; \
                 review it again before confirming"
                    .into(),
            ));
        }
        SessionRepository::new(&db)
            .set_turn_collaboration(&session_id, "chat", leveler_core::now())
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        // Publish the axis transition immediately; clients must learn Plan ->
        // Chat from the runtime snapshot, not from their own optimistic state.
        if let Ok(session) = self.snapshot(&session_id).await {
            let _ = self
                .events_for(&session_id)
                .send(RuntimeEvent::SessionUpdated { session });
        }
        let instruction = format!("Execute the confirmed plan:\n\n{confirmed}");
        self.handle_submit_message(
            session_id,
            instruction,
            Vec::new(),
            origin,
            None,
            Vec::new(),
            false,
        )
        .await
    }

    async fn handle_submit_message(
        &self,
        session_id: SessionId,
        content: String,
        attachments: Vec<AttachmentRef>,
        _origin: Option<&CommandId>,
        seed_input_id: Option<String>,
        secret_captures: Vec<leveler_client_protocol::secret::SecretCapture>,
        plaintext_secret_ack: bool,
    ) -> Result<(), ClientError> {
        self.submit_content_with_origin(
            session_id,
            content,
            attachments,
            TranscriptOrigin::UserInput,
            seed_input_id,
            secret_captures,
            plaintext_secret_ack,
        )
        .await
    }

    // Provenance is supplied by the Host. A command id or message body
    // cannot present a Worker report as human input, or vice versa.
    async fn submit_content_with_origin(
        &self,
        session_id: SessionId,
        content: String,
        attachments: Vec<AttachmentRef>,
        origin: TranscriptOrigin,
        seed_input_id: Option<String>,
        secret_captures: Vec<leveler_client_protocol::secret::SecretCapture>,
        plaintext_secret_ack: bool,
    ) -> Result<(), ClientError> {
        if let Some(reason) = self.app.bot_submission_blocker(&session_id).await {
            return Err(ClientError::Runtime(reason));
        }
        // A promoted append is already the user's instruction for this turn.
        // Re-parsing it as `/goal` or a continuation would turn the text they
        // typed into a control command a second time.
        let promoted = seed_input_id.is_some();
        // `/goal` is product semantics, not a client feature. A client that
        // does not parse slash commands (Desktop, an older build, a steering
        // message) still reaches the same durable axis and the same executor
        // profile through this one parse.
        if origin == TranscriptOrigin::UserInput
            && !promoted
            && let Some(command) = leveler_client_protocol::parse_goal_command(&content)
        {
            use leveler_client_protocol::GoalCommand;
            if !attachments.is_empty() && !matches!(&command, GoalCommand::Run(_)) {
                return Err(ClientError::Runtime(
                    "该 /goal 命令不接受图片附件；请移除图片后重试".into(),
                ));
            }
            return match command {
                GoalCommand::Run(task) if self.active.is_running(&session_id) => {
                    if !attachments.is_empty() {
                        return Err(ClientError::Runtime(
                            "运行中切换 Goal 暂不支持图片；请移除图片后重试，或等待当前任务结束后再以图片开始 Goal"
                                .into(),
                        ));
                    }
                    self.steer_into_goal(session_id, task, secret_captures, plaintext_secret_ack)
                        .await
                }
                GoalCommand::Run(task) => {
                    self.run_goal_turn(
                        session_id,
                        task,
                        attachments,
                        false,
                        secret_captures,
                        plaintext_secret_ack,
                    )
                    .await
                }
                GoalCommand::Clear => self.clear_goal_axis(session_id).await,
                GoalCommand::Status => self.goal_status(session_id).await,
                GoalCommand::Usage => Err(ClientError::Runtime(
                    "用法: /goal <任务>（/goal cancel 取消目标，/goal status 查看模式）".into(),
                )),
            };
        }
        let prepared = self.prepare_secrets(
            &session_id,
            &content,
            &secret_captures,
            plaintext_secret_ack,
        )?;
        let created = prepared.created;
        let content = prepared.text;
        // Every refusal below is definite: no turn and no journal row adopted
        // these captures, so they are revoked here instead of waiting for the
        // vault's TTL sweep.
        let refused = |error: ClientError| {
            self.revoke_secret_refs(&session_id, &created);
            match error {
                ClientError::Runtime(message) => ClientError::Rejected(message),
                other => other,
            }
        };
        Self::refuse_unsupported_attachments(&attachments).map_err(refused)?;
        let config = self.runtime_config(&session_id).await.map_err(refused)?;
        // Every route below runs a model. A session that exists only for
        // deterministic host commands says so here, before it stages a turn.
        let model = require_model(&config, &session_id).map_err(refused)?;
        // Continuation, pause and amendment are read by the MODEL from the
        // user's message and declared through the structured intent tool; the
        // runtime validates that declaration against the durable goal. This
        // path never classifies the text, so any language and phrasing reaches
        // the same machinery.
        // The TUI asks the user about this first, but the reducer is one
        // client. Every other one — desktop, headless, a model changed between
        // staging and sending — arrives here, and here the answer is the same:
        // a model that cannot read an image is told so, never handed the text
        // with the picture removed.
        self.refuse_unreadable_images(&model, &attachments)
            .await
            .map_err(refused)?;
        self.authorize_image_attachments(&session_id, &attachments)
            .await
            .map_err(refused)?;
        // An explicit `/name` for an untrusted Skill is the user asking for
        // that procedure, not a blank cheque. Ordinary modes ask here, before
        // any message row is staged; FullAccess never prompts. The approval
        // lands in this session's trust overlay, which the turn's executor
        // reads through the same registry.
        let trust_cancel = CancellationToken::new();
        let trust_authorizer = self.definition_trust_authorizer(
            &session_id,
            self.events_for(&session_id),
            trust_cancel,
            config.mode,
        );
        self.app
            .authorize_explicit_skill(
                &session_id,
                &content,
                config.mode,
                trust_authorizer.as_ref(),
            )
            .await
            .map_err(ClientError::Runtime)
            .map_err(refused)?;
        let cancel = self
            .stage_turn(
                &session_id,
                &content,
                true,
                attachment_image_refs(&attachments),
                &origin,
                seed_input_id,
            )
            .await
            .map_err(refused)?;
        if plaintext_secret_ack && !promoted {
            self.grant_seed_plaintext(&session_id, &content);
        }
        // CollaborationMode is the single source of turn profile:
        // goal → goal_mode / update_goal path; chat|plan → content turn.
        // Plan read_only is applied inside engine from session.collaboration.
        let session_for_revoke = session_id.clone();
        let accepted = if collaboration_routes_submit_to_goal(&config.collaboration)
            && attachments.is_empty()
            && origin == TranscriptOrigin::UserInput
        {
            self.spawn_goal_turn(session_id, content, cancel, config, model)
        } else {
            // The content entry preserves both provenance and attachments
            // while resolving the same session-owned Goal profile.
            self.spawn_turn(
                session_id,
                content,
                attachments,
                origin,
                cancel,
                config,
                model,
            )
        };
        let outcome = await_turn_acceptance(accepted).await;
        if outcome.is_err() {
            self.revoke_secret_refs(&session_for_revoke, &created);
        }
        outcome
    }

    /// Route an explicit resume command into the session's logical task.
    ///
    /// The command itself is the client's express request to resume; the
    /// runtime decides whether a task is really resumable. The user's words are
    /// not classified here — a continuation said in an ordinary message is
    /// read by the model and declared through the structured intent tool.
    async fn handle_resume_task(
        &self,
        session_id: SessionId,
        content: String,
        origin: Option<&CommandId>,
    ) -> Result<(), ClientError> {
        if let Some(reason) = self.app.bot_submission_blocker(&session_id).await {
            return Err(ClientError::Runtime(reason));
        }
        let content = self
            .prepare_secrets(&session_id, &content, &[], false)?
            .text;
        // Continuation intent is not enough: the runtime must also own a
        // resumable task. An explicitly cancelled task must never be silently
        // reopened, so it is told apart from the ordinary "nothing to resume".
        match self.continuation_state(&session_id).await? {
            ContinuationState::Resumable => {}
            ContinuationState::Cancelled => {
                // Refuse as a rejected submission, not a silent no-op: the
                // client optimistically went busy and showed the input, and it
                // must roll both back. A plain notification would leave it
                // waiting for a turn that never starts.
                return Err(ClientError::Rejected(
                    "该任务已被取消，无法继续；如需重新开始，请直接描述任务。".to_string(),
                ));
            }
            ContinuationState::NotResumable => {
                // Nothing to resume: the same text is a normal message.
                return self
                    .handle_submit_message(
                        session_id,
                        content,
                        Vec::new(),
                        origin,
                        None,
                        Vec::new(),
                        false,
                    )
                    .await;
            }
        }
        // The instruction is the user's own words. The original objective stays
        // the task's first user message and the resume path seeds the prior
        // plan/ledger, so what the user adds here is an addition and never a
        // replacement.
        tracing::info!(
            session = %session_id.as_str(),
            "explicit resume command re-enters the session's logical task"
        );
        self.resume_session_task(session_id, content).await
    }

    /// Re-enter the session's logical task with the user's own instruction.
    ///
    /// The caller has already decided that a resume is warranted; this is the
    /// mechanics every continuation path shares (staging, the model pinned on
    /// the session row, the resume turn).
    async fn resume_session_task(
        &self,
        session_id: SessionId,
        content: String,
    ) -> Result<(), ClientError> {
        let instruction = Message::user_input(content.clone());
        // Resuming runs the agent on the session's stored model. A session
        // without one has nothing to resume.
        let config = self.runtime_config(&session_id).await?;
        require_model(&config, &session_id)?;
        let axis_at_start = self
            .app
            .session_product_axes(&session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .as_str()
            .to_string();
        let cancel = self
            .stage_turn(
                &session_id,
                &content,
                false,
                Vec::new(),
                &TranscriptOrigin::UserInput,
                None,
            )
            .await?;
        // A resume continues the execution whose model is on the session row,
        // not the current default: a configuration reload must not silently
        // move an interrupted task onto another model. Name that model so the
        // live view reports what is actually running.
        if let Ok(db) = self.app.open_database().await
            && let Ok(Some(record)) = SessionRepository::new(&db).get(&session_id).await
            && let Some(model) = record.model.as_deref().and_then(ModelRef::parse)
        {
            self.active.note_model(&session_id, &model);
        }
        let accepted = self.spawn_resume_turn(session_id, instruction, cancel, axis_at_start);
        await_turn_acceptance(accepted).await
    }

    /// What an explicit resume command means for this session.
    ///
    /// The user chose the resume action in a client; the user's words are not
    /// classified here. The persisted terminal is the authority: an
    /// `interrupted` turn (user
    /// Esc, force-cancel) or a `failed` turn whose typed failure is a
    /// recoverable provider/network fault is resumable. A task the user
    /// explicitly cancelled is reported as such (a continuation must not
    /// reopen it); everything else — completed, blocked, non-recoverably
    /// failed — has simply nothing to resume. A fenced recovery interruption
    /// without TaskFinished can resume only its latest valid input after the
    /// recovery owner has released the task.
    async fn continuation_state(
        &self,
        session_id: &SessionId,
    ) -> Result<ContinuationState, ClientError> {
        if self.active.is_running(session_id) {
            return Ok(ContinuationState::NotResumable);
        }
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let Some(facts) = db
            .session_facts_for(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
        else {
            return Ok(ContinuationState::NotResumable);
        };
        // Only a genuinely later admitted turn supersedes a terminal. A late
        // TurnFinished for the same turn cannot reopen Cancelled/Completed.
        let newer_turn = facts.turns.last().is_some_and(|turn| {
            facts
                .terminal_turn_ordinal
                .is_some_and(|ordinal| turn.ordinal > ordinal)
        });
        // Owed work outranks the last terminal. A goal that is still running
        // says no window has finished the task, and the resume path re-enters
        // that goal by identity. This matters exactly when the terminal in
        // front of the user belongs to something else: after a blocked window
        // the question they asked ends as its own settled Chat turn, and a
        // `继续` after it is still about the goal's work.
        if let Ok(Some(task)) = stores.tasks.task_for_session(session_id).await {
            let running = stores
                .goals
                .for_task(&task)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
                .into_iter()
                .filter(|goal| goal.state == leveler_storage::GoalState::Running)
                .count();
            if running == 1 {
                return Ok(ContinuationState::Resumable);
            }
        }
        if let Some(row) = facts.terminal.as_ref().filter(|_| !newer_turn) {
            if row.schema_version > leveler_storage::EVENT_SCHEMA_VERSION {
                return Err(ClientError::Runtime(
                    "task terminal schema is newer than this reader".into(),
                ));
            }
            let event = leveler_engine::EngineEvent::from_payload(&row.payload)
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            let leveler_engine::EngineEvent::TaskFinished {
                outcome,
                failure,
                stop,
                ..
            } = event
            else {
                return Err(ClientError::Runtime(
                    "task_finished row carried a different event".into(),
                ));
            };
            if outcome == leveler_lifecycle::TaskOutcome::Cancelled {
                return Ok(ContinuationState::Cancelled);
            }
            if !task_outcome_is_resumable(&outcome, stop, failure.as_ref()) {
                return Ok(ContinuationState::NotResumable);
            }
        } else {
            let Some(turn) = facts.turns.last().filter(|turn| {
                turn.status == "interrupted" && matches!(turn.kind.as_str(), "user" | "chat")
            }) else {
                return Ok(ContinuationState::NotResumable);
            };
            // Recovery committed this input under fencing. Do not let legacy
            // resume's compatibility search skip a corrupt latest input and
            // quietly bind continuation to an unrelated older objective.
            let persisted = leveler_storage::TurnRepository::new(&db)
                .list_by_ids(session_id, std::slice::from_ref(&turn.id))
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
                .pop()
                .ok_or_else(|| {
                    ClientError::Runtime("recovered interrupted turn is missing".into())
                })?;
            let payload = persisted.payload.as_deref().ok_or_else(|| {
                ClientError::Runtime("recovered interrupted turn has no initiating payload".into())
            })?;
            leveler_engine::decode_turn_initiating_message_opt(payload)
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            let Some(task) = stores
                .tasks
                .task_for_session(session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
            else {
                return Ok(ContinuationState::NotResumable);
            };
            let Some(owner) = stores
                .ownership
                .current(&task)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
            else {
                return Ok(ContinuationState::NotResumable);
            };
            if owner.boot.is_some() || owner.runtime.is_some() {
                return Ok(ContinuationState::NotResumable);
            }
            // Eligibility is a read, not an ownership grant. The unchanged
            // stage/admission path must still win the current engine CAS.
        }
        // Resume rebuilds from the transcript; an empty one has nothing to
        // continue and would be refused by the engine anyway.
        let messages = MessageRepository::new(&db)
            .count(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        Ok(if messages > 0 {
            ContinuationState::Resumable
        } else {
            ContinuationState::NotResumable
        })
    }

    /// Drive `AgentEngine::resume` with the user's continuation message.
    ///
    /// The same plumbing as a goal turn — admission, approver/clarifier,
    /// steering, terminal publication — so cancelling, approving and resuming
    /// behave exactly as they do for any other turn. Only the harness entry
    /// point (`resume_with_instruction`) and what it seeds differ.
    fn spawn_resume_turn(
        &self,
        session_id: SessionId,
        instruction: Message,
        admission: crate::active_turns::TurnLease,
        axis_at_start: String,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        let app = self.app.clone();
        let client = self.clone();
        let events = self.events_for(&session_id);
        let active = self.active.clone();
        let repo = self.app.layout.repo_root.clone();
        let cancel = admission.cancellation();
        let approver = self.approver(&session_id, cancel.clone());
        let clarifier = self.clarifier(&session_id, cancel.clone());
        let steering = self.steering_for(&session_id, admission.steering());
        let trust_authorizer = self.definition_trust_authorizer(
            &session_id,
            events.clone(),
            cancel.clone(),
            self.app
                .live_permission_profile(session_id.as_str())
                .unwrap_or(PermissionProfile::Assisted),
        );
        // A committed `/model` choice reaches this turn at its next request
        // boundary; adoption and rejection are reported by the runtime.
        let model_switch = self.attach_model_switch_host(&admission, &session_id, &events);
        let (accepted_tx, accepted_rx) = oneshot::channel();

        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                emit_project_rules(&events, repo.as_deref());
                let terminal_active = active.clone();
                let terminal_admission = admission.clone();
                let terminal_events = events.clone();
                let mut bridge = EventBridge::new(events.clone())
                    .with_progress(active.clone(), session_id.clone())
                    .with_terminal_publisher(move |event| {
                        terminal_active.finish_with(&terminal_admission, || {
                            let _ = terminal_events.send(event);
                        });
                    });
                let accepted_tx = Arc::new(Mutex::new(Some(accepted_tx)));
                let observer_acceptance = accepted_tx.clone();
                let result = {
                    let mut observer = |event: leveler_engine::EngineEvent| {
                        steering.note_window(&event);
                        if matches!(event, leveler_engine::EngineEvent::TurnStarted { .. })
                            && let Some(tx) = observer_acceptance
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .take()
                        {
                            let _ = tx.send(Ok(()));
                            hit_after_turn_started_test_barrier();
                        }
                        bridge.forward(event);
                    };
                    app.resume_in_session_with_instruction(
                        &session_id,
                        instruction,
                        approver,
                        clarifier,
                        Some(steering.clone() as Arc<dyn leveler_agent::SteeringSource>),
                        admission.task_cancel(),
                        admission.turn_cancel(),
                        &mut observer,
                        cancel,
                        Some(trust_authorizer),
                        Some(model_switch.clone()),
                    )
                    .await
                };
                // `TurnStarted` is the only consumer of the acceptance
                // sender. Still holding it after the turn returned means the
                // turn never reached durable admission.
                let (started, mut deferred_rejection) = {
                    let mut slot = accepted_tx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match slot.take() {
                        Some(tx) => (false, Some((tx, turn_rejection(&result)))),
                        None => (true, None),
                    }
                };
                // A cancel is the user saying stop: pending text is not
                // delivered as a new turn. Every other ending owes the person
                // an answer to what they typed.
                let user_cancelled = matches!(
                    &result,
                    Err(crate::AppError::Agent(leveler_agent::AgentError::Cancelled))
                );
                if !bridge.terminal_published() {
                    active.finish_with(&admission, || {
                        let _ = events.send(turn_runtime_event(result));
                    });
                } else {
                    active.finish(&admission);
                }
                send_deferred_rejection(&mut deferred_rejection);
                // A resume that ends its goal for good also ends Goal mode.
                client
                    .publish_routes_after_turn(&session_id, &axis_at_start)
                    .await;
                // An explicit Goal declaration can outlive the window that
                // received it. Plain steers remain with their own lineage.
                if started && !user_cancelled {
                    client.deliver_pending_goal_declaration(&session_id).await;
                }
            });
        });
        accepted_rx
    }

    /// `/recap` (long-goal P3): cut a durable goal checkpoint and surface it
    /// as a Recap history item.
    ///
    /// This is NOT a transcript summary: the checkpoint projects
    /// authoritative facts through the engine's one canonical builder and is
    /// persisted before anything is shown. The semantic wording is attempted
    /// first with a hard timeout; any failure degrades to a structured-only
    /// checkpoint with a deterministic display — never a lost checkpoint,
    /// never "recap unavailable".
    fn spawn_recap(&self, session_id: SessionId, model: ModelRef) {
        let app = self.app.clone();
        let events = self.events_for(&session_id);
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                let result: Result<Option<leveler_client_protocol::UiGoalRecap>, String> = async {
                    let db = app.open_database().await.map_err(|e| e.to_string())?;
                    let stores = leveler_storage::EngineStores::from_database(&db);
                    let engine = app.task_engine(&db).map_err(|e| e.to_string())?;
                    // Recap only the exact Goal lineage named by the latest
                    // durable turn. A latest Chat or legacy ambiguous row must
                    // not fall back to an older goal in the session.
                    let Some(scope) = leveler_agent::coding::latest_session_goal_checkpoint_scope(
                        &stores,
                        &session_id,
                    )
                    .await
                    .map_err(|e| e.to_string())?
                    else {
                        return Ok(None);
                    };
                    let semantic = Self::recap_semantic(&app, &session_id, model.clone()).await;
                    let record = leveler_agent::coding::create_goal_checkpoint(
                        &engine,
                        &session_id,
                        &scope,
                        leveler_coding_workflow::CheckpointReason::Manual,
                        app.layout
                            .primary_workspace()
                            .map(leveler_agent::coding::GitWorkspace::new)
                            .as_ref()
                            .map(|workspace| {
                                workspace as &dyn leveler_agent::coding::WorkspaceFacts
                            }),
                        semantic,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    Ok(record.as_ref().map(crate::goal_recap::project_goal_recap))
                }
                .await;
                match result {
                    Ok(Some(recap)) => {
                        let _ = events.send(RuntimeEvent::GoalRecapCreated { recap });
                    }
                    Ok(None) => {
                        let _ = events.send(RuntimeEvent::Notification {
                            level: leveler_client_protocol::NotificationLevel::Info,
                            message: "当前会话没有可回顾的 Goal".to_string(),
                        });
                    }
                    Err(error) => {
                        let _ = events.send(RuntimeEvent::Notification {
                            level: leveler_client_protocol::NotificationLevel::Warning,
                            message: format!("阶段回顾失败：{error}"),
                        });
                    }
                }
            });
        });
    }

    /// Bounded, optional semantic wording for a manual recap. Grounded in the
    /// projected structured facts plus a short recent-transcript tail;
    /// reasoning never reaches this input (it is dropped at the stream
    /// boundary and never persisted). Every failure returns `None`.
    async fn recap_semantic(
        app: &Application,
        session_id: &SessionId,
        model: ModelRef,
    ) -> Option<leveler_agent::coding::SemanticRecap> {
        const RECAP_SEMANTIC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
        let work = async {
            let db = app.open_database().await.ok()?;
            let raw = leveler_engine::RawTranscript::load_lossy(&db, session_id)
                .await
                .ok()?;
            if raw.is_empty() {
                return None;
            }
            let tail: String = raw
                .messages
                .iter()
                .rev()
                .filter_map(|m| {
                    let text = m.text_content();
                    (!text.is_empty()).then_some(text)
                })
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n---\n");
            let tail: String = tail.chars().take(6_000).collect();
            let prompt = format!(
                "请基于下面的对话片段，用两行中文总结当前任务进展。\
                 第一行：当前阶段与已完成的内容（一句话）。\
                 第二行：以「下一步：」开头，说明接下来要做什么。\
                 只依据给出的内容，不要编造未发生的事实。\n\n{tail}"
            );
            let mut request =
                ModelRequest::new(model.clone(), vec![Message::text(Role::User, prompt)]);
            request.tool_choice = ToolChoice::None;
            request.max_output_tokens = Some(256);
            // A recap is a small bounded wording task, not coding work.
            request.reasoning_effort = Some(leveler_model::ReasoningEffort::Low);
            let started = std::time::Instant::now();
            let estimated_input = crate::observability::estimate_request_tokens(&request);
            let request_id = request.request_id.clone();
            let cancel = CancellationToken::new();
            // The inner deadline owns the provider call so a timeout cancels
            // it through the token and still records the attempt's ledger row
            // conservatively, instead of dropping the future mid-flight.
            let deadline = tokio::time::sleep(RECAP_SEMANTIC_TIMEOUT);
            tokio::pin!(deadline);
            let registry = app.registry();
            let outcome = tokio::select! {
                result = registry.generate(request, cancel.clone()) => result,
                () = &mut deadline => {
                    cancel.cancel();
                    Err(leveler_model::ModelError::cancelled())
                }
            };
            let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            crate::observability::record_auxiliary_call(
                app,
                &db,
                session_id,
                leveler_storage::ModelCallKind::SemanticRecap,
                &model.provider,
                &model.model,
                Some("low"),
                request_id.as_str(),
                &outcome,
                latency_ms,
                None,
                Some(estimated_input),
            )
            .await
            .ok()?;
            let resp = outcome.ok()?;
            let text = resp.message.text_content();
            let mut lines = text.lines().filter(|l| !l.trim().is_empty());
            let display = lines.next()?.trim().to_string();
            let next_action = lines.next().map(|l| {
                l.trim()
                    .trim_start_matches("下一步：")
                    .trim_start_matches("下一步:")
                    .trim()
                    .to_string()
            });
            Some(leveler_agent::coding::SemanticRecap {
                goal_summary: Some(text.trim().to_string()),
                display_summary: Some(display),
                next_action: next_action.filter(|s| !s.is_empty()),
            })
        };
        // The outer guard covers the DB/transcript reads; the provider call has
        // its own deadline inside `work` so it can record its ledger row.
        tokio::time::timeout(
            RECAP_SEMANTIC_TIMEOUT + std::time::Duration::from_secs(5),
            work,
        )
        .await
        .unwrap_or_default()
    }

    /// Answer one `/btw` question on the session's side thread.
    ///
    /// The side thread owns its own conversation (`BtwSession::history`) and
    /// its own cancel handle; it never takes the main turn's cancel token and
    /// never appends to `MessageRepository`. Each round re-reads the main
    /// transcript so a follow-up sees the main run's current state, while the
    /// side thread's own earlier turns carry the side conversation.
    fn spawn_btw(
        &self,
        session_id: SessionId,
        question: String,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) {
        let app = self.app.clone();
        let events = self.events_for(&session_id);
        // The session axes the read-only side surface is composed from. Read
        // before the side thread starts, so a later profile switch cannot make
        // the tool composition and the recorded turn disagree.
        let mode = config.mode;
        let sandbox = config.sandbox;
        let btw = self.btw.clone();

        // One answer at a time per side thread: a second question while one is
        // streaming would race the history append and the single "generating"
        // state. Refuse it visibly instead of interleaving two answers.
        let (cancel, history, btw_seq) = {
            let mut threads = btw
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let running = threads
                .get(&session_id)
                .and_then(|thread| thread.cancel.as_ref())
                .is_some_and(|token| !token.is_cancelled());
            if running {
                let _ = events.send(RuntimeEvent::Notification {
                    level: NotificationLevel::Warning,
                    message: "上一条旁问还在回答，先等它结束或按 Ctrl+C 停止".to_string(),
                });
                return;
            }
            let thread = threads.entry(session_id.clone()).or_default();
            thread.seq += 1;
            let btw_seq = thread.seq;
            let token = CancellationToken::new();
            thread.cancel = Some(token.clone());
            // `active_background_tasks` used to be logged here from
            // `try_active_ids_for_scope(..).unwrap_or(0)`: an unavailable lock
            // became "0 tasks", which reads as a fact but is not one. Unknown
            // is not zero, so the field is gone rather than made "more
            // accurate" with an extra await on the side-question path.
            tracing::info!(
                session = %session_id,
                btw_seq,
                history_messages = thread.history.len(),
                model = %model,
                "BTW_START"
            );
            (token, thread.history.clone(), btw_seq)
        };

        let handle = tokio::runtime::Handle::current();
        // Snapshot the live view and the admitted turn NOW, before the blocking
        // side thread starts: the observer describes the main task at the
        // moment it was asked, and copying here means the side thread never
        // locks or blocks the main turn.
        let live_view = self.live_views.view(&session_id);
        let turn = self
            .active
            .snapshots()
            .into_iter()
            .find(|turn| turn.session_id == session_id);
        let cwd = self
            .app
            .layout
            .primary_workspace()
            .map(|root| root.display().to_string());
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                let _ = events.send(RuntimeEvent::BtwStarted {
                    question: question.clone(),
                });

                let result: Result<String, String> = async {
                    let db = app.open_database().await.map_err(|e| e.to_string())?;
                    let profile = app
                        .registry()
                        .profile(&model)
                        .await
                        .map_err(|e| e.to_string())?;
                    app.validate_bot_session_thinking_for_model(&session_id, &model)
                        .await
                        .map_err(|e| e.to_string())?;
                    let overrides = app
                        .execution_overrides_for_session(Some(session_id.as_str()), Some(&model))
                        .await
                        .map_err(|e| e.to_string())?;
                    let policy = leveler_agent::coding::resolve_execution_policy(
                        &profile,
                        leveler_agent::coding::ExecutionRole::Main,
                        &leveler_agent::coding::TurnProfile::Chat {
                            continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
                            limits: leveler_agent::StepLimits::default(),
                        },
                        overrides.as_ref(),
                    );
                    // The main task's runtime projection: the same facts the
                    // Background Tasks page renders, bound by id, copied out
                    // without taking any lock the main turn could hold.
                    let runtime_context = {
                        let snapshots = app
                            .background_tasks()
                            .try_all_snapshots()
                            .await
                            .unwrap_or_default();
                        let background_tasks: Vec<crate::side_question::BackgroundTaskFact> =
                            snapshots
                                .into_iter()
                                .filter(|task| {
                                    task.owner_scope.as_deref() == Some(session_id.as_str())
                                })
                                .map(|task| {
                                    let command = if task.args.is_empty() {
                                        task.program.clone()
                                    } else {
                                        format!("{} {}", task.program, task.args.join(" "))
                                    };
                                    crate::side_question::BackgroundTaskFact {
                                        task_id: task.id,
                                        command: command.clone(),
                                        pid: task.pid,
                                        status: background_status_label(task.status),
                                        elapsed_ms: task.duration_ms,
                                        exit_code: task.exit_code,
                                        output_tail: truncate_tail(&task.log, 8 * 1024),
                                    }
                                })
                                .collect();
                        let running_task_ids: Vec<String> = background_tasks
                            .iter()
                            .filter(|task| task.status == "running" || task.status == "killing")
                            .map(|task| task.task_id.clone())
                            .collect();
                        let active_tool_names: Vec<String> = live_view
                            .active_tools
                            .iter()
                            .map(|tool| tool.name.clone())
                            .collect();
                        let wait_on = turn.as_ref().and_then(|_| {
                            crate::side_question::derive_wait(&running_task_ids, &active_tool_names)
                        });
                        let ctx = crate::side_question::SideQuestionContext {
                            session_id: session_id.as_str().to_string(),
                            cwd: cwd.clone(),
                            turn_elapsed_ms: turn.as_ref().map(|turn| turn.elapsed_ms),
                            turn_idle_ms: turn.as_ref().map(|turn| turn.idle_ms),
                            wait_on,
                            active_tools: live_view
                                .active_tools
                                .iter()
                                .map(|tool| crate::side_question::ActiveToolFact {
                                    name: tool.name.clone(),
                                    elapsed_ms: tool.elapsed_ms,
                                    output_tail: truncate_tail(&tool.output_tail, 4 * 1024),
                                })
                                .collect(),
                            background_tasks,
                        };
                        crate::side_question::render(&ctx)
                    };
                    // The live tails come from the process streams, not from a
                    // tool result that already passed the host sanitizer. This
                    // is a model request boundary of its own, so project it
                    // through the same session secret boundary.
                    let (runtime_context, found) =
                        leveler_core::sanitize_model_visible(&runtime_context);
                    if !found.is_empty() {
                        leveler_core::register_session_secrets(session_id.as_str(), &found);
                    }
                    let runtime_context = leveler_core::scrub_registered_secrets(
                        session_id.as_str(),
                        &runtime_context,
                    );
                    let question_message = side_question_message(&question, &runtime_context);
                    // The read-only tool surface the side question may use.
                    // Composed from the same owner as a normal turn, narrowed to
                    // the read-only role surface — `read` plus a role-capped
                    // `command`, no write tool and no harness control — so a
                    // side question cannot change the workspace or steer the
                    // main task. `None` when the model cannot call
                    // tools at all, which keeps the request unchanged for it.
                    //
                    // It is built BEFORE any pressure figure is taken: the
                    // projection must be of the request that is actually sent,
                    // and a tool-bearing request replays captured reasoning the
                    // way its route contract requires. Measuring a tool-less
                    // request instead would drop that reasoning from the wire
                    // (the provider validates it) and would understate both the
                    // fold decision and the recorded prompt size.
                    let side_caps = profile.effective_route_capabilities();
                    let side_reasoning_off = policy.thinking_disabled
                        && side_caps.thinking_off
                            == Some(leveler_model::ThinkingOffMode::EffortNone);
                    let side_tools = if side_caps.tool_calling_available(side_reasoning_off) {
                        Some(
                            app.side_question_tools(
                                &model,
                                mode,
                                sandbox,
                                Some(session_id.as_str()),
                            )
                            .await
                            .map_err(|e| format!("构建旁问只读工具失败: {e}"))?,
                        )
                    } else {
                        None
                    };
                    let tool_definitions = side_tools
                        .as_ref()
                        .map(|(registry, _)| registry.definitions())
                        .unwrap_or_default();
                    // A side question executes its read-only tools through the
                    // SAME ToolHost admission + execution pipeline a turn uses.
                    // The app never reaches `ToolRegistry::execute` directly, so
                    // the one execution boundary stays one boundary.
                    let side_executor = side_tools.as_ref().map(|(registry, tool_context)| {
                        leveler_agent::Executor::new(
                            app.registry(),
                            Arc::new(registry.clone()),
                            tool_context.clone(),
                            model.clone(),
                            1,
                        )
                        .with_approver(Arc::new(AutoApprove))
                    });
                    let route = app.registry().route_identity(&model);
                    let project = |messages: &[Message]| {
                        leveler_model::RequestProjection::project_for_route(
                            messages,
                            &tool_definitions,
                            policy.reasoning_replay,
                            policy.reasoning_retention,
                            route.as_ref(),
                        )
                    };
                    // Pressure includes the entire side conversation and the
                    // question, before choosing a snapshot or a summary.
                    let measure_main = |main: &[Message]| {
                        let mut complete = main.to_vec();
                        complete.extend(history.iter().cloned());
                        complete.push(question_message.clone());
                        project(&complete).estimated_tokens()
                    };
                    let raw = leveler_engine::RawTranscript::load_strict(
                        &db,
                        &session_id,
                        "side question",
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let log = leveler_engine::EventLog::new(&db, session_id.clone());
                    let threshold = u64::from(policy.context_policy.pressure_threshold);
                    let context = raw
                        .assemble_unfolded_measured(&log, threshold, &measure_main)
                        .await
                        .map_err(|e| e.to_string())?;
                    let mut messages = context.prior;
                    messages.extend(history);
                    messages.push(question_message);
                    let mut projection = project(&messages);
                    if policy.context_policy.folding_enabled()
                        && projection.estimated_tokens() > threshold
                    {
                        let retention = policy.context_policy.retention;
                        let (summary_effort, summary_thinking_disabled) =
                            leveler_agent::coding::policy::compaction_reasoning(
                                policy.reasoning_effort,
                                policy.thinking_disabled,
                            );
                        let mut summary_request = leveler_coding_context::summary_request(
                            app.registry().as_ref(),
                            &model,
                            summary_effort,
                            &messages,
                            retention.keep_recent_messages,
                            retention.keep_recent_tokens,
                            policy.max_output_tokens,
                            None,
                        )
                        .await
                        .ok_or("旁问上下文超过预算，无法生成有效摘要；原历史已保留")?;
                        if summary_thinking_disabled {
                            summary_request.thinking_disabled = true;
                            summary_request.reasoning_effort = None;
                        }
                        let summary_input = summary_request
                            .projection
                            .as_ref()
                            .map(|p| p.estimated_tokens())
                            .unwrap_or_default();
                        let window = u64::from(policy.context_policy.context_window);
                        if window > 0
                            && summary_input
                                .saturating_add(u64::from(
                                    summary_request.max_output_tokens.unwrap_or(0),
                                ))
                                .saturating_add(u64::from(policy.context_policy.safety_margin))
                                > window
                        {
                            return Err("旁问摘要请求超过模型窗口；原历史已保留".into());
                        }
                        let summary_effort = summary_request.reasoning_effort.map(|e| e.as_wire());
                        let summary_request_id = summary_request.request_id.clone();
                        let started = std::time::Instant::now();
                        let outcome = app
                            .registry()
                            .generate(summary_request, cancel.clone())
                            .await;
                        let latency_ms =
                            started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                        crate::observability::record_auxiliary_call(
                            &app,
                            &db,
                            &session_id,
                            leveler_storage::ModelCallKind::Compaction,
                            &model.provider,
                            &model.model,
                            summary_effort,
                            summary_request_id.as_str(),
                            &outcome,
                            latency_ms,
                            None,
                            Some(summary_input),
                        )
                        .await
                        .map_err(|e| format!("记录旁问摘要请求失败: {e}"))?;
                        let response = outcome.map_err(|e| e.to_string())?;
                        let summary = leveler_context::accepted_summary(&response)
                            .ok_or("旁问摘要未正常完成；原历史已保留")?;
                        messages = leveler_coding_context::compact_messages(
                            &messages,
                            retention.keep_recent_messages,
                            retention.keep_recent_tokens,
                            Some(&summary),
                            Some(question.as_str()),
                        );
                        projection = project(&messages);
                        if projection.estimated_tokens() > threshold {
                            return Err("旁问摘要后仍超过上下文预算；原历史已保留".into());
                        }
                    }
                    // A bounded loop: a side question may look things up, but it
                    // is not an open-ended main turn. One step is one model
                    // request plus the read-only calls it asked for; the
                    // exchange lives only in this local `messages` vector.
                    const MAX_SIDE_QUESTION_STEPS: usize = 12;
                    let mut answer = String::new();
                    for step in 0..MAX_SIDE_QUESTION_STEPS {
                        let projection = project(&messages);
                        let estimated_input = projection.estimated_tokens();
                        let mut request = ModelRequest::new(model.clone(), messages.clone());
                        request.tools = tool_definitions.clone();
                        request.tool_choice = if tool_definitions.is_empty() {
                            ToolChoice::None
                        } else {
                            ToolChoice::Auto
                        };
                        let output_budget = policy
                            .context_policy
                            .effective_output_budget(estimated_input)
                            .map(|budget| budget.min(policy.max_output_tokens))
                            .map_err(|shortfall| {
                                format!(
                                    "旁问上下文已无有效输出空间（剩余 {}，最低 {}）；原历史已保留",
                                    shortfall.remaining_after_safety,
                                    shortfall.minimum_output_tokens
                                )
                            })?;
                        request.max_output_tokens = Some(output_budget);
                        request.reasoning_effort = policy.reasoning_effort;
                        request.thinking_disabled = policy.thinking_disabled;
                        request.projection = Some(projection);
                        let request_id = request.request_id.to_string();
                        tracing::info!(
                            session = %session_id,
                            btw_seq,
                            step,
                            request_id = %request_id,
                            message_count = messages.len(),
                            estimated_input_tokens = estimated_input,
                            provider = %model.provider,
                            model = %model.model,
                            "BTW_MODEL_DISPATCH"
                        );
                        let started = std::time::Instant::now();
                        let outcome = app.registry().generate(request, cancel.clone()).await;
                        let latency_ms =
                            started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                        tracing::info!(
                            session = %session_id,
                            btw_seq,
                            step,
                            request_id = %request_id,
                            elapsed_ms = latency_ms,
                            outcome = if outcome.is_ok() { "ok" } else { "error" },
                            delivery_state = ?outcome.as_ref().err().map(|e| e.delivery_state),
                            error_kind = ?outcome.as_ref().err().map(|e| e.kind),
                            "BTW_MODEL_RETURN"
                        );
                        crate::observability::record_auxiliary_call(
                            &app,
                            &db,
                            &session_id,
                            leveler_storage::ModelCallKind::SideQuestion,
                            &model.provider,
                            &model.model,
                            policy.reasoning_effort.map(|e| e.as_wire()),
                            &request_id,
                            &outcome,
                            latency_ms,
                            None,
                            Some(estimated_input),
                        )
                        .await
                        .map_err(|e| format!("记录模型请求失败: {e}"))?;
                        let resp = outcome.map_err(|e| e.to_string())?;
                        let calls: Vec<leveler_model::ToolCall> = resp
                            .message
                            .content
                            .iter()
                            .filter_map(|part| match part {
                                ContentPart::ToolCall { call } => Some(call.clone()),
                                _ => None,
                            })
                            .collect();
                        // No call to run (or the last permitted step): the text
                        // is the answer. A final step that still asks for tools
                        // returns its text rather than leaving an unanswered
                        // exchange; nothing is sent after this point.
                        if calls.is_empty() || step + 1 == MAX_SIDE_QUESTION_STEPS {
                            answer = resp.message.text_content();
                            break;
                        }
                        messages.push(resp.message);
                        let (_registry, tool_context) = side_tools
                            .as_ref()
                            .expect("a tool call implies the side surface exists");
                        let executor = side_executor
                            .as_ref()
                            .expect("a tool call implies the side surface exists");
                        let mut parts = Vec::with_capacity(calls.len());
                        for call in calls {
                            tracing::info!(
                                session = %session_id,
                                btw_seq,
                                step,
                                tool = %call.name,
                                call_id = %call.id,
                                "BTW_TOOL_START"
                            );
                            let tool_started = std::time::Instant::now();
                            // The side thread's own activity, carried on the
                            // side thread's own events. The main turn's
                            // `ToolCall*` events stay the main transcript's;
                            // a side question never reaches it.
                            let _ = events.send(RuntimeEvent::BtwToolStarted {
                                call_id: call.id.clone(),
                                tool: call.name.clone(),
                            });
                            let (content, is_error) = match executor
                                .run_read_only_call(call.clone(), tool_context.clone(), &cancel)
                                .await
                            {
                                Ok(outcome) => outcome,
                                Err(error) => {
                                    (format!("tool `{}` failed: {error}", call.name), true)
                                }
                            };
                            parts.push(ContentPart::ToolResult {
                                result: leveler_model::ToolResultContent {
                                    call_id: call.id.clone(),
                                    content,
                                    is_error,
                                },
                            });
                            let elapsed_ms = tool_started.elapsed().as_millis() as u64;
                            tracing::info!(
                                session = %session_id,
                                btw_seq,
                                step,
                                call_id = %call.id,
                                elapsed_ms,
                                is_error,
                                "BTW_TOOL_END"
                            );
                            // Sent on BOTH outcomes, including an admit or
                            // execution error: a terminal side state must not
                            // leave the tool rendered as still running.
                            let _ = events.send(RuntimeEvent::BtwToolFinished {
                                call_id: call.id.clone(),
                                tool: call.name.clone(),
                                is_error,
                                elapsed_ms,
                            });
                        }
                        messages.push(Message::from_parts(Role::Tool, parts, None));
                    }
                    Ok(answer)
                }
                .await;

                let (event, record) = match result {
                    Ok(text) => {
                        if !text.is_empty() {
                            let receivers = events
                                .send(RuntimeEvent::BtwTextDelta {
                                    delta: text.clone(),
                                })
                                .unwrap_or(0);
                            tracing::info!(
                                session = %session_id,
                                btw_seq,
                                event = "BtwTextDelta",
                                bytes = text.len(),
                                receivers,
                                "BTW_EVENT_SEND"
                            );
                        }
                        // A fulfilled answer joins the side thread's own history
                        // so the next question can reference it.
                        (RuntimeEvent::BtwCompleted, Some(text))
                    }
                    // Cancelled: the user stopped it. Anyone could have stopped
                    // it, so this path reports the truth instead of calling it a
                    // completion or a failure.
                    Err(_) if cancel.is_cancelled() => (RuntimeEvent::BtwCancelled, None),
                    Err(error) => (RuntimeEvent::BtwFailed { error }, None),
                };
                {
                    let mut threads = btw
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let thread = threads.entry(session_id.clone()).or_default();
                    thread.cancel = None;
                    if let Some(text) = record {
                        thread.history.push(Message::user_input(question.clone()));
                        if !text.is_empty() {
                            thread.history.push(Message::text(Role::Assistant, text));
                        }
                    }
                }
                let event_name = match &event {
                    RuntimeEvent::BtwCompleted => "BtwCompleted",
                    RuntimeEvent::BtwCancelled => "BtwCancelled",
                    RuntimeEvent::BtwFailed { .. } => "BtwFailed",
                    _ => "other",
                };
                let delivered = events.send(event).unwrap_or(0);
                tracing::info!(
                    session = %session_id,
                    btw_seq,
                    event = event_name,
                    receivers = delivered,
                    "BTW_EVENT_SEND"
                );
            });
        });
    }

    /// Stop a session's in-flight `/btw` answer. Idempotent and scoped to the
    /// side thread: it can never touch a main turn.
    fn cancel_btw(&self, session_id: &SessionId) {
        let token = self
            .btw
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|thread| thread.cancel.clone());
        if let Some(token) = token {
            token.cancel();
        }
    }

    /// Drop a session's side thread, stopping any in-flight answer. Used when
    /// the main conversation it observed is replaced (clear / checkpoint
    /// restore), so a follow-up cannot reference turns that no longer exist.
    fn drop_btw_thread(&self, session_id: &SessionId) {
        let thread = self
            .btw
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        if let Some(token) = thread.and_then(|thread| thread.cancel) {
            token.cancel();
        }
    }

    fn spawn_content_turn(
        &self,
        session_id: SessionId,
        parts: Vec<ContentPart>,
        origin: TranscriptOrigin,
        admission: crate::active_turns::TurnLease,
        config: SessionRuntimeConfig,
        model: ModelRef,
    ) -> oneshot::Receiver<Result<(), ClientError>> {
        let app = self.app.clone();
        let client = self.clone();
        let events = self.events_for(&session_id);
        let active = self.active.clone();
        self.active.note_model(&session_id, &model);
        let mode = config.mode;
        let sandbox = config.sandbox;
        let axis_at_start = config.collaboration.clone();
        let repo = self.app.layout.repo_root.clone();
        let cancel = admission.cancellation();
        let approver = self.approver(&session_id, cancel.clone());
        let clarifier = self.clarifier(&session_id, cancel.clone());
        // Steers and per-child cancels reach this chat turn through the same
        // source the goal turn uses.
        let steering = self.steering_for(&session_id, admission.steering());
        let trust_authorizer =
            self.definition_trust_authorizer(&session_id, events.clone(), cancel.clone(), mode);
        let (accepted_tx, accepted_rx) = oneshot::channel();

        // A committed `/model` choice reaches this turn at its next request
        // boundary; adoption and rejection are reported by the runtime.
        let model_switch = self.attach_model_switch_host(&admission, &session_id, &events);
        // The runtime's observer is `&mut dyn FnMut`, so the turn future is not
        // `Send` and cannot be `tokio::spawn`ed. Drive it on a blocking thread
        // with the current runtime handle — provider/DB clients stay on their
        // home runtime.
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                emit_project_rules(&events, repo.as_deref());
                let accepted_tx = Arc::new(Mutex::new(Some(accepted_tx)));
                let mut first_window = true;
                let mut deferred_rejection: Option<(
                    oneshot::Sender<Result<(), ClientError>>,
                    ClientError,
                )> = None;
                let mut started = false;
                let mut user_cancelled = false;
                let mut parts = Some(parts);
                let mut recovery_context: Option<leveler_agent::coding::GoalRecoveryContext> = None;
                let mut recovery_attempts: u32 = 0;
                // Consecutive yielded windows that executed no work at all.
                // Same bound as the Goal loop: a model that always yields
                // must not keep opening empty windows.
                let mut windows_without_work: u32 = 0;
                loop {
                    // Each window owns its bridge and terminal slot: an
                    // intermediate failure is durable but not this logical
                    // turn's outcome when the runtime recovers it.
                    let terminal: Arc<Mutex<Option<RuntimeEvent>>> = Arc::new(Mutex::new(None));
                    let mut bridge = EventBridge::new(events.clone())
                        .with_progress(active.clone(), session_id.clone())
                        .with_terminal_publisher({
                            let terminal = terminal.clone();
                            move |event| {
                                *terminal
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Some(event);
                            }
                        });
                    let observer_acceptance = accepted_tx.clone();
                    // Whether THIS window executed anything that can justify
                    // opening another one. A continuation that only declares
                    // `update_goal(yield)` again has nothing new to carry.
                    let mut window_executed_work = false;
                    let result = {
                        let mut observer = |event: leveler_engine::EngineEvent| {
                            if let leveler_engine::EngineEvent::ToolCallStarted {
                                name,
                                agent_id,
                                ..
                            } = &event
                                && agent_id.is_none()
                                && name != leveler_agent::UPDATE_GOAL_TOOL
                            {
                                window_executed_work = true;
                            }
                            steering.note_window(&event);
                            if matches!(event, leveler_engine::EngineEvent::TurnStarted { .. }) {
                                client.publish_turn_running(session_id.clone(), events.clone());
                                if let Some(tx) = observer_acceptance
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .take()
                                {
                                    let _ = tx.send(Ok(()));
                                    hit_after_turn_started_test_barrier();
                                }
                            }
                            bridge.forward(event);
                        };
                        if first_window {
                            app.run_in_session_with_content(
                                &session_id,
                                &model,
                                mode,
                                parts.take().unwrap_or_default(),
                                origin.clone(),
                                approver.clone(),
                                clarifier.clone(),
                                sandbox,
                                Some(steering.clone() as Arc<dyn leveler_agent::SteeringSource>),
                                admission.task_cancel(),
                                admission.turn_cancel(),
                                &mut observer,
                                cancel.clone(),
                                Some(trust_authorizer.clone()),
                                Some(model_switch.clone()),
                            )
                            .await
                        } else {
                            app.resume_in_session_continuation(
                                &session_id,
                                approver.clone(),
                                clarifier.clone(),
                                Some(steering.clone() as Arc<dyn leveler_agent::SteeringSource>),
                                admission.task_cancel(),
                                admission.turn_cancel(),
                                recovery_context.take(),
                                &mut observer,
                                cancel.clone(),
                                Some(trust_authorizer.clone()),
                                Some(model_switch.clone()),
                            )
                            .await
                        }
                    };
                    if first_window {
                        first_window = false;
                        // `TurnStarted` is the only consumer of the acceptance
                        // sender. Still holding it after the turn returned
                        // means the turn never reached durable admission.
                        started = {
                            let mut slot = accepted_tx
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            match slot.take() {
                                Some(tx) => {
                                    deferred_rejection = Some((tx, turn_rejection(&result)));
                                    false
                                }
                                None => true,
                            }
                        };
                    }
                    let terminal = terminal
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    // A cancel is the user saying stop: pending text is not
                    // delivered as a new turn. Every other ending owes the
                    // person an answer to what they typed.
                    user_cancelled = user_cancelled
                        || matches!(
                            &result,
                            Err(crate::AppError::Agent(leveler_agent::AgentError::Cancelled))
                        );
                    if matches!(&result, Err(crate::AppError::GoalSettled(_))) {
                        active.finish(&admission);
                        break;
                    }
                    // A Chat turn that bound a goal can end its WINDOW through
                    // `update_goal(yield)` while the goal still owes work. The
                    // durable contract is the same as the Goal loop's: the
                    // window terminal is published now, and the runtime — not
                    // the user — opens the next window for the same goal.
                    let yielded = matches!(
                        &result,
                        Ok(outcome) if outcome.stop_reason == leveler_agent::StopReason::Yielded
                    );
                    if yielded && started {
                        if let Some(event) = terminal {
                            let _ = events.send(event);
                        }
                        if admission
                            .task_cancel()
                            .load(std::sync::atomic::Ordering::SeqCst)
                        {
                            // The user ended the LOGICAL task between windows.
                            match app.cancel_task(&session_id).await {
                                Ok(Some(event)) => {
                                    let projection_events = events.clone();
                                    active.finish_with(&admission, || {
                                        let mut cancel_bridge = EventBridge::new(projection_events);
                                        cancel_bridge.forward(event);
                                    });
                                }
                                Ok(None) => {
                                    active.finish(&admission);
                                }
                                Err(error) => {
                                    active.finish_with(&admission, || {
                                        let _ = events.send(RuntimeEvent::Notification {
                                            level: NotificationLevel::Error,
                                            message: format!("任务取消失败：{error}"),
                                        });
                                    });
                                }
                            }
                            user_cancelled = true;
                            break;
                        }
                        if cancel.is_cancelled() {
                            // Esc ended the turn after its window had already
                            // yielded. The goal keeps its resumable truth.
                            user_cancelled = true;
                            active.finish(&admission);
                            break;
                        }
                        if window_executed_work {
                            windows_without_work = 0;
                        } else {
                            windows_without_work = windows_without_work.saturating_add(1);
                        }
                        if windows_without_work >= MAX_GOAL_WINDOWS_WITHOUT_WORK {
                            let _ = events.send(RuntimeEvent::GoalContinuationStopped {
                                consecutive_windows_without_work: windows_without_work,
                            });
                            active.finish(&admission);
                            break;
                        }
                        continue;
                    }
                    // A Chat turn can have bound a goal mid-flight. A
                    // transient provider failure then leaves that goal owed:
                    // continue it, bounded, without a fabricated user input.
                    if started
                        && !cancel.is_cancelled()
                        && !admission
                            .task_cancel()
                            .load(std::sync::atomic::Ordering::SeqCst)
                        && recovery_attempts < MAX_GOAL_RECOVERY_ATTEMPTS
                        && let Err(crate::AppError::Model(error)) = &result
                        && leveler_agent::coding::task_outcome_is_resumable(
                            leveler_lifecycle::TaskOutcome::Failed,
                            None,
                            Some(error),
                        )
                    {
                        match app.goal_accepts_automatic_recovery(&session_id).await {
                            Ok(true) => {
                                recovery_attempts = recovery_attempts.saturating_add(1);
                                let attempt = recovery_attempts;
                                let _ = events.send(RuntimeEvent::GoalRecovery {
                                    attempt,
                                    max_attempts: MAX_GOAL_RECOVERY_ATTEMPTS,
                                });
                                recovery_context =
                                    Some(leveler_agent::coding::GoalRecoveryContext {
                                        attempt,
                                        max_attempts: MAX_GOAL_RECOVERY_ATTEMPTS,
                                        failure: error.clone(),
                                    });
                                continue;
                            }
                            Ok(false) => {}
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "goal recovery eligibility could not be read; the failure is \
                                     published instead"
                                );
                            }
                        }
                    }
                    // TaskFinished is the normal path's one terminal authority.
                    active.finish_with(&admission, || match terminal {
                        Some(event) => {
                            let _ = events.send(event);
                        }
                        None => {
                            let _ = events.send(turn_runtime_event(result));
                        }
                    });
                    send_deferred_rejection(&mut deferred_rejection);
                    break;
                }
                // A turn can end the session's Goal route (a final goal
                // terminal, or a `commit_task` goal that has now settled).
                // Clients display the row, so the new axis is published while
                // the turn that committed it is still the only writer.
                client
                    .publish_routes_after_turn(&session_id, &axis_at_start)
                    .await;
                // An explicit Goal declaration can outlive the window that
                // received it. Plain steers remain with their own lineage.
                if started && !user_cancelled {
                    client.deliver_pending_goal_declaration(&session_id).await;
                }
            });
        });
        accepted_rx
    }
    /// Restore a checkpoint: roll back the transcript, task epoch, and (git)
    /// workspace to the checkpoint, surfacing any partial-failure honestly.
    async fn handle_restore_checkpoint(
        &self,
        session_id: SessionId,
        checkpoint_id: CheckpointId,
    ) -> Result<(), ClientError> {
        let admission = self.admit_context_op(&session_id, "恢复检查点")?;
        let result = self.restore_checkpoint(&session_id, &checkpoint_id).await;
        self.active.finish(&admission);
        if let Err(error) = result {
            self.notify_error(&session_id, error);
        }
        Ok(())
    }

    async fn restore_checkpoint(
        &self,
        session_id: &SessionId,
        checkpoint_id: &CheckpointId,
    ) -> Result<(), String> {
        let Some(checkpoint) = self.checkpoints.get(session_id, checkpoint_id) else {
            return Err("未找到该检查点（可能已被清空、压缩或更早的回滚移除）".into());
        };
        let workspace = checkpoint
            .workspace
            .as_ref()
            .map(|_| self.app.layout.require_workspace())
            .transpose()
            .map_err(|error| format!("恢复检查点失败: {error}"))?;
        let ordinal = checkpoint.view.ordinal;
        let commit = async {
            let db = self.app.open_database().await?;
            let mut events = vec![
                leveler_engine::EngineEvent::CheckpointRestored {
                    checkpoint_id: checkpoint_id.clone(),
                    through_sequence: checkpoint.event_cursor,
                }
                .to_row()?,
            ];
            events.extend(epoch_event_rows(Vec::new(), u64::from(ordinal))?);
            db.restore_context_epoch(
                session_id,
                ordinal,
                checkpoint.event_cursor,
                &events,
                leveler_core::now(),
            )
            .await?;
            Ok::<_, anyhow::Error>(())
        };
        commit
            .await
            .map_err(|error| format!("恢复检查点失败: {error}"))?;

        self.checkpoints
            .prune_after_restore(session_id, checkpoint_id);
        self.auxiliary_assists.cancel(session_id);
        self.drop_btw_thread(session_id);
        self.live_views.clear(session_id);
        // The restored transcript is a different prefix: both the provider
        // anchor and the soft-fold retry point describe the old one.
        self.app.reset_context_measurements(session_id.as_str());
        let events = self.events_for(session_id);

        // The conversation cut has committed. Report any independent workspace
        // failure, and publish the committed conversation in either case.
        let workspace_result = match (workspace, checkpoint.workspace) {
            (Some(workspace), Some(snapshot)) => {
                match leveler_execution::WorkspaceSnapshot::restore(workspace, &snapshot).await {
                    Ok(()) => {
                        let _ = events.send(match compute_diff(workspace, true) {
                            Ok(diff) => RuntimeEvent::DiffUpdated {
                                query_id: None,
                                diff,
                            },
                            Err(error) => RuntimeEvent::DiffFailed {
                                query_id: None,
                                message: error.to_string(),
                            },
                        });
                        Ok(format!(
                            "已回退到检查点 #{ordinal} · 对话与工作区已回到该处"
                        ))
                    }
                    Err(error) => Err(format!("对话已回滚,但工作区文件回滚失败: {error}")),
                }
            }
            _ => Ok(format!(
                "已回退到检查点 #{ordinal} · 对话已回退;工作区非 git 仓库,文件未回滚"
            )),
        };
        match self.snapshot(session_id).await {
            Ok(session) => {
                let _ = events.send(RuntimeEvent::SessionOpened { session });
            }
            Err(error) => {
                let workspace_error = workspace_result
                    .as_ref()
                    .err()
                    .map(|message| format!("{message}。"))
                    .unwrap_or_default();
                return Err(format!(
                    "{workspace_error}对话已回滚,但无法刷新会话: {error}"
                ));
            }
        }
        self.notify_info(session_id, workspace_result?);
        Ok(())
    }
    /// Compact the session's context off the request path, owning the
    /// session so Submit/clear/restore cannot race the transcript rewrite.
    async fn handle_compact_context(&self, session_id: SessionId) -> Result<(), ClientError> {
        // Own the session while compact runs so Submit/clear/restore
        // cannot race the transcript rewrite.
        let admission = self.admit_context_op(&session_id, "压缩上下文")?;
        let cancel = admission.cancellation();
        let app = self.app.clone();
        let events = self.events_for(&session_id);
        let config = match self.runtime_config(&session_id).await {
            Ok(config) => config,
            Err(error) => {
                self.active.finish(&admission);
                // Surface the same way as in-flight compact failures.
                let _ = events.send(RuntimeEvent::TurnFailed {
                    error: format!("压缩失败：{error}"),
                    failure: None,
                    recovery: None,
                });
                self.notify_error(&session_id, format!("压缩失败：{error}"));
                return Ok(());
            }
        };
        // Compaction summarizes through a model. A deterministic-only session
        // has none, and the failure is the same surfaced shape.
        let model = match require_model(&config, &session_id) {
            Ok(model) => model,
            Err(error) => {
                self.active.finish(&admission);
                let _ = events.send(RuntimeEvent::TurnFailed {
                    error: format!("压缩失败：{error}"),
                    failure: None,
                    recovery: None,
                });
                self.notify_error(&session_id, format!("压缩失败：{error}"));
                return Ok(());
            }
        };
        let active = self.active.clone();
        let checkpoints = self.checkpoints.clone();
        let live_views = self.live_views.clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                let rewrote =
                    compact_conversation(&app, &events, &live_views, &model, &session_id, cancel)
                        .await;
                // Only wipe checkpoints when the transcript was actually
                // replaced — a short/no-op compact must keep them.
                if rewrote {
                    checkpoints.drop_session(&session_id);
                    app.reset_context_measurements(session_id.as_str());
                }
                active.finish(&admission);
            });
        });
        Ok(())
    }
    /// Clear the conversation: drop stored messages and reset task epoch,
    /// surfacing a DB failure rather than showing a false-empty transcript.
    async fn handle_clear_conversation(&self, session_id: SessionId) -> Result<(), ClientError> {
        let admission = self.admit_context_op(&session_id, "清空会话")?;
        // Drop all stored messages so the next turn starts fresh. A DB
        // failure must be surfaced — silently keeping the history while
        // the UI shows an empty conversation is a lie.
        match self.truncate_messages(&session_id, 0).await {
            Ok(()) => {
                if let Err(error) = self.reset_task_epoch(&session_id).await {
                    self.notify_error(
                        &session_id,
                        format!("会话已清空,但任务状态重置失败: {error}"),
                    );
                }
                self.live_views.clear(&session_id);
                self.drop_session_checkpoints(&session_id);
                self.drop_btw_thread(&session_id);
                self.app.reset_context_measurements(session_id.as_str());
                if let Ok(session) = self.snapshot(&session_id).await {
                    let _ = self
                        .events_for(&session_id)
                        .send(RuntimeEvent::SessionOpened { session });
                }
            }
            Err(error) => self.notify_error(&session_id, format!("清空会话失败: {error}")),
        }
        self.active.finish(&admission);
        Ok(())
    }
    // The import result is asynchronous; carry this envelope's immutable
    // identity into the worker rather than keeping a shared current-command id.
    //
    // Ownership is durable BEFORE the ref is announced. A client that receives
    // an attachment may submit it immediately; a broadcast that raced ahead of
    // the ownership row would make this session's own import look foreign.
    async fn import_attachment_data(
        &self,
        session_id: SessionId,
        name: String,
        data_base64: String,
        command_id: Option<CommandId>,
    ) -> Result<(), ClientError> {
        let media_root = self.media_root.clone();
        let events = self.events_for(&session_id);
        let worker_name = name.clone();
        let imported = tokio::task::spawn_blocking(move || {
            let store = MediaStore::new(&media_root);
            match store.import_base64(&data_base64) {
                Ok(stored) => Ok(AttachmentRef {
                    id: AttachmentId::new(leveler_core::new_uuid_string()),
                    kind: AttachmentKind::Image,
                    name: worker_name,
                    mime_type: stored.mime_type,
                    size_bytes: stored.size_bytes,
                    sha256: stored.sha256,
                    width: Some(stored.width),
                    height: Some(stored.height),
                    source_path: None,
                    preview_path: Some(stored.path.to_string_lossy().into_owned()),
                }),
                Err(MediaError::Unsupported(_)) => {
                    let mime = mime_from_name(&worker_name);
                    match store.put_base64(&data_base64, &mime) {
                        Ok((sha256, size_bytes)) => Ok(AttachmentRef {
                            id: AttachmentId::new(leveler_core::new_uuid_string()),
                            kind: kind_from_mime(&mime),
                            name: worker_name,
                            mime_type: mime,
                            size_bytes,
                            sha256,
                            width: None,
                            height: None,
                            source_path: None,
                            preview_path: None,
                        }),
                        Err(error) => Err(error.to_string()),
                    }
                }
                Err(error) => Err(error.to_string()),
            }
        })
        .await
        .map_err(|error| ClientError::Runtime(format!("附件导入任务失败: {error}")))?;
        self.publish_imported_attachment(session_id, imported, command_id, events)
            .await
    }

    /// Record ownership, then announce (or fail) one imported attachment.
    async fn publish_imported_attachment(
        &self,
        session_id: SessionId,
        imported: Result<AttachmentRef, String>,
        command_id: Option<CommandId>,
        events: crate::event_bridge::RuntimeEventSender,
    ) -> Result<(), ClientError> {
        let attachment = match imported {
            Ok(attachment) => attachment,
            Err(error) => {
                let _ = events.send(RuntimeEvent::AttachmentProcessingFailed { error, command_id });
                return Ok(());
            }
        };
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        if let Err(error) = leveler_storage::SessionMediaRepository::new(&db)
            .record(&session_id, &attachment.sha256, leveler_core::now())
            .await
        {
            let _ = events.send(RuntimeEvent::AttachmentProcessingFailed {
                error: format!("附件归属保存失败: {error}"),
                command_id,
            });
            return Ok(());
        }
        // The ownership row is durable; the announcement is not. A client that
        // never saw this event still owns a resumable import (and a retry of
        // the same bytes finds the same object).
        leveler_core::test_crash::point("after_attachment_ownership_recorded");
        let _ = events.send(RuntimeEvent::AttachmentAdded {
            attachment,
            command_id,
        });
        Ok(())
    }
}

impl InProcessRuntimeClient {
    // A status read must never hydrate a session, register a subscriber or
    // resume an answered clarification as opening a snapshot can do.
    async fn read_local_task_statuses(
        &self,
        ids: &[SessionId],
    ) -> Result<
        Vec<(SessionId, leveler_client_protocol::UiTaskStatus)>,
        (leveler_client_protocol::UiGlobalTaskSourceErrorKind, String),
    > {
        use leveler_client_protocol::UiGlobalTaskSourceErrorKind;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let db = Database::connect_read_only(&self.app.layout.database_path())
            .await
            .map_err(|error| (UiGlobalTaskSourceErrorKind::Storage, error.to_string()))?;
        let probe = crate::runtime_boot::StateDirBootLiveness::new(&self.app.layout.state_dir);
        // Use one summary snapshot for the batch instead of probing the
        // schema and re-reading directory facts once per row.
        let facts = if let [id] = ids {
            db.session_facts_for(id)
                .await
                .map(|row| row.into_iter().collect())
        } else {
            db.session_facts(true).await
        }
        .map_err(|error| (UiGlobalTaskSourceErrorKind::Storage, error.to_string()))?;
        let mut by_id: HashMap<_, _> = facts
            .into_iter()
            .map(|row| (row.session.id.clone(), row))
            .collect();
        let mut statuses = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(facts) = by_id.remove(id.as_str()) else {
                continue;
            };
            let live = self.active.is_running(id);
            let live_waiter = self
                .pending
                .lock()
                .unwrap()
                .values()
                .any(|waiter| waiter.binding.session_id == *id)
                || self
                    .pending_clarify
                    .lock()
                    .unwrap()
                    .values()
                    .any(|waiter| waiter.binding.session_id == *id)
                || self
                    .pending_trust
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .values()
                    .any(|waiter| waiter.session_id == *id);
            // As in a snapshot, a live turn can only accept input through
            // its registered waiter. Recover durable questions after it exits.
            let waiting = live_waiter
                || (!live
                    && leveler_engine::EventLog::new(&db, id.clone())
                        .pending_clarifications()
                        .await
                        .map_err(|error| (UiGlobalTaskSourceErrorKind::Storage, error.to_string()))?
                        .into_iter()
                        .any(|request| request.is_actionable()));
            let status = crate::session_projection::project_task(&facts, &probe, live, waiting)
                .map_err(|error| (UiGlobalTaskSourceErrorKind::Projection, error.to_string()))?
                .0;
            statuses.push((id.clone(), status));
        }
        Ok(statuses)
    }

    async fn handle_submit_child_message(
        &self,
        session_id: SessionId,
        child_id: String,
        content: String,
    ) -> Result<(), ClientError> {
        if let Some(reason) = self.app.bot_submission_blocker(&session_id).await {
            return Err(ClientError::Runtime(reason));
        }
        let content = content.trim().to_string();
        if content.is_empty() {
            return Err(ClientError::Rejected(
                "子 Agent 续聊内容不能为空".to_string(),
            ));
        }
        if content.len() > 256 * 1024 {
            return Err(ClientError::Rejected(
                "子 Agent 续聊内容不能超过 256 KiB".to_string(),
            ));
        }
        if content.starts_with('!') {
            return Err(ClientError::Rejected(
                "子 Agent 续聊不接受 !command；请直接发送自然语言指令".to_string(),
            ));
        }
        let prepared = self.prepare_secrets(&session_id, &content, &[], false)?;
        let created = prepared.created;
        let content = prepared.text;
        let refused = |error: ClientError| {
            self.revoke_secret_refs(&session_id, &created);
            error
        };
        let cancel = CancellationToken::new();
        {
            let mut running = self
                .followup_cancels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let per = running.entry(session_id.clone()).or_default();
            if per.contains_key(&child_id) {
                self.revoke_secret_refs(&session_id, &created);
                return Err(ClientError::Rejected(
                    "子 Agent 续聊正在进行中，请等待结束或先停止".to_string(),
                ));
            }
            per.insert(child_id.clone(), cancel.clone());
        }
        let result = self
            .start_child_followup(
                session_id.clone(),
                child_id.clone(),
                content,
                cancel.clone(),
            )
            .await;
        if let Err(error) = result {
            remove_child_cancel(&self.followup_cancels, &session_id, &child_id);
            return Err(refused(error));
        }
        Ok(())
    }

    async fn start_child_followup(
        &self,
        session_id: SessionId,
        child_id: String,
        content: String,
        cancel: CancellationToken,
    ) -> Result<(), ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?;
        // Occupancy is held before this read, so the history snapshot cannot be
        // interleaved by a concurrent activation of the same child.
        let mut record = crate::children::load_child_session(&db, &session_id, &child_id)
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?
            .ok_or_else(|| ClientError::Rejected("子 Agent 不存在或不属于当前会话".to_string()))?;
        if record.spec.is_none() {
            return Err(ClientError::Rejected(
                "旧子 Agent 没有独立会话历史，只能只读查看".to_string(),
            ));
        }
        if record.original_open {
            return Err(ClientError::Rejected(
                "子 Agent 原委派尚未结算，无法开始续聊".to_string(),
            ));
        }
        if record.read_only {
            return Err(ClientError::Rejected(
                "子 Agent 没有可续聊的独立会话历史，只能只读查看".to_string(),
            ));
        }
        let spec = record
            .spec
            .clone()
            .ok_or_else(|| ClientError::Rejected("子 Agent 缺少委派规格，无法续聊".to_string()))?;
        leveler_agent::validate_child_activation(
            &record.role,
            &spec,
            Some(record.declared_read_only),
        )
        .map_err(|reason| {
            ClientError::Rejected(format!("子 Agent 的角色与委派规格不一致：{reason}"))
        })?;
        // A follow-up activation left open by a crashed process has an UNKNOWN
        // outcome: close it as lost, never as a cancel the user never asked
        // for. It must not block the child forever either.
        if record.followup_open {
            let event = leveler_engine::EngineEvent::SubAgentFollowupFinished {
                id: child_id.clone(),
                ok: false,
                summary: "上次续聊未正常结束，结果未知".to_string(),
                stop: Some(leveler_lifecycle::ChildStop::Lost),
            };
            let recorded = match event.to_row() {
                Ok((ty, payload)) => db
                    .append(&session_id, None, &ty, &payload, leveler_core::now())
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string())),
                Err(e) => Err(ClientError::Runtime(e.to_string())),
            };
            recorded?;
            let mut bridge = crate::event_bridge::EventBridge::new(self.events_for(&session_id))
                .with_session_id(session_id.clone());
            bridge.forward(event);
            record.followup_open = false;
        }
        let config = self.runtime_config(&session_id).await?;
        let model = require_model(&config, &session_id)?;
        self.app
            .validate_bot_session_thinking_for_model(&session_id, &model)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let approver = self.approver(&session_id, cancel.clone());
        let clarifier = self.clarifier(&session_id, cancel.clone());
        let engine = self
            .app
            .engine_for_session_with_query(
                &model,
                config.mode,
                config.sandbox,
                approver,
                clarifier,
                false,
                Some(session_id.as_str()),
                None,
            )
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        let role = record.role.clone();
        let prior = record.prior.clone();
        let events = self.events_for(&session_id);
        let followup_cancels = self.followup_cancels.clone();
        let session_for_task = session_id.clone();
        let child_for_task = child_id.clone();
        let message_id = MessageId::new(leveler_core::new_uuid_string());
        let accepted_text = content.clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                let mut accepted = false;
                let mut bridge = crate::event_bridge::EventBridge::new(events.clone())
                    .with_session_id(session_for_task.clone());
                let mut observer = |event: leveler_engine::EngineEvent| {
                    if !accepted
                        && let leveler_engine::EngineEvent::SubAgentTranscriptAppended {
                            id,
                            messages,
                        } = &event
                        && id == &child_for_task
                        && messages
                            .iter()
                            .any(|message| message.role == leveler_model::Role::User)
                    {
                        accepted = true;
                        let _ = events.send(RuntimeEvent::ChildInputAccepted {
                            session_id: session_for_task.clone(),
                            child_id: child_for_task.clone(),
                            message_id: message_id.clone(),
                            text: accepted_text.clone(),
                        });
                    }
                    bridge.forward(event);
                };
                let result = engine
                    .run_child_followup(
                        &session_for_task,
                        &child_for_task,
                        &role,
                        &spec,
                        prior,
                        vec![leveler_model::ContentPart::Text { text: content }],
                        &mut observer,
                        cancel,
                    )
                    .await;
                if let Err(error) = result {
                    let _ = events.send(RuntimeEvent::Notification {
                        level: NotificationLevel::Error,
                        message: format!("子 Agent 续聊失败：{error}"),
                    });
                }
                remove_child_cancel(&followup_cancels, &session_for_task, &child_for_task);
            });
        });
        Ok(())
    }

    /// Dispatch a command that arrived with its durable delivery identity.
    /// Only commands whose authorization derives from this exact user action
    /// consume it; everything else keeps the ordinary dispatcher.
    async fn send_with_origin(
        &self,
        command: ClientCommand,
        origin: &CommandId,
    ) -> Result<(), ClientError> {
        match command {
            ClientCommand::SubmitMessage {
                session_id,
                content,
                attachments,
            } => {
                // An ordinary message stays an ordinary message. Whether it
                // continues an existing goal is the model's reading, declared
                // through the structured intent tool, not a client-side phrase
                // match.
                self.handle_submit_message(
                    session_id,
                    content,
                    attachments,
                    Some(origin),
                    None,
                    Vec::new(),
                    false,
                )
                .await
            }
            ClientCommand::ResumeTask {
                session_id,
                content,
            } => {
                self.handle_resume_task(session_id, content, Some(origin))
                    .await
            }
            ClientCommand::ConfirmPlan {
                session_id,
                content,
            } => {
                self.handle_confirm_plan(session_id, content, Some(origin))
                    .await
            }
            // The execution must carry the delivery identity that admitted
            // it; it is the only evidence that distinguishes this run from
            // another client's identical command in the same session.
            ClientCommand::RunUserShell {
                session_id,
                command,
            } => {
                self.handle_run_user_shell(session_id, command, Some(origin.clone()))
                    .await
            }
            ClientCommand::RunInteractiveShell {
                session_id,
                command,
                cols,
                rows,
            } => {
                self.handle_run_interactive_shell(
                    session_id,
                    command,
                    cols,
                    rows,
                    Some(origin.clone()),
                )
                .await
            }

            command => self.send(command).await,
        }
    }

    /// Steer the running turn, taking custody of any captured credentials
    /// before any journal row exists.
    async fn handle_steer(
        &self,
        session_id: SessionId,
        content: String,
        attachments: Vec<AttachmentRef>,
        message_id: Option<MessageId>,
        secret_captures: Vec<leveler_client_protocol::secret::SecretCapture>,
        plaintext_secret_ack: bool,
    ) -> Result<(), ClientError> {
        if let Some(reason) = self.app.bot_submission_blocker(&session_id).await {
            return Err(ClientError::Runtime(reason));
        }
        let prepared = self.prepare_secrets(
            &session_id,
            &content,
            &secret_captures,
            plaintext_secret_ack,
        )?;
        let created = prepared.created;
        let content = prepared.text;
        // Every refusal in this function is definite: no turn and no journal
        // row adopted these captures, so they are revoked here instead of
        // waiting for the vault's TTL sweep.
        let refused = |error: ClientError| {
            self.revoke_secret_refs(&session_id, &created);
            error
        };
        Self::refuse_unsupported_attachments(&attachments).map_err(refused)?;
        // `/goal` is control input with its own durable declaration;
        // it is not a plain append and never enters the input journal.
        if let Some(command) = leveler_client_protocol::parse_goal_command(&content) {
            use leveler_client_protocol::GoalCommand;
            if !attachments.is_empty() && !matches!(&command, GoalCommand::Run(_)) {
                return Err(refused(ClientError::Runtime(
                    "该 /goal 命令不接受图片附件；请移除图片后重试".into(),
                )));
            }
            if self.active.is_running(&session_id) {
                if !attachments.is_empty() {
                    // A goal declaration is delivered through its own text
                    // channel. The pictures have no journal row to belong to
                    // here, so the honest answer is a refusal, not a silent
                    // detach.
                    return Err(refused(ClientError::Runtime(
                        "运行中切换 Goal 暂不支持图片；请移除图片后重试，或等待当前任务结束后再以图片开始 Goal"
                            .into(),
                    )));
                }
                let uses_captures = matches!(&command, GoalCommand::Run(_));
                let result = match command {
                    GoalCommand::Run(task) => {
                        self.steer_into_goal(
                            session_id.clone(),
                            task,
                            Vec::new(),
                            plaintext_secret_ack,
                        )
                        .await
                    }
                    GoalCommand::Clear => self.clear_goal_axis(session_id.clone()).await,
                    GoalCommand::Status => self.goal_status(session_id.clone()).await,
                    GoalCommand::Usage => Err(ClientError::Runtime(
                        "用法: /goal <任务>（/goal cancel 取消目标，/goal status 查看模式）".into(),
                    )),
                };
                // A control command that never admits the text (`clear`,
                // `status`, a usage error) has no use for the captures the
                // client handed over; only `Run` carries them into the turn.
                if result.is_err() || !uses_captures {
                    self.revoke_secret_refs(&session_id, &created);
                }
                return result;
            }
            let result = Box::pin(self.handle_submit_message(
                session_id.clone(),
                content,
                attachments,
                None,
                None,
                Vec::new(),
                plaintext_secret_ack,
            ))
            .await;
            if result.is_err() {
                self.revoke_secret_refs(&session_id, &created);
            }
            return result;
        }
        let content = content.trim().to_string();
        if (content.is_empty() && attachments.is_empty()) || content.len() > 256 * 1024 {
            return Err(refused(ClientError::Runtime(
                "steer input must contain between 1 byte and 256 KiB, or at least one image".into(),
            )));
        }
        // The pictures join the RUNNING turn's next round, so the capability
        // that matters is that turn's model, not the session's next one. With
        // no live turn this input starts one; the session model is then the
        // same gate an ordinary submission uses.
        if !attachments.is_empty() {
            if let Some(model) = self.active.run_model(&session_id) {
                self.refuse_unreadable_images(&model, &attachments)
                    .await
                    .map_err(refused)?;
            } else {
                let config = self.runtime_config(&session_id).await.map_err(refused)?;
                self.refuse_unreadable_images(
                    &require_model(&config, &session_id).map_err(refused)?,
                    &attachments,
                )
                .await
                .map_err(refused)?;
            }
            self.authorize_image_attachments(&session_id, &attachments)
                .await
                .map_err(refused)?;
        }
        let id = message_id
            .map(|id| id.as_str().to_string())
            .unwrap_or_else(leveler_core::new_uuid_string);
        let publisher = self.events_for(&session_id);
        let (admission, mut terminal_events) = self
            .active
            .observe_steering(&session_id, || publisher.subscribe())
            .map_or((None, None), |(gate, events)| (Some(gate), Some(events)));
        // A steer is appended as plain text and never rebuilds the
        // turn's skill injection. Decide that refusal before taking
        // the admission lock: it reads the skill registry, and holding
        // the lock across that read would change when the executor can
        // collect pending input at a round boundary.
        let mid_turn_skill_refusal = admission
            .as_ref()
            .and_then(|_| self.app.mid_turn_skill_refusal(&content));
        let admission_guard = if let Some(gate) = &admission {
            let guard = gate.admission_closed.lock().await;
            if *guard {
                // Admission already closed. No journal row has been
                // written for this text. A confirmed normal terminal
                // lets it start fresh, while a failure or cancellation
                // leaves it with the caller.
                drop(guard);
                let mut terminal_events = terminal_events
                    .take()
                    .expect("the active admission has its own terminal subscription");
                let completed = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                    while let Ok(event) = terminal_events.recv().await {
                        match event {
                            RuntimeEvent::TurnAnswered
                            | RuntimeEvent::TurnCompleted
                            | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                            | RuntimeEvent::TurnCompletedWithWarnings { .. } => {
                                return true;
                            }
                            RuntimeEvent::TurnCancelled
                            | RuntimeEvent::TaskCancelled
                            | RuntimeEvent::TurnFailed { .. }
                            | RuntimeEvent::TurnTruncated { .. }
                            | RuntimeEvent::TurnIncomplete { .. }
                            | RuntimeEvent::TurnBlocked { .. }
                            | RuntimeEvent::TurnPaused { .. } => return false,
                            _ => {}
                        }
                    }
                    false
                })
                .await
                .unwrap_or(false);
                if !completed {
                    return Err(refused(ClientError::SteerConflict(
                        leveler_client_protocol::SteerConflict::Unavailable,
                    )));
                }
                None
            } else if self
                .active
                .steering(&session_id)
                .is_some_and(|live| Arc::ptr_eq(gate, &live))
            {
                Some(guard)
            } else {
                return Err(refused(ClientError::SteerConflict(
                    leveler_client_protocol::SteerConflict::Unavailable,
                )));
            }
        } else {
            None
        };
        // Durable before the ACK. A retry with the same id finds the
        // same row instead of creating a second instruction.
        let window = admission
            .as_ref()
            .filter(|_| admission_guard.is_some())
            .map(|active| {
                active.window.lock().unwrap().clone().ok_or_else(|| {
                    ClientError::Runtime("当前任务尚未进入可追加指令的执行窗口".into())
                })
            })
            .transpose()
            .map_err(refused)?;
        // A steer is appended as plain text and never rebuilds the
        // turn's skill injection. Refuse a `/name` skill
        // request here, before any journal row exists, so no client
        // can turn it into a normal instruction by accident.
        // Refuse only once this text is confirmed to append to a
        // running turn: when admission closed, the fallthrough below
        // starts a fresh turn, which loads skills normally.
        if admission_guard.is_some()
            && let Some(reason) = mid_turn_skill_refusal
        {
            return Err(refused(ClientError::Runtime(reason)));
        }
        let (row, inserted) = self
            .admit_input(&session_id, &id, &content, &attachments, window.as_ref())
            .await
            .map_err(refused)?;
        if !inserted {
            // The journal row is the first admission's text and references.
            // Captures this retry created were never stored anywhere, so they
            // would only become TTL orphans.
            self.revoke_secret_refs(&session_id, &created);
        }
        let text = row.content.clone();
        // The journal row is the authority on what this input carries: a
        // retry with the same id must project the FIRST admission's pictures,
        // not whatever the retry sent.
        let admitted_attachments = attachment_refs_from_json(&row.attachments)?;
        // Only a still-pending row can be delivered, and only that delivery
        // may see the person's explicit plaintext choice. A retry that finds
        // the row already consumed grants nothing.
        if plaintext_secret_ack && row.state == SessionInputState::Pending {
            self.grant_input_plaintext(&session_id, &id, row.revision, &content);
        }
        match row.state {
            SessionInputState::Consumed => {
                self.emit_input_admitted(&session_id, &id, &text, &admitted_attachments);
                self.emit_input_settled(&session_id, &id, UiInputState::Delivered, "", row.ordinal);
                return Ok(());
            }
            SessionInputState::Cancelled => {
                self.emit_input_admitted(&session_id, &id, &text, &admitted_attachments);
                self.emit_input_settled(
                    &session_id,
                    &id,
                    UiInputState::Cancelled,
                    &row.reason,
                    None,
                );
                return Ok(());
            }
            SessionInputState::Pending | SessionInputState::Promoted => {}
        }
        // Announce the durable row before making it available to an
        // executor. Another subscribed client has no optimistic row;
        // it must see admission before a fast round settles the input.
        self.emit_input_admitted(&session_id, &id, &text, &admitted_attachments);
        if let (Some(active), Some(_guard)) = (&admission, admission_guard) {
            // Keep the reservation until the durable admission is visible to the drive.
            // A retry of the submission that STARTED this turn is
            // already its opening message; queueing it again would
            // deliver the same row twice.
            if self.active.seed_input_id(&session_id).as_deref() != Some(id.as_str()) {
                active
                    .input_signal
                    .store(true, std::sync::atomic::Ordering::Release);
                self.signal_pending_input(&session_id);
            }
            return Ok(());
        }
        // The turn ended between the client deciding to steer and this
        // arriving — a real race, because the client's "busy" view lags
        // the runtime by one event. The row is already durable, so the
        // text becomes the next turn's opening message instead of a
        // second, differently-identified submission.
        match Box::pin(self.handle_submit_message(
            session_id.clone(),
            text.clone(),
            admitted_attachments,
            None,
            Some(id.clone()),
            Vec::new(),
            plaintext_secret_ack,
        ))
        .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                // No turn was ever durably admitted for it. Settle the
                // row so a later turn cannot run what the client was
                // told failed; the client still holds the text.
                if let Ok(Some(settled)) = self
                    .cancel_input(
                        &session_id,
                        &id,
                        "the turn could not start, so the input was not admitted",
                    )
                    .await
                {
                    self.emit_input_settled(
                        &session_id,
                        &settled.id,
                        UiInputState::Cancelled,
                        &settled.reason,
                        None,
                    );
                }
                // No turn will consume the row's references.
                self.revoke_secret_refs(&session_id, &created);
                Err(error)
            }
        }
    }
}

#[async_trait]
impl InteractiveRuntimeClient for InProcessRuntimeClient {
    async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
        if command
            .requires_snapshot_version()
            .map_err(|error| ClientError::Runtime(error.to_string()))?
        {
            return Err(ClientError::Runtime("snapshot version required: deliver this setting with its observed expected_version".into()));
        }
        match command {
            ClientCommand::ManageMcp {
                requester_session_id,
                query_id,
                request,
            } => {
                let runtime = self.runtime_config(&requester_session_id).await;
                let mode = runtime
                    .as_ref()
                    .map(|config| config.mode)
                    .unwrap_or(PermissionProfile::Assisted);
                let contract = runtime
                    .as_ref()
                    .map(|config| protocol_contract(config.permission_contract))
                    .unwrap_or(leveler_client_protocol::PermissionContract::V1);
                // A configuration write or reconnect under a live turn would
                // change the tool surface that turn is already using. Reads
                // stay available; every mutation names the reason it waited.
                let is_list = matches!(
                    request.as_ref(),
                    leveler_client_protocol::mcp::McpRequest::List
                );
                // One mutation at a time. `List` stays lock-free: a page must
                // never wait behind a slow config write to show its rows.
                let _manage = if is_list {
                    None
                } else {
                    Some(self.mcp_manage.lock().await)
                };
                let response = if !is_list && !self.active.snapshots().is_empty() {
                    let servers = crate::mcp_service::servers(self.app.as_ref(), contract, mode)
                        .await
                        .unwrap_or_default();
                    leveler_client_protocol::mcp::McpResponse::Error {
                        servers,
                        message:
                            "MCP servers cannot be changed while a turn is running; wait for it to settle"
                                .into(),
                    }
                } else {
                    crate::mcp_service::manage(self.app.as_ref(), contract, mode, *request).await
                };
                let _ = self
                    .events_for(&requester_session_id)
                    .send(RuntimeEvent::McpManaged {
                        requester_session_id,
                        query_id,
                        response: Box::new(response),
                    });
                Ok(())
            }
            ClientCommand::ManageBots {
                requester_session_id,
                query_id,
                request,
            } => {
                self.handle_manage_bots(requester_session_id, query_id, *request)
                    .await
            }
            ClientCommand::QuerySettings {
                requester_session_id,
                query_id,
            } => {
                let settings = self.app.settings_snapshot();
                let _ = self
                    .events_for(&requester_session_id)
                    .send(RuntimeEvent::SettingsLoaded {
                        requester_session_id,
                        query_id,
                        settings: Box::new(settings),
                    });
                Ok(())
            }
            ClientCommand::ManageSchedule {
                requester_session_id,
                query_id,
                request,
            } => {
                // Preflight needs the host's live mail capability and never
                // touches the store, so it is answered before the manager is
                // opened.
                if let leveler_client_protocol::schedule::ScheduleRequest::EmailPreflight {
                    from,
                    to,
                    subject,
                    body,
                    ask_permission,
                } = &*request
                {
                    let response = crate::schedule_email::preflight(
                        self.app.as_ref(),
                        from.clone(),
                        to.clone(),
                        subject.clone(),
                        body.clone(),
                        *ask_permission,
                    )
                    .await;
                    let _ = self.events_for(&requester_session_id).send(
                        RuntimeEvent::ScheduleManaged {
                            requester_session_id,
                            query_id,
                            response: Box::new(response),
                        },
                    );
                    return Ok(());
                }
                let mut run_now_occurrence = None;
                let mut response = match self.app.schedule_manager().await {
                    Ok(manager) => match *request {
                        leveler_client_protocol::schedule::ScheduleRequest::RunNow { id } => {
                            match manager.run_now_occurrence(&id).await {
                                Ok((response, occurrence)) => {
                                    run_now_occurrence = Some(occurrence);
                                    response
                                }
                                Err(error) => {
                                    leveler_client_protocol::schedule::ScheduleResponse::Error {
                                        message: error.to_string(),
                                    }
                                }
                            }
                        }
                        other => manager.handle(other).await,
                    },
                    Err(error) => leveler_client_protocol::schedule::ScheduleResponse::Error {
                        message: error.to_string(),
                    },
                };
                // Run-now is an explicit user request; leaving the slot for a
                // later OS wake would make the button appear broken when
                // background scheduling is off. Start one dispatcher scoped to
                // this exact slot; it claims this slot, follows the run to its
                // terminal fact, and never consumes another schedule's due
                // occurrence.
                if let Some(occurrence) = run_now_occurrence
                    && let leveler_client_protocol::schedule::ScheduleResponse::Changed {
                        message,
                        ..
                    } = &mut response
                {
                    match spawn_schedule_dispatch(self.app.as_ref(), occurrence.as_str()) {
                        Ok(()) => message.push_str("; the dispatcher was started"),
                        Err(error) => message.push_str(&format!(
                            "; but this process could not start the dispatcher: {error}"
                        )),
                    }
                }
                let _ =
                    self.events_for(&requester_session_id)
                        .send(RuntimeEvent::ScheduleManaged {
                            requester_session_id,
                            query_id,
                            response: Box::new(response),
                        });
                Ok(())
            }
            ClientCommand::QueryGlobalTasks {
                requester_session_id,
                query_id,
                include_archived,
            } => {
                let mut index = crate::global_task_index::query_global_tasks(
                    self.app.layout.home(),
                    include_archived,
                )
                .await;
                let local_source = self.app.layout.database_path().display().to_string();
                if index
                    .tasks
                    .iter()
                    .any(|task| task.source_id == local_source)
                {
                    use leveler_client_protocol::UiGlobalTaskSourceErrorKind;
                    let enrichment = async {
                        let ids: Vec<_> = index
                            .tasks
                            .iter()
                            .filter(|task| task.source_id == local_source)
                            .map(|task| task.id.clone())
                            .collect();
                        let mut statuses: HashMap<_, _> = self
                            .read_local_task_statuses(&ids)
                            .await?
                            .into_iter()
                            .collect();
                        for task in index
                            .tasks
                            .iter_mut()
                            .filter(|task| task.source_id == local_source)
                        {
                            task.status = statuses.remove(&task.id).ok_or_else(|| {
                                (
                                    UiGlobalTaskSourceErrorKind::Storage,
                                    format!("session {} disappeared during discovery", task.id),
                                )
                            })?;
                        }
                        Ok::<(), (UiGlobalTaskSourceErrorKind, String)>(())
                    }
                    .await;
                    if let Err((kind, message)) = enrichment {
                        index.tasks.retain(|task| task.source_id != local_source);
                        index.source_errors.push(
                            leveler_client_protocol::UiGlobalTaskSourceError {
                                source_id: local_source,
                                kind,
                                message,
                            },
                        );
                    }
                }
                let _ =
                    self.events_for(&requester_session_id)
                        .send(RuntimeEvent::GlobalTasksLoaded {
                            requester_session_id,
                            query_id,
                            index,
                        });
                Ok(())
            }
            ClientCommand::QueryDiagnostics {
                requester_session_id,
                query_id,
                locale,
            } => {
                // Read-only and local: the same checks `leveler doctor` runs,
                // plus the project's resolved agent registry. No provider
                // request, no MCP call, no configuration write.
                let config = self.app.effective_config();
                let runtime = self.runtime_config(&requester_session_id).await;
                let mode = runtime
                    .as_ref()
                    .map(|runtime| runtime.mode)
                    .unwrap_or(PermissionProfile::Assisted);
                let contract = runtime
                    .as_ref()
                    .map(|runtime| protocol_contract(runtime.permission_contract))
                    .unwrap_or(leveler_client_protocol::PermissionContract::V1);
                // The same authority `/mcp` reads. This projection never
                // connects a server just because diagnostics asked.
                let mcp = crate::mcp_service::servers(self.app.as_ref(), contract, mode)
                    .await
                    .ok();
                let chinese = locale
                    .as_deref()
                    .is_some_and(|value| value.trim().to_ascii_lowercase().starts_with("zh"));
                let mut findings =
                    crate::doctor::run_with_mcp_locale(&config, mcp.as_deref(), chinese);
                if let Some(root) = self.app.layout.primary_workspace() {
                    let trust = self.app.definition_trust_for(Some(root));
                    findings.push(crate::doctor::definitions_check(
                        &leveler_definition_trust::DiscoveryRoots::resolve(
                            self.app.environment_snapshot(),
                            Some(root.to_path_buf()),
                        ),
                        &trust,
                    ));
                }
                let report = leveler_client_protocol::DiagnosticReport {
                    generated_at: leveler_core::now().to_rfc3339(),
                    findings,
                };
                let _ =
                    self.events_for(&requester_session_id)
                        .send(RuntimeEvent::DiagnosticsLoaded {
                            requester_session_id,
                            query_id,
                            report: Box::new(report),
                        });
                Ok(())
            }
            ClientCommand::RequestPromptSuggestion { session_id } => {
                // Auxiliary assists are governed by the generic per-session
                // behavior policy; a session (for example a persistent Bot)
                // created without idle assists makes no automatic model call.
                let behavior = self.app.session_automatic_behavior(&session_id).await;
                if !matches!(&behavior, Ok(value) if value.assists) {
                    if let Err(error) = behavior {
                        tracing::warn!(
                            %error,
                            session = %session_id,
                            "assist policy unreadable; skipping prompt suggestion"
                        );
                    }
                    return Ok(());
                }
                spawn_auxiliary_assist(
                    self.app.clone(),
                    self.active.clone(),
                    self.auxiliary_assists.clone(),
                    session_id.clone(),
                    self.session_model(&session_id).await?,
                    self.events_for(&session_id),
                    AssistKind::PromptSuggestion,
                );
                Ok(())
            }
            ClientCommand::RequestAwaySummary { session_id } => {
                let behavior = self.app.session_automatic_behavior(&session_id).await;
                if !matches!(&behavior, Ok(value) if value.assists) {
                    if let Err(error) = behavior {
                        tracing::warn!(
                            %error,
                            session = %session_id,
                            "assist policy unreadable; skipping away summary"
                        );
                    }
                    return Ok(());
                }
                spawn_auxiliary_assist(
                    self.app.clone(),
                    self.active.clone(),
                    self.auxiliary_assists.clone(),
                    session_id.clone(),
                    self.session_model(&session_id).await?,
                    self.events_for(&session_id),
                    AssistKind::AwaySummary,
                );
                Ok(())
            }
            ClientCommand::SubmitMessage {
                session_id,
                content,
                attachments,
            } => {
                // Same rule as `send_with_origin`: no client-side continuation
                // classification. Attachments stay on the content path.
                self.handle_submit_message(
                    session_id,
                    content,
                    attachments,
                    None,
                    None,
                    Vec::new(),
                    false,
                )
                .await
            }
            ClientCommand::SubmitUserInput {
                session_id,
                content,
                attachments,
                secret_captures,
                plaintext_secret_ack,
            } => {
                self.handle_submit_message(
                    session_id,
                    content,
                    attachments,
                    None,
                    None,
                    secret_captures,
                    plaintext_secret_ack,
                )
                .await
            }
            ClientCommand::CaptureSecret {
                session_id,
                request_id,
                value,
                key_hint,
            } => {
                self.handle_capture_secret(session_id, request_id, value, key_hint)
                    .await
            }
            ClientCommand::RevokeSecret {
                session_id,
                secret_ref,
            } => self.handle_revoke_secret(session_id, secret_ref).await,
            ClientCommand::ResumeTask {
                session_id,
                content,
            } => self.handle_resume_task(session_id, content, None).await,
            ClientCommand::RunGoal {
                session_id,
                content,
                attachments,
                require_new_turn,
            } => {
                self.run_goal_turn(
                    session_id,
                    content,
                    attachments,
                    require_new_turn,
                    Vec::new(),
                    false,
                )
                .await
            }
            ClientCommand::AddAttachment {
                session_id,
                path,
                name,
            } => {
                let media_root = self.media_root.clone();
                let events = self.events_for(&session_id);
                let imported = tokio::task::spawn_blocking(move || {
                    let store = MediaStore::new(&media_root);
                    let source = PathBuf::from(&path);
                    let name = name.unwrap_or_else(|| {
                        source
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.clone())
                    });
                    match store.import_path(&source) {
                        Ok(stored) => Ok(AttachmentRef {
                            id: AttachmentId::new(leveler_core::new_uuid_string()),
                            kind: AttachmentKind::Image,
                            name,
                            mime_type: stored.mime_type,
                            size_bytes: stored.size_bytes,
                            sha256: stored.sha256,
                            width: Some(stored.width),
                            height: Some(stored.height),
                            source_path: Some(path),
                            preview_path: Some(stored.path.to_string_lossy().into_owned()),
                        }),
                        Err(e) => Err(e.to_string()),
                    }
                })
                .await
                .map_err(|error| ClientError::Runtime(format!("附件导入任务失败: {error}")))?;
                self.publish_imported_attachment(session_id, imported, None, events)
                    .await
            }
            ClientCommand::AddAttachmentData {
                session_id,
                name,
                data_base64,
            } => {
                self.import_attachment_data(session_id, name, data_base64, None)
                    .await
            }
            ClientCommand::AddClipboardImage { session_id } => {
                let media_root = self.media_root.clone();
                let events = self.events_for(&session_id);
                let imported = tokio::task::spawn_blocking(move || {
                    (|| -> Result<AttachmentRef, String> {
                        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
                        let image = clipboard.get_image().map_err(|e| e.to_string())?;
                        let stored = MediaStore::new(&media_root)
                            .import_rgba(image.width as u32, image.height as u32, &image.bytes)
                            .map_err(|e| e.to_string())?;
                        Ok(AttachmentRef {
                            id: AttachmentId::new(leveler_core::new_uuid_string()),
                            kind: AttachmentKind::Image,
                            name: "clipboard.png".to_string(),
                            mime_type: stored.mime_type,
                            size_bytes: stored.size_bytes,
                            sha256: stored.sha256,
                            width: Some(stored.width),
                            height: Some(stored.height),
                            source_path: None,
                            preview_path: Some(stored.path.to_string_lossy().into_owned()),
                        })
                    })()
                    .map_err(|error| format!("剪贴板图片：{error}"))
                })
                .await
                .map_err(|error| ClientError::Runtime(format!("附件导入任务失败: {error}")))?;
                self.publish_imported_attachment(session_id, imported, None, events)
                    .await
            }
            ClientCommand::ApprovalDecision {
                request_id,
                decision,
                session_id,
            } => {
                self.check_live_approval(&session_id, &request_id).await?;
                crate::prompt_bridge::resolve_approval_for_session(
                    &self.pending,
                    &request_id,
                    execution_decision(decision),
                    &session_id,
                )
            }
            ClientCommand::DefinitionTrustDecision {
                request_id,
                decision,
                session_id,
            } => crate::definition_trust_bridge::resolve_definition_trust(
                &self.pending_trust,
                &request_id,
                session_id.as_ref(),
                decision,
            ),
            ClientCommand::AnswerClarification {
                request_id,
                answer,
                attachments,
                session_id,
            } => {
                self.handle_answer_clarification(request_id, answer, attachments, session_id)
                    .await
            }
            ClientCommand::SelectModel { .. }
            | ClientCommand::SetDefaultModel { .. }
            | ClientCommand::SetPermissionProfile { .. }
            | ClientCommand::SetThinkingLevel { .. }
            | ClientCommand::SetProductAxes { .. }
            | ClientCommand::RenameSession { .. } => {
                Err(ClientError::Runtime("snapshot version required".into()))
            }
            ClientCommand::ConfirmPlan {
                session_id,
                content,
            } => self.handle_confirm_plan(session_id, content, None).await,

            ClientCommand::SteerCurrentTurn {
                session_id,
                content,
                attachments,
                message_id,
            } => {
                self.handle_steer(
                    session_id,
                    content,
                    attachments,
                    message_id,
                    Vec::new(),
                    false,
                )
                .await
            }

            ClientCommand::SteerUserInput {
                session_id,
                content,
                attachments,
                secret_captures,
                plaintext_secret_ack,
                message_id,
            } => {
                self.handle_steer(
                    session_id,
                    content,
                    attachments,
                    message_id,
                    secret_captures,
                    plaintext_secret_ack,
                )
                .await
            }

            ClientCommand::ManageSteer { session_id, action } => {
                self.manage_steer(session_id, action).await
            }

            ClientCommand::RequestDiff {
                session_id,
                query_id,
            } => {
                let repo = self.app.layout.repo_root.clone();
                let events = self.events_for(&session_id);
                tokio::task::spawn_blocking(move || {
                    let event = match repo
                        .as_deref()
                        .ok_or_else(|| "no primary workspace is attached".to_string())
                        .and_then(|root| {
                            compute_diff(root, true).map_err(|error| error.to_string())
                        }) {
                        Ok(diff) => RuntimeEvent::DiffUpdated { query_id, diff },
                        Err(error) => RuntimeEvent::DiffFailed {
                            query_id,
                            message: error.to_string(),
                        },
                    };
                    let _ = events.send(event);
                });
                Ok(())
            }
            ClientCommand::CompactContext { session_id } => {
                self.handle_compact_context(session_id).await
            }
            ClientCommand::ClearConversation { session_id } => {
                self.handle_clear_conversation(session_id).await
            }
            ClientCommand::RestoreCheckpoint {
                session_id,
                checkpoint_id,
            } => {
                self.handle_restore_checkpoint(session_id, checkpoint_id)
                    .await
            }
            ClientCommand::RequestSessionList => {
                let _ = self.events.send(RuntimeEvent::SessionList {
                    sessions: self.list_sessions(true).await?,
                });
                Ok(())
            }
            ClientCommand::RequestSessionListFor {
                requester_session_id,
            } => {
                let _ = self
                    .events_for(&requester_session_id)
                    .send(RuntimeEvent::SessionList {
                        sessions: self.list_sessions(true).await?,
                    });
                Ok(())
            }
            ClientCommand::ListForeignSessionsFor {
                requester_session_id,
                tool,
            } => {
                self.handle_list_foreign_sessions(requester_session_id, tool)
                    .await
            }
            ClientCommand::ImportForeignSession {
                requester_session_id,
                tool,
                native_id,
            } => {
                self.handle_import_foreign_session(requester_session_id, tool, native_id)
                    .await
            }
            ClientCommand::OpenSession { session_id } => {
                match self.snapshot(&session_id).await {
                    Ok(session) => {
                        let _ = self.events.send(RuntimeEvent::SessionOpened { session });
                    }
                    Err(_) => {
                        let _ = self.events.send(RuntimeEvent::Notification {
                            level: NotificationLevel::Error,
                            message: format!("无法打开会话 {session_id}：会话不存在或已过期"),
                        });
                    }
                }
                Ok(())
            }
            ClientCommand::NewSessionFor {
                requester_session_id,
            } => {
                // A Bot session is a durable identity association, not a
                // disposable chat shell. Creating an ordinary sibling under it
                // would silently drop Bot constraints and identity.
                if let Ok(Some(identity)) =
                    self.app.session_identity_ref(&requester_session_id).await
                    && identity.kind == crate::bot::service::BOT_IDENTITY_KIND
                {
                    self.notify_error(
                        &requester_session_id,
                        "Bot 会话不能通过 /new 变成普通会话；请从 /bots 新建该 Bot 的对话"
                            .to_owned(),
                    );
                    return Ok(());
                }
                // Start fresh WITHOUT destroying anything: the caller's
                // session keeps its transcript and checkpoints and stays in
                // the session list, so `/clear` is a reversible move (reopen
                // the old session) rather than an unrecoverable wipe.
                let mut config = self.runtime_config(&requester_session_id).await?;
                // A new conversation starts on the CURRENT configured default,
                // not on a model the previous conversation picked, and not with
                // its explicit Thinking intent.
                config.thinking = None;
                let new_model = self
                    .app
                    .configured_default_model()
                    .or_else(|| config.model.clone());
                match self
                    .app
                    .create_daemon_session(
                        new_model.as_ref(),
                        PLACEHOLDER_GOAL,
                        config.permission_contract,
                        config.mode,
                        // `/clear` opens a sibling conversation under the
                        // caller's own axis; an unreadable value falls back to
                        // the product default (Chat), never to a guessed Goal.
                        config.collaboration.parse().unwrap_or_default(),
                        false,
                    )
                    .await
                {
                    Ok(session_id) => {
                        // Persist the axes BEFORE attaching or announcing: a
                        // session that is attached and then fails to persist
                        // is an orphan the client has already switched to.
                        // Carry the caller's runtime axes over so a fresh
                        // conversation is not silently a different permission
                        // permission profile or collaboration.
                        // Anything that fails from here on leaves a row the
                        // client never switched to. Roll it back rather than
                        // leaving an orphan in the session list.
                        let prepared = async {
                            config.model = new_model;
                            self.persist_runtime_config(&session_id, config).await?;
                            self.snapshot(&session_id).await
                        }
                        .await;
                        let session = match prepared {
                            Ok(session) => session,
                            Err(error) => {
                                self.discard_session(&session_id).await;
                                self.notify_error(
                                    &requester_session_id,
                                    format!("新建会话失败: {error}"),
                                );
                                return Ok(());
                            }
                        };
                        // `persist_runtime_config` above already registered
                        // this session's runtime config (mode included), so the
                        // new conversation inherits the caller's axes and no
                        // second write can disagree with the durable row.
                        let _ = self
                            .events_for(&requester_session_id)
                            .send(RuntimeEvent::SessionOpened { session });
                        let _ = self.events.send(RuntimeEvent::SessionList {
                            sessions: self.list_sessions(true).await?,
                        });
                    }
                    Err(error) => {
                        self.notify_error(&requester_session_id, format!("新建会话失败: {error}"));
                    }
                }
                Ok(())
            }
            ClientCommand::OpenSessionFor {
                requester_session_id,
                session_id,
            } => {
                match self.snapshot(&session_id).await {
                    Ok(session) => {
                        let _ = self
                            .events_for(&requester_session_id)
                            .send(RuntimeEvent::SessionOpened { session });
                    }
                    // A stale id after another client deleted the session is
                    // a real answer, not a no-op: the user asked to open
                    // something that no longer exists and must be told.
                    Err(_) => self.notify_error(
                        &requester_session_id,
                        format!("无法打开会话 {session_id}：会话不存在或已过期"),
                    ),
                }
                Ok(())
            }
            ClientCommand::DeleteSession { session_id } => {
                if let Some(reason) = self.session_delete_blocker(&session_id).await {
                    let _ = self.events.send(RuntimeEvent::Notification {
                        level: NotificationLevel::Error,
                        message: format!("删除会话失败: {reason}"),
                    });
                    return Ok(());
                }
                let deleted: Result<bool, anyhow::Error> = async {
                    // The blocker above proved there is no live turn or
                    // background work. Reuse the same storage cleanup the CLI
                    // uses, so both paths remove the row and its captures.
                    Ok(self.app.delete_session_storage(&session_id).await?)
                }
                .await;
                if let Err(error) = deleted {
                    let _ = self.events.send(RuntimeEvent::Notification {
                        level: NotificationLevel::Error,
                        message: format!("删除会话失败: {error}"),
                    });
                    // The primary failure is already on the error channel; a
                    // refresh of a listing that shares the broken store would
                    // only replace that one honest failure with a second one.
                    return Ok(());
                }
                // Its review rows cascade away with the session; stop the work
                // first so a deleted conversation does not keep spending.
                review::cancel_for_session(self, &session_id);
                self.forget_session(&session_id);
                crate::user_shell::remove_session_output(&self.app.layout.state_dir, &session_id);
                let _ = self.events.send(RuntimeEvent::SessionList {
                    sessions: self.list_sessions(true).await?,
                });
                Ok(())
            }
            ClientCommand::DeleteSessionFor {
                requester_session_id,
                session_id,
            } => {
                if let Some(reason) = self.session_delete_blocker(&session_id).await {
                    self.notify_error(&requester_session_id, format!("删除会话失败: {reason}"));
                    return Ok(());
                }
                let deleted: Result<bool, anyhow::Error> = async {
                    // Same storage cleanup as the non-targeted delete and the
                    // CLI: the blocker proved the session holds no live work.
                    Ok(self.app.delete_session_storage(&session_id).await?)
                }
                .await;
                if let Err(error) = deleted {
                    self.notify_error(&requester_session_id, format!("删除会话失败: {error}"));
                    return Ok(());
                }
                review::cancel_for_session(self, &session_id);
                self.forget_session(&session_id);
                crate::user_shell::remove_session_output(&self.app.layout.state_dir, &session_id);
                let event = RuntimeEvent::SessionList {
                    sessions: self.list_sessions(true).await?,
                };
                if requester_session_id == session_id {
                    let _ = self.events.send(event);
                } else {
                    let _ = self.events_for(&requester_session_id).send(event);
                }
                Ok(())
            }
            ClientCommand::ArchiveSession { session_id } => {
                let archived: Result<(), anyhow::Error> = async {
                    let db = self.app.open_database().await?;
                    SessionRepository::new(&db)
                        .set_archived(&session_id, Some(leveler_core::now()))
                        .await?;
                    Ok(())
                }
                .await;
                if let Err(error) = archived {
                    self.notify_error(&session_id, format!("归档会话失败: {error}"));
                    return Ok(());
                }
                self.app.session_wakeup_notify().notify_one();
                let _ = self.events.send(RuntimeEvent::SessionList {
                    sessions: self.list_sessions(true).await?,
                });
                Ok(())
            }
            ClientCommand::UnarchiveSession { session_id } => {
                let restored: Result<(), anyhow::Error> = async {
                    let db = self.app.open_database().await?;
                    SessionRepository::new(&db)
                        .set_archived(&session_id, None)
                        .await?;
                    Ok(())
                }
                .await;
                if let Err(error) = restored {
                    self.notify_error(&session_id, format!("恢复归档失败: {error}"));
                    return Ok(());
                }
                self.app.session_wakeup_notify().notify_one();
                let _ = self.events.send(RuntimeEvent::SessionList {
                    sessions: self.list_sessions(true).await?,
                });
                Ok(())
            }
            ClientCommand::ForkSession { session_id } => {
                if let Ok(Some(identity)) = self.app.session_identity_ref(&session_id).await
                    && identity.kind == crate::bot::service::BOT_IDENTITY_KIND
                {
                    self.notify_error(
                        &session_id,
                        "Bot 会话不支持分叉为普通会话；请从 /bots 新建该 Bot 的对话".to_owned(),
                    );
                    return Ok(());
                }
                // Copy record + transcript into a fresh session; the original
                // stays untouched so an alternative direction can be explored.
                let forked: Result<SessionId, anyhow::Error> = async {
                    let db = self.app.open_database().await?;
                    let sessions = SessionRepository::new(&db);
                    let record = sessions
                        .get(&session_id)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("会话不存在"))?;
                    let (mode, sandbox, kind, _) = sessions
                        .execution(&session_id)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("会话执行配置不存在"))?;
                    // A fork copies the original request verbatim and gets its
                    // own display title. Writing "(分叉)" into `goal` would
                    // claim the user asked for something they did not.
                    let display_title = crate::session_projection::project_title(
                        record.title.as_deref(),
                        &record.goal,
                        None,
                    );
                    let fork_title = (record.goal != PLACEHOLDER_GOAL)
                        .then(|| format!("{display_title} (分叉)"));
                    let fork_goal = record.goal.clone();
                    let engine = self.app.task_engine(&db)?;
                    // A fork copies the conversation AND its model choice; it
                    // inherits the source's pin state so a later default change
                    // treats both sessions the same way.
                    let settings = leveler_storage::SessionRepository::new(&db)
                        .settings_snapshot(&session_id)
                        .await?;
                    let model_pinned = settings
                        .as_ref()
                        .map(|settings| settings.model_pinned)
                        .unwrap_or(true);
                    let fork_contract = settings
                        .as_ref()
                        .map(|settings| settings.permission_contract)
                        .unwrap_or(1);
                    let fork_id = engine
                        .create_task(&leveler_engine::NewSession {
                            workspace: record.repository.clone(),
                            goal: fork_goal,
                            model: record.model.clone(),
                            mode,
                            permission_contract: fork_contract,
                            sandbox,
                            kind: leveler_engine::ExecutionKind::parse(&kind)?,
                            axes: Some(leveler_engine::NewSessionAxes {
                                collaboration: record.collaboration.clone(),
                            }),
                            model_pinned,
                        })
                        .await?;
                    if let Some(fork_title) = fork_title {
                        SessionRepository::new(&db)
                            .set_title_if_absent(&fork_id, &fork_title, leveler_core::now())
                            .await?;
                    }
                    let messages = MessageRepository::new(&db);
                    let transcript = messages.load(&session_id).await?;
                    messages
                        .append(&fork_id, &transcript, leveler_core::now())
                        .await?;
                    Ok(fork_id)
                }
                .await;
                match forked {
                    Ok(fork_id) => {
                        // To the session that was forked, not only to the
                        // compatibility stream: a session-scoped client
                        // subscribes to its own stream, so a fork that worked
                        // was silent while one that failed was not.
                        let _ = self
                            .events_for(&session_id)
                            .send(RuntimeEvent::Notification {
                                level: NotificationLevel::Info,
                                message: format!(
                                    "已分叉会话: {fork_id}（原会话不变，/sessions 打开副本）"
                                ),
                            });
                    }
                    Err(error) => {
                        self.notify_error(&session_id, format!("分叉会话失败: {error}"));
                    }
                }
                let sessions = self.list_sessions(true).await?;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::SessionList {
                        sessions: sessions.clone(),
                    });
                let _ = self.events.send(RuntimeEvent::SessionList { sessions });
                Ok(())
            }
            ClientCommand::Btw {
                session_id,
                question,
            } => {
                let config = self.runtime_config(&session_id).await?;
                let model = require_model(&config, &session_id)?;
                // A side question has no credential review surface, so it
                // follows the same rule as every other unreviewed command: a
                // detected credential is refused before it reaches a provider.
                let question = self
                    .prepare_secrets(&session_id, &question, &[], false)?
                    .text;
                let question =
                    leveler_core::scrub_registered_secrets(session_id.as_str(), &question);
                self.spawn_btw(session_id, question, config, model);
                Ok(())
            }
            ClientCommand::CancelBtw { session_id } => {
                self.cancel_btw(&session_id);
                Ok(())
            }
            ClientCommand::RunReview {
                session_id,
                focus,
                scope,
                model,
            } => review::start(self, session_id, focus, scope, model).await,
            ClientCommand::CancelReview {
                session_id,
                review_id,
            } => review::cancel(self, session_id, review_id).await,
            ClientCommand::QueryReviewReport {
                session_id,
                review_id,
                query_id,
            } => review::load_report(self, session_id, review_id, query_id).await,
            ClientCommand::ListReviews {
                session_id,
                query_id,
            } => review::list(self, session_id, query_id).await,
            ClientCommand::QueryReviewScopes {
                session_id,
                query_id,
            } => review::scopes(self, session_id, query_id).await,
            ClientCommand::CancelCurrentTurn { session_id } => {
                // Accepted input that never reached a model is settled with
                // the task it belonged to; it must not resurrect in a later
                // turn. This runs before the token so an input the executor
                // is appending right now either wins (it was delivered) or
                // loses (it is cancelled).
                self.cancel_pending_inputs(&session_id, "当前任务已取消")
                    .await;
                if !self.cancel_active(&session_id) {
                    // No owned live turn: recover a possible orphan left by an
                    // earlier process. Never race the active executor's own
                    // terminal transition with the reaper.
                    self.cancel_orphaned(&session_id).await?;
                }
                Ok(())
            }
            ClientCommand::InterruptCurrentTurn {
                session_id,
                start_next,
            } => {
                // Esc stops the current execution, not the text the user
                // already sent. The reservation and the stop share the
                // admission lock, so delivery and promotion settle on exactly
                // one side. A client exit reserves the same input but starts
                // no new task.
                let promotion = self.promote_pending_inputs(&session_id, start_next).await;
                // The stop is owed even if the reservation failed: admission
                // is already closed, and the person asked for this turn to
                // end.
                let cancelled = self.cancel_active(&session_id);
                if !cancelled {
                    self.cancel_orphaned(&session_id).await?;
                }
                promotion?;
                Ok(())
            }
            ClientCommand::CancelTask { session_id } => {
                self.cancel_pending_inputs(&session_id, "任务已取消").await;
                // The task itself is over: nothing accepted for it may run
                // later, including input a stopped turn carried forward.
                if let Err(error) = self.cancel_awaiting_inputs(&session_id, "任务已取消").await
                {
                    tracing::warn!(
                        session = session_id.as_str(),
                        error = %error,
                        "could not settle every awaiting input after an explicit cancel"
                    );
                }
                // A running turn carries the flag to its terminal, so the
                // engine records `cancelled` (not resumable `interrupted`).
                // With nothing running, commit that terminal here.
                let axis_before = self
                    .app
                    .session_product_axes(&session_id)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?
                    .as_str()
                    .to_string();
                let delivered = self
                    .app
                    .request_active_task_cancel(&session_id, None)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                // A running LOGICAL turn owns the cancellation even in the
                // moment between its work windows, when no durable ownership
                // exists to carry a request row. The turn's own loop settles
                // the task through the same `cancel_task` transaction; taking
                // the idle path here instead would race the next window.
                let held = self.active.is_running(&session_id);
                if held || delivered {
                    self.active.cancel_task(&session_id);
                } else {
                    match self.app.cancel_task(&session_id).await {
                        Ok(Some(event)) => {
                            let mut bridge = EventBridge::new(self.events_for(&session_id));
                            bridge.forward(event);
                            // The cancelled goal can never be continued, so its
                            // terminal ended the session's Goal route too.
                            self.publish_routes_after_turn(&session_id, &axis_before)
                                .await;
                        }
                        Ok(None) => self.notify_error(
                            &session_id,
                            "没有可取消的任务；直接描述新任务即可".to_string(),
                        ),
                        Err(error) => {
                            return Err(ClientError::Runtime(error.to_string()));
                        }
                    }
                }
                Ok(())
            }
            ClientCommand::CancelChild {
                session_id,
                child_id,
            } => {
                match take_cancel(&self.child_cancels, &session_id, &child_id) {
                    // The child observes its token, stops, and settles as
                    // cancelled through the ordinary settlement path.
                    Some(token) => token.cancel(),
                    // A follow-up activation on a settled child owns its own
                    // token but the same visible identity. Request cancellation
                    // without releasing occupancy: the activation releases it
                    // only when it actually exits.
                    None => match request_cancel(&self.followup_cancels, &session_id, &child_id) {
                        Some(token) => token.cancel(),
                        // A manual review is a session-level child, not a child of
                        // the current turn. Stopping it by the id the UI shows must
                        // work through the same command, or the one execution
                        // identity would have two cancellation rules.
                        None => match take_cancel(&self.review_cancels, &session_id, &child_id) {
                            Some(token) => token.cancel(),
                            None => self.notify_error(
                                &session_id,
                                format!("子 Agent {child_id} 已结束或不存在,无需停止"),
                            ),
                        },
                    },
                }
                Ok(())
            }
            ClientCommand::CancelToolCall {
                session_id,
                call_id,
            } => match take_cancel(&self.tool_call_cancels, &session_id, call_id.as_str()) {
                // The call observes its token, its process tree is killed,
                // and it settles through its ordinary completion.
                Some(token) => {
                    token.cancel();
                    Ok(())
                }
                // Refused, not notified: the client showing "stopping" must
                // learn that nothing is being stopped.
                None => Err(ClientError::Runtime(
                    "该命令已结束或尚未开始执行,无需停止".to_string(),
                )),
            },
            ClientCommand::AcknowledgeCrashWindow { session_id } => {
                // Acknowledging advances the ownership epoch, which would
                // invalidate a live turn's token. Take the same admission gate
                // every turn start uses, so an acknowledgement and a turn
                // cannot interleave; the lease is released before the snapshot
                // so the published state never claims this short critical
                // section was a running turn.
                let lease = self
                    .active
                    .admit(&session_id)
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                let acknowledged = async {
                    let closed = self
                        .app
                        .acknowledge_crash_window(&session_id)
                        .await
                        .map_err(|error| match &error {
                            crate::AppError::SessionRunningElsewhere
                            | crate::AppError::SessionOwnershipUnknown => {
                                ownership_conflict(&error)
                            }
                            error => ClientError::Runtime(error.to_string()),
                        })?;
                    Ok::<usize, ClientError>(closed)
                }
                .await;
                self.active.finish(&lease);
                let closed = acknowledged?;
                // Acknowledging closes the window's dangling calls; the window
                // itself is over. Settle turns left `running` by a boot that is
                // proven dead, so the user's next continuation re-enters THAT
                // lineage (and its pending input) instead of starting a fresh
                // task that cannot see either.
                if let Err(error) = self
                    .reap_running_turns(Some(&session_id), leveler_engine::ReapScope::EndedBoots)
                    .await
                {
                    tracing::warn!(
                        %error,
                        session = session_id.as_str(),
                        "could not settle the acknowledged crash window's turn"
                    );
                }
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::CrashWindowAcknowledged {
                        session_id: session_id.clone(),
                        closed: u32::try_from(closed).unwrap_or(u32::MAX),
                    });
                // The answer to "did it take" is the runtime's own re-read,
                // not the count alone.
                if let Ok(session) = self.snapshot(&session_id).await {
                    let _ = self
                        .events_for(&session_id)
                        .send(RuntimeEvent::SessionOpened { session });
                }
                Ok(())
            }
            ClientCommand::RunUserShell {
                session_id,
                command,
            } => self.handle_run_user_shell(session_id, command, None).await,
            ClientCommand::RunInteractiveShell {
                session_id,
                command,
                cols,
                rows,
            } => {
                self.handle_run_interactive_shell(session_id, command, cols, rows, None)
                    .await
            }
            ClientCommand::UserShellInput {
                session_id,
                execution_id,
                input,
            } => {
                self.handle_user_shell_input(session_id, execution_id, input)
                    .await
            }
            ClientCommand::BackgroundUserShell {
                session_id,
                execution_id,
            } => {
                self.handle_background_user_shell(session_id, execution_id)
                    .await
            }
            ClientCommand::CancelUserShell {
                session_id,
                execution_id,
            } => {
                match self.user_shells.cancel_token(&session_id, &execution_id) {
                    Some(token) => token.cancel(),
                    None => {
                        self.notify_error(&session_id, "该命令已结束或不存在,无需停止".to_string())
                    }
                }
                Ok(())
            }
            ClientCommand::CancelBackgroundTask {
                session_id,
                task_id,
            } => {
                #[cfg(target_os = "macos")]
                if task_id.starts_with("recording-") {
                    return self.recordings.cancel(session_id, task_id);
                }
                // Ownership is enforced before signalling: only a task the
                // runtime still attributes to THIS session may be stopped. A
                // task id alone is not authorisation.
                self.app
                    .background_tasks()
                    .kill_owned(&task_id, session_id.as_str())
                    .await
                    .map_err(ClientError::Runtime)?;
                Ok(())
            }
            ClientCommand::QueryContext {
                session_id,
                query_id,
            } => {
                let accounting = self.live_views.view(&session_id).context_usage;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::ContextLoaded {
                        query_id,
                        accounting,
                    });
                Ok(())
            }
            ClientCommand::QueryUsage {
                session_id,
                query_id,
                scope,
                utc_offset_minutes,
            } => {
                // Read-only: a durable aggregate, no turn, no provider call.
                // It therefore answers while a turn runs — the same guarantee
                // `/trace` and `/context` carry.
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                let report = crate::usage::query_usage(&db, &session_id, scope, utc_offset_minutes)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::UsageLoaded {
                        query_id,
                        report: Box::new(report),
                    });
                Ok(())
            }
            ClientCommand::QueryBudget {
                session_id,
                query_id,
            } => {
                // Read-only: durable progress plus the configured caps. It
                // opens no turn and reaches no provider, so it answers while a
                // turn runs. `None` means no epoch has durable progress yet.
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                let ledger = crate::budget::latest_ledger(&db, &session_id)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                let status = ledger.map(|ledger| {
                    Box::new(crate::budget::status_from_ledger(
                        &ledger,
                        &self.app.top_level_resource_limits(),
                        self.app.top_level_soft_limit_percent(),
                    ))
                });
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::BudgetLoaded { query_id, status });
                Ok(())
            }
            ClientCommand::QueryMemory {
                session_id,
                query_id,
            } => {
                // `/memory` projects the Memory store (facts, capture cursors,
                // remember/forget). MindSpace knowledge is a separate authority
                // with its own overlay, so enabling it no longer replaces this
                // projection. Read-only: it opens each scope's state database,
                // runs off the async thread, and never starts a turn.
                let status = self.app.memory().ui_status(Some(&session_id)).await;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryLoaded {
                        query_id,
                        status: Box::new(status),
                    });
                Ok(())
            }
            ClientCommand::ReadMemoryFile {
                session_id,
                query_id,
                scope,
                path,
            } => {
                let file = self
                    .app
                    .memory()
                    .read_ui_file_for_session(Some(session_id.as_str()), &scope, &path)
                    .await;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryFileLoaded { query_id, file });
                Ok(())
            }
            ClientCommand::RememberMemory {
                session_id,
                query_id,
                content,
            } => {
                // MSM: explicit remember writes the unified MindSpace memory
                // note for this identity (ordinary Agent: global; Bot: its
                // private Bot scope). It needs no knowledge approval and never
                // writes Vault documents outside `06-Memory/`.
                let result = match self
                    .app
                    .memory()
                    .remember_in_scope_for_session(
                        Some(session_id.as_str()),
                        "default",
                        None,
                        &content,
                        None,
                    )
                    .await
                {
                    Ok(Some(path)) => UiMemoryActionResult {
                        action: "remember".to_owned(),
                        ok: true,
                        message: format!("Saved to memory: {}", path.display()),
                        dream: None,
                    },
                    Ok(None) => UiMemoryActionResult {
                        action: "remember".to_owned(),
                        ok: false,
                        message: "Nothing to remember: the note was empty.".to_owned(),
                        dream: None,
                    },
                    Err(error) => UiMemoryActionResult {
                        action: "remember".to_owned(),
                        ok: false,
                        message: format!("Could not save the note: {error}"),
                        dream: None,
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::ConfigureMindSpace {
                session_id,
                query_id,
                create,
                name,
                vault_path,
                state_path,
            } => {
                let outcome = if self.active.load().0 > 0 {
                    Err(crate::mindspace::MindSpaceSetupError::new(
                        "BUSY",
                        "请等待正在运行的任务结束后再切换知识空间。",
                    ))
                } else {
                    self.app
                        .mindspace()
                        .configure_space_detailed(create, &name, &vault_path, &state_path)
                        .await
                };
                let result = match outcome {
                    Ok(_) => leveler_client_protocol::UiMindSpaceActionResult {
                        action: "configure_space".into(),
                        status: "applied".into(),
                        ok: true,
                        message: "知识空间已启用".into(),
                        ..Default::default()
                    },
                    Err(error) => {
                        let mut result = mindspace_failed_action("configure_space", &error.message);
                        result.error_code = Some(error.code.to_owned());
                        result
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::QueryMindSpace {
                session_id,
                query_id,
                space_id,
            } => {
                let validated_space = match mindspace_optional_space(&space_id) {
                    Ok(value) => value,
                    Err(error) => {
                        let _ = self
                            .events_for(&session_id)
                            .send(RuntimeEvent::MindSpaceLoaded {
                                query_id,
                                status: Box::new(leveler_client_protocol::UiMindSpaceStatus {
                                    error: Some(error),
                                    ..Default::default()
                                }),
                            });
                        return Ok(());
                    }
                };
                let app = self.app.clone();
                let status = match tokio::task::spawn_blocking(move || {
                    app.mindspace().query_status(validated_space.as_deref())
                })
                .await
                {
                    Ok(status) => status,
                    Err(error) => leveler_client_protocol::UiMindSpaceStatus {
                        error: Some(format!("MindSpace status task failed: {error}")),
                        ..Default::default()
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceLoaded {
                        query_id,
                        status: Box::new(status),
                    });
                Ok(())
            }
            ClientCommand::ListMindSpaceNodes {
                session_id,
                query_id,
                space_id,
                directory,
                limit,
                offset,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    let directory = mindspace_optional_directory(&directory)?;
                    let limit = limit
                        .unwrap_or(leveler_client_protocol::MINDSPACE_NODE_PAGE_DEFAULT)
                        .clamp(1, leveler_client_protocol::MINDSPACE_NODE_PAGE_MAX);
                    let offset = offset.unwrap_or(0).min(1_000_000);
                    let app = self.app.clone();
                    let page = tokio::task::spawn_blocking(move || {
                        app.mindspace().query_nodes(
                            space.as_deref(),
                            directory.as_deref(),
                            limit,
                            offset,
                        )
                    })
                    .await
                    .map_err(|error| format!("MindSpace nodes task failed: {error}"))??;
                    Ok(page)
                }
                .await;
                let (page, error) = match result {
                    Ok(page) => (Some(Box::new(page)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceNodesLoaded {
                        query_id,
                        page,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ReadMindSpaceNode {
                session_id,
                query_id,
                space_id,
                node_id,
                links_offset,
                max_content_bytes,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    if !mindspace_id_ok(&node_id) {
                        return Err("invalid node_id".to_owned());
                    }
                    let max_bytes = max_content_bytes
                        .unwrap_or(leveler_client_protocol::MINDSPACE_CONTENT_MAX_BYTES)
                        .clamp(1, leveler_client_protocol::MINDSPACE_CONTENT_MAX_BYTES);
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace().query_node(
                            space.as_deref(),
                            &node_id,
                            max_bytes,
                            links_offset.unwrap_or_default(),
                        )
                    })
                    .await
                    .map_err(|error| format!("MindSpace node task failed: {error}"))?
                }
                .await;
                let (node, error) = match result {
                    Ok(node) => (Some(Box::new(node)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceNodeLoaded {
                        query_id,
                        node,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ReadMindSpaceRevision {
                session_id,
                query_id,
                space_id,
                node_id,
                revision_id,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    if !mindspace_id_ok(&node_id) || !mindspace_id_ok(&revision_id) {
                        return Err("invalid node or revision id".to_owned());
                    }
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace()
                            .query_revision(space.as_deref(), &node_id, &revision_id)
                    })
                    .await
                    .map_err(|error| format!("MindSpace revision task failed: {error}"))?
                }
                .await;
                let (revision, error) = match result {
                    Ok(revision) => (Some(Box::new(revision)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceRevisionLoaded {
                        query_id,
                        revision,
                        error,
                    });
                Ok(())
            }
            ClientCommand::SearchMindSpace {
                session_id,
                query_id,
                space_id,
                query,
                limit,
                offset,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    let query = query.trim().to_owned();
                    if query.is_empty()
                        || query.chars().count()
                            > leveler_client_protocol::MINDSPACE_SEARCH_QUERY_MAX_CHARS as usize
                    {
                        return Err("search query is empty or too long".to_owned());
                    }
                    let limit = limit
                        .unwrap_or(leveler_client_protocol::MINDSPACE_SEARCH_LIMIT_DEFAULT)
                        .clamp(1, leveler_client_protocol::MINDSPACE_SEARCH_LIMIT_MAX);
                    let offset = offset.unwrap_or(0).min(100_000);
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace()
                            .search(space.as_deref(), &query, limit, offset)
                    })
                    .await
                    .map_err(|error| format!("MindSpace search task failed: {error}"))?
                }
                .await;
                let (page, error) = match result {
                    Ok(page) => (Some(Box::new(page)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceSearchLoaded {
                        query_id,
                        page,
                        error,
                    });
                Ok(())
            }
            ClientCommand::QueryMindSpaceGraph {
                session_id,
                query_id,
                space_id,
                max_nodes,
                max_edges,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    let max_nodes = max_nodes
                        .unwrap_or(leveler_client_protocol::MINDSPACE_GRAPH_NODE_DEFAULT)
                        .clamp(1, leveler_client_protocol::MINDSPACE_GRAPH_NODE_MAX);
                    let max_edges = max_edges
                        .unwrap_or(leveler_client_protocol::MINDSPACE_GRAPH_EDGE_DEFAULT)
                        .clamp(1, leveler_client_protocol::MINDSPACE_GRAPH_EDGE_MAX);
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace()
                            .query_graph(space.as_deref(), max_nodes, max_edges)
                    })
                    .await
                    .map_err(|error| format!("MindSpace graph task failed: {error}"))?
                }
                .await;
                let (graph, error) = match result {
                    Ok(graph) => (Some(Box::new(graph)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceGraphLoaded {
                        query_id,
                        graph,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ListMindSpaceProposals {
                session_id,
                query_id,
                space_id,
                state,
                limit,
                offset,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    if state.as_ref().is_some_and(|value| value.len() > 32) {
                        return Err("invalid proposal state filter".to_owned());
                    }
                    let limit = limit
                        .unwrap_or(leveler_client_protocol::MINDSPACE_PROPOSAL_PAGE_DEFAULT)
                        .clamp(1, leveler_client_protocol::MINDSPACE_PROPOSAL_PAGE_MAX);
                    let offset = offset.unwrap_or(0).min(1_000_000);
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace().query_proposals(
                            space.as_deref(),
                            state.as_deref(),
                            limit,
                            offset,
                        )
                    })
                    .await
                    .map_err(|error| format!("MindSpace proposals task failed: {error}"))?
                }
                .await;
                let (page, error) = match result {
                    Ok(page) => (Some(Box::new(page)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceProposalsLoaded {
                        query_id,
                        page,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ReadMindSpaceProposal {
                session_id,
                query_id,
                space_id,
                proposal_id,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    if !mindspace_id_ok(&proposal_id) {
                        return Err("invalid proposal_id".to_owned());
                    }
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace()
                            .query_proposal(space.as_deref(), &proposal_id)
                    })
                    .await
                    .map_err(|error| format!("MindSpace proposal task failed: {error}"))?
                }
                .await;
                let (proposal, error) = match result {
                    Ok(proposal) => (Some(Box::new(proposal)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceProposalLoaded {
                        query_id,
                        proposal,
                        error,
                    });
                Ok(())
            }
            ClientCommand::DecideMindSpaceProposal {
                session_id,
                query_id,
                space_id,
                proposal_id,
                action,
                expected_content_hash,
                reason,
            } => {
                let invalid = |message: &str| mindspace_failed_action("proposal_decision", message);
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => invalid(&error),
                    Ok(space) => {
                        if !mindspace_id_ok(&proposal_id)
                            || !mindspace_hash_ok(&expected_content_hash)
                        {
                            invalid("invalid proposal id or expected content hash")
                        } else if reason.as_ref().is_some_and(|reason| {
                            reason.chars().count()
                                > leveler_client_protocol::MINDSPACE_REASON_MAX_CHARS as usize
                        }) {
                            invalid("reason is too long")
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().decide_proposal(
                                    space.as_deref(),
                                    &proposal_id,
                                    action,
                                    &expected_content_hash,
                                    reason.as_deref(),
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                invalid(&format!("proposal decision task failed: {error}"))
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::CommitMindSpaceProposal {
                session_id,
                query_id,
                space_id,
                proposal_id,
                expected_content_hash,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("proposal_commit", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&proposal_id)
                            || !mindspace_hash_ok(&expected_content_hash)
                        {
                            mindspace_failed_action(
                                "proposal_commit",
                                "invalid proposal id or expected content hash",
                            )
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().commit_proposal(
                                    space.as_deref(),
                                    &proposal_id,
                                    &expected_content_hash,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "proposal_commit",
                                    &format!("proposal commit task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::ListMindSpaceIssues {
                session_id,
                query_id,
                space_id,
                status,
                kind,
                limit,
                offset,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    if status.as_ref().is_some_and(|value| value.len() > 32)
                        || kind.as_ref().is_some_and(|value| value.len() > 32)
                    {
                        return Err("invalid issue filter".to_owned());
                    }
                    let limit = limit
                        .unwrap_or(leveler_client_protocol::MINDSPACE_ISSUE_PAGE_DEFAULT)
                        .clamp(1, leveler_client_protocol::MINDSPACE_ISSUE_PAGE_MAX);
                    let offset = offset.unwrap_or(0).min(1_000_000);
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace().query_issues(
                            space.as_deref(),
                            status.as_deref(),
                            kind.as_deref(),
                            limit,
                            offset,
                        )
                    })
                    .await
                    .map_err(|error| format!("MindSpace issues task failed: {error}"))?
                }
                .await;
                let (page, error) = match result {
                    Ok(page) => (Some(Box::new(page)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceIssuesLoaded {
                        query_id,
                        page,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ReadMindSpaceIssue {
                session_id,
                query_id,
                space_id,
                issue_id,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    if !mindspace_id_ok(&issue_id) {
                        return Err("invalid issue_id".to_owned());
                    }
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace().query_issue(space.as_deref(), &issue_id)
                    })
                    .await
                    .map_err(|error| format!("MindSpace issue task failed: {error}"))?
                }
                .await;
                let (issue, error) = match result {
                    Ok(issue) => (Some(Box::new(issue)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceIssueLoaded {
                        query_id,
                        issue,
                        error,
                    });
                Ok(())
            }
            ClientCommand::DecideMindSpaceIssue {
                session_id,
                query_id,
                space_id,
                issue_id,
                issue_revision,
                action,
                reason,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("issue_action", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&issue_id) {
                            mindspace_failed_action("issue_action", "invalid issue_id")
                        } else if reason.as_ref().is_some_and(|reason| {
                            reason.chars().count()
                                > leveler_client_protocol::MINDSPACE_REASON_MAX_CHARS as usize
                        }) {
                            mindspace_failed_action("issue_action", "reason is too long")
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().decide_issue(
                                    space.as_deref(),
                                    &issue_id,
                                    issue_revision,
                                    action,
                                    reason.as_deref(),
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "issue_action",
                                    &format!("issue action task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::ReassessMindSpaceIssue {
                session_id,
                query_id,
                space_id,
                issue_id,
                issue_revision,
            } => {
                let prepared = match mindspace_optional_space(&space_id) {
                    Err(error) => Err(error),
                    Ok(space) => {
                        if !mindspace_id_ok(&issue_id) || issue_revision == 0 {
                            Err("invalid issue id or revision".to_owned())
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                crate::mindspace::r3::begin_issue_reassessment(
                                    app.mindspace(),
                                    space.as_deref(),
                                    &issue_id,
                                    issue_revision,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("reassessment request task failed: {error}"))
                            })
                        }
                    }
                };
                match prepared {
                    Err(error) => {
                        let _ = self.events_for(&session_id).send(
                            RuntimeEvent::MindSpaceActionFinished {
                                query_id,
                                action: "issue_reassess".to_owned(),
                                result: Box::new(mindspace_failed_action("issue_reassess", &error)),
                            },
                        );
                    }
                    Ok((issue, operation_id)) => {
                        let accepted = crate::mindspace::r3::issue_reassessment_accepted(&issue);
                        let _ = self.events_for(&session_id).send(
                            RuntimeEvent::MindSpaceActionFinished {
                                query_id: query_id.clone(),
                                action: accepted.action.clone(),
                                result: Box::new(accepted),
                            },
                        );
                        let key = format!("{}:{}", issue.issue_id, operation_id);
                        if self.app.mindspace().try_claim_reassessment_task(&key) {
                            let app = self.app.clone();
                            let events = self.events_for(&session_id);
                            let task_session = session_id.clone();
                            let task_issue = issue.issue_id.clone();
                            let task_space = space_id
                                .as_ref()
                                .map(|value| value.trim().to_owned())
                                .filter(|value| !value.is_empty());
                            let task_operation = operation_id.clone();
                            let task_key = key.clone();
                            tokio::spawn(async move {
                                let (status, proposals, error) =
                                    crate::mindspace::reassessment::run_issue_reassessment(
                                        app.clone(),
                                        task_session,
                                        task_space,
                                        task_issue.clone(),
                                        task_operation,
                                    )
                                    .await;
                                let event =
                                    crate::mindspace::reassessment::reassessment_result_event(
                                        query_id,
                                        &task_issue,
                                        status,
                                        &proposals,
                                        error.as_deref(),
                                    );
                                let _ = events.send(event);
                                app.mindspace().finish_reassessment_task(&task_key);
                            });
                        }
                    }
                }
                Ok(())
            }
            ClientCommand::ReassessMindSpaceProposal {
                session_id,
                query_id,
                space_id,
                proposal_id,
                expected_content_hash,
            } => {
                let prepared = match mindspace_optional_space(&space_id) {
                    Err(error) => Err(error),
                    Ok(space) => {
                        if !mindspace_id_ok(&proposal_id)
                            || !mindspace_hash_ok(&expected_content_hash)
                        {
                            Err("invalid proposal id or expected content hash".to_owned())
                        } else {
                            let app = self.app.clone();
                            let hash_for_request = expected_content_hash.clone();
                            tokio::task::spawn_blocking(move || {
                                crate::mindspace::r3::begin_proposal_reassessment(
                                    app.mindspace(),
                                    space.as_deref(),
                                    &proposal_id,
                                    &hash_for_request,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("reassessment request task failed: {error}"))
                            })
                        }
                    }
                };
                match prepared {
                    Err(error) => {
                        let _ = self.events_for(&session_id).send(
                            RuntimeEvent::MindSpaceActionFinished {
                                query_id,
                                action: "proposal_reassess".to_owned(),
                                result: Box::new(mindspace_failed_action(
                                    "proposal_reassess",
                                    &error,
                                )),
                            },
                        );
                    }
                    Ok((proposal, operation_id)) => {
                        let accepted =
                            crate::mindspace::r3::proposal_reassessment_accepted(&proposal);
                        let _ = self.events_for(&session_id).send(
                            RuntimeEvent::MindSpaceActionFinished {
                                query_id: query_id.clone(),
                                action: accepted.action.clone(),
                                result: Box::new(accepted),
                            },
                        );
                        let key = format!("proposal:{}:{}", proposal.proposal_id, operation_id);
                        if self.app.mindspace().try_claim_reassessment_task(&key) {
                            let app = self.app.clone();
                            let events = self.events_for(&session_id);
                            let task_session = session_id.clone();
                            let task_proposal = proposal.proposal_id.clone();
                            let task_hash = expected_content_hash.clone();
                            let task_space = space_id
                                .as_ref()
                                .map(|value| value.trim().to_owned())
                                .filter(|value| !value.is_empty());
                            let task_operation = operation_id.clone();
                            let task_key = key.clone();
                            tokio::spawn(async move {
                                let (proposals, error) =
                                    crate::mindspace::reassessment::run_proposal_reassessment(
                                        app.clone(),
                                        task_session,
                                        task_space,
                                        task_proposal.clone(),
                                        task_hash,
                                        task_operation,
                                    )
                                    .await;
                                let event =
                                    crate::mindspace::reassessment::proposal_reassessment_result_event(
                                        query_id,
                                        &task_proposal,
                                        &proposals,
                                        error.as_deref(),
                                    );
                                let _ = events.send(event);
                                app.mindspace().finish_reassessment_task(&task_key);
                            });
                        }
                    }
                }
                Ok(())
            }
            ClientCommand::CreateMindSpaceNote {
                session_id,
                query_id,
                space_id,
                directory,
                filename,
                title,
                content,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("create_note", &error),
                    Ok(space) => {
                        let directory_check = mindspace_optional_directory(&directory);
                        let title_ok = !title.trim().is_empty()
                            && title.chars().count()
                                <= leveler_client_protocol::MINDSPACE_TITLE_MAX_CHARS as usize;
                        let filename_ok = filename.as_ref().is_none_or(|value| {
                            value.chars().count()
                                <= leveler_client_protocol::MINDSPACE_FILENAME_MAX_CHARS as usize
                                && value.len()
                                    <= leveler_client_protocol::MINDSPACE_PATH_MAX_BYTES as usize
                        });
                        let content_ok = !content.trim().is_empty()
                            && content.len()
                                <= leveler_client_protocol::MINDSPACE_NOTE_MAX_BYTES as usize;
                        match directory_check {
                            Err(error) => mindspace_failed_action("create_note", &error),
                            Ok(_) if !title_ok || !filename_ok || !content_ok => {
                                mindspace_failed_action(
                                    "create_note",
                                    "title, filename or content is empty or exceeds its bound",
                                )
                            }
                            Ok(directory) => {
                                let app = self.app.clone();
                                let session = session_id.as_str().to_owned();
                                tokio::task::spawn_blocking(move || {
                                    app.mindspace().create_note(
                                        space.as_deref(),
                                        &session,
                                        directory,
                                        filename,
                                        title,
                                        content,
                                    )
                                })
                                .await
                                .unwrap_or_else(|error| {
                                    mindspace_failed_action(
                                        "create_note",
                                        &format!("create note task failed: {error}"),
                                    )
                                })
                            }
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::CreateMindSpaceDirectory {
                session_id,
                query_id,
                space_id,
                parent,
                name,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("create_directory", &error),
                    Ok(space) => {
                        let parent_check = mindspace_optional_directory(&parent);
                        if name.trim().is_empty() || name.len() > 128 || name.contains('\0') {
                            mindspace_failed_action("create_directory", "invalid directory name")
                        } else {
                            match parent_check {
                                Err(error) => mindspace_failed_action("create_directory", &error),
                                Ok(parent) => {
                                    let app = self.app.clone();
                                    let session = session_id.as_str().to_owned();
                                    tokio::task::spawn_blocking(move || {
                                        app.mindspace().create_directory(
                                            space.as_deref(),
                                            &session,
                                            parent,
                                            name,
                                        )
                                    })
                                    .await
                                    .unwrap_or_else(|error| {
                                        mindspace_failed_action(
                                            "create_directory",
                                            &format!("create directory task failed: {error}"),
                                        )
                                    })
                                }
                            }
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::RenameMindSpaceNode {
                session_id,
                query_id,
                space_id,
                node_id,
                new_name,
                expected_content_hash,
                expected_revision_id,
            } => {
                let valid = mindspace_id_ok(&node_id)
                    && !new_name.trim().is_empty()
                    && new_name.len() <= 256
                    && !new_name.contains('\0')
                    && expected_content_hash
                        .as_deref()
                        .is_none_or(mindspace_hash_ok)
                    && expected_revision_id.as_deref().is_none_or(mindspace_id_ok);
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("rename_node", &error),
                    Ok(_) if !valid => {
                        mindspace_failed_action("rename_node", "invalid node id, name or base")
                    }
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().rename_node(
                                space.as_deref(),
                                &session,
                                &node_id,
                                &new_name,
                                expected_content_hash.as_deref(),
                                expected_revision_id.as_deref(),
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "rename_node",
                                &format!("rename node task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::MoveMindSpaceNode {
                session_id,
                query_id,
                space_id,
                node_id,
                target_directory,
                expected_content_hash,
                expected_revision_id,
            } => {
                let valid = mindspace_id_ok(&node_id)
                    && !target_directory.trim().is_empty()
                    && target_directory.len() <= 512
                    && !target_directory.contains('\0')
                    && expected_content_hash
                        .as_deref()
                        .is_none_or(mindspace_hash_ok)
                    && expected_revision_id.as_deref().is_none_or(mindspace_id_ok);
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("move_node", &error),
                    Ok(_) if !valid => {
                        mindspace_failed_action("move_node", "invalid node id, directory or base")
                    }
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().move_node(
                                space.as_deref(),
                                &session,
                                &node_id,
                                &target_directory,
                                expected_content_hash.as_deref(),
                                expected_revision_id.as_deref(),
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "move_node",
                                &format!("move node task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::RenameMindSpaceDirectory {
                session_id,
                query_id,
                space_id,
                directory,
                new_name,
            } => {
                let valid = !directory.trim().is_empty()
                    && directory.len() <= 512
                    && !directory.contains('\0')
                    && !new_name.trim().is_empty()
                    && new_name.len() <= 128
                    && !new_name.contains('\0');
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("rename_directory", &error),
                    Ok(_) if !valid => {
                        mindspace_failed_action("rename_directory", "invalid directory or name")
                    }
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().rename_directory(
                                space.as_deref(),
                                &session,
                                &directory,
                                &new_name,
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "rename_directory",
                                &format!("rename directory task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::MoveMindSpaceDirectory {
                session_id,
                query_id,
                space_id,
                directory,
                target_parent,
            } => {
                let valid = !directory.trim().is_empty()
                    && directory.len() <= 512
                    && !directory.contains('\0')
                    && !target_parent.trim().is_empty()
                    && target_parent.len() <= 512
                    && !target_parent.contains('\0');
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("move_directory", &error),
                    Ok(_) if !valid => {
                        mindspace_failed_action("move_directory", "invalid directory or target")
                    }
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().move_directory(
                                space.as_deref(),
                                &session,
                                &directory,
                                &target_parent,
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "move_directory",
                                &format!("move directory task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::DeleteMindSpaceNode {
                session_id,
                query_id,
                space_id,
                node_id,
                expected_content_hash,
                expected_revision_id,
            } => {
                let valid = mindspace_id_ok(&node_id)
                    && expected_content_hash
                        .as_deref()
                        .is_none_or(mindspace_hash_ok)
                    && expected_revision_id.as_deref().is_none_or(mindspace_id_ok);
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("delete_node", &error),
                    Ok(_) if !valid => {
                        mindspace_failed_action("delete_node", "invalid node id or base")
                    }
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().delete_node(
                                space.as_deref(),
                                &session,
                                &node_id,
                                expected_content_hash.as_deref(),
                                expected_revision_id.as_deref(),
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "delete_node",
                                &format!("delete node task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::DeleteMindSpaceDirectory {
                session_id,
                query_id,
                space_id,
                directory,
            } => {
                let valid = !directory.trim().is_empty()
                    && directory.len() <= 512
                    && !directory.contains('\0');
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("delete_directory", &error),
                    Ok(_) if !valid => {
                        mindspace_failed_action("delete_directory", "invalid directory")
                    }
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace()
                                .delete_directory(space.as_deref(), &session, &directory)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "delete_directory",
                                &format!("delete directory task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::RestoreMindSpaceTrash {
                session_id,
                query_id,
                space_id,
                trash_id,
            } => {
                let valid = mindspace_id_ok(&trash_id) && trash_id.starts_with("op_");
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("restore_trash", &error),
                    Ok(_) if !valid => mindspace_failed_action("restore_trash", "invalid trash id"),
                    Ok(space) => {
                        let app = self.app.clone();
                        let session = session_id.as_str().to_owned();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace()
                                .restore_trash(space.as_deref(), &session, &trash_id)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "restore_trash",
                                &format!("restore trash task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::UpdateMindSpaceNote {
                session_id,
                query_id,
                space_id,
                node_id,
                content,
                expected_content_hash,
                expected_revision_id,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("update_note", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&node_id)
                            || !mindspace_id_ok(&expected_revision_id)
                            || !mindspace_hash_ok(&expected_content_hash)
                        {
                            mindspace_failed_action(
                                "update_note",
                                "invalid node id, base revision or base hash",
                            )
                        } else if content.is_empty()
                            || content.len()
                                > leveler_client_protocol::MINDSPACE_NOTE_MAX_BYTES as usize
                        {
                            mindspace_failed_action(
                                "update_note",
                                "content is empty or exceeds its bound",
                            )
                        } else {
                            let app = self.app.clone();
                            let session = session_id.as_str().to_owned();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().update_note(
                                    space.as_deref(),
                                    &session,
                                    &node_id,
                                    &content,
                                    &expected_content_hash,
                                    &expected_revision_id,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "update_note",
                                    &format!("update note task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::RestoreMindSpaceRevision {
                session_id,
                query_id,
                space_id,
                node_id,
                revision_id,
                expected_content_hash,
                expected_revision_id,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("restore_revision", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&node_id)
                            || !mindspace_id_ok(&revision_id)
                            || !mindspace_id_ok(&expected_revision_id)
                            || !mindspace_hash_ok(&expected_content_hash)
                        {
                            mindspace_failed_action(
                                "restore_revision",
                                "invalid node, revision or base hash",
                            )
                        } else {
                            let app = self.app.clone();
                            let session = session_id.as_str().to_owned();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().restore_revision(
                                    space.as_deref(),
                                    &session,
                                    &node_id,
                                    &revision_id,
                                    &expected_content_hash,
                                    &expected_revision_id,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "restore_revision",
                                    &format!("restore revision task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::SetMindSpaceAutoCommit {
                session_id,
                query_id,
                space_id,
                enabled,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("auto_commit_setting", &error),
                    Ok(space) => {
                        let app = self.app.clone();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().set_auto_commit(space.as_deref(), enabled)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            mindspace_failed_action(
                                "auto_commit_setting",
                                &format!("auto-commit setting task failed: {error}"),
                            )
                        })
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::QueryMindSpaceHealth {
                session_id,
                query_id,
                space_id,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace().query_health(space.as_deref())
                    })
                    .await
                    .map_err(|error| format!("MindSpace health task failed: {error}"))?
                }
                .await;
                let (health, error) = match result {
                    Ok(health) => (Some(Box::new(health)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceHealthLoaded {
                        query_id,
                        health,
                        error,
                    });
                Ok(())
            }
            ClientCommand::PreviewMindSpaceLayoutMigration {
                session_id,
                query_id,
                space_id,
            } => {
                let result: Result<_, String> = async {
                    let space = mindspace_optional_space(&space_id)?;
                    let app = self.app.clone();
                    tokio::task::spawn_blocking(move || {
                        app.mindspace().query_layout_plan(space.as_deref())
                    })
                    .await
                    .map_err(|error| format!("MindSpace layout plan task failed: {error}"))?
                }
                .await;
                let (plan, error) = match result {
                    Ok(plan) => (Some(Box::new(plan)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ =
                    self.events_for(&session_id)
                        .send(RuntimeEvent::MindSpaceLayoutPlanLoaded {
                            query_id,
                            plan,
                            error,
                        });
                Ok(())
            }
            ClientCommand::ApplyMindSpaceLayoutMigration {
                session_id,
                query_id,
                space_id,
                expected_plan_hash,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("migrate_layout", &error),
                    Ok(space) => {
                        if !mindspace_hash_ok(&expected_plan_hash) {
                            mindspace_failed_action("migrate_layout", "invalid plan hash")
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace()
                                    .apply_layout_migration(space.as_deref(), &expected_plan_hash)
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "migrate_layout",
                                    &format!("layout migration task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::ListMindSpaceAssets {
                session_id,
                query_id,
                space_id,
                parse_status,
                limit,
                offset,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => Err(error),
                    Ok(space) => {
                        let filter_ok = parse_status.as_deref().is_none_or(mindspace_id_ok);
                        if !filter_ok {
                            Err("invalid parse_status filter".to_owned())
                        } else {
                            let app = self.app.clone();
                            let limit = limit.unwrap_or(50).clamp(1, 200);
                            let offset = offset.unwrap_or(0);
                            let parse_status = parse_status
                                .as_deref()
                                .map(str::trim)
                                .filter(|value| !value.is_empty())
                                .map(str::to_owned);
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().list_assets(
                                    space.as_deref(),
                                    parse_status.as_deref(),
                                    limit,
                                    offset,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("MindSpace assets task failed: {error}"))
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceAssetsLoaded {
                        query_id,
                        page: result.as_ref().ok().map(|page| Box::new(page.clone())),
                        error: result.err(),
                    });
                Ok(())
            }
            ClientCommand::ReadMindSpaceAsset {
                session_id,
                query_id,
                space_id,
                asset_id,
                max_original_bytes,
                max_chunks,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => Err(error),
                    Ok(space) => {
                        if !mindspace_id_ok(&asset_id) {
                            Err("invalid asset_id".to_owned())
                        } else {
                            let app = self.app.clone();
                            let max_original_bytes =
                                max_original_bytes.unwrap_or(0).min(8 * 1024 * 1024);
                            let max_chunks = max_chunks.unwrap_or(100).clamp(1, 200);
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().read_asset(
                                    space.as_deref(),
                                    &asset_id,
                                    max_original_bytes,
                                    max_chunks,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("MindSpace asset read task failed: {error}"))
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceAssetLoaded {
                        query_id,
                        asset: result.as_ref().ok().map(|detail| Box::new(detail.clone())),
                        error: result.err(),
                    });
                Ok(())
            }
            ClientCommand::SearchMindSpaceAssets {
                session_id,
                query_id,
                space_id,
                query,
                limit,
                offset,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => Err(error),
                    Ok(space) => {
                        let query_trimmed = query.trim();
                        if query_trimmed.is_empty() || query_trimmed.chars().count() > 200 {
                            Err("asset search query must be 1..=200 characters".to_owned())
                        } else {
                            let app = self.app.clone();
                            let query_owned = query_trimmed.to_owned();
                            let limit = limit.unwrap_or(20).clamp(1, 100);
                            let offset = offset.unwrap_or(0);
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().search_assets(
                                    space.as_deref(),
                                    &query_owned,
                                    limit,
                                    offset,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("MindSpace asset search task failed: {error}"))
                            })
                        }
                    }
                };
                let _ =
                    self.events_for(&session_id)
                        .send(RuntimeEvent::MindSpaceAssetSearchLoaded {
                            query_id,
                            page: result.as_ref().ok().map(|page| Box::new(page.clone())),
                            error: result.err(),
                        });
                Ok(())
            }
            ClientCommand::ImportMindSpaceAsset {
                session_id,
                query_id,
                space_id,
                path,
                reference_only,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("import_asset", &error),
                    Ok(space) => {
                        let path_trimmed = path.trim().to_owned();
                        let valid = !path_trimmed.is_empty()
                            && path_trimmed.len() <= 4096
                            && !path_trimmed.chars().any(|ch| ch == '\0' || ch.is_control())
                            && std::path::Path::new(&path_trimmed).is_absolute();
                        if !valid {
                            mindspace_failed_action(
                                "import_asset",
                                "invalid asset path (expected a bounded absolute path)",
                            )
                        } else {
                            let app = self.app.clone();
                            let session_text = session_id.as_str().to_owned();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().import_asset(
                                    space.as_deref(),
                                    Some(&session_text),
                                    &path_trimmed,
                                    reference_only,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "import_asset",
                                    &format!("asset import task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::RetryMindSpaceAsset {
                session_id,
                query_id,
                space_id,
                asset_id,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("parse_asset", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&asset_id) {
                            mindspace_failed_action("parse_asset", "invalid asset_id")
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().retry_asset(space.as_deref(), &asset_id)
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "parse_asset",
                                    &format!("asset retry task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::ExtractMindSpaceAsset {
                session_id,
                query_id,
                space_id,
                asset_id,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("extract_asset", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&asset_id) {
                            mindspace_failed_action("extract_asset", "invalid asset_id")
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().extract_asset(space.as_deref(), &asset_id)
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "extract_asset",
                                    &format!("asset extraction task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::ForgetMindSpaceAsset {
                session_id,
                query_id,
                space_id,
                asset_id,
                expected_content_hash,
                remove_original,
            } => {
                let result = match mindspace_optional_space(&space_id) {
                    Err(error) => mindspace_failed_action("forget_asset", &error),
                    Ok(space) => {
                        if !mindspace_id_ok(&asset_id) || !mindspace_hash_ok(&expected_content_hash)
                        {
                            mindspace_failed_action(
                                "forget_asset",
                                "invalid asset id or expected content hash",
                            )
                        } else {
                            let app = self.app.clone();
                            tokio::task::spawn_blocking(move || {
                                app.mindspace().forget_asset(
                                    space.as_deref(),
                                    &asset_id,
                                    &expected_content_hash,
                                    remove_original,
                                )
                            })
                            .await
                            .unwrap_or_else(|error| {
                                mindspace_failed_action(
                                    "forget_asset",
                                    &format!("asset forget task failed: {error}"),
                                )
                            })
                        }
                    }
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: result.action.clone(),
                        result: Box::new(result),
                    });
                Ok(())
            }
            ClientCommand::ProposeMindSpaceAsset {
                session_id,
                query_id,
                space_id,
                asset_id,
                focus,
            } => {
                let prepared = match mindspace_optional_space(&space_id) {
                    Err(error) => Err(error),
                    Ok(space) => {
                        if !mindspace_id_ok(&asset_id) {
                            Err("invalid asset_id".to_owned())
                        } else {
                            let app = self.app.clone();
                            let session_text = session_id.as_str().to_owned();
                            let request_asset_id = asset_id.clone();
                            let request_focus = focus.clone();
                            tokio::task::spawn_blocking(move || {
                                let (operation_id, accepted) =
                                    app.mindspace().begin_asset_proposal(
                                        space.as_deref(),
                                        &session_text,
                                        &request_asset_id,
                                        request_focus.as_deref(),
                                    )?;
                                Ok::<_, String>((operation_id, accepted, space))
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("asset proposal request task failed: {error}"))
                            })
                        }
                    }
                };
                match prepared {
                    Err(error) => {
                        let _ = self.events_for(&session_id).send(
                            RuntimeEvent::MindSpaceActionFinished {
                                query_id,
                                action: "asset_proposal".to_owned(),
                                result: Box::new(mindspace_failed_action("asset_proposal", &error)),
                            },
                        );
                    }
                    Ok((operation_id, accepted, space)) => {
                        let _ = self.events_for(&session_id).send(
                            RuntimeEvent::MindSpaceActionFinished {
                                query_id: query_id.clone(),
                                action: accepted.action.clone(),
                                result: Box::new(accepted),
                            },
                        );
                        let key = format!("asset:{asset_id}:{operation_id}");
                        if self.app.mindspace().try_claim_reassessment_task(&key) {
                            let app = self.app.clone();
                            let events = self.events_for(&session_id);
                            let task_session = session_id.clone();
                            let task_asset = asset_id.clone();
                            let task_space = space;
                            let task_focus = focus.clone();
                            let task_operation = operation_id.clone();
                            let task_key = key.clone();
                            tokio::spawn(async move {
                                let (proposals, error) =
                                    crate::mindspace::asset::run_asset_proposal(
                                        app.clone(),
                                        task_session,
                                        task_space,
                                        task_asset.clone(),
                                        task_focus,
                                        task_operation,
                                    )
                                    .await;
                                let event = crate::mindspace::asset::asset_proposal_result(
                                    query_id,
                                    &task_asset,
                                    &proposals,
                                    error.as_deref(),
                                );
                                let _ = events.send(event);
                                app.mindspace().finish_reassessment_task(&task_key);
                            });
                        }
                    }
                }
                Ok(())
            }
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id,
                query_id,
                space_id,
                asset_id,
                expected_content_hash,
                kind,
                pages,
                page_range,
                all_pages,
                model,
                question,
                consent,
                reanalyze,
                allow_unknown_remote_retry,
                operation_id,
            } => {
                let validation =
                    (|| -> Result<crate::mindspace::visual::VisualRequestInput, String> {
                        let space = mindspace_optional_space(&space_id)?;
                        let _ = space;
                        if !mindspace_id_ok(&asset_id) {
                            return Err("invalid asset_id".to_owned());
                        }
                        if !mindspace_hash_ok(&expected_content_hash) {
                            return Err("invalid expected_content_hash".to_owned());
                        }
                        if pages.as_ref().is_some_and(|values| {
                            values.len()
                                > usize::from(
                                    leveler_client_protocol::MINDSPACE_VISUAL_PAGES_HARD_MAX,
                                )
                                || values.iter().any(|page| *page == 0 || *page > 2000)
                        }) {
                            return Err("pages list is out of bounds".to_owned());
                        }
                        if let Some(range) = page_range
                            && (range.start == 0
                                || range.end < range.start
                                || range.end > 2000
                                || range.end - range.start + 1
                                    > u32::from(
                                        leveler_client_protocol::MINDSPACE_VISUAL_PAGES_HARD_MAX,
                                    ))
                        {
                            return Err("page_range is out of bounds".to_owned());
                        }
                        if let Some(question) = &question
                            && (question.chars().count()
                                > leveler_client_protocol::MINDSPACE_VISUAL_QUESTION_MAX_CHARS
                                    as usize
                                || question.chars().any(char::is_control))
                        {
                            return Err(
                                "question is too long or contains control characters".to_owned()
                            );
                        }
                        if let Some(model) = &model
                            && (model.len() > 128 || model.chars().any(char::is_control))
                        {
                            return Err("model reference is invalid".to_owned());
                        }
                        if let Some(operation_id) = &operation_id
                            && (operation_id.is_empty()
                                || operation_id.len() > 128
                                || operation_id.chars().any(char::is_control))
                        {
                            return Err("operation_id is invalid".to_owned());
                        }
                        Ok(crate::mindspace::visual::VisualRequestInput {
                            asset_id,
                            expected_content_hash,
                            kind,
                            pages,
                            page_range,
                            all_pages,
                            model,
                            question,
                            consent,
                            reanalyze,
                            allow_unknown_remote_retry,
                            operation_id,
                        })
                    })();
                let outcome = match validation {
                    Err(error) => {
                        let mut result = mindspace_failed_action("visual_analysis", &error);
                        result.error_code = Some("VISUAL_INVALID_REQUEST".to_owned());
                        crate::mindspace::visual::VisualPlanOutcome {
                            result,
                            queued_analysis_ids: Vec::new(),
                            space_id: None,
                            task_id: None,
                            worker_needed: false,
                        }
                    }
                    Ok(input) => {
                        let app = self.app.clone();
                        let requested_space = space_id.clone();
                        tokio::task::spawn_blocking(move || {
                            let runtime = app.mindspace();
                            let scope = crate::mindspace::visual::VisualScope::Runtime {
                                runtime: runtime.clone(),
                                requested_space,
                            };
                            let registry = app.registry();
                            let default = crate::mindspace::visual::runtime_default_model(runtime);
                            crate::mindspace::visual::plan_visual_analysis(
                                &scope,
                                registry.as_ref(),
                                default.as_ref(),
                                input,
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            let mut result = mindspace_failed_action(
                                "visual_analysis",
                                &format!("visual planning task failed: {error}"),
                            );
                            result.error_code = Some("VISUAL_WORKER_FAILED".to_owned());
                            crate::mindspace::visual::VisualPlanOutcome {
                                result,
                                queued_analysis_ids: Vec::new(),
                                space_id: None,
                                task_id: None,
                                worker_needed: false,
                            }
                        })
                    }
                };
                let action = outcome.result.action.clone();
                let queued = outcome.worker_needed;
                let task_id = outcome.task_id.clone();
                let space_for_worker = outcome.space_id.clone();
                let event = RuntimeEvent::MindSpaceActionFinished {
                    query_id,
                    action,
                    result: Box::new(outcome.result),
                };
                let events = self.events_for(&session_id);
                let _ = events.send(event);
                if queued
                    && let Some(task_id) = task_id
                    && let Some(space_id) = space_for_worker
                {
                    let app = self.app.clone();
                    let db = app.open_database().await.ok();
                    let scope = crate::mindspace::visual::VisualScope::Runtime {
                        runtime: app.mindspace().clone(),
                        requested_space: Some(space_id.clone()),
                    };
                    let ctx = crate::mindspace::visual::VisualWorkerContext {
                        scope,
                        space_id,
                        registry: app.registry(),
                        db: db.clone(),
                        session_id: Some(session_id.clone()),
                    };
                    crate::mindspace::visual::spawn_visual_worker(ctx, task_id, Some(events));
                }
                Ok(())
            }
            ClientCommand::ConsentMindSpaceVisualAnalysis {
                session_id,
                query_id,
                space_id,
                asset_id,
                task_id,
                expected_content_hash,
            } => {
                let validation = (|| -> Result<(), String> {
                    let _ = mindspace_optional_space(&space_id)?;
                    if !mindspace_id_ok(&asset_id) {
                        return Err("invalid asset_id".to_owned());
                    }
                    if leveler_mindspace::ids::validate_id("vst", &task_id).is_err() {
                        return Err("invalid visual task_id".to_owned());
                    }
                    if !mindspace_hash_ok(&expected_content_hash) {
                        return Err("invalid expected_content_hash".to_owned());
                    }
                    Ok(())
                })();
                let outcome = match validation {
                    Err(error) => {
                        let mut result = mindspace_failed_action("visual_consent", &error);
                        result.error_code = Some("VISUAL_INVALID_REQUEST".to_owned());
                        crate::mindspace::visual::VisualPlanOutcome {
                            result,
                            queued_analysis_ids: Vec::new(),
                            space_id: None,
                            task_id: None,
                            worker_needed: false,
                        }
                    }
                    Ok(()) => {
                        let app = self.app.clone();
                        let requested_space = space_id.clone();
                        let input = crate::mindspace::visual::VisualConfirmInput {
                            asset_id,
                            task_id,
                            expected_content_hash,
                        };
                        tokio::task::spawn_blocking(move || {
                            let scope = crate::mindspace::visual::VisualScope::Runtime {
                                runtime: app.mindspace().clone(),
                                requested_space,
                            };
                            crate::mindspace::visual::confirm_visual_task(&scope, input)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            let mut result = mindspace_failed_action(
                                "visual_consent",
                                &format!("visual consent task failed: {error}"),
                            );
                            result.error_code = Some("VISUAL_WORKER_FAILED".to_owned());
                            crate::mindspace::visual::VisualPlanOutcome {
                                result,
                                queued_analysis_ids: Vec::new(),
                                space_id: None,
                                task_id: None,
                                worker_needed: false,
                            }
                        })
                    }
                };
                let action = outcome.result.action.clone();
                let queued = outcome.worker_needed;
                let task_id = outcome.task_id.clone();
                let space_for_worker = outcome.space_id.clone();
                let event = RuntimeEvent::MindSpaceActionFinished {
                    query_id,
                    action,
                    result: Box::new(outcome.result),
                };
                let events = self.events_for(&session_id);
                let _ = events.send(event);
                if queued
                    && let Some(task_id) = task_id
                    && let Some(space_id) = space_for_worker
                {
                    let app = self.app.clone();
                    let db = app.open_database().await.ok();
                    let scope = crate::mindspace::visual::VisualScope::Runtime {
                        runtime: app.mindspace().clone(),
                        requested_space: Some(space_id.clone()),
                    };
                    let ctx = crate::mindspace::visual::VisualWorkerContext {
                        scope,
                        space_id,
                        registry: app.registry(),
                        db: db.clone(),
                        session_id: Some(session_id.clone()),
                    };
                    crate::mindspace::visual::spawn_visual_worker(ctx, task_id, Some(events));
                }
                Ok(())
            }
            ClientCommand::CancelMindSpaceVisualAnalysis {
                session_id,
                query_id,
                space_id,
                asset_id,
                task_id,
            } => {
                let validation = (|| -> Result<(), String> {
                    let _ = mindspace_optional_space(&space_id)?;
                    if !mindspace_id_ok(&asset_id) {
                        return Err("invalid asset_id".to_owned());
                    }
                    if let Some(task_id) = &task_id
                        && leveler_mindspace::ids::validate_id("vst", task_id).is_err()
                    {
                        return Err("invalid visual task_id".to_owned());
                    }
                    Ok(())
                })();
                let outcome = match validation {
                    Err(error) => crate::mindspace::visual::VisualCancelOutcome {
                        result: {
                            let mut result = mindspace_failed_action("visual_cancel", &error);
                            result.error_code = Some("VISUAL_INVALID_REQUEST".to_owned());
                            result
                        },
                        running_analysis_ids: Vec::new(),
                    },
                    Ok(()) => {
                        let app = self.app.clone();
                        let requested_space = space_id.clone();
                        tokio::task::spawn_blocking(move || {
                            let scope = crate::mindspace::visual::VisualScope::Runtime {
                                runtime: app.mindspace().clone(),
                                requested_space,
                            };
                            crate::mindspace::visual::cancel_visual_task(
                                &scope,
                                &asset_id,
                                task_id.as_deref(),
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            crate::mindspace::visual::VisualCancelOutcome {
                                result: {
                                    let mut result = mindspace_failed_action(
                                        "visual_cancel",
                                        &format!("visual cancel task failed: {error}"),
                                    );
                                    result.error_code = Some("VISUAL_WORKER_FAILED".to_owned());
                                    result
                                },
                                running_analysis_ids: Vec::new(),
                            }
                        })
                    }
                };
                for analysis_id in &outcome.running_analysis_ids {
                    self.app.mindspace().cancel_visual_token(analysis_id);
                }
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceActionFinished {
                        query_id,
                        action: outcome.result.action.clone(),
                        result: Box::new(outcome.result),
                    });
                Ok(())
            }
            ClientCommand::QueryMindSpaceBackups {
                session_id,
                query_id,
                space_id,
            } => {
                let outcome = match mindspace_optional_space(&space_id) {
                    Ok(_) => {
                        let app = self.app.clone();
                        tokio::task::spawn_blocking(move || app.mindspace().list_backups())
                            .await
                            .unwrap_or_else(|error| {
                                Err(format!("MindSpace backup list task failed: {error}"))
                            })
                    }
                    Err(error) => Err(error),
                };
                let (list, error) = match outcome {
                    Ok(list) => (Some(Box::new(list)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceBackupsLoaded {
                        query_id,
                        list,
                        error,
                    });
                Ok(())
            }
            ClientCommand::CreateMindSpaceBackup {
                session_id,
                query_id,
                space_id,
            } => {
                let outcome = match mindspace_optional_space(&space_id) {
                    Ok(space) => {
                        let app = self.app.clone();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().create_backup(space.as_deref())
                        })
                        .await
                        .unwrap_or_else(|error| {
                            Err(format!("MindSpace backup task failed: {error}"))
                        })
                    }
                    Err(error) => Err(error),
                };
                let (result, error) = match outcome {
                    Ok(result) => (Some(Box::new(result)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceBackupFinished {
                        query_id,
                        result,
                        error,
                    });
                Ok(())
            }
            ClientCommand::VerifyMindSpaceBackup {
                session_id,
                query_id,
                space_id,
                backup_id,
            } => {
                let outcome = match mindspace_optional_space(&space_id) {
                    Ok(_) => {
                        let app = self.app.clone();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().verify_backup(&backup_id)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            Err(format!("MindSpace backup verify task failed: {error}"))
                        })
                    }
                    Err(error) => Err(error),
                };
                let (report, error) = match outcome {
                    Ok(report) => (Some(Box::new(report)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self.events_for(&session_id).send(
                    RuntimeEvent::MindSpaceBackupVerifyFinished {
                        query_id,
                        report,
                        error,
                    },
                );
                Ok(())
            }
            ClientCommand::PreviewMindSpaceRestore {
                session_id,
                query_id,
                space_id,
                backup_id,
                replace_existing,
                allow_forget_revival,
            } => {
                let outcome = match mindspace_optional_space(&space_id) {
                    Ok(_) => {
                        let app = self.app.clone();
                        tokio::task::spawn_blocking(move || {
                            app.mindspace().restore_preflight(
                                &backup_id,
                                replace_existing,
                                allow_forget_revival,
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            Err(format!("MindSpace restore preflight task failed: {error}"))
                        })
                    }
                    Err(error) => Err(error),
                };
                let (preflight, error) = match outcome {
                    Ok(preflight) => (Some(Box::new(preflight)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self.events_for(&session_id).send(
                    RuntimeEvent::MindSpaceRestorePreflightLoaded {
                        query_id,
                        preflight,
                        error,
                    },
                );
                Ok(())
            }
            ClientCommand::ApplyMindSpaceRestore {
                session_id,
                query_id,
                space_id,
                backup_id,
                replace_existing,
                allow_forget_revival,
            } => {
                let outcome = if self.active.load().0 > 0 {
                    Err(
                        "restore is blocked while a turn is running; finish or stop it first"
                            .to_owned(),
                    )
                } else {
                    match mindspace_optional_space(&space_id) {
                        Ok(_) => {
                            self.app
                                .mindspace()
                                .apply_restore(&backup_id, replace_existing, allow_forget_revival)
                                .await
                        }
                        Err(error) => Err(error),
                    }
                };
                let (outcome, error) = match outcome {
                    Ok(outcome) => (Some(Box::new(outcome)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceRestoreFinished {
                        query_id,
                        outcome,
                        error,
                    });
                Ok(())
            }
            ClientCommand::QueryMindSpaceCutover {
                session_id,
                query_id,
                direction,
            } => {
                let direction = match direction {
                    leveler_client_protocol::UiMindSpaceCutoverDirection::ToMindSpace => {
                        crate::mindspace::cutover::CutoverDirection::ToMindSpace
                    }
                    leveler_client_protocol::UiMindSpaceCutoverDirection::ToLegacy => {
                        crate::mindspace::cutover::CutoverDirection::ToLegacy
                    }
                };
                let app = self.app.clone();
                let outcome =
                    tokio::task::spawn_blocking(move || app.mindspace().cutover_view(direction))
                        .await
                        .unwrap_or_else(|error| {
                            Err(format!("MindSpace cutover status task failed: {error}"))
                        });
                let (view, error) = match outcome {
                    Ok(view) => (Some(Box::new(view)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceCutoverLoaded {
                        query_id,
                        view,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ApplyMindSpaceCutover {
                session_id,
                query_id,
                direction,
            } => {
                let direction = match direction {
                    leveler_client_protocol::UiMindSpaceCutoverDirection::ToMindSpace => {
                        crate::mindspace::cutover::CutoverDirection::ToMindSpace
                    }
                    leveler_client_protocol::UiMindSpaceCutoverDirection::ToLegacy => {
                        crate::mindspace::cutover::CutoverDirection::ToLegacy
                    }
                };
                let outcome = if self.active.load().0 > 0 {
                    Err("backend switch is blocked while a turn is running; finish or stop it first"
                        .to_owned())
                } else {
                    self.app.mindspace().apply_cutover(direction).await
                };
                let (outcome, error) = match outcome {
                    Ok(outcome) => (Some(Box::new(outcome)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceCutoverFinished {
                        query_id,
                        outcome,
                        error,
                    });
                Ok(())
            }
            ClientCommand::QueryMindSpaceUsage {
                session_id,
                query_id,
                since,
                until,
            } => {
                let outcome =
                    crate::mindspace::maintenance::usage_summary(&self.app, since, until).await;
                let (usage, error) = match outcome {
                    Ok(usage) => (Some(Box::new(usage)), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MindSpaceUsageLoaded {
                        query_id,
                        usage,
                        error,
                    });
                Ok(())
            }
            ClientCommand::RunMemoryDream {
                session_id,
                query_id,
                batch,
            } => {
                let (db, model) = match self.memory_action_context(&session_id).await {
                    Ok(context) => context,
                    Err(error) => {
                        let _ =
                            self.events_for(&session_id)
                                .send(RuntimeEvent::MemoryActionFinished {
                                    query_id,
                                    result: UiMemoryActionResult {
                                        action: dream_action_name(batch).to_owned(),
                                        ok: false,
                                        message: error,
                                        dream: None,
                                    },
                                });
                        return Ok(());
                    }
                };
                let mindspace = self.app.mindspace().clone();
                let events = self.events_for(&session_id);
                // A Dream can run for minutes. It owns the dream worker slot,
                // so the command returns at once and the settled outcome
                // arrives as one event. `batch` shares the incremental memory
                // Dream pass (the legacy topic consolidation loop is retired).
                tokio::spawn(async move {
                    let (ok, message) = mindspace
                        .run_memory_dream_manual(&db, &session_id, &model)
                        .await;
                    let result = UiMemoryActionResult {
                        action: dream_action_name(batch).to_owned(),
                        ok,
                        message,
                        dream: None,
                    };
                    let _ = events.send(RuntimeEvent::MemoryActionFinished { query_id, result });
                });
                Ok(())
            }
            ClientCommand::FlushMemory {
                session_id,
                query_id,
            } => {
                let (db, model) = match self.memory_action_context(&session_id).await {
                    Ok(context) => context,
                    Err(error) => {
                        let _ =
                            self.events_for(&session_id)
                                .send(RuntimeEvent::MemoryActionFinished {
                                    query_id,
                                    result: UiMemoryActionResult {
                                        action: "flush".to_owned(),
                                        ok: false,
                                        message: error,
                                        dream: None,
                                    },
                                });
                        return Ok(());
                    }
                };
                let memory = self.app.memory().clone();
                let mindspace = self.app.mindspace().clone();
                let events = self.events_for(&session_id);
                tokio::spawn(async move {
                    let outcome = memory
                        .flush_capture(&mindspace, &db, &session_id, &model)
                        .await;
                    let _ = events.send(RuntimeEvent::MemoryActionFinished {
                        query_id,
                        result: UiMemoryActionResult {
                            action: "flush".to_owned(),
                            ok: outcome.succeeded(),
                            message: outcome.message(),
                            dream: None,
                        },
                    });
                });
                Ok(())
            }
            ClientCommand::ToggleMemory {
                session_id,
                query_id,
                enabled,
            } => {
                // A session-scoped preference, not a config write: the
                // configured rollout still decides whether memory may run.
                let result = match self.app.memory().set_session_enabled(&session_id, enabled) {
                    Ok(config) if enabled => UiMemoryActionResult {
                        action: "toggle".to_owned(),
                        ok: true,
                        message: format!(
                            "Memory is on for this session (rollout: {}).",
                            config.rollout.as_str()
                        ),
                        dream: None,
                                        },
                    Ok(_) => UiMemoryActionResult {
                        action: "toggle".to_owned(),
                        ok: true,
                        message: "Memory is paused for this session. Turns during the pause are not captured later.".to_owned(),
                        dream: None,
                                        },
                    Err(error) => UiMemoryActionResult {
                        action: "toggle".to_owned(),
                        ok: false,
                        message: error,
                        dream: None,
                                        },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::ForgetMemory {
                session_id,
                query_id,
                scope,
                path,
                content_hash,
            } => {
                let result = self
                    .app
                    .memory()
                    .forget_ui_file(&scope, &path, &content_hash)
                    .await;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::CorrectMemoryFact {
                session_id,
                query_id,
                path,
                fact,
                new_fact,
            } => {
                let result = match self
                    .app
                    .memory()
                    .update_memory_fact_for_session(
                        Some(session_id.as_str()),
                        &path,
                        &fact,
                        &new_fact,
                    )
                    .await
                {
                    Ok(outcome) if outcome.applied() => UiMemoryActionResult {
                        action: "correct_fact".to_owned(),
                        ok: true,
                        message: format!("Corrected fact in {}.", outcome.path),
                        dream: None,
                    },
                    Ok(outcome) => UiMemoryActionResult {
                        action: "correct_fact".to_owned(),
                        ok: false,
                        message: outcome.reason.unwrap_or_else(|| {
                            format!("The fact was not changed ({}).", outcome.status)
                        }),
                        dream: None,
                    },
                    Err(error) => UiMemoryActionResult {
                        action: "correct_fact".to_owned(),
                        ok: false,
                        message: error,
                        dream: None,
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::ForgetMemoryFact {
                session_id,
                query_id,
                scope,
                path,
                content_hash,
                fact,
            } => {
                let result = async {
                    let preview = self
                        .app
                        .memory()
                        .read_ui_file_for_session(Some(session_id.as_str()), &scope, &path)
                        .await;
                    if let Some(error) = preview.error.as_deref() {
                        return UiMemoryActionResult {
                            action: "forget_fact".to_owned(),
                            ok: false,
                            message: error.to_owned(),
                            dream: None,
                        };
                    }
                    if preview.content_hash != content_hash {
                        return UiMemoryActionResult {
                            action: "forget_fact".to_owned(),
                            ok: false,
                            message: "forget refused: the note changed since it was inspected; refresh and try again".to_owned(),
                            dream: None,
                        };
                    }
                    match self
                        .app
                        .memory()
                        .forget_outcome_for_session(
                            Some(session_id.as_str()),
                            &path,
                            Some(&fact),
                        )
                        .await
                    {
                        Ok(report) => UiMemoryActionResult {
                            action: "forget_fact".to_owned(),
                            ok: true,
                            message: report.message,
                            dream: None,
                        },
                        Err(error) => UiMemoryActionResult {
                            action: "forget_fact".to_owned(),
                            ok: false,
                            message: error,
                            dream: None,
                        },
                    }
                }
                .await;
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::ArchiveMemory {
                session_id,
                query_id,
                path,
            } => {
                let result = match self
                    .app
                    .memory()
                    .transition_memory_for_session(Some(&session_id), &path, "archived")
                    .await
                {
                    Ok(outcome) if outcome.applied() => UiMemoryActionResult {
                        action: "archive".to_owned(),
                        ok: true,
                        message: format!("Archived {}.", outcome.path),
                        dream: None,
                    },
                    Ok(outcome) => UiMemoryActionResult {
                        action: "archive".to_owned(),
                        ok: false,
                        message: outcome.reason.unwrap_or_else(|| {
                            format!("Archive was not applied ({}).", outcome.status)
                        }),
                        dream: None,
                    },
                    Err(error) => UiMemoryActionResult {
                        action: "archive".to_owned(),
                        ok: false,
                        message: error,
                        dream: None,
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::RestoreMemory {
                session_id,
                query_id,
                path,
            } => {
                let result = match self
                    .app
                    .memory()
                    .transition_memory_for_session(Some(&session_id), &path, "active")
                    .await
                {
                    Ok(outcome) if outcome.applied() => UiMemoryActionResult {
                        action: "restore".to_owned(),
                        ok: true,
                        message: format!("Restored {} to active.", outcome.path),
                        dream: None,
                    },
                    Ok(outcome) => UiMemoryActionResult {
                        action: "restore".to_owned(),
                        ok: false,
                        message: outcome.reason.unwrap_or_else(|| {
                            format!("Restore was not applied ({}).", outcome.status)
                        }),
                        dream: None,
                    },
                    Err(error) => UiMemoryActionResult {
                        action: "restore".to_owned(),
                        ok: false,
                        message: error,
                        dream: None,
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::PromoteMemory {
                session_id,
                query_id,
                paths,
                title,
                content,
                directory,
            } => {
                let directory = directory.as_deref().unwrap_or("03-Knowledge");
                let result = match self
                    .app
                    .memory()
                    .promote_memory_for_session(
                        Some(session_id.as_str()),
                        &paths,
                        directory,
                        &title,
                        &content,
                    )
                    .await
                {
                    Ok(outcome) if outcome.status == "applied" || outcome.status == "unchanged" => {
                        UiMemoryActionResult {
                            action: "promote".to_owned(),
                            ok: true,
                            message: format!(
                                "Promoted to knowledge: {} ({} memory note(s) archived).",
                                outcome.knowledge_path,
                                outcome.archived_memory_notes.len()
                            ),
                            dream: None,
                        }
                    }
                    Ok(outcome) => UiMemoryActionResult {
                        action: "promote".to_owned(),
                        ok: false,
                        message: format!("Promotion was not applied ({}).", outcome.status),
                        dream: None,
                    },
                    Err(error) => UiMemoryActionResult {
                        action: "promote".to_owned(),
                        ok: false,
                        message: error,
                        dream: None,
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::ControlMemoryDream {
                session_id,
                query_id,
                action,
            } => {
                let memory = self.app.memory();
                let (ok, message) = match action {
                    MemoryDreamControl::Status => (true, String::new()),
                    MemoryDreamControl::Pause => match memory.pause_dream().await {
                        Ok(changed) => (
                            true,
                            if changed {
                                "Memory Dream paused."
                            } else {
                                "Memory Dream was already paused."
                            }
                            .to_owned(),
                        ),
                        Err(error) => (false, error),
                    },
                    MemoryDreamControl::Resume => match memory.resume_dream().await {
                        Ok(changed) => (
                            true,
                            if changed {
                                "Memory Dream resumed."
                            } else {
                                "Memory Dream was not paused."
                            }
                            .to_owned(),
                        ),
                        Err(error) => (false, error),
                    },
                    MemoryDreamControl::Cancel => match memory.cancel_dream().await {
                        Ok(changed) => (
                            true,
                            if changed {
                                "Memory Dream cancel requested."
                            } else {
                                "No memory Dream pass is running; nothing to cancel."
                            }
                            .to_owned(),
                        ),
                        Err(error) => (false, error),
                    },
                };
                let dream = memory.dream_status().await.ok().and_then(|value| {
                    serde_json::from_value::<leveler_client_protocol::UiMemoryDreamState>(value)
                        .ok()
                });
                let result = UiMemoryActionResult {
                    action: action.as_str().to_owned(),
                    ok,
                    message,
                    dream,
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::ReindexMemory {
                session_id,
                query_id,
            } => {
                let result = match self.app.memory().reindex_memory().await {
                    Ok(message) => UiMemoryActionResult {
                        action: "reindex".to_owned(),
                        ok: true,
                        message,
                        dream: None,
                    },
                    Err(error) => UiMemoryActionResult {
                        action: "reindex".to_owned(),
                        ok: false,
                        message: error,
                        dream: None,
                    },
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::MemoryActionFinished { query_id, result });
                Ok(())
            }
            ClientCommand::QueryObservability {
                session_id,
                query_id,
                center_seq,
                before,
                after,
            } => {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                match crate::observability::query_observability(
                    &db,
                    &session_id,
                    center_seq,
                    before,
                    after,
                )
                .await
                {
                    Ok(observation) => {
                        // Echo the caller's token. `None` is a 1.5 query:
                        // still serve the read model; current clients will not
                        // treat the response as owned.
                        let _ =
                            self.events_for(&session_id)
                                .send(RuntimeEvent::ObservabilityLoaded {
                                    query_id,
                                    observation,
                                });
                    }
                    Err(error) => {
                        self.notify_error(&session_id, format!("observability: {error}"));
                    }
                }
                Ok(())
            }
            ClientCommand::QueryChildHistory {
                session_id,
                child_id,
                query_id,
            } => {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                let record = crate::children::load_child_session(&db, &session_id, &child_id)
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?
                    .ok_or_else(|| {
                        ClientError::Rejected("子 Agent 不存在或不属于当前会话".to_string())
                    })?;
                let entries = crate::children::history_entries(&session_id, &record.prior);
                let reason = record
                    .read_only
                    .then(|| "该子 Agent 没有独立会话历史，只能只读查看".to_string());
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::ChildHistoryLoaded {
                        query_id,
                        session_id,
                        child_id,
                        entries,
                        read_only: record.read_only,
                        reason,
                    });
                Ok(())
            }
            ClientCommand::SubmitChildMessage {
                session_id,
                child_id,
                content,
            } => {
                self.handle_submit_child_message(session_id, child_id, content)
                    .await
            }
            ClientCommand::QueryChildContribution {
                session_id,
                child_id,
                query_id,
            } => {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                let stores = leveler_storage::EngineStores::from_database(&db);
                let ledger =
                    crate::contribution_query::last_ledger(stores.events.as_ref(), &session_id)
                        .await;
                // Role and profile are the child's own facts and are not in
                // the ledger; recover them from the spawn event rather than
                // guessing from the id shape.
                let (role, profile_id, capabilities) = crate::contribution_query::child_identity(
                    stores.events.as_ref(),
                    &session_id,
                    &child_id,
                )
                .await;
                let detail = crate::contribution_query::project_child_contribution(
                    ledger.as_ref(),
                    &child_id,
                    &role,
                    profile_id,
                    capabilities,
                );
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::ChildContributionLoaded { query_id, detail });
                Ok(())
            }
            ClientCommand::Recap { session_id } => {
                let config = self.runtime_config(&session_id).await?;
                let model = require_model(&config, &session_id)?;
                self.spawn_recap(session_id, model);
                Ok(())
            }
            ClientCommand::ListUnfinishedGoals {
                session_id,
                query_id,
            } => {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                let stores = leveler_storage::EngineStores::from_database(&db);
                let runtime = self
                    .app
                    .runtime_id()
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                let goals = crate::goal_discovery::list_unfinished_goals(&stores, &runtime)
                    .await
                    .map(|found| {
                        found
                            .into_iter()
                            .map(|g| leveler_client_protocol::UiUnfinishedGoal {
                                goal_id: g.goal.id.as_str().to_string(),
                                objective: g.goal.objective.clone(),
                                session_id: g.session_id.as_str().to_string(),
                                opened_at: g.goal.opened_at.to_rfc3339(),
                                windows_run: g.goal.windows_run,
                                ours: g.ours,
                                driving: g.driving,
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::UnfinishedGoalsLoaded { query_id, goals });
                Ok(())
            }
            ClientCommand::QuerySessionHistory {
                session_id,
                query_id,
            } => {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                match crate::session_history::load_session_history(&db, &session_id).await {
                    Ok((entries, omitted_turns)) => {
                        let _ =
                            self.events_for(&session_id)
                                .send(RuntimeEvent::SessionHistoryLoaded {
                                    query_id,
                                    session_id: session_id.clone(),
                                    entries,
                                    omitted_turns,
                                });
                    }
                    Err(error) => {
                        self.notify_error(&session_id, format!("session history: {error}"));
                    }
                }
                Ok(())
            }
            ClientCommand::QueryToolOutput {
                session_id,
                query_id,
                call_id,
                index,
                offset,
                max_bytes,
            } => {
                // The transcript is the authority for what the model actually
                // received. A result the runtime never persisted has no full
                // text to serve, and the answer says so instead of inventing
                // an empty one.
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                let stored = crate::tool_output::stored_result(&db, &session_id, &call_id)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
                let store = crate::tool_output::artifact_store(&self.app);
                let output = crate::tool_output::project(
                    &call_id,
                    stored.as_ref(),
                    index,
                    offset,
                    max_bytes,
                    &store,
                );
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::ToolOutputLoaded {
                        query_id,
                        session_id: session_id.clone(),
                        output,
                    });
                Ok(())
            }
            ClientCommand::ListSkills {
                session_id,
                query_id,
            } => {
                // The same registry the turn will read. A list answer is a
                // read of the current files and store, deliberately not a
                // cached projection: a client that reopens this page sees an
                // edited or deleted package on the next query.
                let (skills, problems) = self.app.list_skills();
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::SkillsLoaded {
                        query_id,
                        skills,
                        problems,
                    });
                Ok(())
            }
            ClientCommand::GetSkill {
                session_id,
                name,
                query_id,
            } => {
                // Inspection only. Untrusted content returned here is framed
                // for the person reviewing it; it is never admitted to a turn
                // by this command.
                let (skill, error) = match self.app.get_skill(&name) {
                    Ok(detail) => (Some(detail), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self
                    .events_for(&session_id)
                    .send(RuntimeEvent::SkillLoaded {
                        query_id,
                        name,
                        skill,
                        error,
                    });
                Ok(())
            }
            ClientCommand::ShutdownWhenIdle { reason } => {
                // Stop admitting new work FIRST: without this the runtime can
                // be kept alive indefinitely by a stream of arriving turns and
                // the replacement never happens.
                self.shutting_down
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                *self
                    .retiring_reason
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason);
                tracing::info!(?reason, "runtime retiring once work drains");
                spawn_retire_drain(self);
                Ok(())
            }
            ClientCommand::ForceRetire { reason } => {
                // The explicit escape from a drain that cannot finish. Same
                // commit point as `ShutdownWhenIdle` — stop admitting work and
                // arm the drain — plus cancelling the turns this runtime owns
                // so they reach a terminal now.
                //
                // Background work is deliberately NOT cancelled: it is a
                // user-launched process a handover must not destroy. If any is
                // alive the drain still waits for it, so a force-retire can
                // never silently kill `cargo build` or a dev server.
                self.shutting_down
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                *self
                    .retiring_reason
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason);
                tracing::info!(
                    ?reason,
                    "runtime force-retiring; cancelling its own active turns"
                );
                self.active.cancel_all();
                spawn_force_retire_drain(self);
                Ok(())
            }
            ClientCommand::ReloadConfig { query_id } => self.reload_runtime_config(query_id).await,
            ClientCommand::Quit => {
                self.shutting_down
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                self.finish_shutdown(true).await
            }
        }
    }

    async fn deliver_protocol_with_source(
        &self,
        envelope: leveler_client_protocol::ProtocolEnvelope<CommandEnvelope>,
        source: leveler_client_protocol::CommandSource,
    ) -> Result<(), ClientError> {
        let envelope = envelope
            .into_body()
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        self.deliver_with_source(envelope, source).await
    }

    async fn deliver(&self, envelope: CommandEnvelope) -> Result<(), ClientError> {
        self.deliver_with_source(
            envelope,
            leveler_client_protocol::CommandSource::TrustedLocalInteractive,
        )
        .await
    }
    fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.events.subscribe()
    }

    fn subscribe_session(&self, session_id: &SessionId) -> broadcast::Receiver<RuntimeEvent> {
        let receiver = self.events_for(session_id).subscribe();
        self.app.session_wakeup_notify().notify_one();
        receiver
    }

    async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
        // A session this process did not create may already have run an agent
        // in an earlier process. It gets no FullAccess baseline, so nothing in
        // it can be auto-adopted; `/trust` remains the human surface.
        self.app
            .register_resumed_definition_session(session_id.as_str());
        // A crash between the durable answer and its continuation leaves the
        // goal owed with nobody driving it. Opening the session is the moment
        // to finish that work — the user does not retype anything, and the
        // snapshot then reports the window as running. The check is narrow and
        // idempotent; a failure is logged and does not hide the session.
        if let Err(error) = self.resume_owed_clarification(session_id).await {
            tracing::warn!(
                %error,
                session = %session_id,
                "could not resume a clarification continuation left owed by a crash"
            );
        }
        // Startup recovery (Execution Host reconciliation) must never own the
        // first snapshot. A healthy host settles inside this bounded grace and
        // the snapshot is complete; a stalled host leaves it `running`, and the
        // projection below uses the durable/local facts it already has instead
        // of making the client wait on an RPC that may not answer.
        let startup_recovery = self.app.wait_startup_recovery().await;
        // Phase times include pool checkout and SQLite busy-wait. They are not
        // a separate pool-acquire measurement: the pool handle stays inside
        // the storage crate.
        struct SnapshotPhases {
            session: String,
            started: std::time::Instant,
            db_open_ms: u64,
            settings_ms: u64,
            messages_ms: u64,
        }
        impl Drop for SnapshotPhases {
            fn drop(&mut self) {
                let elapsed_ms = self.started.elapsed().as_millis() as u64;
                tracing::debug!(
                    session = %self.session,
                    elapsed_ms,
                    db_open_ms = self.db_open_ms,
                    settings_ms = self.settings_ms,
                    messages_ms = self.messages_ms,
                    "snapshot phases"
                );
                if elapsed_ms >= 1_000 {
                    tracing::warn!(
                        session = %self.session,
                        elapsed_ms,
                        db_open_ms = self.db_open_ms,
                        settings_ms = self.settings_ms,
                        messages_ms = self.messages_ms,
                        "snapshot was slow inside the runtime"
                    );
                }
            }
        }
        let mut phases = SnapshotPhases {
            session: session_id.as_str().to_string(),
            started: std::time::Instant::now(),
            db_open_ms: 0,
            settings_ms: 0,
            messages_ms: 0,
        };
        let db_started = std::time::Instant::now();
        let db = self
            .app
            .open_database()
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?;
        phases.db_open_ms = db_started.elapsed().as_millis() as u64;
        let settings_started = std::time::Instant::now();
        let settings = SessionRepository::new(&db)
            .settings_snapshot(session_id)
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?
            .ok_or_else(|| ClientError::SessionNotFound(session_id.clone()))?;
        phases.settings_ms = settings_started.elapsed().as_millis() as u64;
        let mut config = self.config_from_settings(session_id, &settings)?;
        let last_sequence = settings.sequence;
        let record = settings.session;
        let identity = self
            .app
            .session_identity_view(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        if identity
            .as_ref()
            .is_some_and(|identity| identity.kind == "bot")
        {
            if let Some(identity) = &identity {
                self.bot_sessions.lock().unwrap().insert(
                    session_id.clone(),
                    leveler_client_protocol::BotId::new(identity.id.clone()),
                );
            }
            if let Ok(Some(bot)) = self.app.session_bot_record(session_id).await {
                // The display reflects the effective ceiling; a running turn
                // keeps the mode it started with until its next decision.
                config.mode =
                    crate::bot::policy::clamp_runtime_mode(config.mode, bot.config.permission_mode);
            }
        }

        // The journal is read BEFORE the transcript. The two are one fact at
        // the moment an input is delivered: the transcript append and the
        // `pending -> consumed` transition commit in one transaction. Reading
        // the transcript first opened a window where the append landed in
        // between, so the row was absent from the transcript AND already
        // `consumed` in the journal — a snapshot that lost an input its own
        // history showed as delivered. This order makes that window close the
        // other way: a row still pending here may appear in the later
        // transcript read, and the identity dedup below keeps the delivered
        // copy.
        let journal = SessionInputRepository::new(&db)
            .all(session_id)
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?;
        let messages_started = std::time::Instant::now();
        let payloads = MessageRepository::new(&db)
            .load_with_input_ids(session_id)
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?;
        phases.messages_ms = messages_started.elapsed().as_millis() as u64;
        let mut messages: Vec<UiMessage> = payloads
            .iter()
            .enumerate()
            .filter_map(|(i, (payload, input_id))| {
                ui_message_at(payload, Some(i as u64), input_id.as_deref())
            })
            .collect();
        // Journal rows that are not in the transcript yet (or never will be)
        // are still part of what the user typed. A reopened client must see
        // them, with the same identity the live events used. A row whose id
        // the transcript already carries is skipped: that IS its delivery
        // projection, and adding the journal copy again would duplicate one
        // input.
        let transcript_ids: std::collections::HashSet<String> = messages
            .iter()
            .map(|message| message.id.as_str().to_string())
            .collect();
        for row in journal {
            if transcript_ids.contains(&row.id) {
                continue;
            }
            let kind = match row.state {
                SessionInputState::Pending | SessionInputState::Promoted => {
                    UiMessageKind::PendingInput
                }
                SessionInputState::Cancelled => UiMessageKind::CancelledInput,
                // Its transcript row already carries this identity.
                SessionInputState::Consumed => continue,
            };
            messages.push(UiMessage {
                id: MessageId::new(row.id),
                role: UiRole::User,
                text: row.content,
                ordinal: None,
                kind: Some(kind),
                images: 0,
                image_refs: Vec::new(),
            });
        }

        let mut available_models = self.app.model_refs();
        available_models.sort_by_key(|m| m.to_string());

        // A live turn keeps the model it started with, even when a reload has
        // already changed the session's NEXT model. Reporting the next model as
        // if it were executing would name a model that is sending nothing.
        // `None` is a deterministic-only session: the snapshot says so rather
        // than naming a model nobody configured.
        let model = self
            .active
            .run_model(session_id)
            .or_else(|| config.model.clone());
        let model_switch = self.model_switch_state(session_id, &model, &config.model);
        let profile = match model.as_ref() {
            Some(model) => self.app.registry().profile(model).await.ok(),
            None => None,
        };
        // Whether the current model accepts images (spec §42).
        let vision = profile
            .as_ref()
            .map(|p| p.effective_route_capabilities().vision)
            .unwrap_or(false);
        let thinking = ui_thinking_state(profile.as_ref(), config.thinking);

        let stores = leveler_storage::EngineStores::from_database(&db);
        let mut pending_interactions = Vec::new();
        pending_interactions.extend(
            self.pending
                .lock()
                .unwrap()
                .values()
                .filter(|pending| pending.binding.session_id == *session_id)
                .map(|pending| {
                    leveler_client_protocol::UiPendingInteraction::Approval(pending.request.clone())
                }),
        );
        pending_interactions.extend(
            self.pending_clarify
                .lock()
                .unwrap()
                .values()
                .filter(|pending| pending.binding.session_id == *session_id)
                .map(|pending| {
                    leveler_client_protocol::UiPendingInteraction::Clarification(
                        pending.request.clone(),
                    )
                }),
        );
        pending_interactions.extend(
            self.pending_trust
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .filter(|pending| pending.session_id == *session_id)
                .map(|pending| {
                    leveler_client_protocol::UiPendingInteraction::DefinitionTrust(
                        pending.request.clone(),
                    )
                }),
        );
        // A question outlives the turn that asked it. When no live turn owns
        // the session, the durable pending rows are the authority: a client
        // that reconnects after a restart restores a card it can still answer,
        // and the answer re-enters the goal. Live entries win by id.
        if !self.active.is_running(session_id) {
            let live: std::collections::HashSet<String> = pending_interactions
                .iter()
                .map(|item| match item {
                    leveler_client_protocol::UiPendingInteraction::Approval(request) => {
                        request.id.as_str().to_string()
                    }
                    leveler_client_protocol::UiPendingInteraction::Clarification(request) => {
                        request.id.as_str().to_string()
                    }
                    leveler_client_protocol::UiPendingInteraction::DefinitionTrust(request) => {
                        request.id.as_str().to_string()
                    }
                })
                .collect();
            let log = leveler_engine::EventLog::new(stores.events.as_ref(), session_id.clone());
            let pending = log
                .pending_clarifications()
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            for request in pending
                .into_iter()
                .filter(|request| request.is_actionable())
            {
                if live.contains(request.id.as_str()) {
                    continue;
                }
                pending_interactions.push(
                    leveler_client_protocol::UiPendingInteraction::Clarification(
                        crate::prompt_bridge::ui_clarification_request(
                            request.id,
                            request.question,
                            request.options,
                            &request.questions,
                        ),
                    ),
                );
            }
        }
        pending_interactions.sort_by_key(|item| match item {
            leveler_client_protocol::UiPendingInteraction::Approval(request) => {
                request.id.as_str().to_string()
            }
            leveler_client_protocol::UiPendingInteraction::Clarification(request) => {
                request.id.as_str().to_string()
            }
            leveler_client_protocol::UiPendingInteraction::DefinitionTrust(request) => {
                request.id.as_str().to_string()
            }
        });

        let user_shells = self.user_shells.snapshot(session_id);
        let history = if self.active.is_running(session_id)
            && !user_shells.iter().any(|shell| shell.status == "running")
        {
            let (entries, omitted_turns) =
                crate::session_history::load_session_history(&db, session_id)
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?;
            (!entries.is_empty()).then_some(leveler_client_protocol::UiSessionHistory {
                entries,
                omitted_turns,
            })
        } else {
            None
        };
        let live = self.live_views.view(session_id);
        let checkpoints = self.checkpoints.list(session_id);

        // Long-goal P3: durable goal recaps survive the process, so a
        // reopened client re-renders them from the persisted rows — same
        // projection as the live event, oldest boundary first.
        let mut recaps = Vec::new();

        let runtime_active = self.active.is_running(session_id);
        let plan = projected_plan(&stores, session_id, live.plan).await?;
        // A goal that still owes work is the durable identity behind an
        // explicit task, whether it was opened by `/goal` or committed from a
        // Chat turn. The snapshot carries it so a reconnecting client restores
        // the task badge and objective, not just the transcript.
        let mut execution_task = None;
        if let Ok(Some(task)) = stores.tasks.task_for_session(session_id).await
            && let Ok(goals) = stores.goals.for_task(&task).await
        {
            for goal in &goals {
                if let Ok(rows) = stores.goal_checkpoints.for_goal(&goal.id).await {
                    recaps.extend(rows.iter().map(crate::goal_recap::project_goal_recap));
                }
            }
            recaps.sort_by(|a, b| {
                a.transcript_ordinal
                    .cmp(&b.transcript_ordinal)
                    .then_with(|| a.created_at.cmp(&b.created_at))
            });
            // Which owed goal this snapshot is about: the one the running
            // turn was opened for when there is one. A paused goal and a new
            // executing goal can be owed at the same time, and "first running
            // row" would show the paused one's wait while the other runs.
            let executing = if runtime_active {
                leveler_storage::TurnRepository::new(&db)
                    .list_running(Some(session_id))
                    .await
                    .ok()
                    .and_then(|turns| crate::session_projection::running_turn_goal(&turns))
            } else {
                None
            };
            execution_task =
                crate::session_projection::project_execution_goal(&goals, executing.as_ref()).map(
                    |goal| leveler_client_protocol::UiExecutionTask {
                        goal_id: goal.id.to_string(),
                        objective: goal.objective.clone(),
                        // A live turn in this session is not proof that THIS
                        // goal runs: a chat round following a blocked window
                        // leaves the goal owed, not executing.
                        running: crate::session_projection::goal_window_running(
                            goal,
                            executing.as_ref(),
                            runtime_active,
                            collaboration_routes_submit_to_goal(&config.collaboration),
                        ),
                        user_paused: goal.user_paused_at.is_some(),
                    },
                );
        }
        let facts = db
            .session_facts_for(session_id)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .ok_or_else(|| ClientError::SessionNotFound(session_id.clone()))?;
        let title = crate::session_projection::project_title(
            facts.session.title.as_deref(),
            &facts.session.goal,
            facts.first_user_text.as_deref(),
        );
        let probe = crate::runtime_boot::StateDirBootLiveness::new(&self.app.layout.state_dir);
        let (task_status, task_terminal) = crate::session_projection::project_task(
            &facts,
            &probe,
            runtime_active,
            !pending_interactions.is_empty(),
        )?;
        let status = session_status_wire(record.status, task_status, runtime_active);

        // The crash window: starts with no finish. A call is only crash
        // residue when no live turn owns it — while a turn runs here, its open
        // calls are ordinary in-flight work. An admission that never started a
        // turn (a submission the recovery gate refused) is not live work, so
        // its evidence must still be reported. A turn whose owner boot cannot
        // be probed keeps its `Unknown` state rather than being called
        // interrupted.
        let interrupted_tool_calls = project_interrupted_tool_calls(
            &db,
            &facts,
            &probe,
            session_id,
            self.active.has_started_turn(session_id),
        )
        .await?;

        // Unlike the best-effort fields above, a child row that cannot be
        // decoded fails the snapshot: it is canonical history, and every other
        // reader of it (restart reconciliation, observability) refuses corrupt
        // rows rather than showing a partial truth as the whole one.
        let live_followups = self
            .followup_cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|children| {
                children
                    .keys()
                    .cloned()
                    .collect::<std::collections::HashSet<_>>()
            })
            .unwrap_or_default();
        let children = crate::children::project_children_with_live(
            &db,
            session_id,
            runtime_active,
            &live_followups,
        )
        .await
        .map_err(|e| ClientError::Runtime(e.to_string()))?;
        let active_background_tasks: Vec<leveler_client_protocol::UiActiveBackgroundTask> =
            if startup_recovery.permits_host_reads() {
                self.app
                    .background_tasks()
                    .try_active_snapshots()
                    .await
                    .map_err(ClientError::Runtime)?
            } else {
                self.app
                    .background_tasks()
                    .local_active_snapshots_for_scope(session_id.as_str())
                    .await
            }
            .into_iter()
            .filter(|task| task.owner_scope.as_deref() == Some(session_id.as_str()))
            .map(|task| leveler_client_protocol::UiActiveBackgroundTask {
                task_id: task.id,
                program: task.program,
                args: task.args,
                elapsed_ms: task.duration_ms,
                pid: task.pid,
                ready_evidence: task.ready.map(|ready| ready.evidence),
                lifetime: Some(task.lifetime.as_str().to_string()),
            })
            .collect();
        #[cfg(target_os = "macos")]
        let active_background_tasks = self.recordings.extend(session_id, active_background_tasks);
        // The full reconciled view: a reconnect must be able to tell a
        // finished task from one that died with its runtime, not just list
        // what is still alive. A snapshot is also a catch-up boundary: the
        // client can reconnect to a session with no turn ever starting, so the
        // durable record must be completed here, not only at a turn boundary.
        reconcile_background_evidence(&self.app, session_id).await;
        let hosted_terminal = hosted_terminal_facts(&self.app, session_id);
        let owner_lost = hosted_owner_lost_facts(&self.app, session_id);
        let background_tasks = project_background_tasks(
            &db,
            &probe,
            session_id,
            &active_background_tasks,
            &hosted_terminal,
            &owner_lost,
        )
        .await?;
        let foreign_origin = project_foreign_origin(&db, session_id).await;
        let execution_workspace = if self.app.layout.primary_workspace().is_none() {
            crate::managed_workspace::ready_path(&db, session_id)
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
        } else {
            None
        };

        Ok(UiSessionSnapshot {
            identity,
            history,
            id: session_id.clone(),
            execution_workspace,
            repository: crate::session_projection::project_workspace_path(
                record.repository.as_deref(),
            ),
            task_status: Some(task_status),
            task_terminal,
            goal: record.goal,
            title: Some(title),
            model,
            configured_model: config.model.clone(),
            model_switch,
            mode: protocol_mode(config.mode),
            permission_contract: protocol_contract(config.permission_contract),
            branch: self
                .app
                .layout
                .primary_workspace()
                .and_then(detect_branch_label),
            status: status.to_string(),
            finalization_stage: runtime_active.then_some(live.finalization_stage).flatten(),
            messages,
            pending_interactions,
            available_models,
            vision,
            last_sequence,
            latest_turn_ordinal: facts.turns.last().map(|turn| turn.ordinal),
            active_tools: live.active_tools,
            interrupted_tool_calls,
            active_background_tasks,
            background_tasks,
            plan,
            diff: live.diff,
            checkpoints,
            recaps,
            user_shells: {
                let live = user_shells;
                let live_ids: std::collections::HashSet<_> =
                    live.iter().map(|shell| shell.id.clone()).collect();
                let mut restored = crate::user_shell::restore_from_events(&db, session_id)
                    .await
                    .map_err(ClientError::Runtime)?;
                restored.retain(|shell| !live_ids.contains(&shell.id));
                restored.extend(live);
                restored
            },
            completion_report: live.completion_report,
            thinking,
            work_profile: Some("single".into()),
            collaboration: Some(config.collaboration.clone()),
            execution_task,
            children,
            foreign_origin,
            startup_recovery: self.app.startup_recovery_wire(),
        })
    }
}

/// Project the session's crash window for a client snapshot.
///
/// A `tool_call_started` with no `tool_call_finished` is either ordinary live
/// work (a turn that actually started here, or a running turn another live
/// runtime owns) or crash residue. Only residue is reported. Liveness of a turn
/// whose boot cannot be probed stays `Unknown`; it is never labelled
/// interrupted.
async fn project_interrupted_tool_calls(
    db: &leveler_storage::Database,
    facts: &leveler_storage::SessionFacts,
    probe: &dyn BootLivenessProbe,
    session_id: &SessionId,
    turn_running: bool,
) -> Result<Vec<UiInterruptedToolCall>, ClientError> {
    if turn_running {
        return Ok(Vec::new());
    }
    let running_liveness: HashMap<&str, BootLiveness> = facts
        .turns
        .iter()
        .filter(|turn| turn.status == "running")
        .map(|turn| {
            let liveness = turn
                .owner_boot_id
                .as_deref()
                .map(BootId::new)
                .map(|boot| probe.liveness(&boot))
                .unwrap_or(BootLiveness::Unknown);
            (turn.id.as_str(), liveness)
        })
        .collect();
    Ok(leveler_engine::EventLog::new(db, session_id.clone())
        .dangling_tool_calls()
        .await
        .map_err(|error| ClientError::Runtime(error.to_string()))?
        .into_iter()
        .filter_map(|call| {
            let state = match call.turn_id.as_deref() {
                Some(turn) => match running_liveness.get(turn) {
                    // Another live process still owns this call.
                    Some(BootLiveness::Alive) => return None,
                    Some(BootLiveness::Dead) => UiInterruptedCallState::Interrupted,
                    Some(BootLiveness::Unknown) => UiInterruptedCallState::Unknown,
                    // A turn that is no longer running cannot still be
                    // executing its call.
                    None => UiInterruptedCallState::Interrupted,
                },
                // Legacy rows carry no turn attribution; claiming a definite
                // interruption would be a guess.
                None => UiInterruptedCallState::Unknown,
            };
            Some(UiInterruptedToolCall {
                call_id: call.call_id,
                tool: call.name,
                pending_approval: call.pending_approval,
                state,
            })
        })
        .collect())
}

/// Reconcile this session's background tasks from durable facts and the live
/// registry.
///
/// A missing live entry is not a terminal state: the process may have exited,
/// been cancelled, or died with the runtime that hosted it. Only a durable
/// terminal row — or the Execution Host's archived process fact, when its
/// stable identity agrees with the start — says how a task ended; without one,
/// the owning boot's liveness separates `Lost` from `Unknown`. A live entry
/// never gets a terminal it does not have: the snapshot reports what it can
/// prove, not what would be convenient.
///
/// A task the Execution Host marked owner-lost is `Lost` even when a live
/// process still exists: the process cannot deliver its result to the runtime
/// generation that admitted it, so presenting it as this runtime's Running work
/// would be a false claim. Its duration ends at the proven loss.
async fn project_background_tasks(
    db: &leveler_storage::Database,
    probe: &dyn BootLivenessProbe,
    session_id: &SessionId,
    live: &[leveler_client_protocol::UiActiveBackgroundTask],
    hosted_terminal: &[leveler_execution::BackgroundTaskSnapshot],
    owner_lost: &[leveler_execution::BackgroundTaskSnapshot],
) -> Result<Vec<leveler_client_protocol::UiBackgroundTaskRecord>, ClientError> {
    use leveler_client_protocol::{UiBackgroundTaskRecord, UiBackgroundTaskState};

    let facts = leveler_engine::EventLog::new(db, session_id.clone())
        .background_task_facts()
        .await
        .map_err(|error| ClientError::Runtime(error.to_string()))?;

    let turn_ids: Vec<String> = facts
        .iter()
        .filter_map(|fact| fact.turn_id.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let turns: HashMap<String, leveler_storage::TurnRecord> = if turn_ids.is_empty() {
        HashMap::new()
    } else {
        leveler_storage::TurnRepository::new(db)
            .list_by_ids(session_id, &turn_ids)
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .into_iter()
            .map(|turn| (turn.id.clone(), turn))
            .collect()
    };
    let mut liveness: HashMap<String, BootLiveness> = HashMap::new();
    let mut boot_of = |turn_id: &str| -> Option<BootLiveness> {
        let boot = turns.get(turn_id)?.owner_boot_id.clone()?;
        Some(
            *liveness
                .entry(boot.clone())
                .or_insert_with(|| probe.liveness(&BootId::new(boot.as_str()))),
        )
    };

    let live_by_id: HashMap<&str, &leveler_client_protocol::UiActiveBackgroundTask> = live
        .iter()
        .map(|task| (task.task_id.as_str(), task))
        .collect();
    let mut hosted_by_id: HashMap<&str, Vec<&leveler_execution::BackgroundTaskSnapshot>> =
        HashMap::new();
    for task in hosted_terminal {
        hosted_by_id.entry(task.id.as_str()).or_default().push(task);
    }
    let lost_by_id: HashMap<&str, &leveler_execution::BackgroundTaskSnapshot> = owner_lost
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();

    // One record per id. Repeated ids are an identity conflict, not two
    // tasks: the client keys its chrome by task id, and neither the live
    // process nor a terminal row can be attributed to one start safely.
    let mut starts_by_id: HashMap<&str, Vec<&leveler_engine::BackgroundTaskFact>> = HashMap::new();
    for fact in &facts {
        starts_by_id
            .entry(fact.task_id.as_str())
            .or_default()
            .push(fact);
    }

    let mut records: Vec<UiBackgroundTaskRecord> = Vec::new();
    let mut emitted: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for fact in &facts {
        if !emitted.insert(fact.task_id.as_str()) {
            continue;
        }
        let starts = &starts_by_id[fact.task_id.as_str()];
        let latest = starts.last().copied().unwrap_or(fact);
        // The host's archive may close a start the engine never recorded a
        // terminal for. It is evidence only when its stable identity agrees:
        // exactly one archived record, for this task id, started by THIS call.
        // A record that cannot be attributed is an identity conflict, never a
        // completion.
        let hosted =
            hosted_by_id
                .get(fact.task_id.as_str())
                .and_then(|records| match records.as_slice() {
                    [record] if record.origin_call_id.as_deref() == Some(fact.call_id.as_str()) => {
                        Some(*record)
                    }
                    _ => None,
                });
        let hosted_conflict = fact.terminal.is_none()
            && hosted_by_id.contains_key(fact.task_id.as_str())
            && hosted.is_none();
        let lost = lost_by_id.get(fact.task_id.as_str()).copied();
        // An owner-lost task is not live work of this runtime even while its
        // process runs, so it never creates the live/terminal conflict case.
        let live_here = live_by_id.contains_key(fact.task_id.as_str()) && lost.is_none();
        let is_conflict = starts.len() > 1
            || hosted_conflict
            || (live_here && (starts.iter().any(|s| s.terminal.is_some()) || hosted.is_some()));
        let state = if is_conflict {
            UiBackgroundTaskState::Conflict
        } else if let Some(terminal) = &fact.terminal {
            terminal_state(terminal)
        } else if let Some(record) = hosted {
            proven_terminal_state(
                Some(record.status),
                record.exit_code,
                record.status != leveler_execution::BackgroundTaskStatus::Exited
                    || record.exit_code != Some(0),
            )
        } else if lost.is_some() {
            UiBackgroundTaskState::Lost
        } else if live_here {
            UiBackgroundTaskState::Running
        } else {
            match latest.turn_id.as_deref().and_then(&mut boot_of) {
                Some(BootLiveness::Dead) => UiBackgroundTaskState::Lost,
                // A live boot that no longer holds the task, an unprobed boot,
                // and a start without attribution all leave the state open.
                Some(BootLiveness::Alive | BootLiveness::Unknown) | None => {
                    UiBackgroundTaskState::Unknown
                }
            }
        };
        let (exit_code, output, output_truncated) = if state == UiBackgroundTaskState::Conflict {
            (None, String::new(), false)
        } else if let Some(terminal) = &fact.terminal {
            (
                terminal.exit_code,
                terminal.output.clone(),
                terminal.output_truncated,
            )
        } else if let Some(record) = hosted {
            // Same tail bound the durable fact uses, so a reconnect and a
            // later turn boundary describe the result identically.
            let (output, output_truncated) = output_tail(&record.log, record.log_truncated);
            (record.exit_code, output, output_truncated)
        } else if let Some(task) = lost {
            let (output, output_truncated) = output_tail(&task.log, task.log_truncated);
            (None, output, output_truncated)
        } else {
            (None, String::new(), false)
        };
        let duration_ms = match state {
            UiBackgroundTaskState::Conflict => None,
            UiBackgroundTaskState::Running => live_by_id
                .get(fact.task_id.as_str())
                .map(|task| task.elapsed_ms),
            UiBackgroundTaskState::Lost => lost.map(|task| task.duration_ms),
            UiBackgroundTaskState::Completed
            | UiBackgroundTaskState::Failed
            | UiBackgroundTaskState::Cancelled
            | UiBackgroundTaskState::Unknown => hosted.map(|record| record.duration_ms),
        };
        records.push(UiBackgroundTaskRecord {
            task_id: fact.task_id.clone(),
            call_id: (state != UiBackgroundTaskState::Conflict).then(|| fact.call_id.clone()),
            program: latest.program.clone(),
            args: latest.args.clone(),
            lifetime: (!latest.lifetime.is_empty()).then(|| latest.lifetime.clone()),
            state,
            exit_code,
            output,
            output_truncated,
            duration_ms,
        });
    }

    // A live task with no durable start (a log written before starts were
    // recorded) is still running work; dropping it would be a silent loss.
    for task in live {
        if starts_by_id.contains_key(task.task_id.as_str())
            || lost_by_id.contains_key(task.task_id.as_str())
        {
            continue;
        }
        records.push(UiBackgroundTaskRecord {
            task_id: task.task_id.clone(),
            call_id: None,
            program: task.program.clone(),
            args: task.args.clone(),
            lifetime: task.lifetime.clone(),
            state: UiBackgroundTaskState::Running,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            duration_ms: Some(task.elapsed_ms),
        });
    }

    // An owner-lost task whose start never reached the engine log is still a
    // real execution: the host admitted it, and the process may still be
    // running for a generation that is gone. Dropping it would erase work the
    // user started; reporting it Running would claim an owner that does not
    // exist. Lost is the only honest record.
    for task in owner_lost {
        if starts_by_id.contains_key(task.id.as_str()) {
            continue;
        }
        let (output, output_truncated) = output_tail(&task.log, task.log_truncated);
        records.push(UiBackgroundTaskRecord {
            task_id: task.id.clone(),
            call_id: task.origin_call_id.clone(),
            program: task.program.clone(),
            args: task.args.clone(),
            lifetime: Some(task.lifetime.as_str().to_string()),
            state: UiBackgroundTaskState::Lost,
            exit_code: None,
            output,
            output_truncated,
            duration_ms: Some(task.duration_ms),
        });
    }
    Ok(records)
}

/// The bounded output tail retained with a durable fact, so every projection
/// describes the same result with the same bound.
fn output_tail(log: &str, log_truncated: bool) -> (String, bool) {
    const OUTPUT_TAIL_BYTES: usize = 4096;
    let start = leveler_core::ceil_char_boundary(log, log.len().saturating_sub(OUTPUT_TAIL_BYTES));
    (log[start..].to_owned(), log_truncated || start != 0)
}

/// Read a durable terminal as the state it proves. A zero exit is the only
/// pass; a killed or unknown runtime status is never folded into one.
fn terminal_state(
    terminal: &leveler_engine::BackgroundTaskTerminal,
) -> leveler_client_protocol::UiBackgroundTaskState {
    proven_terminal_state(terminal.status, terminal.exit_code, terminal.is_error)
}

/// The same reading from a bare process fact, so the engine's durable row and
/// the Execution Host's archive cannot describe one outcome two ways.
fn proven_terminal_state(
    status: Option<leveler_execution::BackgroundTaskStatus>,
    exit_code: Option<i32>,
    is_error: bool,
) -> leveler_client_protocol::UiBackgroundTaskState {
    use leveler_client_protocol::UiBackgroundTaskState;
    match status {
        Some(leveler_execution::BackgroundTaskStatus::Killed) => UiBackgroundTaskState::Cancelled,
        Some(leveler_execution::BackgroundTaskStatus::Unknown) => UiBackgroundTaskState::Unknown,
        Some(leveler_execution::BackgroundTaskStatus::Exited) => match exit_code {
            Some(0) => UiBackgroundTaskState::Completed,
            Some(_) => UiBackgroundTaskState::Failed,
            // Exited without an established code is not a pass and not a
            // proven failure.
            None => UiBackgroundTaskState::Unknown,
        },
        // `is_error` is the runtime's own terminal reading for rows written
        // before the status was recorded; it is never invented here.
        Some(leveler_execution::BackgroundTaskStatus::Running)
        | Some(leveler_execution::BackgroundTaskStatus::Killing) => UiBackgroundTaskState::Unknown,
        None => match exit_code {
            Some(0) => UiBackgroundTaskState::Completed,
            Some(_) => UiBackgroundTaskState::Failed,
            None if is_error => UiBackgroundTaskState::Failed,
            None => UiBackgroundTaskState::Unknown,
        },
    }
}

/// Arm the process-retire drain: once nothing is still owed, end the process.
/// Shared by `ShutdownWhenIdle` and `ForceRetire`, so both reach the same
/// quiescence reading the client waits on.
fn spawn_retire_drain(runtime: &InProcessRuntimeClient) {
    let Some(token) = runtime.process_shutdown.clone() else {
        return;
    };
    let active = runtime.active.clone();
    let background = runtime.app.background_tasks().clone();
    tokio::spawn(async move {
        // Idle means nothing is still owed: no turn running and no
        // runtime-owned background task alive. A turn ending is not enough — a
        // local background build outliving its turn is exactly the work a
        // replacement would destroy. A task owned by the persistent Execution
        // Host (a dev server or watcher) is NOT part of this: it outlives the
        // generation that launched it, so the replacement keeps it alive.
        // The SAME reading `runtime_info` reports, so a client that keeps
        // asking sees the drain reach zero.
        loop {
            match runtime_quiescence(&active, &background).await {
                Ok(state) if state.quiescent() => break,
                Ok(_) => {}
                Err(error) => tracing::error!(%error, "cannot observe retiring runtime blockers"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        tracing::info!("runtime idle; retiring");
        token.cancel();
    });
}

/// Arm the FORCE-retire drain.
///
/// Unlike [`spawn_retire_drain`], this does NOT wait for main turns to reach a
/// terminal: the user has decided a turn that will never terminate must not
/// block the update. It DOES still wait for runtime-owned background work — a
/// handover must never silently destroy a user-launched local process. Only the
/// persistent Execution Host's own services survive the replacement. The replacement generation
/// reconciles the persisted `running` turn left behind (the existing
/// ended-boot reaper), so nothing is lost that a clean exit would have kept.
fn spawn_force_retire_drain(runtime: &InProcessRuntimeClient) {
    let Some(token) = runtime.process_shutdown.clone() else {
        return;
    };
    let background = runtime.app.background_tasks().clone();
    tokio::spawn(async move {
        loop {
            match background.try_update_blockers().await {
                Ok(blockers) if blockers.is_empty() => break,
                Ok(_) => {}
                Err(error) => tracing::error!(%error, "cannot observe update blockers"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        tracing::info!("background work settled; force-retiring");
        token.cancel();
    });
}

impl InProcessRuntimeClient {
    /// Trusted raw sends and receipted deliveries share the same live
    /// approval boundary. Peer updates can predate the next driver tick.
    async fn check_live_approval(
        &self,
        session: &SessionId,
        id: &leveler_core::ApprovalId,
    ) -> Result<(), ClientError> {
        if self
            .pending
            .lock()
            .unwrap()
            .get(id)
            .is_none_or(|p| &p.binding.session_id != session)
        {
            return Err(ClientError::Runtime(
                "pending approval not found or already resolved".into(),
            ));
        }
        let ceiling = match self.app.bot_approval_ceiling(session).await {
            Ok(Some(mode)) => mode,
            Ok(None) => return Ok(()),
            Err(reason) => {
                self.pending.lock().unwrap().remove(id);
                let _ = self.events_for(session).send(RuntimeEvent::Notification {
                    level: leveler_client_protocol::NotificationLevel::Warning,
                    message: reason.clone(),
                });
                return Err(ClientError::Runtime(reason));
            }
        };
        let Some(live) = self.app.live_permission_profile(session.as_str()) else {
            return Ok(());
        };
        let clamped = crate::bot::policy::clamp_runtime_mode(live, ceiling);
        if clamped != live {
            self.app
                .set_live_permission_profile(session.as_str(), clamped);
            supersede_pending_approvals(&self.pending, session);
            return Err(ClientError::Runtime(
                "Bot permissions changed; answer the current approval".into(),
            ));
        }
        Ok(())
    }

    /// Dispatch a delivered command with the trust class assigned by the
    /// transport that received it. Human-only consent decisions are accepted
    /// only from a trusted local interactive surface.
    async fn deliver_with_source(
        &self,
        envelope: CommandEnvelope,
        source: leveler_client_protocol::CommandSource,
    ) -> Result<(), ClientError> {
        use sha2::{Digest, Sha256};
        // Bind the envelope to its payload before anything keys off its session:
        // version and receipt checks use `envelope.session_id`, so a command
        // whose own target differs must be rejected up front — never check A but
        // act on B (a future authorization boundary). Session-less commands
        // (approval/clarification answers, global queries) carry no target here.
        if let Some(target) = envelope.command.session_id()
            && target != &envelope.session_id
        {
            return Err(ClientError::Runtime(format!(
                "envelope/command session mismatch: envelope targets {}, command targets {}",
                envelope.session_id.as_str(),
                target.as_str()
            )));
        }

        // Session-less commands (global queries like `RequestSessionList`,
        // `Quit`) carry no session target, so they must not be receipted: the
        // command_receipts.session_id foreign key requires a real session row,
        // and clients send these with an empty session id, which
        // would violate that FK. They are idempotent global dispatches — run
        // them directly, skipping the per-session dedup machinery.
        // A legacy clarification answer may omit its own session field; it
        // still belongs to the envelope's session and must go through pending
        // binding validation rather than the session-less fast path.
        if envelope.command.session_id().is_none()
            && !matches!(envelope.command, ClientCommand::AnswerClarification { .. })
        {
            return self.send(envelope.command).await;
        }

        // Requester-scoped global commands (Bot, Group, Worker, Task and
        // automation management, Schedule, MCP, Settings and session-list
        // queries) name a requester session only so their reply event can be
        // routed back. The multi-host TUI router relays such a command to the
        // Host that owns the target resource while the requester session lives
        // on another Host; that Host has no `sessions` row for the requester,
        // so `command_receipts.session_id` cannot represent it (foreign key).
        // They carry their own domain-level request identity and are safe to
        // dispatch directly, exactly like the session-less global queries.
        if is_requester_global_command(&envelope.command) {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|e| ClientError::Runtime(e.to_string()))?;
            let local = leveler_storage::SessionRepository::new(&db)
                .get(&envelope.session_id)
                .await
                .map_err(|e| ClientError::Runtime(e.to_string()))?
                .is_some();
            if !local {
                return self.send(envelope.command).await;
            }
        }

        let db = self
            .app
            .open_database()
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?;

        let receipts = leveler_storage::CommandReceiptRepository::new(&db);
        let command_bytes = serde_json::to_vec(&envelope.command)
            .map_err(|e| ClientError::Runtime(format!("cannot fingerprint command: {e}")))?;
        let command_fingerprint = format!("{:x}", Sha256::digest(command_bytes));
        match receipts
            .classify_terminal(
                &envelope.command_id,
                &envelope.session_id,
                &command_fingerprint,
            )
            .await
            .map_err(|e| ClientError::Runtime(e.to_string()))?
        {
            Some(leveler_storage::Admission::AlreadyCompleted) => return Ok(()),
            Some(leveler_storage::Admission::Unresolvable) => {
                return Err(unresolvable(&envelope.command_id));
            }
            Some(leveler_storage::Admission::Uncertain) => {
                return self
                    .answer_unsettled(&receipts, &envelope, &command_fingerprint)
                    .await;
            }
            Some(leveler_storage::Admission::Conflict) => {
                return Err(ClientError::Runtime(format!(
                    "command id {} is already bound to a different session or payload",
                    envelope.command_id.as_str()
                )));
            }
            _ => {}
        }

        // Request-id commands do not carry a session in their payload. Validate
        // first deliveries/retryable failures against the live pending binding;
        // a completed identical receipt above is already authoritative.
        let pending_session = match &envelope.command {
            ClientCommand::ApprovalDecision { request_id, .. } => self
                .pending
                .lock()
                .unwrap()
                .get(request_id)
                .map(|pending| pending.binding.session_id.clone()),
            ClientCommand::AnswerClarification { request_id, .. } => self
                .pending_clarify
                .lock()
                .unwrap()
                .get(request_id)
                .map(|pending| pending.binding.session_id.clone()),
            _ => None,
        };
        if matches!(
            &envelope.command,
            ClientCommand::ApprovalDecision { .. } | ClientCommand::AnswerClarification { .. }
        ) {
            validate_pending_session(&envelope.session_id, pending_session)?;
        }
        // Human-only consent and the request's offered decisions are enforced
        // here, before a receipt or a decision is consumed. The transport
        // assigned `source`; no wire field can claim it.
        if let ClientCommand::ApprovalDecision {
            request_id,
            decision,
            ..
        } = &envelope.command
        {
            let waiting_session = {
                let pending = self.pending.lock().unwrap();
                let Some(entry) = pending.get(request_id) else {
                    return Err(ClientError::Runtime(
                        "pending approval not found or already resolved".to_string(),
                    ));
                };
                crate::prompt_bridge::approval_decision_allowed(
                    &entry.request,
                    execution_decision(*decision),
                    source,
                )
                .map_err(ClientError::Runtime)?;
                entry.binding.session_id.clone()
            };
            self.check_live_approval(&waiting_session, request_id)
                .await?;
        }

        let versioned = envelope
            .command
            .requires_snapshot_version()
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        if versioned && envelope.expected_version.is_none() {
            return Err(ClientError::Runtime(
                "snapshot version required: expected_version must come from the observed snapshot"
                    .into(),
            ));
        }

        // Optimistic concurrency: reject a command issued against a stale view
        // *before* consuming its id, so the client can resync and reissue with a
        // fresh id rather than have this one silently swallowed as a duplicate.
        if !versioned && let Some(expected) = envelope.expected_version {
            let latest = leveler_storage::EventRepository::new(&db)
                .latest_sequence(&envelope.session_id)
                .await
                .map_err(|e| ClientError::Runtime(e.to_string()))?
                .unwrap_or(0);
            if latest != expected {
                return Err(ClientError::Coded {
                    code: "version_conflict".into(),
                    message: format!(
                        "version conflict: command expected the log at {expected}, but it is at \
                         {latest}; resync required"
                    ),
                });
            }
        }

        // At-least-once dedup with a dispatch lifecycle: only a command whose
        // prior dispatch actually completed is a true duplicate. One whose send
        // failed is retryable; one that never resolved (crash mid-dispatch) is
        // surfaced as uncertain, not silently swallowed as done.
        let boot = self
            .app
            .boot_id()
            .map_err(|e| ClientError::Runtime(format!("cannot start a runtime boot: {e}")))?;
        let (in_flight, admission) = InFlightDelivery::admit(
            &self.in_flight,
            &envelope.command_id,
            receipts.admit(
                &envelope.command_id,
                &envelope.session_id,
                &command_fingerprint,
                &envelope.issued_at,
                &boot,
                leveler_core::now(),
            ),
        )
        .await;
        match admission.map_err(|e| ClientError::Runtime(e.to_string()))? {
            leveler_storage::Admission::AlreadyCompleted => return Ok(()),
            leveler_storage::Admission::Unresolvable => {
                return Err(unresolvable(&envelope.command_id));
            }
            leveler_storage::Admission::Uncertain => {
                // This delivery dispatches nothing; only other registrations
                // may speak for the receipt.
                drop(in_flight);
                return self
                    .answer_unsettled(&receipts, &envelope, &command_fingerprint)
                    .await;
            }
            leveler_storage::Admission::Conflict => {
                return Err(ClientError::Runtime(format!(
                    "command id {} is already bound to a different session or payload",
                    envelope.command_id.as_str()
                )));
            }
            leveler_storage::Admission::Dispatch => {}
        }

        let command_id = envelope.command_id.clone();
        let dispatched = if versioned {
            match self
                .edit_session_settings(
                    &envelope.command,
                    envelope.expected_version.expect("validated version"),
                )
                .await
            {
                Ok(true) => Ok(()),
                Ok(false) => {
                    // The atomic compare guarantees no mutation, so this id can
                    // be retried after an explicit caller resync.
                    receipts
                        .mark_failed(&command_id)
                        .await
                        .map_err(|error| ClientError::Runtime(error.to_string()))?;
                    return Err(ClientError::Coded {
                        code: "version_conflict".into(),
                        message: "version conflict: resync required".into(),
                    });
                }
                Err(error) => Err(error),
            }
        } else {
            match envelope.command {
                ClientCommand::AddAttachmentData {
                    session_id,
                    name,
                    data_base64,
                } => {
                    self.import_attachment_data(
                        session_id,
                        name,
                        data_base64,
                        Some(command_id.clone()),
                    )
                    .await
                }
                command => self.send_with_origin(command, &command_id).await,
            }
        };
        match dispatched {
            Ok(()) => {
                hit_before_receipt_settled_test_barrier();
                let settled = receipts.mark_completed(&command_id).await;
                match settled {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        in_flight.keep_for_this_boot();
                        Err(ClientError::Runtime(e.to_string()))
                    }
                }
            }
            Err(error) => {
                // The crash-window gate refuses BEFORE the turn is admitted:
                // no turn, tool, model request or transcript write happened,
                // so this command is retryable under the same id. Leaving it
                // `dispatching` would report a known refusal as an unknown
                // outcome.
                if matches!(
                    error,
                    ClientError::RecoveryRequired(_) | ClientError::Rejected(_)
                ) && receipts.mark_failed(&command_id).await.is_ok()
                {
                    tracing::warn!(
                        command_id = %envelope.command_id.as_str(),
                        session = %envelope.session_id,
                        error = %error,
                        "command refused before admission"
                    );
                    return Err(error);
                }
                // A returned error does not prove the command had no partial
                // effect. Leave the durable receipt in `dispatching`, so a
                // retry is never blindly executed again. This delivery's
                // registration ends here: nothing will settle the receipt now,
                // and a redelivery is answered unresolvable.
                //
                // The receipt records THAT the command was attempted; this
                // line is the durable evidence of why it was refused. The
                // error strings reaching here are the ones the client shows
                // (credential refusals name a mask, never a value).
                tracing::warn!(
                    command_id = %envelope.command_id.as_str(),
                    session = %envelope.session_id,
                    error = %error,
                    "command dispatch rejected"
                );
                Err(error)
            }
        }
    }
}

impl InProcessRuntimeClient {
    // A host-resolved setting belongs to the first insertion, just like the
    // effective default model. It is not new caller intent on receipt replay.
    async fn create_session_with_thinking(
        &self,
        request: leveler_local_transport::CreateSessionRequest,
        initial_thinking: Option<ThinkingLevel>,
    ) -> Result<leveler_local_transport::SessionBootstrap, ClientError> {
        use leveler_local_transport::CreateWorkspaceSelection;
        match &request.workspace {
            CreateWorkspaceSelection::RuntimeDefault => {},
            CreateWorkspaceSelection::None if self.app.layout.primary_workspace().is_none() => {},
            CreateWorkspaceSelection::Managed { .. }
                if self.app.layout.primary_workspace().is_none() && request.request_id.is_some() => {}
            CreateWorkspaceSelection::Managed { .. } => return Err(ClientError::Runtime(
                "A managed workspace requires identified creation on the no-project runtime.".into(),
            )),
            CreateWorkspaceSelection::Workspace { path } => {
                let root = std::fs::canonicalize(path).map_err(|error| ClientError::Runtime(error.to_string()))?;
                let primary = self
                    .app
                    .layout
                    .primary_workspace()
                    .and_then(|primary| std::fs::canonicalize(primary).ok());
                if primary.as_deref() != Some(root.as_path()) {
                    return Err(ClientError::Runtime("workspace belongs to a different runtime source; connect to its owner".into()));
                }
            },
            _ => return Err(ClientError::Runtime("no-workspace session belongs to the no-workspace runtime source; connect to its owner".into())),
        }
        // The base is a Desktop preference, not intent sent by the user.
        // A lost response can be retried after that preference changes.
        let mut intent = request.clone();
        if let CreateWorkspaceSelection::Managed { base } = &mut intent.workspace {
            base.clear();
        }
        let fingerprint = format!(
            "create_session:{}",
            serde_json::to_string(&intent)
                .map_err(|error| ClientError::Runtime(error.to_string()))?
        );
        if let Some(request_id) = request.request_id.as_ref() {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|e| ClientError::Runtime(e.to_string()))?;
            if let Some(session_id) = leveler_storage::CommandReceiptRepository::new(&db)
                .completed_creation(request_id, &fingerprint)
                .await
                .map_err(|e| ClientError::Runtime(e.to_string()))?
            {
                let session = self.snapshot(&session_id).await?;
                // A deterministic-only session has no model and therefore no
                // context window. Zero is the wire's absent value; clients
                // already treat it as unknown.
                let context_window = match session.model.as_ref() {
                    Some(model) => {
                        self.app
                            .registry()
                            .profile(model)
                            .await
                            .map_err(|e| ClientError::Runtime(e.to_string()))?
                            .limits
                            .context_window
                    }
                    None => 0,
                };
                return Ok(leveler_local_transport::SessionBootstrap {
                    session,
                    context_window,
                    // A retried creation returns the receipt of the first call;
                    // the substitution notice was delivered there.
                    notice: None,
                });
            }
        }
        // An EXPLICIT request is the user's own intent and stays a hard error.
        // A DEFAULT that this environment cannot resolve (a leftover from a
        // bundle that is gone, a hand-edited config) must not leave the UI
        // unable to start: fall back to a configured model and say so.
        let mut substitution: Option<(ModelRef, ModelRef)> = None;
        let model = match request.model.clone() {
            Some(explicit) => {
                if !self.app.model_refs().contains(&explicit) {
                    return Err(ClientError::Runtime(format!(
                        "model `{explicit}` is not configured"
                    )));
                }
                Some(explicit)
            }
            None => {
                // A session created NOW starts on the configuration in force
                // now, not on the model this process launched with.
                let preferred = self
                    .app
                    .configured_default_model()
                    .or_else(|| self.default_runtime.model.clone());
                match preferred {
                    Some(preferred) if self.app.model_refs().contains(&preferred) => {
                        Some(preferred)
                    }
                    Some(preferred) => {
                        let fallback = self.app.fallback_default_model().ok_or_else(|| {
                            ClientError::Runtime(format!(
                                "model `{preferred}` is not configured, and this environment has no\
                                 other configured model to fall back to"
                            ))
                        })?;
                        substitution = Some((fallback.clone(), preferred));
                        Some(fallback)
                    }
                    // No model exists anywhere in this environment. That is a
                    // legitimate deterministic execution context, not a
                    // reason to block the runtime: the session is created
                    // with model = NULL and agent turns fail loudly.
                    None => None,
                }
            }
        };
        let substitution_notice = substitution.as_ref().map(|(used, missing)| {
            format!(
                "默认模型 {missing} 在本环境不可用（已从配置中移除？），本次改用 {used}\
                 ；用 /model 选择并确认一个可用的模型"
            )
        });
        // The composition root may already have learned this while resolving the
        // default model (the daemon path resolves before any session exists, and
        // its stderr is a log file nobody reads).
        let substitution_notice =
            substitution_notice.or_else(|| self.app.take_default_model_notice());
        let managed_binding = match &request.workspace {
            CreateWorkspaceSelection::Managed { base } => Some(
                crate::managed_workspace::plan_workspace(base, self.app.layout.home().root())
                    .map_err(|error| ClientError::Runtime(error.to_string()))?,
            ),
            _ => None,
        };
        let identified = request.request_id.is_some();
        let (session_id, inserted) = if let Some(request_id) = request.request_id.as_ref() {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?;
            self.app
                .task_engine(&db)
                .map_err(|error| ClientError::Runtime(error.to_string()))?
                .create_task_identified_with_thinking(
                    &leveler_engine::NewSession {
                        workspace: self
                            .app
                            .layout
                            .primary_workspace()
                            .map(|root| root.display().to_string()),
                        goal: request.goal.clone(),
                        model: model.as_ref().map(ToString::to_string),
                        mode: execution_mode(request.mode).as_str().to_string(),
                        permission_contract: contract_code(
                            request
                                .permission_contract
                                .unwrap_or(leveler_client_protocol::PermissionContract::V2),
                        ),
                        sandbox: self.default_runtime.sandbox,
                        kind: leveler_engine::ExecutionKind::Direct,
                        axes: Some(leveler_engine::NewSessionAxes {
                            collaboration: request.collaboration.as_str().to_string(),
                        }),
                        // An explicit create request chose this model.
                        model_pinned: request.model.is_some(),
                    },
                    request_id,
                    &fingerprint,
                    managed_binding
                        .as_ref()
                        .map(|(id, path)| (id, path.as_str())),
                    initial_thinking.map(|level| level.as_str()),
                )
                .await
                .map_err(|error| ClientError::Runtime(error.to_string()))?
        } else {
            (
                self.app
                    .create_daemon_session(
                        model.as_ref(),
                        &request.goal,
                        execution_contract(
                            request
                                .permission_contract
                                .unwrap_or(leveler_client_protocol::PermissionContract::V2),
                        ),
                        execution_mode(request.mode),
                        request.collaboration,
                        request.model.is_some(),
                    )
                    .await
                    .map_err(|error| ClientError::Runtime(error.to_string()))?,
                true,
            )
        };
        if inserted && identified {
            // The Desktop creates sessions through the identified-receipt
            // path, which inserts the durable row without passing through
            // `Application::create_session_*`. Capture the same creation
            // baseline here: without it a later switch to FullAccess has no
            // pre-session bytes to adopt and refuses every project skill.
            // A receipt replay (`inserted == false`) must not recapture —
            // the agent may already have run in that session.
            self.app
                .register_created_definition_session(
                    session_id.as_str(),
                    execution_mode(request.mode),
                )
                .await;
        }
        if inserted {
            let config = SessionRuntimeConfig {
                model: model.clone(),
                mode: execution_mode(request.mode),
                permission_contract: execution_contract(
                    request
                        .permission_contract
                        .unwrap_or(leveler_client_protocol::PermissionContract::V2),
                ),
                sandbox: self.default_runtime.sandbox,
                collaboration: request.collaboration.as_str().to_string(),
                approval_policy: request.approval_policy,
                thinking: initial_thinking,
            };
            if request.request_id.is_some() {
                // All durable profile fields already committed with the receipt.
                // Install only this boot's live projection; retries never rewrite it.
                self.app
                    .set_live_permission_profile(session_id.as_str(), config.mode);
                self.session_runtime
                    .lock()
                    .unwrap()
                    .insert(session_id.clone(), config);
            } else {
                self.persist_runtime_config(&session_id, config).await?;
            }
        }
        let session = self.snapshot(&session_id).await?;
        // No model means no context window. Zero is the wire's absent value;
        // clients already treat it as unknown.
        let context_window = match session.model.as_ref() {
            Some(model) => self
                .app
                .registry()
                .profile(model)
                .await
                .map(|profile| profile.limits.context_window)
                .map_err(|error| ClientError::Runtime(error.to_string()))?,
            None => 0,
        };
        Ok(leveler_local_transport::SessionBootstrap {
            session,
            context_window,
            notice: substitution_notice,
        })
    }
}

#[async_trait]
impl leveler_local_transport::LocalRuntimeService for InProcessRuntimeClient {
    async fn task_statuses(
        &self,
        session_ids: &[SessionId],
    ) -> Result<Vec<(SessionId, leveler_client_protocol::UiTaskStatus)>, ClientError> {
        self.read_local_task_statuses(session_ids)
            .await
            .map_err(|(kind, _)| {
                ClientError::Runtime(format!("task status lookup failed: {kind:?}"))
            })
    }

    fn supports_terminal(&self) -> bool {
        cfg!(any(unix, windows)) && self.app.layout.primary_workspace().is_some()
    }
    async fn terminal(
        &self,
        request: leveler_client_protocol::TerminalRequest,
    ) -> Result<Option<leveler_client_protocol::TerminalState>, ClientError> {
        use leveler_client_protocol::TerminalOperation;
        use leveler_execution::command::PtySize;
        request.validate().map_err(ClientError::Runtime)?;
        if self.app.layout.primary_workspace().is_none() {
            return Err(ClientError::Runtime(
                "integrated terminals require a workspace".into(),
            ));
        }
        // Hydrates durable settings and validates this session's canonical source.
        // The profile itself is deliberately NOT applied to this shell.
        self.runtime_config(&request.session_id).await?;
        let id = format!("host-{}", request.terminal_id.replace('-', ""));
        let owner = request.session_id.as_str();
        let registry = self.app.background_tasks();
        let terminal_error = |error: leveler_execution::TerminalError| ClientError::Coded {
            code: error.code().to_owned(),
            message: error.to_string(),
        };
        let observation = match request.operation {
            TerminalOperation::Create { cols, rows } => {
                let shell = crate::default_terminal_shell(&self.app.environment);
                let mut process = self
                    .app
                    .user_terminal_execution(shell)
                    .map_err(|e| ClientError::Runtime(e.to_string()))?;
                process.pty = Some(PtySize { cols, rows });
                registry
                    .create_terminal(&id, process, owner)
                    .await
                    .map_err(terminal_error)?
            }
            TerminalOperation::Write { data } => {
                registry
                    .terminal_write(&id, owner, data)
                    .await
                    .map_err(terminal_error)?;
                return Ok(None);
            }
            TerminalOperation::Resize { cols, rows } => {
                registry
                    .terminal_resize(&id, owner, PtySize { cols, rows })
                    .await
                    .map_err(terminal_error)?;
                return Ok(None);
            }
            TerminalOperation::Observe { cursor, max_bytes } => registry
                .terminal_observe(&id, owner, cursor, max_bytes)
                .await
                .map_err(terminal_error)?,
            TerminalOperation::Close => {
                // Probe the authoritative task first so a already-missing id is
                // reported with its structured `terminal_not_found` code.
                registry
                    .terminal_observe(&id, owner, 0, 65536)
                    .await
                    .map_err(terminal_error)?;
                registry
                    .kill_owned(&id, owner)
                    .await
                    .map_err(|error| ClientError::Coded {
                        code: "terminal_failed".into(),
                        message: error,
                    })?;
                let shutdown = self.process_shutdown.clone().unwrap_or_default();
                registry
                    .wait_owned(
                        &id,
                        owner,
                        Some(std::time::Duration::from_secs(5)),
                        &shutdown,
                    )
                    .await
                    .map_err(|error| ClientError::Coded {
                        code: "terminal_failed".into(),
                        message: error,
                    })?;
                registry
                    .terminal_observe(&id, owner, 0, 65536)
                    .await
                    .map_err(terminal_error)?
            }
        };
        let snapshot = observation.snapshot;
        Ok(Some(leveler_client_protocol::TerminalState {
            terminal_id: request.terminal_id,
            shell: snapshot.program,
            cwd: snapshot.cwd.display().to_string(),
            status: match snapshot.status {
                leveler_execution::BackgroundTaskStatus::Running => "running",
                leveler_execution::BackgroundTaskStatus::Killing => "killing",
                leveler_execution::BackgroundTaskStatus::Exited => "exited",
                leveler_execution::BackgroundTaskStatus::Killed => "killed",
                leveler_execution::BackgroundTaskStatus::Unknown => "unknown",
            }
            .into(),
            exit_code: snapshot.exit_code,
            pid: snapshot.pid,
            cols: observation.cols,
            rows: observation.rows,
            output_start: observation.output_start,
            output_end: observation.output_end,
            next_cursor: observation.next_cursor,
            data: observation.data,
            truncated: observation.truncated,
            output_error: observation.output_error,
        }))
    }

    fn has_primary_workspace(&self) -> bool {
        self.app.layout.primary_workspace().is_some()
    }

    /// Re-assert the effective approval policy for an existing session
    /// (attach/resume). Memory-only and keyed by session id: it upgrades or
    /// downgrades exactly ONE session's live policy without touching the DB
    /// (the policy is deliberately not persisted, so restores stay fail-closed
    /// Interactive) and without leaking across sessions (R006 R6-P2).
    async fn attach_session_policy(
        &self,
        session_id: &SessionId,
        policy: ApprovalPolicy,
    ) -> Result<(), ClientError> {
        // Hydrate first so an unknown session errs and a known-but-cold one
        // gets its full runtime config before the policy write.
        let _ = self.runtime_config(session_id).await?;
        let mut map = self.session_runtime.lock().unwrap();
        let entry = map.get_mut(session_id).ok_or_else(|| {
            ClientError::Runtime(format!("session {} is not open", session_id.as_str()))
        })?;
        entry.approval_policy = policy;
        Ok(())
    }

    async fn create_session(
        &self,
        request: leveler_local_transport::CreateSessionRequest,
    ) -> Result<leveler_local_transport::SessionBootstrap, ClientError> {
        self.create_session_with_thinking(request, None).await
    }

    async fn fetch_session_attachment(
        &self,
        session_id: &SessionId,
        sha256: &str,
    ) -> Result<leveler_local_transport::AttachmentBytes, ClientError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        if !crate::session_media::owns_attachment(&db, session_id, sha256)
            .await
            .map_err(ClientError::Runtime)?
        {
            return Err(ClientError::Runtime("attachment not found".into()));
        }
        self.fetch_attachment(sha256).await
    }

    async fn fetch_attachment(
        &self,
        sha256: &str,
    ) -> Result<leveler_local_transport::AttachmentBytes, ClientError> {
        let root = self.media_root.clone();
        let sha = sha256.to_string();
        tokio::task::spawn_blocking(move || MediaStore::new(&root).load_bytes(&sha))
            .await
            .map_err(|error| ClientError::Runtime(error.to_string()))?
            .map(|(mime_type, bytes)| leveler_local_transport::AttachmentBytes { mime_type, bytes })
            .map_err(|_| ClientError::Runtime("attachment not found".to_string()))
    }

    async fn runtime_info(&self) -> Result<leveler_client_protocol::RuntimeInfo, ClientError> {
        let runtime_id = self
            .app
            .runtime_id()
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        // Read the same blocker inventory once for both counts and details.
        // The readiness handshake must answer even while start-up recovery is
        // still observing a slow host: in that window only local facts are
        // known, and `background_tasks_unknown` says so. A host failure after
        // recovery is likewise a lower bound, never a proven idle runtime.
        let (quiescence, background_tasks_unknown) = if self
            .app
            .startup_recovery_permits_host_reads()
        {
            match runtime_quiescence(&self.active, self.app.background_tasks()).await {
                Ok(quiescence) => (quiescence, false),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "runtime health: hosted background observation failed; reporting local facts"
                    );
                    (
                        RuntimeQuiescence::local(&self.active, self.app.background_tasks()).await,
                        true,
                    )
                }
            }
        } else {
            (
                RuntimeQuiescence::local(&self.active, self.app.background_tasks()).await,
                true,
            )
        };
        let shutting_down = self.shutting_down.load(std::sync::atomic::Ordering::SeqCst);
        let retiring_reason = self
            .retiring_reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .to_owned();
        let quiescent = quiescence.quiescent() && !background_tasks_unknown;
        let active_background_tasks = quiescence.background_tasks.len() as u32;
        let blockers = quiescence
            .background_tasks
            .into_iter()
            .map(|task| leveler_client_protocol::UiBackgroundTaskBlocker {
                task_id: task.id,
                program: task.program,
                args: task.args,
                elapsed_ms: task.duration_ms,
                session_id: task.owner_scope.map(leveler_core::SessionId::new),
                log_tail: background_log_tail(&task.log),
            })
            .collect();
        // Name the main turns behind the count the same way, with the facts a
        // handover needs: which session, how long it has run, and how long
        // since it last did anything observable. Facts only — no session is
        // ever marked dead or cancelled from here.
        let turn_blockers = self
            .active
            .snapshots()
            .into_iter()
            .map(|turn| leveler_client_protocol::UiTurnBlocker {
                session_id: turn.session_id,
                elapsed_ms: turn.elapsed_ms,
                idle_ms: turn.idle_ms,
            })
            .collect();
        Ok(leveler_client_protocol::RuntimeInfo {
            runtime_id,
            version: env!("CARGO_PKG_VERSION").to_string(),
            // The daemon says which build it IS, not just which version it
            // calls itself: that difference is the whole point of the field.
            build: leveler_core::BuildIdentity::current(),
            protocol: Some(leveler_client_protocol::PROTOCOL_VERSION),
            capabilities: leveler_client_protocol::current_capabilities(),
            config_fingerprint: Some(self.app.config_fingerprint().to_string()),
            pid: std::process::id(),
            idle_eviction: self.idle_eviction.status(),
            health: leveler_client_protocol::RuntimeHealth {
                // Health is admission state, never authority: task writes
                // still require a current OwnershipToken regardless.
                accepting_work: !shutting_down
                    && quiescence.active_turns < quiescence.turn_capacity,
                active_turns: quiescence.active_turns,
                active_background_tasks,
                background_tasks_unknown,
                quiescent,
                turn_capacity: Some(quiescence.turn_capacity),
                shutting_down,
                retiring_reason,
                blockers,
                turn_blockers,
            },
        })
    }

    /// Ask whether this runtime may retire NOW, and commit the answer.
    ///
    /// The decision is the runtime's, taken from its own authority:
    ///
    /// 1. the generation the caller observed must be the one answering, or the
    ///    answer is `GenerationChanged` (nothing is touched);
    /// 2. an already-retiring runtime reports `AlreadyRetiring` with the reason
    ///    already recorded, so a second client adopts the in-flight handover
    ///    instead of inventing a competing one;
    /// 3. work still owed — a main turn, or a runtime-owned background task
    ///    (a local build outliving its turn is exactly the work a replacement
    ///    would destroy) — yields `Busy`, and NOTHING is changed: admission
    ///    stays open and other clients keep working;
    /// 4. only an idle runtime commits, atomically with closing admission.
    ///
    /// Independently owned services keep running through retirement.
    async fn try_retire_if_idle(
        &self,
        request: leveler_client_protocol::RetireRequest,
    ) -> Result<leveler_client_protocol::RetireDecision, ClientError> {
        use leveler_client_protocol::RetireDecision;

        // The generation proof comes first and changes nothing: a decision
        // about a runtime the caller never examined would be worthless.
        if (request.expected_pid != 0 && request.expected_pid != std::process::id())
            || !self_matches_generation(
                &request.expected_build,
                &leveler_core::BuildIdentity::current(),
            )
        {
            return Ok(RetireDecision::GenerationChanged);
        }
        if self.active.is_retiring() {
            let reason = self
                .retiring_reason
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .to_owned();
            return Ok(RetireDecision::AlreadyRetiring { reason });
        }

        // Background launches can outlive the turn that starts them. A turn
        // admitted across the inventory check invalidates its idle proof.
        let idle_epoch = self.active.idle_epoch();
        let work = runtime_quiescence(&self.active, self.app.background_tasks()).await?;
        let background = work.background_tasks.len() as u32;
        if background > 0 {
            return Ok(RetireDecision::Busy {
                active_turns: work.active_turns,
                active_background_tasks: background,
            });
        }
        // Commit: decide, close admission and record the reason. A caller that
        // then sees `Accepted` knows no new work can be admitted, and this
        // runtime exits once whatever it still holds finishes.
        match self.active.retire_if_idle(idle_epoch) {
            RetireAdmission::Accepted => {
                *self
                    .retiring_reason
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(request.reason);
                tracing::info!(reason = ?request.reason, "runtime accepted retirement while idle");
                spawn_retire_drain(self);
                Ok(RetireDecision::Accepted)
            }
            RetireAdmission::Busy { active_turns } => Ok(RetireDecision::Busy {
                active_turns,
                active_background_tasks: 0,
            }),
            RetireAdmission::AlreadyRetiring => {
                let reason = self
                    .retiring_reason
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .to_owned();
                Ok(RetireDecision::AlreadyRetiring { reason })
            }
        }
    }
}

/// Whether `expected` really is the build serving this request.
///
/// `matches` (fingerprint when both carry one) is the comparison the rest of
/// the handover uses, so a dirty development build recognises its own artifact
/// instead of being retired on every launch. An unknown identity on either side
/// is NOT a match: nothing is not evidence of agreement.
fn self_matches_generation(
    expected: &leveler_core::BuildIdentity,
    serving: &leveler_core::BuildIdentity,
) -> bool {
    expected.is_known() && serving.is_known() && expected.matches(serving)
}

/// Largest tail of a background task's output carried in a runtime-health
/// answer. The full log stays in the registry; this is only enough for a
/// read-only glance from a client that is not attached to the task stream.
const BACKGROUND_LOG_TAIL_BYTES: usize = 2_000;

/// The last [`BACKGROUND_LOG_TAIL_BYTES`] of `log`, cut on a char boundary.
fn background_log_tail(log: &str) -> String {
    if log.len() <= BACKGROUND_LOG_TAIL_BYTES {
        return log.to_string();
    }
    let start = log.len() - BACKGROUND_LOG_TAIL_BYTES;
    let start = (start..log.len())
        .find(|index| log.is_char_boundary(*index))
        .unwrap_or(log.len());
    log[start..].to_string()
}

fn mime_from_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".md") {
        "text/markdown".to_string()
    } else if lower.ends_with(".diff") || lower.ends_with(".patch") {
        "text/x-diff".to_string()
    } else if lower.ends_with(".txt") {
        "text/plain".to_string()
    } else if lower.ends_with(".json") {
        "application/json".to_string()
    } else {
        "application/octet-stream".to_string()
    }
}

fn kind_from_mime(mime: &str) -> AttachmentKind {
    if mime.starts_with("image/") {
        AttachmentKind::Image
    } else if mime.starts_with("text/") || mime == "application/json" {
        AttachmentKind::TextFile
    } else {
        AttachmentKind::Document
    }
}

/// Parse every stored message payload; any corrupt row is a hard error so
/// compact cannot rewrite history after silently dropping rows.
fn parse_history_messages_strict(payloads: &[String]) -> Result<Vec<Message>, String> {
    let mut out = Vec::with_capacity(payloads.len());
    for (i, payload) in payloads.iter().enumerate() {
        match serde_json::from_str::<Message>(payload) {
            Ok(msg) => out.push(msg),
            Err(e) => {
                return Err(format!("第 {} 条历史消息无法解析: {e}", i + 1));
            }
        }
    }
    Ok(out)
}

/// The newest plan declaration with its durable lifecycle classification.
///
/// The live view only knows what THIS process forwarded. After a restart it is
/// empty, so the append-only log is the authority: a plan followed by a task
/// terminal is history and stays viewable, but is never reported as active
/// work. A later `PlanUpdated` row wins by sequence, so a new epoch is active
/// and an old plan cannot overwrite it.
/// The one wire-to-text rendering of a declared plan used by plan
/// confirmation. Clients and the runtime format the proposal with this shape;
/// the runtime compares the submitted body with the plan in its own log.
pub(crate) fn format_plan_confirmation(plan: &leveler_client_protocol::UiPlan) -> String {
    let mut body = String::new();
    for step in &plan.steps {
        body.push_str(&format!("{}. {}\n", step.index, step.description));
    }
    body.trim_end().to_string()
}

async fn projected_plan(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    live: Option<UiPlan>,
) -> Result<Option<UiPlan>, ClientError> {
    if let Some(plan) = live {
        return Ok(Some(plan));
    }
    let Some(row) = stores
        .events
        .load_last_by_type(session_id, "plan_updated", None)
        .await
        .map_err(|e| ClientError::Runtime(e.to_string()))?
    else {
        return Ok(None);
    };
    let steps = match leveler_engine::EngineEvent::from_payload(&row.payload)
        .map_err(|e| ClientError::Runtime(e.to_string()))?
    {
        leveler_engine::EngineEvent::PlanUpdated { steps, .. } => steps,
        _ => {
            return Err(ClientError::Runtime(
                "plan_updated row carried a different event".into(),
            ));
        }
    };
    let terminal = stores
        .events
        .load_last_by_type(session_id, "task_finished", None)
        .await
        .map_err(|e| ClientError::Runtime(e.to_string()))?;
    let state = match terminal {
        Some(terminal) if terminal.sequence > row.sequence => {
            match leveler_engine::EngineEvent::from_payload(&terminal.payload)
                .map_err(|e| ClientError::Runtime(e.to_string()))?
            {
                leveler_engine::EngineEvent::TaskFinished {
                    outcome: leveler_lifecycle::TaskOutcome::Completed,
                    ..
                } => UiPlanState::Completed,
                _ => UiPlanState::Interrupted,
            }
        }
        _ => UiPlanState::Active,
    };
    let mut plan = crate::event_bridge::ui_plan(steps);
    plan.state = state;
    Ok(Some(plan))
}

async fn append_compaction_ledger_event(
    db: &leveler_storage::Database,
    session_id: &SessionId,
    ledger: leveler_model::CompactionLedger,
) {
    let Ok((tag, payload)) = leveler_engine::EngineEvent::ContextCompaction { ledger }.to_row()
    else {
        return;
    };
    if let Err(error) = leveler_storage::EventRepository::new(db)
        .append(session_id, None, &tag, &payload, leveler_core::now())
        .await
    {
        tracing::warn!(%error, "failed to persist manual compaction ledger");
    }
}

/// Summarize a session's history via the model and replace it with the summary,
/// then push a refreshed snapshot (spec §28, §53).
///
/// Failures are always surfaced (TurnFailed / Notification) — never silent.
/// Returns `true` when the message store was rewritten (caller must drop
/// checkpoints); `false` when history was left unchanged (short/no-op/error).
async fn compact_conversation(
    app: &Application,
    events: &crate::event_bridge::RuntimeEventSender,
    live_views: &crate::live_view::LiveViews,
    model: &ModelRef,
    session_id: &SessionId,
    cancellation: CancellationToken,
) -> bool {
    let notify = |level: NotificationLevel, message: String| {
        let _ = events.send(RuntimeEvent::Notification { level, message });
    };
    let fail = |message: String| {
        let _ = events.send(RuntimeEvent::TurnFailed {
            error: message.clone(),
            failure: None,
            recovery: None,
        });
        notify(NotificationLevel::Error, message);
    };
    let manual_ledger = |outcome: leveler_model::CompactionOutcome, detail: &str| {
        let mut ledger =
            leveler_model::CompactionLedger::new(leveler_model::CompactionTrigger::Manual, outcome);
        ledger.provider = Some(model.provider.clone());
        ledger.model = Some(model.model.clone());
        ledger.config_generation = Some(app.config_snapshot().version);
        ledger.estimate_scope = leveler_model::CompactionEstimateScope::MessageTranscript;
        ledger.detail = Some(detail.to_string());
        ledger
    };
    let db = match app.open_database().await {
        Ok(db) => db,
        Err(e) => {
            fail(format!("压缩失败：无法打开数据库: {e}"));
            return false;
        }
    };
    let repo = MessageRepository::new(&db);
    let payloads = match repo.load(session_id).await {
        Ok(p) => p,
        Err(e) => {
            append_compaction_ledger_event(
                &db,
                session_id,
                manual_ledger(
                    leveler_model::CompactionOutcome::Failed,
                    "history_read_failed",
                ),
            )
            .await;
            fail(format!("压缩失败：无法读取对话历史: {e}"));
            return false;
        }
    };
    // Strict parse: any corrupt row aborts before replace_all can destroy
    // history. Do not filter_map silently — a partial parse + rewrite is data loss.
    let request_messages = match parse_history_messages_strict(&payloads) {
        Ok(msgs) => msgs,
        Err(e) => {
            let mut ledger =
                manual_ledger(leveler_model::CompactionOutcome::Failed, "history_invalid");
            ledger.messages_before = Some(payloads.len());
            append_compaction_ledger_event(&db, session_id, ledger).await;
            fail(format!("压缩失败：{e}（原对话未改动）"));
            return false;
        }
    };
    if request_messages.len() < 4 {
        let mut ledger = manual_ledger(
            leveler_model::CompactionOutcome::Skipped,
            "history_too_short",
        );
        ledger.messages_before = Some(request_messages.len());
        ledger.messages_after = Some(request_messages.len());
        append_compaction_ledger_event(&db, session_id, ledger).await;
        notify(NotificationLevel::Info, "对话较短，无需压缩".to_string());
        return false;
    }
    // What the compaction replaces, for the durable `Compacted` fact below.
    let compacted_from = request_messages.len();
    let before_estimated_tokens = leveler_model::estimate_tokens(&request_messages);
    let original_messages = request_messages.clone();
    let profile = match app.registry().profile(model).await {
        Ok(profile) => profile,
        Err(error) => {
            let mut ledger = manual_ledger(
                leveler_model::CompactionOutcome::Failed,
                "profile_unavailable",
            );
            ledger.messages_before = Some(compacted_from);
            ledger.before_tokens_estimated = before_estimated_tokens;
            append_compaction_ledger_event(&db, session_id, ledger).await;
            fail(format!(
                "压缩失败：无法读取模型配置: {error}（原历史未改动）"
            ));
            return false;
        }
    };
    // The manual fold is still a background-quality call, but it must respect
    // the session's own thinking choice: `off` stays non-thinking and `low`
    // must not become a high-reasoning request.
    if let Err(error) = app
        .validate_bot_session_thinking_for_model(session_id, model)
        .await
    {
        fail(format!("压缩失败：{error}（原历史未改动）"));
        return false;
    }
    let overrides = match app
        .execution_overrides_for_session(Some(session_id.as_str()), Some(model))
        .await
    {
        Ok(overrides) => overrides,
        Err(error) => {
            fail(format!(
                "压缩失败：无法读取会话配置: {error}（原历史未改动）"
            ));
            return false;
        }
    };
    let execution_policy = leveler_agent::coding::resolve_execution_policy(
        &profile,
        leveler_agent::coding::ExecutionRole::Main,
        &leveler_agent::coding::TurnProfile::Chat {
            continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
            limits: leveler_agent::StepLimits::default(),
        },
        overrides.as_ref(),
    );
    let (summary_effort, summary_thinking_disabled) =
        leveler_agent::coding::policy::compaction_reasoning(
            execution_policy.reasoning_effort,
            execution_policy.thinking_disabled,
        );
    let soft_percent = app
        .effective_config()
        .soft_percent_for(model)
        .unwrap_or(leveler_agent::coding::policy::DEFAULT_CONTEXT_SOFT_PERCENT);
    let context_policy = leveler_agent::coding::policy::ResolvedContextPolicy::resolve(
        &profile.limits,
        profile.limits.max_output_tokens,
        0,
        soft_percent,
    );
    let enrich = |ledger: &mut leveler_model::CompactionLedger| {
        ledger.messages_before = Some(compacted_from);
        ledger.before_tokens_estimated = before_estimated_tokens;
        ledger.model_window_tokens =
            (profile.limits.context_window > 0).then(|| u64::from(profile.limits.context_window));
        ledger.reliable_context_tokens = (profile.limits.reliable_context > 0)
            .then(|| u64::from(profile.limits.reliable_context));
        ledger.limits_source = profile.limits.limits_source;
        ledger.input_capacity_tokens = context_policy.hard_capacity();
        ledger.hard_capacity_tokens = context_policy.hard_capacity();
        ledger.soft_threshold_tokens = u64::from(context_policy.pressure_threshold);
        ledger.output_budget_tokens = context_policy
            .effective_output_budget(before_estimated_tokens)
            .ok()
            .map(u64::from);
    };
    // The briefing is a cost-bounded text pass. Historical pictures stay in
    // the transcript and media store; re-uploading every one of them here
    // would make `/compact` itself the largest image request in the session.
    // The shared builder carries the model's resolved completion allowance and
    // window fit, so manual /compact has no separate fixed output ceiling.
    let Some(mut request) = leveler_context::summary_request_for_scope(
        app.registry().as_ref(),
        model,
        summary_effort,
        &request_messages,
        COMPACT_PROMPT,
        profile.limits.max_output_tokens,
        None,
    )
    .await
    else {
        let mut ledger = manual_ledger(leveler_model::CompactionOutcome::Failed, "no_request");
        enrich(&mut ledger);
        append_compaction_ledger_event(&db, session_id, ledger).await;
        fail("压缩失败：模型配置无法为压缩摘要提供有效的输出预算（原历史未改动）".to_string());
        return false;
    };
    if summary_thinking_disabled {
        request.thinking_disabled = true;
        request.reasoning_effort = None;
    }
    let estimated_tokens = request
        .projection
        .as_ref()
        .map(|projection| projection.estimated_tokens());
    let progress =
        match leveler_agent::load_auxiliary_budget_progress(&db, &db, &db, session_id).await {
            Ok(progress) => progress,
            Err(error) => {
                let mut ledger = manual_ledger(
                    leveler_model::CompactionOutcome::Failed,
                    "budget_unreadable",
                );
                enrich(&mut ledger);
                append_compaction_ledger_event(&db, session_id, ledger).await;
                fail(format!(
                    "压缩失败：无法重建任务预算: {error}（原历史未改动）"
                ));
                return false;
            }
        };
    let limits = app.top_level_limits();
    if !leveler_agent::auxiliary_budget_available(
        limits,
        &progress,
        &request,
        profile.pricing.as_ref(),
    ) {
        let mut ledger = manual_ledger(
            leveler_model::CompactionOutcome::Failed,
            "budget_unavailable",
        );
        enrich(&mut ledger);
        append_compaction_ledger_event(&db, session_id, ledger).await;
        fail("压缩失败：剩余任务预算不足或已有请求费用未知（原历史未改动）".to_string());
        return false;
    }
    let effort = request.reasoning_effort.map(|value| value.as_wire());
    let compaction_request_id = request.request_id.to_string();
    // Show a spinner while the (blocking, non-streaming) summary is generated —
    // otherwise the whole briefing "appears out of nowhere" with no feedback.
    let _ = events.send(RuntimeEvent::AgentActivity {
        label: "正在压缩上下文…".to_string(),
        kind: Some(leveler_client_protocol::UiActivityKind::Compaction),
    });
    let started = std::time::Instant::now();
    let call_cancel = cancellation.child_token();
    let registry = app.registry();
    let generate = registry.generate(request, call_cancel.clone());
    tokio::pin!(generate);
    let response = if let Some(max_duration) = limits.max_duration {
        let remaining = max_duration.saturating_sub(std::time::Duration::from_millis(
            progress.cumulative_duration_ms,
        ));
        tokio::select! {
            result = &mut generate => result,
            _ = tokio::time::sleep(remaining) => {
                call_cancel.cancel();
                generate.await
            }
        }
    } else {
        generate.await
    };
    let latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let response_usage = response.as_ref().ok().map(|resp| resp.usage);
    if let Err(error) = crate::observability::record_auxiliary_call(
        app,
        &db,
        session_id,
        leveler_storage::ModelCallKind::Compaction,
        &model.provider,
        &model.model,
        effort,
        &compaction_request_id,
        &response,
        latency_ms,
        progress.budget_scope.as_deref(),
        estimated_tokens,
    )
    .await
    {
        let mut ledger = manual_ledger(
            leveler_model::CompactionOutcome::Failed,
            "request_record_failed",
        );
        enrich(&mut ledger);
        ledger.compaction_request_id = Some(compaction_request_id.clone());
        append_compaction_ledger_event(&db, session_id, ledger).await;
        fail(format!(
            "压缩失败：无法记录模型请求: {error}（原历史与任务状态未改动）"
        ));
        return false;
    }
    if progress.budget_scope.is_some() {
        let persisted = async {
            let mut updated =
                leveler_agent::load_auxiliary_budget_progress(&db, &db, &db, session_id).await?;
            updated.cumulative_duration_ms =
                updated.cumulative_duration_ms.saturating_add(latency_ms);
            let (tag, payload) =
                leveler_engine::EngineEvent::ProgressUpdated { ledger: updated }.to_row()?;
            leveler_storage::EventRepository::new(&db)
                .append(session_id, None, &tag, &payload, leveler_core::now())
                .await?;
            Ok::<(), leveler_engine::EngineError>(())
        }
        .await;
        if let Err(error) = persisted {
            let mut ledger = manual_ledger(
                leveler_model::CompactionOutcome::Failed,
                "budget_persist_failed",
            );
            enrich(&mut ledger);
            ledger.compaction_request_id = Some(compaction_request_id.clone());
            append_compaction_ledger_event(&db, session_id, ledger).await;
            fail(format!(
                "压缩失败：无法保存任务预算: {error}（原历史与检查点未改动）"
            ));
            return false;
        }
    }
    let summary = match response {
        Ok(resp) => match leveler_context::accepted_summary(&resp) {
            Some(summary) => summary,
            None => {
                let mut ledger =
                    manual_ledger(leveler_model::CompactionOutcome::Failed, "summary_rejected");
                enrich(&mut ledger);
                ledger.compaction_request_id = Some(compaction_request_id.clone());
                ledger.compaction_latency_ms = Some(latency_ms);
                ledger.compaction_input_tokens = Some(resp.usage.input_tokens);
                ledger.compaction_output_tokens = Some(resp.usage.output_tokens);
                ledger.compaction_cached_input_tokens = Some(resp.usage.cached_input_tokens);
                ledger.compaction_reasoning_tokens = resp.usage.reasoning_tokens;
                ledger.compaction_cost_usd_micros = profile
                    .pricing
                    .as_ref()
                    .and_then(|pricing| pricing.cost_for_usage(&resp.usage));
                append_compaction_ledger_event(&db, session_id, ledger).await;
                fail(
                    "压缩失败：摘要为空、未完整结束或包含工具调用（原历史与任务状态未改动）"
                        .to_string(),
                );
                return false;
            }
        },
        Err(e) => {
            let outcome = if e.kind == leveler_model::ModelErrorKind::Cancelled {
                leveler_model::CompactionOutcome::Cancelled
            } else {
                leveler_model::CompactionOutcome::Failed
            };
            let mut ledger = manual_ledger(outcome, "summary_request_failed");
            enrich(&mut ledger);
            ledger.compaction_request_id = Some(compaction_request_id.clone());
            ledger.compaction_latency_ms = Some(latency_ms);
            append_compaction_ledger_event(&db, session_id, ledger).await;
            fail(format!("压缩失败：{e}"));
            return false;
        }
    };

    // `/compact` uses the SAME fold as automatic pressure compaction: the
    // task anchor (including its picture) and the newest round stay verbatim,
    // and every elided user message keeps its identity — pictures included —
    // in the deterministic carry row. A summary-only replacement would erase
    // the user's own task and evidence from the model's context.
    let replacement =
        leveler_coding_context::compact_messages(&original_messages, 1, 0, Some(&summary), None);
    if replacement == original_messages {
        let mut ledger = manual_ledger(
            leveler_model::CompactionOutcome::Skipped,
            "nothing_foldable",
        );
        enrich(&mut ledger);
        ledger.messages_before = Some(compacted_from);
        ledger.messages_after = Some(compacted_from);
        ledger.after_tokens_estimated = before_estimated_tokens;
        ledger.compaction_request_id = Some(compaction_request_id.clone());
        ledger.compaction_latency_ms = Some(latency_ms);
        if let Some(usage) = response_usage {
            ledger.compaction_input_tokens = Some(usage.input_tokens);
            ledger.compaction_output_tokens = Some(usage.output_tokens);
            ledger.compaction_cached_input_tokens = Some(usage.cached_input_tokens);
            ledger.compaction_reasoning_tokens = usage.reasoning_tokens;
            ledger.compaction_cost_usd_micros = profile
                .pricing
                .as_ref()
                .and_then(|pricing| pricing.cost_for_usage(&usage));
        }
        append_compaction_ledger_event(&db, session_id, ledger).await;
        fail("压缩失败：没有可折叠的历史（原历史未改动）".to_string());
        return false;
    }
    let compacted_to = replacement.len();
    let after_estimated_tokens = leveler_model::estimate_tokens(&replacement);
    let summary_estimated_tokens: u64 = replacement
        .iter()
        .filter(|message| {
            matches!(
                message.origin,
                Some(leveler_model::TranscriptOrigin::CompactionSummary { .. })
            )
        })
        .map(leveler_model::estimate_message)
        .sum();
    let mut tool_estimate = leveler_model::TokenEstimate::new();
    for message in &replacement {
        for part in &message.content {
            if matches!(part, leveler_model::ContentPart::ToolResult { .. }) {
                tool_estimate.add_part(part);
            }
        }
    }
    let mut seen_summary = false;
    let mut tail_start = replacement.len();
    for (index, message) in replacement.iter().enumerate() {
        if matches!(
            message.origin,
            Some(leveler_model::TranscriptOrigin::CompactionSummary { .. })
        ) {
            seen_summary = true;
            continue;
        }
        if seen_summary {
            let text = message.text_content();
            if message.role == Role::System
                && (text.starts_with("## Retained execution facts")
                    || text.starts_with(leveler_context::compaction::CARRIED_USER_MESSAGES_MARKER)
                    || text.starts_with(leveler_context::WORKING_SET_REFERENCES_MARKER))
            {
                continue;
            }
            tail_start = index;
            break;
        }
    }
    let retained_tail_tokens_estimated = leveler_model::estimate_tokens(&replacement[tail_start..]);
    let mut ledger = manual_ledger(leveler_model::CompactionOutcome::Committed, "");
    ledger.detail = None;
    ledger.compaction_request_id = Some(compaction_request_id.clone());
    enrich(&mut ledger);
    ledger.messages_after = Some(compacted_to);
    ledger.after_tokens_estimated = after_estimated_tokens;
    ledger.reclaimed_tokens_estimated =
        before_estimated_tokens.saturating_sub(after_estimated_tokens);
    ledger.summary_tokens_estimated = summary_estimated_tokens;
    ledger.retained_tail_tokens_estimated = retained_tail_tokens_estimated;
    ledger.tool_results_tokens_estimated = tool_estimate.tokens();
    if let Some(usage) = response_usage {
        ledger.compaction_input_tokens = Some(usage.input_tokens);
        ledger.compaction_output_tokens = Some(usage.output_tokens);
        ledger.compaction_cached_input_tokens = Some(usage.cached_input_tokens);
        ledger.compaction_reasoning_tokens = usage.reasoning_tokens;
        ledger.compaction_cost_usd_micros = profile
            .pricing
            .as_ref()
            .and_then(|pricing| pricing.cost_for_usage(&usage));
    }
    ledger.compaction_latency_ms = Some(latency_ms);
    let background_snapshots = match app.background_tasks().try_active_snapshots().await {
        Ok(tasks) => tasks,
        Err(error) => {
            let mut ledger = manual_ledger(
                leveler_model::CompactionOutcome::Failed,
                "background_snapshot_failed",
            );
            enrich(&mut ledger);
            ledger.messages_before = Some(compacted_from);
            ledger.messages_after = Some(compacted_to);
            ledger.after_tokens_estimated = after_estimated_tokens;
            ledger.compaction_request_id = Some(compaction_request_id.clone());
            append_compaction_ledger_event(&db, session_id, ledger).await;
            fail(format!(
                "压缩失败：无法读取后台任务状态: {error}（原历史与任务状态未改动）"
            ));
            return false;
        }
    };
    if let Err(e) =
        commit_compaction_epoch(&db, session_id, replacement, compacted_from, Some(ledger)).await
    {
        // Fail closed: the transaction rolled back, so the pre-compact
        // state is intact and coherent — never a half-compacted session.
        let mut ledger = manual_ledger(leveler_model::CompactionOutcome::Failed, "commit_failed");
        enrich(&mut ledger);
        ledger.messages_after = Some(compacted_from);
        ledger.after_tokens_estimated = before_estimated_tokens;
        append_compaction_ledger_event(&db, session_id, ledger).await;
        fail(format!("压缩失败：{e}（原历史与任务状态未改动）"));
        return false;
    }
    // The transcript the previous accounting measured is gone: keeping it would
    // report the pre-compaction size against the post-compaction history. The
    // next turn republishes the folded request's accounting.
    live_views.clear_context(session_id);

    let settings = match SessionRepository::new(&db)
        .settings_snapshot(session_id)
        .await
    {
        Ok(Some(settings)) => settings,
        Ok(None) => {
            fail("压缩已提交，但会话不存在；请重新连接".into());
            return false;
        }
        Err(error) => {
            fail(format!("压缩已提交，但无法读取一致快照：{error}"));
            return false;
        }
    };
    let config = match InProcessRuntimeClient::decode_settings(
        session_id,
        &settings,
        ApprovalPolicy::Interactive,
        app.configured_default_model(),
    ) {
        Ok(config) => config,
        Err(error) => {
            fail(format!("压缩已提交，但无法解码会话设置：{error}"));
            return false;
        }
    };
    let model = config.model;
    let mut mode = config.mode;
    if let Ok(Some(bot)) = app.session_bot_record(session_id).await {
        mode = crate::bot::policy::clamp_runtime_mode(mode, bot.config.permission_mode);
    }
    let identity = app.session_identity_view(session_id).await.ok().flatten();
    let permission_contract = protocol_contract(config.permission_contract);
    let thinking_level = config.thinking;
    let last_sequence = settings.sequence;
    let record = settings.session;
    {
        let messages = repo
            .load(session_id)
            .await
            .unwrap_or_default()
            .iter()
            .filter_map(|p| ui_message(p))
            .collect();
        let mut available_models = app.model_refs();
        available_models.sort_by_key(|m| m.to_string());
        let profile = match model.as_ref() {
            Some(model) => app.registry().profile(model).await.ok(),
            None => None,
        };
        let vision = profile
            .as_ref()
            .map(|p| p.effective_route_capabilities().vision)
            .unwrap_or(false);
        let thinking = ui_thinking_state(profile.as_ref(), thinking_level);
        let live = live_views.view(session_id);
        // This push REPLACES the client's view, so it must carry the same
        // durable plan projection `snapshot` would: after a restart the live
        // view is empty even though the log still holds the plan.
        let live_plan = live.plan.clone();
        let plan = match projected_plan(
            &leveler_storage::EngineStores::from_database(&db),
            session_id,
            live_plan.clone(),
        )
        .await
        {
            Ok(plan) => plan,
            Err(error) => {
                tracing::warn!(%error, "durable plan projection failed; keeping the live plan");
                live_plan
            }
        };
        let active_background_tasks: Vec<leveler_client_protocol::UiActiveBackgroundTask> =
            background_snapshots
                .into_iter()
                .filter(|task| task.owner_scope.as_deref() == Some(session_id.as_str()))
                .map(|task| leveler_client_protocol::UiActiveBackgroundTask {
                    task_id: task.id,
                    program: task.program,
                    args: task.args,
                    elapsed_ms: task.duration_ms,
                    pid: task.pid,
                    ready_evidence: task.ready.map(|ready| ready.evidence),
                    lifetime: Some(task.lifetime.as_str().to_string()),
                })
                .collect();
        let facts = match db.session_facts_for(session_id).await {
            Ok(Some(facts)) => facts,
            Ok(None) | Err(_) => return false,
        };
        let title = crate::session_projection::project_title(
            facts.session.title.as_deref(),
            &facts.session.goal,
            facts.first_user_text.as_deref(),
        );
        let probe = crate::runtime_boot::StateDirBootLiveness::new(&app.layout.state_dir);
        let Ok((task_status, task_terminal)) =
            crate::session_projection::project_task(&facts, &probe, false, false)
        else {
            return false;
        };
        let Ok(interrupted_tool_calls) =
            project_interrupted_tool_calls(&db, &facts, &probe, session_id, false).await
        else {
            return false;
        };
        let hosted_terminal = hosted_terminal_facts(app, session_id);
        let owner_lost = hosted_owner_lost_facts(app, session_id);
        let Ok(background_tasks) = project_background_tasks(
            &db,
            &probe,
            session_id,
            &active_background_tasks,
            &hosted_terminal,
            &owner_lost,
        )
        .await
        else {
            return false;
        };
        let foreign_origin = project_foreign_origin(&db, session_id).await;
        let _ = events.send(RuntimeEvent::SessionOpened {
            session: UiSessionSnapshot {
                identity,
                history: None,
                id: session_id.clone(),
                execution_workspace: None,
                repository: crate::session_projection::project_workspace_path(
                    record.repository.as_deref(),
                ),
                task_status: Some(task_status),
                task_terminal,
                goal: record.goal,
                title: Some(title),
                model: model.clone(),
                configured_model: model.clone(),
                model_switch: None,
                mode: protocol_mode(mode),
                permission_contract,
                branch: app.layout.primary_workspace().and_then(detect_branch_label),
                status: session_status_wire(record.status, task_status, false).into(),
                finalization_stage: live.finalization_stage,
                messages,
                // Compact is admitted like a turn, so no turn is running and
                // no interaction can be pending; checkpoints are about to be
                // dropped by the caller. The LIVE view (plan/diff/report)
                // must ride along though — hardcoding it empty
                // made this snapshot lie relative to `snapshot()`, and a
                // reconnect would resurrect state this push had cleared.
                pending_interactions: vec![],
                available_models,
                vision,
                last_sequence,
                latest_turn_ordinal: facts.turns.last().map(|turn| turn.ordinal),
                active_tools: live.active_tools,
                interrupted_tool_calls,
                active_background_tasks,
                background_tasks,
                plan,
                diff: live.diff,
                checkpoints: Vec::new(),
                recaps: Vec::new(),
                user_shells: Vec::new(),
                completion_report: live.completion_report,
                thinking,
                work_profile: Some(crate::canonical_work_profile(&record.work_profile)),
                collaboration: Some(record.collaboration.clone()),
                // This push is a same-session resync while the live turn keeps
                // running. The client keeps its execution-task state; deriving
                // it here would need a live-turn reading this projection does
                // not have.
                execution_task: None,
                children: Vec::new(),
                foreign_origin,
                startup_recovery: app.startup_recovery_wire(),
            },
        });
    }
    // The same observation the automatic compaction publishes, and in this
    // order for a reason: the snapshot above REPLACES the client's view, so an
    // event sent before it would be thrown away. Live clients get it here;
    // clients that rebuild from the durable log read it from the `Compacted`
    // row the cut committed.
    let _ = events.send(RuntimeEvent::ContextCompacted {
        from: compacted_from as u32,
        to: compacted_to as u32,
    });
    // Clear the spinner and confirm.
    let _ = events.send(RuntimeEvent::TurnCompleted);
    notify(NotificationLevel::Info, "✓ 已压缩历史为摘要".to_string());
    true
}

/// Persist a terminal Progress + empty Plan + empty Evidence so the next turn
/// does not inherit post-cut task state (after /clear, /compact, restore).
///
/// Also writes a **new** `ContextSnapshot` so `latest_context_snapshot` no longer
/// returns a pre-cut transcript (empty for clear/restore; summary for compact).
async fn reset_session_task_epoch(
    app: &Application,
    session_id: &SessionId,
) -> Result<(), anyhow::Error> {
    let db = app.open_database().await?;
    reset_session_task_epoch_db(&db, session_id, Vec::new()).await
}

/// DB-level epoch cut (testable without a full Application).
///
/// `model_visible` becomes the sole model-visible snapshot after the cut
/// (summary-only after compact; empty after clear/restore).
/// The four epoch-cut events as `(type, payload)` rows, in the canonical
/// order (snapshot first, so a partial legacy write cannot leave a fresh
/// Progress with a stale ContextSnapshot still "latest").
/// Commit a `/compact` as ONE transaction: the summary replaces the
/// transcript, the epoch events land in order, and the destroyed epoch's
/// derived goal checkpoints are invalidated (HCH-FIX-1 — the old shape could
/// leave a rewritten transcript under old-epoch task state with nothing on
/// restart able to notice).
///
/// The first of those events is `Compacted`, the same durable fact the
/// automatic compaction writes from the agent loop. Without it a manual
/// compaction left no trace anywhere but a notification that fades: the TUI
/// rebuilds its conversation by replaying this log, so the one place the user
/// could learn that history had been collapsed said nothing about it.
async fn commit_compaction_epoch(
    db: &leveler_storage::Database,
    session_id: &SessionId,
    replacement: Vec<Message>,
    compacted_from: usize,
    ledger: Option<leveler_model::CompactionLedger>,
) -> Result<(), anyhow::Error> {
    // The replacement is the fold's model-visible output: it already carries
    // the breadcrumb, the task anchor, the retained round and the deterministic
    // carry row. Rebuilding a summary-only row here would discard all of them.
    let to = replacement.len();
    let payloads = replacement
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow::anyhow!("序列化摘要出错: {e}"))?;
    let mut events = vec![
        leveler_engine::EngineEvent::Compacted {
            from: compacted_from,
            to,
        }
        .to_row()
        .map_err(|e| anyhow::anyhow!("序列化压缩事件出错: {e}"))?,
    ];
    if let Some(ledger) = ledger {
        events.push(
            leveler_engine::EngineEvent::ContextCompaction { ledger }
                .to_row()
                .map_err(|e| anyhow::anyhow!("序列化压缩账本出错: {e}"))?,
        );
    }
    events.extend(
        epoch_event_rows(replacement, to as u64)
            .map_err(|e| anyhow::anyhow!("序列化任务状态出错: {e}"))?,
    );
    db.cut_context_epoch(session_id, &payloads, &events, leveler_core::now())
        .await?;
    Ok(())
}

fn epoch_event_rows(
    model_visible: Vec<Message>,
    through_ordinal: u64,
) -> Result<Vec<leveler_storage::EpochEventRow>, anyhow::Error> {
    let events = [
        leveler_engine::EngineEvent::ContextSnapshot {
            messages: model_visible,
            through_ordinal: Some(through_ordinal),
        },
        leveler_engine::EngineEvent::ProgressUpdated {
            ledger: leveler_coding_workflow::ProgressLedger::new_context_epoch(),
        },
        leveler_engine::EngineEvent::PlanUpdated {
            steps: vec![],
            created: false,
            call_id: None,
        },
        leveler_engine::EngineEvent::EvidenceLedgerUpdated {
            ledger: leveler_coding_workflow::EvidenceLedger::default(),
        },
    ];
    events.into_iter().map(|e| Ok(e.to_row()?)).collect()
}

async fn reset_session_task_epoch_db(
    db: &leveler_storage::Database,
    session_id: &SessionId,
    model_visible: Vec<Message>,
) -> Result<(), anyhow::Error> {
    let repo = leveler_storage::EventRepository::new(db);
    let now = leveler_core::now();
    // The epoch-cut snapshot supersedes the WHOLE post-cut transcript, so its
    // watermark is the live message count (all callers mutate messages before
    // resetting: clear/restore truncated them; /compact no longer comes
    // through here — it uses the atomic `cut_context_epoch`).
    let through_ordinal = MessageRepository::new(db).count(session_id).await?;
    for (tag, payload) in epoch_event_rows(model_visible, through_ordinal)? {
        repo.append(session_id, None, &tag, &payload, now).await?;
    }
    Ok(())
}

/// Deserialize a persisted `Message` payload into a `UiMessage`, or `None` for
/// tool/empty messages that have nothing to render.
fn ui_message(payload: &str) -> Option<UiMessage> {
    ui_message_at(payload, None, None)
}

/// `ordinal` is the persisted append position of this payload in the message
/// log — carried on snapshots so a client can interleave durable goal recaps
/// at the transcript position their checkpoint represents (long-goal P3).
/// The image attachments of one message, as the content-addressed refs a
/// client reopens. The stored image is the runtime-normalized PNG the model
/// was sent, so the ref's hash is the attachment's own store key.
fn attachment_image_refs(attachments: &[AttachmentRef]) -> Vec<leveler_model::StoredImageRef> {
    attachments
        .iter()
        .filter(|a| a.kind == AttachmentKind::Image)
        .map(|a| leveler_model::StoredImageRef {
            sha256: a.sha256.clone(),
            mime_type: a.mime_type.clone(),
            width: a.width,
            height: a.height,
            name: Some(a.name.clone()),
        })
        .collect()
}

/// Serialize the refs that travel with an accepted input journal row.
fn attachment_refs_json(attachments: &[AttachmentRef]) -> Result<String, ClientError> {
    serde_json::to_string(attachments)
        .map_err(|error| ClientError::Runtime(format!("could not record attachments: {error}")))
}

/// Read the refs the journal stored. Corrupt JSON is refused, never treated
/// as "no attachments": that would silently drop the user's pictures.
fn parse_attachment_refs(json: &str) -> Result<Vec<AttachmentRef>, String> {
    serde_json::from_str(json).map_err(|error| format!("unreadable attachment refs: {error}"))
}

fn attachment_refs_from_json(json: &str) -> Result<Vec<AttachmentRef>, ClientError> {
    parse_attachment_refs(json).map_err(ClientError::Runtime)
}

/// Materialize an accepted input's pictures for the model request. A missing
/// or unreadable object fails the delivery instead of being skipped.
fn load_steer_images(
    media_root: &std::path::Path,
    attachments: &[AttachmentRef],
) -> Result<Vec<ContentPart>, String> {
    let store = MediaStore::new(media_root);
    let mut images = Vec::new();
    for attachment in attachments
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Image)
    {
        let (media_type, data) = store
            .load_base64(&attachment.sha256)
            .map_err(|error| format!("{}: {error}", attachment.name))?;
        images.push(ContentPart::Image {
            source: ImageSource::Base64 { media_type, data },
        });
    }
    Ok(images)
}

/// The durable source identity of an imported session, for a client snapshot.
///
/// The origin table is the only authority. A read failure is reported as
/// "not imported" rather than blocking the whole snapshot: losing the badge
/// must not cost the client the session it is opening.
async fn project_foreign_origin(
    db: &leveler_storage::Database,
    session_id: &SessionId,
) -> Option<UiForeignOrigin> {
    let record = match ForeignSessionOriginRepository::new(db)
        .get(session_id.as_str())
        .await
    {
        Ok(record) => record?,
        Err(error) => {
            tracing::warn!(
                session_id = %session_id.as_str(),
                %error,
                "foreign-session origin could not be read"
            );
            return None;
        }
    };
    let Some(tool) = UiForeignTool::parse(&record.tool) else {
        tracing::warn!(
            session_id = %session_id.as_str(),
            tool = %record.tool,
            "foreign-session origin names an unknown tool"
        );
        return None;
    };
    Some(UiForeignOrigin {
        tool,
        native_id: record.native_id,
        source_path: record.source_path,
        source_cwd: record.source_cwd,
        imported_at: record.imported_at,
    })
}

/// Product wording for a rejected live switch (runtime notification text).
fn switch_rejection_detail(reason: &leveler_agent::SwitchRejection) -> String {
    match reason {
        leveler_agent::SwitchRejection::ToolCallingUnsupported => {
            "所选模型不支持工具调用".to_string()
        }
        leveler_agent::SwitchRejection::ImagesUnsupported => {
            "所选模型无法接收当前对话中的图片".to_string()
        }
        leveler_agent::SwitchRejection::ProfileUnavailable(error) => {
            format!("无法解析所选模型的配置：{error}")
        }
        leveler_agent::SwitchRejection::ExecutionOverridesUnavailable(error) => {
            format!("无法解析所选模型的执行配置：{error}")
        }
        leveler_agent::SwitchRejection::ContextWindowInsufficient(_) => {
            "所选模型的上下文窗口无法安全容纳当前对话".to_string()
        }
    }
}

fn ui_model_switch_rejection(
    reason: &leveler_agent::SwitchRejection,
) -> leveler_client_protocol::UiModelSwitchRejection {
    match reason {
        leveler_agent::SwitchRejection::ToolCallingUnsupported => {
            leveler_client_protocol::UiModelSwitchRejection::ToolCallingUnsupported
        }
        leveler_agent::SwitchRejection::ImagesUnsupported => {
            leveler_client_protocol::UiModelSwitchRejection::ImagesUnsupported
        }
        leveler_agent::SwitchRejection::ProfileUnavailable(_) => {
            leveler_client_protocol::UiModelSwitchRejection::ProfileUnavailable
        }
        leveler_agent::SwitchRejection::ExecutionOverridesUnavailable(_) => {
            leveler_client_protocol::UiModelSwitchRejection::ExecutionOverridesUnavailable
        }
        leveler_agent::SwitchRejection::ContextWindowInsufficient(_) => {
            leveler_client_protocol::UiModelSwitchRejection::ContextWindowInsufficient
        }
    }
}

fn ui_message_at(payload: &str, ordinal: Option<u64>, input_id: Option<&str>) -> Option<UiMessage> {
    let message: leveler_model::Message = serde_json::from_str(payload).ok()?;
    // Same rule as history replay: a protocol repair is model context, not a
    // snapshot row. Filtering the sentence would also hide user-authored English.
    if message.is_protocol_repair() {
        return None;
    }
    // Review notices are harness context. The durable review row is the
    // client's projection of them (reviewer card, status, report), so a
    // reopened conversation must not grow a second, prose-shaped copy. The
    // live path does not emit these rows either.
    if matches!(
        message.origin.as_ref(),
        Some(TranscriptOrigin::RuntimeNotice {
            notice: leveler_model::RuntimeNoticeKind::AssessmentStarted
                | leveler_model::RuntimeNoticeKind::AssessmentReport,
        })
    ) {
        return None;
    }
    let role = match message.role {
        Role::User => UiRole::User,
        Role::Assistant => UiRole::Assistant,
        Role::System => UiRole::System,
        Role::Tool => UiRole::Tool,
    };
    let text = message.text_content();
    let image_refs = crate::session_projection::stored_image_refs(&message);
    let images = message
        .content
        .iter()
        .filter(|p| matches!(p, ContentPart::Image { .. }))
        .count();
    // A message that was only a picture has no text, and dropping it here is
    // how a reopened session lost the turn entirely.
    if text.trim().is_empty() && images == 0 {
        return None;
    }
    // Only the runtime's own notices: origin says so for every row written
    // with a notice origin; the header list still covers legacy rows written
    // before origins were recorded.
    let kind = (role == UiRole::User
        && (message.origin.as_ref().is_some_and(|origin| {
            matches!(
                origin,
                TranscriptOrigin::RuntimeNotice { .. }
                    | TranscriptOrigin::DomainNotice { .. }
                    | TranscriptOrigin::BackgroundTaskResults { .. }
            )
        }) || text.lines().next().is_some_and(|first| {
            leveler_agent::RUNTIME_NOTICE_HEADERS.contains(&first.trim_end())
        })))
    .then_some(leveler_client_protocol::UiMessageKind::RuntimeNotice);
    // A row written from the accepted-input journal keeps the identity the
    // client saw at admission. That is what makes a Resumed row the same row,
    // not a second one with a fresh uuid.
    let kind = match input_id {
        Some(_) if role == UiRole::User => Some(UiMessageKind::DeliveredInput),
        _ => kind,
    };
    Some(UiMessage {
        id: input_id
            .map(MessageId::new)
            .unwrap_or_else(|| MessageId::new(leveler_core::new_uuid_string())),
        role,
        text,
        ordinal,
        kind,
        images,
        image_refs,
    })
}

/// Take the cancellation handle of one running child or tool call, if it is
/// still running.
fn take_cancel(
    children: &ChildCancels,
    session_id: &SessionId,
    child_id: &str,
) -> Option<CancellationToken> {
    children
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(session_id)
        .and_then(|running| running.remove(child_id))
}

fn request_cancel(
    children: &ChildCancels,
    session_id: &SessionId,
    child_id: &str,
) -> Option<CancellationToken> {
    children
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(session_id)
        .and_then(|running| running.get(child_id).cloned())
}

fn remove_child_cancel(children: &ChildCancels, session_id: &SessionId, child_id: &str) {
    let mut running = children
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(per) = running.get_mut(session_id) {
        per.remove(child_id);
        if per.is_empty() {
            running.remove(session_id);
        }
    }
}

#[cfg(test)]
mod side_question_tests {
    use super::*;

    #[test]
    fn side_question_keeps_the_mode_contract_and_is_not_a_runtime_fact() {
        let message = side_question_message(
            "why this design?",
            "【当前运行时状态 · 只读快照】\n主任务: 空闲",
        );
        let text = message.text_content();
        // The contract bounds side effects, not investigation.
        assert!(text.contains("可以使用只读工具"), "{text}");
        assert!(!text.contains("不要调用任何工具"), "{text}");
        assert!(text.contains("不要修改工作区"), "{text}");
        assert!(text.contains("不要推进或改变主任务"), "{text}");
        // The observer projection travels with the question but is not the
        // contract: the message stays CoreContract, not a runtime fact row.
        assert!(text.contains("只读快照"), "{text}");
        assert!(text.contains("why this design?"), "{text}");
        assert_ne!(message.origin, Some(TranscriptOrigin::UserInput));
        let class = leveler_model::classify_transcript_origin(message.origin.as_ref());
        assert_ne!(class.authority, leveler_model::PromptAuthority::RuntimeFact);
        assert_eq!(
            class.authority,
            leveler_model::PromptAuthority::CoreContract
        );
        assert!(!class.authority_mismatch);
        assert_ne!(class.authority, leveler_model::PromptAuthority::UserIntent);
    }
}

#[cfg(test)]
mod runtime_notice_tests {
    use super::*;

    fn persisted(role: Role, text: &str) -> String {
        serde_json::to_string(&leveler_model::Message::text(role, text)).unwrap()
    }

    /// A settlement notice is a user-role message in the transcript, but the
    /// runtime wrote it. The snapshot says so; a user's own message stays
    /// ordinary.
    #[test]
    fn a_runtime_notice_is_marked_and_a_user_message_is_not() {
        let notice = ui_message(&persisted(
            Role::User,
            "## Background sub-agent settled\nEuclid (c1, role=explorer) has finished.",
        ))
        .unwrap();
        assert_eq!(
            notice.kind,
            Some(leveler_client_protocol::UiMessageKind::RuntimeNotice)
        );
        let typed = ui_message(&persisted(
            Role::User,
            "## Background sub-agent settled? what is that",
        ))
        .unwrap();
        let plain = ui_message(&persisted(Role::User, "please fix the parser")).unwrap();
        assert_eq!(plain.kind, None);
        assert_eq!(
            typed.kind, None,
            "a notice header is a whole first line, not a prefix a user can type into"
        );
    }

    #[test]
    fn background_result_origin_marks_snapshot_context_without_reclassifying_a_user() {
        for text in ["Background task terminal result: {}", "任务完成"] {
            let payload = |origin| {
                serde_json::to_string(&leveler_model::Message::user(text.to_owned(), origin))
                    .unwrap()
            };
            let background = TranscriptOrigin::BackgroundTaskResults {
                task_ids: vec!["bg-1".to_string()],
            };
            let notice = ui_message(&payload(background)).unwrap();
            assert_eq!(notice.kind, Some(UiMessageKind::RuntimeNotice));
            assert_eq!(notice.text, text);
            let user = ui_message(&payload(TranscriptOrigin::UserInput)).unwrap();
            assert_eq!(user.kind, None);
            assert_eq!(user.text, text);
        }
    }

    /// The goal closeout row uses the user transport role so the model sees it.
    /// The snapshot is what a person sees, so that row is absent. English the
    /// person actually wrote stays a user message, origin or not.
    #[test]
    fn a_protocol_repair_is_absent_from_the_snapshot() {
        let nudge = serde_json::to_string(&leveler_model::Message::user(
            "Goal remains active. Continue working toward the original goal, and resolve it \
             with update_goal(complete|blocked) when the work is finished or cannot proceed.",
            TranscriptOrigin::ProtocolRepair {
                repair: leveler_model::ProtocolRepairKind::PendingObjective,
            },
        ))
        .unwrap();
        assert!(
            ui_message(&nudge).is_none(),
            "a protocol repair must not become a snapshot user row"
        );

        let authored = serde_json::to_string(&leveler_model::Message::user_input(
            "Goal remains active. I wrote this myself.",
        ))
        .unwrap();
        let shown = ui_message(&authored).unwrap();
        assert_eq!(shown.role, UiRole::User);
        assert_eq!(shown.kind, None);
        assert!(shown.text.contains("I wrote this myself."));

        let historical = ui_message(&persisted(Role::User, "please continue")).unwrap();
        assert_eq!(historical.role, UiRole::User);
        assert_eq!(historical.text, "please continue");

        let other_repair = serde_json::to_string(&leveler_model::Message::user(
            "Continue from where the answer was cut off.",
            TranscriptOrigin::ProtocolRepair {
                repair: leveler_model::ProtocolRepairKind::LengthContinuation,
            },
        ))
        .unwrap();
        assert!(
            ui_message(&other_repair).is_none(),
            "every protocol repair is harness control, not a user turn"
        );
    }

    /// The review notices are harness context the model reads. A client draws
    /// the review row instead, so these must not become extra user bubbles.
    /// The `/review` command the person typed is a real user message.
    #[test]
    fn review_notices_are_not_snapshot_user_rows() {
        for notice in [
            leveler_model::RuntimeNoticeKind::AssessmentStarted,
            leveler_model::RuntimeNoticeKind::AssessmentReport,
        ] {
            let raw = serde_json::to_string(&leveler_model::Message::user(
                "## Review settled\n\n- review_id: review-1",
                TranscriptOrigin::RuntimeNotice { notice },
            ))
            .unwrap();
            assert!(
                ui_message(&raw).is_none(),
                "the durable review row is the client's projection: {notice:?}"
            );
        }

        let command = serde_json::to_string(&leveler_model::Message::user_input(
            "/review @workspace 检查这次交付",
        ))
        .unwrap();
        let shown = ui_message(&command).expect("the command is the user's own row");
        assert_eq!(shown.role, UiRole::User);
        assert!(shown.text.starts_with("/review @workspace"));
    }
}

#[cfg(test)]
mod child_cancel_tests {
    use super::*;
    use leveler_agent::SteeringSource;

    /// A started child can be cancelled alone, exactly once; an ended child is
    /// not running, and asking to cancel it finds nothing to stop.
    #[test]
    fn a_running_child_can_be_cancelled_and_an_ended_one_cannot() {
        let children: ChildCancels = Arc::new(Mutex::new(HashMap::new()));
        let temp = tempfile::tempdir().unwrap();
        let session = SessionId::new("s1");
        let steering = SessionSteering {
            app: Arc::new(
                Application::assemble(leveler_project::Layout::from_parts(
                    temp.path().to_path_buf(),
                    temp.path().join("configs"),
                    temp.path().join("state"),
                ))
                .unwrap(),
            ),
            active: Default::default(),
            session_id: session.clone(),
            media_root: temp.path().join("media"),
            events: tokio::sync::broadcast::channel(32).0.into(),
            seed: None,
            goal: Arc::new(Mutex::new(GoalSteer::default())),
            children: children.clone(),
            tool_calls: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(target_os = "macos")]
            recordings: Default::default(),
            tool_yields: Arc::new(Mutex::new(HashMap::new())),
        };
        let running = CancellationToken::new();
        steering.child_started("c1", running.clone());
        steering.child_started("c2", CancellationToken::new());
        steering.child_ended("c2");

        take_cancel(&children, &session, "c1")
            .expect("a running child has a handle")
            .cancel();
        assert!(running.is_cancelled());
        assert!(
            take_cancel(&children, &session, "c1").is_none(),
            "a handle is used once"
        );
        assert!(
            take_cancel(&children, &session, "c2").is_none(),
            "an ended child is not running"
        );
        assert!(take_cancel(&children, &SessionId::new("other"), "c1").is_none());
    }
}

#[cfg(test)]
mod title_tests {
    use super::title_from_first_message;

    #[test]
    fn first_sentence_of_first_line_wins() {
        assert_eq!(
            title_from_first_message("帮我修复登录超时的 bug。另外看下日志。").as_deref(),
            Some("帮我修复登录超时的 bug")
        );
        assert_eq!(
            title_from_first_message("\n\n  fix the login bug! then logs\n").as_deref(),
            Some("fix the login bug")
        );
    }

    #[test]
    fn dots_in_paths_and_versions_do_not_split() {
        assert_eq!(
            title_from_first_message("升级 v1.2 后 src/main.rs 编译不过").as_deref(),
            Some("升级 v1.2 后 src/main.rs 编译不过")
        );
    }

    #[test]
    fn long_titles_cap_at_40_chars_and_blank_is_none() {
        let long = "这".repeat(80);
        assert_eq!(title_from_first_message(&long).unwrap().chars().count(), 40);
        assert_eq!(title_from_first_message("   \n  "), None);
        assert_eq!(title_from_first_message("？？？"), None);
    }
}

#[cfg(test)]
mod approval_policy_tests {
    use super::{
        Arc, HashMap, ModelRef, Mutex, PermissionProfile, SessionId, SessionRuntimeConfig,
        install_persisted_config,
    };
    #[test]
    fn an_explicit_attach_during_hydration_is_not_overwritten() {
        use std::sync::Barrier;
        let session_id = SessionId::new("concurrent-policy");
        let initial = SessionRuntimeConfig {
            model: Some(ModelRef::new("mock", "m")),
            mode: PermissionProfile::Assisted,
            permission_contract: leveler_execution::PermissionContract::V2,
            sandbox: false,
            collaboration: "chat".into(),
            approval_policy: ApprovalPolicy::Interactive,
            thinking: None,
        };
        let configs = Arc::new(Mutex::new(HashMap::from([(session_id.clone(), initial)])));
        let durable_read = Arc::new(Barrier::new(2));
        let attached = Arc::new(Barrier::new(2));
        let worker = {
            let configs = configs.clone();
            let session_id = session_id.clone();
            let durable_read = durable_read.clone();
            let attached = attached.clone();
            std::thread::spawn(move || {
                let mut hydrated = configs.lock().unwrap()[&session_id].clone();
                hydrated.model = Some(ModelRef::new("mock", "selected"));
                durable_read.wait();
                attached.wait();
                install_persisted_config(&configs, &session_id, hydrated)
            })
        };
        durable_read.wait();
        configs
            .lock()
            .unwrap()
            .get_mut(&session_id)
            .unwrap()
            .approval_policy = ApprovalPolicy::AutoApprove;
        attached.wait();
        let hydrated = worker.join().unwrap();
        assert_eq!(hydrated.approval_policy, ApprovalPolicy::AutoApprove);
        let stored = configs.lock().unwrap();
        assert_eq!(
            stored[&session_id].approval_policy,
            ApprovalPolicy::AutoApprove
        );
        assert_eq!(
            stored[&session_id].model,
            Some(ModelRef::new("mock", "selected"))
        );
    }

    use super::should_auto_approve;
    use leveler_client_protocol::ApprovalPolicy;

    #[test]
    fn per_session_auto_approve_needs_no_global_flag() {
        // §6.B — on a plain daemon (global off), an unattended goal session
        // auto-approves while an interactive session on the SAME daemon prompts.
        assert!(should_auto_approve(
            Some(ApprovalPolicy::AutoApprove),
            false
        ));
        assert!(!should_auto_approve(
            Some(ApprovalPolicy::Interactive),
            false
        ));
        // No stored config (e.g. a restored session) prompts unless the global
        // fallback applies.
        assert!(!should_auto_approve(None, false));
    }

    #[test]
    fn global_auto_approve_stays_a_backward_compatible_fallback() {
        // `serve --auto-approve` keeps auto-approving every session regardless of
        // per-session policy.
        assert!(should_auto_approve(Some(ApprovalPolicy::Interactive), true));
        assert!(should_auto_approve(None, true));
        assert!(should_auto_approve(Some(ApprovalPolicy::AutoApprove), true));
    }
}

#[cfg(test)]
mod collab_route_tests {
    use super::collaboration_routes_submit_to_goal;

    #[test]
    fn goal_collaboration_routes_plain_submit_to_goal_profile() {
        assert!(collaboration_routes_submit_to_goal("goal"));
        assert!(collaboration_routes_submit_to_goal("Goal"));
    }

    #[test]
    fn chat_and_plan_stay_on_content_turn() {
        assert!(!collaboration_routes_submit_to_goal("chat"));
        assert!(!collaboration_routes_submit_to_goal("plan"));
        assert!(!collaboration_routes_submit_to_goal(""));
    }
}

#[cfg(test)]
mod resumable_task_tests {
    use super::task_outcome_is_resumable;
    use leveler_lifecycle::{StopReason, TaskOutcome};
    use leveler_model::{ModelError, ModelErrorKind};

    fn failed(kind: ModelErrorKind) -> bool {
        task_outcome_is_resumable(
            &TaskOutcome::Failed,
            None,
            Some(&ModelError::new(kind, "x")),
        )
    }

    #[test]
    fn interruption_and_budget_windows_are_resumable() {
        assert!(task_outcome_is_resumable(
            &TaskOutcome::Interrupted,
            None,
            None
        ));
        assert!(task_outcome_is_resumable(
            &TaskOutcome::BudgetLimited,
            None,
            None
        ));
    }

    #[test]
    fn recoverable_provider_failures_are_resumable() {
        for kind in [
            ModelErrorKind::ProviderUnavailable,
            ModelErrorKind::Transport,
            ModelErrorKind::StreamInterrupted,
            ModelErrorKind::Timeout,
            ModelErrorKind::RateLimit,
        ] {
            assert!(failed(kind), "{kind:?} must be resumable");
        }
    }

    #[test]
    fn non_recoverable_failures_are_not_resumable() {
        for kind in [
            ModelErrorKind::InvalidRequest,
            ModelErrorKind::Auth,
            ModelErrorKind::Decode,
            ModelErrorKind::ConversationProtocol,
            ModelErrorKind::Other,
        ] {
            assert!(!failed(kind), "{kind:?} must not be resumable");
        }
        assert!(
            !task_outcome_is_resumable(&TaskOutcome::Failed, None, None),
            "an untyped failure has no proven resume path"
        );
    }

    #[test]
    fn a_declared_completion_is_terminal_but_an_answer_is_not() {
        // `StopReason::Completed` is the model's own declaration.
        assert!(!task_outcome_is_resumable(
            &TaskOutcome::Completed,
            Some(StopReason::Completed),
            None
        ));
        // A legacy row with no stop carries no declaration either, so it is
        // treated as the old meaning: terminal.
        assert!(!task_outcome_is_resumable(
            &TaskOutcome::Completed,
            None,
            None
        ));
        // The bad-dogfood shape: the session row says `completed`, but the
        // durable stop is `answered` — the model answered a partial summary
        // and the runtime never received a goal terminal. This must be
        // resumable, or the remaining work is unreachable.
        assert!(
            task_outcome_is_resumable(&TaskOutcome::Completed, Some(StopReason::Answered), None),
            "an answered terminal is not a proven completion"
        );
        assert!(
            task_outcome_is_resumable(&TaskOutcome::Blocked, Some(StopReason::Blocked), None),
            "a blocked goal is retryable through its own recorded objective"
        );
    }

    #[test]
    fn an_explicitly_cancelled_task_is_not_resumable() {
        assert!(
            !task_outcome_is_resumable(&TaskOutcome::Cancelled, None, None),
            "an explicit task cancel must not be resumable"
        );
    }
}

#[cfg(test)]
mod context_ops_tests {
    use super::*;
    use leveler_coding_workflow::{ProgressLedger, TurnPhase};
    use leveler_model::{Message, Role};
    use leveler_storage::{Database, EventRepository, SessionRecord, SessionRepository};

    #[tokio::test]
    async fn reset_task_epoch_makes_progress_terminal_for_inheritance() {
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let id = SessionId::new(session.id.clone());

        // Simulate an open in-flight progress ledger.
        let open = ProgressLedger {
            cumulative_commands: 9,
            phase: TurnPhase::Active,
            ..Default::default()
        };
        let (tag, payload) = leveler_engine::EngineEvent::ProgressUpdated {
            ledger: open.clone(),
        }
        .to_row()
        .unwrap();
        EventRepository::new(&db)
            .append(&id, None, &tag, &payload, leveler_core::now())
            .await
            .unwrap();

        // Pre-cut snapshot must not remain latest after epoch reset.
        let (tag, payload) = leveler_engine::EngineEvent::ContextSnapshot {
            messages: vec![Message::text(Role::User, "old bulky history line")],
            through_ordinal: None,
        }
        .to_row()
        .unwrap();
        EventRepository::new(&db)
            .append(&id, None, &tag, &payload, leveler_core::now())
            .await
            .unwrap();

        reset_session_task_epoch_db(&db, &id, Vec::new())
            .await
            .unwrap();

        // Last ProgressUpdated must be terminal (same gate engine uses for seed).
        let rows = EventRepository::new(&db).load(&id).await.unwrap();
        let mut last_progress = None;
        let mut last_snapshot = None;
        for row in rows {
            match leveler_engine::EngineEvent::from_payload(&row.payload) {
                Ok(leveler_engine::EngineEvent::ProgressUpdated { ledger }) => {
                    last_progress = Some(ledger);
                }
                Ok(leveler_engine::EngineEvent::ContextSnapshot { messages, .. }) => {
                    last_snapshot = Some(messages);
                }
                _ => {}
            }
        }
        let last = last_progress.expect("progress event");
        assert!(
            last.is_terminal_for_inheritance(),
            "clear/compact/restore epoch must not re-seed task state: {last:?}"
        );
        assert_eq!(last.cumulative_commands, 0);
        let snap = last_snapshot.expect("context snapshot");
        assert!(
            snap.is_empty(),
            "epoch cut must supersede pre-cut ContextSnapshot; got {snap:?}"
        );
    }

    #[tokio::test]
    async fn compact_epoch_reset_installs_summary_snapshot() {
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let id = SessionId::new(session.id.clone());
        let (tag, payload) = leveler_engine::EngineEvent::ContextSnapshot {
            messages: vec![Message::text(Role::User, "pre-compact long history")],
            through_ordinal: None,
        }
        .to_row()
        .unwrap();
        EventRepository::new(&db)
            .append(&id, None, &tag, &payload, leveler_core::now())
            .await
            .unwrap();
        let summary = Message::text(Role::User, "COMPACTION SUMMARY: done");
        reset_session_task_epoch_db(&db, &id, vec![summary.clone()])
            .await
            .unwrap();
        let rows = EventRepository::new(&db).load(&id).await.unwrap();
        let mut last_snapshot = None;
        for row in rows {
            if let Ok(leveler_engine::EngineEvent::ContextSnapshot { messages, .. }) =
                leveler_engine::EngineEvent::from_payload(&row.payload)
            {
                last_snapshot = Some(messages);
            }
        }
        let snap = last_snapshot.expect("snapshot");
        assert_eq!(snap.len(), 1);
        assert!(
            snap[0].text_content().contains("COMPACTION SUMMARY"),
            "compact must pin summary as model-visible snapshot: {snap:?}"
        );
    }

    /// `/compact` must record the SAME durable fact the automatic compaction
    /// records. It wrote only the epoch-reset rows, so the one observation a
    /// user got was a notification that fades — and the TUI's own replay of
    /// the durable log (triggered by the snapshot /compact pushes) then
    /// rebuilt the conversation with nothing in it saying history had been
    /// collapsed.
    #[tokio::test]
    async fn manual_compact_persists_the_canonical_compaction_fact() {
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let id = SessionId::new(session.id.clone());
        let messages = vec![
            Message::text(Role::System, "sys"),
            Message::user_input("task"),
            Message::text(Role::Assistant, "a"),
            Message::text(Role::Assistant, "b"),
            Message::text(Role::Assistant, "c"),
        ];
        let replacement =
            leveler_coding_context::compact_messages(&messages, 1, 0, Some("done"), None);
        let mut ledger = leveler_model::CompactionLedger::new(
            leveler_model::CompactionTrigger::Manual,
            leveler_model::CompactionOutcome::Committed,
        );
        ledger.messages_before = Some(12);
        ledger.messages_after = Some(replacement.len());
        ledger.before_tokens_estimated = 100;
        ledger.after_tokens_estimated = 40;
        ledger.reclaimed_tokens_estimated = 60;

        commit_compaction_epoch(&db, &id, replacement, 12, Some(ledger))
            .await
            .unwrap();

        let compacted: Vec<(usize, usize)> = EventRepository::new(&db)
            .load(&id)
            .await
            .unwrap()
            .iter()
            .filter_map(|row| {
                match leveler_engine::EngineEvent::from_payload(&row.payload).ok()? {
                    leveler_engine::EngineEvent::Compacted { from, to } => Some((from, to)),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(
            compacted,
            vec![(12, 4)],
            "one durable compaction fact, counting the replacement rows"
        );
        let ledger_row = EventRepository::new(&db)
            .load(&id)
            .await
            .unwrap()
            .into_iter()
            .find_map(
                |row| match leveler_engine::EngineEvent::from_payload(&row.payload).ok()? {
                    leveler_engine::EngineEvent::ContextCompaction { ledger } => Some(ledger),
                    _ => None,
                },
            )
            .expect("manual compaction persists its structured ledger fact");
        assert_eq!(ledger_row.trigger, leveler_model::CompactionTrigger::Manual);
        assert_eq!(
            ledger_row.outcome,
            leveler_model::CompactionOutcome::Committed
        );
        assert_eq!(ledger_row.messages_before, Some(12));
        assert_eq!(ledger_row.messages_after, Some(4));
        assert_eq!(ledger_row.reclaimed_tokens_estimated, 60);
        let snapshot = EventRepository::new(&db)
            .load(&id)
            .await
            .unwrap()
            .into_iter()
            .rev()
            .find_map(
                |row| match leveler_engine::EngineEvent::from_payload(&row.payload).ok()? {
                    leveler_engine::EngineEvent::ContextSnapshot { messages, .. } => Some(messages),
                    _ => None,
                },
            )
            .expect("context snapshot");
        assert!(
            snapshot.iter().any(|message| message
                .text_content()
                .contains(leveler_model::COMPACTION_BREADCRUMB_MARKER)),
            "the manual fold must be recognizable as a compaction context: {snapshot:?}"
        );
    }

    /// The `/compact` transaction deletes the rows that recorded a background
    /// task result. Their task identities are the only durable evidence that
    /// the fact already reached this transcript, so the rebuilt breadcrumb must
    /// keep the ones the caller computed. Dropping them makes the next
    /// admission inject the same terminal result again.
    #[tokio::test]
    async fn manual_compact_keeps_delivered_background_facts() {
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let id = SessionId::new(session.id.clone());
        let messages = vec![
            Message::text(Role::System, "sys"),
            Message::user_input("task"),
            Message {
                origin: Some(TranscriptOrigin::BackgroundTaskResults {
                    task_ids: vec!["bg-1".to_string()],
                }),
                role: Role::User,
                content: vec![leveler_model::ContentPart::Text {
                    text: "background result".to_string(),
                }],
                route: None,
            },
            Message::text(Role::Assistant, "a"),
            Message::text(Role::Assistant, "b"),
        ];
        let replacement =
            leveler_coding_context::compact_messages(&messages, 1, 0, Some("done"), None);

        commit_compaction_epoch(&db, &id, replacement, 12, None)
            .await
            .unwrap();

        let rows = MessageRepository::new(&db).load(&id).await.unwrap();
        let stored: Vec<Message> = rows
            .iter()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect();
        assert!(
            stored.iter().any(|message| {
                message
                    .origin
                    .as_ref()
                    .map(TranscriptOrigin::delivered_background_task_ids)
                    == Some(&["bg-1".to_string()][..])
            }),
            "the manual fold must keep the delivered background-task identities: {stored:?}"
        );
    }

    /// The marker has to survive the path the TUI actually reads on a reopen
    /// or a post-compact resync: the durable log projected back into runtime
    /// events. Manual and automatic compaction must arrive as the same event.
    #[tokio::test]
    async fn manual_and_automatic_compaction_replay_the_same_observation() {
        use leveler_client_protocol::RuntimeEvent;

        async fn replayed_compactions(db: &Database, id: &SessionId) -> Vec<(u32, u32)> {
            crate::session_history::load_session_history(db, id)
                .await
                .unwrap()
                .0
                .into_iter()
                .filter_map(|entry| match entry.event {
                    RuntimeEvent::ContextCompacted { from, to } => Some((from, to)),
                    _ => None,
                })
                .collect()
        }

        async fn session_with_a_turn(db: &Database) -> SessionId {
            let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
            SessionRepository::new(db).create(&session).await.unwrap();
            let id = SessionId::new(session.id.clone());
            // The real shape a compaction lands in: a turn that has already
            // settled. The replay bridge publishes one terminal and drops
            // everything after it, which is exactly what buried the marker.
            for event in [
                leveler_engine::EngineEvent::TurnStarted {
                    turn_id: leveler_core::TurnId::generate(),
                    kind: leveler_engine::TurnKind::Chat,
                },
                leveler_engine::EngineEvent::TaskFinished {
                    outcome: leveler_lifecycle::TaskOutcome::Completed,
                    reason: None,
                    failure: None,
                    stop: Some(leveler_lifecycle::StopReason::Answered),
                    warnings: Vec::new(),
                    verification: None,
                },
            ] {
                let (tag, payload) = event.to_row().unwrap();
                EventRepository::new(db)
                    .append(&id, None, &tag, &payload, leveler_core::now())
                    .await
                    .unwrap();
            }
            id
        }

        // Manual: the /compact transaction.
        let db = Database::connect_in_memory().await.unwrap();
        let manual = session_with_a_turn(&db).await;
        commit_compaction_epoch(
            &db,
            &manual,
            vec![Message::text(Role::User, "对话摘要（已压缩历史）：done")],
            12,
            None,
        )
        .await
        .unwrap();

        // Automatic: what the agent loop appends on its own.
        let auto = session_with_a_turn(&db).await;
        let (tag, payload) = leveler_engine::EngineEvent::Compacted { from: 12, to: 1 }
            .to_row()
            .unwrap();
        EventRepository::new(&db)
            .append(&auto, None, &tag, &payload, leveler_core::now())
            .await
            .unwrap();

        assert_eq!(
            replayed_compactions(&db, &manual).await,
            vec![(12, 1)],
            "a manual compaction is observable after a replay"
        );
        assert_eq!(
            replayed_compactions(&db, &manual).await,
            replayed_compactions(&db, &auto).await,
            "manual and automatic compaction converge on one observation"
        );

        // An automatic compaction happens INSIDE a running turn, before its
        // terminal. Grouping an epoch cut separately must not split that turn
        // or cost it its terminal.
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let mid_turn = SessionId::new(session.id.clone());
        for event in [
            leveler_engine::EngineEvent::TurnStarted {
                turn_id: leveler_core::TurnId::generate(),
                kind: leveler_engine::TurnKind::Chat,
            },
            leveler_engine::EngineEvent::Compacted { from: 30, to: 1 },
            leveler_engine::EngineEvent::TaskFinished {
                outcome: leveler_lifecycle::TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(leveler_lifecycle::StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        ] {
            let (tag, payload) = event.to_row().unwrap();
            EventRepository::new(&db)
                .append(&mid_turn, None, &tag, &payload, leveler_core::now())
                .await
                .unwrap();
        }
        let entries = crate::session_history::load_session_history(&db, &mid_turn)
            .await
            .unwrap()
            .0;
        assert_eq!(
            entries
                .iter()
                .filter(|e| matches!(e.event, RuntimeEvent::ContextCompacted { .. }))
                .count(),
            1,
            "the automatic compaction still replays"
        );
        assert_eq!(
            entries.iter().filter(|e| e.turn_start).count(),
            1,
            "and it does not open a turn of its own: {entries:#?}"
        );
        assert_eq!(
            entries
                .iter()
                .filter(|e| matches!(
                    e.event,
                    RuntimeEvent::TurnAnswered
                        | RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                        | RuntimeEvent::TurnCompletedWithWarnings { .. }
                ))
                .count(),
            1,
            "the turn keeps its terminal: {entries:#?}"
        );
    }

    #[test]
    fn compact_parse_rejects_corrupt_row_without_dropping_siblings() {
        let good = serde_json::to_string(&Message::text(Role::User, "ok")).unwrap();
        let payloads = vec![
            good.clone(),
            good.clone(),
            "{not-json".to_string(),
            good.clone(),
        ];
        let err = parse_history_messages_strict(&payloads).unwrap_err();
        assert!(
            err.contains("第 3 条"),
            "must name the corrupt ordinal: {err}"
        );
        // All-or-nothing: no partial Vec is returned on error.
        assert!(parse_history_messages_strict(&[good.clone(), good]).is_ok());
    }
}

#[cfg(test)]
mod in_flight_tests {
    use super::*;

    fn registered(registry: &InFlightCommands, command_id: &CommandId) -> bool {
        registry.lock().unwrap().contains_key(command_id.as_str())
    }

    /// The local ambiguity window opens before the receipt exists: whenever the
    /// receipt write runs, the command is already registered.
    #[tokio::test]
    async fn a_command_is_in_flight_before_its_receipt_is_written() {
        let registry: InFlightCommands = Arc::default();
        let command_id = CommandId::new("cmd-window");
        let (entry, seen_during_write) = InFlightDelivery::admit(&registry, &command_id, async {
            registered(&registry, &command_id)
        })
        .await;
        assert!(
            seen_during_write,
            "registration must precede the receipt write"
        );
        assert!(registered(&registry, &command_id));
        drop(entry);
        assert!(!registered(&registry, &command_id));
    }

    /// One delivery leaving must not unregister another still handling the
    /// same command; a kept registration outlives its delivery.
    #[test]
    fn registrations_are_counted_and_a_kept_one_stays() {
        let registry: InFlightCommands = Arc::default();
        let command_id = CommandId::new("cmd-twice");
        let first = InFlightDelivery::enter(&registry, &command_id);
        let second = InFlightDelivery::enter(&registry, &command_id);
        drop(second);
        assert!(registered(&registry, &command_id));
        first.keep_for_this_boot();
        assert!(registered(&registry, &command_id));
    }
}

#[cfg(test)]
mod terminal_assist_tests {
    use super::*;
    use leveler_test_support::{MockResponse, MockServer};
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_single_terminal_prediction_survives_the_admission_release_boundary() {
        let server = MockServer::start_one(MockResponse::json_ok(
            r#"{"id":"assist","choices":[{"message":{"role":"assistant","content":"运行测试"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":3,"total_tokens":13}}"#,
        )).await;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("configs/providers")).unwrap();
        std::fs::create_dir_all(tmp.path().join("configs/models")).unwrap();
        std::fs::write(
            tmp.path().join("configs/providers/mock.yaml"),
            format!(
                "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
                server.base_url()
            ),
        )
        .unwrap();
        std::fs::write(tmp.path().join("configs/models/m.yaml"), r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 8192, reliable_context: 4096, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#).unwrap();
        let layout = leveler_project::Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Arc::new(Application::assemble(layout).unwrap());
        let model = ModelRef::new("mock", "m");
        let session = app
            .create_session(&model, "prediction boundary")
            .await
            .unwrap();
        let db = app.open_database().await.unwrap();
        let history = [
            Message::text(Role::User, "完成修复后运行测试"),
            Message::text(Role::Assistant, "修复已完成，等待运行测试。"),
        ]
        .iter()
        .map(|message| serde_json::to_string(message).unwrap())
        .collect::<Vec<_>>();
        MessageRepository::new(&db)
            .append(&session, &history, leveler_core::now())
            .await
            .unwrap();
        let client = Arc::new(InProcessRuntimeClient::new(
            app.clone(),
            model,
            PermissionProfile::Assisted,
            false,
        ));
        let active = client.active.clone();
        let lease = active.admit(&session).unwrap();
        let events = client.events_for(&session);
        let mut rx = events.subscribe();
        let (published_tx, published_rx) = oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let producer_active = active.clone();
        let producer_events = events.clone();
        let producer = std::thread::spawn(move || {
            let mut bridge =
                EventBridge::new(producer_events.clone()).with_terminal_publisher(move |event| {
                    producer_active.finish_with(&lease, || {
                        producer_events.send(event).unwrap();
                        published_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                    });
                });
            bridge.forward(leveler_engine::EngineEvent::TaskFinished {
                outcome: leveler_lifecycle::TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(leveler_agent::StopReason::Completed),
                warnings: Vec::new(),
                verification: None,
            });
        });
        published_rx.await.unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::TurnCompleted
        ));
        let (attempt_tx, attempt_rx) = oneshot::channel();
        let (done_tx, mut done_rx) = oneshot::channel();
        let handle = tokio::runtime::Handle::current();
        let command_client = client.clone();
        let consumer = std::thread::spawn(move || {
            attempt_tx.send(()).unwrap();
            handle
                .block_on(command_client.send(ClientCommand::RequestPromptSuggestion {
                    session_id: session,
                }))
                .unwrap();
            done_tx.send(()).unwrap();
        });
        attempt_rx.await.unwrap();
        let returned_before_release =
            tokio::time::timeout(Duration::from_millis(100), &mut done_rx)
                .await
                .is_ok();
        release_tx.send(()).unwrap();
        producer.join().unwrap();
        consumer.join().unwrap();
        assert!(
            !returned_before_release,
            "the terminal consumer discarded its single request before admission release; provider requests: {}",
            server.request_count()
        );
        let event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, RuntimeEvent::PromptSuggestion { text } if text == "运行测试"));
        assert_eq!(
            server.request_count(),
            1,
            "one command must cause one provider request"
        );
    }
}

/// Start the short-lived dispatcher for one explicit run-now slot.
///
/// The action is still claimed and executed by the shared dispatcher through
/// this runtime. The child claims only the named occurrence, follows that run
/// to its terminal fact, and exits; it never performs a generic due pass. Its
/// output is discarded because a run's observed outcome belongs to the
/// schedule store, never to an unobserved pipe.
fn spawn_schedule_dispatch(app: &Application, occurrence: &str) -> Result<(), String> {
    crate::schedule_tools::dispatch_trigger(&app.layout)(occurrence)
}

#[cfg(test)]
mod session_declaration_tests {
    use super::*;
    use leveler_client_protocol::UiTaskDeclaration;
    use leveler_coding_workflow::AgentState;
    use leveler_lifecycle::{SessionStatus, StopReason, TaskOutcome};

    #[tokio::test]
    async fn session_list_projects_latest_durable_declaration_without_rewriting_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("configs/models")).unwrap();
        std::fs::create_dir_all(tmp.path().join("configs/providers")).unwrap();
        let app = Arc::new(
            Application::assemble(leveler_project::Layout::from_parts(
                tmp.path().to_path_buf(),
                tmp.path().join("configs"),
                tmp.path().join("state"),
            ))
            .unwrap(),
        );
        let db = app.open_database().await.unwrap();
        let row = leveler_storage::SessionRecord::new(
            "/repo",
            "a question",
            "mock/m",
            leveler_core::now(),
        );
        SessionRepository::new(&db).create(&row).await.unwrap();
        let id = SessionId::new(row.id);
        SessionRepository::new(&db)
            .update_status(
                &id,
                SessionStatus::Completed,
                AgentState::Complete,
                leveler_core::now(),
            )
            .await
            .unwrap();
        let client = InProcessRuntimeClient::new(
            app,
            ModelRef::new("mock", "m"),
            PermissionProfile::Assisted,
            false,
        );
        let summaries = client.list_sessions(true).await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(
            summaries[0].declaration, None,
            "legacy completion must remain unknown"
        );
        for (stop, declaration) in [
            (
                Some(StopReason::Answered),
                Some(UiTaskDeclaration::Answered),
            ),
            (
                Some(StopReason::Completed),
                Some(UiTaskDeclaration::Completed),
            ),
            (Some(StopReason::BudgetExhausted), None),
            (None, None),
        ] {
            let event = leveler_engine::EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                stop,
                failure: None,
                warnings: Vec::new(),
                verification: None,
            };
            let (tag, payload) = event.to_row().unwrap();
            leveler_storage::EventRepository::new(&db)
                .append(&id, None, &tag, &payload, leveler_core::now())
                .await
                .unwrap();
            let summaries = client.list_sessions(true).await.unwrap();
            assert_eq!(
                summaries[0].declaration, declaration,
                "latest stop is the only declaration source"
            );
            assert_eq!(
                summaries[0].status, "completed",
                "projection must not rewrite session lifecycle"
            );
        }
    }
}

#[cfg(test)]
mod recovered_continuation_tests {
    use super::*;
    use leveler_lifecycle::TaskOutcome;

    async fn fixture() -> (
        tempfile::TempDir,
        InProcessRuntimeClient,
        SessionId,
        leveler_storage::Database,
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let app = Arc::new(
            Application::assemble(leveler_project::Layout::from_parts(
                temporary.path().to_path_buf(),
                temporary.path().join("configs"),
                temporary.path().join("state"),
            ))
            .unwrap(),
        );
        let db = app.open_database().await.unwrap();
        let row = leveler_storage::SessionRecord::new(
            "/repo",
            "original objective",
            "mock/m",
            leveler_core::now(),
        );
        SessionRepository::new(&db).create(&row).await.unwrap();
        let session = SessionId::new(row.id);
        leveler_storage::TaskStore::ensure_for_session(&db, &session, leveler_core::now())
            .await
            .unwrap();
        let client = InProcessRuntimeClient::new(
            app,
            ModelRef::new("mock", "m"),
            PermissionProfile::Assisted,
            false,
        );
        (temporary, client, session, db)
    }

    #[tokio::test]
    async fn text_goal_cancel_holds_idle_admission_across_the_database_read() {
        let (_temporary, client, session, _db) = fixture().await;
        let guard = client.app.database.lock().await;
        let mut cancel = Box::pin(client.clear_goal_axis(session.clone()));
        assert!(futures::poll!(&mut cancel).is_pending());
        assert!(matches!(
            client.active.admit(&session),
            Err(crate::active_turns::TurnAdmissionError::Busy(_))
        ));
        drop(guard);
        cancel.await.unwrap();
        assert!(!client.has_live_turn(&session));
    }

    #[tokio::test]
    async fn text_goal_cancel_cannot_report_success_from_another_goals_terminal() {
        let (_temporary, client, session, db) = fixture().await;
        let engine = client.app.task_engine(&db).unwrap();
        let token = engine.acquire_ownership(&session).await.unwrap();
        let goal = engine
            .stores
            .goals
            .open(&token, "still owed", leveler_core::now())
            .await
            .unwrap();
        engine.release_ownership(&token).await.unwrap();
        let event = leveler_engine::EngineEvent::TaskFinished {
            outcome: TaskOutcome::Cancelled,
            reason: None,
            stop: None,
            failure: None,
            warnings: Vec::new(),
            verification: None,
        };
        let (kind, payload) = event.to_row().unwrap();
        leveler_storage::EventRepository::new(&db)
            .append(&session, None, &kind, &payload, leveler_core::now())
            .await
            .unwrap();
        let result = client.clear_goal_axis(session.clone()).await;
        let rows = engine.stores.goals.for_task(&token.task_id).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, goal);
        assert_eq!(rows[0].state, leveler_storage::GoalState::Running);
        assert!(
            result.is_err(),
            "an old Cancelled terminal cannot acknowledge this Goal"
        );
        assert!(!client.has_live_turn(&session));
    }

    #[tokio::test]
    async fn a_genuinely_later_interrupted_input_can_supersede_old_closed_terminal() {
        let (_temporary, client, session, db) = fixture().await;
        for outcome in [TaskOutcome::Cancelled, TaskOutcome::Completed] {
            let first = leveler_storage::TurnRepository::new(&db)
                .start(&session, "chat", None, leveler_core::now())
                .await
                .unwrap();
            let event = leveler_engine::EngineEvent::TaskFinished {
                outcome,
                reason: None,
                stop: None,
                failure: None,
                warnings: Vec::new(),
                verification: None,
            };
            let (kind, payload) = event.to_row().unwrap();
            leveler_storage::EventRepository::new(&db)
                .append(
                    &session,
                    Some(&leveler_core::TurnId::new(first.id)),
                    &kind,
                    &payload,
                    leveler_core::now(),
                )
                .await
                .unwrap();
            let message = Message::user_input("a distinct admitted objective");
            let payload = serde_json::json!({"version":1,"initiating_message":message}).to_string();
            let later = leveler_storage::TurnRepository::new(&db)
                .start(&session, "chat", Some(&payload), leveler_core::now())
                .await
                .unwrap();
            leveler_storage::TurnRepository::new(&db)
                .finish(
                    &leveler_core::TurnId::new(later.id),
                    "interrupted",
                    leveler_core::now(),
                )
                .await
                .unwrap();
            MessageRepository::new(&db)
                .append(
                    &session,
                    &[serde_json::to_string(&message).unwrap()],
                    leveler_core::now(),
                )
                .await
                .unwrap();
            assert_eq!(
                client.continuation_state(&session).await.unwrap(),
                ContinuationState::Resumable
            );
        }
    }

    #[tokio::test]
    async fn corrupt_latest_recovered_input_is_an_error_not_an_older_goal_fallback() {
        let (_temporary, client, session, db) = fixture().await;
        for payload in [
            None,
            Some(r#"{"version":1,"initiating_message":{"role":"assistant","content":[]}}"#),
            Some(r#"{"version":99}"#),
        ] {
            let turn = leveler_storage::TurnRepository::new(&db)
                .start(&session, "chat", payload, leveler_core::now())
                .await
                .unwrap();
            leveler_storage::TurnRepository::new(&db)
                .finish(
                    &leveler_core::TurnId::new(turn.id),
                    "interrupted",
                    leveler_core::now(),
                )
                .await
                .unwrap();
            assert!(
                client.continuation_state(&session).await.is_err(),
                "corrupt latest input must fail explicitly: {payload:?}"
            );
        }
    }

    #[tokio::test]
    async fn late_finish_of_closed_turn_cannot_supersede_cancelled_or_completed() {
        let (_temporary, client, session, db) = fixture().await;
        let turn = leveler_storage::TurnRepository::new(&db).start(&session, "chat", Some(r#"{"version":1,"initiating_message":{"role":"user","content":[{"type":"text","text":"original objective"}]}}"#), leveler_core::now()).await.unwrap();
        let turn_id = leveler_core::TurnId::new(turn.id);
        leveler_storage::TurnRepository::new(&db)
            .finish(&turn_id, "interrupted", leveler_core::now())
            .await
            .unwrap();
        for (outcome, expected) in [
            (TaskOutcome::Cancelled, ContinuationState::Cancelled),
            (TaskOutcome::Completed, ContinuationState::NotResumable),
        ] {
            let event = leveler_engine::EngineEvent::TaskFinished {
                outcome,
                reason: None,
                stop: None,
                failure: None,
                warnings: Vec::new(),
                verification: None,
            };
            let (kind, payload) = event.to_row().unwrap();
            leveler_storage::EventRepository::new(&db)
                .append(
                    &session,
                    Some(&turn_id),
                    &kind,
                    &payload,
                    leveler_core::now(),
                )
                .await
                .unwrap();
            let late = leveler_engine::EngineEvent::TurnFinished {
                stop: None,
                turn_id: turn_id.clone(),
                outcome: leveler_lifecycle::TurnOutcome::Interrupted,
                stop_reason: "unclean process exit".into(),
                model_steps: 0,
                modified_files: Vec::new(),
                usage: None,
            };
            let (kind, payload) = late.to_row().unwrap();
            leveler_storage::EventRepository::new(&db)
                .append(
                    &session,
                    Some(&turn_id),
                    &kind,
                    &payload,
                    leveler_core::now(),
                )
                .await
                .unwrap();
            assert_eq!(client.continuation_state(&session).await.unwrap(), expected);
        }
    }
}

#[cfg(test)]
mod session_stream_tests {
    use super::*;

    fn runtime(root: &Path) -> InProcessRuntimeClient {
        let app = Application::assemble(leveler_project::Layout::from_parts(
            root.to_path_buf(),
            root.join("configs"),
            root.join("state"),
        ))
        .unwrap();
        InProcessRuntimeClient::new(
            Arc::new(app),
            ModelRef::new("unused", "m"),
            PermissionProfile::Assisted,
            false,
        )
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn recording_cancel_command_is_session_and_generation_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let session = SessionId::new("owner");
        let other = SessionId::new("other");
        let token = CancellationToken::new();
        runtime.recordings.insert(
            session.clone(),
            "recording-1".into(),
            "window 1".into(),
            token.clone(),
        );
        let cancel = |session_id, id: &str| ClientCommand::CancelBackgroundTask {
            session_id,
            task_id: id.into(),
        };
        assert!(runtime.recordings.extend(&other, vec![]).is_empty());
        let rows = runtime.recordings.extend(&session, vec![]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, None);
        assert!(runtime.send(cancel(other, "recording-1")).await.is_err());
        assert!(
            runtime
                .send(cancel(session.clone(), "recording-2"))
                .await
                .is_err()
        );
        assert!(!token.is_cancelled());
        runtime
            .send(cancel(session.clone(), "recording-1"))
            .await
            .unwrap();
        assert!(token.is_cancelled());
        assert!(runtime.send(cancel(session, "recording-1")).await.is_err());
    }

    #[tokio::test]
    async fn live_clarification_waits_for_registration_before_showing_as_actionable() {
        use leveler_client_protocol::UiTaskStatus;
        use leveler_local_transport::LocalRuntimeService;

        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let db = runtime.app.open_database().await.unwrap();
        let row = leveler_storage::SessionRecord::new(
            tmp.path().display().to_string(),
            "clarify",
            "unused/m",
            leveler_core::now(),
        );
        SessionRepository::new(&db).create(&row).await.unwrap();
        let session = SessionId::new(row.id);
        let lease = runtime.active.admit(&session).unwrap();
        let turn = leveler_storage::TurnRepository::new(&db)
            .start(&session, "chat", None, leveler_core::now())
            .await
            .unwrap();
        let (kind, payload) = leveler_engine::EngineEvent::ClarificationRequested {
            id: leveler_core::ClarificationId::new("choice"),
            question: "Which ledger?".into(),
            options: vec!["A".into(), "B".into()],
            call_id: "call-1".into(),
            tool: "request_user_input".into(),
            questions: vec![],
        }
        .to_row()
        .unwrap();
        leveler_storage::EventRepository::new(&db)
            .append(
                &session,
                Some(&leveler_core::TurnId::new(turn.id)),
                &kind,
                &payload,
                leveler_core::now(),
            )
            .await
            .unwrap();

        // The request has committed, but the live waiter is not registered yet.
        let ids = std::slice::from_ref(&session);
        let active = runtime.snapshot(&session).await.unwrap();
        assert!(active.pending_interactions.is_empty());
        assert_eq!(active.task_status, Some(UiTaskStatus::Running));
        let active_rows = runtime.task_statuses(ids).await.unwrap();
        runtime.active.finish(&lease);

        // Without a live turn, the same durable request is recoverable.
        let restored = runtime.snapshot(&session).await.unwrap();
        assert_eq!(restored.pending_interactions.len(), 1);
        assert_eq!(restored.task_status, Some(UiTaskStatus::WaitingUser));
        assert_eq!(
            runtime.task_statuses(ids).await.unwrap(),
            vec![(session.clone(), restored.task_status.unwrap())]
        );
        assert_eq!(active_rows, vec![(session, active.task_status.unwrap())]);
    }

    #[tokio::test]
    async fn running_snapshot_carries_existing_bounded_execution_history() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let db = runtime.app.open_database().await.unwrap();
        let record = leveler_storage::SessionRecord::new(
            runtime
                .app
                .layout
                .primary_workspace()
                .unwrap()
                .to_string_lossy()
                .as_ref(),
            "resume",
            "unused/m",
            leveler_core::now(),
        );
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let payload =
            serde_json::json!({"version":1,"initiating_message":Message::user_input("resume")})
                .to_string();
        let turn = leveler_storage::TurnRepository::new(&db)
            .start(&session, "chat", Some(&payload), leveler_core::now())
            .await
            .unwrap();
        let turn_id = leveler_core::TurnId::new(turn.id);
        let mut bridge = EventBridge::new(runtime.events_for(&session));
        for event in [
            leveler_engine::EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: leveler_engine::TurnKind::Chat,
            },
            leveler_engine::EngineEvent::ToolCallStarted {
                call_id: "a".into(),
                name: "run_command".into(),
                arguments: "{}".into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: Some(1),
            },
            leveler_engine::EngineEvent::ToolExecutionTiming {
                clock_id: "turn".into(),
                call_id: "a".into(),
                agent_id: None,
                started_ms: 5000,
                elapsed_ms: 9000,
                finished: true,
            },
            leveler_engine::EngineEvent::ToolCallFinished {
                call_id: "a".into(),
                name: "run_command".into(),
                is_error: true,
                preview: "failed".into(),
                agent_id: None,
                applied_diff: None,
                exit_code: Some(1),
                stop: None,
            },
            leveler_engine::EngineEvent::ToolCallStarted {
                call_id: "b".into(),
                name: "run_command".into(),
                arguments: "{}".into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: Some(1),
            },
        ] {
            let (kind, payload) = event.to_row().unwrap();
            leveler_storage::EventRepository::new(&db)
                .append(
                    &session,
                    Some(&turn_id),
                    &kind,
                    &payload,
                    leveler_core::now(),
                )
                .await
                .unwrap();
            bridge.forward(event);
        }
        let lease = runtime.active.admit(&session).unwrap();
        let snapshot = runtime.snapshot(&session).await.unwrap();
        let history = snapshot.history.unwrap();
        assert!(history.entries.iter().any(|entry| matches!(&entry.event,
            RuntimeEvent::ToolCallCompleted {id,ok:false,..} if id.as_str()=="a")));
        assert!(history.entries.iter().any(|entry| matches!(&entry.event,
            RuntimeEvent::ToolTimingUpdated {timing,..} if timing.elapsed_ms==9000 && timing.finished)));
        assert_eq!(snapshot.active_tools.len(), 1);
        assert_eq!(snapshot.active_tools[0].id.as_str(), "b");
        runtime.active.finish(&lease);
        assert!(runtime.snapshot(&session).await.unwrap().history.is_none());
    }

    #[tokio::test]
    async fn live_view_is_current_before_broadcast_consumers_run() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let id = SessionId::new("stream");
        let sender = runtime.events_for(&id);
        let _receiver = sender.subscribe();
        sender
            .send(RuntimeEvent::ToolCallStarted {
                id: leveler_core::ToolCallId::new("tool"),
                name: "run_command".into(),
                arguments: "{}".into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            })
            .unwrap();
        assert_eq!(runtime.live_views.view(&id).active_tools.len(), 1);
        sender.send(RuntimeEvent::TurnCancelled).unwrap();
        for _ in 0..2048 {
            sender
                .send(RuntimeEvent::Notification {
                    level: NotificationLevel::Info,
                    message: "overflow".into(),
                })
                .unwrap();
        }
        assert!(runtime.live_views.view(&id).active_tools.is_empty());
    }

    #[tokio::test]
    async fn idle_unwatched_session_streams_stay_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let mut watched = None;
        for index in 0..(SESSION_STREAM_CACHE_CAPACITY + 10) {
            let id = SessionId::new(format!("bounded-{index}"));
            let sender = runtime.events_for(&id);
            if index == 0 {
                watched = Some((id.clone(), sender.subscribe()));
            }
        }
        assert_eq!(
            runtime.session_events.streams.lock().unwrap().len(),
            SESSION_STREAM_CACHE_CAPACITY + 10,
            "a fresh stream is never evicted inside the grace period"
        );
        let now = std::time::Instant::now()
            + SESSION_STREAM_IDLE_GRACE
            + std::time::Duration::from_secs(1);
        runtime.evict_idle_session_streams(now);
        let streams = runtime.session_events.streams.lock().unwrap();
        assert_eq!(streams.len(), SESSION_STREAM_CACHE_CAPACITY);
        let (watched_id, mut receiver) = watched.unwrap();
        assert!(
            streams.contains_key(&watched_id),
            "a subscribed stream is not evicted"
        );
        assert!(
            !streams.contains_key(&SessionId::new("bounded-1")),
            "the oldest unwatched stream is reclaimed first"
        );
        drop(streams);
        let sender = runtime.events_for(&watched_id);
        sender
            .send(RuntimeEvent::Notification {
                level: NotificationLevel::Info,
                message: "still live".into(),
            })
            .unwrap();
        assert!(receiver.try_recv().is_ok());
    }

    #[tokio::test]
    async fn an_active_turn_keeps_its_session_stream() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        for index in 0..(SESSION_STREAM_CACHE_CAPACITY + 4) {
            runtime.events_for(&SessionId::new(format!("busy-{index}")));
        }
        let busy = SessionId::new("busy-0");
        let lease = runtime.active.admit(&busy).unwrap();
        let now = std::time::Instant::now()
            + SESSION_STREAM_IDLE_GRACE
            + std::time::Duration::from_secs(1);
        runtime.evict_idle_session_streams(now);
        assert!(
            runtime
                .session_events
                .streams
                .lock()
                .unwrap()
                .contains_key(&busy),
            "a running turn keeps its events"
        );
        runtime.active.finish(&lease);
    }

    #[tokio::test]
    async fn an_evicted_session_stream_is_recreated_on_the_next_publish() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        for index in 0..(SESSION_STREAM_CACHE_CAPACITY + 2) {
            runtime.events_for(&SessionId::new(format!("recreate-{index}")));
        }
        let now = std::time::Instant::now()
            + SESSION_STREAM_IDLE_GRACE
            + std::time::Duration::from_secs(1);
        runtime.evict_idle_session_streams(now);
        let id = SessionId::new("recreate-0");
        assert!(
            !runtime
                .session_events
                .streams
                .lock()
                .unwrap()
                .contains_key(&id)
        );
        let sender = runtime.events_for(&id);
        assert!(
            runtime
                .session_events
                .streams
                .lock()
                .unwrap()
                .contains_key(&id)
        );
        assert!(sender.subscribe().try_recv().is_err());
    }

    #[tokio::test]
    async fn dropping_runtime_closes_session_streams() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let mut receiver = runtime.subscribe_session(&SessionId::new("stream"));
        drop(runtime);
        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_millis(100), receiver.recv()).await,
            Ok(Err(broadcast::error::RecvError::Closed))
        ));
    }

    #[tokio::test]
    async fn deleting_session_closes_stream_and_clears_projection() {
        delete_session(false).await;
        delete_session(true).await;
    }

    async fn delete_session(scoped: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = runtime(tmp.path());
        let db = runtime.app.open_database().await.unwrap();
        let record =
            leveler_storage::SessionRecord::new("/repo", "delete", "unused/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let id = SessionId::new(record.id);
        runtime.app.memory().record_activity(
            id.as_str(),
            crate::memory::MemoryActivity {
                kind: crate::memory::MemoryActivityKind::Capturing,
                active: true,
                last_captured_range: Some((1, 2)),
                ..Default::default()
            },
        );
        let cancel = CancellationToken::new();
        runtime.btw.lock().unwrap().insert(
            id.clone(),
            BtwSession {
                cancel: Some(cancel.clone()),
                ..Default::default()
            },
        );
        let shell_cancel = CancellationToken::new();
        runtime.user_shells.begin(
            &id,
            leveler_core::UserShellId::new("shell"),
            "echo test".into(),
            "/repo".into(),
            None,
            shell_cancel.clone(),
            CancellationToken::new(),
            false,
            None,
        );
        let sender = runtime.events_for(&id);
        let mut receiver = sender.subscribe();
        sender
            .send(RuntimeEvent::ToolCallStarted {
                id: leveler_core::ToolCallId::new("tool"),
                name: "run_command".into(),
                arguments: "{}".into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            })
            .unwrap();
        receiver.recv().await.unwrap();
        runtime
            .send(if scoped {
                ClientCommand::DeleteSessionFor {
                    requester_session_id: id.clone(),
                    session_id: id.clone(),
                }
            } else {
                ClientCommand::DeleteSession {
                    session_id: id.clone(),
                }
            })
            .await
            .unwrap();
        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_millis(100), receiver.recv()).await,
            Ok(Err(broadcast::error::RecvError::Closed))
        ));
        assert!(runtime.live_views.view(&id).active_tools.is_empty());
        assert!(
            !runtime
                .session_events
                .streams
                .lock()
                .unwrap()
                .contains_key(&id)
        );
        assert!(runtime.user_shells.snapshot(&id).is_empty());
        assert!(!runtime.btw.lock().unwrap().contains_key(&id));
        assert!(cancel.is_cancelled());
        assert!(shell_cancel.is_cancelled());
        assert_eq!(
            runtime.app.memory().activity(id.as_str()),
            crate::memory::MemoryActivity::default(),
            "a deleted session must not leave a cached memory index or activity"
        );
        assert!(
            sender.send(RuntimeEvent::TurnCancelled).is_err(),
            "stale producers must stay closed"
        );
    }
}

#[cfg(test)]
mod thinking_off_semantics_tests {
    use super::ui_thinking_state;
    use leveler_model::{ModelProfile, ThinkingLevel, ThinkingOffMode};

    fn profile(off_mode: &str, forced: bool) -> ModelProfile {
        serde_json::from_value(serde_json::json!({
            "id": "m",
            "provider": "anthropic",
            "model_id": "m",
            "protocol": "anthropic_messages",
            "capabilities": {
                "streaming": true, "tool_calling": true, "parallel_tool_calls": true,
                "structured_output": true, "reasoning": true, "vision": true
            },
            "limits": {
                "context_window": 1_000_000, "reliable_context": 750_000,
                "max_output_tokens": 128_000, "max_tool_schema_bytes": 32_768,
                "max_parallel_tool_calls": 0
            },
            "reasoning": {
                "style": "adaptive_thinking",
                "supported_efforts": ["low", "medium", "high", "xhigh", "max"],
                "default_effort": "high",
                "thinking_off": off_mode,
                "forced": forced
            }
        }))
        .expect("valid profile")
    }

    #[test]
    fn between_tools_is_projected_as_its_own_off_mode_not_as_true_disabled() {
        let sonnet = profile("between_tools", false);
        let state = ui_thinking_state(Some(&sonnet), Some(ThinkingLevel::Off)).unwrap();
        assert!(state.choices.contains(&ThinkingLevel::Off));
        assert_eq!(state.off_mode, Some(ThinkingOffMode::BetweenTools));

        let haiku = profile("disabled", false);
        let state = ui_thinking_state(Some(&haiku), Some(ThinkingLevel::Off)).unwrap();
        assert_eq!(state.off_mode, Some(ThinkingOffMode::Disabled));

        let always_on = profile("disabled", true);
        let state = ui_thinking_state(Some(&always_on), None).unwrap();
        assert!(
            state.off_mode.is_none(),
            "a forced-thinking route offers no off mode"
        );
        assert!(!state.choices.contains(&ThinkingLevel::Off));
    }
}

#[cfg(test)]
mod approval_source_tests {
    use super::*;

    /// A service/remote source cannot answer human-only consent, even with the
    /// exact request id and session; the waiter stays live for the local UI.
    #[tokio::test]
    async fn remote_delivery_cannot_resolve_human_only_consent() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = leveler_project::Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Arc::new(Application::assemble(layout).unwrap());
        let model = ModelRef::new("unused", "m");
        let session = app.create_session(&model, "approval source").await.unwrap();
        let runtime = InProcessRuntimeClient::new(app, model, PermissionProfile::Assisted, false);
        let (reply, mut answer) = oneshot::channel();
        let request = leveler_client_protocol::UiApprovalRequest {
            id: leveler_core::ApprovalId::new("human-approval"),
            tool: "save_skill".to_string(),
            summary: "consent".to_string(),
            command: None,
            risks: Vec::new(),
            reason_code: None,
            call_id: Some("call".to_string()),
            always_persists: false,
            grant: None,
            requires_human_consent: true,
        };
        runtime.pending.lock().unwrap().insert(
            request.id.clone(),
            crate::prompt_bridge::PendingApproval {
                binding: crate::prompt_bridge::PendingBinding {
                    session_id: session.clone(),
                    turn_id: None,
                    tool: "save_skill".to_string(),
                    tool_call_id: "call".to_string(),
                    action_fingerprint: "fp".to_string(),
                },
                request: request.clone(),
                reply,
            },
        );
        let envelope = CommandEnvelope {
            command_id: leveler_core::CommandId::generate(),
            session_id: session.clone(),
            expected_version: None,
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::ApprovalDecision {
                request_id: request.id.clone(),
                decision: leveler_client_protocol::ApprovalDecision::ApproveOnce,
                session_id: session.clone(),
            },
        };
        let refused = runtime
            .deliver_protocol_with_source(
                leveler_client_protocol::ProtocolEnvelope::wrap(envelope.clone()),
                leveler_client_protocol::CommandSource::RemoteService,
            )
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("trusted local interactive"),
            "{refused}"
        );
        assert!(
            runtime.pending.lock().unwrap().contains_key(&request.id),
            "a refused source must not consume the human waiter"
        );
        assert!(answer.try_recv().is_err());

        runtime
            .deliver_protocol_with_source(
                leveler_client_protocol::ProtocolEnvelope::wrap(envelope),
                leveler_client_protocol::CommandSource::TrustedLocalInteractive,
            )
            .await
            .unwrap();
        assert!(matches!(
            answer.try_recv().unwrap(),
            crate::prompt_bridge::PendingReply::Decided(
                leveler_execution::ApprovalDecision::ApproveOnce
            )
        ));
    }

    /// A clarification answer names a session that must own the live waiter.
    /// Raw send cannot bypass the binding check the delivery path performs.
    #[tokio::test]
    async fn clarification_answer_cannot_cross_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = leveler_project::Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Arc::new(Application::assemble(layout).unwrap());
        let model = ModelRef::new("unused", "m");
        let owner = app.create_session(&model, "clarify owner").await.unwrap();
        let other = app.create_session(&model, "clarify other").await.unwrap();
        let runtime = InProcessRuntimeClient::new(app, model, PermissionProfile::Assisted, false);
        let request_id = leveler_core::ClarificationId::new("clarify-cross-session");
        let (reply, mut answer) = oneshot::channel();
        runtime.pending_clarify.lock().unwrap().insert(
            request_id.clone(),
            crate::prompt_bridge::PendingClarification {
                binding: crate::prompt_bridge::PendingBinding {
                    session_id: owner.clone(),
                    turn_id: None,
                    tool: "request_user_input".to_string(),
                    tool_call_id: "call".to_string(),
                    action_fingerprint: "fp".to_string(),
                },
                request: leveler_client_protocol::UiClarificationRequest {
                    id: request_id.clone(),
                    question: "which?".to_string(),
                    options: Vec::new(),
                    questions: Vec::new(),
                },
                reply,
            },
        );
        let command = |session: SessionId| ClientCommand::AnswerClarification {
            request_id: request_id.clone(),
            answer: "yes".to_string(),
            attachments: Vec::new(),
            session_id: Some(session),
        };
        let delivery = runtime
            .deliver_protocol_with_source(
                leveler_client_protocol::ProtocolEnvelope::wrap(CommandEnvelope {
                    command_id: leveler_core::CommandId::generate(),
                    session_id: other.clone(),
                    expected_version: None,
                    issued_at: leveler_core::now().to_rfc3339(),
                    command: command(other.clone()),
                }),
                leveler_client_protocol::CommandSource::TrustedLocalInteractive,
            )
            .await
            .unwrap_err();
        assert!(
            delivery.to_string().contains("mismatch")
                || delivery.to_string().contains("does not belong"),
            "{delivery}"
        );
        let raw = runtime.send(command(other)).await.unwrap_err();
        assert!(raw.to_string().contains("does not belong"), "{raw}");
        assert!(
            runtime
                .pending_clarify
                .lock()
                .unwrap()
                .contains_key(&request_id),
            "a cross-session answer must leave the question live"
        );
        assert!(answer.try_recv().is_err());
    }
}

#[cfg(test)]
mod child_followup_command_tests {
    use super::*;
    use leveler_engine::EngineEvent;
    use leveler_storage::EventStore;

    async fn fixture() -> (
        tempfile::TempDir,
        InProcessRuntimeClient,
        SessionId,
        SessionId,
        leveler_storage::Database,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let app = Arc::new(
            Application::assemble(leveler_project::Layout::from_parts(
                tmp.path().to_path_buf(),
                tmp.path().join("configs"),
                tmp.path().join("state"),
            ))
            .unwrap(),
        );
        let db = app.open_database().await.unwrap();
        let owner_row =
            leveler_storage::SessionRecord::new("/repo", "owner", "unused/m", leveler_core::now());
        let other_row =
            leveler_storage::SessionRecord::new("/repo", "other", "unused/m", leveler_core::now());
        SessionRepository::new(&db)
            .create(&owner_row)
            .await
            .unwrap();
        SessionRepository::new(&db)
            .create(&other_row)
            .await
            .unwrap();
        let owner = SessionId::new(owner_row.id);
        let other = SessionId::new(other_row.id);
        let runtime = InProcessRuntimeClient::new(
            app,
            ModelRef::new("unused", "m"),
            PermissionProfile::Assisted,
            false,
        );
        (tmp, runtime, owner, other, db)
    }

    async fn append(db: &leveler_storage::Database, sid: &SessionId, event: EngineEvent) {
        let (ty, payload) = event.to_row().unwrap();
        db.append(sid, None, &ty, &payload, leveler_core::now())
            .await
            .unwrap();
    }

    fn started(id: &str, spec: bool) -> EngineEvent {
        EngineEvent::SubAgentStarted {
            id: id.into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            task: "inspect".into(),
            profile_id: Some("explorer".into()),
            profile_role: None,
            read_only: true,
            spec: spec.then(leveler_coding_workflow::ChildSpawnSpec::default),
        }
    }

    #[tokio::test]
    async fn child_history_query_is_owner_scoped_and_reports_legacy_read_only() {
        let (_tmp, runtime, owner, other, db) = fixture().await;
        append(&db, &owner, started("legacy", false)).await;
        let err = runtime
            .send(ClientCommand::QueryChildHistory {
                session_id: other.clone(),
                child_id: "legacy".into(),
                query_id: None,
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("不属于当前会话") || err.to_string().contains("不存在"));

        let mut rx = runtime.events.subscribe();
        runtime
            .send(ClientCommand::QueryChildHistory {
                session_id: owner.clone(),
                child_id: "legacy".into(),
                query_id: None,
            })
            .await
            .unwrap();
        let mut loaded = None;
        while let Ok(event) = rx.try_recv() {
            if let RuntimeEvent::ChildHistoryLoaded { read_only, .. } = event {
                loaded = Some(read_only);
            }
        }
        assert_eq!(loaded, Some(true));
    }

    async fn settled_modern(
        runtime: &InProcessRuntimeClient,
        db: &leveler_storage::Database,
        owner: &SessionId,
    ) {
        let _ = runtime;
        append(db, owner, started("modern", true)).await;
        append(
            db,
            owner,
            EngineEvent::SubAgentFinished {
                id: "modern".into(),
                nickname: "Euclid".into(),
                ok: true,
                summary: "done".into(),
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
            },
        )
        .await;
        append(
            db,
            owner,
            EngineEvent::SubAgentTranscriptAppended {
                id: "modern".into(),
                messages: vec![Message::text(Role::Assistant, "answer")],
            },
        )
        .await;
    }

    #[tokio::test]
    async fn cancel_child_only_requests_the_followup_token_until_it_exits() {
        let (_tmp, runtime, owner, _other, db) = fixture().await;
        settled_modern(&runtime, &db, &owner).await;
        let token = CancellationToken::new();
        runtime
            .followup_cancels
            .lock()
            .unwrap()
            .entry(owner.clone())
            .or_default()
            .insert("modern".into(), token.clone());
        runtime
            .send(ClientCommand::CancelChild {
                session_id: owner.clone(),
                child_id: "modern".into(),
            })
            .await
            .unwrap();
        assert!(
            token.is_cancelled(),
            "the live activation observes cancellation"
        );
        assert!(
            runtime
                .followup_cancels
                .lock()
                .unwrap()
                .get(&owner)
                .is_some_and(|children| children.contains_key("modern")),
            "occupancy stays until the activation actually exits"
        );
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "modern".into(),
                content: "继续".into(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("正在进行中"), "{err}");
        assert!(
            runtime
                .followup_cancels
                .lock()
                .unwrap()
                .get(&owner)
                .is_some_and(|children| children.contains_key("modern")),
            "refusal must not release the still-running activation"
        );
    }

    #[tokio::test]
    async fn orphaned_followup_open_is_unknown_not_a_fabricated_cancel() {
        let (_tmp, runtime, owner, _other, db) = fixture().await;
        settled_modern(&runtime, &db, &owner).await;
        append(
            &db,
            &owner,
            EngineEvent::SubAgentFollowupStarted {
                id: "modern".into(),
            },
        )
        .await;
        // A follow-up activation left open without a live owner is interrupted.
        let projected = crate::children::project_children(&db, &owner, false)
            .await
            .unwrap();
        assert_eq!(
            projected[0].state,
            leveler_client_protocol::UiChildState::Interrupted
        );
        let _ = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "modern".into(),
                content: "继续".into(),
            })
            .await;
        let finished = db
            .load_by_types(&owner, &["sub_agent_followup_finished"])
            .await
            .unwrap();
        assert_eq!(finished.len(), 1, "the orphaned open is closed once");
        let event = EngineEvent::from_payload(&finished[0].payload).unwrap();
        match event {
            EngineEvent::SubAgentFollowupFinished { stop, .. } => assert_eq!(
                stop,
                Some(leveler_lifecycle::ChildStop::Lost),
                "an orphaned activation has an unknown outcome, never a fabricated cancel"
            ),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn submit_child_message_applies_public_secret_length_and_shell_gates() {
        let (_tmp, runtime, owner, _other, db) = fixture().await;
        settled_modern(&runtime, &db, &owner).await;
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "modern".into(),
                content: "use sk-abcdefghijklmnop1234".into(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("凭据"), "{err}");
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "modern".into(),
                content: "x".repeat(256 * 1024 + 1),
            })
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("256") || err.to_string().contains("过长"),
            "{err}"
        );
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "modern".into(),
                content: "!echo hi".into(),
            })
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("!") || err.to_string().contains("命令"),
            "{err}"
        );
        assert!(
            runtime
                .followup_cancels
                .lock()
                .unwrap()
                .get(&owner)
                .is_none_or(|children| children.is_empty()),
            "refused submissions leave no occupancy"
        );
    }

    #[tokio::test]
    async fn submit_child_message_refuses_role_spec_mismatch() {
        let (_tmp, runtime, owner, _other, db) = fixture().await;
        // Explorer is read-only and cannot carry a write scope.
        append(
            &db,
            &owner,
            EngineEvent::SubAgentStarted {
                id: "bad".into(),
                nickname: "Bad".into(),
                role: "explorer".into(),
                task: "inspect".into(),
                profile_id: Some("explorer".into()),
                profile_role: None,
                read_only: true,
                spec: Some(leveler_coding_workflow::ChildSpawnSpec {
                    files: vec!["src/a.rs".into()],
                    ..Default::default()
                }),
            },
        )
        .await;
        append(
            &db,
            &owner,
            EngineEvent::SubAgentFinished {
                id: "bad".into(),
                nickname: "Bad".into(),
                ok: true,
                summary: "done".into(),
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
            },
        )
        .await;
        append(
            &db,
            &owner,
            EngineEvent::SubAgentTranscriptAppended {
                id: "bad".into(),
                messages: vec![Message::text(Role::Assistant, "answer")],
            },
        )
        .await;
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "bad".into(),
                content: "继续".into(),
            })
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("角色") || err.to_string().contains("规格"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn child_followup_rejects_cross_session_legacy_open_and_concurrent_turns() {
        let (_tmp, runtime, owner, other, db) = fixture().await;
        append(&db, &owner, started("legacy", false)).await;
        append(&db, &owner, started("modern", true)).await;
        append(
            &db,
            &owner,
            EngineEvent::SubAgentFinished {
                id: "modern".into(),
                nickname: "Euclid".into(),
                ok: true,
                summary: "done".into(),
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
            },
        )
        .await;
        append(
            &db,
            &owner,
            EngineEvent::SubAgentTranscriptAppended {
                id: "modern".into(),
                messages: vec![Message::text(Role::Assistant, "answer")],
            },
        )
        .await;

        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: other.clone(),
                child_id: "modern".into(),
                content: "继续".into(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("不属于当前会话") || err.to_string().contains("不存在"));

        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "legacy".into(),
                content: "继续".into(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("只读"));

        // An unfinished original delegation cannot be followed up.
        append(&db, &owner, started("open", true)).await;
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "open".into(),
                content: "继续".into(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("尚未结算"));

        // One live follow-up per child: a second submission is refused before
        // any model work starts.
        runtime
            .followup_cancels
            .lock()
            .unwrap()
            .entry(owner.clone())
            .or_default()
            .insert("modern".into(), CancellationToken::new());
        let err = runtime
            .send(ClientCommand::SubmitChildMessage {
                session_id: owner.clone(),
                child_id: "modern".into(),
                content: "继续".into(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("正在进行中"));
        assert!(
            runtime
                .followup_cancels
                .lock()
                .unwrap()
                .contains_key(&owner),
            "a refused submit must not clear the live owner's token"
        );
    }
}
