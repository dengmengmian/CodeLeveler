//! The engine's unified event taxonomy (plan B2).
//!
//! One enum covers kernel events (lifecycle, model/tool, approvals,
//! verification) and strategy events (plan/orchestrate). Events are
//! adjacently tagged (`{"type": …, "payload": …}`) so the persisted `type`
//! column is queryable without parsing payloads. Replaying an unknown type is
//! a hard error — never silently skipped.
//!
//! ## Projection contract (M2)
//!
//! [`EngineEvent`] is the *canonical* domain fact: persisted (unless
//! [`EngineEvent::is_transient`]) and replayable. Client-facing `RuntimeEvent`
//! (in `leveler-client-protocol`) is a *projection* of it, built by the app
//! layer; UI types never flow back down here (the engine has no dependency on
//! any client crate). Three properties hold:
//!
//! - **persist-before-forward**: a non-transient event is written to the log
//!   before any observer sees it, so a crash never exposes an un-persisted
//!   fact (see `EventLog::append`).
//! - **transient loss is recoverable**: deltas/usage/run-finished markers carry
//!   no replay value; a client that misses them rebuilds authoritative state
//!   from a snapshot.
//! - **data classification** ([`EngineEvent::data_class`]): every event is
//!   either `Projectable` (safe for a future sanitized cloud projection) or
//!   `LocalOnly` (embeds source, model output, tool output, or full context).

use serde::{Deserialize, Serialize};

use leveler_coding_workflow::AgentState;
use leveler_core::{ApprovalId, ClarificationId, TurnId};
use leveler_lifecycle::{TaskOutcome, TurnOutcome};

use crate::EngineError;

/// How a session executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionKind {
    Direct,
    Parallel,
}

impl ExecutionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExecutionKind::Direct => "direct",
            ExecutionKind::Parallel => "parallel",
        }
    }

    pub fn parse(s: &str) -> Result<Self, EngineError> {
        match s {
            // Legacy "orchestrate"/"orchestrated" sessions run as direct.
            "direct" | "orchestrate" | "orchestrated" => Ok(ExecutionKind::Direct),
            "parallel" => Ok(ExecutionKind::Parallel),
            other => Err(EngineError::Corrupt(format!(
                "unknown execution kind `{other}`"
            ))),
        }
    }
}

#[cfg(test)]
mod execution_kind_tests {
    use super::*;

    #[test]
    fn legacy_orchestrate_kind_parses_as_direct() {
        assert_eq!(
            ExecutionKind::parse("orchestrated").unwrap(),
            ExecutionKind::Direct
        );
        assert_eq!(
            ExecutionKind::parse("orchestrate").unwrap(),
            ExecutionKind::Direct
        );
        assert_eq!(ExecutionKind::Direct.as_str(), "direct");
    }
}

/// One turn's provider usage, aggregated from its durable `model_requests`
/// rows.
///
/// This is a projection of the runtime's own ledger, never an accumulation of
/// transient stream events: re-reading it after a reconnect, a resume or a
/// replay yields the same figures. `unmeasured_requests` keeps an absence of
/// provider measurement visible instead of folding it into zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TurnUsage {
    /// Provider calls in this turn, retries included — each is a billed call.
    #[serde(default)]
    pub requests: u32,
    /// Calls whose provider reported no usage at all. They are counted as
    /// requests but contribute no tokens.
    #[serde(default)]
    pub unmeasured_requests: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Subset of `input_tokens`; `None` when no row recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
}

impl TurnUsage {
    /// Aggregate the rows the engine persisted for one turn.
    pub fn from_records(rows: &[leveler_storage::ModelRequestRecord]) -> Self {
        let mut usage = Self::default();
        for row in rows {
            // A provider health probe is runtime diagnostics, never a turn's
            // spend. The turn-scoped query should exclude it already; keeping
            // the rule here makes the projection total.
            if row.kind.is_provider_probe() {
                continue;
            }
            usage.requests = usage.requests.saturating_add(1);
            if row.input_tokens == 0 && row.output_tokens == 0 {
                usage.unmeasured_requests = usage.unmeasured_requests.saturating_add(1);
            }
            usage.input_tokens = usage.input_tokens.saturating_add(row.input_tokens);
            usage.output_tokens = usage.output_tokens.saturating_add(row.output_tokens);
            if let Some(cached) = row.cached_input_tokens {
                usage.cached_input_tokens = Some(
                    usage
                        .cached_input_tokens
                        .unwrap_or(0)
                        .saturating_add(cached),
                );
            }
        }
        usage
    }

    /// `input + output`. Cached input is a slice of `input_tokens`, never an
    /// addition.
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Legacy plan-node status (kept as a plain enum for event replay only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
}

/// What a turn is, matching `turns.kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnKind {
    /// The top-level user goal (goal-mode executor).
    User,
    /// A conversational turn (multimodal content, goal mode off).
    Chat,
    /// Legacy plan-graph node turn (no longer produced).
    Node { node_id: String },
}

impl TurnKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TurnKind::User => "user",
            TurnKind::Chat => "chat",
            TurnKind::Node { .. } => "node",
        }
    }
}

/// Read the terminal verification report, tolerating the field's history.
///
/// Before 2026-09-23 the same field carried the removed host-owned verdict as
/// a bare string (`"not_run"`, `"verified"`, …). That value is not a report and
/// carries no authority now, so it decodes as "no report" and the row still
/// replays. A structured object is parsed strictly: only the legacy string
/// shape is tolerated, so a corrupt report still fails the whole replay.
fn deserialize_verification<'de, D>(
    deserializer: D,
) -> Result<Option<leveler_coding_workflow::VerificationReport>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{self, MapAccess, Visitor};
    use std::fmt;

    struct VerificationField;

    impl<'de> Visitor<'de> for VerificationField {
        type Value = Option<leveler_coding_workflow::VerificationReport>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a verification report or a legacy verification status")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_str<E>(self, _status: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            leveler_coding_workflow::VerificationReport::deserialize(
                de::value::MapAccessDeserializer::new(map),
            )
            .map(Some)
        }
    }

    deserializer.deserialize_any(VerificationField)
}

/// Every event the engine can emit. Kernel events first, then strategy
/// events. Transient events (deltas, usage) are forwarded to observers but
/// never persisted — see [`EngineEvent::is_transient`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum EngineEvent {
    // ── kernel: lifecycle ────────────────────────────────────────────────
    TaskStarted {
        goal: String,
        model: String,
        /// request_approval | assisted | full_access
        mode: String,
        sandbox: bool,
        kind: ExecutionKind,
        /// The durable task identity behind this run. Additive: legacy events
        /// omit it and deserialize as `None` (their task id equals the
        /// session id by the migration-0016 backfill rule).
        #[serde(default)]
        task_id: Option<leveler_core::TaskId>,
    },
    /// A session setting replacement committed together with this log version.
    /// Values remain authoritative in the session row.
    SessionMetadataChanged {
        field: String,
    },
    /// Durable acceptance of logical cancellation; never a task terminal.
    TaskCancelRequested {
        task_id: leveler_core::TaskId,
        turn_id: TurnId,
        boot_id: leveler_core::BootId,
        owner_epoch: leveler_core::OwnerEpoch,
    },
    TurnStarted {
        turn_id: TurnId,
        kind: TurnKind,
    },
    /// The harness has emitted its final assistant response and entered the
    /// generic runtime finalization boundary. The task is still non-terminal:
    /// dependent work and authority resolution may follow.
    FinalizationStarted {
        at: leveler_core::Timestamp,
    },
    /// One named finalization phase began. `phase` is an opaque, stable key
    /// selected by the harness; the engine records lifecycle timing.
    FinalizationPhaseStarted {
        phase: String,
        at: leveler_core::Timestamp,
    },
    /// One finalization phase settled. The paired start/finish records make
    /// post-run latency attributable without putting telemetry on the terminal
    /// critical path.
    FinalizationPhaseFinished {
        phase: String,
        at: leveler_core::Timestamp,
        elapsed_ms: u64,
    },
    TurnFinished {
        turn_id: TurnId,
        /// Explicit terminal status. Legacy events omitted it and deserialize
        /// as `Completed`; new failed/interrupted paths must persist it.
        #[serde(default)]
        outcome: TurnOutcome,
        /// Human-oriented stop text (historically the Debug repr of
        /// [`leveler_lifecycle::StopReason`], or an error message). Kept for
        /// display compatibility; machine consumers use `stop`.
        stop_reason: String,
        /// Typed executor stop reason. `None` on legacy rows and on turns
        /// that ended in an error instead of an executor outcome.
        #[serde(default)]
        stop: Option<leveler_lifecycle::StopReason>,
        /// Model steps this turn started. Renamed from `rounds` on the Rust
        /// side only: the persisted/wire key stays `rounds` so existing rows
        /// and consumers keep decoding.
        #[serde(rename = "rounds")]
        model_steps: u32,
        modified_files: Vec<String>,
        /// The turn's provider usage, aggregated from the `model_requests`
        /// rows committed before this terminal. `None` on legacy rows and when
        /// the ledger could not be read; a missing projection is not a
        /// measured zero.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TurnUsage>,
    },
    TaskFinished {
        outcome: TaskOutcome,
        reason: Option<String>,
        /// Typed executor stop reason for the whole task (raw, not the
        /// product reinterpretation). `None` on legacy rows and on tasks that
        /// ended in cancellation or an engine error.
        #[serde(default)]
        stop: Option<leveler_lifecycle::StopReason>,
        /// The structured provider failure behind a `Failed` outcome, when
        /// there was one. Carried so a client can render a category, a
        /// retryability and a delivery truth without parsing `reason` — the
        /// projection strips it from the public (remote) view like `reason`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<leveler_model::ModelError>,
        /// Completion-contract warnings.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
        /// How far the runtime could verify an accepted completion: the
        /// aggregate verdict plus one record per assessed requirement. Absent
        /// when the task declared no verification obligation, and absent on
        /// every row written before the record existed.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_verification"
        )]
        verification: Option<leveler_coding_workflow::VerificationReport>,
    },

    // ── kernel: model / tools (1:1 from AgentEvent) ──────────────────────
    /// TRANSIENT: discard in-flight deltas before a fresh stream attempt.
    StreamAttemptStarted,
    /// TRANSIENT: streamed assistant text.
    AssistantDelta {
        text: String,
    },
    /// TRANSIENT: a model reasoning segment began (synthesized by the loop at
    /// the segment's first reasoning delta). Presentation opens one mutable
    /// reasoning block on it; nothing durable is created.
    ReasoningStarted,
    /// TRANSIENT: streamed reasoning text.
    ReasoningDelta {
        text: String,
    },
    /// TRANSIENT: the current reasoning segment ended cleanly at the next
    /// non-reasoning output or at message completion. A segment that never
    /// reaches this was interrupted, not completed.
    ReasoningCompleted {
        elapsed_ms: u64,
    },
    /// Durable project-rule delivery audit, emitted once at turn start after
    /// the turn's control context was built. Records selection into the turn's
    /// context, not proof that a provider received or followed the text.
    RuleDelivery {
        audit: leveler_coding_context::RuleDeliveryAudit,
    },
    /// Durable skill-delivery audit, emitted once at turn start. Records which
    /// skills were discoverable, which the user selected, which package bodies
    /// reached the turn context, and why a selection was refused. It is not a
    /// receipt that the model followed a procedure.
    SkillDelivery {
        audit: leveler_skills::SkillDeliveryAudit,
    },
    AssistantMessage {
        text: String,
        /// Displayable reasoning segments the model produced this round, each
        /// with the runtime's measured duration, in production order. Durable
        /// so a reopened transcript can render a completed Thought. This is a
        /// UI/audit projection only: the model context reads reasoning from the
        /// assistant `Message` in the message store, and no protocol encoder or
        /// `RequestProjection` reads this field.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reasoning: Vec<leveler_model::ReasoningSegment>,
    },
    /// Actual admitted execution boundaries, on the turn pump's monotonic clock.
    ToolExecutionTiming {
        clock_id: String,
        call_id: String,
        agent_id: Option<String>,
        started_ms: u64,
        elapsed_ms: u64,
        finished: bool,
    },
    ToolCallStarted {
        call_id: String,
        name: String,
        arguments: String,
        /// True when the call ran in the concurrent read-only batch. Legacy
        /// events omit it (defaults to false → shown as a normal call).
        #[serde(default)]
        parallel: bool,
        /// Risk recorded at execution time. Legacy events omit it; recovery
        /// treats `None` conservatively rather than consulting today's registry.
        #[serde(default)]
        risk: Option<leveler_execution::RiskLevel>,
        /// The delegated agent that made this call, when it was not the
        /// top-level one. Legacy events omit it (parent call).
        #[serde(default)]
        agent_id: Option<String>,
        /// The 1-based model step whose response requested this call — the
        /// real execution-round boundary, so a client can group one response's
        /// calls together even when the round produced no assistant prose.
        /// Legacy events omit it; a reader must then fall back to its old
        /// grouping rather than invent a boundary. Same identity as
        /// [`Self::RuntimeInjection::model_step`] and `TurnFinished.model_steps`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_step: Option<u32>,
    },
    ToolCallFinished {
        call_id: String,
        name: String,
        is_error: bool,
        preview: String,
        /// The delegated agent that made this call (see `ToolCallStarted`).
        #[serde(default)]
        agent_id: Option<String>,
        /// Canonical unified diff of what an edit ACTUALLY changed, produced
        /// by the tool that made it. Absent for every other call, and for an
        /// edit whose location could not be established.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        applied_diff: Option<String>,
        /// Exit code of the process a command call ran, when it exited.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Set when the call's process was cancelled: whether its tree was
        /// confirmed gone. Absent for every call that was not stopped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<leveler_execution::CommandStop>,
    },
    /// Structured outcome of the background task a lifecycle tool observed.
    /// Separate from `ToolCallFinished.is_error`, which reports whether the
    /// tool operation itself failed.
    ToolTaskOutcome {
        call_id: String,
        outcome: leveler_execution::BackgroundTaskOutcome,
        #[serde(default)]
        agent_id: Option<String>,
    },
    /// Images a tool call returned, archived in the runtime's media store.
    ///
    /// The durable record is the content hash, not the bytes: the transcript
    /// already carries the model-visible image in its own message row, and a
    /// client reopens the picture by asking the runtime for this hash.
    ToolCallImages {
        call_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<leveler_model::StoredImageRef>,
        /// Why reported images could not be archived for display. Absent when
        /// every image was stored (or the call had none).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// TRANSIENT: live output chunk from a running command tool call.
    /// `stream` is `stdout` or `stderr`. Never persisted — the call's
    /// finished preview is the durable record.
    ToolCallOutput {
        call_id: String,
        stream: String,
        chunk: String,
    },
    WorkspaceSnapshotCreated {
        call_id: String,
        snapshot: String,
    },
    /// TRANSIENT: token usage for the context gauge.
    ///
    /// `output_tokens` is the provider's total completion count and already
    /// includes `reasoning_tokens`; the window in use is `input + output`.
    TokenUsage {
        input_tokens: u32,
        output_tokens: u32,
        cached_input_tokens: u32,
        /// Provider-reported reasoning tokens (subset of `output_tokens`).
        /// `None` = the provider reported no breakdown.
        #[serde(default)]
        reasoning_tokens: Option<u32>,
    },
    /// TRANSIENT: the accounting of the exact next model request, computed by
    /// the kernel before it is sent. Aggregate token estimates and category
    /// names only — no prompt content. Never persisted; a reconnecting client
    /// gets the latest through its live view, not the event log.
    ContextUsage {
        accounting: leveler_model::ContextAccounting,
    },
    Compacted {
        from: usize,
        to: usize,
    },
    /// Structured durable ledger for one compaction attempt. Local-only
    /// diagnostic fact: it carries no prompt/tool content, only counts,
    /// provenance and measured usage. The user-facing notice stays
    /// [`EngineEvent::Compacted`].
    ContextCompaction {
        ledger: leveler_model::CompactionLedger,
    },
    /// Replay-only: the deleted adaptive-context ladder recorded a climb of
    /// the fold threshold here. Old logs carry these rows; nothing writes one
    /// any more, and the fold threshold no longer moves during a task.
    ContextExpanded {
        from: u32,
        to: u32,
        reason: String,
        crossed_reliable: bool,
    },
    /// A user-originated shell execution (`!command`) started in this
    /// session. Direct host execution: no turn, no model, no tool call.
    /// Persisted so the session's audit trail names every explicit user
    /// side effect.
    UserShellStarted {
        execution_id: leveler_core::UserShellId,
        /// Delivery identity of the command that started this execution, when
        /// it arrived through a `CommandEnvelope`. Persisted so a resumed
        /// runtime can still say which request this execution answers.
        /// Additive: absent on events written before the field existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_command_id: Option<String>,
        command: String,
        cwd: String,
    },
    /// The same user shell execution moved to the background registry.
    /// Persisted so a cold resume can distinguish "backgrounded and then the
    /// runtime died" from a foreground turn that never settled. `task_id` is
    /// the registry link; the output tail is what had been shown before the
    /// transfer.
    UserShellBackgrounded {
        execution_id: leveler_core::UserShellId,
        task_id: String,
        #[serde(default)]
        output_tail: String,
        #[serde(default)]
        output_truncated: bool,
    },
    /// TRANSIENT: live output chunk from a running user shell. `stream` is
    /// `stdout` or `stderr`. Never persisted — clients keep a bounded buffer.
    UserShellOutput {
        execution_id: leveler_core::UserShellId,
        stream: String,
        chunk: String,
    },
    /// A user shell execution ended (`status`: success | failed | cancelled |
    /// unknown — a stop whose process tree could not be confirmed gone).
    /// Persisted alongside its start for audit/recovery.
    UserShellFinished {
        execution_id: leveler_core::UserShellId,
        exit_code: Option<i32>,
        duration_ms: u64,
        status: String,
        /// Bounded output retained for resume. Additive: older payloads
        /// decode with an empty tail.
        #[serde(default)]
        output_tail: String,
        #[serde(default)]
        output_truncated: bool,
        /// The directory holding this execution's complete raw capture
        /// (`stdout.log`, `stderr.log`, `combined.log`) when the copy finished.
        /// Local-sensitive like the output itself. Additive: older payloads
        /// decode it as `None` and keep the bounded tail as their only record.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_output: Option<String>,
    },
    /// A background task was started by a tool call.
    ///
    /// The registry that hosts the task is process state: a crash takes it
    /// with it, and a reconnecting client that only sees the live registry
    /// cannot tell a task that never existed from one that was lost. This row
    /// is the start fact — the call, the task id, the argv and the promised
    /// lifetime — so the snapshot can reconcile it with the durable terminal
    /// record ([`EngineEvent::BackgroundTaskFinished`]) and the boot that owns
    /// the turn. A start is not an outcome: nothing here claims the task
    /// completed, and a start with no finish whose boot is gone reads as lost.
    BackgroundTaskStarted {
        call_id: String,
        task_id: String,
        program: String,
        #[serde(default)]
        args: Vec<String>,
        /// The lifetime the spawn promised (`goal`, `runtime`, `session`,
        /// `persistent`). Kept as a stable key so an older payload decodes.
        #[serde(default)]
        lifetime: String,
    },
    /// A background process task reached a natural exit AFTER the call that
    /// started it already returned.
    ///
    /// The starting call's own `ToolCallFinished` records only that the process
    /// STARTED (no execution status), which is correct — a start is not a
    /// result. This event is the result: durable, tied to the same `call_id`,
    /// and readable after a resume, so a test that outlived its turn by being
    /// moved to the background can still justify `update_goal(complete)`.
    ///
    /// `program`/`args` are the process the registry actually ran, which are the
    /// same argv a `run_command` call names; a reader derives the command label
    /// from them with the one labelling function, and a `shell_command` caller's
    /// own tokens still appear inside them. `is_error` is the task's terminal
    /// verdict: only a natural zero exit is successful. Stopped and unknown
    /// tasks are observable but cannot serve as command verification evidence.
    BackgroundTaskFinished {
        call_id: String,
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal_id: Option<leveler_core::GoalId>,
        program: String,
        #[serde(default)]
        args: Vec<String>,
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Older records only represented a natural exit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<leveler_execution::BackgroundTaskStatus>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        output: String,
        #[serde(default)]
        output_truncated: bool,
        /// The workspace paths this execution's settlement observed changing in
        /// its admitted write scope, relative to the workspace root.
        ///
        /// `None` means the runtime could not establish a change set (no
        /// baseline, a failed diff, or a record written before this field
        /// existed). It is never "no change": `Some([])` is that observation.
        /// The set is an observation window, not per-file attribution — a
        /// concurrent writer can appear in it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modified: Option<Vec<String>>,
    },
    /// The harness started an advisory (tool-free) model call during closeout —
    /// a completeness audit or a compaction summary. Transient UI hint only, so a
    /// status line can name the wait instead of a bare "waiting for model". `kind`
    /// is a stable key (`completeness_audit` / `context_compaction`).
    AdvisoryStarted {
        kind: String,
    },
    /// Heartbeat while a long command tool runs (runtime observability). Carries
    /// the command line, so it is a LocalOnly UI hint — never projected remotely
    /// or persisted. Lets a status line show "运行 cargo test" with a live elapsed.
    CommandProgress {
        label: String,
        elapsed_ms: u64,
    },
    /// TRANSIENT: a model round is about to retry the same request. A live
    /// connectivity hint for a status line — never persisted, never a
    /// transcript item, never an outcome. Emitted by the kernel's retry
    /// controller; presentation only consumes it and must never drive a retry
    /// from it.
    ModelRetrying {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        /// Typed failure that triggered the retry. Transient presentation
        /// data: never persisted, never projected to public events.
        error: leveler_model::ModelError,
    },
    /// The model replaced its structured plan (update_plan tool). Full list,
    /// not a delta; step text derives from the task/model output.
    PlanUpdated {
        steps: Vec<leveler_coding_workflow::PlanStep>,
        /// True when the declaration created the plan.
        ///
        /// Old events omit it. Their only available semantics is the previous
        /// presentation (an update), so they decode as `false` rather than
        /// inventing a creation fact the runtime never recorded.
        #[serde(default)]
        created: bool,
        /// The tool call that carried the declaration; absent on a resume
        /// seed and on every legacy event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    /// Read-only tombstone for retired durable-memory events in old sessions.
    /// Historical payloads do not participate in execution or presentation.
    #[serde(
        skip_serializing,
        alias = "memory_recalled",
        alias = "memory_changed",
        alias = "memory_change_proposed",
        alias = "memory_review_decided",
        alias = "memory_write_started",
        alias = "memory_write_settled"
    )]
    RetiredMemory {},
    /// Host refused update_goal(complete) (process gate). Persisted for UI/resume.
    GoalIntercepted {
        kind: String,
        detail: String,
    },
    /// The harness wrote a message into the model-visible conversation.
    ///
    /// Persisted so a later reader can tell a model-chosen round from a
    /// harness-injected one without re-deriving it from prose. `kind` is a
    /// stable key chosen by the harness; `role` is the role the injected
    /// message carries; `model_step` is the 1-based step it precedes. Never
    /// carries the message text, so it is safe to project.
    RuntimeInjection {
        kind: String,
        role: String,
        model_step: u32,
        /// True when the injection buys a model round that would not
        /// otherwise happen (closeout nudge, provider-response repair).
        #[serde(default)]
        forces_continuation: bool,
    },
    /// Ownership provenance for a child's write scope (`ownership_granted` /
    /// `ownership_denied`). Persisted so an offline audit can tell an
    /// authorized write from a bypass. `detail` carries paths → LocalOnly.
    DelegationStage {
        action: String,
        detail: String,
    },
    /// The closure-boundary review decision (R013-F1): why a required review
    /// ran, was skipped, or could not be launched. Persisted so "no reviewer"
    /// is always explainable from durable history — the silent-swallow failure
    /// mode this replaces left a downgraded task with zero trace.
    ///
    /// `action`: `not_required` | `already_reviewed` | `launching` |
    /// `launch_failed` | `finished_ok` | `finished_incomplete` |
    /// `blocking_finding_open`.
    /// `detail` carries the policy reason or the launch error — never file
    /// contents or secrets.
    ReviewStage {
        required: bool,
        action: String,
        detail: String,
    },
    /// A durable goal checkpoint was cut (long-goal P3). Carries the bounded
    /// payload so clients can render the Recap without a second read — the
    /// `goal_checkpoints` row stays the durable authority (same precedent as
    /// `EvidenceLedgerUpdated` carrying the ledger). Emitted AFTER the row is
    /// persisted, so this event always names a checkpoint that exists.
    GoalCheckpointCreated {
        checkpoint_id: String,
        goal_id: String,
        /// `manual` | `milestone` | `context_compaction` | `interrupted`.
        reason: String,
        /// RFC3339 creation time of the persisted row.
        created_at: String,
        /// Boxed: the full checkpoint snapshot dwarfs every other variant,
        /// and events are moved through channels by value.
        payload: Box<leveler_coding_workflow::GoalCheckpoint>,
    },
    /// Delivery process-evidence ledger snapshot (SoT for resume seed).
    EvidenceLedgerUpdated {
        ledger: leveler_coding_workflow::EvidenceLedger,
    },
    /// A local Coding association between an admitted execution and the
    /// acceptance check registrations in force when dispatch began.
    RegisteredCheckStarted {
        call_id: String,
        fingerprint: String,
        registrations: Vec<String>,
        order: u64,
        mutation_ops: u64,
    },
    /// The workspace mutation versions at one command call's real execution
    /// boundary. Written by the dispatch owner (not inferred later from the
    /// result): a background task keeps running after this row, so its
    /// terminal `BackgroundTaskFinished` supplies the end of the window.
    /// Legacy records lack this row; a run without it cannot claim version
    /// consistency.
    CommandExecutionVersions {
        call_id: String,
        started_mutation_ops: u64,
        returned_mutation_ops: u64,
        /// Attested by this foreground execution. Legacy and background rows omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executed_tests: Option<u64>,
    },
    /// Cross-round progress / closeout ledger (engine continue reads last).
    ProgressUpdated {
        ledger: leveler_coding_workflow::ProgressLedger,
    },
    /// Replay-only: the deleted supervisor's window-control state. Old logs
    /// carry these rows; nothing writes or reads them anymore.
    WindowStateUpdated {
        state: crate::window::WindowState,
    },
    /// Exact messages the next request will use. Unlike the raw transcript,
    /// this includes compaction and transient continuation nudges.
    ContextSnapshot {
        messages: Vec<leveler_model::Message>,
        /// Transcript watermark: how many leading transcript messages this
        /// snapshot supersedes. Restore appends exactly the messages after it
        /// — no suffix-overlap inference. `None` marks a legacy snapshot or
        /// a non-durable sink; restore rebuilds from the transcript rather
        /// than guessing which rows that snapshot covers. Equal to the DB message
        /// ordinal whenever the transcript has no unparsable rows (guaranteed
        /// on the strict resume/continuation paths).
        #[serde(default)]
        through_ordinal: Option<u64>,
    },
    /// A conversation checkpoint retained the event prefix through this
    /// session-local cursor. Later facts remain available to audit and
    /// recovery, but are no longer part of this branch of the conversation.
    CheckpointRestored {
        checkpoint_id: leveler_core::CheckpointId,
        through_sequence: i64,
    },
    SubAgentStarted {
        id: String,
        nickname: String,
        role: String,
        task: String,
        /// Built-in capability contract. `serde(default)` so events written
        /// before Child Profile existed still replay. `None` / empty means
        /// "not recorded", not "no profile".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_role: Option<String>,
        /// Whether this child holds a physically read-only toolset. Absent on
        /// events written before the write bound replaced the capability
        /// taxonomy; `false` is then the floor, never a claim.
        #[serde(default)]
        read_only: bool,
        /// What re-creates this child's activation. `None` on rows written
        /// before children were resumable — such a child cannot be continued.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spec: Option<leveler_coding_workflow::ChildSpawnSpec>,
    },
    /// A child's activation died with its runtime window. The child itself —
    /// its identity, spec and transcript — remains, and a later turn of the
    /// same session either continues it or settles it as lost.
    SubAgentInterrupted {
        id: String,
    },
    /// A new activation of an interrupted child, under the same identity.
    /// `attempt` counts the activations after the first (1 = first resume).
    SubAgentResumed {
        id: String,
        attempt: u32,
    },
    /// A user follow-up opened a new activation of an already-settled child.
    /// Distinct from `SubAgentResumed` (interruption recovery) so the original
    /// delegation is never settled a second time.
    SubAgentFollowupStarted {
        id: String,
    },
    /// Terminal of a follow-up activation. Never settles the original
    /// delegation; it only reports the follow-up turn's own outcome.
    SubAgentFollowupFinished {
        id: String,
        ok: bool,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<leveler_lifecycle::ChildStop>,
    },
    /// Messages a delegated child appended to its own transcript, in order.
    /// With the start's spec this is the child session: what a later window
    /// restores to continue the same child.
    SubAgentTranscriptAppended {
        id: String,
        messages: Vec<leveler_model::Message>,
    },
    /// TRANSIENT: live execution state and cumulative usage for one sub-agent.
    SubAgentProgress {
        id: String,
        active: bool,
        input_tokens: u32,
        output_tokens: u32,
        cached_input_tokens: u32,
    },
    SubAgentFinished {
        id: String,
        nickname: String,
        ok: bool,
        summary: String,
        /// What this child contributed, as counts joined on `source_child`.
        /// A reference, never the finding records — the ledger stays the
        /// authority. `serde(default)` so events written before contribution
        /// tracing existed still replay.
        #[serde(default)]
        contribution: Option<leveler_coding_workflow::ChildResultProjection>,
        /// The harness's four-way reading of the child's result. `None` on
        /// rows written before it was typed, or when no harness spoke for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<leveler_coding_workflow::ChildStatus>,
        /// How the child's activation ended. `None` on rows written before it
        /// was typed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<leveler_lifecycle::ChildStop>,
        /// Which bound fired when `stop` is `budget`. `None` for every other
        /// stop and on rows written before it was typed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<leveler_lifecycle::ChildLimit>,
    },
    /// TRANSIENT: live tool/step for one sub-agent (attributed by `id`).
    SubAgentActivity {
        id: String,
        phase: String,
        tool: String,
        preview: String,
        is_error: bool,
    },
    /// TRANSIENT: the executor's final-text marker; the turn runner replaces
    /// it with [`EngineEvent::TurnFinished`].
    RunFinished {
        text: String,
    },
    /// DURABLE: the text the runtime accepted as this turn's delivery.
    ///
    /// The model's declaration (`update_goal(deliver_answer = true)`) says
    /// which visible text is the answer; this event records the runtime's
    /// resulting delivery decision, with the exact text it published. It is
    /// NOT the task terminal: [`EngineEvent::TaskFinished`] remains the one
    /// authoritative terminal, committed atomically with the goal settlement.
    /// A process that dies in between leaves this fact durable and the task
    /// terminal absent, so recovery can commit that same delivery instead of
    /// driving the model into producing a second answer.
    DeliveryCommitted {
        text: String,
        /// The executor stop that produced the delivery. Recovery uses it to
        /// rebuild the missing turn/task terminals without a model call.
        stop: leveler_lifecycle::StopReason,
        /// Turn facts recorded on the same decision: the number of model
        /// steps the turn started and the files its tools changed.
        #[serde(default)]
        model_steps: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modified_files: Vec<String>,
        /// The accepted verification report used to recover an uncommitted terminal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verification: Option<leveler_coding_workflow::VerificationReport>,
        /// The session transcript boundary (exclusive next ordinal) at which
        /// the accepted answer sits. It binds the delivery to the exact
        /// message prefix instead of comparing answer text; `None` on rows
        /// written before the binding existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript_ordinal: Option<u64>,
    },

    // ── kernel: approvals / clarifications ──────────────────────────────
    ApprovalRequested {
        /// Frozen host-resolved capability/resource projection for audit only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<leveler_coding_grants::GrantRequest>,
        id: ApprovalId,
        /// The call this approval gates, and the agent that made it. Recovery
        /// pairs on both: call ids are local to their agent, so two concurrent
        /// delegated agents can raise the same one. `None` on rows written
        /// before the attribution existed — recovery falls back to the most
        /// recent open call there rather than dropping the marker.
        #[serde(default)]
        call_id: Option<String>,
        #[serde(default)]
        agent_id: Option<String>,
        tool: String,
        summary: String,
        command: Option<String>,
        risk: String,
        /// Stable reason code (`irreversible.*`, `boundary.*`). Additive:
        /// rows written before the field existed have no code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason_code: Option<String>,
    },
    ApprovalResolved {
        id: ApprovalId,
        /// See [`EngineEvent::ApprovalRequested`].
        #[serde(default)]
        call_id: Option<String>,
        #[serde(default)]
        agent_id: Option<String>,
        /// approve | approve_session | deny
        decision: String,
    },
    ClarificationRequested {
        id: ClarificationId,
        question: String,
        options: Vec<String>,
        /// The tool call waiting for this answer. Durable recovery closes
        /// exactly this call; empty on rows written before the request carried
        /// its call identity.
        #[serde(default)]
        call_id: String,
        /// The tool that asked (`request_user_input` / legacy `ask_user`).
        #[serde(default)]
        tool: String,
        /// Structured multi-question payload. Empty means the legacy
        /// single-question `question`/`options` shape.
        #[serde(default)]
        questions: Vec<leveler_execution::ClarificationQuestion>,
    },
    ClarificationAnswered {
        id: ClarificationId,
        answer: String,
        /// Pictures the person attached to the answer, by media-store
        /// identity. Empty for a text-only answer, a skip or any other
        /// terminal. A row that carries pictures but no words is still an
        /// answer.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<leveler_execution::ClarificationImageRef>,
        /// answered | skipped | unattended | timed_out | cancelled — how the
        /// request actually resolved. Only `answered` carries a user reply;
        /// the other variants must never be read as the user speaking.
        #[serde(default)]
        outcome: String,
    },

    /// One acceptance criterion's command-backed evidence.
    /// `status`: met | unmet | unverifiable.
    /// `reject_reason`: optional machine-readable refuse code
    /// (`no_command` / `trivial` / `dangerous` / `cancelled`).
    AcceptanceEvidence {
        id: String,
        description: String,
        required: bool,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reject_reason: Option<String>,
    },

    // ── strategy: plan / orchestrate ─────────────────────────────────────
    PhaseChanged {
        from: AgentState,
        to: AgentState,
    },
    /// Legacy orchestrate event (payload simplified for wire compatibility).
    RequirementReady {
        goal: String,
    },
    ContextReady {
        candidate_files: Vec<String>,
        estimated_tokens: u32,
    },
    /// Legacy orchestrate event.
    PlanReady {
        step_count: u32,
    },
    NodeStarted {
        node_id: String,
        description: String,
    },
    NodeFinished {
        node_id: String,
        status: NodeStatus,
    },

    // ── strategy: parallel worktree candidates ───────────────────────────
    CandidateStarted {
        branch: String,
    },
    CandidateFinished {
        branch: String,
        /// The child engine session that produced this candidate.
        session_id: String,
        verified: bool,
    },
    ReviewStarted {
        lenses: usize,
    },
    ReviewFinding {
        summary: String,
    },
    ReviewFailed {
        lens: String,
        error: String,
    },
    ReviewFinished {
        findings: usize,
        failures: usize,
        blocking: bool,
    },
}

impl EngineEvent {
    /// Transient events are forwarded to observers but never persisted (they
    /// are the overwhelming write volume and carry no replay value).
    /// Which agent emitted this event, for diagnostics.
    ///
    /// `"main"` for the top-level agent; a child's id when the event carries
    /// one. Only tool events are attributed today, which is enough for the
    /// question this exists to answer — under an event-buffer overload the
    /// flood is tool traffic, and "which of the four agents" is the first thing
    /// worth knowing.
    pub fn producer(&self) -> &str {
        match self {
            EngineEvent::ToolExecutionTiming { agent_id, .. }
            | EngineEvent::ToolCallStarted { agent_id, .. }
            | EngineEvent::ToolCallFinished { agent_id, .. }
            | EngineEvent::ToolTaskOutcome { agent_id, .. } => {
                agent_id.as_deref().unwrap_or("main")
            }
            _ => "main",
        }
    }

    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            EngineEvent::StreamAttemptStarted
                | EngineEvent::UserShellOutput { .. }
                | EngineEvent::ToolCallOutput { .. }
                | EngineEvent::AssistantDelta { .. }
                | EngineEvent::ReasoningStarted
                | EngineEvent::ReasoningDelta { .. }
                | EngineEvent::ReasoningCompleted { .. }
                | EngineEvent::TokenUsage { .. }
                | EngineEvent::ContextUsage { .. }
                | EngineEvent::SubAgentProgress { .. }
                | EngineEvent::SubAgentActivity { .. }
                | EngineEvent::RunFinished { .. }
                | EngineEvent::ModelRetrying { .. }
        )
    }

    /// The persisted row: (`type` tag, full tagged JSON payload). The tag is
    /// extracted from the serialization itself so it can never drift from the
    /// serde attribute.
    pub fn to_row(&self) -> Result<(String, String), EngineError> {
        let value = serde_json::to_value(self)?;
        let tag = value
            .get("type")
            .and_then(|t| t.as_str())
            .ok_or_else(|| EngineError::Corrupt("event serialized without a type tag".into()))?
            .to_string();
        Ok((tag, value.to_string()))
    }

    /// Replay a persisted payload. An unknown or malformed event is a hard
    /// error — a resume must never silently drop history.
    pub fn from_payload(payload: &str) -> Result<Self, EngineError> {
        serde_json::from_str(payload)
            .map_err(|e| EngineError::Corrupt(format!("unreplayable event payload: {e}")))
    }

    /// How far this event may travel beyond the local machine. Local execution
    /// keeps everything; a future cloud control-plane projection (M6/M7) may
    /// carry only [`DataClass::Projectable`] events — lifecycle, status, phase,
    /// verifier verdicts, and the approval/clarification control surface a remote
    /// client needs. [`DataClass::LocalOnly`] events embed source code, model output,
    /// tool output, or full conversation context and must never enter a syncable
    /// projection.
    ///
    /// The match is exhaustive on purpose: adding an event forces a deliberate
    /// classification rather than defaulting to "shareable".
    pub fn data_class(&self) -> DataClass {
        use DataClass::{LocalOnly, Projectable};
        match self {
            // Lifecycle, status, counts, ids, verdicts, and the remote-control
            // surface — safe for a sanitized projection.
            EngineEvent::ToolExecutionTiming { .. }
            | EngineEvent::TaskStarted { .. }
            | EngineEvent::TurnStarted { .. }
            | EngineEvent::FinalizationStarted { .. }
            | EngineEvent::FinalizationPhaseStarted { .. }
            | EngineEvent::FinalizationPhaseFinished { .. }
            | EngineEvent::TurnFinished { .. }
            | EngineEvent::TaskFinished { .. }
            | EngineEvent::TokenUsage { .. }
            | EngineEvent::Compacted { .. }
            | EngineEvent::ContextExpanded { .. }
            | EngineEvent::ApprovalRequested { .. }
            | EngineEvent::ApprovalResolved { .. }
            | EngineEvent::ClarificationRequested { .. }
            | EngineEvent::ClarificationAnswered { .. }
            | EngineEvent::AcceptanceEvidence { .. }
            | EngineEvent::PhaseChanged { .. }
            | EngineEvent::ProgressUpdated { .. }
            | EngineEvent::WindowStateUpdated { .. }
            | EngineEvent::ContextReady { .. }
            | EngineEvent::NodeStarted { .. }
            | EngineEvent::NodeFinished { .. }
            | EngineEvent::CandidateStarted { .. }
            | EngineEvent::CandidateFinished { .. }
            | EngineEvent::ReviewStarted { .. }
            | EngineEvent::ReviewFinished { .. } => Projectable,

            // Embeds model output, tool arguments/output, source-bearing
            // evidence, or the full conversation — local machine only.
            EngineEvent::StreamAttemptStarted
            | EngineEvent::ContextUsage { .. }
            | EngineEvent::AssistantDelta { .. }
            | EngineEvent::ReasoningStarted
            | EngineEvent::ReasoningDelta { .. }
            | EngineEvent::ReasoningCompleted { .. }
            | EngineEvent::RuleDelivery { .. }
            | EngineEvent::SkillDelivery { .. }
            | EngineEvent::AssistantMessage { .. }
            | EngineEvent::ToolCallStarted { .. }
            | EngineEvent::ToolCallFinished { .. }
            | EngineEvent::WorkspaceSnapshotCreated { .. }
            | EngineEvent::ContextSnapshot { .. }
            | EngineEvent::CheckpointRestored { .. }
            | EngineEvent::SubAgentStarted { .. }
            | EngineEvent::SubAgentTranscriptAppended { .. }
            | EngineEvent::SubAgentInterrupted { .. }
            | EngineEvent::SubAgentResumed { .. }
            | EngineEvent::SubAgentFollowupStarted { .. }
            | EngineEvent::SubAgentFollowupFinished { .. }
            | EngineEvent::SubAgentProgress { .. }
            | EngineEvent::SubAgentActivity { .. }
            | EngineEvent::SubAgentFinished { .. }
            | EngineEvent::RunFinished { .. }
            | EngineEvent::DeliveryCommitted { .. }
            | EngineEvent::PlanUpdated { .. }
            | EngineEvent::GoalIntercepted { .. }
            | EngineEvent::DelegationStage { .. }
            | EngineEvent::ReviewStage { .. }
            | EngineEvent::EvidenceLedgerUpdated { .. }
            | EngineEvent::RegisteredCheckStarted { .. }
            | EngineEvent::CommandExecutionVersions { .. }
            // Harness round-attribution fact: persisted locally for eval and
            // audit; no remote peer needs it, so it stays local.
            | EngineEvent::RuntimeInjection { .. }
            // Local-only compaction ledger (counts/provenance/usage).
            | EngineEvent::ContextCompaction { .. }
            // Carries the checkpoint payload (paths, plan wording) — local.
            | EngineEvent::GoalCheckpointCreated { .. }
            | EngineEvent::RequirementReady { .. }
            | EngineEvent::PlanReady { .. }
            | EngineEvent::ReviewFinding { .. }
            | EngineEvent::ReviewFailed { .. }
            // Transient local UI hints (may carry command text), never projected.
            | EngineEvent::AdvisoryStarted { .. }
            | EngineEvent::CommandProgress { .. }
            | EngineEvent::ModelRetrying { .. }
            | EngineEvent::RetiredMemory { .. }
            // User shell facts carry the raw command line and its output —
            // local-sensitive by construction.
            | EngineEvent::UserShellStarted { .. }
            | EngineEvent::UserShellBackgrounded { .. }
            | EngineEvent::UserShellOutput { .. }
            | EngineEvent::UserShellFinished { .. }
            // The background task's command line and its terminal verdict —
            // local-sensitive like the call that started it. The start fact
            // is the same shape and the same sensitivity.
            | EngineEvent::BackgroundTaskStarted { .. }
            | EngineEvent::BackgroundTaskFinished { .. }
            // Raw command output — local-sensitive like the user shell's.
            | EngineEvent::ToolCallOutput { .. }
            // A lifecycle tool's structured task outcome carries a local task
            // call identity; keep it with the local tool stream.
            | EngineEvent::ToolTaskOutcome { .. }
            // Image identities point at user-visible content held by this
            // machine; keep them on this machine like the images themselves.
            | EngineEvent::ToolCallImages { .. }
            | EngineEvent::TaskCancelRequested { .. }
            | EngineEvent::SessionMetadataChanged { .. } => LocalOnly,
        }
    }

    /// Build the only event representation allowed to cross a remote/public
    /// boundary. This is an explicit reconstruction, never serialization of
    /// the domain event, so sensitive fields cannot be accidentally retained.
    /// Returning `None` is the deny-by-default path.
    pub fn public_projection(&self) -> Option<PublicEvent> {
        if matches!(self, EngineEvent::ContextCompaction { .. }) {
            return None;
        }
        Some(match self {
            EngineEvent::TaskStarted { sandbox, kind, .. } => PublicEvent::TaskStarted {
                sandbox: *sandbox,
                kind: *kind,
            },
            EngineEvent::TurnStarted { turn_id, kind } => PublicEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: PublicTurnKind::from(kind),
            },
            EngineEvent::FinalizationStarted { at } => PublicEvent::FinalizationStarted { at: *at },
            EngineEvent::FinalizationPhaseStarted { phase, at } => {
                PublicEvent::FinalizationPhaseStarted {
                    phase: phase.clone(),
                    at: *at,
                }
            }
            EngineEvent::FinalizationPhaseFinished {
                phase,
                at,
                elapsed_ms,
            } => PublicEvent::FinalizationPhaseFinished {
                phase: phase.clone(),
                at: *at,
                elapsed_ms: *elapsed_ms,
            },
            EngineEvent::TurnFinished {
                turn_id,
                outcome,
                model_steps,
                modified_files,
                ..
            } => PublicEvent::TurnFinished {
                turn_id: turn_id.clone(),
                outcome: *outcome,
                model_steps: *model_steps,
                modified_file_count: modified_files.len(),
            },
            EngineEvent::TaskFinished { outcome, .. } => PublicEvent::TaskFinished {
                outcome: *outcome,
            },
            EngineEvent::TokenUsage {
                input_tokens,
                output_tokens,
                cached_input_tokens,
                reasoning_tokens,
            } => PublicEvent::TokenUsage {
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                cached_input_tokens: *cached_input_tokens,
                reasoning_tokens: *reasoning_tokens,
            },
            EngineEvent::Compacted { from, to } => PublicEvent::Compacted {
                from: *from,
                to: *to,
            },
            EngineEvent::ContextCompaction { .. } => return None,
            EngineEvent::ApprovalRequested { id, .. } => {
                PublicEvent::ApprovalRequested { id: id.clone() }
            }
            EngineEvent::ApprovalResolved { id, .. } => {
                PublicEvent::ApprovalResolved { id: id.clone() }
            }
            EngineEvent::ClarificationRequested { id, options, .. } => {
                PublicEvent::ClarificationRequested {
                    id: id.clone(),
                    option_count: options.len(),
                }
            }
            EngineEvent::ClarificationAnswered { id, .. } => {
                PublicEvent::ClarificationAnswered { id: id.clone() }
            }
            EngineEvent::AcceptanceEvidence {
                required, status, ..
            } => PublicEvent::AcceptanceEvidence {
                required: *required,
                status: PublicAcceptanceStatus::parse(status)?,
            },
            EngineEvent::PhaseChanged { from, to } => PublicEvent::PhaseChanged {
                from: *from,
                to: *to,
            },
            EngineEvent::ProgressUpdated { ledger } => PublicEvent::TurnProgress {
                closing: ledger.closing,
                no_progress_streak: ledger.no_progress_streak,
            },
            EngineEvent::ContextReady {
                candidate_files,
                estimated_tokens,
            } => PublicEvent::ContextReady {
                candidate_file_count: candidate_files.len(),
                estimated_tokens: *estimated_tokens,
            },
            EngineEvent::NodeStarted { .. } => PublicEvent::NodeStarted,
            EngineEvent::NodeFinished { status, .. } => {
                PublicEvent::NodeFinished { status: *status }
            }
            EngineEvent::CandidateStarted { .. } => PublicEvent::CandidateStarted,
            EngineEvent::CandidateFinished { verified, .. } => PublicEvent::CandidateFinished {
                verified: *verified,
            },
            EngineEvent::ReviewStarted { lenses } => PublicEvent::ReviewStarted { lenses: *lenses },
            EngineEvent::ReviewFinished {
                findings,
                failures,
                blocking,
            } => PublicEvent::ReviewFinished {
                findings: *findings,
                failures: *failures,
                blocking: *blocking,
            },

            EngineEvent::SessionMetadataChanged { .. }
            | EngineEvent::TaskCancelRequested { .. }
            | EngineEvent::StreamAttemptStarted
            | EngineEvent::AssistantDelta { .. }
            | EngineEvent::ReasoningStarted
            | EngineEvent::ReasoningDelta { .. }
            | EngineEvent::ReasoningCompleted { .. }
            | EngineEvent::RuleDelivery { .. }
            | EngineEvent::SkillDelivery { .. }
            | EngineEvent::AssistantMessage { .. }
            | EngineEvent::ToolExecutionTiming { .. }
            | EngineEvent::ToolCallStarted { .. }
            | EngineEvent::ToolCallFinished { .. }
            | EngineEvent::WorkspaceSnapshotCreated { .. }
            | EngineEvent::ContextSnapshot { .. }
            | EngineEvent::SubAgentStarted { .. }
            | EngineEvent::SubAgentTranscriptAppended { .. }
            | EngineEvent::SubAgentInterrupted { .. }
            | EngineEvent::SubAgentResumed { .. }
            | EngineEvent::SubAgentFollowupStarted { .. }
            | EngineEvent::SubAgentFollowupFinished { .. }
            | EngineEvent::SubAgentProgress { .. }
            | EngineEvent::SubAgentActivity { .. }
            | EngineEvent::SubAgentFinished { .. }
            | EngineEvent::RunFinished { .. }
            | EngineEvent::DeliveryCommitted { .. }
            | EngineEvent::PlanUpdated { .. }
            | EngineEvent::GoalIntercepted { .. }
            | EngineEvent::DelegationStage { .. }
            | EngineEvent::ReviewStage { .. }
            | EngineEvent::EvidenceLedgerUpdated { .. }
            | EngineEvent::RegisteredCheckStarted { .. }
            | EngineEvent::CommandExecutionVersions { .. }
            | EngineEvent::RuntimeInjection { .. }
            // Local control state. It says nothing a remote peer needs and
            // deny-by-default is the right answer for it.
            | EngineEvent::WindowStateUpdated { .. }
            | EngineEvent::GoalCheckpointCreated { .. }
            | EngineEvent::RequirementReady { .. }
            | EngineEvent::PlanReady { .. }
            | EngineEvent::ReviewFinding { .. }
            | EngineEvent::ReviewFailed { .. }
            | EngineEvent::AdvisoryStarted { .. }
            | EngineEvent::ContextExpanded { .. }
            | EngineEvent::UserShellStarted { .. }
            | EngineEvent::UserShellBackgrounded { .. }
            | EngineEvent::UserShellOutput { .. }
            | EngineEvent::UserShellFinished { .. }
            | EngineEvent::BackgroundTaskStarted { .. }
            | EngineEvent::BackgroundTaskFinished { .. }
            | EngineEvent::ToolCallOutput { .. }
            | EngineEvent::ToolTaskOutcome { .. }
            | EngineEvent::ToolCallImages { .. }
            | EngineEvent::ModelRetrying { .. }
            | EngineEvent::CommandProgress { .. }
            | EngineEvent::RetiredMemory { .. }
            | EngineEvent::ContextUsage { .. }
            | EngineEvent::CheckpointRestored { .. } => return None,
        })
    }
}

/// Sanitized lifecycle facts allowed to leave the local runtime. It contains
/// no free-form text, paths, commands, prompts, model output, or tool data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum PublicEvent {
    TaskStarted {
        sandbox: bool,
        kind: ExecutionKind,
    },
    TurnStarted {
        turn_id: TurnId,
        kind: PublicTurnKind,
    },
    FinalizationStarted {
        at: leveler_core::Timestamp,
    },
    FinalizationPhaseStarted {
        phase: String,
        at: leveler_core::Timestamp,
    },
    FinalizationPhaseFinished {
        phase: String,
        at: leveler_core::Timestamp,
        elapsed_ms: u64,
    },
    TurnFinished {
        turn_id: TurnId,
        outcome: TurnOutcome,
        /// Model-step count. Wire key stays `rounds` for existing consumers.
        #[serde(rename = "rounds")]
        model_steps: u32,
        modified_file_count: usize,
    },
    TaskFinished {
        outcome: TaskOutcome,
    },
    TokenUsage {
        input_tokens: u32,
        output_tokens: u32,
        cached_input_tokens: u32,
        /// Provider-reported reasoning tokens — a subset of `output_tokens`,
        /// never an addition to it. `None` when the provider reported none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_tokens: Option<u32>,
    },
    Compacted {
        from: usize,
        to: usize,
    },
    ApprovalRequested {
        id: ApprovalId,
    },
    ApprovalResolved {
        id: ApprovalId,
    },
    ClarificationRequested {
        id: ClarificationId,
        option_count: usize,
    },
    ClarificationAnswered {
        id: ClarificationId,
    },
    AcceptanceEvidence {
        required: bool,
        status: PublicAcceptanceStatus,
    },
    PhaseChanged {
        from: AgentState,
        to: AgentState,
    },
    /// Coarse progress counters only (no paths/tool text).
    TurnProgress {
        closing: bool,
        no_progress_streak: u32,
    },
    ContextReady {
        candidate_file_count: usize,
        estimated_tokens: u32,
    },
    NodeStarted,
    NodeFinished {
        status: NodeStatus,
    },
    CandidateStarted,
    CandidateFinished {
        verified: bool,
    },
    ReviewStarted {
        lenses: usize,
    },
    ReviewFinished {
        findings: usize,
        failures: usize,
        blocking: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicTurnKind {
    User,
    Chat,
    Node,
}

impl From<&TurnKind> for PublicTurnKind {
    fn from(value: &TurnKind) -> Self {
        match value {
            TurnKind::User => Self::User,
            TurnKind::Chat => Self::Chat,
            TurnKind::Node { .. } => Self::Node,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicAcceptanceStatus {
    Met,
    Unmet,
    Unverifiable,
}

impl PublicAcceptanceStatus {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "met" => Some(Self::Met),
            "unmet" => Some(Self::Unmet),
            "unverifiable" => Some(Self::Unverifiable),
            _ => None,
        }
    }
}

/// How far an [`EngineEvent`] may travel beyond the local machine — see
/// [`EngineEvent::data_class`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataClass {
    /// Safe for a sanitized cloud/control-plane projection.
    Projectable,
    /// Contains source, model content, tool output, or full context — never
    /// leaves the local machine.
    LocalOnly,
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn executed_tests_survive_command_window_serialization_including_zero() {
        let mut row = serde_json::json!({
            "type": "command_execution_versions",
            "payload": {"call_id":"check", "started_mutation_ops":4, "returned_mutation_ops":4},
        });
        for count in [None, Some(0), Some(12)] {
            if let Some(count) = count {
                row["payload"]["executed_tests"] = serde_json::json!(count);
            }
            let event = EngineEvent::from_payload(&row.to_string()).unwrap();
            assert_eq!(serde_json::to_value(event).unwrap(), row);
        }
    }

    #[test]
    fn legacy_turn_finished_without_outcome_defaults_to_completed() {
        let payload = serde_json::json!({
            "type": "turn_finished",
            "payload": {
                "turn_id": "turn-1",
                "stop_reason": "Completed",
                "rounds": 2,
                "modified_files": []
            }
        });
        let event = EngineEvent::from_payload(&payload.to_string()).unwrap();
        assert!(matches!(
            event,
            EngineEvent::TurnFinished {
                outcome: TurnOutcome::Completed,
                ..
            }
        ));
    }

    /// The bound that stopped a child survives the durable row, and rows
    /// written before it was typed still replay.
    #[test]
    fn a_child_budget_limit_is_durable_and_optional() {
        let event = EngineEvent::SubAgentFinished {
            id: "a1".into(),
            nickname: "Euclid".into(),
            ok: false,
            summary: "stopped".into(),
            contribution: None,
            outcome: None,
            stop: Some(leveler_lifecycle::ChildStop::Budget),
            limit: Some(leveler_lifecycle::ChildLimit::Duration),
        };
        let (_, payload) = event.to_row().unwrap();
        assert!(payload.contains(r#""limit":"duration""#), "{payload}");
        assert!(matches!(
            EngineEvent::from_payload(&payload).unwrap(),
            EngineEvent::SubAgentFinished {
                limit: Some(leveler_lifecycle::ChildLimit::Duration),
                ..
            }
        ));

        let legacy = serde_json::json!({
            "type": "sub_agent_finished",
            "payload": {"id": "a1", "nickname": "Euclid", "ok": false, "summary": "s", "stop": "budget"}
        });
        assert!(matches!(
            EngineEvent::from_payload(&legacy.to_string()).unwrap(),
            EngineEvent::SubAgentFinished { limit: None, .. }
        ));
    }

    #[test]
    fn full_context_and_model_content_are_local_only() {
        // The full conversation, model output, and tool output must never enter
        // a syncable projection.
        assert_eq!(
            EngineEvent::ContextSnapshot {
                messages: vec![],
                through_ordinal: None,
            }
            .data_class(),
            DataClass::LocalOnly
        );
        assert_eq!(
            EngineEvent::AssistantMessage {
                text: "x".into(),
                reasoning: Vec::new()
            }
            .data_class(),
            DataClass::LocalOnly
        );
        assert_eq!(
            EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: "c".into(),
                name: "read".into(),
                is_error: false,
                preview: "source".into(),
                agent_id: None,
                applied_diff: None,
            }
            .data_class(),
            DataClass::LocalOnly
        );
    }

    #[test]
    fn lifecycle_and_control_surface_are_projectable() {
        assert_eq!(
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            }
            .data_class(),
            DataClass::Projectable
        );
        assert_eq!(
            EngineEvent::PhaseChanged {
                from: AgentState::Plan,
                to: AgentState::Execute,
            }
            .data_class(),
            DataClass::Projectable
        );
        assert_eq!(
            EngineEvent::ApprovalRequested {
                grant: None,
                id: leveler_core::ApprovalId::generate(),
                call_id: Some("call-1".into()),
                agent_id: None,
                tool: "run_command".into(),
                summary: "run tests".into(),
                command: Some("cargo test".into()),
                risk: "assisted".into(),
                reason_code: None,
            }
            .data_class(),
            DataClass::Projectable
        );
    }

    #[test]
    fn public_projection_does_not_serialize_sensitive_event_fields() {
        let secret = "LVTEST_PUBLIC_SECRET_DO_NOT_LEAK";
        let events = [
            EngineEvent::TaskStarted {
                goal: secret.into(),
                model: secret.into(),
                mode: secret.into(),
                sandbox: true,
                kind: ExecutionKind::Direct,
                task_id: Some(leveler_core::TaskId::new(secret)),
            },
            EngineEvent::TurnFinished {
                turn_id: TurnId::new("turn-safe"),
                outcome: TurnOutcome::Failed,
                stop_reason: secret.into(),
                model_steps: 2,
                modified_files: vec![secret.into()],
                stop: None,
                usage: None,
            },
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Failed,
                reason: Some(secret.into()),
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            },
            EngineEvent::ApprovalRequested {
                grant: None,
                id: ApprovalId::new("approval-safe"),
                call_id: Some(secret.into()),
                agent_id: Some(secret.into()),
                tool: secret.into(),
                summary: secret.into(),
                command: Some(secret.into()),
                risk: "destructive".into(),
                reason_code: None,
            },
            EngineEvent::ClarificationRequested {
                id: ClarificationId::new("clarification-safe"),
                question: secret.into(),
                options: vec![secret.into()],
                call_id: secret.into(),
                tool: secret.into(),
                questions: Vec::new(),
            },
            EngineEvent::CandidateStarted {
                branch: secret.into(),
            },
        ];

        for event in events {
            let projected = event
                .public_projection()
                .expect("safe event shape should remain projectable");
            let json = serde_json::to_string(&projected).unwrap();
            assert!(!json.contains(secret), "public projection leaked: {json}");
        }
    }

    #[test]
    fn source_and_model_content_have_no_public_projection() {
        for event in [
            EngineEvent::AssistantMessage {
                text: "source".into(),
                reasoning: Vec::new(),
            },
            EngineEvent::ToolCallStarted {
                call_id: "call".into(),
                name: "run_command".into(),
                arguments: "{\"token\":\"secret\"}".into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
            EngineEvent::ContextSnapshot {
                messages: vec![],
                through_ordinal: None,
            },
        ] {
            assert!(event.public_projection().is_none());
        }
    }

    #[test]
    fn transient_events_are_never_persisted_and_carry_no_replay_value() {
        // Losing a transient event must not lose authoritative state — the
        // client rebuilds from a snapshot, and the log never stored it.
        for e in [
            EngineEvent::AssistantDelta { text: "d".into() },
            EngineEvent::ReasoningDelta { text: "r".into() },
            EngineEvent::TokenUsage {
                input_tokens: 1,
                output_tokens: 2,
                cached_input_tokens: 0,
                reasoning_tokens: None,
            },
            EngineEvent::RunFinished { text: "f".into() },
        ] {
            assert!(e.is_transient(), "{e:?} must be transient");
        }
        // Canonical lifecycle events are persisted.
        assert!(
            !EngineEvent::TaskFinished {
                outcome: TaskOutcome::Failed,
                reason: None,
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            }
            .is_transient()
        );
    }

    #[test]
    fn sub_agent_progress_has_a_transient_engine_event_shape() {
        let payload = serde_json::json!({
            "type": "sub_agent_progress",
            "payload": {
                "id": "agent-2",
                "active": true,
                "input_tokens": 2400,
                "output_tokens": 180,
                "cached_input_tokens": 1200
            }
        })
        .to_string();
        let event = EngineEvent::from_payload(&payload);
        assert!(
            event.is_ok(),
            "progress event must have a stable wire shape"
        );
        assert!(event.unwrap().is_transient());
    }

    #[test]
    fn persisted_events_round_trip_through_to_row_and_from_payload() {
        let event = EngineEvent::PhaseChanged {
            from: AgentState::Understand,
            to: AgentState::Localize,
        };
        let (tag, payload) = event.to_row().unwrap();
        assert_eq!(tag, "phase_changed");
        assert_eq!(EngineEvent::from_payload(&payload).unwrap(), event);
    }

    /// A child follow-up activation is its own durable fact: it replays,
    /// never enters a remote projection, and never pretends to be interruption
    /// recovery (`SubAgentResumed`).
    #[test]
    fn child_followup_events_are_persisted_local_only_and_round_trip() {
        let started = EngineEvent::SubAgentFollowupStarted {
            id: "child-1".to_string(),
        };
        let finished = EngineEvent::SubAgentFollowupFinished {
            id: "child-1".to_string(),
            ok: true,
            summary: "continued".to_string(),
            stop: Some(leveler_lifecycle::ChildStop::Completed),
        };
        for event in [started, finished] {
            assert!(!event.is_transient());
            assert_eq!(event.data_class(), DataClass::LocalOnly);
            assert!(event.public_projection().is_none());
            let (tag, payload) = event.to_row().unwrap();
            assert!(tag.starts_with("sub_agent_followup_"));
            assert_eq!(EngineEvent::from_payload(&payload).unwrap(), event);
        }
    }

    /// DelegationStage is a persisted ownership fact whose `detail` carries
    /// file paths — it must replay exactly, never travel beyond the local
    /// machine, and never be dropped as transient.
    #[test]
    fn delegation_stage_is_persisted_local_only_and_round_trips() {
        let event = EngineEvent::DelegationStage {
            action: "ownership_granted".to_string(),
            detail: "agent-1: src/output, src/cmd/dedup.rs".to_string(),
        };
        assert!(!event.is_transient());
        assert_eq!(event.data_class(), DataClass::LocalOnly);
        assert!(event.public_projection().is_none());
        let (tag, payload) = event.to_row().unwrap();
        assert_eq!(tag, "delegation_stage");
        assert_eq!(EngineEvent::from_payload(&payload).unwrap(), event);
    }

    /// The rule-delivery audit is durable local evidence: it replays exactly,
    /// is never transient, and never enters a remote projection because it
    /// names workspace paths and source identities.
    #[test]
    fn rule_delivery_audit_is_persisted_local_only_and_round_trips() {
        let event = EngineEvent::RuleDelivery {
            audit: leveler_coding_context::RuleDeliveryAudit {
                workspace: Some("/workspace/demo".to_string()),
                turn_id: Some("turn-1".to_string()),
                policy: leveler_coding_context::RulePolicyAudit {
                    source: leveler_coding_context::RulePolicySource::ProjectConfig,
                    error: None,
                },
                sources: vec![leveler_coding_context::RuleSourceAudit {
                    source: "AGENTS.md".to_string(),
                    bytes: 21,
                    sha256: Some("a".repeat(64)),
                    status: leveler_coding_context::RuleSourceStatus::Delivered,
                    trust: None,
                }],
                report: leveler_coding_context::RuleDeliveryReport {
                    budget_bytes: 65_536,
                    delivered_sections: vec!["AGENTS.md#rules".to_string()],
                    read_errors: vec![leveler_coding_context::RuleReadError::new(
                        "src/AGENTS.md",
                        leveler_coding_context::RuleReadErrorKind::InvalidUtf8,
                        "invalid UTF-8 at byte 3",
                    )],
                    ..leveler_coding_context::RuleDeliveryReport::default()
                },
            },
        };
        assert!(!event.is_transient());
        assert_eq!(event.data_class(), DataClass::LocalOnly);
        assert!(event.public_projection().is_none());
        let (tag, payload) = event.to_row().unwrap();
        assert_eq!(tag, "rule_delivery");
        assert_eq!(EngineEvent::from_payload(&payload).unwrap(), event);
    }

    /// The skill-delivery audit is durable local evidence: it replays exactly,
    /// is never transient, and never enters a remote projection. Its entries
    /// carry names, provenance, sizes, and stable codes — never a body.
    #[test]
    fn skill_delivery_audit_is_persisted_local_only_and_round_trips() {
        let event = EngineEvent::SkillDelivery {
            audit: leveler_skills::SkillDeliveryAudit {
                surface: leveler_skills::SkillDeliverySurface::Slash,
                discovered: 3,
                index_bytes: 120,
                entries: vec![leveler_skills::SkillDeliveryEntry {
                    name: "deploy".to_string(),
                    requested_as: "/deploy".to_string(),
                    scope: Some(leveler_skills::SkillScope::Project),
                    source: Some(leveler_skills::SkillSource::Native),
                    bytes: 42,
                    failure: Some(leveler_skills::SkillDeliveryFailure::Disabled),
                }],
                injected_bytes: 410,
                blocked: None,
                agent_use: leveler_skills::SkillUseEvidence::NotVerifiable,
            },
        };
        assert!(!event.is_transient());
        assert_eq!(event.data_class(), DataClass::LocalOnly);
        assert!(event.public_projection().is_none());
        let (tag, payload) = event.to_row().unwrap();
        assert_eq!(tag, "skill_delivery");
        assert_eq!(EngineEvent::from_payload(&payload).unwrap(), event);
    }

    #[test]
    fn legacy_tool_started_without_risk_remains_readable_and_unknown() {
        let payload = r#"{"type":"tool_call_started","payload":{"call_id":"c1","name":"read","arguments":"{}"}}"#;
        assert!(matches!(
            EngineEvent::from_payload(payload).unwrap(),
            EngineEvent::ToolCallStarted { risk: None, .. }
        ));
    }

    /// The round identity is durable: a tool call written with its model step
    /// reads back with it, and a pre-round row reads back as `None` (unknown),
    /// never as step 0 — which would fuse every legacy round into one.
    #[test]
    fn tool_started_keeps_its_model_step_and_a_legacy_row_stays_unknown() {
        let event = EngineEvent::ToolCallStarted {
            call_id: "c1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: Some(3),
        };
        let payload = serde_json::to_string(&event).unwrap();
        assert!(matches!(
            EngineEvent::from_payload(&payload).unwrap(),
            EngineEvent::ToolCallStarted {
                model_step: Some(3),
                ..
            }
        ));

        let legacy = r#"{"type":"tool_call_started","payload":{"call_id":"c1","name":"read","arguments":"{}"}}"#;
        assert!(matches!(
            EngineEvent::from_payload(legacy).unwrap(),
            EngineEvent::ToolCallStarted {
                model_step: None,
                ..
            }
        ));
    }
}

#[cfg(test)]
mod retired_memory_compatibility_tests {
    use super::EngineEvent;

    #[test]
    fn old_memory_rows_decode_without_restoring_a_product_interface() {
        for tag in [
            "memory_recalled",
            "memory_changed",
            "memory_change_proposed",
            "memory_review_decided",
            "memory_write_started",
            "memory_write_settled",
        ] {
            let payload =
                serde_json::json!({"type": tag, "payload": {"id": "historical", "count": 1}});
            let event = EngineEvent::from_payload(&payload.to_string()).unwrap();
            assert!(matches!(event, EngineEvent::RetiredMemory {}));
            assert!(
                event.to_row().is_err(),
                "retired events must never be emitted"
            );
            assert!(event.public_projection().is_none());
        }
    }
}

#[cfg(test)]
mod task_outcome_tests {
    use super::*;
    use leveler_execution::BackgroundTaskOutcome;

    #[test]
    fn a_tool_task_outcome_roundtrips_through_the_durable_log() {
        let event = EngineEvent::ToolTaskOutcome {
            call_id: "w1".into(),
            outcome: BackgroundTaskOutcome::Stopped,
            agent_id: None,
        };
        let (ty, payload) = event.to_row().unwrap();
        assert_eq!(ty, "tool_task_outcome");
        assert_eq!(EngineEvent::from_payload(&payload).unwrap(), event);
        assert_eq!(event.data_class(), DataClass::LocalOnly);
        assert!(event.public_projection().is_none());
    }
}

#[cfg(test)]
mod turn_usage_tests {
    use super::TurnUsage;
    use leveler_storage::{ModelCallKind, ModelRequestRecord};

    fn row(
        kind: ModelCallKind,
        input_tokens: u64,
        output_tokens: u64,
        cached_input_tokens: Option<u64>,
    ) -> ModelRequestRecord {
        ModelRequestRecord {
            budget_scope: None,
            estimated_tokens: None,
            id: leveler_core::EventId::generate().into_inner(),
            provider_request_id: None,
            session_id: leveler_core::SessionId::new("s-usage"),
            provider: "deepseek".into(),
            model: "deepseek-v4-flash".into(),
            input_tokens,
            output_tokens,
            cached_input_tokens,
            reasoning_tokens: None,
            projected_input_tokens: None,
            projected_reasoning_tokens: None,
            cost_usd_micros: None,
            agent_id: None,
            finish_reason: Some("stop".into()),
            error_kind: None,
            error_detail: None,
            turn_id: Some("t-usage".into()),
            latency_ms: None,
            attempt_ms: None,
            connect_ms: None,
            ttft_ms: None,
            max_event_gap_ms: None,
            retry_count: 0,
            kind,
            created_at: leveler_core::now(),
            reasoning_effort: None,
        }
    }

    #[test]
    fn booked_usage_sums_each_durable_request_once() {
        let rows = vec![
            row(ModelCallKind::Round, 1_000, 100, Some(900)),
            row(ModelCallKind::Round, 2_000, 200, Some(1_800)),
            row(ModelCallKind::ProviderProbe, 9_999, 9_999, Some(9_999)),
            row(ModelCallKind::Compaction, 0, 0, None),
        ];
        let usage = TurnUsage::from_records(&rows);
        assert_eq!(usage.requests, 3, "a health probe is not session work");
        assert_eq!(usage.unmeasured_requests, 1);
        assert_eq!(usage.input_tokens, 3_000);
        assert_eq!(usage.output_tokens, 300);
        assert_eq!(usage.cached_input_tokens, Some(2_700));
        assert_eq!(usage.total_tokens(), 3_300);
    }

    #[test]
    fn an_absent_cache_measurement_stays_absent() {
        let usage = TurnUsage::from_records(&[row(ModelCallKind::Round, 10, 1, None)]);
        assert_eq!(usage.cached_input_tokens, None);
    }
}

#[cfg(test)]
mod compaction_ledger_event_tests {
    use super::*;

    #[test]
    fn a_compaction_ledger_round_trips_through_the_event_log() {
        let mut ledger = leveler_model::CompactionLedger::new(
            leveler_model::CompactionTrigger::Soft,
            leveler_model::CompactionOutcome::Committed,
        );
        ledger.model_step = Some(7);
        ledger.through_ordinal = Some(98);
        ledger.triggering_request_id = Some("req-trigger".into());
        ledger.compaction_request_id = Some("req-compact".into());
        ledger.model_window_tokens = Some(131_072);
        ledger.reliable_context_tokens = Some(65_536);
        ledger.limits_source = leveler_model::ContextLimitSource::DefaultBoth;
        ledger.hard_capacity_tokens = Some(125_952);
        ledger.soft_threshold_tokens = 65_536;
        ledger.low_water_tokens = Some(39_000);
        ledger.before_tokens_estimated = 67_625;
        ledger.after_tokens_estimated = 38_600;
        ledger.reclaimed_tokens_estimated = 29_025;
        ledger.non_foldable_tokens_estimated = 13_926;
        ledger.summary_tokens_estimated = 1_800;
        ledger.retained_tail_tokens_estimated = 22_311;
        ledger.tool_results_tokens_estimated = 19_814;
        ledger.provider_input_tokens_before = Some(62_966);
        ledger.compaction_input_tokens = Some(28_292);
        ledger.compaction_output_tokens = Some(2_941);
        ledger.compaction_cached_input_tokens = Some(0);
        ledger.compaction_reasoning_tokens = Some(1_018);
        ledger.compaction_latency_ms = Some(19_161);
        ledger.compaction_cost_usd_micros = Some(4_747);

        let event = EngineEvent::ContextCompaction {
            ledger: ledger.clone(),
        };
        let (tag, payload) = event.to_row().unwrap();
        assert_eq!(tag, "context_compaction");
        let decoded = EngineEvent::from_payload(&payload).unwrap();
        assert_eq!(decoded, event);
        assert!(decoded.public_projection().is_none());
        assert_eq!(decoded.data_class(), DataClass::LocalOnly);
    }

    #[test]
    fn legacy_compacted_rows_still_deserialize_unchanged() {
        let legacy = r#"{"type":"compacted","payload":{"from":58,"to":17}}"#;
        assert_eq!(
            EngineEvent::from_payload(legacy).unwrap(),
            EngineEvent::Compacted { from: 58, to: 17 }
        );
    }
}
