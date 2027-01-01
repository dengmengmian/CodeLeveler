//! [`AppState`] — the single source of truth the renderer reads and the reducer
//! mutates. Nothing else writes it directly .

use std::collections::{HashMap, VecDeque};

use leveler_client_protocol::{
    AttachmentRef, ClientCommand, CommandId, ModelRef, NotificationLevel, PermissionProfile,
    RuntimeLinkFailureKind, RuntimeStatus, SessionId, UiApprovalRequest, UiCheckpoint,
    UiClarificationRequest, UiDiff, UiPlan, UiReviewReport, UiSessionSummary,
};

use crate::composer::Composer;
use crate::i18n::{Locale, UiText};
use crate::layout::{SplitFocus, SplitLayout};
use crate::overlay::Overlay;
use crate::screen::{Screen, ToolsScreenState};
use crate::theme::Theme;
use crate::transcript::TranscriptState;

/// A turn input (message, steer, `/goal`) the runtime has not answered yet.
///
/// `command_id` belongs to the logical command, not to one transport attempt:
/// every retry re-sends this exact id, and the runtime's durable command
/// receipt makes those retries one dispatch. Only the runtime's answer —
/// delivered or rejected — removes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubmission {
    pub command_id: CommandId,
    pub command: ClientCommand,
    /// The first attempt ended without an answer. The event loop keeps
    /// re-delivering the same envelope; until it settles, no new turn input is
    /// sent, because this one may already be running.
    pub unconfirmed: bool,
    /// [`AppState::settled_turns`] when the command was dispatched. A snapshot
    /// captured at admission cannot know about a turn that settled after it.
    pub settled_turns: u64,
}

/// A runtime request that must eventually be answered by the user. Parked in
/// [`AppState::pending_interactions`] while another overlay holds the screen —
/// both kinds block their tool call in the runtime until answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingInteraction {
    Approval(UiApprovalRequest),
    Clarification {
        request: UiClarificationRequest,
        /// Pictures staged for this answer. A failed delivery restores the
        /// question with them instead of dropping what the person attached.
        attachments: Vec<leveler_client_protocol::AttachmentRef>,
        /// The words and picks the person had entered when delivery was
        /// attempted. A failed or timed-out send reopens this draft; a blank
        /// question would silently discard input they already gave. `None`
        /// while the runtime merely announced the question.
        draft: Option<crate::overlay::clarification::ClarificationDraft>,
    },
    DefinitionTrust(Box<leveler_client_protocol::UiDefinitionTrustRequest>),
}

impl PendingInteraction {
    /// Stable map key for sticky command-id retries.
    pub fn request_key(&self) -> String {
        match self {
            Self::Approval(r) => format!("a:{}", r.id.as_str()),
            Self::Clarification { request, .. } => format!("c:{}", request.id.as_str()),
            Self::DefinitionTrust(r) => format!("d:{}", r.id.as_str()),
        }
    }
}

/// Static boot info the runtime snapshot does not carry.
#[derive(Debug, Clone)]
pub struct Boot {
    pub session_id: SessionId,
    pub user: String,
    pub version: String,
    /// Whether to show the welcome header for this (new) session.
    pub show_welcome: bool,
    /// Where to persist the composer draft across restarts (spec §24).
    pub draft_path: Option<std::path::PathBuf>,
    /// Where to persist the input history across restarts (JSON array).
    pub history_path: Option<std::path::PathBuf>,
    /// The active model's context window in tokens (for the context gauge).
    pub context_window: u32,
    /// UI language (resolved once at process start).
    pub locale: Locale,
    /// In-repo config files present but ignored for lack of trust, as display
    /// paths. Resolved by the composition root; see [`AppState::untrusted_config`].
    pub untrusted_config: Vec<String>,
    /// The session's Thinking Level, in the user's own vocabulary, as the
    /// runtime projected it. `None` when the runtime has not supplied one — the
    /// chip must not invent a level, and must never render a provider's own
    /// parameter instead.
    pub thinking: Option<leveler_client_protocol::UiThinkingState>,
    /// A startup fact the runtime decided while creating this session that the
    /// person must see — today, the persisted default model was not resolvable
    /// here and a configured model was used instead. It travels through the
    /// launcher because the runtime's own event stream has no subscriber yet at
    /// the moment the session is created, so a notice emitted there is lost.
    pub model_notice: Option<String>,
}

/// A transient status-line notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub level: NotificationLevel,
    pub message: String,
}

/// The exit decision's own state. Runtime facts live in the impact it carries;
/// this is only what the client is doing about them.
#[derive(Debug, Default)]
pub struct ExitState {
    /// Monotonic request id. A snapshot read that finishes after the dialog was
    /// dismissed (or replaced) is ignored instead of reopening a stale prompt.
    pub generation: u64,
    /// An exit-impact snapshot is in flight. Repeated exit keys are ignored
    /// until it answers, so a rapid burst cannot open two dialogs.
    pub inspecting: bool,
    /// The impact the user confirmed "continue" against. After the re-check,
    /// any execution not in this set makes the earlier decision incomplete.
    pub pending_continue: Option<crate::exit::ExitImpact>,
    /// How many executions were left running when the client exited. Read by
    /// the launcher after the terminal is restored.
    pub continued_count: usize,
    /// The stop path could not confirm every task had ended before a forced
    /// (terminal-loss) exit. Reported after the terminal is restored; never
    /// presented as a completed stop.
    pub stop_unconfirmed: Option<String>,
}

/// Which workbench region owns ↑/↓ and related keys.
///
/// - [`Input`](WorkbenchFocus::Input): history browse, typing
/// - [`Conversation`](WorkbenchFocus::Conversation): viewport scroll
/// - [`Goal`](WorkbenchFocus::Goal): header goal summary (Enter opens detail)
/// - [`Plan`](WorkbenchFocus::Plan): one-line plan summary (Enter opens detail)
/// - [`Activity`](WorkbenchFocus::Activity): compact activity rows (Enter opens detail)
/// - [`Background`](WorkbenchFocus::Background): the footer's aggregated
///   background summary (Enter opens the background-jobs list)
/// - [`Command`](WorkbenchFocus::Command): the transcript's running command
///   rows (Enter toggles output, `x` stops the focused execution)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkbenchFocus {
    #[default]
    Input,
    Conversation,
    Goal,
    Plan,
    Activity,
    /// The 待发送 list above the composer.
    Pending,
    /// A running command row in the transcript holds the keyboard focus.
    Command,
    /// The footer's aggregated background-jobs summary holds the focus.
    Background,
}

/// One keyboard-selectable execution in the transcript. A model tool call and
/// a user-typed `!command` share the Command focus — both are stoppable rows
/// with an output drawer, but their ids and cancel commands differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandTarget {
    /// A running agent tool call, addressed by its protocol id.
    Call(leveler_client_protocol::ToolCallId),
    /// A user-typed local command, addressed by its execution id.
    UserShell(leveler_core::UserShellId),
}

/// A stoppable execution and where it lives in the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppableCommand {
    pub item: usize,
    /// Call index inside the item's `ToolGroup`; `None` for a user shell.
    pub call: Option<usize>,
    pub target: CommandTarget,
}

/// Background-process chrome derived from `BackgroundTaskStarted`.
///
/// `started_elapsed_secs` is the turn clock when the TUI applied the start
/// event — a projection timestamp, not a process clock, and never refreshed
/// by redraws. A terminal event marks the entry terminal in place so its
/// Activity row and detail stay reopenable; finished entries are bounded by
/// `activity::MAX_TERMINAL_BACKGROUND`. Historical completion also belongs to
/// the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTaskChrome {
    pub label: String,
    pub started_elapsed_secs: u64,
    /// Whether this view observed the start, so the elapsed time is real. A
    /// record materialized from a durable snapshot has no start clock; its
    /// duration is shown as unknown rather than invented.
    pub started_known: bool,
    /// `None` while Running. `Some(true)` completed ok; `Some(false)` failed or
    /// was stopped — read [`Self::stopped`] to tell those apart.
    pub ok: Option<bool>,
    /// The runtime's authoritative `Killed` terminal state: a user/agent cancel
    /// or session cleanup. A stopped task is not a failure, whatever its exit
    /// code. Never inferred from `exit_code` in the presentation layer.
    pub stopped: bool,
    /// The runtime could not establish the terminal state. Never rendered as
    /// running, failed, or stopped.
    pub unknown: bool,
    /// The task started, but the boot that hosted it is gone and no terminal
    /// record exists. The process may have died with that runtime; nothing
    /// here claims either completion or failure.
    pub lost: bool,
    /// Two durable starts share this task id, so neither the live process nor
    /// a terminal record can be attributed to one of them safely.
    pub conflict: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    /// The process-group leader's OS pid, from the runtime's start/reconcile
    /// fact. Display only: the TUI never signals a pid; stopping still goes
    /// through the runtime's cancellation command.
    pub pid: Option<u32>,
    /// When this view last applied an output chunk. A projection freshness
    /// clock — "how long since the screen last moved" — never a process fact.
    /// `None` until the first chunk.
    pub last_output_at: Option<std::time::Instant>,
    /// Output retained from authoritative events. Empty means none arrived.
    pub output: String,
    /// Readiness evidence the runtime observed in this task's own output while
    /// it kept running. Never inferred from the command line, the clock, or the
    /// exit code: it is absent until a caller waited for a real signal.
    pub ready: Option<String>,
}

impl BackgroundTaskChrome {
    pub fn running(label: impl Into<String>, started_elapsed_secs: u64) -> Self {
        Self {
            label: label.into(),
            started_elapsed_secs,
            started_known: true,
            ok: None,
            stopped: false,
            unknown: false,
            lost: false,
            conflict: false,
            exit_code: None,
            duration_ms: None,
            pid: None,
            last_output_at: None,
            output: String::new(),
            ready: None,
        }
    }

    /// Readiness was observed and the process is still running. A ready task is
    /// NOT a completed one: only `ok` says how it ended.
    pub fn is_ready(&self) -> bool {
        self.is_running() && self.ready.is_some()
    }

    pub fn is_running(&self) -> bool {
        self.ok.is_none()
    }

    /// Terminal and unsuccessful because the work itself failed — not because
    /// it was stopped. The jobs list and the task's recorded outcome read
    /// this; it is a record, not a session-level fault.
    pub fn is_failed(&self) -> bool {
        self.ok == Some(false) && !self.stopped && !self.unknown
    }
}

/// A task's terminal outcome, projected from the runtime facts the chrome
/// carries. The single place the UI reads "how did it end".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundOutcome {
    Running,
    Completed,
    Failed,
    Stopped,
    /// The hosting boot ended with no terminal fact. Never read as completed.
    Lost,
    /// The task id matches more than one durable start. Never attributed.
    Conflict,
    Unknown,
}

impl BackgroundTaskChrome {
    pub fn outcome(&self) -> BackgroundOutcome {
        if self.conflict {
            return BackgroundOutcome::Conflict;
        }
        if self.lost {
            return BackgroundOutcome::Lost;
        }
        if self.unknown {
            return BackgroundOutcome::Unknown;
        }
        match self.ok {
            None => BackgroundOutcome::Running,
            Some(true) => BackgroundOutcome::Completed,
            Some(false) if self.stopped => BackgroundOutcome::Stopped,
            Some(false) => BackgroundOutcome::Failed,
        }
    }
}

/// An active model-round retry, held while the runtime waits out its backoff.
///
/// The runtime owns the decision and the delay; this is only the live view of
/// it. `retry_at` is the wall-clock instant the next attempt will start, so the
/// status line can count down to the ACTUAL delay the scheduler is using —
/// never a second, guessed number.
#[derive(Debug, Clone, PartialEq)]
pub struct Reconnecting {
    /// The retry about to happen (1-based).
    pub attempt: u32,
    pub max_attempts: u32,
    /// The backoff the runtime announced for this retry.
    pub delay: std::time::Duration,
    /// When the next attempt starts (`now + delay` at event time).
    pub retry_at: std::time::Instant,
    /// Structured failure that triggered this retry, when the runtime sent
    /// one. Presentation reads its typed category/code; it is never a second
    /// error store.
    pub failure: Option<leveler_client_protocol::UiFailure>,
}

impl Reconnecting {
    /// Whole seconds until the next attempt starts, saturating at zero.
    pub fn remaining_secs(&self) -> u64 {
        self.remaining_secs_at(std::time::Instant::now())
    }

    pub fn remaining_secs_at(&self, now: std::time::Instant) -> u64 {
        self.retry_at.saturating_duration_since(now).as_secs()
    }
}

/// Transport-level link state observed from the runtime connection. The
/// transport owns the reconnect policy and the runtime owns the session lifecycle.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum RuntimeLinkView {
    #[default]
    Connected,
    Reconnecting {
        attempt: u32,
        max_attempts: Option<u32>,
        retry_at: std::time::Instant,
    },
    Incompatible {
        failure: leveler_client_protocol::RuntimeLinkFailure,
    },
    Unavailable {
        failure: leveler_client_protocol::RuntimeLinkFailure,
    },
}

impl RuntimeLinkView {
    pub(crate) fn build_mismatch(&self) -> bool {
        matches!(self, Self::Incompatible { failure } if failure.kind == RuntimeLinkFailureKind::BuildMismatch)
    }

    pub fn remaining_secs(&self) -> u64 {
        self.remaining_secs_at(std::time::Instant::now())
    }

    pub fn remaining_secs_at(&self, now: std::time::Instant) -> u64 {
        match self {
            Self::Reconnecting { retry_at, .. } => {
                retry_at.saturating_duration_since(now).as_secs()
            }
            _ => 0,
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// How long the brief "Reconnected" confirmation owns the status line after a
/// retry attempt starts again.
pub const RECONNECTED_NOTICE: std::time::Duration = std::time::Duration::from_secs(3);

/// The whole UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionFilter {
    /// The default list: sessions that are not archived.
    #[default]
    Active,
    /// Only archived sessions; every row is still fully readable.
    Archived,
    /// Both, so an archived session can be found without changing filters.
    All,
}

impl SessionFilter {
    pub fn label(self, t: &crate::i18n::UiText) -> &'static str {
        match self {
            Self::Active => t.sessions_filter_active,
            Self::Archived => t.sessions_filter_archived,
            Self::All => t.sessions_filter_all,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Active => Self::Archived,
            Self::Archived => Self::All,
            Self::All => Self::Active,
        }
    }

    pub fn includes(self, archived: bool) -> bool {
        match self {
            Self::Active => !archived,
            Self::Archived => archived,
            Self::All => true,
        }
    }
}

/// A logical list object under the pointer. The screen is part of the value:
/// the same row key on another page must not inherit the hover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListHover {
    pub screen: Screen,
    pub key: String,
}

/// The last split geometry a page painted. Mouse handling uses this exact
/// rect, so a click can never be resolved against a layout the user cannot
/// see. The host does not own it; every page republishes it each frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageSplit {
    pub screen: Screen,
    pub layout: SplitLayout,
}

#[derive(Debug)]
pub struct AppState {
    pub running: bool,
    /// Terminal-native welcome PNG cache; absent in offscreen and unsupported terminals.
    pub(crate) welcome_image: Option<crate::splash::NativeMascot>,
    /// Presentation-only tip chosen once per launch, stable across session switches.
    pub(crate) welcome_tip: usize,
    /// False once the event subscription closes. Commands stay disabled until
    /// the user exits and reconnects, avoiding a write-only UI.
    pub runtime_connected: bool,
    /// The connected runtime is a known-different build. This is a persistent
    /// fact with its own issue row: a dismissing notice must not erase it, and
    /// only observing a matching build clears it.
    pub runtime_version_mismatch: bool,
    /// The last known build serving this client, for the mismatch row's
    /// diagnostic line. `None` until a known identity is observed.
    pub runtime_build: Option<leveler_client_protocol::BuildIdentity>,
    /// Version of metadata actually rendered from a runtime snapshot.
    pub snapshot_version: Option<i64>,
    /// Turn-terminal events this client has applied. A command confirmation
    /// carries a snapshot taken before it could observe these, so comparing
    /// the count tells the client its live view is the newer one.
    pub settled_turns: u64,
    pub session_id: SessionId,
    /// The runtime's session list no longer contained the current session.
    ///
    /// Set from `SessionList` (another client deleted it, or this client
    /// deleted the current one and has not switched yet); cleared by the next
    /// `SessionOpened`. While true, typed input is refused instead of being
    /// sent to a session the runtime no longer has.
    pub session_deleted: bool,
    pub transcript: TranscriptState,
    /// Which conversation surface owns the viewport and the composer. One
    /// field decides both, so they cannot disagree about who is focused.
    pub surface: crate::btw::SurfaceFocus,
    /// The `/btw` side thread: its own conversation, draft and generation
    /// state. Never part of the main transcript, and never merged into the
    /// main run's context.
    pub btw: crate::btw::BtwThread,
    /// Background task id → chrome, remembered from the start event so the
    /// status line can name what is running and its exit can name what
    /// finished. The exit event carries only the id. A terminal entry is kept
    /// until the next turn boundary so its Activity row and detail stay
    /// reopenable; running entries are pruned when the authoritative active
    /// set excludes them, and the whole map is cleared on session switch.
    /// Presentation-only; the runtime remains the lifecycle authority.
    pub background_task_labels: HashMap<String, BackgroundTaskChrome>,
    /// The crash window's evidence, straight from the runtime snapshot. Empty
    /// means the runtime holds no recovery gate for this session. Presentation
    /// only: the runtime enforces the gate, and releasing it takes this
    /// client's explicit `AcknowledgeCrashWindow` command.
    pub interrupted_tool_calls: Vec<leveler_client_protocol::UiInterruptedToolCall>,
    /// Call ids this client already acknowledged. A late `TurnFailed` carrying
    /// the same recovery stop must not resurrect evidence the runtime already
    /// closed.
    pub recovery_acknowledged_calls: Vec<String>,
    /// The snapshot version at which provisional evidence (a typed
    /// `RecoveryStop`, not yet a snapshot) was recorded. A snapshot at or below
    /// this version cannot have observed the rejection, so it must not clear
    /// the evidence; a later one is authoritative.
    pub recovery_evidence_version: Option<i64>,
    /// A `/recover` asked the runtime for a fresh snapshot because this client
    /// held no evidence. The next `SessionOpened` decides what to show.
    pub recovery_resync_pending: bool,
    /// Multi-agent view model: what each child is for and what the parent did
    /// with what it produced. Built from events, never from prose.
    pub team: crate::multi_agent::TaskTeamView,
    /// Goals that still owe work, loaded on request (long-goal P2).
    ///
    /// Read-only. There is no action attached and no command to attach one to:
    /// resume is a policy the runtime has not decided.
    pub unfinished_goals: Vec<leveler_client_protocol::UiUnfinishedGoal>,
    pub composer: Composer,
    pub history_search: Option<crate::history_search::HistorySearch>,
    pub help: crate::help::HelpSearch,
    /// The structured next step offered as ghost text after a turn ends, or
    /// `None`. Presentation state only: see [`crate::suggestion`] — it is not
    /// composer content, not a draft, not history, and never submitted on its
    /// own. Ephemeral and never persisted.
    pub prompt_suggestion: Option<String>,
    /// Whether an asynchronously generated suggestion may still land for the
    /// current idle input window. Any user edit closes the window so a late
    /// model response cannot reappear after the user dismissed it.
    pub prompt_suggestion_allowed: bool,
    /// A recap request has fired and its response may still be displayed.
    /// A new turn closes this acceptance window. Typing does not.
    pub away_summary_pending: bool,
    /// The user left the conversation view (or the app's current session)
    /// while a turn was running. A turn that settles after this owes one
    /// recap when the user is looking at the conversation again.
    pub away_during_turn: bool,
    /// A turn settled while its conversation view was not visible (or the
    /// session was left mid-turn); the recap is requested when the user
    /// returns to the conversation instead of while the row is hidden.
    pub recap_pending_until_visible: bool,
    /// Session left while its turn was still running. Returning to it asks
    /// for one recap of the work that finished while the user was away.
    pub left_busy_session: Option<leveler_client_protocol::SessionId>,
    pub theme: Theme,
    /// Terminal size (cols, rows).
    pub size: (u16, u16),

    /// The active full-screen view (Conversation by default).
    pub active_screen: Screen,
    pub tools_screen: ToolsScreenState,
    pub trace: crate::observability::TraceView,
    /// Context section of the Context & Usage page: the latest runtime
    /// accounting snapshot and presentation-only disclosure/selection.
    pub context: crate::context::ContextView,
    /// Usage section of the same page: the runtime's aggregated ledger report
    /// for one scope. Never derived from the context snapshot.
    pub usage: crate::usage::UsageView,
    /// Which section of the Context & Usage page the reader is working in.
    /// `/context` and `/usage` position it; `Tab` moves it to Usage.
    pub stats_section: crate::screen::StatsSection,
    /// One-shot request for the page to reveal a section on its next paint
    /// (the `/context` vs `/usage` entry point, or a scope switch).
    pub stats_reveal: Option<crate::screen::StatsSection>,
    /// `/clean` page state: scan/cleanup stage, the plan, and the result.
    /// Presentation-only; the CLI host owns the scan and the deletion.
    pub clean: crate::clean::CleanState,
    /// `/trust` page: discovered definitions, selection and previews.
    pub trust: crate::trust::TrustState,
    /// `/skills` page: the resolved registry's rows, search/filter/detail and
    /// the durable enable/disable action. The runtime still owns loading.
    pub skills_page: crate::skills::SkillsState,
    /// `/schedules`: a view over the runtime's scheduled-automation API. The
    /// page owns no definitions, runs or grants; it only holds their last
    /// authoritative projection and the query ids it is waiting on.
    pub schedule: crate::schedules::ScheduleState,
    /// `/bots`: persistent Bot management page state.
    pub bots: crate::bots::BotsState,
    /// `/bot-tasks`: Bot business tasks page state.
    pub bot_tasks: crate::bot_work::BotTasksState,
    /// `/bot-workers`: Bot persistent Workers page state.
    pub bot_workers: crate::bot_work::BotWorkersState,
    /// `/bot-automations`: one Bot's automation rules and runs.
    pub bot_automations: crate::bot_automation::BotAutomationsState,
    /// Durable product identity attached to the open session (Bot in R1).
    pub session_identity: Option<leveler_client_protocol::UiSessionIdentity>,
    /// `/memory`: a view over the runtime's memory API. Presentation only; the
    /// store, capture queue and tombstones stay with the runtime.
    pub memory: crate::memory::MemoryState,
    /// `/memory` in MindSpace mode: typed projection of the knowledge Space.
    pub mindspace: crate::mindspace::MindSpaceState,
    /// `/tasks`: a read-only aggregation over session, goal, child, background,
    /// schedule and global-session facts the runtime already owns. No second
    /// lifecycle lives here.
    pub tasks: crate::tasks::TasksState,
    /// `/doctor`: structured diagnostics. Local facts are recomputed from this
    /// state; the runtime-owned checks arrive from `QueryDiagnostics`.
    pub doctor: crate::doctor::DoctorState,
    /// `/mcp`: server status and management, read from the runtime authority.
    pub mcp: crate::mcp::McpState,
    /// `/settings`: the runtime's effective settings projection.
    pub settings: crate::settings::SettingsState,

    /// Active plan from the current run, if any. Terminal plans move into the
    /// transcript and never remain in this slot.
    pub plan: Option<UiPlan>,
    /// Transcript item index of the historical plan opened in Plan Detail.
    /// `None` selects the current/latest plan; the plan data itself stays in
    /// the transcript item, so this is navigation state only.
    pub plan_detail_item: Option<usize>,
    /// The report page's loaded review, if any. The durable review row is the
    /// authority; this is only the last response this client received.
    pub review_report: Option<UiReviewReport>,
    /// Correlation id of the report query in flight.
    pub review_query: Option<CommandId>,
    /// Correlation id of the review-history query in flight.
    pub review_history_query: Option<CommandId>,
    /// Last-painted review card hit regions: (row, x_start, x_end, review id).
    pub review_hits: Vec<(u16, u16, u16, String)>,
    /// The focus text a `/review` carried when the runtime asked which object
    /// to review. It is restored onto the next `/review` so choosing a scope
    /// does not discard what the person wrote.
    pub review_scope_focus: Option<String>,
    /// Correlation id of the scope-facts query a bare `/review` opened. Its
    /// answer refreshes the picker with the workspace's real Git state; a
    /// stale answer is ignored.
    pub review_scope_query: Option<CommandId>,
    /// The Git facts the open scope picker was built from. The branch row
    /// carries the upstream it recommends, so confirming it starts exactly
    /// that comparison.
    pub review_scope_facts: Option<leveler_client_protocol::UiReviewScopeFacts>,
    /// A `/review @model <ref>` override that must survive the scope picker.
    /// The model is part of the request; choosing the object must not drop it.
    pub review_scope_model: Option<leveler_client_protocol::ModelRef>,
    /// A manual review is running in this session (no turn owns it).
    pub live_review: bool,
    /// The message of the notice a REJECTED COMMAND produced, when that notice
    /// is still the one on screen. A rejection is about one invocation: the
    /// next command, the turn it starts, or a successful start retires it. The
    /// durable record of the same failure lives in the transcript, so nothing
    /// is lost by letting the row go.
    pub command_notice: Option<String>,
    /// `/find` — transcript search and turn navigation. A view over the
    /// transcript this client already holds; it owns no history of its own.
    pub find: crate::find::FindState,
    /// The transient transcript highlight after a search result was opened.
    /// Presentation only: it never changes what an entry says.
    pub find_highlight: Option<crate::find::FindHighlight>,
    /// How many older turns the runtime left out of the replayed history.
    /// The `/find` scope line prints this so a partial corpus is never
    /// presented as the whole session.
    pub history_omitted_turns: u32,
    /// Workspace-relative instruction sources active for the current turn.
    pub project_rule_sources: Vec<String>,
    /// How many files the diff reported during the current turn named. `diff`
    /// is whatever `/diff` last fetched — nothing refreshes it when a turn
    /// ends — so a turn-end summary counts only a diff its own turn saw.
    pub turn_diff_files: Option<usize>,
    /// The session-history query this client is waiting on, if any.
    pub history_query: Option<leveler_client_protocol::CommandId>,
    /// Modal chrome hit targets from the last paint. Empty off a hosted page.
    pub workspace_hits: crate::workspace::Hits,
    /// Host chrome element under the pointer, from the last mouse move.
    pub(crate) workspace_hover: Option<crate::workspace::WorkspaceHover>,
    /// Logical list object under the pointer. The pair is cleared on every
    /// other pointer event, so a row can never stay hovered after the list
    /// scrolled away or its page closed.
    pub(crate) list_hover: Option<ListHover>,
    /// Content-internal split painted by the active page this frame.
    pub(crate) page_split: Option<PageSplit>,
    /// Which pane owns the keyboard on the active List+Detail/Split page.
    pub page_focus: SplitFocus,
    /// Shared detail offset for the active split page, clamped by its renderer.
    pub page_scroll: usize,
    /// The current frame is a bordered hosted card. Pages center their hint
    /// and leave the close glyph as the back control.
    pub(crate) modal_chrome: bool,
    /// The card already named this page (a title row or sibling tabs), so the
    /// page must not paint a second `← title`.
    pub(crate) modal_named: bool,
    /// The page's own shortcut line, stashed so the card can paint it once
    /// in the shared footer. `None` until the page draws.
    pub(crate) card_hint: Option<String>,
    pub child_contribution_query: Option<leveler_client_protocol::CommandId>,
    pub diff_query: Option<leveler_client_protocol::CommandId>,
    pub diff: Option<UiDiff>,
    /// A `RequestDiff` is in flight. Distinguishes "the answer is not here yet"
    /// from "there are no changes" — the Diff screen must never claim the
    /// workspace is clean while it is still computing the diff.
    pub diff_pending: bool,
    /// Why the last diff read did not produce a diff.
    pub diff_error: Option<String>,
    /// Why the Context & Usage page could not read its two sources.
    pub stats_error: Option<String>,
    pub diff_selected: usize,
    /// Whether the current busy turn was launched with `/goal`.
    pub goal_mode_active: bool,
    /// This session owes an explicitly delegated task, committed from a Chat
    /// turn. Unlike `goal_mode_active` it survives a turn end while the goal
    /// is still owed, so a paused task remains visible until it settles.
    pub execution_task_active: bool,
    /// The durable goal the session still owes, as the runtime projects it.
    /// This is the one source client-side goal presentation reads: the goal's
    /// identity, whether a window is executing it, and whether the user's own
    /// pause is in force. Not a second lifecycle — the reducer's `active_goal`
    /// is the live clock and phase, this is the persisted fact behind it.
    pub execution_goal: Option<leveler_client_protocol::UiExecutionTask>,
    /// Collaboration mode: chat | plan | goal.
    pub collaboration: String,

    /// Attachments staged for the next message (spec §40).
    pub pending_attachments: Vec<AttachmentRef>,
    /// Image chip under the pointer. Cleared when that chip is no longer painted.
    pub(crate) image_hover: Option<usize>,
    /// Index and composer grapheme of an image that was just inserted.
    /// The overlay stays while the cursor is still that grapheme.
    pub(crate) image_post_insert: Option<(usize, usize)>,
    /// Last painted image-chip cells, for the next mouse move.
    pub(crate) image_chip_hits: Vec<crate::image_preview::ChipHit>,
    /// Images a sent user row still names, for this session only.
    /// A rebuilt transcript has no attachment records, so the list is dropped
    /// with that transcript. The row's text stays the chip, never a path.
    pub(crate) sent_images: Vec<crate::image_preview::SentImageTurn>,
    /// `(transcript item, image index)` of a sent chip under the pointer.
    pub(crate) sent_image_hover: Option<(usize, usize)>,
    /// Last painted sent-chip cells.
    pub(crate) sent_image_hits: Vec<crate::image_preview::SentChipHit>,
    pub(crate) tool_gallery: crate::image_preview::gallery::Gallery,
    /// Decoded preview and any Kitty delete the next flush must send.
    pub(crate) image_preview_cache: Option<crate::image_preview::PreviewCache>,
    /// Whether the current model accepts images (from the snapshot, spec §42).
    pub vision: bool,

    /// Stored sessions and cursor for the Sessions screen (spec §52).
    ///
    /// `sessions` is the view after [`Self::sessions_filter`]; `all_sessions`
    /// is the runtime's full inventory. Keeping both lets the filter change
    /// without another round trip and without a second store.
    pub sessions: Vec<UiSessionSummary>,
    pub all_sessions: Vec<UiSessionSummary>,
    pub sessions_filter: SessionFilter,
    pub sessions_selected: usize,
    /// A `/sessions` read is outstanding. Distinguishes "loading" from the
    /// runtime's real empty inventory.
    pub sessions_loading: bool,
    /// A session inventory has been requested or received. A later tab visit
    /// does not ask again when the runtime's list is empty.
    pub sessions_known: bool,
    /// Why the last `/sessions` read did not produce an inventory.
    pub sessions_error: Option<String>,
    /// `/resume-claude` / `/resume-codex`: the source picker's projection.
    pub foreign_sessions: crate::foreign_session::ForeignSessionsView,
    /// Where this session came from when it was created by importing another
    /// coding agent's session. The runtime snapshot is the authority; the
    /// header shows it so an imported continuation never reads as a session of
    /// that other agent's own runtime.
    pub foreign_origin: Option<leveler_client_protocol::UiForeignOrigin>,
    pub context_tokens: u32,
    /// Latest model-reported input/output tokens for the current conversation.
    /// The status line and the footer read this last request. The turn receipt
    /// does not: its authority is [`Self::settled_turn_usage`].
    pub token_input: u32,
    pub token_output: u32,
    /// Prefix-cache hits within `token_input`, from the last round.
    pub token_cached: u32,
    /// The finished turn's booked usage, projected from the runtime's durable
    /// `model_requests` rows. This is the receipt's only token authority: the
    /// client keeps no second per-turn sum of the transient request snapshots.
    pub settled_turn_usage: Option<leveler_client_protocol::UiTurnUsage>,
    /// Conversation checkpoints (restore points, spec §68).
    pub checkpoints: Vec<UiCheckpoint>,

    /// The active modal overlay, if any (picker / approval). Captures key input.
    pub overlay: Option<Overlay>,
    /// The `/secret` capture this client is waiting for. Only the matching
    /// request id may insert a reference into the composer; an unsolicited
    /// event from another capture must not.
    pub pending_secret_paste: Option<CommandId>,
    /// Approval/clarification requests that arrived while another overlay was
    /// open. They wait here (oldest first) and are promoted as the overlay clears,
    /// so a later request never silently drops an earlier, unanswered one.
    pub pending_interactions: VecDeque<PendingInteraction>,
    /// Sticky `CommandId` per interaction request key (`a:<id>` / `c:<id>`), so
    /// a transport-retry of the same decision reuses the envelope id and hits
    /// runtime command-receipt dedup instead of double-dispatching.
    pub interaction_command_ids: HashMap<String, CommandId>,
    /// The interaction whose delivery outcome is unknown and whose error is
    /// currently the sticky notification. Cleared only when that same key is
    /// delivered, or when a synced outcome proves the choice was handled.
    pub uncertain_interaction_key: Option<String>,
    /// Turn inputs sent but not yet answered by the runtime, oldest first.
    pub pending_submissions: Vec<PendingSubmission>,
    /// 待发送: inputs written while a turn runs, not yet admitted by the
    /// runtime. Bottom control state; never painted into the conversation.
    pub pending_inputs: Vec<crate::pending_inputs::PendingInput>,
    /// Keyboard selection into `pending_inputs`.
    pub pending_selected: usize,
    /// The 待发送 row under the mouse, if any.
    pub pending_hover: Option<usize>,
    /// Last-painted 待发送 rows, for mouse hit-testing.
    pub pending_hits: Vec<crate::pending_inputs::PendingInputHit>,

    pub status: RuntimeStatus,
    /// Local presentation clock for a runtime model attempt awaiting visible output.
    pub(crate) model_processing_since: Option<std::time::Duration>,
    /// Mechanical post-response stage reported by the runtime. `Some` means
    /// the model is no longer the dependency even though the turn stays busy.
    pub finalization_stage: Option<leveler_client_protocol::FinalizationStage>,
    /// Number of tools started in the active turn.
    pub turn_tool_calls: usize,
    /// Coarse activity label shown while busy (e.g. "运行 cargo test").
    pub activity: Option<String>,
    /// Elapsed for whatever `activity` names, when the activity owns a clock of
    /// its own — a long command's heartbeat. The status line shows this in
    /// place of the turn's elapsed, so one running command reads as one
    /// duration. `None` for every activity that has no clock but the turn's.
    pub activity_elapsed_secs: Option<u64>,
    /// The active model-round retry, while the runtime waits out its backoff.
    /// Transient connectivity: it owns the status line ahead of the generic
    /// model wait and is cleared the moment a fresh attempt starts. Never a
    /// transcript item.
    pub reconnecting: Option<Reconnecting>,
    /// Transport-level link state from `RuntimeLinkChanged`; cleared when the
    /// link is re-established (reconnect/snapshot).
    pub link_status: RuntimeLinkView,
    /// Structured class of the current `activity` label, when the runtime
    /// supplied one. Presentation-only priority fact; no second lifecycle.
    pub activity_kind: Option<leveler_client_protocol::UiActivityKind>,
    /// Startup/background recovery is still running in the runtime snapshot.
    pub(crate) startup_recovery_running: bool,
    /// Set when a fresh attempt begins after at least one retry; the brief
    /// "Reconnected" confirmation expires at this instant. Never a transcript
    /// item.
    pub reconnected_until: Option<std::time::Instant>,
    pub notification: Option<Notification>,
    /// The last start-up recovery fact this client surfaced. A resync carries
    /// the same structured failure every time; showing it once per distinct
    /// value keeps a reconnect from duplicating the row while still letting a
    /// new failure through.
    pub startup_recovery_notice: Option<String>,

    /// The `/update` panel, while a self-update is in flight or just finished.
    /// Presentation only: the update itself belongs to `leveler-update`.
    pub update: Option<crate::update::UpdateView>,
    /// Set when an installed update requires replacing this process. The event
    /// loop exits and the CLI restarts into the new binary.
    pub restart_requested: bool,

    /// Models the user can switch to, and the current execution mode — used to
    /// build the model/mode pickers.
    pub available_models: Vec<ModelRef>,
    pub mode: PermissionProfile,
    /// The contract the session was created under. An old runtime omits it
    /// and the client treats the omission as V1, never V2.
    pub permission_contract: leveler_client_protocol::PermissionContract,

    /// Scroll offset (in lines) of the active full-screen view's content.
    pub screen_scroll: usize,
    /// Conversation viewport + interaction state (see `conversation::view`).
    pub conv: crate::conversation::ConversationView,
    /// Which region owns arrow keys (Tab toggles).
    pub workbench_focus: WorkbenchFocus,
    /// Normal chat/goal input, or a local shell command (`!` mode marker).
    pub input_mode: crate::shell_mode::InputMode,
    /// The mode the live draft had before history browsing began, restored
    /// when the browse returns to that draft.
    pub history_mode: crate::shell_mode::InputMode,
    /// Deterministic shell completion: open menu, pending request and cache.
    pub completion: crate::shell_mode::CompletionMenu,
    /// Last-painted clickable stop control in the shell live-activity row.
    pub shell_live_stop_rect: Option<(u16, u16, u16, u16)>,
    /// Last-painted clickable background control in the shell live-activity row.
    pub shell_live_background_rect: Option<(u16, u16, u16, u16)>,
    /// Last painted Input/composer rect for click-to-focus.
    pub input_rect: Option<(u16, u16, u16, u16)>,
    /// Last-painted body rect of the full-output page, for mouse mapping.
    pub output_rect: Option<(u16, u16, u16, u16)>,
    /// Which first-class activity the Activity Detail screen is showing.
    pub activity_open: Option<crate::activity::ActivityId>,
    /// Keyboard selection into [`crate::activity::summaries`], stable by id.
    pub activity_selected: Option<crate::activity::ActivityId>,
    /// Activity Detail viewport: follows the newest output until the user
    /// scrolls back. Owned here like `conv`; the renderer publishes the
    /// measured viewport each frame and the reducer maps scroll intents.
    pub activity_view: crate::activity::ActivityView,
    /// Full-output page for a completed user shell. The page is file-backed
    /// and windowed; the conversation never materializes its rows.
    pub output_view: Option<crate::output_view::OutputView>,
    /// Last-painted status-strip hits: (row y, activity). Mouse open uses this.
    pub activity_hits: Vec<(u16, crate::activity::ActivityId)>,
    /// Keyboard selection into the background-jobs list page, by task id.
    /// Stable across reordering; `None` selects the first row.
    /// Selected child agent on the Team page, by runtime id. Selection only:
    /// the page owns no scroll state, so a resize cannot strand the row.
    pub team_selected: Option<String>,
    pub background_list_selected: Option<String>,
    /// Last-painted state-strip background-indicator hit (row, x_start, x_end).
    pub background_hit: Option<(u16, u16, u16)>,
    /// Last-painted state-strip issue-indicator hit (row, x_start, x_end).
    pub issue_hit: Option<(u16, u16, u16)>,
    /// Selected row on the Issue page, by issue key (stable, never text).
    pub issue_selected: Option<String>,
    /// Issue rows the user has expanded, by issue key. Presentation state
    /// keyed by stable identity, so a resize, a return from a detail or new
    /// failures never lose or duplicate an expansion.
    pub issue_expanded: std::collections::HashSet<String>,
    /// Last-painted Issue-page row hits: (row, x_start, x_end, issue key).
    /// A click selects the row and toggles its expansion.
    pub issue_row_hits: Vec<(u16, u16, u16, String)>,
    /// Last-painted `←` back-glyph hit on a Secondary Surface's header row:
    /// (row, x_start, x_end). Clicking it runs the SAME one-level back as Esc.
    pub back_hit: Option<(u16, u16, u16)>,
    /// Where the open Activity detail returns to. Set by the opener (the
    /// issue page, the background list); `None` means the conversation. The
    /// detail page itself never guesses its parent — it reads this.
    pub detail_return: Option<Screen>,
    /// The Issue page's selection as the last frame painted it: the content
    /// line the selected row sat on. The page follows the cursor when this
    /// changes, and only then — a wheel scroll the user asked for is not undone
    /// on the next frame.
    pub issue_selected_line: Option<usize>,
    /// The rows the active page painted this frame: (rect, the page's own row
    /// key). Republished every frame, so a click resolves against exactly what
    /// is on screen — after a scroll, a resize or a data update — and a row
    /// that was never painted owns no hit. The key's meaning belongs to the
    /// page: a stable id where one exists, the row's index otherwise.
    pub screen_rows: Vec<(ratatui::layout::Rect, String)>,
    /// Painted stop controls, bound to their screen and exact task identity.
    /// These are hit regions only; cancellation rechecks the live projection.
    pub background_list_hits: Vec<(ratatui::layout::Rect, String)>,
    pub background_list_rect: Option<ratatui::layout::Rect>,
    pub background_output_rect: Option<ratatui::layout::Rect>,
    pub background_stop_hits: Vec<(Screen, ratatui::layout::Rect, String)>,
    /// Which pane owns ↑/↓ on the Background Tasks page: the task list or the
    /// selected task's live output. Presentation state only.
    pub background_list_focus: crate::activity::BackgroundPane,
    /// Per-task log viewport (scroll/follow), keyed by task id. Kept per task
    /// so switching selection never carries another task's scroll position.
    /// Bounded by the same terminal-task window as the chrome map.
    pub background_task_views: std::collections::HashMap<String, crate::activity::ActivityView>,
    /// Last-painted one-line plan summary hit (row, x_start, x_end).
    pub plan_hit: Option<(u16, u16, u16)>,
    pub(crate) steer: crate::pending_steer::SteerUi,
    /// Last-painted header goal hit (row, x_start, x_end).
    pub goal_hit: Option<(u16, u16, u16)>,
    /// The running execution under the Command workbench focus. Presentation
    /// only: the stop path re-checks it against the live transcript before
    /// acting, so a finished or replayed row can never be stopped by a stale
    /// reference.
    pub command_selected: Option<CommandTarget>,
    /// The user-shell output window the reader is scrolling with the keyboard.
    ///
    /// Presentation only: it names an existing record, and the scroll path
    /// re-resolves it against the live transcript before acting. A mouse wheel
    /// does not need it — it targets the record under the pointer.
    pub shell_output_focus: Option<leveler_core::UserShellId>,
    /// Collapse the collaboration surface to its one-line compact row.
    /// View preference only — visibility itself is derived from team activity.
    pub collaboration_collapsed: bool,

    /// Legacy global expand flag — no longer forces every tool group open.
    /// Kept so the workbench can render the currently focused tool group.
    pub tools_expanded: bool,
    /// Shift+↑/↓ review index into user turns (`None` = live edge).
    /// Composer draft is never cleared while navigating.
    pub turn_nav: Option<usize>,

    /// Highlighted row in the slash-command completion popup (Up/Down navigate).
    pub slash_selected: usize,
    /// User pressed Esc while the slash popup was open; stay hidden until the
    /// composer text changes (so Esc can actually leave the menu).
    pub slash_popup_dismissed: bool,
    /// Repository paths used by `@file` completion.
    pub file_candidates: Vec<String>,
    pub file_index_requested: bool,
    /// Skills addressable through the unified `/` completion, projected from
    /// the same registry the runtime loads. Only available, user-invocable
    /// entries: a refused request is diagnosed from a fresh registry at submit
    /// time, so a stale hint can never authorize anything.
    pub skill_commands: Vec<leveler_skills::SkillCommand>,
    /// Root path the catalog was built from (avoids re-scanning every keystroke).
    pub skill_catalog_root: Option<String>,

    /// Header/welcome metadata, filled from the session snapshot.
    pub repository: Option<String>,
    /// The execution workspace this TUI process launched on, captured once
    /// from the first snapshot. Session switches change `repository`, but the
    /// project picker must still offer the launch project (it may not be a
    /// Bot default or an existing Bot session yet).
    pub launch_repository: Option<String>,
    pub launch_repository_resolved: bool,
    pub branch: Option<String>,
    /// The session's goal, verbatim from the runtime snapshot. This is the
    /// authoritative task objective and the fallback title for the Active Goal
    /// when a turn was started by something other than this client.
    pub goal: String,
    /// The goal title staged for the turn that is about to start, consumed by
    /// [`crate::reducer::runtime_apply::start_turn`]. `None` when no user input
    /// announced this turn.
    pub staged_goal: Option<crate::active_goal::StagedGoal>,
    /// The Active Goal indicator's read model. Presentation only: the runtime
    /// owns the task, its status and its resumability; this projects what the
    /// header shows and tracks active execution time across interruptions.
    pub active_goal: Option<crate::active_goal::ActiveGoal>,
    pub model_label: String,
    /// The committed model the session row names — the user's choice, and the
    /// route the next request or turn uses.
    pub configured_model: Option<leveler_client_protocol::ModelRef>,
    /// The model a LIVE turn is sending to. It differs from
    /// [`Self::configured_model`] only while a committed switch waits for the
    /// next request boundary; nothing derived from model identity (context
    /// accounting, vision, thinking) reads a model that is not executing yet.
    pub executing_model: Option<leveler_client_protocol::ModelRef>,
    /// A model choice this client sent but the runtime has not confirmed yet.
    /// Bound to the session and the exact command that carried it, so a late
    /// receipt, another command's failure, or another session's snapshot
    /// cannot settle it. The label keeps the runtime's committed value until
    /// `SessionUpdated` reports the choice (or its rejection rolls it back).
    pub pending_model: Option<PendingModelSwitch>,
    /// The runtime's structured live-switch state for the committed model
    /// selection, when one exists. Clients read THIS for the waiting/rejected
    /// presentation; they never infer a wait from `configured_model !=
    /// executing_model` alone.
    pub model_switch: Option<leveler_client_protocol::UiModelSwitch>,
    /// The session's Thinking Level for the active model, canonical and
    /// user-facing. `None` means the runtime did not report one.
    pub thinking: Option<leveler_client_protocol::UiThinkingState>,
    pub mode_label: String,
    /// Last permission profile we asked the runtime to adopt. Used only so
    /// rapid Shift+Tab can cycle while the displayed chip still waits for
    /// `SessionUpdated` — the chip is `mode`/`mode_label`, never this.
    pub pending_permission: Option<PermissionProfile>,
    /// Local wall clock `HH:MM`, refreshed by the event loop.
    pub clock_label: String,
    /// Mutable context window for the active model (updated on model switch).
    pub context_window_tokens: u32,

    /// `Ctrl+X` was pressed and is waiting for the second key of the chord
    /// (`Ctrl+X Ctrl+E` opens `$EDITOR`). Any other key spends it.
    pub editor_chord_armed: bool,

    // Ctrl+C escalation state.
    pub cancel_armed: bool,
    /// Set after the user pressed cancel a second time while the turn was still
    /// running. A further Ctrl+C quits the client so a hung turn cannot trap
    /// the user in cancel-only key handling. There is no stronger cancel to
    /// send — the first request is already durable and idempotent.
    pub cancel_repeat_armed: bool,
    /// The session's last turn ended in a state a continuation can re-enter
    /// (interrupted, or a recoverable provider failure). Purely presentational:
    /// the runtime re-checks before it resumes, and the client never decides
    /// resume vs. chat from this flag.
    pub resumable_task: bool,
    pub quit_armed: bool,
    /// The current info notification is the Ctrl+C quit-confirmation prompt.
    /// Structured client state, so expiry/clearing never compares prose.
    pub quit_confirm_notice: bool,
    /// An explicit exit is awaiting runtime-owned session cleanup.
    pub quit_pending: bool,
    /// This client's own cancel request reached the running turn. The turn is
    /// therefore already stopping, and an exit must not offer to continue it.
    /// Reset when the turn reaches a terminal.
    pub turn_cancel_requested: bool,
    /// The runtime this client is attached to is a separate process that keeps
    /// running after this client exits. A transport fact supplied by the
    /// launcher; never inferred from task state.
    pub runtime_outlives_client: bool,
    /// The terminal is gone (EOF or a handled termination signal). The loop
    /// stops painting and terminal input, runs the stop path once, and exits.
    pub terminal_lost: bool,
    /// The exit decision in progress.
    pub exit: ExitState,

    /// Monotonic frame counter driving the busy spinner animation.
    pub tick: u64,
    /// The UI's monotonic motion clock, sampled by the event loop each
    /// iteration. Live animations read ELAPSED TIME from it, never the frame
    /// counter: a burst of stream deltas repaints many frames a second, and a
    /// frame-counted phase would sweep proportionally faster than its period.
    pub motion_clock: std::time::Duration,
    /// Whether live animations are painted at all. Resolved once from
    /// [`crate::motion::ENV_ANIMATION`]; false degrades every animated surface
    /// to its static form.
    pub live_animation: bool,
    /// When the current busy turn began (managed by the event loop).
    pub turn_started_at: Option<std::time::Instant>,
    /// Elapsed seconds of the current busy turn (recomputed each frame).
    pub elapsed_secs: u64,
    /// Whether the dark theme is active (for `/theme` toggling).
    pub dark: bool,

    /// Request the event loop to rebuild the inline view at the live edge
    /// (Approach A: jump back after scrolling terminal history). Consumed once.
    pub jump_to_bottom: bool,

    /// UI language for chrome / help / notifications.
    pub locale: Locale,

    /// In-repo config files (`.leveler/hooks.yaml`, `.leveler/permissions.yaml`)
    /// present but ignored for lack of trust, as repo-relative display paths.
    ///
    /// The CLI prints this on stderr at startup, which the alternate screen
    /// swallows — so the TUI carries it itself, on the splash and on the
    /// composer border, for as long as it is true.
    pub untrusted_config: Vec<String>,

    boot: Boot,
}

/// A model choice this client sent, bound to the exact command and session.
///
/// Matching on the model alone let a late snapshot or another command's
/// failure settle the wrong switch: the executing model could "confirm" a
/// choice the runtime had not committed, and a rename rejection could erase
/// an unrelated pending switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingModelSwitch {
    /// The session the command targeted. Another session's snapshot cannot
    /// settle this choice.
    pub session_id: SessionId,
    /// The envelope id of the command that carried the choice. Only THIS
    /// command's rejection or unknown outcome may settle the pending state.
    pub command_id: CommandId,
    pub model: leveler_client_protocol::ModelRef,
    /// The settings version this client observed when it issued the command.
    /// Kept as the diagnostic identity of the view the choice was made
    /// against; the committed row is still what confirms it.
    pub observed_version: Option<i64>,
}

impl AppState {
    /// The identity kind controls presentation. Actions still require a
    /// nonempty target id and a label must not substitute for the id.
    pub(crate) fn bot_identity(&self) -> Option<&leveler_client_protocol::UiSessionIdentity> {
        self.session_identity
            .as_ref()
            .filter(|identity| identity.kind == "bot")
    }

    /// Whether a committed switch is waiting to take effect.
    ///
    /// Only a RUNNING turn can be waiting: once it ends, the next request —
    /// in a later turn — simply uses the committed model. While true, the
    /// executing model (and everything derived from it: context accounting,
    /// vision, thinking) is the OLD model, and the UI says so.
    pub fn model_switch_waiting(&self) -> bool {
        self.status == leveler_client_protocol::RuntimeStatus::Busy
            && matches!(
                self.model_switch.as_ref(),
                Some(leveler_client_protocol::UiModelSwitch {
                    state: leveler_client_protocol::UiModelSwitchState::Pending,
                    ..
                })
            )
    }
}

impl AppState {
    pub fn new(theme: Theme, boot: Boot) -> Self {
        let dark = theme.is_dark();
        // Read before the boot is moved into the state: this is a startup fact
        // the launcher carried from the runtime (see `Boot::model_notice`).
        let model_notice = boot.model_notice.clone();
        let mut state = Self {
            running: true,
            welcome_image: None,
            welcome_tip: crate::splash::tip_index(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64),
            ),
            runtime_connected: true,
            runtime_version_mismatch: false,
            runtime_build: None,
            snapshot_version: None,
            settled_turns: 0,
            session_id: boot.session_id.clone(),
            session_deleted: false,
            transcript: TranscriptState::new(),
            surface: crate::btw::SurfaceFocus::Main,
            btw: crate::btw::BtwThread::default(),
            background_task_labels: std::collections::HashMap::new(),
            interrupted_tool_calls: Vec::new(),
            recovery_acknowledged_calls: Vec::new(),
            recovery_evidence_version: None,
            recovery_resync_pending: false,
            team: crate::multi_agent::TaskTeamView::default(),
            unfinished_goals: Vec::new(),
            composer: Composer::new(),
            history_search: None,
            help: crate::help::HelpSearch::default(),
            mcp: crate::mcp::McpState::default(),
            settings: crate::settings::SettingsState::default(),
            prompt_suggestion: None,
            prompt_suggestion_allowed: true,
            away_summary_pending: false,
            away_during_turn: false,
            recap_pending_until_visible: false,
            left_busy_session: None,
            theme,
            size: (80, 24),
            active_screen: Screen::default(),
            tools_screen: ToolsScreenState::default(),
            trace: crate::observability::TraceView::default(),
            context: crate::context::ContextView::default(),
            clean: crate::clean::CleanState::default(),
            trust: crate::trust::TrustState::default(),
            skills_page: crate::skills::SkillsState::default(),
            schedule: crate::schedules::ScheduleState::default(),
            bots: crate::bots::BotsState::default(),
            bot_tasks: crate::bot_work::BotTasksState::default(),
            bot_workers: crate::bot_work::BotWorkersState::default(),
            bot_automations: crate::bot_automation::BotAutomationsState::default(),
            session_identity: None,
            memory: crate::memory::MemoryState::default(),
            mindspace: crate::mindspace::MindSpaceState::default(),
            tasks: crate::tasks::TasksState::default(),
            doctor: crate::doctor::DoctorState::default(),
            plan: None,
            plan_detail_item: None,
            find: crate::find::FindState::default(),
            find_highlight: None,
            history_omitted_turns: 0,
            review_report: None,
            review_query: None,
            review_history_query: None,
            review_hits: Vec::new(),
            project_rule_sources: Vec::new(),
            turn_diff_files: None,
            history_query: None,
            workspace_hits: crate::workspace::Hits::default(),
            workspace_hover: None,
            list_hover: None,
            page_split: None,
            page_focus: SplitFocus::Primary,
            page_scroll: 0,
            modal_chrome: false,
            modal_named: false,
            card_hint: None,
            child_contribution_query: None,
            diff_query: None,
            diff: None,
            diff_pending: false,
            diff_error: None,
            stats_error: None,
            diff_selected: 0,
            goal_mode_active: false,
            execution_task_active: false,
            execution_goal: None,
            collaboration: "chat".into(),
            pending_attachments: Vec::new(),
            image_hover: None,
            image_post_insert: None,
            image_chip_hits: Vec::new(),
            sent_images: Vec::new(),
            sent_image_hover: None,
            sent_image_hits: Vec::new(),
            tool_gallery: Default::default(),
            image_preview_cache: None,
            vision: false,
            sessions: Vec::new(),
            all_sessions: Vec::new(),
            sessions_filter: SessionFilter::default(),
            sessions_selected: 0,
            sessions_loading: false,
            sessions_known: false,
            sessions_error: None,
            foreign_sessions: crate::foreign_session::ForeignSessionsView::default(),
            foreign_origin: None,
            context_tokens: 0,
            token_input: 0,
            token_output: 0,
            token_cached: 0,
            settled_turn_usage: None,
            checkpoints: Vec::new(),
            overlay: None,
            pending_secret_paste: None,
            pending_interactions: VecDeque::new(),
            interaction_command_ids: HashMap::new(),
            uncertain_interaction_key: None,
            pending_submissions: Vec::new(),
            pending_inputs: Vec::new(),
            pending_selected: 0,
            pending_hover: None,
            pending_hits: Vec::new(),
            status: RuntimeStatus::Idle,
            finalization_stage: None,
            turn_tool_calls: 0,
            activity: None,
            activity_elapsed_secs: None,
            reconnecting: None,
            link_status: RuntimeLinkView::Connected,
            activity_kind: None,
            startup_recovery_running: false,
            reconnected_until: None,
            notification: None,
            startup_recovery_notice: None,
            review_scope_focus: None,
            review_scope_query: None,
            review_scope_facts: None,
            review_scope_model: None,
            command_notice: None,
            live_review: false,
            update: None,
            restart_requested: false,
            available_models: Vec::new(),
            mode: PermissionProfile::Assisted,
            permission_contract: leveler_client_protocol::PermissionContract::V1,
            screen_scroll: 0,
            conv: crate::conversation::ConversationView::default(),
            workbench_focus: WorkbenchFocus::Input,
            input_mode: crate::shell_mode::InputMode::Normal,
            history_mode: crate::shell_mode::InputMode::Normal,
            completion: crate::shell_mode::CompletionMenu::default(),
            shell_live_stop_rect: None,
            shell_live_background_rect: None,
            input_rect: None,
            output_rect: None,
            activity_open: None,
            activity_selected: None,
            activity_view: crate::activity::ActivityView::default(),
            output_view: None,
            activity_hits: Vec::new(),
            team_selected: None,
            background_list_selected: None,
            background_hit: None,
            issue_hit: None,
            issue_selected: None,
            issue_expanded: std::collections::HashSet::new(),
            issue_row_hits: Vec::new(),
            back_hit: None,
            detail_return: None,
            issue_selected_line: None,
            screen_rows: Vec::new(),
            usage: crate::usage::UsageView::default(),
            stats_section: crate::screen::StatsSection::default(),
            stats_reveal: None,
            background_list_hits: Vec::new(),
            background_list_rect: None,
            background_output_rect: None,
            background_stop_hits: Vec::new(),
            background_list_focus: crate::activity::BackgroundPane::List,
            background_task_views: std::collections::HashMap::new(),
            plan_hit: None,
            steer: Default::default(),
            goal_hit: None,
            command_selected: None,
            shell_output_focus: None,
            collaboration_collapsed: false,
            tools_expanded: false,
            turn_nav: None,
            slash_selected: 0,
            slash_popup_dismissed: false,
            file_candidates: Vec::new(),
            file_index_requested: false,
            skill_commands: Vec::new(),
            skill_catalog_root: None,
            repository: None,
            launch_repository: None,
            launch_repository_resolved: false,
            branch: None,
            goal: String::new(),
            staged_goal: None,
            active_goal: None,
            model_label: "—".to_string(),
            configured_model: None,
            model_switch: None,
            executing_model: None,
            pending_model: None,
            thinking: boot.thinking.clone(),
            mode_label: "—".to_string(),
            pending_permission: None,
            clock_label: String::new(),
            context_window_tokens: boot.context_window,
            editor_chord_armed: false,
            cancel_armed: false,
            cancel_repeat_armed: false,
            resumable_task: false,
            quit_armed: false,
            quit_confirm_notice: false,
            quit_pending: false,
            turn_cancel_requested: false,
            runtime_outlives_client: false,
            terminal_lost: false,
            exit: ExitState::default(),
            tick: 0,
            model_processing_since: None,
            motion_clock: std::time::Duration::ZERO,
            live_animation: crate::motion::live_animation_enabled(),
            turn_started_at: None,
            elapsed_secs: 0,
            dark,
            jump_to_bottom: false,
            locale: boot.locale,
            untrusted_config: boot.untrusted_config.clone(),
            boot,
        };
        // The composer writes images into the sentence in the session's own
        // language, so it needs the template before the first paste.
        // A startup fact the launcher carried from the runtime: today, a
        // persisted default model this environment could not resolve. Shown so
        // the model on screen is explained rather than silently different from
        // the one the user last chose.
        if let Some(notice) = model_notice {
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message: notice,
            });
        }
        let template = state.image_token_template();
        state.composer.set_image_token_template(&template);
        state.btw.draft.set_image_token_template(&template);
        let template = state.t().file_reference_chip.trim_end().to_string();
        state.composer.set_file_token_template(&template);
        state.btw.draft.set_file_token_template(&template);
        state
    }

    /// The tool call an open approval overlay is holding, if any.
    ///
    /// Presentation only: the runtime still owns the decision. This exists so a
    /// call waiting on the human stops wearing the running mark (§11) — a
    /// `rm -rf` that has been announced but not authorised is not work in
    /// progress. Derived from the request's own `call_id`; a request that names
    /// no call (a standing `request_permissions`) gates no row.
    pub(crate) fn approval_gated_call(&self) -> Option<&leveler_client_protocol::ToolCallId> {
        match self.overlay.as_ref()? {
            Overlay::Approval(overlay) => overlay.gated_call.as_ref(),
            _ => None,
        }
    }

    /// Whether an open clarification card owns the live question.
    ///
    /// The card is pinned under the conversation and cannot scroll away, so it
    /// is the one place the question is stated while it is being asked; the
    /// running call's row above it would otherwise print the same sentence a
    /// second time. A settled call — and a replayed session, which never
    /// reopens a card — keeps the question on the row as the record.
    pub(crate) fn question_card_open(&self) -> bool {
        matches!(self.overlay, Some(Overlay::Clarification(_)))
    }

    /// Localized UI strings for the active locale.
    pub fn t(&self) -> &'static UiText {
        self.locale.text()
    }

    /// How an image is written into a sentence: `[图片 #{}]`, in the session's
    /// language. The composer inserts it, the model reads it, and the
    /// conversation keeps it — one name for a picture, and never a path.
    pub fn image_token_template(&self) -> String {
        self.t().attachment_chip.trim_end().to_string()
    }

    /// A message as the conversation shows it. Its text already names the
    /// images a client wrote into it; this only speaks for a message that
    /// carried pictures and no words at all, which would otherwise read as an
    /// empty line.
    pub fn message_with_images(&self, images: usize, text: &str) -> String {
        if !text.trim().is_empty() || images == 0 {
            return text.to_string();
        }
        let template = self.image_token_template();
        (1..=images)
            .map(|n| template.replace("{}", &n.to_string()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(crate) fn model_processing_secs(&self) -> Option<u64> {
        let started = self.model_processing_since?;
        (self.is_busy() && self.runtime_connected && !self.turn_cancel_requested)
            .then(|| self.motion_clock.saturating_sub(started).as_secs())
    }

    pub fn is_busy(&self) -> bool {
        self.status == RuntimeStatus::Busy
    }

    /// Something is executing in this session, even though no turn is.
    ///
    /// A manual review is a session-level child: the conversation stays
    /// usable, but an elapsed clock that froze at 0s would report a review
    /// every bit as long as it is not. This is the clock's question, not the
    /// input's — `is_busy()` still decides whether Enter sends or queues.
    pub fn is_executing(&self) -> bool {
        self.is_busy() || self.live_review
    }

    /// The one live user shell execution, if any. The runtime admits at most
    /// one per session, and this is the single source of truth shared by the
    /// inline record, the live-activity row, Ctrl+C and the stop controls.
    pub fn running_user_shell(&self) -> Option<&crate::transcript::UserShellBlock> {
        self.transcript.items().iter().find_map(|item| match item {
            crate::transcript::TranscriptItem::UserShell(shell)
                if shell.status == crate::transcript::UserShellStatus::Running =>
            {
                Some(shell)
            }
            _ => None,
        })
    }

    /// Whether this client may offer a stop for a running command at all.
    ///
    /// A stop is a live execution action. Without a connected runtime and a
    /// live turn there is nothing to cancel: a residual `Running` row left by
    /// replay or a lagged resync must not expose a `CancelToolCall`.
    pub fn can_stop_commands(&self) -> bool {
        self.runtime_connected && self.is_busy()
    }

    /// The call id that should be painted with the Command focus marker, when
    /// the Command workbench focus is active and the selection is still a
    /// stoppable running command. `None` clears the marker for any stale
    /// selection, so a finished row never keeps wearing it.
    pub fn focused_command(&self) -> Option<&leveler_client_protocol::ToolCallId> {
        if self.workbench_focus != WorkbenchFocus::Command || !self.can_stop_commands() {
            return None;
        }
        let CommandTarget::Call(id) = self.command_selected.as_ref()? else {
            return None;
        };
        let (item, call) = self.call_location(id)?;
        self.command_is_stoppable(item, call).then_some(id)
    }

    /// The local root under which this session's shell captures live.
    ///
    /// The composer draft path is `<state_dir>/draft.txt`, so its parent IS
    /// the authoritative state dir. This keeps the trust boundary in the UI
    /// without adding a second copy of the layout to `Boot`.
    /// This session's processed images: `<state_dir>/media`.
    ///
    /// The composer draft is `<state_dir>/draft.txt`, so its parent is the
    /// state directory the runtime stores media in. A host that did not pass
    /// a draft path has no media directory the preview may open.
    pub(crate) fn media_dir(&self) -> Option<std::path::PathBuf> {
        self.boot
            .draft_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|dir| dir.join("media"))
    }

    pub fn shell_output_root(&self) -> Option<std::path::PathBuf> {
        if let Some(state_dir) = self.boot.draft_path.as_ref().and_then(|path| path.parent()) {
            return Some(state_dir.join("shell-output"));
        }
        // A host that did not pass a draft path still has the global home.
        // This is deliberately the union of project captures, not an
        // arbitrary filesystem path.
        let home = leveler_core::leveler_home_dir_from(|name| std::env::var_os(name))?;
        Some(home.join("state").join("projects"))
    }

    /// The user shell id that should wear the Command focus marker, when the
    /// Command workbench focus is on a still-running `!command`.
    pub fn focused_user_shell_id(&self) -> Option<&leveler_core::UserShellId> {
        if self.workbench_focus != WorkbenchFocus::Command || !self.runtime_connected {
            return None;
        }
        let CommandTarget::UserShell(id) = self.command_selected.as_ref()? else {
            return None;
        };
        self.user_shell_is_stoppable(id).then_some(id)
    }

    /// The running executions this client may stop, in transcript order.
    /// Agent calls need a live turn; a user shell is the turn — it only needs
    /// a connected runtime.
    pub fn stoppable_commands(&self) -> Vec<StoppableCommand> {
        if !self.runtime_connected {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (item, entry) in self.transcript.items().iter().enumerate() {
            match entry {
                crate::transcript::TranscriptItem::ToolGroup(group) if self.is_busy() => {
                    for (call, block) in group.calls.iter().enumerate() {
                        if self.command_is_stoppable(item, call) {
                            out.push(StoppableCommand {
                                item,
                                call: Some(call),
                                target: CommandTarget::Call(block.id.clone()),
                            });
                        }
                    }
                }
                crate::transcript::TranscriptItem::UserShell(shell)
                    if shell.status == crate::transcript::UserShellStatus::Running =>
                {
                    out.push(StoppableCommand {
                        item,
                        call: None,
                        target: CommandTarget::UserShell(shell.id.clone()),
                    });
                }
                _ => {}
            }
        }
        out
    }

    /// Whether the call at `(item, call)` is a running command this client may
    /// stop: still running, not already asked to stop, not awaiting approval.
    fn command_is_stoppable(&self, item: usize, call: usize) -> bool {
        let Some(crate::transcript::TranscriptItem::ToolGroup(group)) =
            self.transcript.items().get(item)
        else {
            return false;
        };
        let Some(block) = group.calls.get(call) else {
            return false;
        };
        block.status == crate::transcript::ToolStatus::Running
            && block.stop != crate::transcript::StopRequest::Sent
            && self.approval_gated_call() != Some(&block.id)
    }

    /// The transcript location of a Command-focus target: the item index and,
    /// for an agent call, its index inside the group.
    pub fn command_location(&self, target: &CommandTarget) -> Option<(usize, Option<usize>)> {
        match target {
            CommandTarget::Call(id) => self
                .call_location(id)
                .map(|(item, call)| (item, Some(call))),
            CommandTarget::UserShell(id) => self
                .transcript
                .user_shell_index(id)
                .map(|item| (item, None)),
        }
    }

    /// The transcript location of a tool call by its authoritative id.
    pub fn call_location(
        &self,
        id: &leveler_client_protocol::ToolCallId,
    ) -> Option<(usize, usize)> {
        for (item, entry) in self.transcript.items().iter().enumerate() {
            let crate::transcript::TranscriptItem::ToolGroup(group) = entry else {
                continue;
            };
            if let Some(call) = group.calls.iter().position(|c| &c.id == id) {
                return Some((item, call));
            }
        }
        None
    }

    /// Whether a user shell is still running and the runtime is connected —
    /// the same staleness rule agent calls use before a stop is offered.
    fn user_shell_is_stoppable(&self, id: &leveler_core::UserShellId) -> bool {
        if !self.runtime_connected {
            return false;
        }
        let Some(item) = self.transcript.user_shell_index(id) else {
            return false;
        };
        matches!(
            self.transcript.items().get(item),
            Some(crate::transcript::TranscriptItem::UserShell(shell))
                if shell.status == crate::transcript::UserShellStatus::Running
        )
    }

    /// The active model's context window in tokens (0 = unknown).
    pub fn context_window(&self) -> u32 {
        self.context_window_tokens
    }

    pub fn user(&self) -> &str {
        &self.boot.user
    }

    pub fn version(&self) -> &str {
        &self.boot.version
    }

    pub fn show_welcome(&self) -> bool {
        self.boot.show_welcome
    }

    pub fn draft_path(&self) -> Option<&std::path::Path> {
        self.boot.draft_path.as_deref()
    }

    /// The session this TUI process launched with (the launch-layout root).
    pub(crate) fn boot_session_id(&self) -> &SessionId {
        &self.boot.session_id
    }

    pub fn history_path(&self) -> Option<&std::path::Path> {
        self.boot.history_path.as_deref()
    }

    /// Clear any pending Ctrl+C escalation (any other activity resets it).
    pub fn disarm_ctrlc(&mut self) {
        self.cancel_armed = false;
        self.cancel_repeat_armed = false;
        self.quit_armed = false;
    }

    /// Clear the Ctrl+C quit-confirmation notification by its structured flag.
    pub fn clear_quit_confirm_notice(&mut self) {
        if self.quit_confirm_notice {
            self.notification = None;
            self.quit_confirm_notice = false;
        }
    }
}
