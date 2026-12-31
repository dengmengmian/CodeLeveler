//! Persistent Bot domain contract shared by CLI, TUI, Desktop and the runtime.
//!
//! A Bot is a durable product identity above the single Agent Runtime: it owns
//! configuration, SOUL, lifecycle and its association with ordinary Runtime
//! sessions. It never owns a second agent loop, transcript, memory engine or
//! permission authority. Every operation here is a typed command to the host;
//! clients never open the Bot store themselves.

use serde::{Deserialize, Serialize};

use leveler_core::{CommandId, SessionId};
use leveler_model::{ModelRef, ThinkingLevel};

use crate::PermissionProfile;
use crate::bot_automation::{
    BotAutomationCreate, BotAutomationId, BotAutomationRunId, BotAutomationRunView,
    BotAutomationTriggerInput, BotAutomationUpdate, BotAutomationView,
};
use crate::bot_work::{
    BotTaskCreate, BotTaskEvidence, BotTaskId, BotTaskState, BotTaskUpdate, BotTaskView,
    BotWorkerCreate, BotWorkerId, BotWorkerView,
};

/// Trusted-local event stream used by clients that manage Bots outside a
/// chat session (CLI, long-lived subscription helpers).
pub const WORKSPACE_CHANNEL: &str = "bot:workspace";

pub const BOT_NAME_MAX_CHARS: usize = 80;
pub const BOT_DESCRIPTION_MAX_CHARS: usize = 2000;
pub const BOT_SOUL_MAX_BYTES: usize = 64 * 1024;
pub const BOT_SESSION_PAGE_MAX: usize = 200;

/// Stable persistent Bot identity. Never derived from a mutable display name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct BotId(String);

impl BotId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn generate() -> Self {
        Self(format!("bot_{}", leveler_core::ids::new_uuid_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Display for BotId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for BotId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BotId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotLifecycle {
    /// Accepts new sessions and turns.
    Active,
    /// Existing work may finish, but new execution requests are refused until resumed.
    Paused,
    /// Kept as history; new sessions and turns are refused.
    Archived,
}

impl BotLifecycle {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

/// Host-observed runtime state of a Bot or one of its sessions.
///
/// Derived from real Runtime facts (active turn ownership, pending live
/// interaction requests, durable recovery state); never from UI optimism.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotRuntimeState {
    #[default]
    Idle,
    Running,
    NeedsUser,
    Unknown,
}

/// Effective Bot configuration. All fields except credentials: secrets stay in
/// the existing Secret Broker / Credential authority and are referenced by the
/// existing provider/model configuration.
///
/// A Bot has no capability allowlists. Tools, Skills, MCP servers, Browser,
/// Computer Use and MindSpace access come from the same host composition and
/// authorization as an ordinary Agent session in the same execution context;
/// the user configures one permission mode. Unknown fields are rejected: an
/// older client sending the retired allowlist fields must fail loudly rather
/// than silently create a Bot with wider authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BotConfig {
    /// Explicit model for new Bot sessions; `None` follows the configured default.
    #[serde(default)]
    pub model: Option<ModelRef>,
    /// Explicit Thinking Level for new Bot sessions; `None` inherits the
    /// effective model/global default. Explicit `auto` (no reasoning override)
    /// and `off` (disable thinking) are distinct from inheritance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Optional default project used only to preselect/default the placement
    /// of NEW sessions. It never authorizes access and never changes the
    /// execution context of an existing Session, Task, Worker or Automation.
    ///
    /// `workspace` is accepted on input only as an explicit legacy-wire alias;
    /// output always emits the single authoritative `default_workspace` field.
    #[serde(default, alias = "workspace", skip_serializing_if = "Option::is_none")]
    pub default_workspace: Option<String>,
    /// Maximum permission tier for Bot sessions. Default: RequestApproval.
    pub permission_mode: PermissionProfile,
}

/// Request to create a Bot. Omitted optional fields receive safe host defaults
/// (RequestApproval permission, no default project, default model). Tools,
/// Skills, MCP and knowledge follow the ordinary Agent capability surface of
/// the execution context; retired capability allowlist fields are rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BotCreate {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Initial SOUL content. `None` writes the host-provided starter template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    /// Explicit Thinking Level for new Bot sessions; `None` inherits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Optional default project for new sessions. Omitted or `None` creates a
    /// projectless Bot; it never binds execution to the caller's workspace.
    #[serde(default, alias = "workspace", skip_serializing_if = "Option::is_none")]
    pub default_workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionProfile>,
}

/// Explicit mutation of the optional default project. Kept separate from the
/// full configuration replacement so "omitted" (Keep), "set" and "clear" are
/// distinguishable and never encoded as an empty string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotDefaultWorkspaceChange {
    /// Keep the committed default project unchanged.
    #[default]
    Keep,
    /// Set the default project to a validated canonical directory.
    Set { path: String },
    /// Clear the default project; the Bot becomes projectless by default.
    Clear,
}

/// Complete configuration replacement under an expected config version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BotUpdate {
    pub name: String,
    pub description: String,
    /// Complete replacement of the non-default-project configuration. The
    /// embedded `default_workspace` is ignored; `default_workspace_change`
    /// below is the only authority for changing or clearing it.
    pub config: BotConfig,
    /// Explicit default-project mutation. Defaults to `Keep`.
    #[serde(default)]
    pub default_workspace_change: BotDefaultWorkspaceChange,
    /// Explicitly clear a stored Thinking override so new sessions inherit
    /// again. `false` is omitted on the wire so older clients keep the stored
    /// value when their config payload carries no Thinking field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_thinking: bool,
}

/// Execution placement requested when opening or creating a new Bot session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotSessionPlacement {
    /// Resolve the Bot's optional default project; no default means projectless.
    #[default]
    Default,
    /// A specific validated project directory, served by that project's Host.
    Project { path: String },
    /// Explicit projectless execution on the no-workspace Host.
    Projectless,
    /// Explicit human-selected managed session directory on the no-workspace Host.
    SessionWorkspace { base: String },
}

/// Durable execution context of a Runtime session. `Managed` is a
/// session-owned directory, not a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotWorkspaceKind {
    Project,
    Projectless,
    Managed,
    #[default]
    Unknown,
}

impl BotWorkspaceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Projectless => "projectless",
            Self::Managed => "managed",
            Self::Unknown => "unknown",
        }
    }
}

/// Fixed execution target of a Task or Automation rule. Project paths are
/// canonical directories; Projectless is a first-class target, never an
/// omitted field resolved from the Bot's default project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotExecutionTarget {
    Project { path: String },
    Projectless,
}

impl BotExecutionTarget {
    pub fn workspace_key(&self) -> Option<&str> {
        match self {
            Self::Project { path } => Some(path),
            Self::Projectless => None,
        }
    }
}

/// How a Bot relates to one Runtime session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotSessionView {
    pub session_id: SessionId,
    /// Execution context of this session (project path or `None`). This is a
    /// durable session fact, distinct from the Bot's mutable default project.
    #[serde(default)]
    pub workspace: Option<String>,
    /// Whether this session belongs to a project, is projectless, or owns a
    /// managed session directory.
    #[serde(default)]
    pub workspace_kind: BotWorkspaceKind,
    /// Runtime store identity (database/source) that owns this session. A
    /// SessionId alone is not a cross-store routing authority.
    #[serde(default)]
    pub source_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub goal: String,
    /// Durable session status as reported by the Runtime store.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    pub runtime_state: BotRuntimeState,
    pub pending_count: u32,
    pub updated_at: String,
    #[serde(default)]
    pub archived: bool,
    /// Present when this session is the execution carrier of a persistent
    /// Worker. Clients show the Worker identity instead of treating it as an
    /// ordinary Bot chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<crate::bot_work::BotWorkerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotInteractionKind {
    Approval,
    Clarification,
}

impl BotInteractionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Clarification => "clarification",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "approval" => Some(Self::Approval),
            "clarification" => Some(Self::Clarification),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotInteractionState {
    /// A live Runtime waiter currently owns the request.
    Pending,
    /// The Runtime no longer holds the request (for example after a restart).
    /// It is not approved and cannot be approved from this record; a fresh
    /// Runtime request is required to reconfirm the action.
    Invalidated,
    Approved,
    Denied,
    Answered,
    Skipped,
    Cancelled,
}

impl BotInteractionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Invalidated => "invalidated",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Answered => "answered",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "invalidated" => Some(Self::Invalidated),
            "approved" => Some(Self::Approved),
            "denied" => Some(Self::Denied),
            "answered" => Some(Self::Answered),
            "skipped" => Some(Self::Skipped),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending)
    }
}

/// Durable view of one Runtime approval/clarification associated with a Bot
/// session. Final authority stays with the Runtime; this row only records what
/// the user may need to see after a disconnect or restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotInteractionView {
    pub interaction_id: String,
    pub bot_id: BotId,
    pub session_id: SessionId,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub workspace_kind: BotWorkspaceKind,
    #[serde(default)]
    pub source_id: String,
    pub kind: BotInteractionKind,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub summary: String,
    pub state: BotInteractionState,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

/// The destination of an actionable item, never an authorization to act.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotAttentionKind {
    Approval,
    Clarification,
    Review,
    Task,
    TaskBudget,
    Worker,
    Grant,
    AutomationBudget,
}

/// Read-only list projection. The enclosing Bot owns the task or rule.
/// A delegated Worker may act on behalf of a different group member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotAttentionItem {
    pub key: String,
    pub kind: BotAttentionKind,
    pub summary: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_kind: Option<BotWorkspaceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
}

/// Host-side projection of one persistent Bot and its related Runtime facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotView {
    pub id: BotId,
    pub name: String,
    pub description: String,
    pub lifecycle: BotLifecycle,
    pub config: BotConfig,
    pub config_version: u64,
    pub soul: String,
    /// Present when the authoritative SOUL file failed its committed hash /
    /// integrity check. The Bot is not runnable in that state; the projection
    /// still lets the owner see and repair it through the explicit CAS API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_error: Option<String>,
    pub soul_version: u64,
    pub soul_sha256: String,
    /// Whether the runtime answering this query owns the Bot's workspace and
    /// can create/open sessions for it.
    pub accessible_here: bool,
    pub runtime_state: BotRuntimeState,
    #[serde(default)]
    pub sessions: Vec<BotSessionView>,
    #[serde(default)]
    pub pending: Vec<BotInteractionView>,
    /// Only present in List for visible, known scopes. Missing is not zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Vec<BotAttentionItem>>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotCandidate {
    pub id: BotId,
    pub name: String,
    pub lifecycle: BotLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_workspace: Option<String>,
}

/// Result of a Bot-initiated MindSpace note contribution through the existing
/// user note / commit authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotMemoryResult {
    pub ok: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotGroupMode {
    #[default]
    Manual,
    Collaborative,
    Leader,
}

/// Explicit, independently optional business budget for one Group task.
///
/// `None` means the dimension is not configured and therefore unlimited. The
/// type is deliberately distinct from [`crate::bot_automation::BotAutomationBudget`]:
/// Automation keeps its own bounded defaults; a Group never receives implicit
/// limits when the user configured none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GroupBudgetLimits {
    /// Maximum provider-reported or estimated input + output tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_model_tokens: Option<u64>,
    /// Maximum observed model requests (including unknown interrupted requests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_model_requests: Option<u32>,
    /// Maximum active execution duration in seconds (human waits excluded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_secs: Option<u64>,
}

impl GroupBudgetLimits {
    pub fn is_unset(&self) -> bool {
        self.max_model_tokens.is_none()
            && self.max_model_requests.is_none()
            && self.max_duration_secs.is_none()
    }
}

/// Which configured Group budget dimension was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GroupBudgetDimension {
    ModelTokens,
    ModelRequests,
    Duration,
}

impl GroupBudgetDimension {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ModelTokens => "model_tokens",
            Self::ModelRequests => "model_requests",
            Self::Duration => "duration",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "model_tokens" => Some(Self::ModelTokens),
            "model_requests" => Some(Self::ModelRequests),
            "duration" => Some(Self::Duration),
            _ => None,
        }
    }
}

/// Global group identity with execution context carried by
/// [`BotGroupConversation`]. Each recipient has a dedicated ordinary Bot
/// session per conversation. Only the Runtime transcript owns user messages
/// and replies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotGroup {
    pub version: u64,
    /// Explicit limits copied to future tasks. `None` means no Group business
    /// budget is configured. Existing tasks keep their original snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<GroupBudgetLimits>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_usage: Vec<BotGroupTaskUsage>,
    pub mode: BotGroupMode,
    pub leader: Option<BotId>,
    pub roles: std::collections::BTreeMap<BotId, String>,
    pub dissolved: bool,
    pub id: String,
    pub name: String,
    pub members: Vec<BotId>,
    pub sessions: std::collections::BTreeMap<BotId, SessionId>,
    pub created_at: String,
    /// Recent visible text only. Omitted on list projections.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<BotGroupMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoffs: Vec<BotGroupHandoff>,
    /// Conversations of this global Group. Each conversation binds exactly
    /// one execution context (project or projectless) and owns isolated
    /// member sessions, messages, tasks, delegations and budgets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conversations: Vec<BotGroupConversationView>,
}

/// One durable conversation of a global Group, bound to one execution context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotGroupConversationView {
    pub id: String,
    pub group_id: String,
    #[serde(default)]
    pub workspace: Option<String>,
    pub workspace_kind: BotWorkspaceKind,
    #[serde(default)]
    pub source_id: String,
    pub created_at: String,
    #[serde(default)]
    pub member_sessions: std::collections::BTreeMap<BotId, SessionId>,
}

/// One aggregate per root task, independent of the number of handoffs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotGroupTaskUsage {
    pub task_id: BotTaskId,
    /// Task budget snapshot. `None` means no business budget constrains this
    /// task (usage is still reported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<GroupBudgetLimits>,
    pub usage: crate::bot_automation::BotAutomationUsage,
    pub workers: u32,
    pub active_workers: u32,
    pub handoffs: u32,
    /// Active execution seconds (human clarification/approval waits and time
    /// before TaskStart excluded); the value compared against an explicit
    /// duration budget.
    pub elapsed_secs: u64,
    /// Wall-clock seconds since task creation, reported for transparency only.
    #[serde(default)]
    pub wall_secs: u64,
    pub exhausted: bool,
    /// Structured dimensions that reached their configured threshold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exhausted_dimensions: Vec<GroupBudgetDimension>,
}

/// A projection of a group-scoped Worker. Worker state remains authoritative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotGroupHandoff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_version: Option<u64>,
    pub sender: BotId,
    pub recipient: BotId,
    pub task_id: BotTaskId,
    pub worker_id: BotWorkerId,
    pub state: crate::bot_work::BotWorkerState,
    pub base_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotGroupMessage {
    pub member: BotId,
    pub ordinal: u64,
    pub created_at: String,
    pub from_user: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskSearchHit {
    pub id: BotTaskId,
    pub bot_id: BotId,
    pub title: String,
    pub workspace: Option<String>,
    pub workspace_kind: BotWorkspaceKind,
    pub execution_session_source: Option<String>,
    pub execution_session_id: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotRequest {
    /// Trusted-local substring search across task titles and descriptions.
    TaskSearch {
        query: String,
    },
    /// Read an existing conversation without creating a member session.
    GroupConversationGet {
        group_id: String,
        conversation_id: String,
    },
    GroupList,
    GroupCreate {
        request_id: CommandId,
        name: String,
        members: Vec<BotId>,
    },
    GroupUpdate {
        group_id: String,
        /// Set explicit per-dimension limits. Absent keeps the stored value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget: Option<GroupBudgetLimits>,
        /// Explicitly clear all Group budget limits (no business budget).
        #[serde(default)]
        clear_budget: bool,
        expected_version: u64,
        name: String,
        members: Vec<BotId>,
        roles: std::collections::BTreeMap<BotId, String>,
        mode: BotGroupMode,
        leader: Option<BotId>,
    },
    GroupDissolve {
        group_id: String,
        expected_version: u64,
    },
    GroupGet {
        group_id: String,
    },
    /// Resolve one explicit mention. Opening never submits a turn.
    GroupOpen {
        group_id: String,
        member: BotId,
        /// Existing conversation to resume. Mutually exclusive with a new
        /// explicit placement unless they resolve to the same context.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement: Option<BotSessionPlacement>,
        /// Create a new conversation even when one exists for the placement.
        #[serde(default)]
        new_conversation: bool,
    },
    List,
    Get {
        bot_ref: String,
    },
    Create {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        create: BotCreate,
    },
    Update {
        bot_ref: String,
        expected_version: u64,
        update: BotUpdate,
    },
    SetSoul {
        bot_ref: String,
        expected_version: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_soul_sha256: Option<String>,
        soul: String,
    },
    Pause {
        bot_ref: String,
        #[serde(default)]
        cancel_active: bool,
    },
    Resume {
        bot_ref: String,
    },
    Archive {
        bot_ref: String,
    },
    Delete {
        bot_ref: String,
    },
    /// Open the Bot's default Home conversation when `session_id` is absent,
    /// or create a fresh independent session when `new_session` is true.
    OpenChat {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        #[serde(default)]
        new_session: bool,
        /// Placement applies only when creating a new session; an existing
        /// session always keeps its durable execution context.
        #[serde(default)]
        placement: BotSessionPlacement,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
    },
    /// Contribute one note through the shared MindSpace proposal/commit path
    /// under the Bot's trusted principal and configured write scope.
    Remember {
        bot_ref: String,
        content: String,
    },
    /// Create a persistent business task owned by this Bot.
    TaskCreate {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        create: BotTaskCreate,
    },
    /// List a Bot's business tasks.
    TaskList {
        bot_ref: String,
        #[serde(default)]
        include_closed: bool,
    },
    /// Show one task with its linked Workers and pending interactions.
    TaskGet {
        bot_ref: String,
        task_id: BotTaskId,
    },
    /// Replace title/description/acceptance under the observed version.
    TaskUpdate {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        update: BotTaskUpdate,
        /// Trusted execution-session stamp for direct execution binding.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Start a Planned task.
    TaskStart {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        /// Trusted execution-session stamp for direct execution binding.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Apply a typed non-terminal business state transition.
    TaskSetState {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        state: BotTaskState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Trusted execution-session stamp for direct execution binding.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Verify structured evidence and close the task as Done.
    TaskComplete {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        #[serde(default)]
        evidence: Vec<BotTaskEvidence>,
        /// Trusted local user explicit acceptance of manual requirements.
        #[serde(default)]
        user_acceptance: bool,
        /// Direct-execution Bot session stamped by the trusted tool runtime
        /// (never a model input). The host verifies identity and Worker status.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Cancel the task and every active Worker it owns.
    TaskCancel {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Reopen a Done or Failed task as Planned (workers stay historical).
    TaskReopen {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Trusted local user changes or clears this group task's budget snapshot.
    /// The host re-evaluates accumulated usage; it never resets usage or
    /// bypasses a limit that still binds.
    TaskBudgetUpdate {
        bot_ref: String,
        task_id: BotTaskId,
        expected_version: u64,
        /// Remove the task's group budget limit (restores no-budget execution
        /// when the trusted user chooses so).
        #[serde(default)]
        clear: bool,
        /// Explicit per-dimension limits. Ignored when `clear` is true.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget: Option<GroupBudgetLimits>,
    },
    /// Create an independent Worker for this task.
    WorkerCreate {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        create: BotWorkerCreate,
    },
    /// Copy declared, settlement-verified Worker files into the task main
    /// workspace through a controlled Host operation. Requires explicit
    /// overwrite approval for differing existing targets.
    WorkerDeliver {
        bot_ref: String,
        task_id: BotTaskId,
        worker_id: BotWorkerId,
        paths: Vec<String>,
        #[serde(default)]
        overwrite: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        /// Trusted execution-session stamp for the Bot main session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// List this Bot's Workers, optionally filtered to one task.
    WorkerList {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<BotTaskId>,
        #[serde(default)]
        include_closed: bool,
    },
    /// Show one Worker with its durable state and result projection.
    WorkerGet {
        bot_ref: String,
        worker_id: BotWorkerId,
    },
    /// Return the latest Worker result record.
    WorkerResult {
        bot_ref: String,
        worker_id: BotWorkerId,
    },
    /// Continue the same Worker in its existing root session as a new attempt.
    WorkerContinue {
        bot_ref: String,
        worker_id: BotWorkerId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        content: String,
    },
    /// Request Runtime cancellation of the active Worker turn.
    WorkerCancel {
        bot_ref: String,
        worker_id: BotWorkerId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
    },
    /// Bounded wait until any listed Worker reaches a terminal state or time
    /// out. Never starts a model turn.
    WorkerWait {
        bot_ref: String,
        worker_ids: Vec<BotWorkerId>,
        #[serde(default)]
        timeout_ms: u32,
    },
    /// Trusted local user takes over or releases control of a Worker.
    WorkerTakeover {
        bot_ref: String,
        worker_id: BotWorkerId,
        #[serde(default)]
        release: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_version: Option<u64>,
    },
    /// Exclude a settled Worker from this task's completion requirements.
    WorkerDismiss {
        bot_ref: String,
        worker_id: BotWorkerId,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_version: Option<u64>,
    },
    /// Release a Worker's host-owned workspace after safety checks.
    WorkerCleanup {
        bot_ref: String,
        worker_id: BotWorkerId,
        #[serde(default)]
        discard_changes: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_version: Option<u64>,
    },
    /// Create one durable automation rule for this Bot.
    AutomationCreate {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        create: BotAutomationCreate,
    },
    /// Replace fields of a rule under the observed version.
    AutomationUpdate {
        bot_ref: String,
        automation_id: BotAutomationId,
        expected_version: u64,
        update: BotAutomationUpdate,
    },
    /// List this Bot's automation rules.
    AutomationList {
        bot_ref: String,
    },
    /// Show one automation rule.
    AutomationGet {
        bot_ref: String,
        automation_id: BotAutomationId,
    },
    /// Enable or pause a rule's triggers.
    AutomationSetEnabled {
        bot_ref: String,
        automation_id: BotAutomationId,
        expected_version: u64,
        enabled: bool,
    },
    /// Issue or refresh the unattended grant for a schedule-triggered rule.
    AutomationGrant {
        bot_ref: String,
        automation_id: BotAutomationId,
        #[serde(default)]
        allow_external_side_effects: bool,
    },
    /// Delete a rule. Run history and linked BotTasks stay as history.
    AutomationDelete {
        bot_ref: String,
        automation_id: BotAutomationId,
        expected_version: u64,
    },
    /// Record one trigger occurrence (manual user request or a claimed
    /// schedule occurrence) and return its idempotent run.
    AutomationTrigger {
        bot_ref: String,
        automation_id: BotAutomationId,
        request_id: CommandId,
        #[serde(default)]
        origin: BotAutomationTriggerInput,
    },
    /// List recent runs of this Bot, optionally filtered by rule.
    AutomationRuns {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        automation_id: Option<BotAutomationId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Show one run.
    AutomationRunGet {
        bot_ref: String,
        run_id: BotAutomationRunId,
    },
    /// Cancel a queued or live run.
    AutomationCancelRun {
        bot_ref: String,
        run_id: BotAutomationRunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// List recent entries of the Bot's durable event inbox.
    AutomationEvents {
        bot_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotResponse {
    Groups {
        groups: Vec<BotGroup>,
    },
    Group {
        group: BotGroup,
    },
    List {
        bots: Vec<BotView>,
    },
    Bot {
        bot: Box<BotView>,
    },
    Chat {
        bot_id: BotId,
        session_id: SessionId,
        created: bool,
        bot: Box<BotView>,
    },
    Deleted {
        bot_id: BotId,
    },
    Memory {
        bot_id: BotId,
        result: BotMemoryResult,
    },
    Task {
        task: Box<BotTaskView>,
    },
    TaskSearch {
        tasks: Vec<BotTaskSearchHit>,
    },
    Tasks {
        tasks: Vec<BotTaskView>,
    },
    Worker {
        worker: Box<BotWorkerView>,
    },
    /// Outcome of a controlled Worker delivery into the task main workspace.
    WorkerDelivery {
        delivery: Box<crate::bot_work::BotWorkerDeliveryView>,
    },
    Workers {
        workers: Vec<BotWorkerView>,
    },
    Automation {
        automation: Box<BotAutomationView>,
    },
    Automations {
        automations: Vec<BotAutomationView>,
    },
    AutomationRun {
        run: Box<BotAutomationRunView>,
    },
    AutomationRuns {
        runs: Vec<BotAutomationRunView>,
    },
    AutomationEvents {
        events: Vec<crate::bot_automation::BotAutomationEventView>,
    },
    AutomationDeleted {
        automation_id: BotAutomationId,
    },
    Error {
        /// Stable error category for client decisions (`invalid`, `conflict`,
        /// `not_found`, `ambiguous`, `wrong_workspace`, `blocked`).
        code: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_version: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        candidates: Vec<BotCandidate>,
    },
}

impl BotResponse {
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
            current_version: None,
            candidates: Vec::new(),
        }
    }
}

/// Typed identity attached to a Runtime session snapshot. `kind` is an
/// extension point; R1 emits only `"bot"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiSessionIdentity {
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Present when this Bot-owned session is a persistent Worker's execution
    /// carrier. Additive: absent on ordinary Bot chat sessions and old peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_title: Option<String>,
}
