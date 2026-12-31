//! Session orchestration: run, chat and resume through the task engine.
//!
//! Every path delegates to `leveler-engine`'s [`TaskEngine`], so turns, tool
//! calls and approvals are persisted before observers
//! see them, and an interrupted run resumes from its exact transcript. The
//! `AgentEvent` observer signature is kept as a temporary shim until the UIs
//! consume `EngineEvent` directly (plan B6).

use leveler_model::ModelRuntime;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tokio_util::sync::CancellationToken;

use leveler_agent::CollaborationMode;
use leveler_agent::coding::{CodingRuntime, TaskReport, TaskSpec};
use leveler_agent::{AdvisoryKind, AgentEvent, AgentOutcome, AutoClarify, Clarifier};
use leveler_engine::{EngineError, EngineEvent, ExecutionKind, TaskOutcome};
use leveler_execution::{Approver, PermissionProfile};
use leveler_model::{ContentPart, ModelRef};
use leveler_storage::SessionRepository;

use crate::{AppError, Application, CollaborationExecution};

/// A headless command's one-shot plaintext decision.
///
/// The CLI has no input journal and no review overlay, so the explicit
/// `--allow-plaintext-secrets` choice is carried as the same typed
/// [`leveler_agent::SteeringSource::take_seed_model_text`] permit the
/// interactive path uses. It is consumed by the one seed it belongs to; the
/// source produces no mid-turn input.
struct HeadlessPlaintextSeed {
    text: std::sync::Mutex<Option<String>>,
}

impl HeadlessPlaintextSeed {
    fn new(text: String) -> Self {
        Self {
            text: std::sync::Mutex::new(Some(text)),
        }
    }
}

impl leveler_agent::SteeringSource for HeadlessPlaintextSeed {
    fn take_pending(&self) -> Vec<String> {
        Vec::new()
    }

    fn take_seed_model_text(&self, _seed_input_id: Option<&str>) -> Option<String> {
        self.text
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }
}

/// Preserves the one-shot plaintext-seed permit while a control source
/// supplies mid-turn input.
struct CombinedSteering {
    seed: Arc<dyn leveler_agent::SteeringSource>,
    control: Arc<dyn leveler_agent::SteeringSource>,
}

impl leveler_agent::SteeringSource for CombinedSteering {
    fn take_pending(&self) -> Vec<String> {
        self.control.take_pending()
    }

    fn take_seed_model_text(&self, seed_input_id: Option<&str>) -> Option<String> {
        self.seed.take_seed_model_text(seed_input_id)
    }

    fn try_close_input_admission(
        &self,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<bool, leveler_engine::ports::PortError>>
                + Send
                + '_,
        >,
    > {
        self.control.try_close_input_admission(cancellation)
    }
}

fn goal_from_content(content: &[ContentPart]) -> String {
    content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// LEGACY one-way adapter: canonical `EngineEvent` → the old `AgentEvent`
/// observer vocabulary. The interactive UI path no longer goes through this —
/// it consumes `EngineEvent` directly (see `EventBridge`). Remaining callers
/// are the headless CLI renderer (`run_in_session` / `resume_session`) and
/// the eval collectors (`run_in_session_bounded`, `eval_signals`). Never add
/// a UI path through here: the mapping is deliberately lossy (engine-only
/// facts return `None`).
pub fn forward_engine_event(event: EngineEvent, observer: &mut (dyn FnMut(AgentEvent) + Send)) {
    if let Some(agent_event) = engine_event_to_agent(event) {
        observer(agent_event);
    }
}

/// LEGACY: map an engine kernel event to its old `AgentEvent` counterpart.
/// Engine-only events (task/turn lifecycle, approvals, plan strategy) return
/// `None` — they are already persisted in the event log and are surfaced by
/// engine-aware consumers directly. Kept only for the headless CLI renderer
/// and the eval collectors; the client projection is `EventBridge` over
/// `EngineEvent`.
pub fn engine_event_to_agent(event: EngineEvent) -> Option<AgentEvent> {
    Some(match event {
        EngineEvent::StreamAttemptStarted => AgentEvent::StreamAttemptStarted,
        EngineEvent::AssistantDelta { text } => AgentEvent::AssistantDelta(text),
        EngineEvent::ReasoningStarted => AgentEvent::ReasoningStarted,
        EngineEvent::ReasoningDelta { text } => AgentEvent::ReasoningDelta(text),
        EngineEvent::ReasoningCompleted { elapsed_ms } => {
            AgentEvent::ReasoningCompleted { elapsed_ms }
        }
        EngineEvent::AssistantMessage { text, reasoning } => {
            AgentEvent::AssistantText { text, reasoning }
        }
        // The turn's rule-delivery audit is durable local evidence. A headless
        // JSONL consumer must be able to join it to the turn without opening
        // the event store; the CLI renderer already knows this event.
        EngineEvent::RuleDelivery { audit } => AgentEvent::RuleDelivery { audit },
        EngineEvent::SkillDelivery { audit } => AgentEvent::SkillDelivery { audit },
        EngineEvent::ToolCallStarted {
            call_id,
            name,
            arguments,
            parallel,
            agent_id: None,
            model_step,
            ..
        } => AgentEvent::ToolCall {
            id: call_id,
            name,
            arguments,
            parallel,
            model_step,
        },
        // The acknowledgement marker is a recovery-control fact, not a tool
        // terminal. `is_error` on that row is the legacy encoding, so it must
        // not reach a renderer as a failed result.
        EngineEvent::ToolCallFinished {
            call_id,
            name,
            is_error,
            preview,
            agent_id: None,
            ..
        } if leveler_engine::is_user_acknowledged_crash_marker(&preview, is_error) => {
            AgentEvent::ToolOutcomeUnknown {
                id: call_id,
                name,
                preview,
            }
        }
        EngineEvent::ToolCallFinished {
            call_id,
            name,
            is_error,
            preview,
            agent_id: None,
            applied_diff,
            exit_code,
            stop,
        } => AgentEvent::ToolResult {
            id: call_id,
            name,
            is_error,
            preview,
            applied_diff,
            exit_code,
            stop,
            // The durable engine event does not carry the execution status; the
            // reverse projection stays honest with `None` rather than inventing
            // a status the log never recorded.
            execution_status: None,
        },
        // A delegated agent's canonical events are durable FACTS for recovery,
        // not a second UI stream: the parent already surfaces child work as
        // attributed `SubAgentActivity`. Projecting them here would render
        // every child tool call twice.
        EngineEvent::ToolCallStarted { .. } | EngineEvent::ToolCallFinished { .. } => return None,
        EngineEvent::WorkspaceSnapshotCreated { call_id, snapshot } => {
            AgentEvent::WorkspaceSnapshot { call_id, snapshot }
        }
        EngineEvent::TokenUsage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            reasoning_tokens,
        } => AgentEvent::Usage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            reasoning_tokens,
        },
        EngineEvent::Compacted { from, to } => AgentEvent::Compacted { from, to },
        EngineEvent::ContextCompaction { ledger } => AgentEvent::ContextCompaction {
            ledger: Box::new(ledger),
        },
        EngineEvent::AdvisoryStarted { kind } => AgentEvent::AdvisoryStarted {
            // Unknown keys (older/newer logs) degrade to the audit label.
            kind: AdvisoryKind::from_key(&kind).unwrap_or(AdvisoryKind::ContextCompaction),
        },
        EngineEvent::CommandProgress { label, elapsed_ms } => {
            AgentEvent::CommandProgress { label, elapsed_ms }
        }
        EngineEvent::ModelRetrying {
            attempt,
            max_attempts,
            delay_ms,
            error,
        } => AgentEvent::ModelRetrying {
            attempt,
            max_attempts,
            delay_ms,
            error,
        },

        EngineEvent::PlanUpdated {
            steps,
            created,
            call_id,
        } => AgentEvent::PlanUpdated {
            steps,
            created,
            call_id,
        },
        EngineEvent::GoalIntercepted { kind, detail } => {
            AgentEvent::GoalIntercepted { kind, detail }
        }
        EngineEvent::RuntimeInjection {
            kind,
            role,
            model_step,
            forces_continuation,
        } => AgentEvent::RuntimeInjection {
            kind,
            role,
            model_step,
            forces_continuation,
        },
        EngineEvent::DelegationStage { action, detail } => {
            AgentEvent::DelegationStage { action, detail }
        }
        EngineEvent::EvidenceLedgerUpdated { ledger } => {
            AgentEvent::EvidenceLedgerUpdated { ledger }
        }
        EngineEvent::ProgressUpdated { ledger } => AgentEvent::ProgressUpdated { ledger },
        EngineEvent::SubAgentStarted {
            id,
            nickname,
            role,
            task,
            profile_id,
            profile_role,
            read_only,
            spec,
        } => AgentEvent::SubAgentStarted {
            id,
            nickname,
            role,
            task,
            profile_id,
            profile_role,
            read_only,
            spec,
        },
        EngineEvent::SubAgentProgress {
            id,
            active,
            input_tokens,
            output_tokens,
            cached_input_tokens,
        } => AgentEvent::SubAgentProgress {
            id,
            active,
            input_tokens,
            output_tokens,
            cached_input_tokens,
        },
        EngineEvent::SubAgentFinished {
            id,
            nickname,
            ok,
            summary,
            contribution,
            outcome,
            stop,
            limit,
        } => AgentEvent::SubAgentFinished {
            id,
            nickname,
            ok,
            summary,
            contribution,
            outcome,
            stop,
            limit,
        },
        EngineEvent::SubAgentActivity {
            id,
            phase,
            tool,
            preview,
            is_error,
        } => AgentEvent::SubAgentActivity {
            id,
            phase,
            tool,
            preview,
            is_error,
        },
        EngineEvent::DeliveryCommitted {
            text,
            stop,
            model_steps,
            modified_files,
            transcript_ordinal,
            verification,
        } => AgentEvent::DeliveryCommitted {
            text,
            stop,
            model_steps,
            modified_files,
            transcript_ordinal,
            verification,
        },
        EngineEvent::ToolTaskOutcome {
            call_id,
            outcome,
            agent_id,
        } => AgentEvent::ToolTaskOutcome {
            id: call_id,
            outcome,
            agent_id,
        },
        EngineEvent::RunFinished { text } => AgentEvent::Finished(text),
        // Engine lifecycle & strategy events: persisted; engine-aware
        // consumers surface them directly.
        _ => return None,
    })
}

/// Map the engine's terminal report onto the app-level result.
fn report_to_result(report: TaskReport) -> Result<AgentOutcome, AppError> {
    Ok(AgentOutcome {
        final_text: report.final_text,
        model_steps: report.model_steps,
        modified_files: report.modified_files,
        stop_reason: report.stop_reason,
        stop_detail: report.stop_detail,
        budget_exhaustion: report.budget_exhaustion,
        progress: Default::default(),
        objective: leveler_coding_workflow::ObjectiveAnchor::from_user_message(""),
        completion_warnings: report.completion_warnings,
        verification: report.verification,
        bound_goal: None,
    })
}

/// Upper bound on automatic Goal continuations after consecutive transient
/// provider failures within one logical turn.
///
/// The budget belongs to the logical turn, which a single process owns: a
/// daemon restart ends that turn (nothing auto-resumes it), and the user's
/// next message is a new authorization with its own budget.
pub(crate) const MAX_GOAL_RECOVERY_ATTEMPTS: u32 = 3;

/// Consecutive yielded Goal work windows that may execute no work at all
/// before the runtime stops continuing the goal on its own.
///
/// A yielded window is continued with no user message, so an endless stream of
/// empty windows is a model↔runtime loop with no new information: the next
/// window's context is the same objective plus the previous window's note. The
/// input is binary (a window either executed a tool or did not), which is the
/// same shape as [`leveler_coding_workflow::ProgressCaps::no_progress_rounds`]. The
/// cap is not a task budget: any window that actually acts resets it, a goal
/// that still owes work keeps it (the user can continue), and configured
/// resource limits remain the authority on spend.
pub(crate) const MAX_GOAL_WINDOWS_WITHOUT_WORK: u32 = 2;

impl Application {
    /// Whether this session currently owes an unambiguous goal that may be
    /// continued automatically.
    ///
    /// Eligibility is durable identity, not a process-local flag: exactly one
    /// running goal, and the user has not paused it. The failure that led here
    /// is typed by the caller; this answers only "is there work to continue".
    pub(crate) async fn goal_accepts_automatic_recovery(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<bool, AppError> {
        let db = self.open_database().await?;
        let stores = leveler_storage::EngineStores::from_database(&db);
        let Some(task) = stores.tasks.task_for_session(session_id).await? else {
            return Ok(false);
        };
        let mut running = stores
            .goals
            .for_task(&task)
            .await?
            .into_iter()
            .filter(|goal| {
                goal.state == leveler_storage::GoalState::Running && goal.user_paused_at.is_none()
            });
        let Some(goal) = running.next() else {
            return Ok(false);
        };
        if running.next().is_some() {
            return Ok(false);
        }
        // The window that just failed must be the one bound to this goal. A
        // Chat turn that never joined the goal must not auto-resume an older,
        // unrelated objective.
        let turns = stores.turns.list_for_session(session_id).await?;
        // The newest turn is the window that just ended. Only that window's
        // own binding may authorize continuing THIS goal: an older bound turn
        // must not make a later, unrelated Chat failure resume an old task.
        let latest_bound = turns
            .iter()
            .rev()
            .find_map(|turn| turn.payload.as_deref())
            .and_then(|payload| {
                leveler_engine::decode_turn_continuation(payload)
                    .ok()
                    .and_then(|lineage| lineage.goal_id)
            });
        Ok(latest_bound.as_ref() == Some(&goal.id))
    }
}

pub(crate) fn app_error_from_engine(error: EngineError) -> AppError {
    match error {
        // A provider fault stays typed all the way to the app: the callers
        // that classify infrastructure failures read the error, not the text.
        EngineError::Execution {
            model: Some(error), ..
        } => AppError::Model(error),
        EngineError::Execution { detail, .. } => AppError::Engine(detail),
        EngineError::TaskCancellationRequested => {
            AppError::Agent(leveler_agent::AgentError::Cancelled)
        }
        EngineError::Cancelled => AppError::Agent(leveler_agent::AgentError::Cancelled),
        EngineError::StaleOwnership(m) => {
            AppError::Agent(leveler_agent::AgentError::StaleOwnership(m))
        }
        EngineError::Storage(e)
        | EngineError::Operation(leveler_storage::operation::OperationError::Storage(e)) => {
            AppError::Storage(e)
        }
        EngineError::Operation(e) => AppError::Engine(e.to_string()),
        EngineError::Serde(e) => AppError::Serde(e.to_string()),
        EngineError::Config(m) | EngineError::Corrupt(m) => AppError::Engine(m),
        // A context that cannot fit the model's hard capacity is a harness
        // decision with a machine-readable cause; keep the "context management
        // failure" label rather than flattening it into a bare sentence.
        error @ EngineError::ContextManagementFailure(_) => AppError::Engine(error.to_string()),
        EngineError::UnclosedTerminalBoundary(m) => AppError::UnclosedTerminalBoundary(m),
        EngineError::TerminalCommitFailed(m) => AppError::TerminalCommitFailed(m),
        // Pass the diagnostic through verbatim rather than flattening it back
        // to a bare sentence — the whole point of carrying the event type, the
        // producing agent and the capacity is that they reach the user.
        error @ (EngineError::EventBufferOverloaded { .. }
        | EngineError::DuplicateChildSettlement { .. }) => AppError::Engine(error.to_string()),
        EngineError::RecoveryConfirmationRequired { call_id, tool } => {
            AppError::RecoveryConfirmationRequired { call_id, tool }
        }
        // Ownership failures stay loud and named: the user (or a supervising
        // layer) must know this was a fencing decision, not a storage fault.
        error @ (EngineError::Ownership(_) | EngineError::OwnershipConflict { .. }) => {
            AppError::Engine(error.to_string())
        }
        EngineError::OwnedByLiveBoot { .. } => AppError::SessionRunningElsewhere,
        EngineError::OwnershipUnknown { .. } => AppError::SessionOwnershipUnknown,
        // Not a fault: the automatic continuation was spawned for a goal the
        // user has since ended. Keep it typed so the continuation loop stops
        // silently instead of presenting a failure.
        EngineError::GoalNotOwed(m) => AppError::GoalSettled(m),
    }
}

pub(crate) fn mode_from_str(s: &str) -> Option<PermissionProfile> {
    // parse() covers current wire values and the legacy 0003 names ("plan",
    // "workspace_write") still present as SQLite column DEFAULTs.
    PermissionProfile::parse(s)
}

/// Coding's recovery facts for reaped sessions: an interrupted goal
/// checkpoint under each recovery token, which then ends. The checkpoint is
/// cut before the release so it cannot absorb the next execution.
pub(crate) async fn checkpoint_reaped_sessions(
    engine: &leveler_engine::TaskEngine,
    reaped_sessions: &[leveler_engine::ReapedSession],
) -> Result<(), AppError> {
    let stores = &engine.stores;
    for reaped in reaped_sessions {
        if reaped.cancel_requested {
            // Goal settlement is supplied by Coding's recovery owner; the
            // engine commits only the mechanical lifecycle aggregate.
            let goal = stores
                .goals
                .for_task(&reaped.token.task_id)
                .await?
                .into_iter()
                .find(|goal| goal.state == leveler_storage::GoalState::Running)
                .map(|goal| leveler_storage::GoalTerminalUpdate {
                    goal_id: goal.id,
                    windows_delta: 0,
                    settle: true,
                    // An explicit cancellation is terminal: no continuation
                    // can re-enter this goal, so its session leaves Goal mode.
                    ends_session_goal: true,
                });
            engine
                .finish_task(
                    &reaped.token,
                    &reaped.session_id,
                    leveler_engine::TaskTerminal {
                        outcome: TaskOutcome::Cancelled,
                        reason: Some("user_cancelled_task".to_string()),
                        failure: None,
                        stop: None,
                        status: leveler_lifecycle::SessionStatus::Cancelled,
                        state: leveler_coding_workflow::AgentState::Cancelled,
                        goal,
                        warnings: Vec::new(),
                        verification: None,
                    },
                    &mut |_| {},
                )
                .await
                .map_err(app_error_from_engine)?;
            continue;
        }
        let scope = match leveler_agent::coding::latest_session_goal_checkpoint_scope(
            stores,
            &reaped.session_id,
        )
        .await
        {
            Ok(Some(scope)) => scope,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    %error,
                    session = %reaped.session_id,
                    "could not resolve exact lineage for interrupted checkpoint"
                );
                continue;
            }
        };
        match leveler_agent::coding::create_goal_checkpoint(
            engine,
            &reaped.session_id,
            &scope,
            leveler_coding_workflow::CheckpointReason::Interrupted,
            None,
            None,
        )
        .await
        {
            Ok(Some(record)) => {
                let log = leveler_engine::EventLog::new_owned(
                    stores.events.as_ref(),
                    reaped.session_id.clone(),
                    reaped.token.clone(),
                );
                let event = leveler_agent::coding::checkpoint_created_event(&record);
                if let Err(error) = log.append(None, event, &mut |_| {}).await {
                    tracing::warn!(
                        %error,
                        session = %reaped.session_id,
                        "interrupted checkpoint persisted but its announcement failed"
                    );
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(
                %error,
                session = %reaped.session_id,
                "interrupted goal checkpoint failed; the reap stands"
            ),
        }
    }
    let interrupted: Vec<_> = reaped_sessions
        .iter()
        .filter(|reaped| !reaped.cancel_requested)
        .cloned()
        .collect();
    leveler_engine::release_reaped(engine, &interrupted).await;
    Ok(())
}

/// Run one turn under a resolved collaboration execution.
///
/// The only place that turns an axis into an engine entry point, so the
/// `run_in_session*` variants cannot disagree about chat/plan/goal. Content is
/// always passed through: a Goal turn with attachments must keep them, and the
/// headless goal path builds the same single text part `run` would.
#[allow(clippy::too_many_arguments)]
async fn run_collaboration_turn(
    engine: &CodingRuntime,
    execution: CollaborationExecution,
    session_id: &leveler_core::SessionId,
    spec: &TaskSpec,
    content: Vec<ContentPart>,
    origin: leveler_model::TranscriptOrigin,
    observer: &mut (dyn FnMut(EngineEvent) + Send),
    cancellation: CancellationToken,
) -> Result<TaskReport, EngineError> {
    if execution.runs_goal_lifecycle() {
        engine
            .run_with_content(session_id, spec, content, observer, cancellation)
            .await
    } else {
        engine
            .chat_with_origin(session_id, spec, content, origin, observer, cancellation)
            .await
    }
}

impl Application {
    /// Give an ordinary turn the read-only `review_status` tool.
    ///
    /// A manual review is not a turn, so nothing in the turn table answers
    /// "what is the review doing". The tool is bound to this session and reads
    /// the live registry plus the durable rows; it can never name another
    /// session or change a review.
    async fn with_review_status_tool(
        &self,
        engine: leveler_agent::coding::CodingRuntime,
        db: &leveler_storage::Database,
        session_id: &leveler_core::SessionId,
    ) -> leveler_agent::coding::CodingRuntime {
        if !crate::review_live::session_has_reviews(&self.review_live, db, session_id).await {
            return engine;
        }
        let mut registry = (*engine.factory.registry).clone();
        registry.register(std::sync::Arc::new(
            crate::review_live::ReviewStatusTool::new(
                self.review_live.clone(),
                db.clone(),
                session_id.clone(),
            ),
        ));
        let mut engine = engine;
        engine.factory.registry = std::sync::Arc::new(registry);
        engine
    }

    /// Create and persist a new session record, returning its id. The caller can
    /// then run it, and — crucially — knows the id even if the run is cancelled.
    ///
    /// This is the built-in default profile. Callers that resolved a profile
    /// (CLI `--permission`, a project default) use
    /// [`Self::create_session_with_mode`] so the row they persist is the same
    /// mode they will run under.
    pub async fn create_session(
        &self,
        model: &ModelRef,
        goal: &str,
    ) -> Result<leveler_core::SessionId, AppError> {
        self.create_session_with_mode(model, goal, PermissionProfile::Assisted)
            .await
    }

    /// Create and persist a session whose durable `mode` IS `mode`.
    ///
    /// The permission profile has exactly one authoritative create-time write:
    /// here. The running engine reads the same resolved value, so a created
    /// session can never be `Full` in memory and `assisted` in the database.
    ///
    /// The collaboration axis comes from [`Self::collaboration`], which is the
    /// headless entry's contract (`leveler run`): the axis this Application was
    /// assembled with. An entry whose axis is fixed by the product — the
    /// interactive terminal session — states it through
    /// [`Self::create_session_with_collaboration`] instead, so its row never
    /// depends on what the process default happens to be.
    pub async fn create_session_with_mode(
        &self,
        model: &ModelRef,
        goal: &str,
        mode: PermissionProfile,
    ) -> Result<leveler_core::SessionId, AppError> {
        self.create_session_with_permission_state(
            model,
            goal,
            leveler_execution::PermissionContract::V2,
            mode,
            self.collaboration(),
        )
        .await
    }

    /// Create a session with an explicit `(contract, mode)`.
    ///
    /// New sessions use V2. A caller resolving an old project default passes
    /// V1 explicitly; there is no other way to create a legacy session.
    pub async fn create_session_with_permission_state(
        &self,
        model: &ModelRef,
        goal: &str,
        permission_contract: leveler_execution::PermissionContract,
        mode: PermissionProfile,
        collaboration: CollaborationMode,
    ) -> Result<leveler_core::SessionId, AppError> {
        let db = self.open_database().await?;
        self.reap_zombie_turns(&db, None).await?;
        self.insert_session(
            &db,
            Some(model),
            goal,
            permission_contract,
            mode,
            collaboration,
            true,
        )
        .await
    }

    /// Create and persist a session whose durable collaboration axis IS
    /// `collaboration`, independent of this Application's own default.
    ///
    /// The axis has exactly one authoritative create-time write: here, through
    /// the same [`Self::insert_session`] every other create path uses. A caller
    /// that owns a fixed product axis writes that value; it must not read the
    /// process default, or the entry point silently changes meaning whenever
    /// the default moves.
    pub async fn create_session_with_collaboration(
        &self,
        model: &ModelRef,
        goal: &str,
        mode: PermissionProfile,
        collaboration: CollaborationMode,
    ) -> Result<leveler_core::SessionId, AppError> {
        let db = self.open_database().await?;
        self.reap_zombie_turns(&db, None).await?;
        // A model handed straight to this API is the caller's decision (a CLI
        // flag, a headless run, an eval fixture). The UI's DEFAULT path is the
        // transport's `create_session`, which states `model_pinned: false`;
        // an explicit `/model` pins through `SessionEdit::Model`; a resume
        // keeps the row's stored model.
        self.insert_session(
            &db,
            Some(model),
            goal,
            leveler_execution::PermissionContract::V2,
            mode,
            collaboration,
            true,
        )
        .await
    }

    /// Clear the zombie `running` turns dead boots left behind, optionally
    /// scoped to one session. Returns how many were reaped.
    ///
    /// A process that is starting up — or creating or reopening a session —
    /// does this: a turn whose boot was killed is not running any more, and a
    /// row that still says it is becomes a live spinner over dead work the
    /// next time anyone opens the session. Only a boot proven dead gives this
    /// authority, which is what makes it safe from any host on a repository
    /// other processes share: a live boot's turn — this process's own
    /// included — and a turn whose boot cannot be probed are left alone.
    /// Finish Harness-owned recovery facts before releasing recovered ownership.
    pub async fn finish_reaped_sessions(
        &self,
        engine: &leveler_engine::TaskEngine,
        reaped: &[leveler_engine::ReapedSession],
    ) -> Result<(), AppError> {
        checkpoint_reaped_sessions(engine, reaped).await
    }

    pub async fn reap_zombie_turns(
        &self,
        db: &leveler_storage::Database,
        session: Option<&leveler_core::SessionId>,
    ) -> Result<usize, AppError> {
        let engine = self.task_engine(db)?;
        let outcome = leveler_engine::reap_after_restart(
            &engine,
            session,
            leveler_engine::ReapScope::EndedBoots,
        )
        .await
        .map_err(app_error_from_engine)?;
        checkpoint_reaped_sessions(&engine, &outcome.reaped_sessions).await?;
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
                "reaped zombie running turns at startup"
            );
        }
        Ok(outcome.events.len())
    }

    /// Create a session inside a long-lived daemon. Startup performs the zombie
    /// reap once; doing it for every new session would interrupt unrelated live
    /// turns owned by the same daemon.
    ///
    /// `collaboration` is resolved by the caller (the transport request, or the
    /// process default) so the durable row and the running config are written
    /// from one decision.
    pub(crate) async fn create_daemon_session(
        &self,
        model: Option<&ModelRef>,
        goal: &str,
        permission_contract: leveler_execution::PermissionContract,
        mode: PermissionProfile,
        collaboration: leveler_coding_workflow::CollaborationMode,
        model_pinned: bool,
    ) -> Result<leveler_core::SessionId, AppError> {
        let db = self.open_database().await?;
        self.insert_session(
            &db,
            model,
            goal,
            permission_contract,
            mode,
            collaboration,
            model_pinned,
        )
        .await
    }

    async fn insert_session(
        &self,
        db: &leveler_storage::Database,
        model: Option<&ModelRef>,
        goal: &str,
        permission_contract: leveler_execution::PermissionContract,
        mode: PermissionProfile,
        collaboration: leveler_coding_workflow::CollaborationMode,
        model_pinned: bool,
    ) -> Result<leveler_core::SessionId, AppError> {
        let id = self
            .task_engine(db)?
            .create_task(&leveler_engine::NewSession {
                workspace: self
                    .layout
                    .primary_workspace()
                    .map(|root| root.display().to_string()),
                goal: goal.to_string(),
                model: model.map(ToString::to_string),
                mode: mode.as_str().to_string(),
                permission_contract: match permission_contract {
                    leveler_execution::PermissionContract::V1 => 1,
                    leveler_execution::PermissionContract::V2 => 2,
                },
                sandbox: false,
                kind: ExecutionKind::Direct,
                axes: Some(leveler_engine::NewSessionAxes {
                    collaboration: collaboration.as_str().to_string(),
                }),
                model_pinned,
            })
            .await
            .map_err(app_error_from_engine)?;
        // Capture the FullAccess adoption baseline now, before this session's
        // first model call or tool execution. A definition the agent writes
        // later can never equal its baseline entry, so Full cannot promote an
        // agent-authored instruction. A resumed session does not pass through
        // here and gets no baseline (see `register_resumed_definition_session`).
        self.register_created_definition_session(id.as_str(), mode)
            .await;
        Ok(id)
    }

    /// The durable permission mode of an existing session, if it has a row.
    ///
    /// The read half of the launch resolution: a resume turns the persisted
    /// mode into the fallback an explicit CLI override may replace.
    pub async fn persisted_permission_profile(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<Option<PermissionProfile>, AppError> {
        let db = self.open_database().await?;
        let Some((mode, _, _, _)) = SessionRepository::new(&db).execution(session_id).await? else {
            return Ok(None);
        };
        Ok(mode_from_str(&mode))
    }

    /// Delete a session row and the files that belong only to it.
    ///
    /// Runtime and CLI deletion must have the same side effects; this is that
    /// one implementation. Callers that own live work must stop it first —
    /// this method is storage cleanup, not cancellation.
    pub async fn delete_session_storage(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<bool, AppError> {
        // A scheduled definition bound to this session must not resume a row
        // that no longer exists. Clear the binding FIRST: if this fails,
        // nothing has been deleted yet, so the caller is not told "delete
        // failed" after the session is already gone. Historical run rows keep
        // the id as evidence.
        let manager = self.schedule_manager().await?;
        manager.store().clear_session(session_id).await?;
        manager.store().clear_session_wakeups(session_id).await?;
        let db = self.open_database().await?;
        let deleted = SessionRepository::new(&db).delete(session_id).await?;
        if deleted {
            self.forget_definition_trust_session(session_id.as_str());
            self.forget_file_state_session(session_id.as_str());
            crate::user_shell::remove_session_output(&self.layout.state_dir, session_id);
            self.browser
                .close_session(&leveler_browser::BrowserSessionId::new(session_id.as_str()))
                .await;
        }
        Ok(deleted)
    }

    /// Persist an explicit permission-mode choice for an existing session.
    ///
    /// Used by a headless resume (`leveler run --resume <id> --permission …`),
    /// which has no live client to route the change through. Interactive
    /// surfaces go through `SetPermissionProfile`, which persists the same
    /// value and also updates any running execution; this is the same single
    /// durable write for a session with nothing running yet.
    pub async fn set_persisted_permission_profile(
        &self,
        session_id: &leveler_core::SessionId,
        mode: PermissionProfile,
    ) -> Result<(), AppError> {
        let db = self.open_database().await?;
        let sessions = SessionRepository::new(&db);
        let (_, sandbox, kind, _) = sessions
            .execution(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        sessions
            .set_execution(
                session_id,
                mode.as_str(),
                sandbox,
                &kind,
                leveler_core::now(),
            )
            .await?;
        // One durable write, both projections: the row above is the record and
        // this is the same value as RUNNING state. A session whose row was
        // rewritten this way must not keep authorizing under the old mode.
        self.set_live_permission_profile(session_id.as_str(), mode);
        Ok(())
    }

    /// Persist the session's network-denial (sandbox) flag.
    ///
    /// A headless `run --deny-network` and a `run --resume --deny-network`
    /// must leave the durable row denying network so the resumed turn cannot
    /// silently regain network access.
    pub async fn set_persisted_sandbox(
        &self,
        session_id: &leveler_core::SessionId,
        sandbox: bool,
    ) -> Result<(), AppError> {
        let db = self.open_database().await?;
        let sessions = SessionRepository::new(&db);
        let (mode, _, kind, _) = sessions
            .execution(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        sessions
            .set_execution(session_id, &mode, sandbox, &kind, leveler_core::now())
            .await?;
        Ok(())
    }

    /// Persist `(contract, mode)` as one write and apply it to the live cell.
    ///
    /// This is the explicit V2 adoption path. The row, the running execution
    /// and every later snapshot see the same pair.
    pub async fn set_persisted_permission_state(
        &self,
        session_id: &leveler_core::SessionId,
        permission_contract: leveler_execution::PermissionContract,
        mode: PermissionProfile,
    ) -> Result<(), AppError> {
        let db = self.open_database().await?;
        let sessions = SessionRepository::new(&db);
        let code = match permission_contract {
            leveler_execution::PermissionContract::V1 => 1,
            leveler_execution::PermissionContract::V2 => 2,
        };
        sessions
            .set_permission_state(session_id, mode.as_str(), code, leveler_core::now())
            .await?;
        self.set_live_permission_state(session_id.as_str(), permission_contract, mode);
        Ok(())
    }

    /// The direct-task spec for this repository.
    ///
    /// The continuation is `UntilTerminal` on purpose: a top-level task ends
    /// on its goal lifecycle (complete/blocked/stalled), a resource budget, or
    /// cancellation — never on a model-step count. Its only model-step bound
    /// is the mechanical safety ceiling carried in `top_level_limits()`.
    fn direct_spec(&self, goal: String, mode: PermissionProfile, sandbox: bool) -> TaskSpec {
        TaskSpec {
            runtime: leveler_agent::coding::RuntimeTaskSpec {
                goal,
                kind: ExecutionKind::Direct,
                continuation: leveler_agent::ContinuationPolicy::UntilTerminal,
                limits: self.top_level_limits(),
            },
            coding: leveler_agent::coding::CodingTaskSpec {
                repository: self.layout.repo_root.clone(),
                mode,
                sandbox,
            },
        }
    }

    /// Like `run_in_session`, but with a caller-supplied mid-turn steering
    /// source (headless control channel). The explicit plaintext-seed permit
    /// is still honoured when both are present.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_in_session_with_steering(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
        mode: PermissionProfile,
        goal: &str,
        approver: Arc<dyn Approver>,
        sandbox: bool,
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
    ) -> Result<AgentOutcome, AppError> {
        let seed: Option<Arc<dyn leveler_agent::SteeringSource>> =
            self.plaintext_seed_ack.then(|| {
                Arc::new(HeadlessPlaintextSeed::new(goal.to_string()))
                    as Arc<dyn leveler_agent::SteeringSource>
            });
        let steering = match (seed, steering) {
            (None, None) => None,
            (Some(seed), None) => Some(seed),
            (None, Some(control)) => Some(control),
            (Some(seed), Some(control)) => Some(Arc::new(CombinedSteering { seed, control })
                as Arc<dyn leveler_agent::SteeringSource>),
        };
        self.run_in_session_with_policy(
            session_id,
            model,
            mode,
            goal,
            approver,
            Arc::new(AutoClarify),
            sandbox,
            steering,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            &mut |event| forward_engine_event(event, observer),
            cancellation,
            leveler_agent::ContinuationPolicy::UntilTerminal,
            unattended_limits(self.top_level_limits()),
            None,
            None,
        )
        .await
    }

    /// Run a previously-created session to completion (or cancellation),
    /// persisting the transcript incrementally so it can be resumed.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_in_session(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
        mode: PermissionProfile,
        goal: &str,
        approver: Arc<dyn Approver>,
        sandbox: bool,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
    ) -> Result<AgentOutcome, AppError> {
        // Unattended defaults: AutoClarify + a wall-clock ceiling — nobody is
        // watching a headless run to Ctrl+C a stuck task. Interactive UIs go
        // through [`Self::run_in_session_with_clarifier`], which stays
        // until-terminal. Config `limits.max_duration_seconds` overrides.
        // Headless has no input journal; the explicit plaintext choice (when
        // the CLI passed the opt-in) is a one-shot seed permit.
        let steering: Option<Arc<dyn leveler_agent::SteeringSource>> =
            self.plaintext_seed_ack.then(|| {
                Arc::new(HeadlessPlaintextSeed::new(goal.to_string()))
                    as Arc<dyn leveler_agent::SteeringSource>
            });
        self.run_in_session_with_policy(
            session_id,
            model,
            mode,
            goal,
            approver,
            Arc::new(AutoClarify),
            sandbox,
            // Headless: nobody is at a keyboard to steer; this slot only
            // carries the explicit plaintext decision.
            steering,
            // Headless: nobody is at a keyboard to explicitly cancel a task.
            Arc::new(AtomicBool::new(false)),
            // Headless: nobody is at a keyboard to interrupt this turn.
            Arc::new(AtomicBool::new(false)),
            // Legacy AgentEvent observer (headless CLI renderer): adapt from
            // the canonical stream one-way.
            &mut |event| forward_engine_event(event, observer),
            cancellation,
            // A headless goal is a top-level task like any other: its lifetime
            // is the goal's, not a model-step count. `top_level_limits()`
            // carries the mechanical safety ceiling.
            leveler_agent::ContinuationPolicy::UntilTerminal,
            unattended_limits(self.top_level_limits()),
            None,
            None,
        )
        .await
    }

    /// Like [`Self::run_in_session`] but with an injectable clarifier (TUI waits;
    /// CLI may pass AutoClarify for unattended runs).
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub async fn run_in_session_with_clarifier(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
        mode: PermissionProfile,
        goal: &str,
        approver: Arc<dyn Approver>,
        clarifier: Arc<dyn Clarifier>,
        sandbox: bool,
        // Mid-turn user input; `None` disables steering for this run.
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
        // Set when the user cancels the logical task rather than interrupting.
        task_cancel: Arc<AtomicBool>,
        // Set when the user interrupts this turn only. The task stays
        // resumable; the terminal records who stopped it.
        turn_cancel: Arc<AtomicBool>,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
        cancellation: CancellationToken,
        // The turn-scoped live model switch channel, when the host exposes
        // this turn to switching. Headless callers pass `None`.
        model_switch: Option<Arc<leveler_agent::LiveModelSwitch>>,
    ) -> Result<AgentOutcome, AppError> {
        self.run_in_session_with_policy(
            session_id,
            model,
            mode,
            goal,
            approver,
            clarifier,
            sandbox,
            steering,
            task_cancel,
            turn_cancel,
            observer,
            cancellation,
            leveler_agent::ContinuationPolicy::UntilTerminal,
            self.top_level_limits(),
            None,
            model_switch,
        )
        .await
    }

    /// Eval-only entry point: the case owns a fixed round budget so results are
    /// comparable. Interactive callers must use [`Self::run_in_session`].
    #[allow(clippy::too_many_arguments)]
    pub async fn run_in_session_bounded(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
        mode: PermissionProfile,
        goal: &str,
        approver: Arc<dyn Approver>,
        sandbox: bool,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
        max_rounds: u32,
        // Eval runs are unattended, so this is `None` for every normal run.
        // The eval harness passes a source only when an ablation arm needs to
        // inject a message mid-turn; nothing on a product path sets it.
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
    ) -> Result<AgentOutcome, AppError> {
        self.run_in_session_with_policy(
            session_id,
            model,
            mode,
            goal,
            approver,
            Arc::new(AutoClarify),
            sandbox,
            steering,
            // Eval runs never carry an interactive task cancel.
            Arc::new(AtomicBool::new(false)),
            // Eval runs never carry an interactive turn interrupt.
            Arc::new(AtomicBool::new(false)),
            // Legacy AgentEvent observer (eval collectors): adapt one-way.
            &mut |event| forward_engine_event(event, observer),
            cancellation,
            leveler_agent::ContinuationPolicy::bounded(max_rounds),
            leveler_agent::StepLimits::default(),
            None,
            None,
        )
        .await
    }

    /// Refuse a Bot session whose stored Thinking Level cannot be expressed by
    /// the model that will serve the request. Non-Bot sessions keep their
    /// existing projection semantics.
    pub(crate) async fn validate_bot_session_thinking_for_model(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
    ) -> Result<(), AppError> {
        let db = self.open_database().await?;
        let repository = SessionRepository::new(&db);
        let Some(identity) = repository.identity(session_id).await? else {
            return Ok(());
        };
        if identity.kind != crate::bot::service::BOT_IDENTITY_KIND {
            return Ok(());
        }
        let Some(raw) = repository.thinking(session_id).await? else {
            return Ok(());
        };
        let level = leveler_model::ThinkingLevel::parse(&raw).ok_or_else(|| {
            AppError::Bot(format!(
                "session {session_id} stores invalid Thinking Level `{raw}`"
            ))
        })?;
        if level == leveler_model::ThinkingLevel::Auto {
            return Ok(());
        }
        let profile = self.registry().profile(model).await.map_err(|error| {
            AppError::Bot(format!(
                "Bot session {session_id} cannot resolve model `{model}` for its Thinking Level: {error}"
            ))
        })?;
        crate::model_resolver::validate_thinking_level(&model.to_string(), &profile, level)
            .map_err(|error| {
                AppError::Bot(format!(
                    "Bot session {session_id} cannot run with thinking = \"{level}\": {error}; change the session Thinking level to follow default/auto or choose a compatible model before sending a request"
                ))
            })
    }

    /// The product axes a turn in `session_id` executes under.
    ///
    /// Reload collaboration from the session row for every turn.
    pub(crate) async fn turn_axes(
        &self,
        repo: &SessionRepository<'_>,
        session_id: &leveler_core::SessionId,
    ) -> Result<leveler_coding_workflow::CollaborationMode, AppError> {
        let Some(record) = repo.get(session_id).await? else {
            return Ok(self.collaboration());
        };
        self.validate_session_workspace(record.repository.as_deref())?;
        Ok(crate::axes_from_session_record(&record))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_in_session_with_policy(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
        mode: PermissionProfile,
        goal: &str,
        approver: Arc<dyn Approver>,
        clarifier: Arc<dyn Clarifier>,
        sandbox: bool,
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
        task_cancel: Arc<AtomicBool>,
        turn_cancel: Arc<AtomicBool>,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
        cancellation: CancellationToken,
        continuation: leveler_agent::ContinuationPolicy,
        limits: leveler_agent::StepLimits,
        definition_trust_authorizer: Option<Arc<dyn leveler_tools::DefinitionTrustAuthorizer>>,
        model_switch: Option<Arc<leveler_agent::LiveModelSwitch>>,
    ) -> Result<AgentOutcome, AppError> {
        let db = self.open_database().await?;

        let repo = SessionRepository::new(&db);
        // Product axes SoT is the session row (SetProductAxes / create defaults).
        let collaboration = self.turn_axes(&repo, session_id).await?;
        // The axis decides the profile and the capability surface through the
        // one owner, not per entry point: headless `run` and the interactive
        // turn read the same mapping.
        let execution = CollaborationExecution::of(collaboration);

        self.validate_bot_session_thinking_for_model(session_id, model)
            .await?;
        let engine = self
            .engine_for_session_with_query(
                model,
                mode,
                sandbox,
                approver,
                clarifier,
                execution.read_only(),
                Some(session_id.as_str()),
                Some(goal),
            )
            .await?
            .with_steering(steering)
            .with_task_cancel(task_cancel)
            .with_turn_cancel(turn_cancel)
            .with_model_switch(model_switch);
        let engine = match definition_trust_authorizer {
            Some(authorizer) => engine.with_definition_trust_authorizer(authorizer),
            None => engine,
        };
        // A review is not a turn, so an ordinary agent cannot learn its state
        // from the turn it is in. This read-only tool answers from the live
        // review registry plus the durable rows, bound to THIS session.
        let engine = self.with_review_status_tool(engine, &db, session_id).await;
        // Candidate extraction moved to the caller that owns a client
        // connection (`InteractiveRuntime`), because a pending candidate nobody
        // is told about is the same as none. Doing it here could only log.
        let _ = ();
        let mut spec = self.direct_spec(goal.to_string(), mode, sandbox);
        spec.runtime.continuation = continuation;
        spec.runtime.limits = limits;
        // Background results that finished while no client was attached (a
        // headless run, a resume after a crash) become durable evidence here,
        // before the model is asked to judge the task.
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        let result = run_collaboration_turn(
            &engine,
            execution,
            session_id,
            &spec,
            vec![ContentPart::Text {
                text: goal.to_string(),
            }],
            leveler_model::TranscriptOrigin::UserInput,
            observer,
            cancellation,
        )
        .await;
        // And once more at the turn boundary, so a task that exited during this
        // turn is in the log before the next window reads it.
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        // Memory is a post-turn side effect: it enqueues the settled range and
        // starts this session's worker, and never alters the turn's result.
        self.memory_after_turn(session_id, model).await;

        match result {
            Ok(report) => report_to_result(report),
            Err(error) => Err(app_error_from_engine(error)),
        }
    }

    /// Like [`Application::run_in_session`], but the first user message carries
    /// arbitrary content parts (text + images) for multimodal input (spec §43).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_in_session_with_content(
        &self,
        session_id: &leveler_core::SessionId,
        model: &ModelRef,
        mode: PermissionProfile,
        content: Vec<ContentPart>,
        // Durable provenance of this turn's input row. An interactive
        // submission is `UserInput`; an imported-session continuation is a
        // harness notice and must never be attributed to the person.
        origin: leveler_model::TranscriptOrigin,
        approver: Arc<dyn Approver>,
        clarifier: Arc<dyn Clarifier>,
        sandbox: bool,
        // Mid-turn user text and per-child cancel handles. Every interactive
        // client submits the chat turn, so without it neither a steer
        // nor a "stop this child" can reach the running turn.
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
        task_cancel: Arc<AtomicBool>,
        turn_cancel: Arc<AtomicBool>,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
        cancellation: CancellationToken,
        definition_trust_authorizer: Option<Arc<dyn leveler_tools::DefinitionTrustAuthorizer>>,
        // The turn-scoped live model switch channel, when the host exposes
        // this turn to switching.
        model_switch: Option<Arc<leveler_agent::LiveModelSwitch>>,
    ) -> Result<AgentOutcome, AppError> {
        let db = self.open_database().await?;

        let repo = SessionRepository::new(&db);
        let collaboration = self.turn_axes(&repo, session_id).await?;
        let execution = CollaborationExecution::of(collaboration);
        let goal = goal_from_content(&content);
        self.validate_bot_session_thinking_for_model(session_id, model)
            .await?;
        let engine = self
            .engine_for_session_with_query(
                model,
                mode,
                sandbox,
                approver,
                clarifier,
                execution.read_only(),
                Some(session_id.as_str()),
                Some(&goal),
            )
            .await?
            .with_steering(steering)
            .with_task_cancel(task_cancel)
            .with_turn_cancel(turn_cancel)
            .with_model_switch(model_switch);
        let engine = match definition_trust_authorizer {
            Some(authorizer) => engine.with_definition_trust_authorizer(authorizer),
            None => engine,
        };
        // A review is not a turn, so an ordinary agent cannot learn its state
        // from the turn it is in. This read-only tool answers from the live
        // review registry plus the durable rows, bound to THIS session.
        let engine = self.with_review_status_tool(engine, &db, session_id).await;
        // See the note in `run_in_session_with_policy`: the notice belongs to
        // the layer with a client to notify.
        let _ = ();
        let spec = self.direct_spec(goal, mode, sandbox);
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        let result = run_collaboration_turn(
            &engine,
            execution,
            session_id,
            &spec,
            content,
            origin,
            observer,
            cancellation,
        )
        .await;
        // Capture runs after the turn settles, outside the user's result path.
        self.memory_after_turn(session_id, model).await;

        match result {
            Ok(report) => report_to_result(report),
            Err(error) => Err(app_error_from_engine(error)),
        }
    }

    /// Resume an interrupted session from its persisted transcript AND its
    /// persisted execution config (mode/sandbox/kind) **and product axes**
    /// Close a session's dangling tool calls with a user-acknowledged marker
    /// so a resume blocked by crash-recovery confirmation can proceed. The
    /// caller asserts the workspace has been inspected. Returns the count.
    pub async fn acknowledge_crash_window(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<usize, AppError> {
        let db = self.open_database().await?;
        // Canonical recovery write ⇒ ownership-fenced. The TaskEngine is the
        // single authority that resolves legacy task rows, refuses a foreign
        // owner, and advances the fencing epoch.
        let engine = self.task_engine(&db)?;
        let token = engine
            .acquire_ownership(session_id)
            .await
            .map_err(app_error_from_engine)?;
        let closed = leveler_engine::acknowledge_crash_window(&db, &token, session_id).await;
        // Acknowledging starts no execution: whatever runs next acquires anew.
        engine
            .release_ownership(&token)
            .await
            .map_err(app_error_from_engine)?;
        closed.map_err(app_error_from_engine)
    }

    /// Persist cancellation for the turn owned by this runtime boot. A
    /// successful result precedes the in-memory execution cancellation signal.
    pub(crate) async fn request_active_task_cancel(
        &self,
        session_id: &leveler_core::SessionId,
        goal_window: Option<&leveler_core::TurnId>,
    ) -> Result<bool, AppError> {
        let db = self.open_database().await?;
        let engine = self.task_engine(&db)?;
        let Some(task) = engine.stores.tasks.task_for_session(session_id).await? else {
            return Ok(false);
        };
        let Some(owner) = engine.stores.ownership.current(&task).await? else {
            return Ok(false);
        };
        if owner.runtime.as_ref() != Some(&engine.runtime_id)
            || owner.boot.as_ref() != Some(&engine.boot.id)
        {
            return Ok(false);
        }
        let token = leveler_core::OwnershipToken {
            task_id: task,
            runtime_id: engine.runtime_id.clone(),
            boot_id: engine.boot.id.clone(),
            owner_epoch: owner.epoch,
        };
        // Read the target after fixing the ownership epoch. A replacement
        // turn either fails this check or loses the writer's epoch check.
        if let Some(window) = goal_window {
            let turns = engine.stores.turns.list_running(Some(session_id)).await?;
            if !matches!(turns.as_slice(), [row] if row.id == window.as_str())
                || crate::session_projection::running_turn_goal(&turns).is_none()
            {
                return Ok(false);
            }
        }
        leveler_storage::TerminalRepository::new(&db)
            .request_task_cancel(&token, session_id)
            .await
            .map_err(|error| app_error_from_engine(error.into()))
    }

    /// Cancel the logical task behind `session_id` when no turn is running.
    ///
    /// Commits a terminal `cancelled` outcome (settling any running goal), so
    /// the task is no longer resumable and a later `继续` cannot silently
    /// reopen it. Returns the terminal event for the caller to publish, or
    /// `None` when there is no task or it was already cancelled (idempotent).
    pub async fn cancel_task(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<Option<EngineEvent>, AppError> {
        use leveler_coding_workflow::AgentState;
        use leveler_engine::TaskTerminal;
        use leveler_lifecycle::SessionStatus;

        let db = self.open_database().await?;
        let engine = self.task_engine(&db)?;
        let Some(task) = engine.stores.tasks.task_for_session(session_id).await? else {
            return Ok(None);
        };
        // Idempotent: an already-cancelled task writes nothing more.
        if let Some(row) = engine
            .stores
            .events
            .load_last_by_type(session_id, "task_finished", None)
            .await?
            && let Ok(EngineEvent::TaskFinished { outcome, .. }) =
                EngineEvent::from_payload(&row.payload)
            && outcome == TaskOutcome::Cancelled
        {
            return Ok(None);
        }
        let token = engine
            .acquire_ownership(session_id)
            .await
            .map_err(app_error_from_engine)?;
        // The logical task is what ends here: any goal still owing work is
        // settled, not left running for a future continuation to pick up.
        let goal = engine
            .stores
            .goals
            .for_task(&task)
            .await?
            .into_iter()
            .find(|goal| goal.state == leveler_storage::GoalState::Running)
            .map(|goal| leveler_storage::GoalTerminalUpdate {
                goal_id: goal.id,
                // Cancelling is not a work window.
                windows_delta: 0,
                settle: true,
                // The logical task ends: a later ordinary message is a
                // conversation, not a new Goal.
                ends_session_goal: true,
            });
        let cleanup = self
            .background_tasks()
            .detach_cleanup(session_id.as_str(), goal.as_ref().map(|goal| &goal.goal_id))
            .await;
        // The cancelled terminal itself closes any pending question before it
        // is observable (`TaskEngine::finish_task`); no caller settles these
        // separately.
        let mut events = Vec::new();
        engine
            .finish_task(
                &token,
                session_id,
                TaskTerminal {
                    outcome: TaskOutcome::Cancelled,
                    reason: Some("user_cancelled_task".to_string()),
                    failure: None,
                    stop: None,
                    status: SessionStatus::Cancelled,
                    state: AgentState::Cancelled,
                    goal,
                    warnings: Vec::new(),
                    verification: None,
                },
                &mut |event| events.push(event),
            )
            .await
            .map_err(app_error_from_engine)?;
        cleanup.settle().await;
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        Ok(events.into_iter().next())
    }

    /// (collaboration). Application in-memory defaults are not
    /// the SoT for resume — the session row is (CLI `leveler resume` may
    /// `assemble()` with chat default).
    pub async fn resume_session(
        &self,
        session_id: &leveler_core::SessionId,
        approver: Arc<dyn Approver>,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
    ) -> Result<AgentOutcome, AppError> {
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        let (engine, spec, model) = self
            .resume_prepare(
                session_id,
                approver,
                Arc::new(AutoClarify),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
                None,
                None,
            )
            .await?;
        let result = engine
            .resume(
                session_id,
                &spec,
                &mut |event| forward_engine_event(event, observer),
                cancellation,
            )
            .await;
        // A resume produces a settled turn like any other entry point; its
        // transcript must reach Capture or the session's memory cursor would
        // silently skip it.
        self.memory_after_turn(session_id, &model).await;

        match result {
            Ok(report) => report_to_result(report),
            Err(error) => Err(app_error_from_engine(error)),
        }
    }

    /// Continue an interrupted session with the user's continuation message.
    ///
    /// Same persisted execution config, product axes and goal identity as
    /// [`Self::resume_session`]; the difference is that this path is driveable
    /// from a live client (its clarifier and mid-turn steering), and the
    /// continuation message is recorded as the turn's own user input.
    #[allow(clippy::too_many_arguments)]
    pub async fn resume_in_session_with_instruction(
        &self,
        session_id: &leveler_core::SessionId,
        instruction: leveler_model::Message,
        approver: Arc<dyn Approver>,
        clarifier: Arc<dyn Clarifier>,
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
        task_cancel: Arc<AtomicBool>,
        turn_cancel: Arc<AtomicBool>,
        observer: &mut (dyn FnMut(leveler_engine::EngineEvent) + Send),
        cancellation: CancellationToken,
        definition_trust_authorizer: Option<Arc<dyn leveler_tools::DefinitionTrustAuthorizer>>,
        // The turn-scoped live model switch channel, when the host exposes
        // this continuation window to switching.
        model_switch: Option<Arc<leveler_agent::LiveModelSwitch>>,
    ) -> Result<AgentOutcome, AppError> {
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        let (engine, spec, model) = self
            .resume_prepare(
                session_id,
                approver,
                clarifier,
                task_cancel,
                turn_cancel,
                definition_trust_authorizer,
                model_switch,
            )
            .await?;
        let engine = engine.with_steering(steering);
        let result = engine
            .resume_with_instruction(session_id, &spec, instruction, observer, cancellation)
            .await;
        self.memory_after_turn(session_id, &model).await;

        match result {
            Ok(report) => report_to_result(report),
            Err(error) => Err(app_error_from_engine(error)),
        }
    }

    /// Continue a goal the runtime itself still owes, in a fresh work window.
    ///
    /// Same persisted execution config and product axes as
    /// [`Self::resume_in_session_with_instruction`]; the difference is the
    /// engine entry point. There is no user message — the previous window
    /// yielded with the goal still owed — and a goal that settled since is
    /// NOT reopened: the caller receives [`AppError::GoalSettled`] and must
    /// stop without publishing a terminal.
    ///
    /// `recovery` names a transient provider failure the runtime is
    /// continuing from. It is injected as a runtime notice, never recorded as
    /// a user message.
    #[allow(clippy::too_many_arguments)]
    pub async fn resume_in_session_continuation(
        &self,
        session_id: &leveler_core::SessionId,
        approver: Arc<dyn Approver>,
        clarifier: Arc<dyn Clarifier>,
        steering: Option<Arc<dyn leveler_agent::SteeringSource>>,
        task_cancel: Arc<AtomicBool>,
        turn_cancel: Arc<AtomicBool>,
        recovery: Option<leveler_agent::coding::GoalRecoveryContext>,
        observer: &mut (dyn FnMut(leveler_engine::EngineEvent) + Send),
        cancellation: CancellationToken,
        definition_trust_authorizer: Option<Arc<dyn leveler_tools::DefinitionTrustAuthorizer>>,
        // The turn-scoped live model switch channel, when the host exposes
        // this continuation window to switching.
        model_switch: Option<Arc<leveler_agent::LiveModelSwitch>>,
    ) -> Result<AgentOutcome, AppError> {
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        let (engine, spec, model) = self
            .resume_prepare(
                session_id,
                approver,
                clarifier,
                task_cancel,
                turn_cancel,
                definition_trust_authorizer,
                model_switch,
            )
            .await?;
        let engine = engine.with_steering(steering);
        let result = engine
            .resume_continuation(session_id, &spec, recovery.as_ref(), observer, cancellation)
            .await;
        crate::interactive::reconcile_background_evidence(self, session_id).await;
        self.memory_after_turn(session_id, &model).await;

        match result {
            Ok(report) => report_to_result(report),
            Err(error) => Err(app_error_from_engine(error)),
        }
    }

    /// Build the engine and spec a resume runs under, from the persisted
    /// session row — never from caller-supplied config.
    async fn resume_prepare(
        &self,
        session_id: &leveler_core::SessionId,
        approver: Arc<dyn Approver>,
        clarifier: Arc<dyn Clarifier>,
        task_cancel: Arc<AtomicBool>,
        turn_cancel: Arc<AtomicBool>,
        definition_trust_authorizer: Option<Arc<dyn leveler_tools::DefinitionTrustAuthorizer>>,
        model_switch: Option<Arc<leveler_agent::LiveModelSwitch>>,
    ) -> Result<(leveler_agent::coding::CodingRuntime, TaskSpec, ModelRef), AppError> {
        let db = self.open_database().await?;

        let repo = SessionRepository::new(&db);
        let record = repo
            .get(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        let model = record
            .model
            .as_deref()
            .and_then(ModelRef::parse)
            .ok_or_else(|| {
                AppError::NotFound(format!("session {session_id} has no model configured"))
            })?;
        let (mode, sandbox, kind, _) = repo
            .execution(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        let mode = mode_from_str(&mode)
            .ok_or_else(|| AppError::Engine(format!("unknown persisted mode `{mode}`")))?;
        let kind = ExecutionKind::parse(&kind).map_err(app_error_from_engine)?;
        // Product axes: SoT is the session row, not Application defaults.
        let execution = CollaborationExecution::of(crate::axes_from_session_record(&record));

        self.validate_bot_session_thinking_for_model(session_id, &model)
            .await?;
        let engine = self
            .engine_for_session(
                &model,
                mode,
                sandbox,
                approver,
                clarifier,
                execution.read_only(),
                Some(session_id.as_str()),
            )
            .await?
            .with_task_cancel(task_cancel)
            .with_turn_cancel(turn_cancel)
            .with_model_switch(model_switch);
        let engine = match definition_trust_authorizer {
            Some(authorizer) => engine.with_definition_trust_authorizer(authorizer),
            None => engine,
        };
        self.validate_session_workspace(record.repository.as_deref())?;
        let mut spec = self.direct_spec(record.goal.clone(), mode, sandbox);
        // Resume with the persisted strategy, not an assumed one.
        spec.runtime.kind = kind;
        Ok((engine, spec, model))
    }
}

/// A headless run's wall-clock ceiling when the project config sets none.
/// Nobody is present to Ctrl+C an unattended task stuck on a slow gateway or
/// a spinning model; interactive runs deliberately have no default ceiling.
const DEFAULT_UNATTENDED_MAX_DURATION: std::time::Duration =
    std::time::Duration::from_secs(60 * 60);

/// Apply the unattended wall-clock default without overriding an explicitly
/// configured `limits.max_duration_seconds`.
fn unattended_limits(mut limits: leveler_agent::StepLimits) -> leveler_agent::StepLimits {
    if limits.max_duration.is_none() {
        limits.max_duration = Some(DEFAULT_UNATTENDED_MAX_DURATION);
    }
    limits
}

#[cfg(test)]
mod unattended_limits_tests {
    use super::*;

    #[test]
    fn headless_runs_get_a_wall_clock_ceiling_by_default() {
        let limits = unattended_limits(leveler_agent::StepLimits::default());
        assert_eq!(
            limits.max_duration,
            Some(DEFAULT_UNATTENDED_MAX_DURATION),
            "an unattended run must never be unbounded in wall-clock time"
        );
    }

    #[test]
    fn configured_duration_wins_over_the_default() {
        let configured = leveler_agent::StepLimits {
            max_duration: Some(std::time::Duration::from_secs(120)),
            ..Default::default()
        };
        assert_eq!(
            unattended_limits(configured).max_duration,
            Some(std::time::Duration::from_secs(120))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_execution::PermissionProfile;

    #[test]
    fn delivery_commit_reaches_the_headless_observer_before_finished() {
        let mut events = Vec::new();
        let mut observer = |event| events.push(event);
        forward_engine_event(
            EngineEvent::DeliveryCommitted {
                text: "Verified answer".into(),
                stop: leveler_lifecycle::StopReason::Completed,
                model_steps: 3,
                modified_files: vec!["src/main.rs".into()],
                transcript_ordinal: Some(7),
                verification: None,
            },
            &mut observer,
        );
        forward_engine_event(
            EngineEvent::RunFinished {
                text: "Verified answer".into(),
            },
            &mut observer,
        );
        assert_eq!(events.len(), 2, "delivery fact must reach the CLI observer");
        assert!(matches!(
            &events[0],
            AgentEvent::DeliveryCommitted { text, stop, model_steps, modified_files, .. }
            if text == "Verified answer"
                && *stop == leveler_lifecycle::StopReason::Completed
                && *model_steps == 3
                && modified_files == &["src/main.rs"]
        ));
        assert!(matches!(&events[1], AgentEvent::Finished(text) if text == "Verified answer"));
    }

    #[test]
    fn mode_from_str_accepts_current_and_legacy_wire_values() {
        assert_eq!(mode_from_str("assisted"), Some(PermissionProfile::Assisted));
        assert_eq!(
            mode_from_str("full_access"),
            Some(PermissionProfile::FullAccess)
        );
        assert_eq!(
            mode_from_str("request_approval"),
            Some(PermissionProfile::RequestApproval)
        );
        // Legacy 0003 defaults still present on some DBs / column DEFAULT.
        assert_eq!(
            mode_from_str("workspace_write"),
            Some(PermissionProfile::Assisted)
        );
        assert_eq!(
            mode_from_str("plan"),
            Some(PermissionProfile::RequestApproval)
        );
        assert_eq!(mode_from_str("bogus"), None);
    }

    /// The old reverse projection read `is_error` alone, so a recovery
    /// acknowledgement reached the headless renderer and JSONL telemetry as a
    /// real tool failure. The marker must project to the dedicated unknown
    /// variant, and the preview is preserved rather than replaced.
    #[test]
    fn acknowledged_crash_marker_projects_to_unknown_not_failure() {
        let marker = EngineEvent::ToolCallFinished {
            call_id: "c1".into(),
            name: "apply_patch".into(),
            is_error: true,
            preview: leveler_engine::USER_ACKNOWLEDGED_CRASH_PREVIEW.into(),
            agent_id: None,
            applied_diff: None,
            exit_code: None,
            stop: None,
        };
        match engine_event_to_agent(marker) {
            Some(AgentEvent::ToolOutcomeUnknown { id, name, preview }) => {
                assert_eq!(id, "c1");
                assert_eq!(name, "apply_patch");
                assert_eq!(preview, leveler_engine::USER_ACKNOWLEDGED_CRASH_PREVIEW);
            }
            other => panic!("marker must not project to a tool result: {other:?}"),
        }
    }

    /// A real failed call keeps failing; the marker rule is not a blanket
    /// reinterpretation of `is_error`.
    #[test]
    fn a_real_tool_failure_still_projects_to_a_failed_result() {
        let failed = EngineEvent::ToolCallFinished {
            call_id: "c2".into(),
            name: "apply_patch".into(),
            is_error: true,
            preview: "patch did not apply".into(),
            agent_id: None,
            applied_diff: None,
            exit_code: None,
            stop: None,
        };
        match engine_event_to_agent(failed) {
            Some(AgentEvent::ToolResult { is_error, .. }) => assert!(is_error),
            other => panic!("a reported failure must stay a tool result: {other:?}"),
        }
    }
}

#[cfg(test)]
mod turn_axes_tests {
    use crate::Application;
    use leveler_agent::CollaborationMode;
    use leveler_model::ModelRef;
    use leveler_project::Layout;
    use leveler_storage::SessionRepository;

    fn isolated_app(tmp: &tempfile::TempDir) -> Application {
        Application::assemble(Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn a_plan_session_remains_a_read_only_overlay_after_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let app = isolated_app(&tmp).with_collaboration(CollaborationMode::Plan);
        let id = app
            .create_session(&ModelRef::new("mock", "m"), "plan it")
            .await
            .unwrap();
        let resumer = isolated_app(&tmp);
        let db = resumer.open_database().await.unwrap();
        let repo = SessionRepository::new(&db);
        assert_eq!(
            resumer.turn_axes(&repo, &id).await.unwrap(),
            CollaborationMode::Plan
        );
    }

    #[tokio::test]
    async fn a_missing_row_uses_collaboration_default() {
        let tmp = tempfile::tempdir().unwrap();
        // A row-less turn reads the Application's configured default, not a
        // hardcoded axis: an explicit Plan app yields Plan.
        let app = isolated_app(&tmp).with_collaboration(CollaborationMode::Plan);
        let db = app.open_database().await.unwrap();
        assert_eq!(
            app.turn_axes(
                &SessionRepository::new(&db),
                &leveler_core::SessionId::new("missing")
            )
            .await
            .unwrap(),
            CollaborationMode::Plan
        );
    }
}
