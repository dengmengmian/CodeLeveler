//! Coding's canonical GoalCheckpoint builder (long-goal P3).
//!
//! Every trigger — `/recap`, milestone, interruption, context compaction —
//! projects through this module, so a Recap in the TUI, the compaction
//! breadcrumb, and the resume context all present the SAME persisted facts.
//! Nothing here asks the model what the runtime already knows: structured
//! facts come from the event log, the evidence ledger, and whatever bounded
//! workspace metadata the Coding harness captures. The optional semantic
//! wording is applied by the caller on top and can fail without costing the
//! structured checkpoint.
//!
//! Cursor discipline: [`project_goal_checkpoint`] reads the committed
//! `MAX(sequence)` of the session's event log. The CALLER owns making that
//! read safe — every trigger sits behind a durable boundary (the event flush
//! barrier, a committed terminal turn, or the reaper's fenced commit), so
//! the cursor can never point beyond durable EventLog state.

use leveler_coding_workflow::{
    CheckpointChild, CheckpointDecision, CheckpointEvidence, CheckpointExecution,
    CheckpointFindings, CheckpointPlan, CheckpointQuestion, CheckpointReason, CheckpointWindow,
    CheckpointWorkspace, EvidenceLedger, GoalCheckpoint, MAX_EXECUTION_EVIDENCE,
};
use leveler_core::{GoalId, SessionId, TurnId};
use leveler_storage::{
    EventRecord, EventStore, GoalCheckpointRecord, GoalRecord, GoalState, MessageStore,
};

use leveler_engine::{EngineError, EngineEvent, EventEmitter, PortError};

use crate::executor::CompactionCheckpoint;

/// Bounded facts about the Coding workspace at a checkpoint boundary.
#[async_trait::async_trait]
pub trait WorkspaceFacts: Send + Sync {
    async fn capture(&self) -> CheckpointWorkspace;
}

/// Exact identity and event boundary of one goal continuation lineage.
///
/// Callers obtain this from the turn payload. A Chat has no such scope and
/// therefore cannot install, create, or consume a GoalCheckpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalCheckpointScope {
    pub goal_id: GoalId,
    pub root_turn_id: TurnId,
    pub turn_ids: Vec<TurnId>,
}

impl GoalCheckpointScope {
    pub fn new(goal_id: GoalId, root_turn_id: TurnId, mut turn_ids: Vec<TurnId>) -> Self {
        if !turn_ids.iter().any(|id| id == &root_turn_id) {
            turn_ids.push(root_turn_id.clone());
        }
        Self {
            goal_id,
            root_turn_id,
            turn_ids,
        }
    }

    fn contains_event(&self, event: &EventRecord) -> bool {
        event.turn_id.as_deref().is_some_and(|turn_id| {
            self.turn_ids
                .iter()
                .any(|candidate| candidate.as_str() == turn_id)
        })
    }
}

/// Resolve the newest persisted v2 turn lineage for one exact goal.
///
/// This is the only compatibility seam for out-of-band checkpoint triggers
/// such as `/recap` and restart reaping. It never guesses from session text,
/// goal state, or a v1 initiating payload. `None` means no authoritative v2
/// goal identity exists. Malformed lineage references fail closed.
pub async fn latest_goal_checkpoint_scope(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    goal_id: &GoalId,
) -> Result<Option<GoalCheckpointScope>, EngineError> {
    let Some(task_id) = stores.tasks.task_for_session(session_id).await? else {
        return Ok(None);
    };
    let Some(goal) = stores.goals.get(goal_id).await? else {
        return Ok(None);
    };
    if goal.task_id != task_id {
        return Err(EngineError::Corrupt(format!(
            "goal {goal_id} does not belong to session {session_id}"
        )));
    }

    let turns = stores.turns.list_for_session(session_id).await?;
    let mut latest = None;
    for turn in turns.iter().rev() {
        let Some(payload) = turn.payload.as_deref() else {
            continue;
        };
        let version = serde_json::from_str::<serde_json::Value>(payload)
            .ok()
            .and_then(|value| value.get("version")?.as_u64());
        if version != Some(2) {
            continue;
        }
        let decoded = leveler_engine::decode_turn_continuation(payload)?;
        if decoded.goal_id.as_ref() == Some(goal_id) {
            latest = Some((turn, decoded));
            break;
        }
    }
    let Some((latest_turn, decoded)) = latest else {
        return Ok(None);
    };
    // A Chat turn bound by `/goal` is a Goal window: the binder recorded the
    // goal on the running turn, and the pre-upgrade part of that window is
    // the goal's spend. Its payload names the goal, so it is not the "plain
    // chat" this resolver must refuse. The goal's lineage starts at the
    // binding window, not at whatever older chat window it resumed from.
    let mut root_turn_id = if latest_turn.kind == "chat" {
        TurnId::new(latest_turn.id.clone())
    } else {
        decoded
            .root_turn_id
            .unwrap_or_else(|| TurnId::new(latest_turn.id.clone()))
    };
    let mut root = turns
        .iter()
        .find(|turn| turn.id == root_turn_id.as_str())
        .ok_or_else(|| {
            EngineError::Corrupt(format!(
                "goal {goal_id} continuation names missing root {root_turn_id}"
            ))
        })?;
    // What makes a turn this goal's root is that its payload NAMES the goal.
    // A root that predates the goal — a plain Chat window, or a legacy turn
    // with no goal id — means the goal was adopted at `latest_turn` (for
    // example the resume that consumed a pending declaration). That turn is
    // the root; the scope must not claim a pre-goal window as its own.
    let root_goal = root.payload.as_deref().and_then(|payload| {
        serde_json::from_str::<serde_json::Value>(payload)
            .ok()
            .and_then(|value| value.get("version")?.as_u64())
            .filter(|version| *version == 2)
            .and_then(|_| leveler_engine::decode_turn_continuation(payload).ok())
            .and_then(|lineage| lineage.goal_id)
    });
    if let Some(named) = root_goal.as_ref()
        && named != goal_id
    {
        return Err(EngineError::Corrupt(format!(
            "turn {root_turn_id} names goal {named}, not {goal_id}"
        )));
    }
    if root_goal.is_none() && root.id != latest_turn.id {
        root_turn_id = TurnId::new(latest_turn.id.clone());
        root = latest_turn;
    }
    if root.ordinal > latest_turn.ordinal {
        return Err(EngineError::Corrupt(format!(
            "goal {goal_id} continuation root {root_turn_id} is newer than turn {}",
            latest_turn.id
        )));
    }
    if root.kind != "user" && root.kind != "chat" {
        return Err(EngineError::Corrupt(format!(
            "goal {goal_id} continuation root {root_turn_id} has kind {}",
            root.kind
        )));
    }
    if let Some(root_payload) = root.payload.as_deref()
        && root.kind == "user"
    {
        // A v2 user root has already proved the goal identity above. A v1
        // root is the legacy seam: it must at least decode as a real input.
        let root_version = serde_json::from_str::<serde_json::Value>(root_payload)
            .ok()
            .and_then(|value| value.get("version")?.as_u64());
        if root_version != Some(2) {
            leveler_engine::decode_turn_initiating_message(root_payload)?;
        }
    }

    let mut turn_ids = Vec::new();
    for turn in &turns {
        let Some(payload) = turn.payload.as_deref() else {
            continue;
        };
        let version = serde_json::from_str::<serde_json::Value>(payload)
            .ok()
            .and_then(|value| value.get("version")?.as_u64());
        if version != Some(2) {
            continue;
        }
        let turn_lineage = leveler_engine::decode_turn_continuation(payload)?;
        // Kind is not the discriminator: a Chat turn bound by `/goal` is part
        // of this goal's lineage exactly like a Goal turn, and its `goal_id`
        // is what proves it.
        if turn_lineage.goal_id.as_ref() == Some(goal_id)
            && (turn.id == root_turn_id.as_str()
                || turn_lineage.root_turn_id.as_ref() == Some(&root_turn_id))
        {
            turn_ids.push(TurnId::new(turn.id.clone()));
        }
    }
    Ok(Some(GoalCheckpointScope::new(
        goal_id.clone(),
        root_turn_id,
        turn_ids,
    )))
}

/// Resolve the current session's exact Goal checkpoint scope for host actions
/// that do not already carry a goal id.
///
/// Only the latest user/chat turn may identify the active work. A legacy v1
/// turn or a v2 Chat (`goal_id = None`) returns `None`; this deliberately does
/// not walk backward into an older Goal.
pub async fn latest_session_goal_checkpoint_scope(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
) -> Result<Option<GoalCheckpointScope>, EngineError> {
    let turns = stores.turns.list_for_session(session_id).await?;
    let Some(turn) = turns
        .iter()
        .rev()
        .find(|turn| turn.kind == "user" || turn.kind == "chat")
    else {
        return Ok(None);
    };
    let Some(payload) = turn.payload.as_deref() else {
        return Ok(None);
    };
    let version = serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .and_then(|value| value.get("version")?.as_u64());
    if version != Some(2) {
        return Ok(None);
    }
    let decoded = leveler_engine::decode_turn_continuation(payload)?;
    let Some(goal_id) = decoded.goal_id else {
        return Ok(None);
    };
    latest_goal_checkpoint_scope(stores, session_id, &goal_id).await
}

pub(crate) struct CodingCompactionCheckpoint {
    engine: leveler_engine::TaskEngine,
    session_id: SessionId,
    scope: GoalCheckpointScope,
    workspace: Option<std::sync::Arc<dyn WorkspaceFacts>>,
    events: EventEmitter,
}

pub struct CodingCheckpointContext {
    pub engine: leveler_engine::TaskEngine,
    pub workspace: Option<std::sync::Arc<dyn WorkspaceFacts>>,
}

impl CodingCheckpointContext {
    pub fn new(
        engine: leveler_engine::TaskEngine,
        workspace: Option<std::sync::Arc<dyn WorkspaceFacts>>,
    ) -> Self {
        Self { engine, workspace }
    }
}

impl CodingCompactionCheckpoint {
    pub(crate) fn new(
        engine: leveler_engine::TaskEngine,
        session_id: SessionId,
        scope: GoalCheckpointScope,
        workspace: Option<std::sync::Arc<dyn WorkspaceFacts>>,
        events: EventEmitter,
    ) -> Self {
        Self {
            engine,
            session_id,
            scope,
            workspace,
            events,
        }
    }
}

#[async_trait::async_trait]
impl CompactionCheckpoint for CodingCompactionCheckpoint {
    async fn checkpoint_before_compaction(
        &self,
        summary: Option<&str>,
    ) -> Result<Option<String>, PortError> {
        self.events.flush().await.map_err(PortError::Persistence)?;
        let record = create_goal_checkpoint(
            &self.engine,
            &self.session_id,
            &self.scope,
            CheckpointReason::ContextCompaction,
            self.workspace.as_deref(),
            SemanticRecap::briefing(summary),
        )
        .await
        .map_err(|e| PortError::Persistence(e.to_string()))?;
        let Some(record) = record else {
            return Ok(None);
        };
        self.events.emit(checkpoint_created_event(&record));
        Ok(Some(record.payload.context_block()))
    }
}

/// How many settled children / finding refs / changed paths a checkpoint
/// carries at most. Counts stay authoritative when a list is truncated.
const MAX_REFS: usize = 20;

/// The deterministic projection: payload plus the boundary it represents.
#[derive(Debug, Clone)]
pub struct ProjectedCheckpoint {
    pub payload: GoalCheckpoint,
    /// Inclusive committed event boundary of the goal's session.
    /// `0` = no events yet (the delta is the whole log).
    pub event_cursor: i64,
}

/// Project the structured checkpoint facts for `goal` out of authoritative
/// state. Pure reads; nothing is persisted and no model is called.
pub async fn project_goal_checkpoint(
    events: &dyn EventStore,
    messages: &dyn MessageStore,
    goal: &GoalRecord,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    workspace: Option<&dyn WorkspaceFacts>,
) -> Result<ProjectedCheckpoint, EngineError> {
    if goal.id != scope.goal_id {
        return Err(EngineError::Config(format!(
            "checkpoint scope names goal {}, but projection received {}",
            scope.goal_id, goal.id
        )));
    }
    let event_cursor = events.latest_sequence(session_id).await?.unwrap_or(0);
    let transcript_ordinal = messages.load(session_id).await?.len() as u64;

    let ledger = last_ledger(events, session_id, scope).await?;
    let findings = match &ledger {
        Some(ledger) => findings_from(ledger),
        // The ledger could not be read / was never written: explicitly
        // unknown — never zero.
        None => CheckpointFindings::Unknown,
    };
    // The plan the model last declared is authoritative. The evidence ledger's
    // `plan` is a mirror refreshed on side-effect evidence, not on every
    // `update_plan`, so reading the mirror first can resurrect a stale plan
    // (window 2 declared step 4 complete; the checkpoint still said 3/5).
    // Fall back to the mirror only when this lineage has no declaration — it
    // may carry a plan seeded from an earlier turn.
    let plan = match last_plan(events, session_id, scope).await? {
        Some(declared) => CheckpointPlan::from_state(&declared),
        None => ledger
            .as_ref()
            .and_then(|ledger| CheckpointPlan::from_state(&ledger.plan)),
    };

    let payload = GoalCheckpoint {
        objective: goal.objective.clone(),
        lineage_root_turn_id: Some(scope.root_turn_id.as_str().to_string()),
        transcript_ordinal: Some(transcript_ordinal),
        plan,
        findings,
        children: settled_children(events, session_id, scope).await?,
        artifact_refs: Vec::new(),
        workspace: match workspace {
            Some(facts) => facts.capture().await,
            None => CheckpointWorkspace::default(),
        },
        user_amendments: goal.amendments.clone(),
        user_messages: user_messages(messages, session_id, scope, goal).await?,
        decisions: user_decisions(events, session_id, scope).await?,
        execution: execution_evidence(events, session_id, scope).await?,
        last_window: previous_window(events, session_id, scope, goal).await?,
        ..Default::default()
    }
    .bounded();

    Ok(ProjectedCheckpoint {
        payload,
        event_cursor,
    })
}

/// The optional semantic wording a trigger may add on top of the structured
/// facts. Every field is optional and bounded later; absence degrades the
/// wording, never the checkpoint.
#[derive(Debug, Clone, Default)]
pub struct SemanticRecap {
    /// Concise prose summary of the work so far (feeds the context block).
    pub goal_summary: Option<String>,
    /// The 1–2 line presentation; deterministic fallback used when absent.
    pub display_summary: Option<String>,
    /// Next-action wording; the plan's next step stands in when absent.
    pub next_action: Option<String>,
}

impl SemanticRecap {
    /// Wrap a compaction-style briefing paragraph: it becomes the goal
    /// summary only — display stays deterministic.
    pub fn briefing(summary: Option<&str>) -> Option<Self> {
        summary.map(|s| Self {
            goal_summary: Some(s.to_string()),
            ..Default::default()
        })
    }
}

/// Resolve the explicitly named goal, project, and PERSIST a checkpoint. The one
/// creation seam every trigger calls.
///
/// A running goal is accepted; a settled one is accepted only for `Manual`
/// (a user may ask for a recap after the run ended). `semantic_summary`, when
/// present, becomes the payload's goal summary — structured facts never
/// depend on it.
///
/// The caller owns the durable barrier BEFORE this call (event flush /
/// committed terminal / reaper commit), so the captured cursor is
/// committed-only by construction.
/// The runtime's own closing fact for a window that did not end on an accepted
/// model resolution.
///
/// A mechanical stop (`Incomplete`) has no `update_goal` declaration, so
/// [`previous_window`] has no resolution to project. The checkpoint must still
/// carry why the window ended: the next window and the recap need the real
/// reason, not only a plan count.
#[derive(Debug, Clone)]
pub struct CheckpointTerminalFact {
    /// `incomplete` | `interrupted` | ... — the typed terminal outcome.
    pub outcome: String,
    /// The terminal's own reason, when it recorded one.
    pub detail: Option<String>,
}

/// Create a checkpoint with an optional runtime terminal fact.
///
/// [`create_goal_checkpoint`] is the same seam without the terminal fact.
/// Both project the same structured payload; the terminal fact only fills
/// `last_window` when no accepted resolution exists.
pub async fn create_goal_checkpoint_with_terminal(
    engine: &leveler_engine::TaskEngine,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    reason: CheckpointReason,
    workspace: Option<&dyn WorkspaceFacts>,
    semantic: Option<SemanticRecap>,
    terminal: Option<CheckpointTerminalFact>,
) -> Result<Option<GoalCheckpointRecord>, EngineError> {
    create_goal_checkpoint_inner(
        engine, session_id, scope, reason, workspace, semantic, terminal,
    )
    .await
}

pub async fn create_goal_checkpoint(
    engine: &leveler_engine::TaskEngine,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    reason: CheckpointReason,
    workspace: Option<&dyn WorkspaceFacts>,
    semantic: Option<SemanticRecap>,
) -> Result<Option<GoalCheckpointRecord>, EngineError> {
    create_goal_checkpoint_inner(engine, session_id, scope, reason, workspace, semantic, None).await
}

async fn create_goal_checkpoint_inner(
    engine: &leveler_engine::TaskEngine,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    reason: CheckpointReason,
    workspace: Option<&dyn WorkspaceFacts>,
    semantic: Option<SemanticRecap>,
    terminal: Option<CheckpointTerminalFact>,
) -> Result<Option<GoalCheckpointRecord>, EngineError> {
    let stores = &engine.stores;
    let Some(task_id) = stores.tasks.task_for_session(session_id).await? else {
        return Err(EngineError::Config(format!(
            "cannot checkpoint goal {}: session {session_id} has no task",
            scope.goal_id
        )));
    };
    let Some(goal) = stores.goals.get(&scope.goal_id).await? else {
        return Err(EngineError::Config(format!(
            "cannot checkpoint missing goal {}",
            scope.goal_id
        )));
    };
    if goal.task_id != task_id {
        return Err(EngineError::Config(format!(
            "goal {} does not belong to session {session_id}",
            scope.goal_id
        )));
    }
    if goal.state != GoalState::Running && !matches!(reason, CheckpointReason::Manual) {
        return Ok(None);
    }
    let projected = project_goal_checkpoint(
        stores.events.as_ref(),
        stores.messages.as_ref(),
        &goal,
        session_id,
        scope,
        workspace,
    )
    .await?;
    let mut payload = projected.payload;
    // An accepted model resolution is authoritative when one exists. A
    // refused or mechanically stopped window has none, and its real terminal
    // reason must travel with the checkpoint so the next window and the recap
    // do not have to infer it from absence.
    if payload.last_window.is_none()
        && let Some(terminal) = terminal
        && let Some(turn_id) = scope.turn_ids.last()
    {
        payload.last_window = Some(leveler_coding_workflow::CheckpointWindow {
            index: goal.windows_run.saturating_add(1),
            turn_id: turn_id.as_str().to_string(),
            outcome: terminal.outcome,
            summary: terminal.detail,
            runtime_reported: true,
        });
    }
    if let Some(semantic) = semantic {
        payload.goal_summary = semantic.goal_summary;
        payload.display_summary = semantic.display_summary;
        payload.next_action = semantic.next_action;
    }
    let record = engine
        .commit_goal_checkpoint(leveler_storage::NewGoalCheckpoint {
            goal_id: scope.goal_id.clone(),
            session_id: session_id.clone(),
            reason,
            event_cursor: projected.event_cursor,
            payload: payload.bounded(),
        })
        .await?;
    Ok(Some(record))
}

/// The canonical event announcing a persisted checkpoint. Emitted AFTER the
/// row exists, so replay never names a checkpoint that was not stored.
pub fn checkpoint_created_event(record: &GoalCheckpointRecord) -> EngineEvent {
    EngineEvent::GoalCheckpointCreated {
        checkpoint_id: record.id.as_str().to_string(),
        goal_id: record.goal_id.as_str().to_string(),
        reason: record.reason.as_str().to_string(),
        created_at: record.created_at.to_rfc3339(),
        payload: Box::new(record.payload.clone()),
    }
}

/// Continuation context from the latest valid checkpoint: the rendered
/// `[GOAL CHECKPOINT]` block plus EXACTLY the transcript messages after its
/// watermark — never a replay of what the checkpoint already represents.
///
/// `Ok(None)` = no usable checkpoint; the caller keeps the pre-checkpoint
/// full-history path (backward compatibility, and the fail-closed answer to
/// a corrupt/stale/future checkpoint — trust nothing, fall back).
/// The transcript watermark of the checkpoint a resume would continue from,
/// when there is one. A cheap indexed probe: it answers "how far back can the
/// checkpoint path reach" without loading a message, which is what lets a
/// bounded transcript load know it is safe.
///
/// `None` covers every case where the checkpoint path will not fire or its
/// reach is unknown — no task, no goal, no checkpoint, no watermark — and the
/// caller reads that as "impose no bound", never as "bound at zero".
pub async fn resume_prior_from_checkpoint(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    transcript: &leveler_engine::RawTranscript,
) -> Result<Option<Vec<leveler_model::Message>>, EngineError> {
    let Some(checkpoint) = latest_checkpoint_for_scope(stores, session_id, scope).await? else {
        return Ok(None);
    };
    // Cursor sanity: a checkpoint may only reference committed events. A
    // cursor beyond the durable log is corruption — never trusted.
    let latest = stores
        .events
        .latest_sequence(session_id)
        .await?
        .unwrap_or(0);
    if checkpoint.event_cursor > latest {
        tracing::warn!(
            checkpoint = %checkpoint.id,
            cursor = checkpoint.event_cursor,
            latest,
            "checkpoint cursor is beyond the durable event log; falling back to full history"
        );
        return Ok(None);
    }
    let Some(ordinal) = checkpoint.payload.transcript_ordinal else {
        return Ok(None);
    };
    // The delta this checkpoint stands in front of. `None` means the loaded
    // transcript cannot serve it — the watermark is past its end, or a bounded
    // load began after it. Falling back to full history is the safe answer;
    // splicing a shorter delta would silently drop work the checkpoint does
    // not describe.
    let Some(delta) = transcript.slice_from_ordinal(ordinal) else {
        tracing::warn!(
            checkpoint = %checkpoint.id,
            ordinal,
            transcript_offset = transcript.offset(),
            transcript_len = transcript.stored_len(),
            "checkpoint watermark is outside the loaded transcript; falling back"
        );
        return Ok(None);
    };
    let mut prior = Vec::with_capacity(1 + delta.len());
    prior.push(leveler_model::Message::user(
        checkpoint.payload.context_block(),
        leveler_model::TranscriptOrigin::RuntimeNotice {
            notice: leveler_model::RuntimeNoticeKind::ObjectiveSnapshot,
        },
    ));
    prior.extend_from_slice(delta);
    Ok(Some(prior))
}

async fn latest_checkpoint_for_scope(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> Result<Option<GoalCheckpointRecord>, EngineError> {
    Ok(stores
        .goal_checkpoints
        .for_goal(&scope.goal_id)
        .await?
        .into_iter()
        .find(|checkpoint| checkpoint_matches_scope(checkpoint, session_id, scope)))
}

fn checkpoint_matches_scope(
    checkpoint: &GoalCheckpointRecord,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> bool {
    checkpoint.goal_id == scope.goal_id
        && checkpoint.session_id == *session_id
        && checkpoint.payload.lineage_root_turn_id.as_deref() == Some(scope.root_turn_id.as_str())
}

async fn last_ledger(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> Result<Option<EvidenceLedger>, EngineError> {
    let Some(row) = events
        .load_by_types(session_id, &["evidence_ledger_updated"])
        .await?
        .into_iter()
        .rev()
        .find(|row| scope.contains_event(row))
    else {
        return Ok(None);
    };
    match EngineEvent::from_payload(&row.payload)? {
        EngineEvent::EvidenceLedgerUpdated { ledger } => Ok(Some(ledger)),
        _ => Err(EngineError::Corrupt(
            "evidence_ledger_updated row carried a different event".into(),
        )),
    }
}

async fn last_plan(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> Result<Option<leveler_coding_workflow::PlanState>, EngineError> {
    let Some(row) = events
        .load_by_types(session_id, &["plan_updated"])
        .await?
        .into_iter()
        .rev()
        .find(|row| scope.contains_event(row))
    else {
        return Ok(None);
    };
    match EngineEvent::from_payload(&row.payload)? {
        EngineEvent::PlanUpdated { steps, .. } => {
            Ok(Some(leveler_coding_workflow::PlanState { steps }))
        }
        _ => Err(EngineError::Corrupt(
            "plan_updated row carried a different event".into(),
        )),
    }
}

fn findings_from(ledger: &EvidenceLedger) -> CheckpointFindings {
    CheckpointFindings::Known {
        total: ledger.findings.len() as u32,
        refs: ledger
            .findings
            .iter()
            .take(MAX_REFS)
            .map(|f| f.id.clone())
            .collect(),
    }
}

async fn settled_children(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> Result<Vec<CheckpointChild>, EngineError> {
    let rows = events
        .load_by_types(session_id, &["sub_agent_finished"])
        .await?;
    let mut out = Vec::new();
    for row in rows.into_iter().filter(|row| scope.contains_event(row)) {
        if let EngineEvent::SubAgentFinished {
            id,
            nickname,
            ok,
            contribution,
            ..
        } = EngineEvent::from_payload(&row.payload)?
        {
            out.push(CheckpointChild {
                child_id: id,
                nickname,
                completed: ok,
                contribution,
            });
        }
    }
    // Keep the most recent settlements when a long session had many.
    if out.len() > MAX_REFS {
        out.drain(..out.len() - MAX_REFS);
    }
    Ok(out)
}

/// Verbatim person-submitted messages from this lineage, oldest first.
///
/// The transcript origin is the authority: only `UserInput` rows are a person
/// speaking. Harness notices and legacy origin-less rows are not presented as
/// user intent, and a text the structured amendment record already carries is
/// rendered once.
async fn user_messages(
    messages: &dyn MessageStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    goal: &GoalRecord,
) -> Result<Vec<String>, EngineError> {
    let mut out: Vec<String> = Vec::new();
    for turn_id in &scope.turn_ids {
        for payload in messages.load_for_turn(session_id, turn_id).await? {
            let message: leveler_model::Message =
                serde_json::from_str(&payload).map_err(|error| {
                    EngineError::Corrupt(format!(
                        "unreplayable transcript row in turn {turn_id}: {error}"
                    ))
                })?;
            if message.origin != Some(leveler_model::TranscriptOrigin::UserInput) {
                continue;
            }
            let text = message.text_content();
            let text = text.trim();
            if text.is_empty() || text == goal.objective.trim() {
                continue;
            }
            if out.iter().any(|seen| seen == text)
                || goal.amendments.iter().any(|a| a.trim() == text)
            {
                continue;
            }
            out.push(text.to_string());
        }
    }
    Ok(out)
}

/// Decisions a person actually produced, projected from the durable
/// clarification log in event order.
///
/// A pending request and every machine-ended outcome (`unattended`,
/// `timed_out`, `cancelled`) are the ABSENCE of a decision and never appear.
/// The first terminal per request wins, exactly like the durable writer, so a
/// retried client cannot rewrite history.
async fn user_decisions(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> Result<Vec<CheckpointDecision>, EngineError> {
    struct Requested {
        question: String,
        options: Vec<String>,
        questions: Vec<CheckpointQuestion>,
        turn_id: String,
    }

    let mut requested: std::collections::HashMap<String, Requested> =
        std::collections::HashMap::new();
    let mut decisions: Vec<CheckpointDecision> = Vec::new();
    let rows = events
        .load_by_types(
            session_id,
            &["clarification_requested", "clarification_answered"],
        )
        .await?;
    for row in rows {
        match EngineEvent::from_payload(&row.payload)? {
            EngineEvent::ClarificationRequested {
                id,
                question,
                options,
                questions,
                ..
            } => {
                // The request event is what places a decision in this
                // lineage; an answer alone is not enough.
                if !scope.contains_event(&row) {
                    continue;
                }
                requested
                    .entry(id.as_str().to_string())
                    .or_insert(Requested {
                        question,
                        options,
                        questions: questions
                            .into_iter()
                            .map(|question| CheckpointQuestion {
                                header: question.header,
                                question: question.question,
                                options: question.options,
                            })
                            .collect(),
                        turn_id: row.turn_id.clone().unwrap_or_default(),
                    });
            }
            EngineEvent::ClarificationAnswered {
                id,
                answer,
                outcome,
                ..
            } => {
                let Some(request) = requested.get(id.as_str()) else {
                    continue;
                };
                if decisions
                    .iter()
                    .any(|decision| decision.request_id == id.as_str())
                {
                    continue;
                }
                let outcome = match outcome.as_str() {
                    "answered" => "answered",
                    "skipped" => "skipped",
                    // Legacy rows predate the outcome field: a non-empty
                    // reply is an answer, an empty one is the explicit skip
                    // the writer records today.
                    "" if !answer.trim().is_empty() => "answered",
                    "" => "skipped",
                    // The user never spoke: not a decision.
                    _ => continue,
                };
                decisions.push(CheckpointDecision {
                    request_id: id.as_str().to_string(),
                    question: request.question.clone(),
                    options: request.options.clone(),
                    questions: request.questions.clone(),
                    outcome: outcome.to_string(),
                    answer,
                    turn_id: request.turn_id.clone(),
                    settled_at: row.created_at.clone(),
                });
            }
            _ => {}
        }
    }
    Ok(decisions)
}

/// The window this checkpoint closes, projected from the model's accepted
/// `update_goal` declaration in the CURRENT turn.
///
/// The plan cannot carry the boundary by itself: a window that ended while its
/// plan step was still `in_progress` looked, to the next window, exactly like
/// a window that had not started yet, and the real dogfood re-ran a finished
/// read-only investigation. The declaration's status is a typed tool argument
/// and the index comes from the durable window count; the summary is model
/// prose, rendered as unverified. A refused declaration (outstanding children,
/// invalid status, …) never becomes a window outcome.
async fn previous_window(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
    goal: &GoalRecord,
) -> Result<Option<CheckpointWindow>, EngineError> {
    // `scope.turn_ids` is built in durable turn order; the last turn is the
    // window this checkpoint closes. A declaration from an earlier turn
    // belongs to an earlier window and must not take today's index.
    let Some(current_turn) = scope.turn_ids.last() else {
        return Ok(None);
    };
    let rows = events
        .load_by_types(session_id, &["tool_call_started", "tool_call_finished"])
        .await?;
    let mut accepted = std::collections::HashSet::new();
    for row in rows.iter().filter(|row| scope.contains_event(row)) {
        let EngineEvent::ToolCallFinished {
            call_id,
            name,
            is_error: false,
            agent_id,
            ..
        } = EngineEvent::from_payload(&row.payload)?
        else {
            continue;
        };
        if agent_id.is_none() && name == crate::injected_tools::UPDATE_GOAL_TOOL {
            accepted.insert(call_id);
        }
    }
    for row in rows
        .into_iter()
        .rev()
        .filter(|row| scope.contains_event(row))
    {
        if row.turn_id.as_deref() != Some(current_turn.as_str()) {
            continue;
        }
        let EngineEvent::ToolCallStarted {
            call_id,
            name,
            arguments,
            agent_id,
            ..
        } = EngineEvent::from_payload(&row.payload)?
        else {
            continue;
        };
        if agent_id.is_some()
            || name != crate::injected_tools::UPDATE_GOAL_TOOL
            || !accepted.contains(&call_id)
        {
            continue;
        }
        let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&arguments) else {
            continue;
        };
        // Only the declared resolution vocabulary is a window outcome. Any
        // other value would have been refused by the tool gate and is not one.
        let outcome = match arguments.get("status").and_then(|value| value.as_str()) {
            Some("yield") => "yielded",
            Some("complete") => "completed",
            Some("blocked") => "blocked",
            _ => continue,
        };
        let summary = arguments
            .get("summary")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
            .map(str::to_string);
        return Ok(Some(CheckpointWindow {
            index: goal.windows_run.saturating_add(1),
            turn_id: current_turn.as_str().to_string(),
            outcome: outcome.to_string(),
            summary,
            runtime_reported: false,
        }));
    }
    Ok(None)
}

/// Runtime-observed execution outcomes for this lineage: process exits and
/// failures, never model prose and never a successful read.
///
/// Child calls settle through the child projection, and a question's own
/// result is represented by the decision it carries.
async fn execution_evidence(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &GoalCheckpointScope,
) -> Result<Option<CheckpointExecution>, EngineError> {
    use leveler_execution::BackgroundTaskOutcome;
    let rows = events
        .load_by_types(session_id, &["tool_task_outcome", "tool_call_finished"])
        .await?;
    let mut task_outcomes: std::collections::HashMap<String, BackgroundTaskOutcome> =
        std::collections::HashMap::new();
    let mut outcomes: Vec<CheckpointEvidence> = Vec::new();
    for row in rows.into_iter().filter(|row| scope.contains_event(row)) {
        match EngineEvent::from_payload(&row.payload)? {
            EngineEvent::ToolTaskOutcome {
                call_id,
                outcome,
                agent_id,
            } => {
                if agent_id.is_none() {
                    task_outcomes.insert(call_id, outcome);
                }
            }
            EngineEvent::ToolCallFinished {
                call_id,
                name,
                is_error,
                preview,
                agent_id,
                exit_code,
                ..
            } => {
                if agent_id.is_some() || crate::injected_tools::is_user_input_tool(&name) {
                    continue;
                }
                let task_outcome = task_outcomes.remove(&call_id);
                let actionable_task_outcome = matches!(
                    task_outcome,
                    Some(
                        BackgroundTaskOutcome::Failed
                            | BackgroundTaskOutcome::Stopped
                            | BackgroundTaskOutcome::Unknown
                    )
                );
                if !is_error && exit_code.is_none() && !actionable_task_outcome {
                    continue;
                }
                let failed = match task_outcome {
                    Some(outcome) => matches!(
                        outcome,
                        BackgroundTaskOutcome::Failed | BackgroundTaskOutcome::Unknown
                    ),
                    None => is_error,
                };
                outcomes.push(CheckpointEvidence {
                    tool: name,
                    exit_code,
                    failed,
                    detail: preview,
                    turn_id: row.turn_id.clone().unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
    if outcomes.is_empty() {
        return Ok(None);
    }
    let total = outcomes.len() as u32;
    if outcomes.len() > MAX_EXECUTION_EVIDENCE {
        outcomes.drain(..outcomes.len() - MAX_EXECUTION_EVIDENCE);
    }
    Ok(Some(CheckpointExecution {
        total,
        recent: outcomes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_coding_workflow::{FindingKind, FindingRecord};
    use leveler_core::{GoalId, TaskId};
    use leveler_storage::{MemoryEventStore, MemoryMessageStore};

    fn goal() -> GoalRecord {
        GoalRecord {
            id: GoalId::new("g1"),
            task_id: TaskId::new("t1"),
            objective: "port the parser".to_string(),
            state: leveler_storage::GoalState::Running,
            opened_at: leveler_core::now(),
            settled_at: None,
            windows_run: 0,
            acceptance: Vec::new(),
            amendments: Vec::new(),
            user_paused_at: None,
            pause_boundary: None,
        }
    }

    fn scope() -> GoalCheckpointScope {
        GoalCheckpointScope::new(
            GoalId::new("g1"),
            TurnId::new("root"),
            vec![TurnId::new("root")],
        )
    }

    async fn append(events: &MemoryEventStore, session: &SessionId, event: EngineEvent) {
        let (event_type, payload) = event.to_row().unwrap();
        events
            .append(
                session,
                Some(&TurnId::new("root")),
                &event_type,
                &payload,
                leveler_core::now(),
            )
            .await
            .unwrap();
    }

    fn finding(id: &str) -> FindingRecord {
        FindingRecord {
            id: id.to_string(),
            source_child: "c1".to_string(),
            role: "explorer".to_string(),
            kind: FindingKind::Correctness,
            summary: format!("finding {id}"),
            file: None,
            symbol: None,
            details: Default::default(),
        }
    }

    #[tokio::test]
    async fn wait_task_outcomes_drive_checkpoint_failure_without_operation_error() {
        use leveler_execution::BackgroundTaskOutcome as Outcome;
        let events = MemoryEventStore::new();
        let session = SessionId::new("s-wait");
        append(
            &events,
            &session,
            EngineEvent::ToolTaskOutcome {
                call_id: "w1".into(),
                outcome: Outcome::Failed,
                agent_id: None,
            },
        )
        .await;
        append(
            &events,
            &session,
            EngineEvent::ToolCallFinished {
                call_id: "w1".into(),
                name: "wait_task".into(),
                is_error: false,
                preview: "status: exited exit_code: Some(3)".into(),
                agent_id: None,
                applied_diff: None,
                exit_code: Some(3),
                stop: None,
            },
        )
        .await;
        append(
            &events,
            &session,
            EngineEvent::ToolTaskOutcome {
                call_id: "w2".into(),
                outcome: Outcome::Stopped,
                agent_id: None,
            },
        )
        .await;
        append(
            &events,
            &session,
            EngineEvent::ToolCallFinished {
                call_id: "w2".into(),
                name: "wait_task".into(),
                is_error: false,
                preview: "status: killed signal: Some(15)".into(),
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        )
        .await;
        let evidence = execution_evidence(&events, &session, &scope())
            .await
            .unwrap()
            .expect("evidence");
        assert_eq!(evidence.total, 2);
        let w1 = evidence
            .recent
            .iter()
            .find(|e| e.exit_code == Some(3))
            .unwrap();
        assert!(w1.failed, "task failure stays evidence of failure");
        let w2 = evidence
            .recent
            .iter()
            .find(|e| e.exit_code.is_none())
            .unwrap();
        assert!(!w2.failed, "intentional stop is not a failed command");
    }

    /// With no ledger written, findings are UNKNOWN rather than zero.
    #[tokio::test]
    async fn no_ledger_projects_unknown_not_success() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();
        assert_eq!(projected.payload.findings, CheckpointFindings::Unknown);
        assert_eq!(projected.event_cursor, 0, "no events → empty boundary");
        assert_eq!(projected.payload.transcript_ordinal, Some(0));
        assert_eq!(projected.payload.workspace.dirty, None, "no repo → unknown");
    }

    /// The cursor is the committed MAX(sequence) — never invented, never
    /// beyond what the store holds.
    #[tokio::test]
    async fn cursor_is_the_committed_boundary() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        for _ in 0..3 {
            append(
                &events,
                &session,
                EngineEvent::GoalIntercepted {
                    kind: "k".into(),
                    detail: "d".into(),
                },
            )
            .await;
        }
        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();
        assert_eq!(projected.event_cursor, 3);
    }

    /// Truth case D: every recorded finding is counted and referenced. There
    /// is no "open" or "blocking" subset any more — a finding is information.
    #[tokio::test]
    async fn findings_truth_is_preserved() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        let ledger = EvidenceLedger {
            findings: vec![finding("f-1"), finding("f-2"), finding("f-3")],
            ..Default::default()
        };
        append(
            &events,
            &session,
            EngineEvent::EvidenceLedgerUpdated { ledger },
        )
        .await;

        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();
        match projected.payload.findings {
            CheckpointFindings::Known { total, refs } => {
                assert_eq!(total, 3);
                assert_eq!(
                    refs,
                    vec!["f-1".to_string(), "f-2".to_string(), "f-3".to_string()]
                );
            }
            other => panic!("expected known findings, got {other:?}"),
        }
    }

    /// Truth cases E/F: an incomplete child and a completed-no-findings
    /// child project distinctly, straight from the durable settlement facts.
    #[tokio::test]
    async fn child_truth_is_preserved() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        append(
            &events,
            &session,
            EngineEvent::SubAgentFinished {
                id: "c1".into(),
                nickname: "Explorer".into(),
                ok: true,
                summary: "done".into(),
                contribution: Some(leveler_coding_workflow::ChildResultProjection {
                    child_id: "c1".into(),
                    role: "explorer".into(),
                    ..Default::default()
                }),
                outcome: None,
                stop: None,
                limit: None,
            },
        )
        .await;
        append(
            &events,
            &session,
            EngineEvent::SubAgentFinished {
                id: "c2".into(),
                nickname: "Reviewer".into(),
                ok: false,
                summary: "budget exhausted".into(),
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
            },
        )
        .await;

        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();
        let children = &projected.payload.children;
        assert_eq!(children.len(), 2);
        assert!(children[0].completed && children[0].contribution.is_some());
        assert!(
            !children[1].completed && children[1].contribution.is_none(),
            "incomplete-no-result must not read as completed-no-findings"
        );
    }

    /// Plan progress comes from the ledger's plan mirror.
    #[tokio::test]
    async fn plan_progress_is_projected() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        let ledger = EvidenceLedger {
            plan: leveler_coding_workflow::PlanState {
                steps: vec![
                    leveler_coding_workflow::PlanStep {
                        step: "audit".into(),
                        status: "completed".into(),
                        id: None,
                        origin: Default::default(),
                    },
                    leveler_coding_workflow::PlanStep {
                        step: "implement".into(),
                        status: "pending".into(),
                        id: None,
                        origin: Default::default(),
                    },
                ],
            },
            ..Default::default()
        };
        append(
            &events,
            &session,
            EngineEvent::EvidenceLedgerUpdated { ledger },
        )
        .await;
        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();
        let plan = projected.payload.plan.expect("plan projected");
        assert_eq!((plan.completed, plan.total), (1, 2));
        assert_eq!(plan.next_step.as_deref(), Some("implement"));
    }

    /// A newer explicit plan declaration wins over the ledger's plan mirror.
    /// The mirror is refreshed on side-effect evidence, not on `update_plan`;
    /// projecting it over a later `PlanUpdated` made window 3 read the plan
    /// as 3/5 when window 2 had already declared 4/5.
    #[tokio::test]
    async fn newer_declared_plan_wins_over_stale_ledger_mirror() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        let step = |name: &str, status: &str| leveler_coding_workflow::PlanStep {
            step: name.into(),
            status: status.into(),
            id: Some(name.to_string()),
            origin: Default::default(),
        };
        let ledger = EvidenceLedger {
            plan: leveler_coding_workflow::PlanState {
                steps: vec![
                    step("audit", "completed"),
                    step("implement", "in_progress"),
                    step("verify", "pending"),
                ],
            },
            ..Default::default()
        };
        append(
            &events,
            &session,
            EngineEvent::EvidenceLedgerUpdated { ledger },
        )
        .await;
        append(
            &events,
            &session,
            EngineEvent::PlanUpdated {
                steps: vec![
                    step("audit", "completed"),
                    step("implement", "completed"),
                    step("verify", "pending"),
                ],
                created: false,
                call_id: None,
            },
        )
        .await;

        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();
        let plan = projected.payload.plan.expect("plan projected");
        assert_eq!((plan.completed, plan.total), (2, 3));
        assert_eq!(plan.next_step.as_deref(), Some("verify"));
    }

    /// A checkpoint projects only the turns in its continuation lineage. An
    /// older goal in the same session must not donate its plan or evidence.
    #[tokio::test]
    async fn projection_ignores_events_from_a_foreign_lineage() {
        let events = MemoryEventStore::new();
        let messages = MemoryMessageStore::new();
        let session = SessionId::new("s1");
        let foreign = TurnId::new("old-ci-turn");
        let plan = EngineEvent::PlanUpdated {
            steps: vec![leveler_coding_workflow::PlanStep {
                step: "delete failed CI runs".into(),
                status: "pending".into(),
                id: None,
                origin: Default::default(),
            }],
            created: false,
            call_id: None,
        };
        let (event_type, payload) = plan.to_row().unwrap();
        events
            .append(
                &session,
                Some(&foreign),
                &event_type,
                &payload,
                leveler_core::now(),
            )
            .await
            .unwrap();

        let projected =
            project_goal_checkpoint(&events, &messages, &goal(), &session, &scope(), None)
                .await
                .unwrap();

        assert!(projected.payload.plan.is_none());
        assert_eq!(
            projected.payload.lineage_root_turn_id.as_deref(),
            Some("root")
        );
    }
}
