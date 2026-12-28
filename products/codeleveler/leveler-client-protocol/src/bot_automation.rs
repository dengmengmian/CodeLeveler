//! R3 persistent Bot automation wire contract: trigger rules, automation runs
//! and the durable event inbox projection.
//!
//! A Bot automation is a durable, typed rule owned by one Bot. It declares one
//! trigger (an existing schedule rule or a registered event rule) and the
//! instruction the Bot executes when it fires. Execution still runs as an
//! ordinary Runtime session turn; the Bot domain owns only the rule, its run
//! ledger and the projections over real Runtime facts.

use serde::{Deserialize, Serialize};

use leveler_core::SessionId;

use crate::bot::{
    BotExecutionTarget, BotId, BotInteractionKind, BotInteractionState, BotRuntimeState,
};
use crate::bot_work::{BotTaskId, BotTaskState, BotWorkerId, BotWorkerState};
use crate::schedule::ScheduleTriggerWire;

pub const BOT_AUTOMATION_NAME_MAX_CHARS: usize = 80;
pub const BOT_AUTOMATION_DESCRIPTION_MAX_CHARS: usize = 2_000;
pub const BOT_AUTOMATION_PROMPT_MAX_CHARS: usize = 16_000;
pub const BOT_AUTOMATION_TASK_TITLE_MAX_CHARS: usize = 160;
/// Upper bound of automation rules one Bot may own.
pub const BOT_AUTOMATION_MAX_PER_BOT: usize = 32;
/// Cumulative Worker creation bound for one automation run (across its
/// originated task). Prevents serial Worker dispatch from escaping the
/// per-run request/token budget. Not a concurrency limit.
pub const BOT_AUTOMATION_MAX_WORKERS_PER_RUN: usize = 8;

pub const BOT_AUTOMATION_DEFAULT_MAX_DURATION_SECS: u64 = 15 * 60;
pub const BOT_AUTOMATION_MAX_DURATION_SECS: u64 = 24 * 60 * 60;
pub const BOT_AUTOMATION_DEFAULT_MAX_MODEL_REQUESTS: u32 = 40;
pub const BOT_AUTOMATION_MAX_MODEL_REQUESTS: u32 = 400;
pub const BOT_AUTOMATION_DEFAULT_MAX_MODEL_TOKENS: u64 = 1_500_000;
pub const BOT_AUTOMATION_MAX_MODEL_TOKENS: u64 = 50_000_000;

/// Concurrent automation turns one Bot may own. Excess triggers wait in the
/// durable queue instead of starting more model sessions.
pub const BOT_AUTOMATION_MAX_ACTIVE_RUNS_PER_BOT: usize = 2;
/// Durable queue bound for one Bot. A trigger that cannot even be queued is
/// recorded as a failed run (`queue_full`), never silently dropped.
pub const BOT_AUTOMATION_MAX_QUEUED_RUNS_PER_BOT: usize = 8;
/// Durable retry bound for a Run that was definitely refused before admission.
pub const BOT_AUTOMATION_RUN_MAX_ATTEMPTS: u32 = 2;
/// Delay before retrying a run whose submission was definitely refused before
/// admission. The retry keeps the same run and command identity.
pub const BOT_AUTOMATION_RUN_RETRY_BACKOFF_SECS: u64 = 5;
/// Extra observation grace the linked schedule run allows beyond the rule's
/// own execution budget (queue time + settlement), so a healthy queued run is
/// not cancelled by the schedule deadline.
pub const BOT_AUTOMATION_SCHEDULE_GRACE_SECS: u64 = 300;

/// Causal chain bound for event-triggered automations. Every run/event carries
/// the automation chain that caused it; a rule whose id is already in the
/// chain, or a chain at this depth, is suppressed instead of calling a model.
pub const BOT_AUTOMATION_MAX_CHAIN_DEPTH: usize = 4;
/// Minimum spacing between two event-triggered runs of the same rule.
pub const BOT_EVENT_TRIGGER_MIN_INTERVAL_SECS: u64 = 10;
/// Events arriving while the Bot is paused are held; an event older than this
/// is expired on resume instead of executing late.
pub const BOT_EVENT_HELD_MAX_AGE_SECS: i64 = 3_600;

/// Failure backoff for event/schedule triggers of one automation.
pub const BOT_AUTOMATION_FAILURE_BACKOFF_BASE_SECS: u64 = 30;
pub const BOT_AUTOMATION_FAILURE_BACKOFF_MAX_SECS: u64 = 1_800;
/// Durable event-inbox processing attempts before a row is dead-lettered.
pub const BOT_EVENT_MAX_PROCESS_ATTEMPTS: u32 = 5;
/// Default page size for run and event listings.
pub const BOT_AUTOMATION_LIST_LIMIT: u32 = 50;
pub const BOT_AUTOMATION_LIST_MAX_LIMIT: u32 = 200;

/// Stable persistent automation-rule identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct BotAutomationId(String);

impl BotAutomationId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn generate() -> Self {
        Self(format!("bauto_{}", leveler_core::ids::new_uuid_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BotAutomationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for BotAutomationId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BotAutomationId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Stable persistent automation-run identity. One trigger yields at most one
/// run under its deterministic `source_key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct BotAutomationRunId(String);

impl BotAutomationRunId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn generate() -> Self {
        Self(format!("brun_{}", leveler_core::ids::new_uuid_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BotAutomationRunId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for BotAutomationRunId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BotAutomationRunId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Registered Bot-domain event kinds an automation rule may subscribe to.
///
/// This is a closed set of internally produced event facts; external webhook
/// or connector payloads are not part of R3 and cannot reach a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotEventKind {
    /// A persistent Worker reached a settled state.
    WorkerTerminal,
    /// A Worker's turn is waiting on a human approval or clarification.
    WorkerWaitingUser,
    /// A BotTask changed business state.
    TaskStateChanged,
    /// A Bot approval or clarification was resolved.
    InteractionResolved,
    /// An automation run reached a terminal state.
    AutomationRunTerminal,
}

impl BotEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkerTerminal => "worker_terminal",
            Self::WorkerWaitingUser => "worker_waiting_user",
            Self::TaskStateChanged => "task_state_changed",
            Self::InteractionResolved => "interaction_resolved",
            Self::AutomationRunTerminal => "automation_run_terminal",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "worker_terminal" => Some(Self::WorkerTerminal),
            "worker_waiting_user" => Some(Self::WorkerWaitingUser),
            "task_state_changed" => Some(Self::TaskStateChanged),
            "interaction_resolved" => Some(Self::InteractionResolved),
            "automation_run_terminal" => Some(Self::AutomationRunTerminal),
            _ => None,
        }
    }
}

/// Typed filter for one event kind. Empty state filters match any value of
/// that kind; a filter on an unrelated kind is rejected at validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotEventRule {
    pub kinds: Vec<BotEventKind>,
    #[serde(default)]
    pub task_states: Vec<BotTaskState>,
    #[serde(default)]
    pub worker_states: Vec<BotWorkerState>,
    #[serde(default)]
    pub interaction_kinds: Vec<BotInteractionKind>,
    #[serde(default)]
    pub interaction_states: Vec<BotInteractionState>,
}

/// What fires an automation rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotAutomationTrigger {
    /// Reuse the existing schedule store for time rules and occurrences.
    Schedule { trigger: ScheduleTriggerWire },
    /// Subscribe to registered Bot-domain event facts.
    Event { rule: BotEventRule },
}

/// Per-run execution budget. A mechanical stop, never a task budget: the
/// host cancels the run's Runtime turn when one of these limits is reached
/// and records `budget_exhausted` with the real Runtime terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationBudget {
    #[serde(default = "default_max_duration")]
    pub max_duration_secs: u64,
    #[serde(default = "default_max_requests")]
    pub max_model_requests: u32,
    #[serde(default = "default_max_tokens")]
    pub max_model_tokens: u64,
}

fn default_max_duration() -> u64 {
    BOT_AUTOMATION_DEFAULT_MAX_DURATION_SECS
}

fn default_max_requests() -> u32 {
    BOT_AUTOMATION_DEFAULT_MAX_MODEL_REQUESTS
}

fn default_max_tokens() -> u64 {
    BOT_AUTOMATION_DEFAULT_MAX_MODEL_TOKENS
}

impl Default for BotAutomationBudget {
    fn default() -> Self {
        Self {
            max_duration_secs: BOT_AUTOMATION_DEFAULT_MAX_DURATION_SECS,
            max_model_requests: BOT_AUTOMATION_DEFAULT_MAX_MODEL_REQUESTS,
            max_model_tokens: BOT_AUTOMATION_DEFAULT_MAX_MODEL_TOKENS,
        }
    }
}

/// Request payload to create one automation rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationCreate {
    /// Bot configuration the user reviewed before confirming. If supplied,
    /// reject a stale scope before making any changes to the schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bot_version: Option<u64>,
    /// Explicit fixed execution target confirmed by the user. Never derived
    /// from or changed by the Bot's mutable default project.
    pub target: BotExecutionTarget,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub trigger: BotAutomationTrigger,
    /// Instruction delivered to the Bot's proactive turn.
    pub prompt: String,
    /// Task title used when the run creates a BotTask. Defaults to `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    /// Whether a run creates a BotTask in `Planned` state. Defaults to true.
    #[serde(default = "default_true")]
    pub create_task: bool,
    #[serde(default)]
    pub budget: BotAutomationBudget,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Explicit user authorization for unattended schedule execution. A
    /// schedule trigger refuses creation without it; event rules require the
    /// rule's explicit configuration instead.
    #[serde(default)]
    pub grant_unattended: bool,
    /// Whether the unattended grant also covers actions with external side
    /// effects. A Bot turn can use tools, so the host requires this together
    /// with `grant_unattended`.
    #[serde(default)]
    pub allow_external_side_effects: bool,
}

fn default_true() -> bool {
    true
}

/// Partial replacement of a rule under the observed version. Absent fields
/// keep their stored value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationUpdate {
    /// Bot configuration the user reviewed before confirming. If supplied,
    /// reject a stale scope before making any changes to the schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bot_version: Option<u64>,
    /// A rule's execution target is immutable. Sending a value is rejected
    /// instead of silently ignored; delete/recreate with a fresh grant to
    /// intentionally retarget a rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<BotExecutionTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<BotAutomationTrigger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_task: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BotAutomationBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Re-issue the unattended grant for the updated definition in the same
    /// command. Necessary when an action change invalidated the old grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_unattended: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_external_side_effects: Option<bool>,
}

/// How one run was triggered. The source participates in the deterministic
/// idempotency key and is audited; it never grants authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotAutomationSource {
    Manual,
    Schedule {
        schedule_id: String,
        occurrence_id: String,
        schedule_run_id: String,
    },
    Event {
        event_id: String,
    },
}

/// What the host is asked to record when a trigger is submitted. A trusted
/// local caller chooses `Manual`; the schedule dispatcher names the claimed
/// occurrence. A mismatch with the rule's own trigger is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotAutomationTriggerInput {
    #[default]
    Manual,
    Schedule {
        schedule_id: String,
        occurrence_id: String,
        schedule_run_id: String,
    },
}

/// Lifecycle of one automation run. Every state is derived from durable run
/// rows plus real Runtime facts; `Completed` is an execution terminal, never
/// proof that the business BotTask is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotAutomationRunState {
    /// Trigger recorded; waiting for a concurrency slot.
    Queued,
    /// Waiting while the owning Bot is paused.
    Paused,
    /// The Runtime owns a live turn for this run.
    Running,
    /// The live turn is waiting on a human approval.
    WaitingApproval,
    /// The live turn is waiting on a human clarification.
    WaitingClarification,
    /// The run's own turn succeeded but attributed Workers are still running
    /// under this run's budget and ownership. Terminal only after they settle.
    WaitingWorkers,
    /// The Runtime terminal recorded success.
    Completed,
    /// The Runtime terminal recorded failure/blocked/incomplete, or the host
    /// stopped the run for its budget/queue bounds.
    Failed,
    /// Cancelled by a trusted local user or a definite pre-admission refusal.
    Cancelled,
    /// Host/process interruption; the outcome cannot be assumed.
    Interrupted,
    /// The outcome could not be attributed; never treated as success.
    Unknown,
}

impl BotAutomationRunState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Paused => "paused",
            Self::Running => "running",
            Self::WaitingApproval => "waiting_approval",
            Self::WaitingClarification => "waiting_clarification",
            Self::WaitingWorkers => "waiting_workers",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "paused" => Some(Self::Paused),
            "running" => Some(Self::Running),
            "waiting_approval" => Some(Self::WaitingApproval),
            "waiting_clarification" => Some(Self::WaitingClarification),
            "waiting_workers" => Some(Self::WaitingWorkers),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "interrupted" => Some(Self::Interrupted),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// The run has a Runtime session that may still be executing.
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Running
                | Self::WaitingApproval
                | Self::WaitingClarification
                | Self::WaitingWorkers
        )
    }

    /// Not yet delivered to the Runtime (counts toward the queue).
    pub const fn is_queued(self) -> bool {
        matches!(self, Self::Queued | Self::Paused)
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted | Self::Unknown
        )
    }
}

/// Model usage attributed to one run (session totals minus its baseline).
///
/// Provider-reported token sums never include `estimated_tokens`: that field
/// carries Runtime admission estimates for rows whose provider reported no
/// usage, so a missing measurement is visible and still contributes to a token
/// cap. `unknown_requests` counts interrupted in-flight attempts whose final
/// usage could not be recorded; they are not part of `requests` and their
/// tokens are unknown, never zero.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationUsage {
    pub requests: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub estimated_tokens: u64,
    #[serde(default)]
    pub unmeasured_requests: u64,
    #[serde(default)]
    pub unknown_requests: u64,
}

/// One durable projection of a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationView {
    pub id: BotAutomationId,
    pub bot_id: BotId,
    /// Fixed target this rule executes in (project or projectless).
    pub target: BotExecutionTarget,
    pub name: String,
    pub description: String,
    pub trigger: BotAutomationTrigger,
    /// One readable line describing the trigger in the user's locale-neutral
    /// terms.
    pub trigger_text: String,
    pub prompt: String,
    pub task_title: String,
    pub create_task: bool,
    pub budget: BotAutomationBudget,
    /// The user's enabled toggle.
    pub enabled: bool,
    /// Derived effective state: `active`, `disabled`, `paused` (Bot paused),
    /// `archived`, `needs_grant` or `backoff`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    /// Whether the linked schedule's unattended grant currently authorizes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_valid: Option<bool>,
    /// Stable hash of the rule's execution declaration and permission scope.
    pub revision: String,
    pub failure_streak: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<Box<BotAutomationRunView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    pub active_runs: u32,
    pub queued_runs: u32,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

/// One projected run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationRunView {
    pub id: BotAutomationRunId,
    pub bot_id: BotId,
    pub automation_id: BotAutomationId,
    pub automation_name: String,
    /// Fixed target snapshot captured when the run was created.
    pub target: BotExecutionTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<BotTaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Runtime store that owns the run session, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_source: Option<String>,
    pub state: BotAutomationRunState,
    pub source: BotAutomationSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_detail: Option<String>,
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub pending_count: u32,
    pub runtime_state: BotRuntimeState,
    pub cancel_requested: bool,
    pub chain_depth: u32,
    pub budget: BotAutomationBudget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<BotAutomationUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// One durable event-inbox row, projected for audit and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAutomationEventView {
    pub id: String,
    pub bot_id: BotId,
    pub kind: BotEventKind,
    pub source: String,
    /// `pending`, `held`, `processed`, `suppressed`, `failed` or `expired`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<BotTaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<BotWorkerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<BotAutomationRunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_automation_id: Option<BotAutomationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_run_id: Option<String>,
    pub chain_depth: u32,
    pub matched_runs: u32,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    pub created_at: String,
    pub updated_at: String,
}
