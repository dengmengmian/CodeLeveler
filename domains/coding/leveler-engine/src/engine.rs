//! The task engine: session and task lifecycle.
//!
//! `create_task` persists WHAT will run (goal/mode/sandbox/kind) so resume
//! never guesses; ownership, the running transition and the terminal columns
//! are all written here, and nowhere else.
//!
//! Authority boundary: the engine records how a run ended and stamps what it
//! was told about the final tree. It does not decide when a task is done, does
//! not judge whether the work satisfies the user, and does not know what kind
//! of agent produced it.

use leveler_coding_workflow::{AgentState, VerificationReport};
use leveler_core::{GoalId, SessionId, TaskId, TurnId};
use leveler_lifecycle::{SessionStatus, StopReason};
use leveler_storage::{EngineStores, EventStore, SessionRecord};

use crate::log::{DanglingCall, EventLog, SnapshotView};
use crate::{EngineBoot, EngineError, EngineEvent, ExecutionKind, TaskOutcome};

/// What the merge found: the merged base fits (and whether a
/// snapshot was merged into it, i.e. a shorter snapshot is worth persisting),
/// or it is still over threshold and must be folded. `merged` says whether the
/// base came from a persisted snapshot (with the post-snapshot tail) rather
/// than from the raw transcript, so a caller can tell a first fold from
/// re-briefing a context that was already compacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PriorMerge {
    Fits { merged: bool },
    Over { base_tokens: u64, merged: bool },
}

/// The merge step of the ONE context-loading entry
/// ([`crate::RawTranscript::assemble_measured`]): the raw transcript under
/// threshold, or the latest snapshot merged with its post-snapshot tail. No
/// model call is needed to get here, so a caller decides whether a summary is
/// worth producing only after seeing `PriorMerge::Over`.
pub(crate) fn merge_prior_messages_measured(
    raw: Vec<leveler_model::Message>,
    raw_offset: u64,
    snapshot: Option<SnapshotView>,
    threshold: u64,
    measure: &dyn Fn(&[leveler_model::Message]) -> u64,
) -> (Vec<leveler_model::Message>, PriorMerge) {
    // A usable snapshot is the durable compacted view of the history it was
    // cut from; raw reconstruction is only the fallback when no snapshot can
    // stand in for it. Resolve the snapshot boundary BEFORE measuring raw:
    // otherwise a raw fallback estimate that happens to sit under the
    // threshold resurrects the full history the snapshot already replaced,
    // and the next request alternates back to the folded view.
    if let Some(view) = snapshot
        && !view.messages.is_empty()
        && snapshot_is_usable(&view)
        && let Some(base) = merge_snapshot_tail(&view, &raw, raw_offset)
    {
        let tokens = measure(&base);
        if tokens <= threshold {
            // Snapshot+tail already fits: persist so next request starts shorter.
            return (base, PriorMerge::Fits { merged: true });
        }
        return (
            base,
            PriorMerge::Over {
                base_tokens: tokens,
                merged: true,
            },
        );
    }

    let raw_tokens = measure(&raw);
    if raw_tokens <= threshold {
        return (raw, PriorMerge::Fits { merged: false });
    }
    (
        raw,
        PriorMerge::Over {
            base_tokens: raw_tokens,
            merged: false,
        },
    )
}

/// Append the post-snapshot tail at the snapshot's durable watermark.
///
/// Returns `None` when the watermark cannot name a slice of this load, so the
/// caller falls back to the raw transcript rather than guessing. A load may
/// start at a non-zero transcript ordinal; the watermark is absolute.
fn merge_snapshot_tail(
    view: &SnapshotView,
    raw: &[leveler_model::Message],
    raw_offset: u64,
) -> Option<Vec<leveler_model::Message>> {
    let n = view.through_ordinal?;
    match n.checked_sub(raw_offset) {
        // Exact watermark: everything after transcript ordinal `n` post-dates
        // the snapshot. The tail is appended as-is: a join that opens on a
        // result the snapshot does not own is refused at the provider
        // boundary, never repaired here.
        Some(local) if local as usize <= raw.len() => {
            let mut out = view.messages.clone();
            out.extend_from_slice(&raw[local as usize..]);
            Some(out)
        }
        // A watermark beyond the live transcript means the transcript was
        // truncated after the snapshot (context ops normally rewrite the
        // snapshot too). Never guess a slice: fall back to the transcript and
        // say so.
        Some(_) => {
            tracing::warn!(
                through_ordinal = n,
                raw_offset,
                raw_len = raw.len(),
                "context snapshot watermark exceeds transcript; rebuilding from transcript"
            );
            None
        }
        // The snapshot predates this load: the rows between its watermark and
        // the load's start were never read. Never guess a slice here either.
        None => {
            tracing::warn!(
                through_ordinal = n,
                raw_offset,
                "context snapshot watermark precedes the loaded transcript; rebuilding from transcript"
            );
            None
        }
    }
}

/// Whether a persisted snapshot may stand in for the transcript it was cut
/// from. A snapshot is a derived view; one that breaks the tool-exchange
/// invariant (a pre-fix merge wrote such views) would make every later request
/// fail, while the transcript it came from is intact. Such a snapshot is
/// ignored — the same path as having no snapshot — and says so.
///
/// The snapshot is a prefix: an exchange still open at its end is answered by
/// the tail it is joined to, and the joined request is validated as a whole at
/// the provider boundary.
pub(crate) fn snapshot_is_usable(view: &SnapshotView) -> bool {
    use leveler_model::ToolExchangeViolation::UnansweredCall;
    if view.through_ordinal.is_none() {
        tracing::warn!("ignoring context snapshot without a durable transcript boundary");
        return false;
    }
    let messages = &view.messages;
    match leveler_model::validate_tool_exchange(messages) {
        Ok(()) => true,
        Err(UnansweredCall { index, .. })
            if messages[index + 1..]
                .iter()
                .all(|m| m.role == leveler_model::Role::Tool) =>
        {
            true
        }
        Err(violation) => {
            tracing::warn!(
                %violation,
                through_ordinal = view.through_ordinal,
                "ignoring a context snapshot that breaks the tool-exchange invariant"
            );
            false
        }
    }
}

/// The persistent task engine.
///
/// Persistence enters exclusively through [`EngineStores`] — narrow
/// capability ports the composition root wires to its adapter (SQLite
/// locally). The engine never names a concrete database.
#[derive(Clone)]
pub struct TaskEngine {
    pub stores: EngineStores,
    /// This runtime's durable identity (from the composition root). Task
    /// ownership is acquired for it at every execution entry.
    pub runtime_id: leveler_core::RuntimeId,
    /// The live boot this engine executes as. Several boots can share one
    /// runtime identity; ownership and recovery decide by boot, never by
    /// runtime identity alone.
    pub boot: EngineBoot,
}

/// The persisted description of a session to create.
///
/// Every field is a durable value the engine writes and never reads back for
/// a decision: which workspace, which model, which permission mode. What they
/// MEAN belongs to the harness that chose them.
pub struct NewSession {
    /// The workspace the session is about, as it should be persisted.
    pub workspace: Option<String>,
    pub goal: String,
    /// The model the session starts with. `None` is a deterministic-only
    /// session: the runtime can execute host commands for it, and every agent
    /// turn fails with a configuration error instead of inventing a model.
    pub model: Option<String>,
    /// The permission mode's wire string.
    pub mode: String,
    /// The permission contract version (`1` = legacy, `2` = V2). Persisted
    /// beside `mode` so a resume never interprets a tier under the wrong
    /// contract.
    pub permission_contract: i64,
    pub sandbox: bool,
    pub kind: ExecutionKind,
    /// Product-defined axes persisted opaquely with the session. The engine
    /// does not interpret either value.
    pub axes: Option<NewSessionAxes>,
    /// Whether `model` is the user's explicit choice (`true`) or an inherited
    /// default (`false`). The engine persists the fact; the product decides
    /// what a later default change may do to each kind of session.
    #[allow(clippy::struct_field_names)]
    pub model_pinned: bool,
}

pub struct NewSessionAxes {
    pub collaboration: String,
}

/// Harness-supplied execution configuration written at a fenced start.
pub struct TaskExecution {
    pub mode: String,
    pub sandbox: bool,
    pub kind: ExecutionKind,
}

/// Harness-supplied terminal facts for one task.
///
/// The engine persists these values atomically. It does not derive the
/// outcome, workflow state, or goal disposition.
#[derive(Clone)]
pub struct TaskTerminal {
    /// How the harness says the task ended.
    pub outcome: TaskOutcome,
    /// Optional terminal detail for a non-success outcome.
    pub reason: Option<String>,
    /// The structured provider failure behind a failed outcome, when there was
    /// one. Persisted with the terminal fact so live and replay reach the same
    /// structured presentation.
    pub failure: Option<leveler_model::ModelError>,
    /// Optional executor stop reason.
    pub stop: Option<StopReason>,
    /// Durable session status selected by the harness.
    pub status: SessionStatus,
    /// Durable domain workflow state selected by the harness.
    pub state: AgentState,
    /// Optional long-goal projection committed with the terminal fact.
    pub goal: Option<leveler_storage::GoalTerminalUpdate>,
    /// Completion-contract warnings.
    pub warnings: Vec<String>,
    /// How far the runtime could verify an accepted completion. The engine
    /// persists it verbatim on `TaskFinished`; it never derives a verdict.
    pub verification: Option<VerificationReport>,
}

impl From<leveler_engine_core::EngineBinding<'_, leveler_storage::Database>> for TaskEngine {
    fn from(engine: leveler_engine_core::EngineBinding<'_, leveler_storage::Database>) -> Self {
        Self {
            stores: EngineStores::from_database(engine.database),
            runtime_id: engine.runtime_id,
            boot: engine.boot,
        }
    }
}

impl TaskEngine {
    /// Commit the canonical terminal event and every session lifecycle column
    /// (outcome + status + state) atomically, then forward the event. The same
    /// commit ends the execution's ownership of the task: the boot that ran it
    /// may stay open, and the next execution — from any boot — acquires anew.
    /// The engine is the one writer of the lifecycle for every session it runs —
    /// no app layer stamps a second copy there — and an observer can never see
    /// an uncommitted fact. Normal, daemon, and parallel-parent lifecycles all
    /// pass through this same authority boundary.
    pub async fn finish_task(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        terminal: TaskTerminal,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        // A cancelled task can never consume an answer. A question still
        // pending here was asked by the turn the user just ended — its waiter
        // is gone, so nothing in this process will ever read a reply. Settle
        // it before the terminal becomes observable, or a client could answer
        // a question into a task that no longer exists and start work the
        // user cancelled. The write is idempotent, so a caller that already
        // settled the session's questions writes nothing. A turn stopped with
        // the Cancelled stop reason is a graceful stop too: its clarifier was
        // dropped, so a question left open would resurface with no waiter.
        if terminal.outcome == TaskOutcome::Cancelled
            || terminal.stop == Some(StopReason::Cancelled)
        {
            self.close_pending_questions(session_id, token).await?;
        }
        let event = EngineEvent::TaskFinished {
            outcome: terminal.outcome,
            reason: terminal.reason,
            failure: terminal.failure,
            stop: terminal.stop,
            warnings: terminal.warnings,
            verification: terminal.verification,
        };
        let (event_type, payload) = event.to_row()?;
        let commit = self
            .stores
            .terminal
            .finish_task_owned(
                token,
                session_id,
                &event_type,
                &payload,
                terminal.outcome,
                terminal.status,
                terminal.state,
                terminal.goal.as_ref(),
                leveler_core::now(),
            )
            .await
            .map_err(|error| match error {
                leveler_storage::OwnershipError::CancelRequested => {
                    EngineError::TaskCancellationRequested
                }
                error => EngineError::TerminalCommitFailed(error.to_string()),
            })?;
        if commit.inserted {
            observer(event);
        }
        Ok(())
    }

    /// Close every answerable question of a task that is being cancelled.
    ///
    /// Cancellation is a decision on the whole task, so an open request can
    /// never receive the reply its turn was waiting for. The durable terminal
    /// is what makes a late answer a refusal instead of a second start.
    async fn close_pending_questions(
        &self,
        session_id: &SessionId,
        token: &leveler_core::OwnershipToken,
    ) -> Result<(), EngineError> {
        let log = EventLog::new_owned(
            self.stores.events.as_ref(),
            session_id.clone(),
            token.clone(),
        );
        for request in log
            .pending_clarifications()
            .await?
            .into_iter()
            .filter(|request| request.is_actionable())
        {
            log.cancel_clarification(&request.id).await?;
        }
        Ok(())
    }

    /// Open a durable goal under the caller's current task ownership.
    /// Objective matching is harness semantics; the engine only authorizes
    /// and forwards the write.
    pub async fn open_goal(
        &self,
        token: &leveler_core::OwnershipToken,
        objective: &str,
    ) -> Result<GoalId, EngineError> {
        Ok(self
            .stores
            .goals
            .open(token, objective, leveler_core::now())
            .await?)
    }

    /// Persist a caller-projected checkpoint. The engine owns the mechanical
    /// write and does not inspect the domain payload.
    pub async fn commit_goal_checkpoint(
        &self,
        checkpoint: leveler_storage::NewGoalCheckpoint,
    ) -> Result<leveler_storage::GoalCheckpointRecord, EngineError> {
        Ok(self
            .stores
            .goal_checkpoints
            .create(checkpoint, leveler_core::now())
            .await?)
    }

    /// Acquire (or same-boot reacquire) ownership of the session's task.
    /// A task owned by a DIFFERENT runtime is a hard conflict - never
    /// auto-stolen. Within this runtime, a task another boot owns passes only
    /// once that boot is proven dead: a live one keeps it, and one whose
    /// liveness cannot be established keeps it too. A task whose last
    /// execution committed its terminal is unowned and passes to any boot.
    /// The epoch always advances, fencing prior incarnations.
    pub async fn acquire_ownership(
        &self,
        session_id: &SessionId,
    ) -> Result<leveler_core::OwnershipToken, EngineError> {
        self.boot
            .acquire(
                &self.runtime_id,
                self.stores.tasks.as_ref(),
                self.stores.turns.as_ref(),
                self.stores.ownership.as_ref(),
                session_id,
            )
            .await
    }

    /// The current ownership token, but only when it belongs to THIS runtime.
    ///
    /// Long-lived work (an adopted background task) can outlive the turn that
    /// started it. Once another turn acquires ownership the old token is
    /// stale, yet the runtime is still the legitimate writer. This returns the
    /// current epoch for that same runtime without advancing it, so a
    /// background terminal fact can be persisted without stealing ownership
    /// from the live turn. `None` means another runtime owns the session.
    pub async fn current_ownership(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<leveler_core::OwnershipToken>, EngineError> {
        let task_id = self
            .stores
            .tasks
            .ensure_for_session(session_id, leveler_core::now())
            .await?;
        let Some(current) = self.stores.ownership.current(&task_id).await? else {
            return Ok(None);
        };
        let Some(runtime_id) = current.runtime.clone() else {
            return Ok(None);
        };
        if runtime_id != self.runtime_id {
            return Ok(None);
        }
        Ok(Some(leveler_core::OwnershipToken {
            task_id,
            runtime_id,
            boot_id: current.boot.unwrap_or_else(|| self.boot.id.clone()),
            owner_epoch: current.epoch,
        }))
    }

    /// Acquire ownership only when the session is currently UNOWNED.
    ///
    /// A background fact can outlive the foreground turn that released the
    /// session. It still has to be persisted, but it must never extend or
    /// invalidate a live turn's token. This is a compare-and-acquire at the
    /// unowned epoch: a concurrent turn that wins the CAS makes this return
    /// `None`; a live turn's ownership is never reacquired or advanced.
    pub async fn acquire_if_unowned(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<leveler_core::OwnershipToken>, EngineError> {
        let task_id = self
            .stores
            .tasks
            .ensure_for_session(session_id, leveler_core::now())
            .await?;
        // Same fail-closed rule as a normal acquire: a running turn with no
        // boot cannot be proven dead, so it may still be writing.
        if self
            .stores
            .turns
            .list_running(Some(session_id))
            .await?
            .iter()
            .any(|turn| turn.owner_boot_id.is_none())
        {
            return Ok(None);
        }
        let Some(current) = self.stores.ownership.current(&task_id).await? else {
            return Ok(None);
        };
        if current.runtime.is_some() || current.boot.is_some() {
            return Ok(None);
        }
        match self
            .stores
            .ownership
            .acquire(&task_id, &self.runtime_id, &self.boot.id, current.epoch)
            .await
        {
            Ok(token) => Ok(Some(token)),
            // A turn or another runtime won the unowned epoch first.
            Err(leveler_storage::OwnershipError::Stale { .. }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// End an ownership generation whose work is over, when no task terminal
    /// commit carries the release. Fenced and idempotent: a generation that is
    /// no longer current — released already, or followed by a later one — has
    /// nothing left to release, and a later generation is never touched. Only
    /// a storage failure is an error.
    pub async fn release_ownership(
        &self,
        token: &leveler_core::OwnershipToken,
    ) -> Result<(), EngineError> {
        match self.stores.ownership.release(token).await {
            Ok(()) => Ok(()),
            Err(leveler_storage::OwnershipError::Stale { actual_epoch, .. }) => {
                tracing::debug!(
                    task = %token.task_id,
                    released = %token.owner_epoch,
                    current = %actual_epoch,
                    "ownership generation already ended"
                );
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Mark the session running before the first turn (fenced), acquiring
    /// ownership first — the ONE seam every execution entry passes through.
    pub async fn mark_running(
        &self,
        session_id: &SessionId,
        state: AgentState,
    ) -> Result<leveler_core::OwnershipToken, EngineError> {
        let token = self.acquire_ownership(session_id).await?;
        self.stores
            .sessions
            .update_status_owned(
                &token,
                session_id,
                SessionStatus::Running,
                state,
                leveler_core::now(),
            )
            .await?;
        Ok(token)
    }

    /// Acquire ownership, then atomically persist the execution configuration
    /// and Running projection. A foreign owner rejects the operation before
    /// any session field changes.
    pub async fn start_task(
        &self,
        session_id: &SessionId,
        state: AgentState,
        execution: &TaskExecution,
    ) -> Result<leveler_core::OwnershipToken, EngineError> {
        let token = self.acquire_ownership(session_id).await?;
        self.stores
            .sessions
            .start_execution_owned(
                &token,
                session_id,
                &execution.mode,
                execution.sandbox,
                execution.kind.as_str(),
                state,
                leveler_core::now(),
            )
            .await?;
        Ok(token)
    }

    /// The durable task owning `session_id`, if the association exists yet.
    /// (It is created at latest when the session first runs.)
    pub async fn task_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<TaskId>, EngineError> {
        Ok(self.stores.tasks.task_for_session(session_id).await?)
    }

    /// Create and persist the session row, including its execution config,
    /// and the durable task row associated with it.
    pub async fn create_task(&self, session: &NewSession) -> Result<SessionId, EngineError> {
        Ok(self
            .create_task_with_identity(session, None, None, None)
            .await?
            .0)
    }

    /// Create using an issuer identity bound to the caller's original intent.
    pub async fn create_task_identified(
        &self,
        session: &NewSession,
        request_id: &leveler_core::CommandId,
        fingerprint: &str,
        execution_workspace: Option<(&SessionId, &str)>,
    ) -> Result<(SessionId, bool), EngineError> {
        self.create_task_with_identity(
            session,
            Some((request_id, fingerprint)),
            execution_workspace,
            None,
        )
        .await
    }

    /// Create using an issuer identity bound to the caller's original intent,
    /// persisting the initial Thinking Level override in the same creation
    /// transaction. `initial_thinking = None` keeps configuration inheritance.
    /// A replayed creation identity never rewrites the stored value.
    pub async fn create_task_identified_with_thinking(
        &self,
        session: &NewSession,
        request_id: &leveler_core::CommandId,
        fingerprint: &str,
        execution_workspace: Option<(&SessionId, &str)>,
        initial_thinking: Option<&str>,
    ) -> Result<(SessionId, bool), EngineError> {
        self.create_task_with_identity(
            session,
            Some((request_id, fingerprint)),
            execution_workspace,
            initial_thinking,
        )
        .await
    }

    async fn create_task_with_identity(
        &self,
        session: &NewSession,
        identity: Option<(&leveler_core::CommandId, &str)>,
        execution_workspace: Option<(&SessionId, &str)>,
        initial_thinking: Option<&str>,
    ) -> Result<(SessionId, bool), EngineError> {
        let now = leveler_core::now();
        let mut record = SessionRecord::new_with_optional_model(
            session.workspace.clone(),
            session.goal.clone(),
            session.model.clone(),
            now,
        );
        record.model_pinned = session.model_pinned;
        if let Some((id, _)) = execution_workspace {
            record.id = id.as_str().into();
        }
        if let Some(axes) = &session.axes {
            record = record.with_axes(&axes.collaboration, "single");
        }
        if let Some((request_id, fingerprint)) = identity {
            let (task, inserted) = self
                .stores
                .task_creation
                .create_task_identified_with_thinking(
                    &record,
                    &session.mode,
                    session.permission_contract,
                    session.sandbox,
                    session.kind.as_str(),
                    request_id,
                    fingerprint,
                    execution_workspace.map(|(_, path)| path),
                    initial_thinking,
                )
                .await?;
            return Ok((SessionId::new(task.as_str()), inserted));
        }
        debug_assert!(
            initial_thinking.is_none(),
            "only identified creation persists an initial Thinking Level"
        );
        let id = SessionId::new(record.id.clone());
        self.stores
            .task_creation
            .create_task(
                &record,
                &session.mode,
                session.permission_contract,
                session.sandbox,
                session.kind.as_str(),
            )
            .await?;
        Ok((id, true))
    }

    /// Load the transcript a request needs, reading only the tail when both
    /// watermarks prove the earlier rows unreachable. Falls back to the full
    /// load whenever either is unknown; see
    /// [`crate::session_context::RawTranscript::load_bounded`].
    pub async fn load_request_transcript(
        &self,
        session_id: &SessionId,
        checkpoint_ordinal: Option<u64>,
        strict: Option<&str>,
        threshold: u64,
    ) -> Result<crate::RawTranscript, EngineError> {
        // An unusable snapshot bounds nothing: the merge will not use it, so
        // the rows before its watermark are still reachable.
        let snapshot_ordinal = EventLog::new(self.stores.events.as_ref(), session_id.clone())
            .latest_context_snapshot(None)
            .await?
            .filter(snapshot_is_usable)
            .and_then(|view| view.through_ordinal);
        crate::RawTranscript::load_bounded(
            self.stores.messages.as_ref(),
            session_id,
            threshold,
            snapshot_ordinal,
            checkpoint_ordinal,
            strict,
        )
        .await
    }

    pub async fn record_recovery_skip(
        &self,
        log: &EventLog<'_>,
        call: &DanglingCall,
        turn_ref: Option<&TurnId>,
        reason: &str,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        log.append(
            turn_ref,
            EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                is_error: true,
                preview: reason.to_string(),
                agent_id: call.agent_id.clone(),
                applied_diff: None,
            },
            observer,
        )
        .await
    }
}

/// The preview text a user-acknowledged crash-window marker carries.
///
/// The write ([`acknowledge_crash_window`]) and the reader that gives the
/// model its recovery context ([`EventLog::acknowledged_crash_calls`]) must
/// agree on one spelling; this constant is that spelling.
pub const USER_ACKNOWLEDGED_CRASH_PREVIEW: &str = "user-acknowledged crash recovery: the \
                                                     interrupted call's outcome is unknown and \
                                                     the call was not replayed";

/// Whether a `ToolCallFinished` row is the recovery-control marker written by
/// [`acknowledge_crash_window`], not a tool terminal.
///
/// The marker is encoded with `is_error: true` for backward compatibility with
/// histories written before this distinction existed; that flag describes the
/// old encoding, not the call's result. The call's outcome remains unknown and
/// nothing was replayed. Every consumer that projects raw events must ask this
/// question before it maps `is_error` to success or failure.
pub fn is_user_acknowledged_crash_marker(preview: &str, is_error: bool) -> bool {
    is_error && preview == USER_ACKNOWLEDGED_CRASH_PREVIEW
}

impl EngineEvent {
    /// Whole-event form of [`is_user_acknowledged_crash_marker`].
    pub fn is_user_acknowledged_crash_marker(&self) -> bool {
        matches!(
            self,
            EngineEvent::ToolCallFinished {
                preview,
                is_error,
                ..
            } if is_user_acknowledged_crash_marker(preview, *is_error)
        )
    }
}

/// Close every dangling tool call of a session with an explicit
/// user-acknowledged marker (an errored `ToolCallFinished`, never a fake
/// success), so a resume blocked by `RecoveryConfirmationRequired` can
/// proceed. Nothing is replayed. Returns how many calls were closed.
pub async fn acknowledge_crash_window(
    events: &dyn EventStore,
    token: &leveler_core::OwnershipToken,
    session_id: &SessionId,
) -> Result<usize, EngineError> {
    // The reconciling markers are canonical recovery facts: fenced, so a
    // stale or non-owner runtime cannot rewrite crash-window history.
    let log = EventLog::new_owned(events, session_id.clone(), token.clone());
    let dangling = log.dangling_tool_calls().await?;
    let closed = dangling.len();
    for call in dangling {
        let turn_id = call.turn_id.as_ref().map(|t| TurnId::new(t.clone()));
        log.append(
            turn_id.as_ref(),
            EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                is_error: true,
                preview: USER_ACKNOWLEDGED_CRASH_PREVIEW.to_string(),
                agent_id: call.agent_id.clone(),
                applied_diff: None,
            },
            &mut |_| {},
        )
        .await?;
    }
    Ok(closed)
}

#[cfg(test)]
mod multi_turn_session_tests {
    /// The default-estimator merge, as a test convenience. The production entry
    /// is [`RawTranscript::assemble_measured`], which supplies its own measure.
    fn merge_prior_messages(
        raw: Vec<leveler_model::Message>,
        raw_offset: u64,
        snapshot: Option<SnapshotView>,
        threshold: u64,
    ) -> (Vec<leveler_model::Message>, PriorMerge) {
        merge_prior_messages_measured(
            raw,
            raw_offset,
            snapshot,
            threshold,
            &leveler_context::estimate_tokens,
        )
    }
    use super::*;
    use leveler_model::{ContentPart, Message, Role};

    fn msg(role: Role, text: &str) -> Message {
        Message::text(role, text)
    }

    fn assistant_call(id: &str) -> Message {
        Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: leveler_model::ToolCall {
                    id: leveler_core::ToolCallId::new(id),
                    name: "read".into(),
                    arguments: serde_json::json!({}),
                },
            }],
            route: None,
        }
    }

    fn tool_result(id: &str) -> Message {
        Message {
            origin: None,
            role: Role::Tool,
            content: vec![ContentPart::ToolResult {
                result: leveler_model::ToolResultContent {
                    call_id: leveler_core::ToolCallId::new(id),
                    content: "ok".into(),
                    is_error: false,
                },
            }],
            route: None,
        }
    }

    /// The incident join (session 26fc1890): the transcript was loaded from
    /// the snapshot's own watermark, so `raw[0]` IS ordinal `n`. The absolute
    /// watermark rebased by the offset appends the whole post-snapshot tail.
    #[test]
    fn a_bounded_load_joins_the_tail_at_the_absolute_watermark() {
        let raw = vec![
            msg(Role::User, "push it"),
            assistant_call("c1"),
            tool_result("c1"),
            msg(Role::Assistant, "after"),
        ];
        let snap = SnapshotView {
            messages: vec![msg(Role::User, "summary")],
            through_ordinal: Some(170),
        };
        let (out, _) = merge_prior_messages(raw.clone(), 170, Some(snap), 0);
        assert_eq!(out[1..], raw[..], "the whole tail follows the snapshot");
        leveler_model::validate_tool_exchange(&out).expect("pairs intact");
    }

    /// A join whose tail begins on a result the snapshot does not own is a
    /// broken input, not a boundary to smooth over: the result is kept, so the
    /// provider boundary refuses the request instead of sending a history
    /// with an unexplained hole.
    #[test]
    fn an_unpairable_join_is_not_silently_repaired() {
        let raw = vec![tool_result("c1"), msg(Role::Assistant, "after")];
        let snap = SnapshotView {
            messages: vec![msg(Role::User, "summary")],
            through_ordinal: Some(2),
        };
        let (out, _) = merge_prior_messages(raw, 2, Some(snap), 0);
        assert_eq!(out[1].role, Role::Tool, "nothing dropped: {out:?}");
        assert!(leveler_model::validate_tool_exchange(&out).is_err());
    }

    /// An unwatermarked snapshot cannot replace any durable exchange.
    #[test]
    fn an_unwatermarked_snapshot_preserves_the_full_transcript() {
        let mut raw = vec![msg(Role::User, "task")];
        for i in 0..6 {
            raw.push(assistant_call(&format!("c{i}")));
            raw.push(tool_result(&format!("c{i}")));
        }
        raw.push(msg(Role::Assistant, "done"));
        assert_eq!(raw.len() - leveler_context::COMPACT_KEEP_RECENT, 2);
        assert_eq!(raw[2].role, Role::Tool, "the count lands on a result");
        let snap = SnapshotView {
            messages: vec![msg(Role::User, "summary with no overlap")],
            through_ordinal: None,
        };
        let (out, _) = merge_prior_messages(raw.clone(), 0, Some(snap), 0);
        leveler_model::validate_tool_exchange(&out).expect("fallback tail pairs");
        assert_eq!(
            out, raw,
            "an unknown boundary cannot discard durable messages"
        );
    }

    /// A persisted snapshot that itself breaks the tool-exchange invariant
    /// (written by the pre-fix merge) is a derived view that can no longer be
    /// trusted. The merge uses the transcript it was derived from instead —
    /// exactly the no-snapshot path — rather than sending it.
    #[test]
    fn a_snapshot_that_breaks_the_invariant_is_not_used() {
        let raw = vec![
            msg(Role::User, "task"),
            assistant_call("c1"),
            tool_result("c1"),
            msg(Role::Assistant, "done"),
        ];
        let poisoned = SnapshotView {
            messages: vec![msg(Role::User, "summary"), tool_result("c0")],
            through_ordinal: Some(0),
        };
        let (out, _) = merge_prior_messages(raw.clone(), 0, Some(poisoned), 0);
        assert_eq!(out, raw, "the transcript, not the poisoned snapshot");
    }

    /// The same join keeps a result the snapshot already ends with — the
    /// boundary must not drop legal pairs.
    #[test]
    fn a_bounded_load_keeps_a_tool_result_the_snapshot_owns() {
        let raw = vec![tool_result("c1"), msg(Role::Assistant, "after")];
        let snap = SnapshotView {
            messages: vec![assistant_call("c1")],
            through_ordinal: Some(1),
        };
        let (out, _) = merge_prior_messages(raw, 1, Some(snap), 0);
        assert_eq!(out[1].role, Role::Tool, "owned pair must survive: {out:?}");
    }

    fn long_prior(n: usize) -> Vec<Message> {
        let mut v = vec![
            msg(Role::System, "you are leveler"),
            msg(Role::User, "first task: fix login"),
        ];
        for i in 0..n {
            v.push(msg(Role::Assistant, &format!("working step {i} with lots of detail about the codebase path src/auth/login.rs and error handling")));
            v.push(msg(
                Role::User,
                &format!("continue step {i} please keep going on the login timeout issue"),
            ));
        }
        v
    }

    #[test]
    fn budget_prior_under_threshold_prefers_raw_over_stale_snapshot() {
        // Snapshot must never permanently replace later MessageRepository rows.
        let raw = vec![
            msg(Role::User, "first turn"),
            msg(Role::Assistant, "first answer"),
            msg(Role::User, "second turn after snapshot"),
            msg(Role::Assistant, "second answer"),
        ];
        let snap = vec![msg(Role::User, "stale snapshot only")];
        let (out, merge) = merge_prior_messages(
            raw.clone(),
            0,
            Some(SnapshotView {
                messages: snap,
                through_ordinal: None,
            }),
            100_000,
        );
        assert!(matches!(merge, PriorMerge::Fits { merged: false }));
        assert_eq!(out.len(), raw.len());
        assert!(
            out.iter()
                .any(|m| m.text_content().contains("second turn after snapshot")),
            "under-threshold prior must include post-snapshot raw: {out:?}"
        );
    }

    /// A usable snapshot is the durable compacted context. When the raw
    /// transcript's fallback measurement happens to sit under the threshold,
    /// the snapshot+tail must still be the base — otherwise the full history
    /// the snapshot replaced comes back on this turn and the projection
    /// alternates folded/full every turn.
    #[test]
    fn a_usable_snapshot_is_honored_before_the_raw_threshold_check() {
        let mut raw = long_prior(6);
        let watermark = raw.len() as u64;
        let tail = vec![
            msg(Role::User, "latest question after the fold"),
            msg(Role::Assistant, "latest answer after the fold"),
            msg(Role::User, "follow-up"),
        ];
        raw.extend(tail.clone());
        let snap = vec![msg(Role::User, "[compaction summary of earlier work]")];
        let threshold = leveler_context::estimate_tokens(&raw) + 10;
        assert!(leveler_context::estimate_tokens(&raw) <= threshold);

        let (out, merge) = merge_prior_messages(
            raw,
            0,
            Some(SnapshotView {
                messages: snap.clone(),
                through_ordinal: Some(watermark),
            }),
            threshold,
        );
        assert_eq!(merge, PriorMerge::Fits { merged: true });
        assert_eq!(out.len(), snap.len() + tail.len(), "snapshot + tail only");
        assert_eq!(
            out[0].text_content(),
            "[compaction summary of earlier work]"
        );
        assert_eq!(&out[1..], &tail[..], "the post-snapshot tail is intact");
        assert!(
            !out.iter()
                .any(|m| m.text_content().contains("first task: fix login")),
            "pre-fold history must not be resurrected: {out:?}"
        );
    }

    /// A snapshot that is usable but does not fit is folded (base = snapshot +
    /// tail); the raw transcript must not replace it just because the raw
    /// fallback measurement is under the threshold.
    #[test]
    fn a_usable_snapshot_that_does_not_fit_reports_over_without_raw_resurrection() {
        let mut raw = long_prior(6);
        let watermark = raw.len() as u64;
        let tail = vec![
            msg(Role::User, "tail question"),
            msg(Role::Assistant, "tail answer"),
        ];
        raw.extend(tail.clone());
        let snap = vec![msg(Role::User, "[summary]")];
        let snapshot_tokens = leveler_context::estimate_tokens(&snap)
            + leveler_context::estimate_tokens(&raw[watermark as usize..]);
        let threshold = snapshot_tokens - 1;
        assert!(leveler_context::estimate_tokens(&raw) > threshold);

        let (out, merge) = merge_prior_messages(
            raw,
            0,
            Some(SnapshotView {
                messages: snap.clone(),
                through_ordinal: Some(watermark),
            }),
            threshold,
        );
        assert!(matches!(merge, PriorMerge::Over { .. }));
        assert_eq!(out.len(), snap.len() + tail.len());
        assert_eq!(out[0].text_content(), "[summary]");
        assert_eq!(&out[1..], &tail[..]);
    }

    /// A watermark that cannot name a slice of this load keeps the safe
    /// fallback: the raw transcript.
    #[test]
    fn a_watermark_past_the_transcript_falls_back_to_the_raw_transcript() {
        let raw = vec![msg(Role::User, "task"), msg(Role::Assistant, "answer")];
        let threshold = leveler_context::estimate_tokens(&raw) + 10;
        let (out, merge) = merge_prior_messages(
            raw.clone(),
            0,
            Some(SnapshotView {
                messages: vec![msg(Role::User, "summary")],
                through_ordinal: Some(99),
            }),
            threshold,
        );
        assert_eq!(out, raw);
        assert_eq!(merge, PriorMerge::Fits { merged: false });
    }

    /// The snapshot-first join rebases the absolute watermark against a
    /// bounded load that starts at a non-zero transcript ordinal.
    #[test]
    fn snapshot_first_join_respects_a_nonzero_load_offset() {
        let raw = vec![
            msg(Role::User, "new tail question"),
            msg(Role::Assistant, "new tail answer"),
        ];
        let snap = vec![msg(Role::User, "[summary]")];
        let threshold =
            leveler_context::estimate_tokens(&snap) + leveler_context::estimate_tokens(&raw) + 10;
        let (out, merge) = merge_prior_messages(
            raw.clone(),
            170,
            Some(SnapshotView {
                messages: snap.clone(),
                through_ordinal: Some(170),
            }),
            threshold,
        );
        assert_eq!(merge, PriorMerge::Fits { merged: true });
        assert_eq!(out.len(), snap.len() + raw.len());
        assert_eq!(&out[1..], &raw[..]);
    }

    /// A snapshot without a durable boundary cannot prove which rows it owns.
    #[test]
    fn unwatermarked_snapshot_does_not_duplicate_recent_messages() {
        let raw = long_prior(30);
        let mut snap = vec![msg(Role::User, "summary")];
        snap.extend_from_slice(&raw[raw.len() - 12..]);
        snap.push(msg(Role::System, "transient project rules"));
        let threshold = leveler_context::estimate_tokens(&snap) + 10;
        let (out, _) = merge_prior_messages(
            raw.clone(),
            0,
            Some(SnapshotView {
                messages: snap,
                through_ordinal: None,
            }),
            threshold,
        );
        assert_eq!(
            out, raw,
            "rebuild from durable rows instead of guessing overlap"
        );
    }

    #[test]
    fn watermark_merge_survives_duplicate_rounds() {
        // Two textually IDENTICAL user/assistant rounds; the snapshot was
        // taken after the first (message watermark = 2). Suffix-overlap
        // inference matches the snapshot tail against the MOST RECENT
        // occurrence in raw and silently drops one whole round; the explicit
        // watermark appends exactly raw[2..] and keeps both.
        let pad = "padding so the token estimate clears the tiny threshold xxxxxxxxxxxxxxxx";
        let round = [
            msg(Role::User, &format!("run the tests {pad}")),
            msg(Role::Assistant, &format!("all green {pad}")),
        ];
        // A realistically LONG raw transcript whose snapshot is a small
        // folded view: the first identical round sits before the watermark,
        // the second after it. Suffix-overlap inference would match the
        // snapshot tail against the MOST RECENT occurrence and drop a round;
        // the explicit watermark appends exactly raw[wm..].
        let mut raw = long_prior(30);
        raw.extend(round.to_vec());
        let watermark = raw.len() as u64;
        raw.extend(round.to_vec());
        raw.push(msg(
            Role::User,
            &format!("what changed between runs? {pad}"),
        ));
        let snap = vec![
            msg(Role::User, "[compact summary of earlier work]"),
            round[0].clone(),
            round[1].clone(),
        ];
        let threshold = leveler_context::estimate_tokens(&snap)
            + leveler_context::estimate_tokens(&raw[watermark as usize..])
            + 10;
        assert!(
            leveler_context::estimate_tokens(&raw) > threshold,
            "raw must exceed the threshold"
        );

        let (out, _) = merge_prior_messages(
            raw,
            0,
            Some(SnapshotView {
                messages: snap,
                through_ordinal: Some(watermark),
            }),
            threshold,
        );
        assert_eq!(
            out.len(),
            6,
            "snapshot(3) + raw[wm..](3): the duplicate round after the \
             watermark must survive the merge: {out:?}"
        );
    }
}

#[cfg(test)]
mod crash_recovery_marker_tests {
    use super::*;

    fn finished(preview: &str, is_error: bool) -> EngineEvent {
        EngineEvent::ToolCallFinished {
            call_id: "c1".into(),
            name: "apply_patch".into(),
            is_error,
            preview: preview.into(),
            agent_id: None,
            applied_diff: None,
            exit_code: None,
            stop: None,
        }
    }

    #[test]
    fn the_user_acknowledged_marker_is_recognised_as_recovery_control() {
        assert!(
            finished(USER_ACKNOWLEDGED_CRASH_PREVIEW, true).is_user_acknowledged_crash_marker()
        );
        assert!(is_user_acknowledged_crash_marker(
            USER_ACKNOWLEDGED_CRASH_PREVIEW,
            true
        ));
    }

    #[test]
    fn a_real_tool_failure_is_not_a_recovery_marker() {
        let failure = finished("tool error: permission denied", true);
        assert!(!failure.is_user_acknowledged_crash_marker());
        assert!(!is_user_acknowledged_crash_marker(
            "tool error: permission denied",
            true
        ));
    }

    /// The legacy field is part of the marker's encoding. A success row that
    /// happened to carry the same text is a corrupt/normal result, not the
    /// acknowledgement fact.
    #[test]
    fn a_success_row_with_the_marker_text_is_not_an_acknowledgement() {
        assert!(
            !finished(USER_ACKNOWLEDGED_CRASH_PREVIEW, false).is_user_acknowledged_crash_marker()
        );
    }
}
