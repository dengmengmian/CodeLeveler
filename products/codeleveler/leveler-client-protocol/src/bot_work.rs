//! Persistent Bot business tasks and Workers wire contract (R2).
//!
//! A BotTask is a durable business item owned by one Bot. A Worker is a
//! durable execution association backed by an independent root Runtime
//! session. Neither type runs an agent loop: execution, approvals, cancellation
//! and recovery stay with the existing Runtime; this module only carries the
//! typed domain view and control commands shared by CLI, TUI, Desktop and the
//! Bot's model-facing tools.

use serde::{Deserialize, Serialize};

use leveler_core::SessionId;
use leveler_model::ModelRef;

use crate::PermissionProfile;
use crate::bot::{
    BotExecutionTarget, BotId, BotInteractionView, BotRuntimeState, BotWorkspaceKind,
};

pub const BOT_TASK_TITLE_MAX_CHARS: usize = 160;
pub const BOT_TASK_DESCRIPTION_MAX_CHARS: usize = 16_000;
pub const BOT_TASK_ACCEPTANCE_MAX_ITEMS: usize = 32;
pub const BOT_TASK_ACCEPTANCE_DESCRIPTION_MAX_CHARS: usize = 2_000;
pub const BOT_TASK_EVIDENCE_MAX_ITEMS: usize = 32;

pub const BOT_WORKER_TITLE_MAX_CHARS: usize = 160;
pub const BOT_WORKER_BRIEF_MAX_CHARS: usize = 16_000;
pub const BOT_WORKER_CONTINUE_MAX_CHARS: usize = 16_000;
pub const BOT_WORKER_REASON_MAX_CHARS: usize = 2_000;

/// Bounded concurrent execution: a Bot, one BotTask and the host each admit at
/// most this many active Workers (Created/Preparing/Running/WaitingUser).
pub const BOT_WORKER_MAX_ACTIVE_PER_BOT: usize = 4;
pub const BOT_WORKER_MAX_ACTIVE_PER_TASK: usize = 4;
pub const BOT_WORKER_MAX_ACTIVE_GLOBAL: usize = 8;

/// Upper bound for an optional Worker deadline; `None` leaves the Runtime's
/// normal resource budget in force.
pub const BOT_WORKER_TIMEOUT_MAX_SECS: u64 = 24 * 60 * 60;
/// Upper bound for one `worker wait` call. Waiting is bounded so a Bot turn
/// never blocks indefinitely on a Worker.
pub const BOT_WORKER_WAIT_MAX_MS: u32 = 60_000;

/// Stable persistent BotTask identity. Never derived from the mutable title.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct BotTaskId(String);

impl BotTaskId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn generate() -> Self {
        Self(format!("btask_{}", leveler_core::ids::new_uuid_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Display for BotTaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for BotTaskId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BotTaskId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Stable persistent Worker identity. The Worker record is the association
/// between a BotTask and one independent root Runtime session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct BotWorkerId(String);

impl BotWorkerId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn generate() -> Self {
        Self(format!("bworker_{}", leveler_core::ids::new_uuid_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Display for BotWorkerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for BotWorkerId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BotWorkerId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Business lifecycle of a BotTask. This is a Bot-domain fact; it is never
/// derived from a Worker terminal, a Runtime Task outcome or model prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotTaskState {
    /// Created, no work started yet.
    Planned,
    /// Work is in progress (a Worker is active or the Bot is executing the task).
    Working,
    /// No Worker is active; results are ready for coordination/verification.
    Waiting,
    /// A human decision or pending approval/clarification is required.
    NeedsUser,
    /// Waiting on an external condition or an explicit block.
    Blocked,
    /// Business completion was verified and accepted.
    Done,
    /// The task ended without delivery.
    Failed,
    /// Cancelled by control; no worker remains active.
    Cancelled,
    /// Cancellation requested; linked active Workers are settling.
    Cancelling,
}

impl BotTaskState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::NeedsUser => "needs_user",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Cancelling => "cancelling",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "planned" => Some(Self::Planned),
            "working" => Some(Self::Working),
            "waiting" => Some(Self::Waiting),
            "needs_user" => Some(Self::NeedsUser),
            "blocked" => Some(Self::Blocked),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "cancelling" => Some(Self::Cancelling),
            _ => None,
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// Business state of a Worker, projected from durable Worker records plus real
/// Runtime execution facts. `Running` is only reported while the Runtime
/// actually owns a live turn for the Worker session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotWorkerState {
    /// Creation intent persisted; workspace/session may not exist yet.
    Created,
    /// Workspace and/or independent root session are being prepared.
    Preparing,
    /// The Runtime owns a live Worker turn.
    Running,
    /// The Worker turn is waiting for a human approval/clarification.
    WaitingUser,
    /// Runtime terminal recorded success.
    Completed,
    /// Runtime terminal recorded failure/blocked/incomplete.
    Failed,
    /// Runtime terminal recorded explicit cancellation.
    Cancelled,
    /// Process/host interruption left the attempt interrupted.
    Interrupted,
    /// The outcome cannot be established or attributed; never treated as success.
    Unknown,
}

impl BotWorkerState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Preparing => "preparing",
            Self::Running => "running",
            Self::WaitingUser => "waiting_user",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "created" => Some(Self::Created),
            "preparing" => Some(Self::Preparing),
            "running" => Some(Self::Running),
            "waiting_user" => Some(Self::WaitingUser),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "interrupted" => Some(Self::Interrupted),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// Creation is still in flight (a cancellation may abort it before any
    /// model request runs).
    pub const fn is_preparing(self) -> bool {
        matches!(self, Self::Created | Self::Preparing)
    }

    /// The Worker owns or may soon own a live Runtime turn.
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Created | Self::Preparing | Self::Running | Self::WaitingUser
        )
    }

    /// A settled state reaches its result from a Runtime terminal or explicit
    /// unrecoverable evidence; it is never reached by assumption.
    pub const fn is_settled(self) -> bool {
        !self.is_active()
    }
}

/// Workspace kind a Worker executes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BotWorkerWorkspaceKind {
    /// The Bot's own workspace; requires explicit user choice and is
    /// serialized to one active Worker per Bot.
    Shared,
    /// An existing or host-provisioned isolated task directory (also used for
    /// non-git projects).
    Directory,
    /// A dedicated git worktree on its own Worker branch based at a recorded
    /// commit.
    Worktree,
}

impl BotWorkerWorkspaceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Directory => "directory",
            Self::Worktree => "worktree",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "shared" => Some(Self::Shared),
            "directory" => Some(Self::Directory),
            "worktree" => Some(Self::Worktree),
            _ => None,
        }
    }
}

/// Workspace selection for a new Worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotWorkerWorkspaceRequest {
    /// Host selects isolation: a git worktree when the Bot workspace is a git
    /// repository, otherwise a host-provisioned isolated directory.
    #[default]
    Default,
    /// A git worktree based at `base_ref` (default: HEAD of the Bot workspace).
    Worktree {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_ref: Option<String>,
    },
    /// An existing directory. Only a trusted local user may select an
    /// arbitrary path; a Bot model tool cannot.
    Directory { path: String },
    /// Share the Bot's own workspace. Trusted local user only, serialized to a
    /// single active Worker per Bot.
    Shared,
}

/// Structured acceptance requirement of a BotTask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotTaskCheck {
    /// A Worker on this task settled with a Runtime success terminal. When
    /// `worker_id` is absent the Host resolves it through the task's own
    /// trusted Worker association (no model guessing before creation).
    WorkerCompleted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worker_id: Option<BotWorkerId>,
    },
    /// A regular file exists inside the referenced (or task-associated) Worker
    /// workspace and matches that Worker's settlement digest.
    DeliverableFile {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worker_id: Option<BotWorkerId>,
        /// Workspace-relative path; absolute paths and escapes are refused.
        path: String,
        #[serde(default = "default_min_bytes")]
        min_bytes: u64,
    },
    /// A regular file exists inside the task's authorized main workspace and
    /// was produced by the task's bound direct-execution Bot session or by a
    /// controlled delivery of a Worker's settlement-verified file.
    WorkspaceFile {
        path: String,
        #[serde(default = "default_min_bytes")]
        min_bytes: u64,
    },
    /// Trusted structured Runtime verification: the referenced Worker's
    /// settled verification report reached `verified`, and when `command` is
    /// given the matching verified record exited 0. No generated file is
    /// required for this check.
    VerificationPassed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worker_id: Option<BotWorkerId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// Requires explicit trusted-user acceptance; a Bot model cannot satisfy it.
    Manual { description: String },
}

fn default_min_bytes() -> u64 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskAcceptance {
    pub id: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<BotTaskCheck>,
}

/// Concrete evidence offered with a completion request. The host verifies
/// every reference mechanically before it can move a task to Done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotTaskEvidence {
    /// The referenced Worker settled successfully.
    Worker { worker_id: BotWorkerId },
    /// A file exists in the referenced Worker's workspace.
    File {
        worker_id: BotWorkerId,
        path: String,
    },
    /// A file exists in the task's authorized main workspace, bound to the
    /// task's direct-execution Bot session. Trusted local users may also use
    /// this evidence when verifying a task with an established session bind.
    WorkspaceFile { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskCreate {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance: Vec<BotTaskAcceptance>,
    /// Optional task workspace for non-git/directory work. Trusted local user
    /// input only; a Bot model tool cannot choose an arbitrary path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Bound Bot main session for direct-execution workspace evidence. The
    /// model-facing tool stamps the real ToolContext session; the host still
    /// verifies identity, Bot ownership and non-Worker status before using it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<Vec<BotTaskAcceptance>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotWorkerCreate {
    pub task_id: BotTaskId,
    pub title: String,
    /// Self-contained work instructions for this Worker. It is context, never
    /// a permission grant and never a second mutable SOUL.
    pub brief: String,
    #[serde(default)]
    pub workspace: BotWorkerWorkspaceRequest,
    /// Optional explicit model for the Worker; validated against configured
    /// models. Omitted inherits the Bot's configured model/default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    /// Read-only Worker: write/command tools are removed from its surface.
    #[serde(default)]
    pub read_only: bool,
    /// Optional wall-clock deadline after which the host requests cancellation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Tools the caller explicitly requires this Worker to be able to use.
    /// The host rejects creation before starting a Worker when the effective
    /// permission intersection lacks any of them. Empty means no explicit
    /// requirement (a reasoning-only Worker may legitimately have no tools).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskEvidenceView {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<BotWorkerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    pub verified: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskCheckResult {
    pub id: String,
    pub description: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskCompletionView {
    pub completed_by: String,
    pub completed_at: String,
    pub user_acceptance: bool,
    #[serde(default)]
    pub evidence: Vec<BotTaskEvidenceView>,
    #[serde(default)]
    pub checks: Vec<BotTaskCheckResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotWorkerWorkspaceView {
    pub kind: BotWorkerWorkspaceKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    /// `pending | ready | failed | released`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotWorkerResultView {
    /// Declared delivery paths observed in the specialist workspace at
    /// settlement. A missing digest cannot attest a later revision.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub delivery_sha256: std::collections::BTreeMap<String, String>,
    pub worker_id: BotWorkerId,
    pub task_id: BotTaskId,
    pub attempt: u32,
    pub attempt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub state: BotWorkerState,
    /// Raw Runtime terminal outcome (`completed`, `failed`, `cancelled`, …).
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Bounded excerpt of the Worker's last assistant message. Model output is
    /// a reference for the Bot's review, never completion evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Runtime completion-contract verification record, when the Runtime
    /// produced one. Never fabricated by the Bot domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_kind: Option<BotWorkerWorkspaceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_dirty: Option<bool>,
    #[serde(default)]
    pub modified_files: Vec<String>,
    #[serde(default)]
    pub commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotWorkerView {
    /// Fixed task execution target from which this Worker's workspace was
    /// derived. Projectless tasks cannot create file/command Workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_target: Option<BotExecutionTarget>,
    /// Recorded Runtime usage across attempts of this Worker session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::bot_automation::BotAutomationUsage>,
    /// Usage charged to the originating run, frozen at a settled takeover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributed_usage: Option<crate::bot_automation::BotAutomationUsage>,
    pub id: BotWorkerId,
    pub bot_id: BotId,
    pub task_id: BotTaskId,
    pub title: String,
    pub brief: String,
    pub state: BotWorkerState,
    pub version: u64,
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    pub permission_mode: PermissionProfile,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    pub workspace: BotWorkerWorkspaceView,
    pub cancel_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
    /// `bot` or the trusted local user control identity while taken over.
    pub controlled_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_over_at: Option<String>,
    pub dismissed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_reason: Option<String>,
    pub pending_count: u32,
    pub runtime_state: BotRuntimeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<BotWorkerResultView>>,
    pub created_by: String,
    /// Latest task version observed when this Worker view was projected; lets
    /// the model avoid an inspect round only to learn a Host projection bump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_version: Option<u64>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// One declared deliverable produced by a controlled Worker delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotDeliveredFileView {
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// `written | already_current`
    pub status: String,
}

/// Result of a controlled Worker-to-main-workspace delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotWorkerDeliveryView {
    pub task_id: BotTaskId,
    pub worker_id: BotWorkerId,
    pub attempt: u32,
    #[serde(default)]
    pub files: Vec<BotDeliveredFileView>,
    /// Task version observed after this delivery, so the caller does not need
    /// a separate task_inspect round only to learn the Host projection state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_version: Option<u64>,
    /// Host-derived completion blockers after this delivery (same authority as
    /// task completion; empty means no blocker was found at projection time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_blockers: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BotTaskView {
    pub id: BotTaskId,
    pub bot_id: BotId,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub acceptance: Vec<BotTaskAcceptance>,
    pub state: BotTaskState,
    pub version: u64,
    pub cancel_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// Fixed execution target project, or `None` for a projectless task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Explicit target kind so `None` always means projectless for a v2 task
    /// rather than "unknown" or "resolve from Bot default".
    #[serde(default)]
    pub workspace_kind: BotWorkspaceKind,
    /// Source store that owns the bound direct-execution session, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_session_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<BotTaskCompletionView>,
    #[serde(default)]
    pub workers: Vec<BotWorkerView>,
    #[serde(default)]
    pub pending: Vec<BotInteractionView>,
    /// Bound direct-execution Bot session, once established by the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_session_id: Option<SessionId>,
    /// Present when an R3 automation rule created this task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_automation_id: Option<String>,
    /// Present when this group task has an explicit budget snapshot. Absent
    /// means no Group business budget constrains it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_budget: Option<crate::bot::GroupBudgetLimits>,
    /// Current usage/dimensions for a budgeted group task; absent when no
    /// budget exists (clients/models never see fabricated remaining caps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_budget_usage: Option<crate::bot::BotGroupTaskUsage>,
    /// Host-derived reasons this task cannot complete right now. Computed for
    /// single-task reads (`TaskGet` and task mutations); absent on list
    /// projections to keep them cheap. An empty list means no blocker was
    /// found at projection time and is not completion authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_blockers: Option<Vec<String>>,
}

/// Durable wake-delivery retry bound. A failed wake admission is retried with
/// exponential backoff up to this many attempts, then recorded as `failed`
/// with its error instead of retrying silently forever.
pub const BOT_EVENT_MAX_DELIVERY_ATTEMPTS: u32 = 5;
pub const BOT_EVENT_DELIVERY_BACKOFF_BASE_SECS: u64 = 5;
pub const BOT_EVENT_DELIVERY_BACKOFF_MAX_SECS: u64 = 300;

/// Backoff before retry attempt `attempts` (1-based) of a failed wake
/// admission. Pure arithmetic so tests and the store agree on the schedule.
pub fn event_delivery_backoff_secs(attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(16);
    let base = BOT_EVENT_DELIVERY_BACKOFF_BASE_SECS.saturating_mul(1u64 << shift);
    base.min(BOT_EVENT_DELIVERY_BACKOFF_MAX_SECS)
}
