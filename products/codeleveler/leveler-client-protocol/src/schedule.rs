//! Scheduled-automation management over the client protocol.
//!
//! The schedule store stays the only authority for definitions, occurrences,
//! runs and grants. This module is the structured request/response shape every
//! client (TUI, Web, Desktop) and the agent-facing management path use; it
//! never carries a human-readable command transcript that a client would have
//! to parse back into state.
//!
//! Timestamps cross the wire as RFC3339 strings so a client can render them in
//! the user's local zone without reinterpreting a numeric epoch.

use serde::{Deserialize, Serialize};

/// Which definitions a client wants to see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ScheduleFilter {
    All,
    Enabled,
    Paused,
    Running,
    /// Anything a person must act on: waiting approval, blocked, unknown or
    /// failed in the latest attempt.
    NeedsAttention,
    /// The latest run is `failed`, `unknown` or `blocked`.
    RecentFailure,
}

/// The declared work of a schedule, in wire form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleActionWire {
    Shell {
        command: String,
    },
    Native {
        action: String,
        /// JSON object text; empty means `{}`.
        #[serde(default)]
        input: String,
    },
    Agent {
        goal: String,
    },
    /// A local system notification. It does not run a shell or an agent.
    Notify {
        title: String,
        body: String,
    },
    /// One frozen outbound email. `from` and `provider` may be empty while the
    /// user is choosing a sender; an execution and an unattended grant refuse
    /// that state.
    Email {
        #[serde(default)]
        from: String,
        #[serde(default)]
        provider: String,
        to: String,
        #[serde(default)]
        subject: String,
        #[serde(default)]
        body: String,
    },
    /// Hand one claimed occurrence to a persistent Bot's automation rule.
    /// `automation_revision` binds the occurrence to the exact rule definition
    /// and permission scope the user authorized.
    Bot {
        bot_id: String,
        automation_id: String,
        automation_revision: String,
    },
}

/// The email fields the detail surface shows. Present only for an email
/// action; `needs_account` means the user must choose a sender before the
/// schedule can be authorized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleEmailView {
    pub from: String,
    pub provider: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub needs_account: bool,
    /// The latest run's Sent-mailbox observation, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_state: Option<String>,
    /// `not_verifiable` when no interface can prove final delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_state: Option<String>,
}

/// A trigger rule in the vocabulary a user can actually choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleTriggerWire {
    /// One RFC3339 instant.
    Once { at: String },
    /// A fixed interval in seconds, anchored at `anchor` (default now).
    Every {
        every_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
    },
    /// One local wall-clock time per day.
    Daily {
        /// `HH:MM`
        time: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    /// Local wall-clock time on selected weekdays (`mon`, `mon-fri`, ...).
    Weekly {
        weekdays: String,
        /// `HH:MM`
        time: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    /// Five-field cron expression.
    Cron {
        expression: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
}

/// The complete declaration a create request carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleDraft {
    pub name: String,
    /// Project directory for a project-targeted schedule. Ignored when
    /// `projectless` is true (the schedule targets the no-project runtime).
    #[serde(default)]
    pub workspace: String,
    /// Explicitly target the no-project runtime (supported for actions that
    /// do not require a project workspace).
    #[serde(default)]
    pub projectless: bool,
    pub action: ScheduleActionWire,
    pub trigger: ScheduleTriggerWire,
    /// `continue` (default) or `fresh`.
    #[serde(default)]
    pub session_policy: Option<String>,
    /// `skip-if-running` (default), `queue-one` or `allow-concurrent`.
    #[serde(default)]
    pub overlap: Option<String>,
    /// `request_approval`, `assisted` (default) or `full_access`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// `skip` (default) or `run-once`.
    #[serde(default)]
    pub misfire: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub misfire_grace_secs: Option<u64>,
    /// The user explicitly asked for unattended execution.
    #[serde(default)]
    pub grant_unattended: bool,
    /// The grant also covers actions with external side effects.
    #[serde(default)]
    pub allow_external_side_effects: bool,
}

/// A partial replacement of an existing definition. Every absent field keeps
/// its stored value; an empty `model` clears the model. `expected_revision`
/// on the request is the optimistic-concurrency guard.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SchedulePatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Explicitly switch the projection between project and projectless.
    /// Missing keeps the stored target kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectless: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ScheduleActionWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<ScheduleTriggerWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// `Some("")` clears the model; `None` keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub misfire: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub misfire_grace_secs: Option<u64>,
}

/// One structured management request from a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ScheduleRequest {
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<ScheduleFilter>,
    },
    Show {
        id: String,
    },
    Create {
        draft: ScheduleDraft,
    },
    Update {
        id: String,
        /// The revision the client last observed. A mismatch is refused rather
        /// than overwriting a newer definition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<String>,
        patch: SchedulePatch,
    },
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    RunNow {
        id: String,
    },
    Cancel {
        id: String,
    },
    Remove {
        id: String,
    },
    Runs {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        definition: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    Grant {
        id: String,
        #[serde(default)]
        allow_external_side_effects: bool,
    },
    RevokeGrant {
        id: String,
    },
    /// The background-scheduler picture: OS registration, counts, next slot.
    Status,
    WakeupEnable,
    WakeupDisable,
    WakeupDoctor,
    /// Post one real system notification without creating a schedule, a run,
    /// or moving the next occurrence. `id` uses that reminder's title and body.
    TestNotification {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Ask the OS to show its notification permission prompt. This is a user
    /// action; a dispatch wake never calls it.
    RequestNotificationPermission,
    /// Read the current OS notification permission without prompting.
    NotificationPermission,
    /// Replace a simple shell display-notification with a system reminder.
    /// Refused unless the command matches that exact shape.
    ConvertToNotification {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<String>,
    },
    /// Check whether this machine can send the frozen email now: provider,
    /// automation permission and sender accounts. Handled by the runtime, not
    /// the schedule store; it never creates a definition.
    EmailPreflight {
        #[serde(default)]
        from: String,
        to: String,
        #[serde(default)]
        subject: String,
        #[serde(default)]
        body: String,
        /// Ask the system for Apple Events consent if it is not decided yet.
        /// Only a user surface sets this; a scheduled dispatcher never does.
        #[serde(default)]
        ask_permission: bool,
    },
    /// Choose the sender for an email draft and authorize exactly that
    /// message in one step. The grant covers the new sender and the frozen
    /// recipient, subject and body; it never covers a later edit.
    EmailAuthorize {
        id: String,
        from: String,
        #[serde(default)]
        provider: String,
    },
}

/// Model usage attributed to one run. Missing totals stay missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleUsageView {
    pub requests: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd_micros: u64,
    pub rows_without_cost: u64,
}

/// One run, projected for a user surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleRunView {
    pub id: String,
    pub state: String,
    pub scheduled_for: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    /// Bot action runs only: the Bot automation run this occurrence handed off
    /// to, so a surface can follow the real Bot run state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_outcome: Option<String>,
    /// Email runs: the provider's Sent-mailbox observation. A Sent record is
    /// not a delivery receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_sent_state: Option<String>,
    /// `not_verifiable` when no interface can prove final delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_delivery_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ScheduleUsageView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
}

/// The persisted unattended authorization, as a user surface sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleGrantView {
    pub granted: bool,
    pub external_side_effects: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_at: Option<String>,
    /// Unattended execution is not authorized right now: either no grant was
    /// ever issued, or a stored grant no longer matches the current
    /// definition. The user must authorize before the next scheduled run.
    /// Stays false when [`Self::required`] is false.
    pub requires_regrant: bool,
    /// False for a system reminder: it does not execute a shell or an agent,
    /// so there is nothing to authorize. Payloads written before this field
    /// existed omit it and are treated as requiring a grant.
    #[serde(default = "grant_required_by_default")]
    pub required: bool,
}

fn grant_required_by_default() -> bool {
    true
}

/// The system-notification facts for a reminder. Absent for every other kind.
/// `accepted` means the OS took the registration or the immediate post. It
/// does not mean a person saw the banner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleNotificationView {
    /// `system`: the platform notification center.
    pub channel: String,
    /// `authorized`, `denied`, `not_determined`, `unsupported` or `unknown`.
    pub permission: String,
    /// `os_scheduled`, `runtime_due` or `unavailable`.
    pub delivery: String,
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A shell command that is exactly one display notification and can be
/// replaced, after the user confirms, by a system reminder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ConvertibleNotification {
    pub title: String,
    pub body: String,
}

/// One definition with the facts a list/detail surface needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleView {
    pub id: String,
    pub name: String,
    /// A one-line, user-readable statement of what runs.
    pub description: String,
    pub action_kind: String,
    pub action: ScheduleActionWire,
    /// Project directory, or empty for a projectless target.
    #[serde(default)]
    pub workspace: String,
    /// True when this schedule targets the no-project runtime.
    #[serde(default)]
    pub projectless: bool,
    pub trigger: ScheduleTriggerWire,
    /// The rule in words: `每天 18:00 (Asia/Shanghai)`.
    pub trigger_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub enabled: bool,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<ScheduleRunView>,
    pub needs_attention: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<String>,
    pub session_policy: String,
    pub overlap: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub timeout_secs: u64,
    pub misfire: String,
    pub misfire_grace_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub grant: ScheduleGrantView,
    pub created_at: String,
    /// Changes whenever the definition changes; a client sends it back on
    /// update so a stale editor cannot overwrite a newer definition.
    pub revision: String,
    /// Present only for a system reminder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification: Option<ScheduleNotificationView>,
    /// Present when the stored shell command is a simple display notification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convertible_notification: Option<ConvertibleNotification>,
    /// Present only for an email action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<ScheduleEmailView>,
}

/// The OS wakeup registration as observed, plus what the product can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleWakeupView {
    /// `launchd`, `task-scheduler` or `unsupported`.
    pub backend: String,
    pub supported: bool,
    pub label: String,
    pub registered: bool,
    pub loaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The registration's wake interval, when observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_secs: Option<u64>,
}

/// One recorded dispatch pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleWakeView {
    pub id: i64,
    pub source: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub claimed: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub unknown: usize,
    pub skipped: usize,
    pub missed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The background-scheduler status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleStatusView {
    pub wakeup: ScheduleWakeupView,
    pub definitions: usize,
    pub enabled: usize,
    pub paused: usize,
    pub running: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_occurrence: Option<String>,
    pub overdue_pending: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_os_wake: Option<ScheduleWakeView>,
}

/// One doctor check, in user language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduleCheck {
    pub name: String,
    pub severity: String,
    pub detail: String,
}

/// The structured answer to one [`ScheduleRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleResponse {
    List {
        schedules: Vec<ScheduleView>,
    },
    Show {
        schedule: ScheduleView,
    },
    Runs {
        runs: Vec<ScheduleRunView>,
    },
    Changed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<ScheduleView>,
        message: String,
    },
    Removed {
        id: String,
    },
    Status {
        status: ScheduleStatusView,
    },
    Doctor {
        healthy: bool,
        checks: Vec<ScheduleCheck>,
    },
    Error {
        message: String,
    },
    /// The result of a permission read, a permission request, or a test
    /// notification. None of these write a schedule run.
    Notification {
        permission: String,
        accepted: bool,
        delivery: String,
        identifier: String,
        detail: String,
    },
    /// The observed ability to send this email now. `ready` is the only
    /// positive answer; every problem is listed explicitly.
    EmailPreflight {
        ready: bool,
        provider: String,
        provider_name: String,
        /// `available`, `requires_permission`, `requires_application`,
        /// `requires_configuration`, `unsupported`, `unknown`.
        state: String,
        accounts: Vec<String>,
        problems: Vec<String>,
        detail: String,
    },
}
