//! Model-facing adapters over the scheduled-automation management API.
//!
//! Two tools, because the risk is genuinely two facts: `schedule_inspect`
//! only reads the store, while `schedule_manage` changes definitions that will
//! run later without a person present. Folding them into one `action=`-shaped
//! tool would force one static risk level to lie about the other half.
//!
//! The store stays the only authority. These adapters translate the model's
//! structured arguments into the same `ScheduleRequest` every other client
//! sends, and render the authoritative response. They do not keep a list, do
//! not decide when a schedule fires, and do not run the scheduler: `run_now`
//! asks a scoped `leveler schedule dispatch` invocation to claim exactly its
//! slot and follow that run to a terminal fact, exactly as an explicit client
//! request does.

use std::sync::Arc;

use async_trait::async_trait;
use leveler_client_protocol::schedule::{
    ScheduleActionWire, ScheduleCheck, ScheduleDraft, ScheduleFilter, ScheduleGrantView,
    SchedulePatch, ScheduleRequest, ScheduleResponse, ScheduleRunView, ScheduleStatusView,
    ScheduleTriggerWire, ScheduleView,
};
use leveler_execution::RiskLevel;
use leveler_project::Layout;
use leveler_schedule::{
    NewSessionWakeup, ScheduleId, ScheduleManager, ScheduleStore, SessionWakeup,
};
use leveler_tools::{Tool, ToolContext, ToolError, ToolOutput};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

/// Starts a dispatcher for one explicit run-now occurrence.
///
/// The occurrence id is the scope: a run-now request must not let a generic
/// pass execute another schedule's overdue slot, and the dispatcher follows
/// this run until it has a terminal fact. Injected rather than constructed
/// here so a test can observe the request without spawning a process, and so
/// the composition root remains the one place that knows which executable this
/// host runs.
pub(crate) type DispatchTrigger = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// The production trigger: this binary's scoped follow dispatcher.
pub(crate) fn dispatch_trigger(layout: &Layout) -> DispatchTrigger {
    let executable = std::env::current_exe()
        .map_err(|error| format!("could not resolve the leveler executable: {error}"));
    let home = layout.home().root().to_path_buf();
    let config_dir = layout.config_dir.clone();
    Arc::new(move |occurrence: &str| {
        let executable = executable.clone()?;
        start_dispatch(&executable, &home, &config_dir, occurrence)
    })
}

/// One short-lived dispatcher for an explicit run-now slot, started detached.
///
/// It claims exactly `occurrence`, delivers the action once, and follows the
/// existing run to its terminal settlement. Its output is discarded because a
/// run's observed outcome belongs to the schedule store, never to an
/// unobserved pipe.
fn start_dispatch(
    executable: &std::path::Path,
    home: &std::path::Path,
    config_dir: &std::path::Path,
    occurrence: &str,
) -> Result<(), String> {
    tokio::process::Command::new(executable)
        .arg("schedule")
        .arg("dispatch")
        .arg("--source")
        .arg("manual")
        .arg("--occurrence")
        .arg(occurrence)
        .arg("--follow")
        .arg("--home")
        .arg(home)
        .arg("--config-dir")
        .arg(config_dir)
        .arg("--json")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_child| ())
        .map_err(|error| format!("could not start `leveler schedule dispatch`: {error}"))
}

// ── schedule_inspect ────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum InspectAction {
    /// Every definition this user owns.
    List,
    /// One definition with its grant, next slot and last run.
    Show,
    /// Run history, newest first.
    Runs,
    /// Background-scheduler picture: OS registration, counts, next slot.
    Status,
    /// Why background scheduling is or is not healthy on this machine.
    Doctor,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum FilterInput {
    All,
    Enabled,
    Paused,
    Running,
    NeedsAttention,
    RecentFailure,
}

impl From<FilterInput> for ScheduleFilter {
    fn from(filter: FilterInput) -> Self {
        match filter {
            FilterInput::All => Self::All,
            FilterInput::Enabled => Self::Enabled,
            FilterInput::Paused => Self::Paused,
            FilterInput::Running => Self::Running,
            FilterInput::NeedsAttention => Self::NeedsAttention,
            FilterInput::RecentFailure => Self::RecentFailure,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectInput {
    /// What to read.
    action: InspectAction,
    /// Definition id; required by `show`.
    #[serde(default)]
    id: Option<String>,
    /// Which definitions `list` returns (default `all`).
    #[serde(default)]
    filter: Option<FilterInput>,
    /// Restrict `runs` to one definition.
    #[serde(default)]
    definition: Option<String>,
    /// Maximum runs returned (default 50, max 500).
    #[serde(default)]
    limit: Option<u32>,
}

pub(crate) struct ScheduleInspectTool {
    manager: Arc<ScheduleManager>,
}

impl ScheduleInspectTool {
    pub(crate) fn new(manager: Arc<ScheduleManager>) -> Self {
        Self { manager }
    }
}

#[async_trait]
impl Tool for ScheduleInspectTool {
    fn name(&self) -> &str {
        "schedule_inspect"
    }

    fn description(&self) -> &str {
        "Read the user's scheduled automations: definitions, the next time each one \
         will run, the last result, run history, and whether OS background wakeup is \
         registered and healthy. Read-only. Use `schedule_manage` to create, edit, \
         pause, run or remove one. A `show` result carries the `revision` that an \
         update must send back, so read before changing anything."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        leveler_tools::tools::schema_of::<InspectInput>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    fn supports_parallel(&self) -> bool {
        true
    }

    fn replay_is_side_effect_free(&self) -> bool {
        true
    }

    fn recovery_is_skippable(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        _context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: InspectInput = leveler_tools::tools::parse_input(self.name(), input)?;
        let request = match input.action {
            InspectAction::List => ScheduleRequest::List {
                filter: input.filter.map(Into::into),
            },
            InspectAction::Show => ScheduleRequest::Show {
                id: require_id(self.name(), "show", input.id)?,
            },
            InspectAction::Runs => ScheduleRequest::Runs {
                definition: input.definition,
                limit: input.limit,
            },
            InspectAction::Status => ScheduleRequest::Status,
            InspectAction::Doctor => ScheduleRequest::WakeupDoctor,
        };
        let response = tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                return Ok(ToolOutput::error("schedule inspection cancelled"));
            }
            response = self.manager.handle(request) => response,
        };
        Ok(render_response(response))
    }
}

// ── session_schedule ────────────────────────────────────────────────────────

/// What to do with a session-scoped wakeup.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SessionScheduleAction {
    Create,
    List,
    Pause,
    Resume,
    Cancel,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SessionScheduleInput {
    action: SessionScheduleAction,
    /// Wakeup id from `create` or `list`; required by `pause`, `resume` and `cancel`.
    #[serde(default)]
    id: Option<String>,
    /// `create`: short display name (defaults to "scheduled wakeup").
    #[serde(default)]
    name: Option<String>,
    /// `create`: instruction for the new turn triggered on this conversation's
    /// model. State what to check and what to report back here.
    #[serde(default)]
    prompt: Option<String>,
    /// `create`: fixed interval in whole seconds, at least 1.
    #[serde(default)]
    interval_secs: Option<u64>,
    /// `create`: optional lifetime in seconds from now (at most one year).
    /// Expired wakeups never fire again and cannot be resumed.
    #[serde(default)]
    expires_in_secs: Option<u64>,
    /// `create`: optional absolute expiry as an RFC3339 instant; mutually
    /// exclusive with `expires_in_secs`.
    #[serde(default)]
    expires_at: Option<String>,
}

pub(crate) struct SessionScheduleTool {
    store: Arc<ScheduleStore>,
    notify: Arc<tokio::sync::Notify>,
}

impl SessionScheduleTool {
    pub(crate) fn new(store: Arc<ScheduleStore>, notify: Arc<tokio::sync::Notify>) -> Self {
        Self { store, notify }
    }

    async fn run(
        &self,
        session_id: &leveler_client_protocol::SessionId,
        input: SessionScheduleInput,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<ToolOutput, ToolError> {
        validate_session_action_fields(self.name(), &input)?;
        let output = match input.action {
            SessionScheduleAction::Create => {
                let prompt = require_session_field("create", "prompt", input.prompt)?;
                let interval_secs = input.interval_secs.ok_or_else(|| {
                    invalid(
                        self.name(),
                        "`create` requires `interval_secs` (whole seconds, at least 1)",
                    )
                })?;
                if interval_secs == 0
                    || interval_secs > leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS
                {
                    return Err(invalid(
                        self.name(),
                        format!(
                            "`interval_secs` must be between 1 and {} seconds (one year)",
                            leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS
                        ),
                    ));
                }
                let expires_at = match (input.expires_in_secs, input.expires_at) {
                    (Some(_), Some(_)) => {
                        return Err(invalid(
                            self.name(),
                            "`create` accepts either `expires_in_secs` or `expires_at`, not both",
                        ));
                    }
                    (Some(secs), None) => {
                        if secs == 0 {
                            return Err(invalid(
                                self.name(),
                                "`expires_in_secs` must be at least 1",
                            ));
                        }
                        if secs > leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS {
                            return Err(invalid(
                                self.name(),
                                format!(
                                    "`expires_in_secs` may not exceed {} seconds (one year)",
                                    leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS
                                ),
                            ));
                        }
                        let duration = chrono::Duration::seconds(secs as i64);
                        Some(now + duration)
                    }
                    (None, Some(raw)) => {
                        let raw = raw.trim();
                        let parsed = chrono::DateTime::parse_from_rfc3339(raw)
                            .map(|value| value.with_timezone(&chrono::Utc))
                            .map_err(|error| {
                                invalid(
                                    self.name(),
                                    format!(
                                        "`expires_at` must be an RFC3339 instant such as \
                                         2030-01-01T00:00:00Z: {error}"
                                    ),
                                )
                            })?;
                        if parsed.signed_duration_since(now).num_seconds()
                            > leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS as i64
                        {
                            return Err(invalid(
                                self.name(),
                                format!(
                                    "`expires_at` may not be more than {} seconds (one year) \
                                     from now",
                                    leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS
                                ),
                            ));
                        }
                        Some(parsed)
                    }
                    (None, None) => None,
                };
                let name = input.name.unwrap_or_else(|| "scheduled wakeup".to_string());
                let created = match self
                    .store
                    .create_session_wakeup(NewSessionWakeup {
                        session_id: session_id.clone(),
                        name,
                        prompt,
                        interval_secs,
                        expires_at,
                    })
                    .await
                {
                    Ok(created) => created,
                    Err(error) => {
                        return Ok(ToolOutput::error(format!(
                            "session schedule request failed: {error}"
                        )));
                    }
                };
                self.notify.notify_one();
                let view = session_wakeup_json(&created, now);
                ToolOutput::ok(format!(
                    "created: {}\n{}",
                    created.id,
                    render_session_wakeup(&created, now)
                ))
                .with_metadata(serde_json::json!({
                    "kind": "changed",
                    "schedule": view,
                }))
            }
            SessionScheduleAction::List => {
                let wakes = match self.store.session_wakeups(session_id).await {
                    Ok(wakes) => wakes,
                    Err(error) => {
                        return Ok(ToolOutput::error(format!(
                            "session schedule request failed: {error}"
                        )));
                    }
                };
                let views: Vec<serde_json::Value> = wakes
                    .iter()
                    .map(|wake| session_wakeup_json(wake, now))
                    .collect();
                let mut content = format!("schedules: {}\n", wakes.len());
                if wakes.is_empty() {
                    content.push_str("(no session schedules)\n");
                }
                for wake in &wakes {
                    content.push_str(&format!(
                        "- id={} name={} status={} interval_secs={} next_run_at={} \
                         expires_at={} pending={} trigger_count={}\n  prompt: {}\n",
                        wake.id,
                        wake.name,
                        wake.status(now).as_str(),
                        wake.interval_secs,
                        rfc3339(wake.next_run_at),
                        wake.expires_at
                            .map(rfc3339)
                            .unwrap_or_else(|| "none".into()),
                        wake.pending_since.is_some(),
                        wake.trigger_count,
                        wake.prompt.replace('\n', " "),
                    ));
                }
                ToolOutput::ok(content).with_metadata(serde_json::json!({
                    "kind": "list",
                    "schedules": views,
                }))
            }
            SessionScheduleAction::Pause => {
                let id = require_session_id(self.name(), "pause", input.id)?;
                match self.store.pause_session_wakeup(session_id, &id).await {
                    Ok(Some(wake)) => {
                        self.notify.notify_one();
                        let view = session_wakeup_json(&wake, now);
                        ToolOutput::ok(format!(
                            "paused: {}\n{}",
                            wake.id,
                            render_session_wakeup(&wake, now)
                        ))
                        .with_metadata(serde_json::json!({
                            "kind": "changed",
                            "schedule": view,
                        }))
                    }
                    Ok(None) => ToolOutput::error(format!(
                        "session wakeup {id} was not found in this conversation"
                    )),
                    Err(error) => {
                        ToolOutput::error(format!("session schedule request failed: {error}"))
                    }
                }
            }
            SessionScheduleAction::Resume => {
                let id = require_session_id(self.name(), "resume", input.id)?;
                match self.store.resume_session_wakeup(session_id, &id, now).await {
                    Ok(wake) => {
                        self.notify.notify_one();
                        let view = session_wakeup_json(&wake, now);
                        ToolOutput::ok(format!(
                            "resumed: {}\n{}",
                            wake.id,
                            render_session_wakeup(&wake, now)
                        ))
                        .with_metadata(serde_json::json!({
                            "kind": "changed",
                            "schedule": view,
                        }))
                    }
                    Err(leveler_schedule::ScheduleError::NotFound(_)) => ToolOutput::error(
                        format!("session wakeup {id} was not found in this conversation"),
                    ),
                    Err(error) => {
                        ToolOutput::error(format!("session schedule request failed: {error}"))
                    }
                }
            }
            SessionScheduleAction::Cancel => {
                let id = require_session_id(self.name(), "cancel", input.id)?;
                match self.store.remove_session_wakeup(session_id, &id).await {
                    Ok(true) => {
                        self.notify.notify_one();
                        ToolOutput::ok(format!("cancelled: {id}\n")).with_metadata(
                            serde_json::json!({
                                "kind": "removed",
                                "id": id.as_str(),
                            }),
                        )
                    }
                    Ok(false) => ToolOutput::error(format!(
                        "session wakeup {id} was not found in this conversation"
                    )),
                    Err(error) => {
                        ToolOutput::error(format!("session schedule request failed: {error}"))
                    }
                }
            }
        };
        Ok(output)
    }
}

fn validate_session_action_fields(
    tool: &str,
    input: &SessionScheduleInput,
) -> Result<(), ToolError> {
    if matches!(input.action, SessionScheduleAction::Create) {
        if input.id.is_some() {
            return Err(invalid(tool, "create does not accept id"));
        }
    } else {
        if matches!(input.action, SessionScheduleAction::List) && input.id.is_some() {
            return Err(invalid(tool, "list does not accept id"));
        }
        if input.name.is_some()
            || input.prompt.is_some()
            || input.interval_secs.is_some()
            || input.expires_in_secs.is_some()
            || input.expires_at.is_some()
        {
            return Err(invalid(
                tool,
                "only create accepts name, prompt, interval_secs or expiry",
            ));
        }
    }
    Ok(())
}

fn require_session_field(
    action: &str,
    field: &str,
    value: Option<String>,
) -> Result<String, ToolError> {
    value.ok_or_else(|| invalid("session_schedule", format!("`{action}` requires `{field}`")))
}

fn require_session_id(
    tool: &str,
    action: &str,
    id: Option<String>,
) -> Result<ScheduleId, ToolError> {
    let id = require_field(tool, action, "id", id)?;
    let id = id.trim();
    if id.is_empty() {
        return Err(invalid(
            tool,
            format!("`{action}` requires `id`; call `list` to find the wakeup id"),
        ));
    }
    Ok(ScheduleId::new(id))
}

fn rfc3339(value: chrono::DateTime<chrono::Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn session_wakeup_json(
    wake: &SessionWakeup,
    now: chrono::DateTime<chrono::Utc>,
) -> serde_json::Value {
    serde_json::json!({
        "id": wake.id.as_str(),
        "session_id": wake.session_id.as_str(),
        "name": wake.name,
        "prompt": wake.prompt,
        "interval_secs": wake.interval_secs,
        "status": wake.status(now).as_str(),
        "enabled": wake.enabled,
        "next_run_at": rfc3339(wake.next_run_at),
        "expires_at": wake.expires_at.map(rfc3339),
        "pending": wake.pending_since.is_some(),
        "pending_since": wake.pending_since.map(rfc3339),
        "pending_merged": wake.pending_merged,
        "trigger_count": wake.trigger_count,
        "last_triggered_at": wake.last_triggered_at.map(rfc3339),
        "last_error": wake.last_error,
        "created_at": rfc3339(wake.created_at),
    })
}

fn render_session_wakeup(wake: &SessionWakeup, now: chrono::DateTime<chrono::Utc>) -> String {
    format!(
        "id: {}\nname: {}\nstatus: {}\nenabled: {}\ninterval_secs: {}\n\
         next_run_at: {}\nexpires_at: {}\npending: {}\npending_merged: {}\n\
         trigger_count: {}\nlast_triggered_at: {}\nlast_error: {}\nprompt: {}\n",
        wake.id,
        wake.name,
        wake.status(now).as_str(),
        wake.enabled,
        wake.interval_secs,
        rfc3339(wake.next_run_at),
        wake.expires_at
            .map(rfc3339)
            .unwrap_or_else(|| "none".into()),
        wake.pending_since.is_some(),
        wake.pending_merged,
        wake.trigger_count,
        wake.last_triggered_at
            .map(rfc3339)
            .unwrap_or_else(|| "none".into()),
        wake.last_error.as_deref().unwrap_or("none"),
        wake.prompt,
    )
}

#[async_trait]
impl Tool for SessionScheduleTool {
    fn name(&self) -> &str {
        "session_schedule"
    }

    fn description(&self) -> &str {
        "Schedule, inspect, pause, resume or cancel periodic wakeups for THIS conversation. \
         A wakeup starts a new turn in this same session at a fixed interval, using this \
         session's model and permissions and the normal approval flow. Use it when the user \
         asks to watch or follow something over time and report back in this conversation \
         (for example checking another agent's project for changes every minute) instead of \
         running a long-lived shell loop. No model or shell runs between triggers; when a \
         turn is already running, due triggers wait at low priority and coalesce into one \
         later follow-up turn. Schedules persist but only fire while this session is open; \
         reopening it restores unexpired schedules. Pause stops firing; resume restarts the \
         interval from the resume time; cancel removes the schedule; expired schedules never \
         fire. This tool cannot target another session and is unavailable to subagents. For \
         user-global unattended automations, reminders, shell commands or email, use \
         schedule_manage instead."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = leveler_tools::tools::schema_of::<SessionScheduleInput>();
        for field in ["interval_secs", "expires_in_secs"] {
            schema["properties"][field]["minimum"] = serde_json::json!(1);
            schema["properties"][field]["maximum"] =
                serde_json::json!(leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS);
        }
        schema["allOf"] = serde_json::json!([
            {
                "if": {"properties":{"action":{"const":"create"}}},
                "then": {
                    "required":["prompt","interval_secs"],
                    "properties":{
                        "id":false, "prompt":{"type":"string","minLength":1},
                        "interval_secs":{"type":"integer"}
                    },
                    "not":{"required":["expires_at","expires_in_secs"]}
                },
                "else":{"properties":{"name":false,"prompt":false,"interval_secs":false,
                                      "expires_at":false,"expires_in_secs":false}}
            },
            {
                "if":{"properties":{"action":{"enum":["pause","resume","cancel"]}}},
                "then":{"required":["id"],"properties":{"id":{"type":"string","minLength":1}}},
                "else":{"properties":{"id":false}}
            }
        ]);
        schema
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    fn approval_reason(&self, input: &serde_json::Value, _context: &ToolContext) -> Option<String> {
        let input: SessionScheduleInput = serde_json::from_value(input.clone()).ok()?;
        if !matches!(input.action, SessionScheduleAction::Create) {
            return None;
        }
        let name = input.name.as_deref().unwrap_or("scheduled wakeup");
        let interval = input
            .interval_secs
            .map(|secs| format!("每 {secs} 秒"))
            .unwrap_or_else(|| "(未指定间隔)".into());
        Some(format!(
            "在本会话创建定时唤醒「{name}」:{interval}。触发时会在当前会话发起新回合,\
             沿用本会话的模型与权限;不创建无人值守授权。"
        ))
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: SessionScheduleInput = leveler_tools::tools::parse_input(self.name(), input)?;
        if context.writer_scope.is_some() {
            return Ok(ToolOutput::error(
                "session_schedule is available only to the top-level agent; a delegated \
                 child cannot create or manage session wakeups",
            ));
        }
        let Some(session_id) = context.session_scope.as_deref() else {
            return Ok(ToolOutput::error(
                "session_schedule requires an active conversation; no session is attached",
            ));
        };
        let session_id = leveler_client_protocol::SessionId::new(session_id.to_string());
        let now = leveler_core::now();
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Ok(ToolOutput::error("session schedule request cancelled")),
            result = self.run(&session_id, input, now) => result,
        }
    }
}

// ── schedule_manage ─────────────────────────────────────────────────────────

/// The declared work, mirroring `ScheduleActionWire`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WorkInput {
    /// A deterministic shell command.
    Shell { command: String },
    /// One structured native action over an installed application.
    Native {
        action: String,
        /// JSON object text; empty means `{}`.
        #[serde(default)]
        input: Option<String>,
    },
    /// One real agent turn submitted to the runtime.
    Agent { goal: String },
    /// A local system notification. It does not run a shell or an agent.
    Notify { title: String, body: String },
    /// One outbound email, sent through the user's mail application.
    ///
    /// `from` may be empty only while the user is still choosing a sender.
    /// Creation never grants unattended execution; the user selects the
    /// account and authorizes the exact message in the automation surface.
    Email {
        /// Sender account address, when the user already named one.
        #[serde(default)]
        from: String,
        to: String,
        #[serde(default)]
        subject: String,
        #[serde(default)]
        body: String,
    },
}

impl From<WorkInput> for ScheduleActionWire {
    fn from(work: WorkInput) -> Self {
        match work {
            WorkInput::Shell { command } => Self::Shell { command },
            WorkInput::Native { action, input } => Self::Native {
                action,
                input: input.unwrap_or_default(),
            },
            WorkInput::Agent { goal } => Self::Agent { goal },
            WorkInput::Notify { title, body } => Self::Notify { title, body },
            WorkInput::Email {
                from,
                to,
                subject,
                body,
            } => Self::Email {
                from,
                provider: leveler_native::NativeActions::platform_provider()
                    .map(|provider| provider.as_str().to_string())
                    .unwrap_or_default(),
                to,
                subject,
                body,
            },
        }
    }
}

/// A trigger rule, mirroring `ScheduleTriggerWire`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TriggerInput {
    /// One RFC3339 instant.
    Once { at: String },
    /// A fixed interval in seconds, anchored at `anchor` (default now).
    Every {
        every_secs: u64,
        #[serde(default)]
        anchor: Option<String>,
    },
    /// One local wall-clock time per day.
    Daily {
        /// `HH:MM`.
        time: String,
        /// IANA zone. Omit for the host's current zone; never assume UTC.
        #[serde(default)]
        timezone: Option<String>,
    },
    /// Local wall-clock time on selected weekdays (`mon`, `mon-fri`, ...).
    Weekly {
        weekdays: String,
        /// `HH:MM`.
        time: String,
        #[serde(default)]
        timezone: Option<String>,
    },
    /// Five-field cron expression.
    Cron {
        expression: String,
        #[serde(default)]
        timezone: Option<String>,
    },
}

impl From<TriggerInput> for ScheduleTriggerWire {
    fn from(trigger: TriggerInput) -> Self {
        match trigger {
            TriggerInput::Once { at } => Self::Once { at },
            TriggerInput::Every { every_secs, anchor } => Self::Every { every_secs, anchor },
            TriggerInput::Daily { time, timezone } => Self::Daily { time, timezone },
            TriggerInput::Weekly {
                weekdays,
                time,
                timezone,
            } => Self::Weekly {
                weekdays,
                time,
                timezone,
            },
            TriggerInput::Cron {
                expression,
                timezone,
            } => Self::Cron {
                expression,
                timezone,
            },
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ManageAction {
    Create,
    Update,
    Pause,
    Resume,
    RunNow,
    Cancel,
    Remove,
}

/// `request_approval`, `assisted` (default) or `full_access`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ModeInput {
    RequestApproval,
    Assisted,
    FullAccess,
}

impl ModeInput {
    fn as_wire(self) -> &'static str {
        match self {
            Self::RequestApproval => "request_approval",
            Self::Assisted => "assisted",
            Self::FullAccess => "full_access",
        }
    }
}

/// `continue` (default) or `fresh`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SessionPolicyInput {
    Continue,
    Fresh,
}

impl SessionPolicyInput {
    fn as_wire(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Fresh => "fresh",
        }
    }
}

/// `skip-if-running` (default), `queue-one` or `allow-concurrent`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum OverlapInput {
    SkipIfRunning,
    QueueOne,
    AllowConcurrent,
}

impl OverlapInput {
    fn as_wire(self) -> &'static str {
        match self {
            Self::SkipIfRunning => "skip-if-running",
            Self::QueueOne => "queue-one",
            Self::AllowConcurrent => "allow-concurrent",
        }
    }
}

/// `skip` (default) or `run-once`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum MisfireInput {
    Skip,
    RunOnce,
}

impl MisfireInput {
    fn as_wire(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::RunOnce => "run-once",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ManageInput {
    /// What to change.
    action: ManageAction,
    /// Definition id. Required by everything except `create`.
    #[serde(default)]
    id: Option<String>,
    /// `create`: display name.
    #[serde(default)]
    name: Option<String>,
    /// `create`: the directory whose runtime owns the action.
    #[serde(default)]
    workspace: Option<String>,
    /// `create` (required) / `update` (optional): what runs.
    #[serde(default)]
    work: Option<WorkInput>,
    /// `create` (required) / `update` (optional): when it runs.
    #[serde(default)]
    trigger: Option<TriggerInput>,
    /// `continue` (default) or `fresh`.
    #[serde(default)]
    session_policy: Option<SessionPolicyInput>,
    /// `skip-if-running` (default), `queue-one` or `allow-concurrent`.
    #[serde(default)]
    overlap: Option<OverlapInput>,
    /// `request_approval`, `assisted` (default) or `full_access`.
    #[serde(default)]
    mode: Option<ModeInput>,
    /// `provider/model`; required for an agent action to name its model.
    /// `update` with an empty string clears it.
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    /// `skip` (default) or `run-once`.
    #[serde(default)]
    misfire: Option<MisfireInput>,
    #[serde(default)]
    misfire_grace_secs: Option<u64>,
    /// `update`: the `revision` this client last observed. Required; a stale
    /// value is refused instead of overwriting a newer definition.
    #[serde(default)]
    expected_revision: Option<String>,
}

pub(crate) struct ScheduleManageTool {
    manager: Arc<ScheduleManager>,
    dispatch: DispatchTrigger,
}

impl ScheduleManageTool {
    pub(crate) fn new(manager: Arc<ScheduleManager>, dispatch: DispatchTrigger) -> Self {
        Self { manager, dispatch }
    }
}

#[async_trait]
impl Tool for ScheduleManageTool {
    fn name(&self) -> &str {
        "schedule_manage"
    }

    fn description(&self) -> &str {
        "Create, edit, pause/resume, run now, cancel or remove the user's scheduled \
         automations. Schedules are user-global, not workspace files. A wall-clock \
         request (\"every day at 9\", \"in two minutes\") MUST become a once, daily or \
         weekly trigger with an IANA timezone, never an approximated interval and \
         never a shell command. A reminder (\"remind me to drink water\") is \
         work.kind \"notify\" with a title and body. It is a system notification: do \
         not use osascript, PowerShell, or any other shell command to display it, \
         and do not ask for an unattended grant. An email (\"send an email to \
         a@b in three minutes\") is work.kind \"email\" with to, subject (empty \
         means no subject) and body; from is optional only while the user has \
         not chosen an account. Email, shell and agent automations need a \
         separate unattended grant that this tool never issues; the user \
         chooses the sender and authorizes the exact message in the automation \
         surface. Never claim an email was sent before its run reports it. This \
         tool never enables OS wakeup. Report the notification permission and \
         delivery from the returned state. accepted means the system took the \
         registration, not that a person saw the banner. Updating requires the \
         revision from `schedule_inspect show`."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        leveler_tools::tools::schema_of::<ManageInput>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    fn approval_reason(&self, input: &serde_json::Value, _context: &ToolContext) -> Option<String> {
        let input: ManageInput = serde_json::from_value(input.clone()).ok()?;
        let id = input.id.as_deref().unwrap_or("(未命名计划)");
        match input.action {
            ManageAction::Create => {
                let name = input.name.as_deref().unwrap_or("(未命名计划)");
                let trigger = input
                    .trigger
                    .as_ref()
                    .map(describe_trigger)
                    .unwrap_or_else(|| "(未指定时间)".into());
                let workspace = input.workspace.as_deref().unwrap_or("(未指定工作区)");
                if matches!(input.work, Some(WorkInput::Notify { .. })) {
                    Some(format!(
                        "创建系统提醒「{name}」:{trigger}。这是系统通知，不执行命令，\
                         也不需要无人值守授权。通知是否被系统接受以返回结果为准。"
                    ))
                } else {
                    let mode = input.mode.map(ModeInput::as_wire).unwrap_or("assisted");
                    Some(format!(
                        "创建计划「{name}」:{trigger};工作区 {workspace};权限 {mode};未授权无人值守,\
                         创建后需要用户在界面或命令行明确授权。OS 后台唤醒不会自动启用。"
                    ))
                }
            }
            ManageAction::Update => Some(format!(
                "修改计划 {id}:修改动作、工作区、模型、权限、时区或执行频率会使现有无人值守\
                 授权失效并要求重新授权。"
            )),
            ManageAction::Remove => Some(format!("删除计划 {id} 及其未执行的槽位。")),
            // Ordinary control of a definition the user already authorized.
            ManageAction::Pause
            | ManageAction::Resume
            | ManageAction::RunNow
            | ManageAction::Cancel => None,
        }
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        _context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: ManageInput = leveler_tools::tools::parse_input(self.name(), input)?;
        let (request, run_now) = request_from_input(self.name(), input)?;
        let run_now_id = match &request {
            ScheduleRequest::RunNow { id } => Some(id.clone()),
            _ => None,
        };
        let mut run_now_occurrence = None;
        let response = tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                return Ok(ToolOutput::error("schedule management cancelled"));
            }
            response = async {
                match run_now_id {
                    Some(id) => match self.manager.run_now_occurrence(&id).await {
                        Ok((response, occurrence)) => {
                            run_now_occurrence = Some(occurrence);
                            response
                        }
                        Err(error) => ScheduleResponse::Error {
                            message: error.to_string(),
                        },
                    },
                    None => self.manager.handle(request).await,
                }
            } => response,
        };
        let mut output = render_response(response);
        if run_now && output.metadata["kind"] == "changed" {
            // The slot is already queued; a scoped dispatcher claims exactly
            // this occurrence and follows its run to a terminal fact. Report
            // the two facts separately: a queued slot and a started dispatcher
            // are not a completed run.
            match run_now_occurrence {
                Some(occurrence) => match (self.dispatch)(occurrence.as_str()) {
                    Ok(()) => {
                        output.content.push_str(&format!(
                            "dispatcher: a scoped dispatcher was started for slot \
                             {occurrence}; its terminal state is recorded in the schedule \
                             store\n"
                        ));
                        output.metadata["dispatched"] = true.into();
                    }
                    Err(error) => {
                        output.content.push_str(&format!(
                            "dispatcher: this process could not start the dispatcher: {error}\n"
                        ));
                        output.metadata["dispatched"] = false.into();
                    }
                },
                None => {
                    output.content.push_str(
                        "dispatcher: the run-now slot was not created; no dispatcher was \
                         started\n",
                    );
                    output.metadata["dispatched"] = false.into();
                }
            }
        }
        Ok(output)
    }
}

/// Translate the model's arguments into the same request every other client
/// sends. Structural mistakes stay here; domain rejections come back from the
/// manager as an authoritative error response.
fn request_from_input(
    tool: &str,
    input: ManageInput,
) -> Result<(ScheduleRequest, bool), ToolError> {
    let request = match input.action {
        ManageAction::Create => {
            let name = require_field(tool, "create", "name", input.name)?;
            let workspace = require_field(tool, "create", "workspace", input.workspace)?;
            let work = input.work.ok_or_else(|| {
                invalid(
                    tool,
                    "`create` requires `work` (notify, email, shell, native or agent)",
                )
            })?;
            let trigger = input
                .trigger
                .ok_or_else(|| invalid(tool, "`create` requires `trigger`"))?;
            (
                ScheduleRequest::Create {
                    draft: ScheduleDraft {
                        projectless: false,
                        name,
                        workspace,
                        action: work.into(),
                        trigger: trigger.into(),
                        session_policy: input
                            .session_policy
                            .map(|value| value.as_wire().to_string()),
                        overlap: input.overlap.map(|value| value.as_wire().to_string()),
                        mode: input.mode.map(|value| value.as_wire().to_string()),
                        model: input.model,
                        timeout_secs: input.timeout_secs,
                        misfire: input.misfire.map(|value| value.as_wire().to_string()),
                        misfire_grace_secs: input.misfire_grace_secs,
                        // Authorization and OS wakeup are user gestures, not model
                        // tool parameters. A schedule created here always starts
                        // ungranted so the user decides before the first run.
                        grant_unattended: false,
                        allow_external_side_effects: false,
                    },
                },
                false,
            )
        }
        ManageAction::Update => {
            let id = require_id(tool, "update", input.id)?;
            let expected_revision = input
                .expected_revision
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    invalid(
                        tool,
                        "`update` requires `expected_revision`; call schedule_inspect with \
                         action \"show\" and send the revision it returned, so a newer edit \
                         is never overwritten",
                    )
                })?;
            let patch = SchedulePatch {
                name: input.name,
                workspace: input.workspace,
                projectless: None,
                action: input.work.map(Into::into),
                trigger: input.trigger.map(Into::into),
                session_policy: input
                    .session_policy
                    .map(|value| value.as_wire().to_string()),
                overlap: input.overlap.map(|value| value.as_wire().to_string()),
                mode: input.mode.map(|value| value.as_wire().to_string()),
                model: input.model,
                timeout_secs: input.timeout_secs,
                misfire: input.misfire.map(|value| value.as_wire().to_string()),
                misfire_grace_secs: input.misfire_grace_secs,
            };
            if patch == SchedulePatch::default() {
                return Err(invalid(tool, "`update` carries no changes"));
            }
            (
                ScheduleRequest::Update {
                    id,
                    expected_revision: Some(expected_revision),
                    patch,
                },
                false,
            )
        }
        ManageAction::Pause => (
            ScheduleRequest::Pause {
                id: require_id(tool, "pause", input.id)?,
            },
            false,
        ),
        ManageAction::Resume => (
            ScheduleRequest::Resume {
                id: require_id(tool, "resume", input.id)?,
            },
            false,
        ),
        ManageAction::RunNow => (
            ScheduleRequest::RunNow {
                id: require_id(tool, "run_now", input.id)?,
            },
            true,
        ),
        ManageAction::Cancel => (
            ScheduleRequest::Cancel {
                id: require_id(tool, "cancel", input.id)?,
            },
            false,
        ),
        ManageAction::Remove => (
            ScheduleRequest::Remove {
                id: require_id(tool, "remove", input.id)?,
            },
            false,
        ),
    };
    Ok(request)
}

fn require_id(tool: &str, action: &str, id: Option<String>) -> Result<String, ToolError> {
    let id = require_field(tool, action, "id", id)?;
    if id.trim().is_empty() {
        return Err(invalid(
            tool,
            format!("`{action}` requires `id`; list schedules first to find it"),
        ));
    }
    Ok(id)
}

fn require_field(
    tool: &str,
    action: &str,
    name: &str,
    value: Option<String>,
) -> Result<String, ToolError> {
    value.ok_or_else(|| invalid(tool, format!("`{action}` requires `{name}`")))
}

fn invalid(tool: &str, message: impl Into<String>) -> ToolError {
    ToolError::InvalidArguments {
        tool: tool.to_string(),
        message: message.into(),
    }
}

fn describe_trigger(trigger: &TriggerInput) -> String {
    match trigger {
        TriggerInput::Once { at } => format!("一次性 {at}"),
        TriggerInput::Every { every_secs, .. } => format!("每 {every_secs} 秒"),
        TriggerInput::Daily { time, timezone } => match timezone {
            Some(timezone) => format!("每天 {time} ({timezone})"),
            None => format!("每天 {time} (本机时区)"),
        },
        TriggerInput::Weekly {
            weekdays,
            time,
            timezone,
        } => match timezone {
            Some(timezone) => format!("每周 {weekdays} {time} ({timezone})"),
            None => format!("每周 {weekdays} {time} (本机时区)"),
        },
        TriggerInput::Cron {
            expression,
            timezone,
        } => match timezone {
            Some(timezone) => format!("cron `{expression}` ({timezone})"),
            None => format!("cron `{expression}` (本机时区)"),
        },
    }
}

fn render_response(response: ScheduleResponse) -> ToolOutput {
    let metadata = serde_json::to_value(&response).unwrap_or(serde_json::Value::Null);
    match response {
        ScheduleResponse::List { schedules } => {
            let mut content = format!("schedules: {}\n", schedules.len());
            if schedules.is_empty() {
                content.push_str("(no schedules)\n");
            }
            for schedule in &schedules {
                content.push_str(&format!(
                    "- id={} name={:?} enabled={} next_run_at={} run_state={} needs_attention={} trigger={:?}\n",
                    schedule.id,
                    schedule.name,
                    schedule.enabled,
                    schedule.next_run_at.as_deref().unwrap_or("none"),
                    schedule.run_state.as_deref().unwrap_or("none"),
                    schedule.needs_attention,
                    schedule.trigger_text,
                ));
            }
            ToolOutput::ok(content).with_metadata(metadata)
        }
        ScheduleResponse::Show { schedule } => {
            ToolOutput::ok(render_schedule(&schedule)).with_metadata(metadata)
        }
        ScheduleResponse::Runs { runs } => {
            let mut content = format!("runs: {}\n", runs.len());
            for run in &runs {
                content.push_str(&render_run(run));
            }
            ToolOutput::ok(content).with_metadata(metadata)
        }
        ScheduleResponse::Changed { schedule, message } => {
            let mut content = format!("change: {message}\n");
            if let Some(schedule) = &schedule {
                content.push_str(&render_schedule(schedule));
            }
            ToolOutput::ok(content).with_metadata(metadata)
        }
        ScheduleResponse::Removed { id } => {
            ToolOutput::ok(format!("removed: {id}\n")).with_metadata(metadata)
        }
        ScheduleResponse::Status { status } => {
            ToolOutput::ok(render_status(&status)).with_metadata(metadata)
        }
        ScheduleResponse::Doctor { healthy, checks } => {
            let mut content = format!("healthy: {healthy}\n");
            for check in &checks {
                content.push_str(&render_check(check));
            }
            ToolOutput::ok(content).with_metadata(metadata)
        }
        ScheduleResponse::Error { message } => {
            ToolOutput::error(format!("schedule request failed: {message}")).with_metadata(metadata)
        }
        ScheduleResponse::Notification {
            permission,
            accepted,
            delivery,
            identifier,
            detail,
        } => ToolOutput::ok(format!(
            "notification: permission={permission} accepted={accepted} delivery={delivery} \
             identifier={identifier} detail={detail}\n"
        ))
        .with_metadata(metadata),
        ScheduleResponse::EmailPreflight {
            ready,
            provider,
            provider_name,
            state,
            accounts,
            problems,
            detail,
        } => {
            let mut content = format!(
                "email_preflight: ready={ready} provider={provider} provider_name={provider_name} \
                 state={state} detail={detail}\n"
            );
            content.push_str(&format!("accounts: {}\n", accounts.join(", ")));
            for problem in problems {
                content.push_str(&format!("problem: {problem}\n"));
            }
            ToolOutput::ok(content).with_metadata(metadata)
        }
    }
}

fn render_schedule(schedule: &ScheduleView) -> String {
    let mut content = String::new();
    content.push_str(&format!("id: {}\n", schedule.id));
    content.push_str(&format!("name: {}\n", schedule.name));
    content.push_str(&format!("description: {}\n", schedule.description));
    content.push_str(&format!("workspace: {}\n", schedule.workspace));
    content.push_str(&format!("action: {}\n", describe_action(&schedule.action)));
    content.push_str(&format!("trigger: {}\n", schedule.trigger_text));
    if let Some(timezone) = &schedule.timezone {
        content.push_str(&format!("timezone: {timezone}\n"));
    }
    content.push_str(&format!("enabled: {}\n", schedule.enabled));
    content.push_str(&format!("running: {}\n", schedule.running));
    content.push_str(&format!(
        "next_run_at: {}\n",
        schedule.next_run_at.as_deref().unwrap_or("none")
    ));
    content.push_str(&format!(
        "run_state: {}\n",
        schedule.run_state.as_deref().unwrap_or("none")
    ));
    if let Some(run) = &schedule.last_run {
        content.push_str(&format!("last_run: {}\n", render_run_inline(run)));
    }
    content.push_str(&format!("needs_attention: {}\n", schedule.needs_attention));
    if let Some(reason) = &schedule.attention_reason {
        content.push_str(&format!("attention_reason: {reason}\n"));
    }
    content.push_str(&format!(
        "session_policy: {}\noverlap: {}\nmode: {}\n",
        schedule.session_policy, schedule.overlap, schedule.mode
    ));
    if let Some(model) = &schedule.model {
        content.push_str(&format!("model: {model}\n"));
    }
    content.push_str(&format!(
        "timeout_secs: {}\nmisfire: {}\nmisfire_grace_secs: {}\n",
        schedule.timeout_secs, schedule.misfire, schedule.misfire_grace_secs
    ));
    if let Some(session) = &schedule.session_id {
        content.push_str(&format!("session_id: {session}\n"));
    }
    content.push_str(&render_grant(&schedule.grant));
    if let Some(email) = &schedule.email {
        content.push_str(&format!(
            "email: from={} provider={} to={} subject={} sent_state={} delivery_state={}\n",
            if email.from.is_empty() {
                "(unresolved)"
            } else {
                email.from.as_str()
            },
            email.provider,
            email.to,
            if email.subject.is_empty() {
                "(no subject)"
            } else {
                email.subject.as_str()
            },
            email.sent_state.as_deref().unwrap_or("none"),
            email.delivery_state.as_deref().unwrap_or("none"),
        ));
        if email.needs_account {
            content.push_str("email_needs_account: true\n");
        }
    }
    if let Some(notification) = &schedule.notification {
        content.push_str(&format!(
            "notification: channel={} permission={} delivery={} accepted={} scheduled_for={} detail={}\n",
            notification.channel,
            notification.permission,
            notification.delivery,
            notification.accepted,
            notification.scheduled_for.as_deref().unwrap_or("none"),
            notification.detail.as_deref().unwrap_or("none"),
        ));
    }
    content.push('\n');
    content.push_str(&format!("created_at: {}\n", schedule.created_at));
    content.push_str(&format!("revision: {}\n", schedule.revision));
    content
}

fn describe_action(action: &ScheduleActionWire) -> String {
    match action {
        ScheduleActionWire::Shell { command } => format!("shell `{command}`"),
        ScheduleActionWire::Native { action, input } if input.is_empty() => {
            format!("native `{action}`")
        }
        ScheduleActionWire::Native { action, input } => {
            format!("native `{action}` input={input}")
        }
        ScheduleActionWire::Agent { goal } => format!("agent: {goal}"),
        ScheduleActionWire::Notify { title, body } => format!("notify `{title}` — {body}"),
        ScheduleActionWire::Bot {
            bot_id,
            automation_id,
            ..
        } => format!("Bot automation {automation_id} (Bot {bot_id})"),
        ScheduleActionWire::Email {
            from, to, subject, ..
        } => format!(
            "email from={} to={to} subject={}",
            if from.is_empty() {
                "(unresolved)"
            } else {
                from
            },
            if subject.is_empty() {
                "(no subject)"
            } else {
                subject
            }
        ),
    }
}

fn render_grant(grant: &ScheduleGrantView) -> String {
    if !grant.required {
        return "grant: not required\n".to_string();
    }
    let mut content = format!(
        "grant: granted={} requires_regrant={} external_side_effects={}",
        grant.granted, grant.requires_regrant, grant.external_side_effects
    );
    if let Some(granted_at) = &grant.granted_at {
        content.push_str(&format!(" granted_at={granted_at}"));
    }
    content.push('\n');
    content
}

fn render_run(run: &ScheduleRunView) -> String {
    let mut content = format!("- {}\n", render_run_inline(run));
    if let Some(usage) = &run.usage {
        content.push_str(&format!(
            "  usage: requests={} input_tokens={} cached_input_tokens={} output_tokens={} \
             reasoning_tokens={} cost_usd_micros={} rows_without_cost={}\n",
            usage.requests,
            usage.input_tokens,
            usage.cached_input_tokens,
            usage.output_tokens,
            usage.reasoning_tokens,
            usage.cost_usd_micros,
            usage.rows_without_cost,
        ));
    }
    content
}

fn render_run_inline(run: &ScheduleRunView) -> String {
    format!(
        "id={} state={} scheduled_for={} started_at={} finished_at={} exit_code={} \
         session_id={} provider={} error={}",
        run.id,
        run.state,
        run.scheduled_for,
        run.started_at,
        run.finished_at.as_deref().unwrap_or("none"),
        run.exit_code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "none".into()),
        run.session_id.as_deref().unwrap_or("none"),
        run.provider.as_deref().unwrap_or("none"),
        run.error.as_deref().unwrap_or("none"),
    )
}

fn render_status(status: &ScheduleStatusView) -> String {
    let wakeup = &status.wakeup;
    let mut content = format!(
        "wakeup: backend={} supported={} registered={} loaded={} label={}",
        wakeup.backend, wakeup.supported, wakeup.registered, wakeup.loaded, wakeup.label
    );
    if let Some(interval) = wakeup.interval_secs {
        content.push_str(&format!(" interval_secs={interval}"));
    }
    if let Some(code) = wakeup.last_exit_code {
        content.push_str(&format!(" last_exit_code={code}"));
    }
    if let Some(detail) = &wakeup.detail {
        content.push_str(&format!(" detail={detail}"));
    }
    content.push('\n');
    content.push_str(&format!(
        "definitions={} enabled={} paused={} running={}\n",
        status.definitions, status.enabled, status.paused, status.running
    ));
    content.push_str(&format!(
        "next_occurrence: {}\n",
        status.next_occurrence.as_deref().unwrap_or("none")
    ));
    content.push_str(&format!("overdue_pending: {}\n", status.overdue_pending));
    match &status.last_os_wake {
        Some(wake) => content.push_str(&format!(
            "last_os_wake: source={} started_at={} finished_at={} claimed={} succeeded={} \
             failed={} unknown={} skipped={} missed={} error={}\n",
            wake.source,
            wake.started_at,
            wake.finished_at.as_deref().unwrap_or("none"),
            wake.claimed,
            wake.succeeded,
            wake.failed,
            wake.unknown,
            wake.skipped,
            wake.missed,
            wake.error.as_deref().unwrap_or("none"),
        )),
        None => content.push_str("last_os_wake: none\n"),
    }
    content
}

fn render_check(check: &ScheduleCheck) -> String {
    format!("- [{}] {}: {}\n", check.severity, check.name, check.detail)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use leveler_core::EnvSnapshot;
    use leveler_execution::PermissionProfile;
    use leveler_schedule::ScheduleStore;
    use serde_json::{Value, json};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        manager: Arc<ScheduleManager>,
        workspace: PathBuf,
        _tmp: tempfile::TempDir,
    }

    async fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let store = ScheduleStore::open(&tmp.path().join("schedules.db"))
            .await
            .unwrap();
        let workspace = tmp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        Fixture {
            manager: Arc::new(ScheduleManager::new(
                Arc::new(store),
                tmp.path().to_path_buf(),
                None,
            )),
            workspace,
            _tmp: tmp,
        }
    }

    fn context() -> ToolContext {
        ToolContext::without_workspace_with_environment(
            PermissionProfile::FullAccess,
            Arc::new(EnvSnapshot::default()),
        )
    }

    fn noop_dispatch() -> (DispatchTrigger, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let trigger: DispatchTrigger = Arc::new(move |_occurrence: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        (trigger, calls)
    }

    fn recording_dispatch() -> (DispatchTrigger, Arc<std::sync::Mutex<Vec<String>>>) {
        let occurrences = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = occurrences.clone();
        let trigger: DispatchTrigger = Arc::new(move |occurrence: &str| {
            recorded.lock().unwrap().push(occurrence.to_string());
            Ok(())
        });
        (trigger, occurrences)
    }

    fn failing_dispatch() -> DispatchTrigger {
        Arc::new(|_occurrence: &str| Err("no such executable".into()))
    }

    fn create_args(workspace: &Path) -> Value {
        json!({
            "action": "create",
            "name": "morning report",
            "workspace": workspace.display().to_string(),
            "work": {"kind": "shell", "command": "echo scheduled"},
            "trigger": {"kind": "daily", "time": "09:00", "timezone": "Asia/Shanghai"},
            "mode": "full_access",
        })
    }

    async fn run(tool: &dyn Tool, args: Value) -> Result<ToolOutput, ToolError> {
        tool.execute(args, context(), CancellationToken::new())
            .await
    }

    async fn create(tool: &ScheduleManageTool, workspace: &Path) -> ToolOutput {
        run(tool, create_args(workspace)).await.unwrap()
    }

    fn schedule_id(output: &ToolOutput) -> String {
        output.metadata["schedule"]["id"]
            .as_str()
            .expect("create returns the stored schedule")
            .to_string()
    }

    fn future(offset_secs: i64) -> (chrono::DateTime<chrono::Utc>, String) {
        let millis = chrono::Utc::now().timestamp_millis() + offset_secs * 1000;
        let at = chrono::DateTime::from_timestamp_millis(millis).expect("timestamp");
        (at, at.to_rfc3339())
    }

    fn instant(view: &Value, field: &str) -> chrono::DateTime<chrono::Utc> {
        view[field]
            .as_str()
            .unwrap_or_else(|| panic!("{field} missing from {view}"))
            .parse()
            .expect("an RFC3339 instant")
    }

    /// The tool schema is the contract the model reads before it calls. A
    /// free-form string for a field the manager only accepts as a fixed set
    /// makes the first call a guess; the enum belongs in the schema.
    #[test]
    fn the_schema_states_the_policy_enums_the_runtime_accepts() {
        let schema = leveler_tools::tools::schema_of::<ManageInput>();
        // An optional enum is published as `anyOf: [enum, null]`; the values
        // are what the model reads when filling the field.
        let values = |field: &str| {
            let property = &schema["properties"][field];
            property
                .get("enum")
                .and_then(Value::as_array)
                .or_else(|| {
                    property
                        .get("anyOf")?
                        .as_array()?
                        .iter()
                        .find_map(|branch| branch.get("enum")?.as_array())
                })
                .unwrap_or_else(|| panic!("{field} publishes no enum: {property}"))
                .clone()
        };
        assert_eq!(
            values("mode"),
            json!(["request_approval", "assisted", "full_access"])
                .as_array()
                .unwrap()
                .clone()
        );
        assert_eq!(
            values("session_policy"),
            json!(["continue", "fresh"]).as_array().unwrap().clone()
        );
        assert_eq!(
            values("overlap"),
            json!(["skip-if-running", "queue-one", "allow-concurrent"])
                .as_array()
                .unwrap()
                .clone()
        );
        assert_eq!(
            values("misfire"),
            json!(["skip", "run-once"]).as_array().unwrap().clone()
        );
    }

    /// The schema is the first guard; the runtime must still refuse a value
    /// the manager does not accept, and the refusal must name the allowed set.
    #[tokio::test]
    async fn an_invalid_policy_value_is_refused_with_the_allowed_values() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let mut args = create_args(&fixture.workspace);
        args["mode"] = json!("full");
        let error = run(&tool, args).await.expect_err("invalid mode is refused");
        let message = error.to_string();
        assert!(message.contains("request_approval"), "{message}");
        assert!(message.contains("assisted"), "{message}");
        assert!(message.contains("full_access"), "{message}");
    }

    #[tokio::test]
    async fn create_returns_the_stored_schedule_with_its_next_run() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);

        let output = create(&tool, &fixture.workspace).await;

        assert!(!output.is_error, "unexpected failure: {}", output.content);
        assert!(output.content.contains("name: morning report"));
        assert!(
            output
                .content
                .contains("trigger: daily at 09:00 (Asia/Shanghai)")
        );
        assert!(output.content.contains("next_run_at: 20"));
        assert!(
            output.content.contains("grant: granted=false"),
            "{}",
            output.content
        );
        assert!(
            output.content.contains("requires_regrant=true"),
            "full access is not a durable unattended grant: {}",
            output.content
        );
        assert!(output.content.contains("needs_attention: true"));
        assert!(output.content.contains("revision: "));
        assert_eq!(output.metadata["kind"], "changed");
    }

    #[tokio::test]
    async fn an_ungranted_assisted_schedule_is_reported_as_needing_authorization() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let mut args = create_args(&fixture.workspace);
        args["mode"] = json!("assisted");

        let output = run(&tool, args).await.unwrap();

        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.contains("grant: granted=false"));
        assert!(output.content.contains("requires_regrant=true"));
        assert!(
            output.content.contains("needs_attention: true"),
            "{}",
            output.content
        );
    }

    #[tokio::test]
    async fn changing_the_action_drops_the_grant_and_reports_regrant() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let mut args = create_args(&fixture.workspace);
        args["mode"] = json!("assisted");
        let created = run(&tool, args).await.unwrap();
        assert!(
            created.content.contains("granted=false"),
            "{}",
            created.content
        );

        // The grant is a user gesture made outside the model tool. This test
        // only needs the stored grant to exist before the tool edits the
        // action; it does not exercise how the grant was issued.
        let granted = fixture
            .manager
            .handle(ScheduleRequest::Grant {
                id: schedule_id(&created),
                allow_external_side_effects: true,
            })
            .await;
        let granted_revision = match granted {
            ScheduleResponse::Changed {
                schedule: Some(schedule),
                ..
            } => schedule.revision,
            other => panic!("unexpected grant response: {other:?}"),
        };

        let updated = run(
            &tool,
            json!({
                "action": "update",
                "id": schedule_id(&created),
                "expected_revision": granted_revision,
                "work": {"kind": "shell", "command": "echo changed"},
            }),
        )
        .await
        .unwrap();

        assert!(!updated.is_error, "{}", updated.content);
        assert!(
            updated.content.contains("granted=false"),
            "{}",
            updated.content
        );
        assert!(updated.content.contains("requires_regrant=true"));
        assert!(updated.content.contains("needs_attention: true"));
        assert!(
            updated.content.contains("echo changed"),
            "the output must show what now runs: {}",
            updated.content
        );
    }

    #[tokio::test]
    async fn update_requires_the_revision_the_client_read() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let created = create(&tool, &fixture.workspace).await;

        let error = run(
            &tool,
            json!({
                "action": "update",
                "id": schedule_id(&created),
                "name": "renamed",
            }),
        )
        .await
        .expect_err("a blind overwrite must be refused before it reaches the store");

        assert!(error.to_string().contains("expected_revision"), "{error}");
    }

    #[tokio::test]
    async fn updating_a_one_off_moves_its_only_slot() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let (first, first_text) = future(3_600);
        let created = run(
            &tool,
            json!({
                "action": "create",
                "name": "one off",
                "workspace": fixture.workspace.display().to_string(),
                "work": {"kind": "shell", "command": "echo once"},
                "trigger": {"kind": "once", "at": first_text},
                "mode": "full_access",
            }),
        )
        .await
        .unwrap();
        assert!(!created.is_error, "{}", created.content);
        assert_eq!(instant(&created.metadata["schedule"], "next_run_at"), first);
        let id = schedule_id(&created);
        let revision = created.metadata["schedule"]["revision"]
            .as_str()
            .expect("create returns the revision")
            .to_string();

        let (second, second_text) = future(7_200);
        let updated = run(
            &tool,
            json!({
                "action": "update",
                "id": id,
                "expected_revision": revision,
                "trigger": {"kind": "once", "at": second_text},
            }),
        )
        .await
        .unwrap();
        assert!(!updated.is_error, "{}", updated.content);
        assert_eq!(updated.metadata["kind"], "changed");
        assert_eq!(
            instant(&updated.metadata["schedule"], "next_run_at"),
            second,
            "the tool must report the slot the store now holds"
        );

        let inspect = ScheduleInspectTool::new(fixture.manager.clone());
        let listed = run(&inspect, json!({"action": "list"})).await.unwrap();
        let schedules = listed.metadata["schedules"].as_array().unwrap();
        assert_eq!(
            schedules.len(),
            1,
            "retiming must edit the existing schedule, not create another"
        );
        assert_eq!(instant(&schedules[0], "next_run_at"), second);
    }

    #[tokio::test]
    async fn run_now_starts_the_scoped_dispatcher_for_its_own_slot() {
        let fixture = fixture().await;
        let (dispatch, occurrences) = recording_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let created = create(&tool, &fixture.workspace).await;

        let output = run(
            &tool,
            json!({"action": "run_now", "id": schedule_id(&created)}),
        )
        .await
        .unwrap();

        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.contains("run-now slot"));
        assert!(output.content.contains("dispatcher was started"));
        let occurrences = occurrences.lock().unwrap();
        assert_eq!(
            occurrences.len(),
            1,
            "one click must start one dispatcher: {occurrences:?}"
        );
        assert!(
            output.content.contains(&occurrences[0]),
            "the dispatcher must be scoped to the slot the tool queued: {}",
            occurrences[0]
        );
        assert_eq!(output.metadata["dispatched"], true);
    }

    #[tokio::test]
    async fn a_dispatcher_that_cannot_start_is_reported_not_hidden() {
        let fixture = fixture().await;
        let tool = ScheduleManageTool::new(fixture.manager.clone(), failing_dispatch());
        let created = create(&tool, &fixture.workspace).await;

        let output = run(
            &tool,
            json!({"action": "run_now", "id": schedule_id(&created)}),
        )
        .await
        .unwrap();

        assert!(
            !output.is_error,
            "the queued slot is a real state change; only the pass failed"
        );
        assert!(output.content.contains("run-now slot"));
        assert!(output.content.contains("could not start the dispatcher"));
        assert_eq!(output.metadata["dispatched"], false);
    }

    #[tokio::test]
    async fn list_filters_read_the_same_projection_as_show() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let first = create(&tool, &fixture.workspace).await;
        let mut second_args = create_args(&fixture.workspace);
        second_args["name"] = json!("second");
        let second = run(&tool, second_args).await.unwrap();
        run(
            &tool,
            json!({"action": "pause", "id": schedule_id(&second)}),
        )
        .await
        .unwrap();

        let inspect = ScheduleInspectTool::new(fixture.manager.clone());
        let paused = run(&inspect, json!({"action": "list", "filter": "paused"}))
            .await
            .unwrap();

        assert!(
            paused.content.contains("schedules: 1"),
            "{}",
            paused.content
        );
        assert!(paused.content.contains("second"));
        assert!(!paused.content.contains(&schedule_id(&first)));
        assert_eq!(paused.metadata.as_object().unwrap().len(), 2);
        assert_eq!(paused.metadata["schedules"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn show_is_the_read_that_yields_the_update_revision() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let manage = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        create(&manage, &fixture.workspace).await;
        let inspect = ScheduleInspectTool::new(fixture.manager.clone());

        let list = run(&inspect, json!({"action": "list"})).await.unwrap();
        let id = list.metadata["schedules"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let shown = run(&inspect, json!({"action": "show", "id": id}))
            .await
            .unwrap();

        assert!(!shown.is_error, "{}", shown.content);
        assert!(shown.content.contains("revision: "));
        assert_eq!(shown.metadata["kind"], "show");
    }

    #[tokio::test]
    async fn a_domain_rejection_is_a_visible_tool_error() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);
        let mut args = create_args(&fixture.workspace);
        args["name"] = json!("   ");

        let output = run(&tool, args).await.unwrap();

        assert!(output.is_error);
        assert!(
            output.content.contains("name is empty"),
            "{}",
            output.content
        );
    }

    #[tokio::test]
    async fn changing_future_execution_asks_for_consent_and_reading_does_not() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);

        let create_reason = tool
            .approval_reason(&create_args(&fixture.workspace), &context())
            .expect("creating a schedule changes what runs later");
        assert!(create_reason.contains("morning report"), "{create_reason}");
        assert!(create_reason.contains("09:00"), "{create_reason}");

        for action in ["pause", "resume", "run_now", "cancel"] {
            assert!(
                tool.approval_reason(&json!({"action": action, "id": "s-1"}), &context())
                    .is_none(),
                "{action} is ordinary control of an already-authorized definition"
            );
        }
        assert!(
            tool.approval_reason(&json!({"action": "remove", "id": "s-1"}), &context())
                .is_some(),
            "removing a schedule changes future execution"
        );
        assert!(
            ScheduleInspectTool::new(fixture.manager)
                .approval_reason(&json!({"action": "list"}), &context())
                .is_none()
        );
    }

    #[tokio::test]
    async fn the_model_cannot_issue_authorization_or_register_os_wakeup() {
        let fixture = fixture().await;
        let (dispatch, _calls) = noop_dispatch();
        let tool = ScheduleManageTool::new(fixture.manager.clone(), dispatch);

        for action in ["grant", "revoke_grant", "wakeup_enable", "wakeup_disable"] {
            let error = run(&tool, json!({"action": action, "id": "s-1"}))
                .await
                .expect_err("authorization and OS registration are user actions");
            assert!(
                error.to_string().contains(action),
                "the refusal must name the unsupported action: {error}"
            );
        }

        let mut args = create_args(&fixture.workspace);
        args["grant_unattended"] = json!(true);
        let error = run(&tool, args)
            .await
            .expect_err("a model cannot attach a durable grant to its own schedule");
        assert!(error.to_string().contains("grant_unattended"), "{error}");

        let created = create(&tool, &fixture.workspace).await;
        assert!(
            created.content.contains("granted=false"),
            "{}",
            created.content
        );
        assert!(created.content.contains("requires_regrant=true"));
    }

    #[tokio::test]
    async fn the_session_schedule_schema_is_scoped_to_the_current_session() {
        let fixture = fixture().await;
        let schema = session_tool(&fixture).input_schema();
        let conditions = schema["allOf"]
            .as_array()
            .expect("action-specific requirements");
        assert!(
            conditions.iter().any(
                |rule| rule["if"]["properties"]["action"]["const"] == "create"
                    && rule["then"]["required"] == json!(["prompt", "interval_secs"])
            )
        );
        assert!(
            conditions
                .iter()
                .any(|rule| rule["if"]["properties"]["action"]["enum"]
                    == json!(["pause", "resume", "cancel"])
                    && rule["then"]["required"] == json!(["id"]))
        );
        let properties = schema["properties"].as_object().expect("object schema");
        assert!(
            !properties.contains_key("session_id"),
            "the model must not choose a target session: {schema}"
        );
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap_or_else(|| panic!("action enum: {}", schema["properties"]["action"]));
        assert_eq!(
            actions,
            &vec![
                json!("create"),
                json!("list"),
                json!("pause"),
                json!("resume"),
                json!("cancel")
            ]
        );
        for key in ["interval_secs", "expires_in_secs"] {
            assert_eq!(
                properties[key]["maximum"],
                json!(leveler_schedule::MAX_SESSION_WAKEUP_LIFETIME_SECS),
                "{key}"
            );
        }
        assert!(properties.contains_key("prompt"));
        assert!(properties.contains_key("expires_at"));
        assert!(properties.contains_key("expires_in_secs"));
        assert_eq!(schema["additionalProperties"], json!(false));
        assert!(
            session_tool(&fixture)
                .description()
                .contains("this same session")
        );
    }

    fn session_context(session: &str) -> ToolContext {
        context().with_session_scope(session)
    }

    fn session_tool(fixture: &Fixture) -> SessionScheduleTool {
        SessionScheduleTool::new(
            fixture.manager.store().clone(),
            Arc::new(tokio::sync::Notify::new()),
        )
    }

    async fn run_in_session(
        tool: &SessionScheduleTool,
        session: &str,
        args: Value,
    ) -> Result<ToolOutput, ToolError> {
        tool.execute(args, session_context(session), CancellationToken::new())
            .await
    }

    #[tokio::test]
    async fn session_schedule_create_list_pause_resume_and_cancel_round_trip() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let created = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "name": "watch peer",
                "prompt": "Check the other project for changes and report them here.",
                "interval_secs": 60,
                "expires_in_secs": 3600,
            }),
        )
        .await
        .unwrap();
        assert!(!created.is_error, "{}", created.content);
        assert!(
            created.content.contains("watch peer"),
            "{}",
            created.content
        );
        assert!(
            created.content.contains("status: active"),
            "{}",
            created.content
        );
        assert!(
            created.content.contains("interval_secs: 60"),
            "{}",
            created.content
        );
        assert!(created.metadata["schedule"]["id"].is_string());
        assert!(
            !fixture
                .manager
                .store()
                .session_wakeups(&leveler_client_protocol::SessionId::new("session-a"))
                .await
                .unwrap()
                .is_empty()
        );
        let id = created.metadata["schedule"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let listed = run_in_session(&tool, "session-a", json!({"action": "list"}))
            .await
            .unwrap();
        assert!(!listed.is_error, "{}", listed.content);
        assert!(listed.content.contains(&id), "{}", listed.content);
        assert!(
            listed.content.contains("Check the other project"),
            "{}",
            listed.content
        );

        let paused = run_in_session(&tool, "session-a", json!({"action": "pause", "id": id}))
            .await
            .unwrap();
        assert!(!paused.is_error, "{}", paused.content);
        assert!(
            paused.content.contains("status: paused"),
            "{}",
            paused.content
        );

        let resumed = run_in_session(&tool, "session-a", json!({"action": "resume", "id": id}))
            .await
            .unwrap();
        assert!(!resumed.is_error, "{}", resumed.content);
        assert!(
            resumed.content.contains("status: active"),
            "{}",
            resumed.content
        );

        let cancelled = run_in_session(&tool, "session-a", json!({"action": "cancel", "id": id}))
            .await
            .unwrap();
        assert!(!cancelled.is_error, "{}", cancelled.content);
        assert!(cancelled.content.contains(&id), "{}", cancelled.content);
        let listed = run_in_session(&tool, "session-a", json!({"action": "list"}))
            .await
            .unwrap();
        assert!(
            listed.content.contains("schedules: 0"),
            "{}",
            listed.content
        );

        let again = run_in_session(&tool, "session-a", json!({"action": "cancel", "id": id}))
            .await
            .unwrap();
        assert!(again.is_error, "{}", again.content);
    }

    #[tokio::test]
    async fn session_schedule_cannot_reach_another_session() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let created = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "name": "watch",
                "prompt": "report changes",
                "interval_secs": 30,
            }),
        )
        .await
        .unwrap();
        let id = created.metadata["schedule"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let listed = run_in_session(&tool, "session-b", json!({"action": "list"}))
            .await
            .unwrap();
        assert!(!listed.is_error);
        assert!(
            listed.content.contains("schedules: 0"),
            "{}",
            listed.content
        );
        for action in ["pause", "resume", "cancel"] {
            let output = run_in_session(&tool, "session-b", json!({"action": action, "id": id}))
                .await
                .unwrap();
            assert!(
                output.is_error,
                "{action} must be refused: {}",
                output.content
            );
        }
        let stored = fixture
            .manager
            .store()
            .session_wakeup(
                &leveler_client_protocol::SessionId::new("session-a"),
                &leveler_schedule::ScheduleId::new(id),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(stored.enabled);
    }

    #[tokio::test]
    async fn session_schedule_refuses_child_and_sessionless_contexts() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let args = json!({
            "action": "create",
            "name": "watch",
            "prompt": "report changes",
            "interval_secs": 30,
        });
        let child = tool
            .execute(
                args.clone(),
                session_context("session-a").with_writer_scope("child-1"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(child.is_error, "{}", child.content);
        let sessionless = tool
            .execute(args, context(), CancellationToken::new())
            .await
            .unwrap();
        assert!(sessionless.is_error, "{}", sessionless.content);
        assert!(
            fixture
                .manager
                .store()
                .session_wakeups(&leveler_client_protocol::SessionId::new("session-a"))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn session_schedule_is_separate_from_unattended_automation() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let created = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "name": "watch",
                "prompt": "report changes",
                "interval_secs": 30,
                "mode": "assisted",
            }),
        )
        .await;
        let error = created.expect_err("unknown fields are refused, never silently dropped");
        assert!(error.to_string().contains("mode"), "{error}");
        let created = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "name": "watch",
                "prompt": "report changes",
                "interval_secs": 30,
            }),
        )
        .await
        .unwrap();
        assert!(!created.is_error, "{}", created.content);
        let listed = fixture
            .manager
            .handle(ScheduleRequest::List { filter: None })
            .await;
        match listed {
            ScheduleResponse::List { schedules } => assert!(
                schedules.is_empty(),
                "a session wakeup must not create an unattended definition: {schedules:?}"
            ),
            other => panic!("unexpected list response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn session_schedule_rejects_out_of_range_deadlines() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let result = run_in_session(
            &tool,
            "session-a",
            json!({
                "action":"create", "prompt":"report", "interval_secs":60,
                "expires_in_secs": 10_000_000_000_000_u64
            }),
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn session_schedule_rejects_creation_fields_on_list() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let result = run_in_session(
            &tool,
            "session-a",
            json!({
                "action":"list", "prompt":"report", "interval_secs":60
            }),
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn session_schedule_validates_expiry_inputs() {
        let fixture = fixture().await;
        let tool = session_tool(&fixture);
        let past = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "prompt": "report",
                "interval_secs": 30,
                "expires_in_secs": 0,
            }),
        )
        .await
        .expect_err("zero expiry is refused");
        assert!(past.to_string().contains("expires_in_secs"), "{past}");
        let both = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "prompt": "report",
                "interval_secs": 30,
                "expires_in_secs": 60,
                "expires_at": "2030-01-01T00:00:00Z",
            }),
        )
        .await
        .expect_err("two expiry sources are refused");
        assert!(both.to_string().contains("expires_in_secs"), "{both}");
        let bad = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "prompt": "report",
                "interval_secs": 30,
                "expires_at": "not-a-time",
            }),
        )
        .await
        .expect_err("an unparseable expiry is refused");
        assert!(bad.to_string().contains("expires_at"), "{bad}");
        let already_past = run_in_session(
            &tool,
            "session-a",
            json!({
                "action": "create",
                "prompt": "report",
                "interval_secs": 30,
                "expires_at": "2000-01-01T00:00:00Z",
            }),
        )
        .await
        .unwrap();
        assert!(already_past.is_error, "{}", already_past.content);
        assert!(
            already_past.content.contains("expiry"),
            "{}",
            already_past.content
        );
    }

    #[tokio::test]
    async fn status_separates_a_registered_wakeup_from_a_supported_one() {
        let status = ScheduleStatusView {
            wakeup: leveler_client_protocol::schedule::ScheduleWakeupView {
                backend: "launchd".into(),
                supported: true,
                label: "ai.leveler.schedule".into(),
                registered: false,
                loaded: false,
                registration_path: None,
                last_exit_code: None,
                run_count: None,
                detail: Some("not registered".into()),
                interval_secs: Some(60),
            },
            definitions: 2,
            enabled: 1,
            paused: 1,
            running: 0,
            next_occurrence: Some("2026-11-06T01:00:00.000Z".into()),
            overdue_pending: 0,
            last_os_wake: None,
        };

        let rendered = render_status(&status);

        assert!(rendered.contains("backend=launchd"));
        assert!(rendered.contains("supported=true"));
        assert!(rendered.contains("registered=false"));
        assert!(rendered.contains("definitions=2"));
    }
}
