//! The transcript: a typed, growing list of conversation blocks.
//!
//! Not a `Vec<String>` . Each block renders and (later) folds
//! independently. It carries the blocks the base shell needs; extensions
//! add Tool/Plan/Diff/Verification/Attachment/Agent blocks.

use leveler_client_protocol::{AnswerEffect, MessageId, ToolCallId, UiCompletionReport, UiPlan};

use crate::fold::{self, DisplayMode};
use crate::markdown::MdDoc;

/// The runtime's label for a harness-launched reviewer. Not a role the model
/// can request — `AgentRole::parse` refuses `"reviewer"` — so a child carrying
/// it was started by the harness at closure, never by the model mid-turn.
const HARNESS_REVIEWER_ROLE: &str = "reviewer";

/// What one assistant message IS in the turn, decided by event order alone.
///
/// The turn-end classifier never reads the prose: a message followed by a
/// tool call was demonstrably not the answer, and a message the turn ended
/// on was. Nothing there is a guess about wording, length, or Markdown shape.
/// [`TranscriptState::commit_named_answer`] is the other mechanical fact: the
/// runtime published one delivery, and the block whose text is that delivery
/// is the answer. The comparison is exact trimmed equality with the published
/// record, not a reading of the prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantKind {
    /// Streaming, or complete but the turn has not yet shown which it is.
    Pending,
    /// Interim narration: a tool call followed it. Rendered in full, but one
    /// step down the ink ladder from the answer.
    Progress,
    /// The turn's answer: the turn ended on it with no tool call after.
    Final,
}

/// The copy surface needs a runtime completion, even when a partial block
/// has been frozen for display by a cancellation or a missing stream event.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyPhase {
    #[default]
    Unfinished,
    MessageComplete,
    Final,
}

/// A streaming assistant message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantBlock {
    pub id: MessageId,
    pub text: String,
    pub done: bool,
    /// Parsed markdown, computed once when the message completes (spec §62).
    pub rendered: Option<MdDoc>,
    /// Progress vs. answer, assigned retroactively from event order.
    pub kind: AssistantKind,
    pub(crate) reply_phase: ReplyPhase,
    /// Cache of the already-wrapped PREFIX rows of a streaming message.
    ///
    /// Every delta used to invalidate the whole message, so an N-line reply
    /// re-parsed and re-wrapped N lines once per token — O(n²) work over one
    /// stream. [`crate::markdown::MdDoc`] already reports, per parse, the line
    /// index before which nothing can change (`stable`): greedy wrapping only
    /// leaves the last visual line mutable, and the two block-level cases that
    /// can restyle everything (an unmatched `**`, a still-forming table) shrink
    /// that prefix accordingly. This holds those rows so a normal delta only
    /// re-renders the unstable tail.
    ///
    /// Cleared with `rendered` whenever the message is reopened, and valid only
    /// for the `wrap_prefix` width it was built at.
    pub(crate) stream_prefix: Option<StreamPrefix>,
}

/// Parsed-and-committed prefix of a streaming assistant message.
///
/// A delta used to invalidate the whole message, so an N-block answer was
/// re-parsed once per token: O(n²) over one stream. Most of that work is
/// redundant — pulldown-cmark parses the completed leading BLOCKS identically no
/// matter how much text follows them, and only the trailing block is still
/// growing.
///
/// This holds the completed leading blocks together with the source length they
/// were parsed from. A later frame parses only `text[text_len..]` and splices
/// the result after these blocks, which is exactly what re-parsing the whole
/// text would have produced.
///
/// Cached, not semantic: it never reaches a persisted row or a protocol
/// message. `AssistantBlock` derives `PartialEq`/`Eq` for content comparisons,
/// so identity here is the source length and block count.
#[derive(Debug, Clone, Default)]
pub(crate) struct StreamPrefix {
    /// Width the committed blocks were last rendered at. Kept only as a hint;
    /// blocks are width-independent, so a resize does NOT invalidate them.
    pub(crate) wrap_width: usize,
    /// Number of leading source characters `blocks` were parsed from, always a
    /// block boundary (after a blank line).
    pub(crate) text_len: usize,
    /// Completed leading blocks, in source order.
    pub(crate) blocks: Vec<crate::markdown::MdBlock>,
    /// Those blocks already laid out, so a delta does not re-wrap them.
    ///
    /// Wrapping — not parsing — dominates a streaming frame: at 100 KB of
    /// prose the parse is ~6 ms while `textwrap` costs ~30 ms. The rows are
    /// width- and theme-dependent, so they are valid only for the `render_width`
    /// and `render_theme` recorded beside them.
    pub(crate) render: Option<StreamPrefixRender>,
}

/// Laid-out rows of a committed block prefix.
#[derive(Debug, Clone)]
pub(crate) struct StreamPrefixRender {
    pub(crate) render_width: usize,
    pub(crate) render_theme: crate::theme::ThemeId,
    pub(crate) tone: crate::markdown::AssistantTone,
    /// Rows for `blocks`, blank-line separated the same way a full layout is.
    pub(crate) lines: Vec<ratatui::text::Line<'static>>,
    /// Copy policy aligned 1:1 with `lines`.
    pub(crate) copy: Vec<crate::selection::PlainRow>,
}

impl PartialEq for StreamPrefix {
    fn eq(&self, other: &Self) -> bool {
        self.text_len == other.text_len && self.blocks.len() == other.blocks.len()
    }
}

impl Eq for StreamPrefix {}

impl AssistantBlock {
    pub(crate) fn is_copyable_reply(&self) -> bool {
        self.done
            && self.kind == AssistantKind::Final
            && self.reply_phase == ReplyPhase::Final
            && !self.text.trim().is_empty()
    }
}

/// One model reasoning segment, presented as a Thought.
///
/// It carries the provider's own reasoning text and nothing else: if the
/// provider returned no reasoning, no Thought is created. Live while deltas
/// stream, immutable once `done`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThoughtBlock {
    pub text: String,
    pub done: bool,
    /// The runtime's measured duration, once completed. `None` while live and
    /// on an interrupted segment, where no clean boundary was reached.
    pub duration_ms: Option<u64>,
    /// The segment never received the runtime's completion (cancel, timeout,
    /// stream break). Presentation only: it is never presented as finished.
    pub interrupted: bool,
    /// When the live block opened. Lets an interrupted segment report the
    /// elapsed it actually got instead of a fabricated zero; `None` once the
    /// block is frozen.
    pub live_since: Option<std::time::Instant>,
    /// How much of the reasoning body is painted. Pure presentation: live it
    /// opens as `Truncated` (the tail is what is being written), a clean
    /// completion folds it to `Collapsed`, and the user may open it back up.
    pub display: DisplayMode,
    /// The user chose this entry's mode. A pinned mode outlives every later
    /// event — live deltas, completion, and the next turn's reasoning.
    pub display_pinned: bool,
}

/// The lifecycle state of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Ok,
    Failed,
    /// Stopped, and the runtime confirmed its process tree gone.
    Cancelled,
    /// No terminal fact reached this view, or a stop could not be confirmed.
    /// Never presented as done, failed, or stopped.
    Unknown,
}

/// The tool row's status for a structured background-task outcome. Running
/// observations and completed tasks are a successful tool operation; failures,
/// intentional stops, and unprovable states stay distinct.
fn task_outcome_status(outcome: leveler_client_protocol::UiBackgroundTaskState) -> ToolStatus {
    use leveler_client_protocol::UiBackgroundTaskState as State;
    match outcome {
        State::Running | State::Completed => ToolStatus::Ok,
        State::Failed => ToolStatus::Failed,
        State::Cancelled => ToolStatus::Cancelled,
        State::Lost | State::Unknown | State::Conflict => ToolStatus::Unknown,
    }
}

/// A user's request to stop one running command, as far as this client knows.
/// Intent only: the call's status changes when the runtime says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StopRequest {
    #[default]
    None,
    /// Sent; the runtime has not settled the call yet.
    Sent,
    /// The stop may or may not have reached the runtime.
    Uncertain,
}

/// Bounded client-side tail of a running command's live output.
pub const TOOL_OUTPUT_CAP: usize = 64 * 1024;

impl ToolCallBlock {
    /// Whole seconds this call has been running at turn clock `now`.
    pub fn running_secs(&self, now_elapsed_secs: u64) -> u64 {
        (now_elapsed_secs as i64 - self.started_elapsed_secs).max(0) as u64
    }
}

/// Projection of runtime timing onto the existing monotonic turn clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolTiming {
    pub runtime: leveler_client_protocol::UiToolTiming,
    /// None for replay: historical offsets cannot anchor a live client clock.
    pub observed_elapsed_secs: Option<u64>,
}

/// A tool invocation .
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallBlock {
    /// An archive failure has no displayable refs. Never project the host error.
    pub images: Option<Result<Vec<leveler_model::StoredImageRef>, ()>>,
    pub timing: Option<ToolTiming>,
    pub id: ToolCallId,
    pub name: String,
    /// Compacted JSON arguments.
    pub arguments: String,
    pub status: ToolStatus,
    /// The runtime's truncated output preview (once complete).
    pub preview: Option<String>,
    /// Wall-clock duration measured by the runtime client.
    pub duration_ms: Option<u64>,
    /// True when the runtime dispatched this call into its concurrent
    /// read-only batch. The runtime's INTENT, which on its own says nothing
    /// about whether anything actually ran alongside it — a lone eligible read
    /// carries `parallel: true` too.
    pub parallel: bool,
    /// Identity of the concurrent burst this call was observed in, or `None`
    /// when it ran alone.
    ///
    /// Assigned by [`TranscriptState::push_tool_started`] from event order
    /// alone: a call that starts while another is still Running demonstrably
    /// overlapped it. That is an observation, not an inference from adjacency
    /// or timestamps — two calls half a second apart in consecutive rounds
    /// never share a batch, however close their clocks are.
    pub batch: Option<u32>,
    /// The turn's `elapsed_secs` when this call started, so a running command
    /// can show a live elapsed (`now - started`) instead of a static block.
    /// SIGNED: a reconnect back-dates it by the runtime's own elapsed.
    pub started_elapsed_secs: i64,
    /// The exit code the runtime reported for a command call.
    pub exit_code: Option<i32>,
    /// Live output of a command call (bounded tail), from the runtime.
    pub output: String,
    /// True when `output` dropped earlier output.
    pub output_truncated: bool,
    /// Per-call disclosure of a command's output. Pure display state.
    pub expanded: bool,
    /// This client's stop request for a running command.
    pub stop: StopRequest,
    /// Canonical unified diff of what this edit ACTUALLY changed, reported by
    /// the tool that made it. The inline diff renders from THIS when it is
    /// present: `arguments` say what the model wanted, and only execution
    /// knows where the change landed. `None` for every non-edit call, and for
    /// an edit whose location could not be established.
    pub applied_diff: Option<String>,
    /// A successful `update_goal(complete)` that follows a REFUSED closeout in
    /// the same turn.
    ///
    /// A plain accepted closeout is Silent bookkeeping, but when the turn has
    /// already shown a refusal, hiding the acceptance leaves the refusal as the
    /// last goal state the user read. Set from event order at completion, so a
    /// replayed history reaches the same conclusion.
    pub supersedes_refusal: bool,
    /// For `update_plan`: whether this call created the plan (`Some(true)`) or
    /// replaced an existing one (`Some(false)`). `None` for every other call
    /// and for blocks whose runtime event carried no operation fact (legacy
    /// sessions recorded before the fact existed).
    pub plan_created: Option<bool>,
    /// For `update_plan`: how many steps the runtime recorded for this
    /// declaration. `None` for every other call and for legacy events; the
    /// row then falls back to its historical line count.
    pub plan_steps: Option<usize>,
}

/// A burst of tool calls belonging to one execution round.
///
/// The boundary is the REAL one: every call the model requested in a single
/// response shares this group, and the next response's calls open a new one —
/// even when neither response produced visible assistant prose. `round` is the
/// runtime's model-step identity (the same value the durable
/// `TurnFinished.model_steps` / `RuntimeInjection.model_step` use). `None` is a
/// legacy transcript that never recorded it; grouping then falls back to the
/// pre-round heuristic so old sessions read exactly as before.
///
/// The group stays open after an individual call finishes because the model may
/// immediately issue another call in the SAME round. Keeping the whole burst
/// live prevents an early call from being committed to terminal scrollback
/// before the UI knows the group is complete and can collapse it to one summary
/// line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGroupBlock {
    pub calls: Vec<ToolCallBlock>,
    pub open: bool,
    /// How much of the group is painted: `Collapsed` shows the group's summary
    /// (an aggregate receipt for an exploration run, otherwise the head rows),
    /// `Expanded` shows every member row and its output. One truth for the
    /// whole group — see [`ToolGroupBlock::expanded`].
    pub display: DisplayMode,
    /// The execution round (model step) whose response made these calls.
    pub round: Option<u32>,
}

impl ToolGroupBlock {
    /// Whether every member's detail is revealed. Derived from [`Self::display`]
    /// rather than stored beside it, so a fold can never disagree with itself.
    pub fn expanded(&self) -> bool {
        self.display.is_expanded()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEndStatus {
    Completed,
    CompletedPartiallyUnverified,
    CompletedWithWarnings,
    Answered,
    /// The turn answered, but its `commit_task` declaration was refused, so
    /// no durable task was registered. This is not a Goal terminal: a paused
    /// or running Goal remains exactly as it was.
    AnsweredUnregistered,
    Truncated,
    Incomplete,
    /// The goal was declared blocked by the model: this window stopped, but
    /// the goal is not settled and `继续` can re-enter it. Distinct from
    /// [`Self::Incomplete`], which also covers budget and round ceilings.
    Blocked,
    /// The model ended this work window through `update_goal(yield)` while the
    /// goal still owes work. Nothing failed and nothing needs the user: the
    /// runtime continues the same goal in a fresh window. The marker is a
    /// neutral boundary, never the amber "incomplete" verdict.
    Yielded,
    /// The loop reached a clean end without committing an answer.
    ///
    /// Tool calls finishing is not a task finishing (§12): the turn's claim to
    /// be done is the answer it wrote, and a run whose model went quiet with no
    /// prose — or whose only prose a tool call then acted on — has made no such
    /// claim. Substituted for [`Self::Completed`] / [`Self::Answered`] so the
    /// green "任务已完成" cannot appear over an empty result.
    NoFinalAnswer,
    Failed,
    Cancelled,
    /// The owning runtime or process stopped before a normal terminal. Not a
    /// user cancellation: the durable outcome is `interrupted`, and a resumed
    /// session must show that difference instead of relabelling the kill.
    Interrupted,
}

/// Persistent boundary between one finished turn and the next user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEndBlock {
    pub status: TurnEndStatus,
    pub tool_calls: usize,
    pub elapsed_secs: u64,
    /// Optional product summary, e.g. `3 files · verify ✓`.
    pub summary: Option<String>,
    /// Runtime reason for incomplete / truncated / unverified / failed turns.
    /// Kept on the marker so it does not vanish with the status notification.
    pub detail: Option<String>,
    /// Wall clock when this turn ended (`HH:MM`). Empty on rows that predate
    /// the receipt, and on a replay that has no clock.
    pub ended_hm: Option<String>,
    /// Model steps in this turn. Zero means the turn recorded none.
    pub rounds: u32,
    /// This turn's provider usage, booked once by the runtime from its durable
    /// model-call ledger. Not the session window and not the footer's
    /// next-request gauge.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
}

/// Facts frozen onto a turn when it ends. Later requests must not rewrite it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnReceipt {
    pub ended_hm: Option<String>,
    pub rounds: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
}

/// One terminal failure, presented exactly once.
///
/// The primary line carries product copy (`title` + `summary`) and a muted
/// machine subtitle; the safe technical projection in `detail` is visible
/// only when the reader opens this disclosure. This is the single failure presentation — no separate
/// error item repeats the same failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureBlock {
    /// The reader's disclosure choice; failures begin collapsed.
    pub display: DisplayMode,
    /// Short localized title, e.g. `请求失败`.
    pub title: String,
    /// One-line product explanation.
    pub summary: String,
    /// Muted machine subtitle, e.g. `moonshot · invalid_request`.
    pub subtitle: Option<String>,
    /// Safe technical detail, shown inside this disclosure.
    pub detail: String,
}

/// A trusted post-turn handoff supplied through structured runtime data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapBlock {
    pub summary: Option<String>,
    pub next_step: Option<String>,
}

/// What the model declared when it produced a [`RecapBlock`].
///
/// The declaration is not the turn's outcome: the runtime can accept a
/// completion and still withdraw it, and a turn can end on a different
/// terminal. [`TurnHandoff::accepts_terminal`] is the only place that decides
/// whether the declaration may be shown as this turn's recap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnHandoffKind {
    Complete,
    Blocked,
}

/// One handoff candidate, with the declaration it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnHandoff {
    pub kind: TurnHandoffKind,
    pub recap: RecapBlock,
}

impl TurnHandoff {
    /// Whether this declaration is the account of a turn that ended on
    /// `status`.
    ///
    /// A completion is only a completion account when the runtime's own
    /// terminal says the work finished; a block is only a block account when
    /// the runtime recorded `Blocked`. Everything else — incomplete, failed,
    /// truncated, yielded, cancelled, no final answer — must not present a
    /// withdrawn or unrelated declaration as success.
    pub fn accepts_terminal(&self, status: TurnEndStatus) -> bool {
        match self.kind {
            TurnHandoffKind::Complete => matches!(
                status,
                TurnEndStatus::Completed
                    | TurnEndStatus::CompletedPartiallyUnverified
                    | TurnEndStatus::CompletedWithWarnings
            ),
            TurnHandoffKind::Blocked => status == TurnEndStatus::Blocked,
        }
    }
}

/// A durable goal recap (long-goal P3): the HISTORY presentation of one
/// persisted GoalCheckpoint. `recap.checkpoint_id` is its identity — the
/// expanded view presents the same persisted fields, never a client-side
/// re-summary — and it never moves into the lower runtime stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRecapBlock {
    pub recap: leveler_client_protocol::UiGoalRecap,
    pub expanded: bool,
}

/// One manual review in the conversation. The card is the reviewer's live
/// row and, once settled, the execution record: status, counts and the
/// investigations it launched stay where the review was requested. The formal
/// report itself is delivered as its own [`ReviewResultBlock`] at the moment
/// the review finished, so a review that settles several turns later produces
/// a new conversation entry instead of updating a card above the reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewBlock {
    pub summary: leveler_client_protocol::UiReviewSummary,
    /// The reviewer's current tool, while it runs. Presentation only.
    pub live_tool: Option<String>,
    /// Independent investigations this review launched, as runtime facts.
    pub investigations: Vec<leveler_client_protocol::UiReviewInvestigation>,
    /// A legacy inline report, attached only for rows written before the
    /// result-message delivery existed (or fetched by an explicit report
    /// query). New settlements deliver [`ReviewResultBlock`] instead.
    pub report: Option<Box<leveler_client_protocol::UiReviewReport>>,
    /// Whether the legacy inline report is expanded. Defaults to expanded;
    /// clicking the card folds a long report.
    pub expanded: bool,
    /// Reviewer wall time as reported by the runtime. Real elapsed time, never
    /// a fabricated percentage.
    pub elapsed_ms: u64,
    /// A native sub-agent row is showing this execution right now. While it
    /// does, the running review draws no card of its own: one execution, one
    /// projection. A client that reconnects mid-run has no child row (the
    /// child lives in the runtime, not the transcript), so its card is the
    /// only thing that can state the review is still going.
    pub native_child: bool,
    /// This review's result was delivered as its own conversation entry. The
    /// card then keeps its execution record and offers no report disclosure:
    /// the report is already below, in full.
    pub report_delivered: bool,
}

/// The formal report of one settled review as a conversation entry.
///
/// It is the reviewer's durable result, not a model-authored answer: the body
/// is composed from the review row's submitted report, findings, verdict and
/// coverage, and rendered through the ordinary assistant Markdown path. One
/// review has at most one of these entries, keyed by the review id; a repeated
/// terminal updates it in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewResultBlock {
    pub summary: leveler_client_protocol::UiReviewSummary,
    /// The durable report, when the row carries one. Boxed for the same reason
    /// as the legacy card field.
    pub report: Option<Box<leveler_client_protocol::UiReviewReport>>,
    /// Reviewer wall time as reported by the durable row.
    pub elapsed_ms: u64,
    /// The composed Markdown body and its parsed form. `done` + `Final` keep
    /// the ordinary assistant renderer's final-answer tone.
    pub body: AssistantBlock,
}

/// A spawned sub-agent (multi-agent delegation), one block per agent, updated
/// from running → done in place.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubAgentProgress {
    pub active: bool,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cached_input_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAgentBlock {
    pub id: String,
    /// Show the full result instead of the first few lines (Ctrl+O).
    pub expanded: bool,
    pub nickname: String,
    /// The declared agent it was spawned from, when it was.
    pub role: String,
    pub status: ToolStatus,
    /// The instructions given to the child at spawn, kept with the record.
    /// Nothing paints it: the conversation, the roster and the detail view all
    /// show `title`, because a spawn prompt is an instruction rather than a
    /// caption for a state.
    pub task: String,
    /// Short display name fixed at spawn. `None` when the spawn recorded none.
    /// This is the only task text the conversation shows.
    pub title: Option<String>,
    /// The prompt while running; a short result summary once done.
    pub detail: String,
    pub progress: SubAgentProgress,
    /// Latest tool/step from the runtime (real event; not invented stats).
    pub recent_step: Option<String>,
    /// The turn's `elapsed_secs` when this sub-agent started, so a live view can
    /// show each agent's own running time (`now_elapsed - started`). `0` when the
    /// start time is unknown (finish-without-start fallback).
    pub started_elapsed_secs: u64,
    /// Turn elapsed when the child settled. Preserves the collaboration
    /// duration after the live team panel disappears.
    pub settled_elapsed_secs: Option<u64>,
    /// What the parent did with what this child produced, projected from
    /// the runtime's `contribution`. `Pending` until the child finishes;
    /// `NotMeasured` when the runtime produced no projection — which is not
    /// the same fact as a measured zero and must not render as one.
    pub contribution: crate::multi_agent::Contribution,
    /// How the activation ended, once it has (typed by the runtime).
    pub stop: Option<leveler_client_protocol::ChildStop>,
    /// Which bound fired when `stop` is a budget stop (typed by the runtime).
    /// `None` when the runtime did not type one, or on rows recorded before it
    /// was carried — the renderer then says the generic budget word and never
    /// guesses the wall clock.
    pub limit: Option<leveler_client_protocol::ChildLimit>,
    /// The runtime recorded its activation as interrupted; the next turn
    /// continues it or settles it as lost. Not a failure.
    pub interrupted: bool,
    /// Its turn ended and no terminal reached this view. The UI holds no fact
    /// about how it ended.
    pub unreported: bool,
}

/// One block in the transcript.
/// Terminal state of one user shell execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserShellStatus {
    Running,
    /// The same execution moved to the background registry. It is still alive,
    /// but it is no longer the foreground shell and no longer owns Ctrl+C.
    Background,
    Success,
    Failed,
    Cancelled,
    /// Stopped, but the runtime could not confirm the process tree gone.
    Unknown,
}

impl UserShellStatus {
    /// A terminal record has an authoritative outcome and must never be
    /// downgraded by a late transfer event.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Success | Self::Failed | Self::Cancelled | Self::Unknown
        )
    }

    pub fn from_wire(status: &str) -> Self {
        match status {
            "background" => Self::Background,
            "success" => Self::Success,
            "cancelled" => Self::Cancelled,
            "unknown" => Self::Unknown,
            _ => Self::Failed,
        }
    }
}

/// Which stream a byte range of user-shell output came from. The runtime
/// interleaves stdout and stderr; the inline record keeps that provenance so
/// the two can have a subtle background difference without recolouring text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputMark {
    pub offset: usize,
    pub stderr: bool,
}

/// A user shell execution (`!command`) — NOT a tool call and NOT a user
/// message: it never enters the model conversation. Bounded, sanitized
/// output tail plus stream provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserShellBlock {
    pub id: leveler_core::UserShellId,
    pub command: String,
    pub cwd: String,
    pub status: UserShellStatus,
    pub output: String,
    pub output_marks: Vec<OutputMark>,
    pub output_truncated: bool,
    /// The exact on-disk capture directory once the runtime's copy finished.
    /// "Copy Output" reads it; the transcript never infers it from the painted
    /// text. `None` while the execution runs or when the copy failed.
    pub full_output: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    /// The background registry task linked to this execution after a
    /// foreground→background transfer. Display/identity only; the registry is
    /// the lifecycle authority.
    pub task_id: Option<String>,
    /// UI motion-clock baseline when it started. Back-dated on reconnect so a
    /// command that ran 21 minutes before the client attached still shows 21
    /// minutes, not 0.
    /// UI motion clock (milliseconds) at start. Signed so a reconnect can
    /// back-date a command that began before this client attached.
    pub started_motion_ms: i64,
    /// Which slice of the retained output the record is showing. Pure display
    /// state: it never changes what was captured, only what is painted.
    pub view: ShellOutputView,
}

/// The reader's position inside one output window.
///
/// `follow` pins the window to the newest rows, so streaming output never moves
/// the reader who is already at the bottom. Leaving the bottom turns it off and
/// `scroll` (visual rows from the top) becomes the authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellOutputView {
    pub scroll: usize,
    pub follow: bool,
}

impl Default for ShellOutputView {
    fn default() -> Self {
        Self {
            scroll: 0,
            follow: true,
        }
    }
}

/// Bounded client-side output tail for a user shell block. Large enough for a
/// real test run; the explicit truncation marker is never omitted.
pub const USER_SHELL_OUTPUT_CAP: usize = 1024 * 1024;

/// A result above either bound is browsed on the full-output page instead of
/// being wrapped into the Conversation. The page renders only its viewport;
/// the Conversation keeps the bounded preview in every case.
pub const USER_SHELL_INLINE_MAX_BYTES: usize = 256 * 1024;
pub const USER_SHELL_INLINE_MAX_LINES: usize = 2000;

impl UserShellBlock {
    /// Whether the byte at `offset` came from stderr (the last mark at or
    /// before it). Empty/unknown ranges are stdout.
    pub fn stream_at(&self, offset: usize) -> bool {
        self.output_marks
            .iter()
            .rev()
            .find(|mark| mark.offset <= offset)
            .is_some_and(|mark| mark.stderr)
    }

    /// Whether this finished result belongs on the full-output page.
    ///
    /// This is the ONE boundary: the reducer opens the page for it and the
    /// inline renderer keeps its bounded window. A capture is required; without
    /// one the retained text is the only truth and the record stays inline.
    pub fn needs_output_page(&self) -> bool {
        self.status.is_terminal()
            && self.full_output.is_some()
            && (self.output_truncated
                || self.output.len() > USER_SHELL_INLINE_MAX_BYTES
                || self.output.lines().count() > USER_SHELL_INLINE_MAX_LINES)
    }
}

/// Where one user input stands on its way into the model's context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputDelivery {
    /// Handed to the runtime by this client; no admission answer yet.
    Sending,
    /// Saved durably; no model round has taken it yet.
    Pending,
    /// Its row was committed to the runtime's model context.
    Delivered,
    /// Settled without delivery because the task was cancelled.
    Cancelled(String),
    /// Sent, but no answer proves whether the runtime admitted it.
    Unknown,
}

/// One user message whose delivery state the runtime reports.
///
/// The identity is the runtime's (or, before its first answer, this client's).
/// It is what makes the same input one row across the live event stream, a
/// resumed snapshot, and a retried submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputBlock {
    pub id: MessageId,
    pub text: String,
    pub state: InputDelivery,
    pub revision: i64,
    pub edit_expires_ms: Option<i64>,
    pub priority: bool,
    /// The turn this input was accepted for stopped before delivery; the
    /// runtime reserved it for the session's next turn. It is not editable.
    pub promoted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptItem {
    User(String),
    /// A user message carrying a delivery state. Painted as the user's text
    /// plus one short state line; the two lines are one record, so dedupe by
    /// identity never separates them.
    UserInput(UserInputBlock),
    Assistant(AssistantBlock),
    /// Model reasoning, persisted from the provider's own reasoning text. Live
    /// while streaming, immutable once done.
    Thought(ThoughtBlock),
    ToolGroup(ToolGroupBlock),
    /// Visible model reasoning. Not a disclosure: rendered directly.
    SubAgent(SubAgentBlock),
    UserShell(UserShellBlock),
    /// The exact last plan declaration when its owning turn reached a terminal.
    /// Historical only: active plan chrome lives in `AppState::plan`.
    Plan(UiPlan),
    Completion(UiCompletionReport),
    Error(String),
    /// A terminal failure, presented once (see [`FailureBlock`]).
    Failure(FailureBlock),
    /// Multi-line host note. Transcript-visible, not a 1-row status notification.
    Note(String),
    /// Durable model-generated recap of a settled turn (`※ 回顾`).
    ///
    /// It is persisted with the turn and replayed on reconnect; it is never
    /// part of the model-visible conversation. A goal terminal's structured
    /// recap is the separate [`TranscriptItem::Recap`].
    AwaySummary(String),
    TurnEnd(TurnEndBlock),
    Recap(RecapBlock),
    /// Durable goal checkpoint presentation (`✽ 阶段回顾`), click-expandable.
    GoalRecap(GoalRecapBlock),
    /// A manual review's conversation card (`/review`). The card carries the
    /// execution record; a settled review's formal report is delivered as its
    /// own [`ReviewResultBlock`] entry at the moment it finished.
    Review(ReviewBlock),
    /// The full formal report of a settled review, as a conversation entry.
    ReviewResult(ReviewResultBlock),
}

/// Whether this item is a reasoning block still streaming. The ONE definition
/// of "the live Thought", used by the writer and the reader.
fn is_open_thought(item: &TranscriptItem) -> bool {
    matches!(item, TranscriptItem::Thought(block) if !block.done)
}

/// A freshly opened reasoning block: live, unpinned, and `Truncated` — the
/// newest lines are exactly what a reader watching the model think wants.
fn live_thought(text: String) -> ThoughtBlock {
    ThoughtBlock {
        text,
        done: false,
        duration_ms: None,
        interrupted: false,
        live_since: Some(std::time::Instant::now()),
        display: DisplayMode::Truncated,
        display_pinned: false,
    }
}

/// The two-state fold some blocks still carry, expressed in the shared
/// vocabulary so no caller has to know which representation a block uses.
fn two_state(expanded: bool) -> DisplayMode {
    if expanded {
        DisplayMode::Expanded
    } else {
        DisplayMode::Collapsed
    }
}

/// Whether a transcript entry can be folded at all.
fn is_foldable_item(item: &TranscriptItem) -> bool {
    match item {
        TranscriptItem::Thought(_)
        | TranscriptItem::ToolGroup(_)
        | TranscriptItem::SubAgent(_)
        | TranscriptItem::UserShell(_)
        | TranscriptItem::GoalRecap(_)
        | TranscriptItem::Failure(_) => true,
        // A review becomes foldable only when its formal report exists; the
        // running row has no long body to hide.
        TranscriptItem::Review(block) => block.report.is_some(),
        _ => false,
    }
}

/// The ordered list of transcript blocks.
#[derive(Debug, Default, Clone)]
pub struct TranscriptState {
    items: Vec<TranscriptItem>,
    journal_inputs: Vec<UserInputBlock>,
    /// Settled review results waiting for a safe conversation boundary.
    ///
    /// A review settles independently of the turn in flight. Inserting its
    /// report while an assistant message is still streaming would put the
    /// report in the middle of the person's answer. The result is complete and
    /// durable at that point; only its PLACE waits for the answer to close.
    pending_review_results: Vec<ReviewResultBlock>,
    /// Structured task outcomes observed for lifecycle tools (`wait_task`)
    /// before their completion event arrives. Pending only; the completed
    /// call's status carries the outcome afterwards.
    pending_task_outcomes:
        std::collections::HashMap<ToolCallId, leveler_client_protocol::UiBackgroundTaskState>,
    /// Next concurrent-burst id. Monotonic for the session so two bursts are
    /// never confused after a group closes and reopens.
    next_batch: u32,
    /// Bumped on every mutation so the conversation renderer can cache its
    /// wrapped lines and only rebuild when the content actually changed. Every
    /// `&mut self` method calls [`Self::bump`]; over-bumping is safe (a wasted
    /// rebuild), under-bumping is not (stale render), so err toward bumping.
    version: u64,
}

/// Wall time the durable review row itself records, for a card built from
/// history. Live cards get the same number from progress ticks; history has no
/// ticks, so the start/end timestamps are the only real elapsed source and a
/// missing or malformed timestamp reads as unknown (`0`), never as a guess.
pub(crate) fn review_elapsed_ms(summary: &leveler_client_protocol::UiReviewSummary) -> u64 {
    let created = chrono::DateTime::parse_from_rfc3339(&summary.created_at).ok();
    let finished = summary
        .finished_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
    match (created, finished) {
        (Some(created), Some(finished)) => (finished - created)
            .num_milliseconds()
            .max(0)
            .try_into()
            .unwrap_or(0),
        _ => 0,
    }
}

/// One settled review's result entry. The body is composed Markdown from the
/// durable report, rendered by the same path a final assistant answer uses.
fn review_result_block(
    summary: leveler_client_protocol::UiReviewSummary,
    report: Option<leveler_client_protocol::UiReviewReport>,
    elapsed_ms: u64,
    body: String,
) -> ReviewResultBlock {
    let id = MessageId::new(format!("review-result:{}", summary.id));
    ReviewResultBlock {
        body: AssistantBlock {
            id,
            rendered: Some(MdDoc::parse(&body)),
            text: body,
            done: true,
            kind: AssistantKind::Final,
            reply_phase: ReplyPhase::Unfinished,
            stream_prefix: None,
        },
        summary,
        report: report.map(Box::new),
        elapsed_ms,
    }
}

impl TranscriptState {
    pub fn new() -> Self {
        Self::default()
    }

    /// A monotonic content version; changes whenever the transcript mutates.
    pub fn version(&self) -> u64 {
        self.version
    }

    #[inline]
    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    pub fn items(&self) -> &[TranscriptItem] {
        &self.items
    }

    /// Record the prefix rows a render pass proved final for one streaming
    /// assistant message.
    ///
    /// Deliberately does NOT call [`Self::bump`]: this is a render-side cache
    /// write, not a content change. Bumping here would invalidate the very
    /// conversation projection that just computed these rows and make every
    /// streaming frame rebuild from scratch — the cost this cache exists to
    /// remove.
    pub(crate) fn remember_assistant_prefix(&mut self, id: &MessageId, prefix: StreamPrefix) {
        if let Some(block) = self.items.iter_mut().rev().find_map(|item| match item {
            TranscriptItem::Assistant(b) if &b.id == id && !b.done => Some(b),
            _ => None,
        }) {
            block.stream_prefix = Some(prefix);
        }
    }
    /// Take `other`'s content as this transcript's, keeping the version
    /// moving forward so no cached render of the old content is reused.
    pub fn replace_with(&mut self, other: TranscriptState) {
        self.version = self.version.max(other.version).wrapping_add(1);
        self.items = other.items;
        self.journal_inputs = other.journal_inputs;
        self.pending_review_results = other.pending_review_results;
        self.pending_task_outcomes = other.pending_task_outcomes;
        self.next_batch = self.next_batch.max(other.next_batch);
    }

    /// Record the structured outcome of the background task a lifecycle tool
    /// observed. It is separate from the tool call's `ok` flag; the call's
    /// rendered status is derived from this outcome when both facts exist.
    pub fn set_tool_task_outcome(
        &mut self,
        id: &ToolCallId,
        outcome: leveler_client_protocol::UiBackgroundTaskState,
    ) {
        self.bump();
        if let Some(block) = self.tool_call_mut(id)
            && block.status != ToolStatus::Running
        {
            block.status = task_outcome_status(outcome);
            return;
        }
        self.pending_task_outcomes.insert(id.clone(), outcome);
    }

    pub fn items_mut(&mut self) -> &mut [TranscriptItem] {
        // The caller takes a mutable slice; assume it mutates and invalidate.
        self.bump();
        &mut self.items
    }

    /// Whether the projection has any conversation or input journal state.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.journal_inputs.is_empty()
    }

    /// Number of indexed conversation items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn push_user(&mut self, text: String) {
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::User(text));
    }

    pub fn push_user_if_new(&mut self, text: String) {
        self.bump();
        if matches!(self.items.last(), Some(TranscriptItem::User(existing)) if existing == &text) {
            return;
        }
        self.push_user(text);
    }

    /// Whether the projection already knows the input identity.
    pub fn has_input(&self, id: &MessageId) -> bool {
        self.input_state(id).is_some()
    }

    /// Delivered input rows in history order, followed by unsettled and
    /// cancelled inputs in admission order.
    pub fn inputs(&self) -> impl Iterator<Item = &UserInputBlock> {
        self.items
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::UserInput(block) => Some(block),
                _ => None,
            })
            .chain(self.journal_inputs.iter())
    }

    pub(crate) fn journal_inputs(&self) -> &[UserInputBlock] {
        &self.journal_inputs
    }

    /// Add one user input with its delivery state, unless the identity is
    /// already present. Identity — never text — is what deduplicates: two
    /// genuinely identical messages stay two rows.
    pub fn push_input(&mut self, id: MessageId, text: String, state: InputDelivery) -> bool {
        if self.set_input_state(&id, state.clone()) {
            return false;
        }
        self.bump();
        let block = UserInputBlock {
            id,
            text,
            state,
            revision: 0,
            edit_expires_ms: None,
            priority: false,
            promoted: false,
        };
        if block.state == InputDelivery::Delivered {
            self.close_tool_group();
            self.items.push(TranscriptItem::UserInput(block));
        } else {
            self.journal_inputs.push(block);
        }
        true
    }

    /// A seed announcement or a prior snapshot can establish promotion
    /// independently of the steer list. It cannot revive settled input.
    pub(crate) fn mark_input_promoted(&mut self, id: &MessageId) {
        if let Some(row) = self.journal_inputs.iter_mut().find(|row| &row.id == id)
            && row.state == InputDelivery::Pending
            && !row.promoted
        {
            row.promoted = true;
            self.bump();
        }
    }

    pub(crate) fn apply_pending_steer(&mut self, steer: leveler_client_protocol::UiPendingSteer) {
        if matches!(
            self.input_state(&steer.message_id),
            Some(InputDelivery::Delivered | InputDelivery::Cancelled(_))
        ) {
            return;
        }
        self.push_input(
            steer.message_id.clone(),
            steer.text.clone(),
            InputDelivery::Pending,
        );
        if let Some(row) = self
            .journal_inputs
            .iter_mut()
            .find(|row| row.id == steer.message_id)
            && steer.revision >= row.revision
        {
            row.text = steer.text;
            row.edit_expires_ms = steer.edit_expires_ms;
            row.priority |= steer.priority;
            row.promoted |= steer.promoted;
            row.revision = steer.revision;
            self.bump();
        }
    }

    /// Update the delivery state for `id`. Returns whether the identity was
    /// known.
    pub fn set_input_state(&mut self, id: &MessageId, state: InputDelivery) -> bool {
        let Some(index) = self.journal_inputs.iter().position(|block| &block.id == id) else {
            return self.inputs().any(|block| &block.id == id);
        };
        let block = &mut self.journal_inputs[index];
        if block.state == state || matches!(block.state, InputDelivery::Cancelled(_)) {
            return true;
        }
        block.state = state;
        if block.state == InputDelivery::Delivered {
            // Admission can precede many output events. Place the visible
            // user message at settlement, after the work that preceded it.
            let block = self.journal_inputs.remove(index);
            self.close_tool_group();
            self.items.push(TranscriptItem::UserInput(block));
        }
        self.bump();
        true
    }

    /// The delivery state currently painted for `id`, if the row exists.
    pub fn input_state(&self, id: &MessageId) -> Option<&InputDelivery> {
        self.inputs()
            .find(|block| &block.id == id)
            .map(|block| &block.state)
    }

    /// Drop a locally painted input the runtime explicitly refused. Text the
    /// runtime never admitted has no message to keep.
    pub fn remove_input(&mut self, id: &MessageId) -> bool {
        let Some(index) = self.journal_inputs.iter().position(|block| &block.id == id) else {
            return false;
        };
        self.bump();
        self.journal_inputs.remove(index);
        true
    }

    pub fn push_error(&mut self, text: String) {
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::Error(text));
    }

    /// Push the one presentation of a terminal failure.
    pub fn push_failure(&mut self, block: FailureBlock) {
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::Failure(block));
    }

    pub fn push_note(&mut self, text: String) {
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::Note(text));
    }

    pub fn remove_item(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        self.bump();
        true
    }

    pub fn move_item_to_tail(&mut self, index: usize) -> Option<usize> {
        if index + 1 >= self.items.len() {
            return (index < self.items.len()).then_some(index);
        }
        let item = self.items.remove(index);
        self.items.push(item);
        self.bump();
        Some(self.items.len() - 1)
    }

    pub fn push_away_summary(&mut self, text: String) {
        self.bump();
        self.close_tool_group();
        // One review for the turn that just closed. It follows the receipt,
        // so the separator stays with the work and the review reads as what
        // is next. A second review for the same turn is dropped.
        if matches!(
            self.items.as_slice(),
            [.., TranscriptItem::AwaySummary(_)]
                | [
                    ..,
                    TranscriptItem::AwaySummary(_),
                    TranscriptItem::TurnEnd(_)
                ]
        ) {
            return;
        }
        self.items.push(TranscriptItem::AwaySummary(text));
    }

    pub fn push_completion(&mut self, report: UiCompletionReport) {
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::Completion(report));
    }

    pub fn push_plan(&mut self, plan: UiPlan) {
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::Plan(plan));
    }

    pub fn push_turn_end(
        &mut self,
        status: TurnEndStatus,
        tool_calls: usize,
        elapsed_secs: u64,
        summary: Option<String>,
        detail: Option<String>,
    ) {
        self.push_turn_end_with_receipt(
            status,
            tool_calls,
            elapsed_secs,
            summary,
            detail,
            TurnReceipt::default(),
        );
    }

    pub fn push_turn_end_with_receipt(
        &mut self,
        status: TurnEndStatus,
        tool_calls: usize,
        elapsed_secs: u64,
        summary: Option<String>,
        detail: Option<String>,
        receipt: TurnReceipt,
    ) {
        // The turn ended with nothing acting on the last prose: that prose is
        // the answer. Runs before the duplicate guard so a suppressed second
        // marker still cannot leave a block undecided.
        self.decide_pending_assistants(AssistantKind::Final);
        let already_ended = matches!(self.items.last(), Some(TranscriptItem::TurnEnd(_)))
            || matches!(
                self.items.as_slice(),
                [.., TranscriptItem::TurnEnd(_), TranscriptItem::Recap(_)]
            );
        if already_ended {
            return;
        }
        if matches!(
            status,
            TurnEndStatus::Completed
                | TurnEndStatus::CompletedPartiallyUnverified
                | TurnEndStatus::CompletedWithWarnings
                | TurnEndStatus::Answered
                | TurnEndStatus::AnsweredUnregistered
        ) {
            self.settle_copyable_reply();
        }
        self.bump();
        self.close_tool_group();
        self.items.push(TranscriptItem::TurnEnd(TurnEndBlock {
            status,
            tool_calls,
            elapsed_secs,
            summary,
            detail,
            ended_hm: receipt.ended_hm,
            rounds: receipt.rounds,
            input_tokens: receipt.input_tokens,
            output_tokens: receipt.output_tokens,
            cached_tokens: receipt.cached_tokens,
        }));
    }

    fn settle_copyable_reply(&mut self) {
        let mut candidate = None;
        for item in self.items.iter_mut().rev() {
            match item {
                TranscriptItem::TurnEnd(_) | TranscriptItem::User(_) => break,
                // A delivery fact can precede later settlement narration.
                // Its explicit answer still owns this turn's only actions.
                TranscriptItem::Assistant(block) if block.reply_phase == ReplyPhase::Final => {
                    return;
                }
                TranscriptItem::Assistant(block)
                    if candidate.is_none()
                        && block.kind == AssistantKind::Final
                        && block.reply_phase == ReplyPhase::MessageComplete =>
                {
                    candidate = Some(block);
                }
                _ => {}
            }
        }
        if let Some(block) = candidate {
            block.reply_phase = ReplyPhase::Final;
        }
    }

    /// Model steps in the turn that has not been closed yet.
    ///
    /// Each tool group is one step that called tools. Prose after the last
    /// group (or prose with no tools) is the step that answered. Narration
    /// before a tool call is that call's own step, not another one.
    pub fn current_turn_rounds(&self) -> u32 {
        let start = self
            .items
            .iter()
            .rposition(|item| matches!(item, TranscriptItem::TurnEnd(_)))
            .map(|index| index + 1)
            .unwrap_or(0);
        let slice = &self.items[start..];
        let groups = slice
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ToolGroup(_)))
            .count() as u32;
        let after_last_group = slice
            .iter()
            .rposition(|item| matches!(item, TranscriptItem::ToolGroup(_)))
            .map(|index| index + 1)
            .unwrap_or(0);
        let prose_after = slice.iter().skip(after_last_group).any(|item| {
            matches!(item, TranscriptItem::Assistant(block) if !block.text.trim().is_empty())
        });
        groups + u32::from(prose_after)
    }

    pub fn push_recap(&mut self, recap: RecapBlock) {
        self.bump();
        if matches!(self.items.last(), Some(TranscriptItem::Recap(_))) {
            return;
        }
        self.close_tool_group();
        self.items.push(TranscriptItem::Recap(recap));
    }

    /// Append a durable goal recap. Idempotent on `checkpoint_id`:
    /// at-least-once event delivery (or a snapshot replay racing a live
    /// event) must not duplicate a checkpoint's history item.
    pub fn push_goal_recap(&mut self, recap: leveler_client_protocol::UiGoalRecap) {
        self.bump();
        if self.items.iter().any(|item| {
            matches!(item, TranscriptItem::GoalRecap(block)
                if block.recap.checkpoint_id == recap.checkpoint_id)
        }) {
            return;
        }
        self.close_tool_group();
        self.items.push(TranscriptItem::GoalRecap(GoalRecapBlock {
            recap,
            expanded: false,
        }));
    }

    /// Insert or update one review card. Identity is the durable review id:
    /// a live `ReviewStarted`, a reconnect's history list and a repeated
    /// terminal all converge on the same block. A report already attached is
    /// never dropped by a newer transient summary.
    pub fn upsert_review(&mut self, summary: leveler_client_protocol::UiReviewSummary) {
        self.bump();
        if let Some(block) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == summary.id => Some(block),
            _ => None,
        }) {
            block.investigations = summary.investigations.clone();
            block.summary = summary;
            block.live_tool = None;
            return;
        }
        self.close_tool_group();
        let investigations = summary.investigations.clone();
        let review_id = summary.id.clone();
        let elapsed_ms = if summary.status.settled() {
            review_elapsed_ms(&summary)
        } else {
            0
        };
        // A result can be known before its started notice (a dropped live
        // start, an out-of-order resync). The execution record still belongs
        // BEFORE the result it produced, so insert it there instead of
        // appending a card that would read as a second, later event. The card
        // is also told the result exists, so it never advertises a second,
        // folded copy of a report the conversation already carries.
        let before_result = self.items.iter().position(|item| {
            matches!(item, TranscriptItem::ReviewResult(result) if result.summary.id == review_id)
        });
        let block = TranscriptItem::Review(ReviewBlock {
            summary,
            live_tool: None,
            investigations,
            report: None,
            expanded: true,
            elapsed_ms,
            native_child: false,
            report_delivered: before_result.is_some(),
        });
        match before_result {
            Some(index) => self.items.insert(index, block),
            None => self.items.push(block),
        }
    }

    /// A native sub-agent row for this review exists in the conversation. The
    /// card stops being the running projection from that point on.
    pub fn mark_review_native_child(&mut self, id: &str) {
        let mut changed = false;
        for item in &mut self.items {
            if let TranscriptItem::Review(block) = item
                && block.summary.id == id
                && !block.native_child
            {
                block.native_child = true;
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
    }

    /// Attach the durable formal report to its review card. A repeated
    /// terminal is idempotent: the same id replaces its report in place.
    pub fn attach_review_report(
        &mut self,
        summary: leveler_client_protocol::UiReviewSummary,
        report: Option<leveler_client_protocol::UiReviewReport>,
    ) {
        let review_id = summary.id.clone();
        self.upsert_review(summary);
        let Some(block) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == review_id => Some(block),
            _ => None,
        }) else {
            return;
        };
        // A terminal event without a fetched report must not erase one this
        // block already shows: duplicate or stale settlements are common on
        // resume, and the durable row is the same row.
        if let Some(report) = report {
            block.report = Some(Box::new(report));
        }
        if block.elapsed_ms == 0 {
            block.elapsed_ms = review_elapsed_ms(&block.summary);
        }
        block.live_tool = None;
        self.bump();
    }

    /// Fold or unfold the inline report attached to one review block.
    pub fn toggle_review_report(&mut self, review_id: &str) -> bool {
        let Some(block) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == review_id => Some(block),
            _ => None,
        }) else {
            return false;
        };
        if block.report.is_none() {
            return false;
        }
        block.expanded = !block.expanded;
        self.bump();
        true
    }

    /// Update a running review's transient tool label without touching its
    /// durable state.
    pub fn note_review_progress(
        &mut self,
        review_id: &str,
        tool: Option<String>,
        status: Option<leveler_client_protocol::UiReviewStatus>,
        investigations: Vec<leveler_client_protocol::UiReviewInvestigation>,
        elapsed_ms: u64,
    ) {
        let Some(block) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == review_id => Some(block),
            _ => None,
        }) else {
            return;
        };
        if let Some(tool) = tool {
            block.live_tool = Some(tool);
        }
        if let Some(status) = status {
            block.summary.status = status;
        }
        block.investigations = investigations;
        block.elapsed_ms = elapsed_ms;
        self.bump();
    }

    /// Apply a review terminal to its execution card, keeping the card where
    /// the request was made.
    ///
    /// The formal report is not attached here. It is delivered as its own
    /// conversation entry at the moment the review finished, which is what a
    /// person who kept chatting while the review ran actually sees.
    pub fn apply_review_terminal(&mut self, summary: leveler_client_protocol::UiReviewSummary) {
        self.bump();
        let Some(block) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == summary.id => Some(block),
            _ => None,
        }) else {
            return;
        };
        block.investigations = summary.investigations.clone();
        block.summary = summary;
        block.live_tool = None;
        if block.elapsed_ms == 0 {
            block.elapsed_ms = review_elapsed_ms(&block.summary);
        }
    }

    /// Append the delivered formal report of one review.
    ///
    /// Identity is the durable review id: a repeated terminal, a history
    /// replay racing a live event, or a re-fetch must converge on the same
    /// entry instead of printing the report twice. A different report revision
    /// updates the entry in place; it never creates a second copy.
    pub fn push_review_result(
        &mut self,
        summary: leveler_client_protocol::UiReviewSummary,
        report: Option<leveler_client_protocol::UiReviewReport>,
        elapsed_ms: u64,
        body: String,
    ) -> bool {
        let block = review_result_block(summary, report, elapsed_ms, body);
        self.insert_review_result(block)
    }

    /// Hold a settled review's result until the conversation reaches a safe
    /// boundary (no assistant message still streaming).
    pub fn defer_review_result(
        &mut self,
        summary: leveler_client_protocol::UiReviewSummary,
        report: Option<leveler_client_protocol::UiReviewReport>,
        elapsed_ms: u64,
        body: String,
    ) -> bool {
        if self.has_review_result(&summary.id) {
            // A duplicate/revision of an entry already in the timeline is
            // updated where it stands; it is not a new placement problem.
            return self.push_review_result(summary, report, elapsed_ms, body);
        }
        let block = review_result_block(summary, report, elapsed_ms, body);
        let id = block.summary.id.clone();
        if let Some(existing) = self
            .pending_review_results
            .iter_mut()
            .find(|pending| pending.summary.id == id)
        {
            *existing = block;
        } else {
            self.pending_review_results.push(block);
        }
        self.bump();
        true
    }

    /// Deliver any held review results now that no assistant message is open.
    ///
    /// Called at every boundary that ends streaming: an assistant message
    /// completing and a turn finalizing (cancelled and failed turns included).
    /// A result is never dropped because its turn was cancelled.
    pub fn flush_pending_review_results(&mut self) -> bool {
        if self.has_open_assistant() || self.pending_review_results.is_empty() {
            return false;
        }
        let pending = std::mem::take(&mut self.pending_review_results);
        let mut changed = false;
        for block in pending {
            changed |= self.insert_review_result(block);
        }
        changed
    }

    /// Whether an assistant message is still being written. The one test that
    /// decides whether a review result may enter the timeline right now.
    pub fn has_open_assistant(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, TranscriptItem::Assistant(block) if !block.done))
    }

    /// Whether this review's formal report already has its conversation entry.
    pub fn has_review_result(&self, id: &str) -> bool {
        self.items.iter().any(
            |item| matches!(item, TranscriptItem::ReviewResult(block) if block.summary.id == id),
        ) || self
            .pending_review_results
            .iter()
            .any(|block| block.summary.id == id)
    }

    fn insert_review_result(&mut self, block: ReviewResultBlock) -> bool {
        self.bump();
        let review_id = block.summary.id.clone();
        if let Some(existing) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::ReviewResult(existing) if existing.summary.id == review_id => {
                Some(existing)
            }
            _ => None,
        }) {
            if *existing == block {
                return false;
            }
            *existing = block;
        } else {
            self.close_tool_group();
            self.items.push(TranscriptItem::ReviewResult(block));
        }
        // The card is the execution record; it says the report was delivered
        // so it never offers a second, folded copy of the same report.
        if let Some(card) = self.items.iter_mut().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == review_id => Some(block),
            _ => None,
        }) {
            card.report_delivered = true;
            // One report, one place. A history attach that raced this delivery
            // left a copy on the card; the conversation entry is now the
            // authority, so the card keeps only its execution record.
            card.report = None;
            card.expanded = false;
        }
        true
    }

    /// Append a page of stored review cards and the newest reports. The
    /// runtime lists newest first; history is conversation order, so this
    /// walks backwards. Existing ids are updated in place, never duplicated.
    ///
    /// A review whose settlement notice exists (`delivered`) is a result this
    /// conversation already delivered; it is returned for the caller to
    /// materialize exactly as the live terminal would, so the answer to a
    /// reconnect produces the same conversation entry as the event it missed.
    /// Rows written before result messages existed have no notice, so their
    /// inline report remains the readable form.
    pub fn push_review_history(
        &mut self,
        mut summaries: Vec<leveler_client_protocol::UiReviewSummary>,
        reports: Vec<leveler_client_protocol::UiReviewReport>,
        delivered: &[String],
    ) -> Vec<(
        leveler_client_protocol::UiReviewSummary,
        leveler_client_protocol::UiReviewReport,
    )> {
        summaries.reverse();
        let mut results = Vec::new();
        for summary in summaries {
            let report = reports
                .iter()
                .find(|report| report.summary.id == summary.id)
                .cloned();
            let is_delivered = delivered.iter().any(|id| id == &summary.id);
            if is_delivered {
                // The execution record keeps the terminal it reached whether
                // or not the result entry still exists in this view. No report
                // is attached to it: the conversation entry is the one copy.
                self.attach_review_report(summary.clone(), None);
                if let Some(report) = report {
                    results.push((summary, report));
                }
                // A repeated answer without the report (the transfer cap, or
                // a terminal that never had one) must not erase a report this
                // review already delivered.
                continue;
            }
            self.attach_review_report(summary, report);
        }
        results
    }

    /// The review card with this id, if the conversation holds one.
    pub fn review(&self, id: &str) -> Option<&ReviewBlock> {
        self.items.iter().find_map(|item| match item {
            TranscriptItem::Review(block) if block.summary.id == id => Some(block),
            _ => None,
        })
    }

    /// Every review card in the conversation, in transcript order. Read-only:
    /// the durable review row remains the authority for status and report.
    pub fn reviews(&self) -> impl Iterator<Item = &ReviewBlock> {
        self.items.iter().filter_map(|item| match item {
            TranscriptItem::Review(block) => Some(block),
            _ => None,
        })
    }

    /// Return the latest structured handoff candidate of this turn, with the
    /// declaration it came from. Freeform assistant prose is never used.
    ///
    /// The caller must gate it on the turn's terminal through
    /// [`TurnHandoff::accepts_terminal`]: an `Ok` tool result means the runtime
    /// accepted the declaration when it was made, not that the turn ended on
    /// that outcome (a completion can be withdrawn before the terminal).
    pub fn latest_turn_handoff(&self) -> Option<TurnHandoff> {
        for item in self.items.iter().rev() {
            match item {
                TranscriptItem::TurnEnd(_) => break,
                TranscriptItem::ToolGroup(group) => {
                    for call in group.calls.iter().rev() {
                        if call.name != "update_goal" || call.status != ToolStatus::Ok {
                            continue;
                        }
                        let value =
                            serde_json::from_str::<serde_json::Value>(&call.arguments).ok()?;
                        let kind = match value.get("status").and_then(serde_json::Value::as_str) {
                            Some("complete") => TurnHandoffKind::Complete,
                            Some("blocked") => TurnHandoffKind::Blocked,
                            _ => continue,
                        };
                        let next_step = value
                            .get("next_step")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                            .and_then(|text| compact_summary(text, 160));
                        let summary = value
                            .get("summary")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                            .and_then(|text| compact_summary(text, 320));
                        if summary.is_none() && next_step.is_none() {
                            continue;
                        }
                        return Some(TurnHandoff {
                            kind,
                            recap: RecapBlock { summary, next_step },
                        });
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Settle this turn's answer classification and report whether it has one.
    ///
    /// The `Final` decision is made at exactly one mechanical moment — the turn
    /// ending on prose nothing acted on — and it has to be made BEFORE anyone
    /// asks whether an answer exists, or every block is still `Pending` and the
    /// answer looks absent. Doing both here is what keeps the two in step;
    /// asking first and deciding later is the ordering bug this replaced.
    /// Idempotent: [`Self::push_turn_end`] decides again and changes nothing.
    pub fn settle_final_answer(&mut self) -> bool {
        self.decide_pending_assistants(AssistantKind::Final);
        self.has_committed_final_answer()
    }

    /// Whether this turn committed an answer: a finished assistant message,
    /// classified [`AssistantKind::Final`], with text in it.
    ///
    /// Only the current turn counts — the scan stops at the previous turn-end
    /// marker or user prompt, so last turn's answer can never vouch for this
    /// one. Prefer [`Self::settle_final_answer`], which makes the `Final`
    /// decision first instead of trusting the caller to have made it.
    pub fn has_committed_final_answer(&self) -> bool {
        for item in self.items.iter().rev() {
            match item {
                TranscriptItem::TurnEnd(_) | TranscriptItem::User(_) => return false,
                TranscriptItem::Assistant(block) => {
                    if block.done
                        && block.kind == AssistantKind::Final
                        && !block.text.trim().is_empty()
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Name the answer the runtime already committed.
    ///
    /// `text` is the delivery record, not a description of it. The first
    /// assistant block in the current turn whose trimmed text equals that
    /// record becomes [`AssistantKind::Final`]. Every other assistant block in
    /// the turn becomes [`AssistantKind::Progress`], including ones the
    /// turn-end classifier already marked Final: a progress note written after
    /// the answer must not stay the answer. The scan is the current turn: it
    /// starts after the previous turn-end marker or user prompt. A marker that
    /// already closed this turn is the scan's end, so a late delivery fact
    /// still names that turn.
    ///
    /// A record that matches nothing changes nothing. The caller does not
    /// invent a message, and the ordinary turn-end rule still applies.
    pub fn commit_named_answer(&mut self, text: &str) {
        let wanted = text.trim();
        if wanted.is_empty() {
            return;
        }
        // A delivery fact can arrive after the turn-end marker. That marker
        // closes the turn the fact belongs to, so it is the scan's end, not
        // its start. The previous marker (or the user prompt) is the start.
        let mut end = self.items.len();
        while end > 0 {
            match &self.items[end - 1] {
                TranscriptItem::TurnEnd(_)
                | TranscriptItem::Recap(_)
                | TranscriptItem::GoalRecap(_) => end -= 1,
                _ => break,
            }
        }
        let start = self.items[..end]
            .iter()
            .rposition(|item| matches!(item, TranscriptItem::TurnEnd(_) | TranscriptItem::User(_)))
            .map(|index| index + 1)
            .unwrap_or(0);
        let Some(answer_at) = self.items[start..end].iter().position(|item| {
            matches!(
                item,
                TranscriptItem::Assistant(block) if block.text.trim() == wanted
            )
        }) else {
            return;
        };
        let answer_at = start + answer_at;
        let mut changed = false;
        for (index, item) in self.items.iter_mut().enumerate().take(end).skip(start) {
            let TranscriptItem::Assistant(block) = item else {
                continue;
            };
            let kind = if index == answer_at {
                AssistantKind::Final
            } else {
                AssistantKind::Progress
            };
            let phase = match (kind, block.reply_phase) {
                (AssistantKind::Final, ReplyPhase::MessageComplete) => ReplyPhase::Final,
                (AssistantKind::Progress, ReplyPhase::Final) => ReplyPhase::MessageComplete,
                (_, phase) => phase,
            };
            if block.kind != kind || block.reply_phase != phase {
                block.kind = kind;
                block.reply_phase = phase;
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
    }

    /// Decide every still-undecided assistant block, from event order alone.
    ///
    /// Called at the two mechanical moments that carry the fact: a tool call
    /// starting proves the prose before it was not the answer, and a turn
    /// ending on prose proves it was. Idempotent — a block already decided
    /// keeps its kind, so a duplicate or replayed event cannot reclassify
    /// history.
    fn decide_pending_assistants(&mut self, kind: AssistantKind) {
        // The answer is the last prose the turn wrote. An earlier message in
        // the same turn that a work call did not already demote (a transition
        // published beside a bookkeeping call, the runtime's delivery request
        // in between) is narration: the turn did not end on it. Marking every
        // pending block Final would present a transition as a second answer.
        let answer_index = if kind == AssistantKind::Final {
            self.items.iter().rposition(|item| {
                matches!(
                    item,
                    TranscriptItem::Assistant(block)
                        if block.kind == AssistantKind::Pending
                            && !block.text.trim().is_empty()
                )
            })
        } else {
            None
        };
        let mut changed = false;
        for (index, item) in self.items.iter_mut().enumerate() {
            if let TranscriptItem::Assistant(block) = item
                && block.kind == AssistantKind::Pending
            {
                block.kind = if answer_index.is_some_and(|answer| answer != index) {
                    AssistantKind::Progress
                } else {
                    kind
                };
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
    }

    /// Begin a new assistant message that deltas will target.
    pub fn begin_assistant(&mut self, id: MessageId) {
        self.bump();
        // Guard against a duplicate start for the same id.
        if self.assistant_mut(&id).is_none() {
            self.close_tool_group();
            self.items.push(TranscriptItem::Assistant(AssistantBlock {
                id,
                text: String::new(),
                done: false,
                rendered: None,
                kind: AssistantKind::Pending,
                reply_phase: ReplyPhase::Unfinished,
                stream_prefix: None,
            }));
        }
    }

    /// Remove an unfinished assistant block from a failed stream attempt.
    pub fn reset_assistant_attempt(&mut self, id: &MessageId) {
        self.bump();
        self.items.retain(|item| {
            !matches!(item, TranscriptItem::Assistant(block) if &block.id == id && !block.done)
        });
    }

    /// Append streamed text to an assistant message, starting it if needed. If
    /// the message was already finished (a late delta, e.g. a stream retry that
    /// re-emits after completion), reopen it so the new text actually renders
    /// (the cached `rendered` would otherwise hide it).
    pub fn append_assistant(&mut self, id: &MessageId, delta: &str) {
        self.bump();
        match self.assistant_mut(id) {
            Some(block) => {
                block.text.push_str(delta);
                block.reply_phase = ReplyPhase::Unfinished;
                block.done = false;
                block.rendered = None;
                // `stream_prefix` is deliberately kept: it holds rows the
                // previous parse proved final, and appending text cannot move
                // them. The renderer re-validates it against the width.
            }
            None => {
                self.close_tool_group();
                self.items.push(TranscriptItem::Assistant(AssistantBlock {
                    id: id.clone(),
                    text: delta.to_string(),
                    done: false,
                    rendered: None,
                    kind: AssistantKind::Pending,
                    reply_phase: ReplyPhase::Unfinished,
                    stream_prefix: None,
                }));
            }
        }
    }

    /// A recorded new turn also ends any unclosed predecessor. Its uncommitted
    /// narration must never become the answer to that new turn.
    pub(crate) fn abandon_unsettled_reply(&mut self) {
        self.decide_pending_assistants(AssistantKind::Progress);
    }

    /// Mark an assistant message complete and parse its markdown once.
    pub fn finish_assistant(&mut self, id: &MessageId) {
        self.bump();
        if let Some(block) = self.assistant_mut(id) {
            block.done = true;
            if block.reply_phase == ReplyPhase::Unfinished {
                block.reply_phase = ReplyPhase::MessageComplete;
            }
            block.rendered = Some(MdDoc::parse(&block.text));
        }
        // The answer closed: a review that settled while it streamed can take
        // its place after it now.
        self.flush_pending_review_results();
    }

    /// Open a live reasoning block. A second start for the same segment is a
    /// no-op, so a duplicate event cannot create two Thought blocks.
    pub fn begin_thought(&mut self) {
        self.bump();
        if self.has_open_thought() {
            return;
        }
        self.close_tool_group();
        self.items
            .push(TranscriptItem::Thought(live_thought(String::new())));
    }

    /// Append streamed reasoning to the open block, opening one if needed.
    ///
    /// This is what keeps a live Thought a SINGLE mutable block: every delta
    /// grows the same item in place instead of appending a new transcript item.
    pub fn append_thought(&mut self, delta: &str) {
        self.bump();
        if let Some(index) = self.items.iter().rposition(is_open_thought) {
            if let Some(TranscriptItem::Thought(block)) = self.items.get_mut(index) {
                block.text.push_str(delta);
            }
            return;
        }
        self.close_tool_group();
        self.items
            .push(TranscriptItem::Thought(live_thought(delta.to_string())));
    }

    /// Freeze the open reasoning block into immutable history.
    ///
    /// `duration_ms` is the runtime's own measurement. `None` means the runtime
    /// never reported a clean boundary, so the segment is marked interrupted —
    /// an interrupted Thought is never presented as a finished one.
    pub fn finish_thought(&mut self, duration_ms: Option<u64>) {
        if !self.has_open_thought() {
            return;
        }
        self.bump();
        let open = self.items.iter().rposition(is_open_thought);
        if let Some(TranscriptItem::Thought(block)) =
            open.and_then(|index| self.items.get_mut(index))
        {
            // A clean completion reports the runtime's own measurement. A
            // boundary without one is INTERRUPTED, and reports the elapsed the
            // segment actually got — never a fabricated zero and never a
            // completion claim.
            block.done = true;
            block.interrupted = duration_ms.is_none();
            block.duration_ms = duration_ms.or_else(|| {
                block
                    .live_since
                    .map(|started| started.elapsed().as_millis() as u64)
            });
            block.live_since = None;
            // The reasoning is over: its body is now evidence, not activity.
            // Fold it unless the reader asked for it to stay open — the rule
            // `fold::toggled` already encodes for a finished entry.
            if !block.display_pinned {
                block.display = fold::collapse_target(false);
            }
        }
    }

    /// Discard an open reasoning block. A retried attempt's partial reasoning is
    /// spent with the deltas it arrived in, not a Thought.
    pub fn reset_thought(&mut self) {
        self.bump();
        self.items.retain(|item| !is_open_thought(item));
    }

    fn has_open_thought(&self) -> bool {
        self.items.iter().any(is_open_thought)
    }

    /// Whether a reasoning block is currently streaming. The status line reads
    /// this instead of keeping its own copy of the reasoning text.
    pub fn is_thinking(&self) -> bool {
        self.has_open_thought()
    }

    /// The reasoning text still streaming, when there is one.
    pub fn live_thought_text(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|item| match item {
            TranscriptItem::Thought(block) if !block.done => Some(block.text.as_str()),
            _ => None,
        })
    }

    /// Finalize any block left in-flight when a turn ends (fail/cancel/lag can
    /// drop the `Completed` event). Without this, a running tool/sub-agent block
    /// or an unfinished assistant message stays "live" forever — never committing
    /// to scrollback, showing a stuck spinner/cursor. A cleanly-completed turn has
    /// nothing in-flight, so this is a no-op there.
    /// Reviews in this transcript that have not settled, plus the independent
    /// investigations they still own. Their execution is a session-level
    /// child: a turn ending says nothing about it.
    ///
    /// The investigations are part of the same execution. The reviewer's
    /// `SubAgentUpdated` rows carry their own ids, so without this a turn
    /// boundary marked a running investigation as a child that lost its
    /// terminal — red `未收到结束状态` over an agent still spending model
    /// calls.
    pub fn live_review_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        for item in &self.items {
            let TranscriptItem::Review(block) = item else {
                continue;
            };
            if block.summary.status.settled() {
                continue;
            }
            ids.push(block.summary.id.clone());
            ids.extend(
                block
                    .investigations
                    .iter()
                    .filter(|investigation| {
                        investigation.state
                            == leveler_client_protocol::UiReviewInvestigationState::Running
                    })
                    .map(|investigation| investigation.id.clone()),
            );
        }
        ids
    }

    /// Whether `id` is a child of a review that has not settled. Cheap
    /// membership test for the render path: a review's children are runtime
    /// activity, not this turn's Main work.
    pub fn is_live_review_child(&self, id: &str) -> bool {
        self.items.iter().any(|item| match item {
            TranscriptItem::Review(block) if !block.summary.status.settled() => {
                block.summary.id == id
                    || block.investigations.iter().any(|investigation| {
                        investigation.id == id
                            && investigation.state
                                == leveler_client_protocol::UiReviewInvestigationState::Running
                    })
            }
            _ => false,
        })
    }

    pub fn finalize_in_flight(&mut self) {
        self.bump();
        self.pending_task_outcomes.clear();
        // A session-level review is not this turn's child. Its row stays live
        // while the review runs; only the review's own terminal may settle it.
        let live_reviews = self.live_review_ids();
        for item in &mut self.items {
            match item {
                TranscriptItem::Assistant(b) if !b.done => {
                    b.done = true;
                    b.rendered = Some(MdDoc::parse(&b.text));
                }
                // No `ReasoningCompleted` ever reached this view: freeze what
                // actually arrived and mark it interrupted, never finished.
                TranscriptItem::Thought(b) if !b.done => {
                    b.done = true;
                    b.interrupted = true;
                    b.duration_ms = b
                        .live_since
                        .map(|started| started.elapsed().as_millis() as u64);
                    b.live_since = None;
                    if !b.display_pinned {
                        b.display = fold::collapse_target(false);
                    }
                }
                TranscriptItem::ToolGroup(group) => {
                    group.open = false;
                    // No terminal reached this view: the outcome is unknown,
                    // not a failure the UI made up.
                    for call in &mut group.calls {
                        if call.status == ToolStatus::Running {
                            call.status = ToolStatus::Unknown;
                            if call
                                .timing
                                .as_ref()
                                .is_none_or(|timing| !timing.runtime.finished)
                            {
                                call.timing = None;
                            }
                        }
                    }
                }
                // The turn ended and no terminal reached us. Failed or
                // interrupted would both be facts the UI invented; say only
                // that no terminal arrived.
                TranscriptItem::SubAgent(b)
                    if b.status == ToolStatus::Running && !live_reviews.contains(&b.id) =>
                {
                    b.status = ToolStatus::Failed;
                    b.unreported = true;
                }
                _ => {}
            }
        }
        // A review result that was waiting on the answer must not be lost when
        // the turn ends without one (cancel, failure, history cutoff).
        self.flush_pending_review_results();
    }

    /// Stamp `call` with the batch it was observed in.
    ///
    /// The fact used is event order, not time: this call is starting while the
    /// open group still holds a Running call, so the two were in flight
    /// together. Both halves are required — the runtime must have dispatched
    /// each into its concurrent batch (`parallel`), and they must have
    /// actually overlapped. Adjacency alone never groups: two rounds of one
    /// eligible read each produce no batch, because the first had finished
    /// before the second was announced.
    fn assign_batch(&mut self, call: &mut ToolCallBlock) {
        if !call.parallel {
            return;
        }
        let Some(TranscriptItem::ToolGroup(group)) = self.items.last_mut() else {
            return;
        };
        if !group.open {
            return;
        }
        let mut in_flight: Vec<&mut ToolCallBlock> = group
            .calls
            .iter_mut()
            .filter(|c| c.status == ToolStatus::Running && c.parallel)
            .collect();
        if in_flight.is_empty() {
            return;
        }
        // Join the burst already underway; mint one only when none of the
        // calls in flight has been stamped yet.
        let existing = in_flight.iter().rev().find_map(|c| c.batch);
        let id = match existing {
            Some(id) => id,
            None => {
                let id = self.next_batch;
                self.next_batch = self.next_batch.wrapping_add(1);
                id
            }
        };
        for c in in_flight.iter_mut() {
            c.batch = Some(id);
        }
        call.batch = Some(id);
    }

    /// Record a started tool call as a running block.
    ///
    /// `model_step` is the runtime's execution-round identity: every call from
    /// one model response carries the same value. `None` only for a transcript
    /// that never recorded it (legacy history), where grouping falls back to
    /// the pre-round activity-class heuristic.
    pub fn push_tool_started(
        &mut self,
        id: ToolCallId,
        name: String,
        arguments: String,
        parallel: bool,
        started_elapsed_secs: i64,
        model_step: Option<u32>,
        answer_effect: Option<AnswerEffect>,
    ) {
        self.bump();
        let mut call = ToolCallBlock {
            timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            // An edit's drawer IS its diff, and a diff is the result the user
            // asked to read: it opens by default (Grok Build's default too).
            // Every other tool keeps its drawer closed.
            expanded: crate::tool_taxonomy::is_edit_tool(&name),
            stop: Default::default(),
            id,
            name,
            arguments,
            status: ToolStatus::Running,
            preview: None,
            duration_ms: None,
            parallel,
            started_elapsed_secs,
            applied_diff: None,
            batch: None,
            images: None,
            supersedes_refusal: false,
            plan_created: None,
            plan_steps: None,
        };
        if let Some(TranscriptItem::ToolGroup(group)) = self.items.last()
            && group.open
            && starts_new_group(group, &call, model_step)
        {
            self.close_tool_group();
        }
        self.assign_batch(&mut call);
        // Work acting on the prose is the proof that the prose was not the
        // answer. The classification is the RUNTIME's — stamped on the event
        // by the one owner (`leveler_tools::acts_on_answer`) — so this reads it
        // instead of re-deciding it from the tool name. A runtime that did not
        // state it is read conservatively, as work.
        if answer_effect
            .unwrap_or_else(AnswerEffect::unstated)
            .acts_on_answer()
        {
            self.decide_pending_assistants(AssistantKind::Progress);
        }
        match self.items.last_mut() {
            Some(TranscriptItem::ToolGroup(group)) if group.open => group.calls.push(call),
            _ => self.items.push(TranscriptItem::ToolGroup(ToolGroupBlock {
                calls: vec![call],
                open: true,
                display: DisplayMode::Collapsed,
                round: model_step,
            })),
        }
    }

    /// Re-anchor an existing history row using the runtime's running snapshot.
    pub fn resume_tool_clock(&mut self, id: &ToolCallId, started_elapsed_secs: i64) {
        self.bump();
        if let Some(call) = self.tool_call_mut(id) {
            call.started_elapsed_secs = started_elapsed_secs;
        }
    }

    /// Record the plan declaration this call carried: whether it created the
    /// plan or replaced an existing one, and how many steps the runtime stored.
    ///
    /// The facts come from the runtime's own plan mirror; the client never
    /// infers them from transcript order. A block whose runtime event predates
    /// the facts keeps `None` and renders the historical label.
    pub fn set_plan_fact(&mut self, id: &ToolCallId, created: bool, steps: usize) {
        self.bump();
        if let Some(call) = self.tool_call_mut(id) {
            call.plan_created = Some(created);
            call.plan_steps = Some(steps);
        }
    }

    /// Attach runtime execution facts and, when live, their observation anchor.
    pub fn set_tool_timing(
        &mut self,
        id: &ToolCallId,
        timing: Option<leveler_client_protocol::UiToolTiming>,
        observed_elapsed_secs: Option<u64>,
    ) {
        self.bump();
        if let Some(call) = self.tool_call_mut(id) {
            call.timing = timing.map(|runtime| ToolTiming {
                runtime,
                observed_elapsed_secs,
            });
        }
    }

    /// Complete a tool call, updating its status, preview, duration, and the
    /// applied diff an edit reported.
    pub fn complete_tool(
        &mut self,
        id: &ToolCallId,
        ok: bool,
        preview: String,
        duration_ms: u64,
        applied_diff: Option<String>,
    ) {
        self.complete_command(id, ok, preview, duration_ms, applied_diff, None, None);
    }

    /// Complete a call with the process facts a command reported. A stop
    /// decides the status on its own: confirmed is stopped, unconfirmed is
    /// unknown — neither is ever read as a failure.
    #[allow(clippy::too_many_arguments)]
    pub fn complete_command(
        &mut self,
        id: &ToolCallId,
        ok: bool,
        preview: String,
        duration_ms: u64,
        applied_diff: Option<String>,
        exit_code: Option<i32>,
        stop: Option<leveler_client_protocol::UiCommandStop>,
    ) {
        use leveler_client_protocol::UiCommandStop;
        self.bump();
        let refused_before = self.has_refused_closeout_before(id);
        let task_outcome = self.pending_task_outcomes.remove(id);
        if let Some(block) = self.tool_call_mut(id) {
            block.status = match task_outcome {
                Some(outcome) => task_outcome_status(outcome),
                None => match (stop, ok) {
                    (Some(UiCommandStop::Confirmed), _) => ToolStatus::Cancelled,
                    (Some(UiCommandStop::Unconfirmed), _) => ToolStatus::Unknown,
                    (None, true) => ToolStatus::Ok,
                    (None, false) => ToolStatus::Failed,
                },
            };
            block.preview = Some(preview);
            block.duration_ms = Some(duration_ms);
            block.applied_diff = applied_diff;
            block.exit_code = exit_code;
            // An edit's drawer is its diff. A failed edit has no applied diff
            // to show, so its empty drawer closes while its error preview stays
            // reachable through the normal per-call expansion.
            if block.status == ToolStatus::Failed && crate::tool_taxonomy::is_edit_tool(&block.name)
            {
                block.expanded = false;
            }
            block.supersedes_refusal = refused_before
                && block.name == "update_goal"
                && block.status == ToolStatus::Ok
                && !crate::tool_taxonomy::update_goal_is_blocked(&block.arguments);
        }
    }

    /// Whether the current turn already showed a refused `update_goal` before
    /// `id` completed. The scan stops at the call itself, so a later refusal
    /// cannot claim to be the one an earlier acceptance resolved.
    fn has_refused_closeout_before(&self, id: &ToolCallId) -> bool {
        let start = self
            .items
            .iter()
            .rposition(|item| matches!(item, TranscriptItem::TurnEnd(_) | TranscriptItem::User(_)))
            .map(|index| index + 1)
            .unwrap_or(0);
        for item in &self.items[start..] {
            let TranscriptItem::ToolGroup(group) = item else {
                continue;
            };
            for call in &group.calls {
                if &call.id == id {
                    return false;
                }
                if call.name == "update_goal" && call.status == ToolStatus::Failed {
                    return true;
                }
            }
        }
        false
    }

    /// Record how a detached process ended on the shell call that started it.
    ///
    /// The call stays [`ToolStatus::Ok`]: detaching succeeded, and the call's
    /// own `duration_ms` / `exit_code` belong to the spawn. The process outcome
    /// is written into the preview the runtime already returned (`task_id:` /
    /// `status:`), which is what the command row reads — live and on replay.
    /// The match is one whole `task_id:` line, so `t-ab` cannot settle `t-abc`,
    /// and only a `background: true` shell call is eligible. `wait_task` mentions
    /// the same id and must keep its own text.
    /// Returns whether a real starter was found, even on a repeated exit, so
    /// callers can avoid writing a second transcript announcement.
    pub fn note_background_exit(
        &mut self,
        task_id: &str,
        ok: bool,
        stopped: bool,
        exit_code: Option<i32>,
        duration_ms: u64,
    ) -> bool {
        let status = if stopped {
            "stopped"
        } else if ok {
            "exited"
        } else {
            "failed"
        };
        self.note_background_settled(task_id, status, exit_code, Some(duration_ms))
    }

    /// Stamp a settled outcome onto the command row that started a detached
    /// process. `status` is the wire word the row reads (`exited`, `failed`,
    /// `stopped`, `unknown`); `duration_ms` is `None` when the fact carries no
    /// measured lifetime, leaving any replayed duration in place.
    pub fn note_background_settled(
        &mut self,
        task_id: &str,
        status: &str,
        exit_code: Option<i32>,
        duration_ms: Option<u64>,
    ) -> bool {
        self.update_background_starter(task_id, |call| {
            let Some(preview) = call.preview.as_deref() else {
                return false;
            };
            let stamped = rewrite_detached_preview(preview, status, exit_code, duration_ms);
            if stamped == preview {
                return false;
            }
            call.preview = Some(stamped);
            true
        })
    }

    /// Mark a detached process whose state cannot be proven: its owner is gone
    /// and no terminal fact exists. Only that absence is claimed — never that
    /// the process ended or failed. A real terminal stamp already on the row
    /// wins, so a late loss marker cannot overwrite a known outcome.
    pub fn note_background_unknown(&mut self, task_id: &str) -> bool {
        self.update_background_starter(task_id, |call| {
            let Some(preview) = call.preview.as_deref() else {
                return false;
            };
            let settled = preview.lines().any(|line| {
                line.trim()
                    .strip_prefix("status:")
                    .is_some_and(|status| !matches!(status.trim(), "" | "running" | "unknown"))
            });
            if settled {
                return false;
            }
            let stamped = rewrite_detached_preview(preview, "unknown", None, None);
            if stamped == preview {
                return false;
            }
            call.preview = Some(stamped);
            true
        })
    }

    /// Record readiness that the runtime OBSERVED for a still-running task on
    /// the command row that started it.
    ///
    /// The row is the only place a detached command's progress is visible
    /// without opening the jobs page, so the fact is written onto the starter's
    /// preview exactly like the exit stamp is. It says the task announced a
    /// readiness signal; it never says the task finished.
    pub fn note_background_ready(&mut self, task_id: &str, evidence: &str) -> bool {
        let evidence = evidence.trim();
        if evidence.is_empty() {
            return false;
        }
        self.update_background_starter(task_id, |call| {
            let Some(preview) = call.preview.as_deref() else {
                return false;
            };
            let stamped = stamp_detached_preview(preview, "ready", evidence);
            if stamped == preview {
                return false;
            }
            call.preview = Some(stamped);
            true
        })
    }

    /// Append live output from a background registry task to the command row
    /// that started it, and record when this client last saw output.
    ///
    /// Bounded exactly like a foreground call's streamed output, and marked
    /// truncated when the head is dropped, so a collapsed row never presents a
    /// tail as the whole history.
    pub fn append_background_output(
        &mut self,
        task_id: &str,
        chunk: &str,
        now_elapsed_secs: u64,
    ) -> bool {
        if chunk.is_empty() {
            return false;
        }
        self.update_background_starter(task_id, |call| {
            call.output.push_str(chunk);
            if call.output.len() > TOOL_OUTPUT_CAP {
                let cut = call.output.len() - TOOL_OUTPUT_CAP;
                let cut = leveler_core::ceil_char_boundary(&call.output, cut);
                call.output.drain(..cut);
                call.output_truncated = true;
            }
            if let Some(preview) = call.preview.as_deref() {
                call.preview = Some(stamp_detached_preview(
                    preview,
                    "last_output_secs",
                    &now_elapsed_secs.to_string(),
                ));
            }
            true
        })
    }

    /// Visit every shell call that started `task_id` in the background. The
    /// match is one whole `task_id:` line, so `t-ab` cannot stamp `t-abc`.
    fn update_background_starter(
        &mut self,
        task_id: &str,
        mut update: impl FnMut(&mut ToolCallBlock) -> bool,
    ) -> bool {
        if task_id.is_empty() || task_id.contains(['\n', '\r']) {
            return false;
        }
        let task_line = format!("task_id: {task_id}");
        let mut matched = false;
        let mut changed = false;
        for item in &mut self.items {
            let TranscriptItem::ToolGroup(group) = item else {
                continue;
            };
            for call in &mut group.calls {
                if call.status != ToolStatus::Ok || !runs_detached(call) {
                    continue;
                }
                let is_starter = call
                    .preview
                    .as_deref()
                    .is_some_and(|preview| preview.lines().any(|line| line.trim() == task_line));
                if !is_starter {
                    continue;
                }
                matched = true;
                changed |= update(call);
            }
        }
        if changed {
            self.bump();
        }
        matched
    }

    /// Append live output to a running command call (bounded tail).
    pub fn append_tool_output(&mut self, id: &ToolCallId, chunk: &str) {
        self.bump();
        let Some(block) = self.tool_call_mut(id) else {
            return;
        };
        block.output.push_str(chunk);
        if block.output.len() > TOOL_OUTPUT_CAP {
            let cut = block.output.len() - TOOL_OUTPUT_CAP;
            let cut = leveler_core::ceil_char_boundary(&block.output, cut);
            block.output.drain(..cut);
            block.output_truncated = true;
        }
    }

    /// Record this client's stop request for a call. Returns false when the
    /// call is not (or no longer) running, so no request is pending on it.
    pub fn set_tool_stop(&mut self, id: &ToolCallId, stop: StopRequest) -> bool {
        self.bump();
        match self.tool_call_mut(id) {
            Some(block) if block.status == ToolStatus::Running => {
                block.stop = stop;
                true
            }
            _ => false,
        }
    }

    /// Toggle one call's own output disclosure (a command row click).
    pub fn toggle_call_at(&mut self, item: usize, call: usize) -> Option<bool> {
        let TranscriptItem::ToolGroup(group) = self.items.get_mut(item)? else {
            return None;
        };
        let block = group.calls.get_mut(call)?;
        block.expanded = !block.expanded;
        let expanded = block.expanded;
        self.bump();
        Some(expanded)
    }

    /// Set exactly one original call's drawer without changing siblings or its parent.
    pub fn set_call_expanded(&mut self, item: usize, call: usize, expanded: bool) -> bool {
        let Some(TranscriptItem::ToolGroup(group)) = self.items.get_mut(item) else {
            return false;
        };
        let Some(member) = group.calls.get_mut(call) else {
            return false;
        };
        if member.expanded == expanded {
            return false;
        }
        member.expanded = expanded;
        self.bump();
        true
    }

    /// Set all ordinary tool and edit drawers in a semantic group.
    pub fn set_process_calls_expanded(&mut self, item: usize, expanded: bool) -> bool {
        let Some(TranscriptItem::ToolGroup(group)) = self.items.get_mut(item) else {
            return false;
        };
        let mut changed = false;
        for call in &mut group.calls {
            if (crate::activity_stream::is_process_fold_call(call)
                || crate::activity_stream::is_edit_call(call))
                && call.expanded != expanded
            {
                call.expanded = expanded;
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
        changed
    }

    /// The name and raw arguments of a tool-call row, if this transcript still
    /// has it. A reducer that must classify a completion (for example a task
    /// commitment) reads the row the runtime already rendered instead of
    /// inventing a second event stream.
    pub fn tool_call_facts(&self, id: &ToolCallId) -> Option<(&str, &str)> {
        self.items.iter().rev().find_map(|item| match item {
            TranscriptItem::ToolGroup(group) => group
                .calls
                .iter()
                .rev()
                .find(|call| &call.id == id)
                .map(|call| (call.name.as_str(), call.arguments.as_str())),
            _ => None,
        })
    }

    pub(crate) fn set_tool_images(
        &mut self,
        id: &ToolCallId,
        images: Vec<leveler_model::StoredImageRef>,
        failed: bool,
    ) {
        if let Some(call) = self.tool_call_mut(id) {
            call.images = if failed {
                Some(Err(()))
            } else {
                (!images.is_empty()).then_some(Ok(images))
            };
            self.bump();
        }
    }

    fn tool_call_mut(&mut self, id: &ToolCallId) -> Option<&mut ToolCallBlock> {
        self.items.iter_mut().rev().find_map(|item| match item {
            TranscriptItem::ToolGroup(group) => {
                group.calls.iter_mut().rev().find(|call| &call.id == id)
            }
            _ => None,
        })
    }

    /// Begin a user shell execution block (idempotent per id).
    pub fn push_user_shell_started(
        &mut self,
        id: leveler_core::UserShellId,
        command: String,
        cwd: String,
        started_motion_ms: i64,
    ) {
        self.bump();
        self.close_tool_group();
        if self.user_shell_index(&id).is_some() {
            return;
        }
        self.items.push(TranscriptItem::UserShell(UserShellBlock {
            id,
            command,
            cwd,
            status: UserShellStatus::Running,
            output: String::new(),
            output_marks: Vec::new(),
            output_truncated: false,
            full_output: None,
            exit_code: None,
            duration_ms: None,
            task_id: None,
            started_motion_ms,
            view: ShellOutputView::default(),
        }));
    }

    /// Scroll one execution's output window by `delta` visual rows (negative =
    /// up). `max_scroll` comes from the caller's projection, so this method never
    /// invents a second layout. Returns whether the view changed.
    ///
    /// Scrolling up leaves follow (the reader is reading history); reaching the
    /// bottom resumes it, which is what makes streaming output stick again.
    pub fn scroll_user_shell_output(
        &mut self,
        id: &leveler_core::UserShellId,
        delta: isize,
        max_scroll: usize,
    ) -> bool {
        let Some(index) = self.user_shell_index(id) else {
            return false;
        };
        let before = match &self.items[index] {
            TranscriptItem::UserShell(shell) => shell.view,
            _ => return false,
        };
        let view = {
            let TranscriptItem::UserShell(shell) = &mut self.items[index] else {
                return false;
            };
            let current = if shell.view.follow {
                max_scroll
            } else {
                shell.view.scroll.min(max_scroll)
            };
            let next = if delta < 0 {
                current.saturating_sub(delta.unsigned_abs())
            } else {
                current.saturating_add(delta as usize).min(max_scroll)
            };
            shell.view = ShellOutputView {
                scroll: next,
                follow: next >= max_scroll,
            };
            shell.view
        };
        if view == before {
            return false;
        }
        self.bump();
        true
    }

    /// Jump one execution's window to the first or last row.
    pub fn send_user_shell_output_to(
        &mut self,
        id: &leveler_core::UserShellId,
        top: bool,
        max_scroll: usize,
    ) -> bool {
        let Some(index) = self.user_shell_index(id) else {
            return false;
        };
        let before = match &self.items[index] {
            TranscriptItem::UserShell(shell) => shell.view,
            _ => return false,
        };
        let next = if top {
            ShellOutputView {
                scroll: 0,
                follow: false,
            }
        } else {
            ShellOutputView {
                scroll: max_scroll,
                follow: true,
            }
        };
        if next == before {
            return false;
        }
        if let TranscriptItem::UserShell(shell) = &mut self.items[index] {
            shell.view = next;
        }
        self.bump();
        true
    }

    /// Mark the same execution as running in the background. The process and
    /// id are unchanged; only its lifecycle owner and UI presentation move.
    pub fn background_user_shell(&mut self, id: &leveler_core::UserShellId, task_id: &str) {
        let Some(index) = self.user_shell_index(id) else {
            return;
        };
        self.bump();
        if let Some(TranscriptItem::UserShell(shell)) = self.items.get_mut(index) {
            // The task link is useful even if a terminal event arrived first
            // (it suppresses the generic background notice). The status is
            // never downgraded from a terminal fact to Background.
            shell.task_id = Some(task_id.to_string());
            if !shell.status.is_terminal() {
                shell.status = UserShellStatus::Background;
            }
        }
    }

    /// Replace a shell's output with the snapshot's retained tail.
    ///
    /// `SessionOpened` is also the lag/reconnect resync path, where the block
    /// already exists. Appending the snapshot tail again would duplicate every
    /// byte already shown; the runtime's tail is the authoritative retained
    /// view, so the block takes it wholesale.
    pub fn replace_user_shell_output(
        &mut self,
        id: &leveler_core::UserShellId,
        text: &str,
        truncated: bool,
    ) {
        let Some(index) = self.user_shell_index(id) else {
            return;
        };
        self.bump();
        if let TranscriptItem::UserShell(shell) = &mut self.items[index] {
            shell.output.clear();
            shell.output_marks.clear();
            shell.output.push_str(text);
            shell.output_truncated = truncated;
        }
    }

    /// Record the exact capture directory the runtime completed for this
    /// execution. `None` clears a path that no longer applies (a snapshot
    /// without one), so "Copy Output" never reads a stale capture.
    pub fn set_user_shell_full_output(
        &mut self,
        id: &leveler_core::UserShellId,
        full_output: Option<String>,
    ) {
        let Some(index) = self.user_shell_index(id) else {
            return;
        };
        if let TranscriptItem::UserShell(shell) = &mut self.items[index]
            && shell.full_output != full_output
        {
            shell.full_output = full_output;
            self.bump();
        }
    }

    /// Append sanitized output to a running user shell (bounded tail).
    pub fn append_user_shell_output(
        &mut self,
        id: &leveler_core::UserShellId,
        chunk: &str,
        stderr: bool,
    ) {
        if chunk.is_empty() {
            return;
        }
        let Some(index) = self.user_shell_index(id) else {
            return;
        };
        self.bump();
        let Some(TranscriptItem::UserShell(shell)) = self.items.get_mut(index) else {
            return;
        };
        let start = shell.output.len();
        shell.output.push_str(chunk);
        if shell
            .output_marks
            .last()
            .is_none_or(|mark| mark.stderr != stderr)
        {
            shell.output_marks.push(OutputMark {
                offset: start,
                stderr,
            });
        }
        if shell.output.len() > USER_SHELL_OUTPUT_CAP {
            let cut = shell.output.len() - USER_SHELL_OUTPUT_CAP;
            let cut = leveler_core::floor_char_boundary(&shell.output, cut);
            let stream = shell.stream_at(cut);
            shell.output.drain(..cut);
            let mut marks: Vec<OutputMark> = shell
                .output_marks
                .drain(..)
                .filter_map(|mark| {
                    mark.offset.checked_sub(cut).map(|offset| OutputMark {
                        offset,
                        stderr: mark.stderr,
                    })
                })
                .collect();
            if marks.first().is_none_or(|mark| mark.offset != 0) {
                marks.insert(
                    0,
                    OutputMark {
                        offset: 0,
                        stderr: stream,
                    },
                );
            }
            marks.dedup_by(|a, b| a.offset == b.offset && a.stderr == b.stderr);
            shell.output_marks = marks;
            shell.output_truncated = true;
        }
    }

    /// Mark a restored record whose source already dropped its head. The
    /// snapshot carries the flag; the renderer must not present the tail as
    /// the whole result.
    pub fn mark_user_shell_output_truncated(&mut self, id: &leveler_core::UserShellId) {
        if let Some(index) = self.user_shell_index(id)
            && let TranscriptItem::UserShell(shell) = &mut self.items[index]
        {
            shell.output_truncated = true;
            self.bump();
        }
    }

    /// Finish a user shell execution with its terminal facts. A short result
    /// opens in full; a long one stays folded unless the user pinned a fold.
    pub fn complete_user_shell(
        &mut self,
        id: &leveler_core::UserShellId,
        exit_code: Option<i32>,
        duration_ms: u64,
        status: UserShellStatus,
    ) {
        let Some(index) = self.user_shell_index(id) else {
            return;
        };
        self.bump();
        if let TranscriptItem::UserShell(shell) = &mut self.items[index] {
            shell.exit_code = exit_code;
            shell.duration_ms = Some(duration_ms);
            shell.status = status;
            // The output is a scroll window, not a fold: finishing changes
            // nothing about what is reachable, and the reader's position — at
            // the tail, or back in history — stays where they put it.
        }
    }

    /// The user shell block with `id`, if present.
    pub fn user_shell(&self, id: &leveler_core::UserShellId) -> Option<&UserShellBlock> {
        self.user_shell_index(id)
            .and_then(|index| match &self.items[index] {
                TranscriptItem::UserShell(shell) => Some(shell),
                _ => None,
            })
    }

    /// Index of the user shell block with `id`, if present.
    pub fn user_shell_index(&self, id: &leveler_core::UserShellId) -> Option<usize> {
        self.items
            .iter()
            .position(|item| matches!(item, TranscriptItem::UserShell(shell) if &shell.id == id))
    }

    /// Whether a local command is still executing. A history replay must not
    /// replace the transcript under a live execution.
    pub fn has_running_user_shell(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item,
                TranscriptItem::UserShell(shell)
                    if shell.status == UserShellStatus::Running
            )
        })
    }

    /// Whether a transcript entry can be folded at all.
    pub fn is_foldable_at(&self, index: usize) -> bool {
        self.items.get(index).is_some_and(is_foldable_item)
    }

    /// Toggle one entry's fold, remembering the user's choice. The mouse path:
    /// a click on a disclosure row targets exactly that historical entry, not
    /// the latest one. Returns the new mode, or `None` when the entry is not
    /// foldable.
    pub fn toggle_item_display(&mut self, index: usize) -> Option<DisplayMode> {
        let running = self.item_running(index);
        let current = self.item_display(index)?;
        let next = fold::toggled(current, running);
        self.set_item_display(index, next).then_some(next)
    }

    /// Collapse one entry to its own floor (a running entry keeps a preview).
    pub fn collapse_item_display(&mut self, index: usize) -> Option<DisplayMode> {
        let next = fold::collapse_target(self.item_running(index));
        self.set_item_display(index, next).then_some(next)
    }

    /// Expand one entry to its full body.
    pub fn expand_item_display(&mut self, index: usize) -> Option<DisplayMode> {
        self.set_item_display(index, DisplayMode::Expanded)
            .then_some(DisplayMode::Expanded)
    }

    /// How much of the entry at `index` is painted, when it is foldable at all.
    pub fn item_display(&self, index: usize) -> Option<DisplayMode> {
        match self.items.get(index)? {
            TranscriptItem::Thought(block) => Some(block.display),
            TranscriptItem::ToolGroup(group) => Some(group.display),
            // These keep a two-state fold (no live body to preview); the
            // vocabulary is shared so no caller has to know that.
            TranscriptItem::SubAgent(block) => Some(two_state(block.expanded)),
            TranscriptItem::UserShell(shell) => Some(two_state(shell.view.follow)),
            TranscriptItem::GoalRecap(block) => Some(two_state(block.expanded)),
            TranscriptItem::Review(block) if block.report.is_some() => {
                Some(two_state(block.expanded))
            }
            TranscriptItem::Failure(block) => Some(block.display),
            _ => None,
        }
    }

    /// Whether the entry at `index` is still being written. A running entry
    /// cannot fold away to a bare header.
    pub fn item_running(&self, index: usize) -> bool {
        match self.items.get(index) {
            Some(TranscriptItem::Thought(block)) => !block.done,
            Some(TranscriptItem::ToolGroup(group)) => {
                group.open || group.calls.iter().any(|c| c.status == ToolStatus::Running)
            }
            _ => false,
        }
    }

    /// Write one entry's fold. Returns whether the entry has a fold at all.
    ///
    /// The ONE write path: a fold that is set here is by definition the user's
    /// choice, so it is pinned and no later event may fold it back.
    pub fn set_item_display(&mut self, index: usize, mode: DisplayMode) -> bool {
        let wrote = match self.items.get_mut(index) {
            Some(TranscriptItem::Failure(block)) => {
                block.display = mode;
                true
            }
            Some(TranscriptItem::Thought(block)) => {
                block.display = mode;
                block.display_pinned = true;
                true
            }
            Some(TranscriptItem::ToolGroup(group)) => {
                group.display = mode;
                true
            }
            Some(TranscriptItem::SubAgent(block)) => {
                block.expanded = mode.is_expanded();
                true
            }
            // A user shell's output is a bounded scroll window, not a fold: it
            // has no collapsed/expanded pair to write.
            Some(TranscriptItem::UserShell(_)) => return false,
            Some(TranscriptItem::GoalRecap(block)) => {
                block.expanded = mode.is_expanded();
                true
            }
            Some(TranscriptItem::Review(block)) if block.report.is_some() => {
                block.expanded = mode.is_expanded();
                true
            }
            _ => false,
        };
        if wrote {
            self.bump();
        }
        wrote
    }

    /// Toggle expand/collapse on the collapsible block at `index`. Kept as the
    /// conversation's click/fold entry point; the decision itself is
    /// [`Self::toggle_item_display`].
    pub fn toggle_tool_group_at(&mut self, index: usize) -> Option<bool> {
        self.toggle_item_display(index)
            .map(DisplayMode::is_expanded)
    }

    /// The index of the most recently folded entry — a Thought, a tool group,
    /// a sub-agent — or `None` when the transcript holds nothing foldable.
    ///
    /// Callers that also own a viewport fold it through their own anchored
    /// path; this only answers WHICH entry is the latest, so the answer cannot
    /// drift from [`Self::is_foldable_at`].
    pub fn last_foldable_index(&self) -> Option<usize> {
        (0..self.items.len()).rposition(|i| self.is_foldable_at(i))
    }

    /// The index of the most recent TOOL GROUP — the entry `Ctrl+O` targets.
    ///
    /// `Ctrl+O` means "the latest工具组" in the product's own help, so its
    /// target must be that, not whatever entry happened to fold last: a live
    /// Thought sits after the tool group it belongs to, and a toggle that
    /// follows the Thought makes every tool body unreachable from the keyboard.
    pub fn last_tool_group_index(&self) -> Option<usize> {
        (0..self.items.len()).rposition(|i| matches!(self.items[i], TranscriptItem::ToolGroup(_)))
    }

    /// The latest execution block — an agent tool group or a user-typed
    /// `!command`. Both are inline disclosures; Ctrl+O reaches whichever one
    /// is the newest on screen.
    pub fn last_execution_index(&self) -> Option<usize> {
        (0..self.items.len()).rposition(|i| {
            matches!(
                self.items[i],
                TranscriptItem::ToolGroup(_) | TranscriptItem::UserShell(_)
            )
        })
    }

    /// Snapshot-only history has role order but no turn outcome. A persisted
    /// trailing answer in a busy turn needs the live terminal or durable
    /// history before it can be copied.
    pub fn classify_replayed_history(&mut self, tail_settled: bool) {
        let mut settled = tail_settled;
        let mut answer_seen = false;
        for item in self.items.iter_mut().rev() {
            match item {
                TranscriptItem::User(_) => {
                    settled = true;
                    answer_seen = false;
                }
                TranscriptItem::Assistant(block) if block.kind == AssistantKind::Pending => {
                    if answer_seen || block.text.trim().is_empty() {
                        block.kind = AssistantKind::Progress;
                    } else {
                        answer_seen = true;
                        if settled {
                            block.kind = AssistantKind::Final;
                            if block.reply_phase == ReplyPhase::MessageComplete {
                                block.reply_phase = ReplyPhase::Final;
                            }
                        }
                    }
                }
                TranscriptItem::Assistant(block)
                    if block.kind == AssistantKind::Final
                        || block.reply_phase == ReplyPhase::MessageComplete =>
                {
                    answer_seen = true;
                }
                _ => {}
            }
        }
        self.bump();
    }

    /// Some snapshot rows look like assistant prose on screen but do not
    /// represent a final model message. Skip them in the snapshot classifier.
    pub(crate) fn mark_snapshot_progress(&mut self, id: &MessageId, runtime_summary: bool) {
        if let Some(block) = self.assistant_mut(id) {
            block.kind = AssistantKind::Progress;
            if runtime_summary {
                block.reply_phase = ReplyPhase::Unfinished;
            }
        }
    }

    /// The last finished turn's terminal marker, if any. The `/btw` surface
    /// reads it to show the main run's own verdict rather than inventing one.
    pub fn last_turn_end(&self) -> Option<&TurnEndBlock> {
        self.items.iter().rev().find_map(|item| match item {
            TranscriptItem::TurnEnd(block) => Some(block),
            _ => None,
        })
    }

    /// Whether the turn that ends the transcript already carries a recap.
    ///
    /// The `※` row is per turn, and a turn can keep producing rows after its
    /// recap (a review card, a shell execution, a compaction note). Identity
    /// is therefore the last turn boundary, never the last item: a new turn
    /// pushes its own `TurnEnd` and starts a fresh segment.
    pub fn current_turn_has_recap(&self) -> bool {
        let start = self
            .items
            .iter()
            .rposition(|item| matches!(item, TranscriptItem::TurnEnd(_)));
        let segment = match start {
            Some(index) => &self.items[index..],
            None => &self.items[..],
        };
        segment.iter().any(|item| {
            matches!(
                item,
                TranscriptItem::Recap(_) | TranscriptItem::AwaySummary(_)
            )
        })
    }

    /// Apply the runtime's booked usage to the terminal that just closed.
    ///
    /// The normal order is booked usage first, then the display terminal (the
    /// terminal then freezes the receipt from it). This patch exists for a
    /// replay or out-of-order delivery where the terminal came first. Only a
    /// terminal still at the tail of the transcript is eligible — a newer user
    /// turn owns a new receipt and must never inherit the previous turn's
    /// numbers. Returns whether a receipt was updated.
    pub fn settle_last_turn_receipt(
        &mut self,
        usage: &leveler_client_protocol::UiTurnUsage,
    ) -> bool {
        let Some(index) = self.items.iter().rposition(|item| {
            !matches!(
                item,
                TranscriptItem::Recap(_) | TranscriptItem::GoalRecap(_)
            )
        }) else {
            return false;
        };
        let TranscriptItem::TurnEnd(block) = &mut self.items[index] else {
            return false;
        };
        block.input_tokens = usage.input_tokens;
        block.output_tokens = usage.output_tokens;
        block.cached_tokens = usage.cached_input_tokens.unwrap_or(0);
        true
    }

    /// The most recent terminal-failure block. Read by the Issue read model,
    /// which re-presents this one record's own summary instead of re-deriving
    /// a second error description.
    pub fn last_failure_block(&self) -> Option<&FailureBlock> {
        self.items.iter().rev().find_map(|item| match item {
            TranscriptItem::Failure(block) => Some(block),
            _ => None,
        })
    }

    /// All tool-call blocks, in order (for the Tools screen).
    pub fn tool_calls(&self) -> Vec<&ToolCallBlock> {
        self.items
            .iter()
            .flat_map(|item| match item {
                TranscriptItem::ToolGroup(group) => group.calls.iter(),
                _ => [].iter(),
            })
            .collect()
    }

    fn close_tool_group(&mut self) {
        self.bump();
        if let Some(TranscriptItem::ToolGroup(group)) = self.items.last_mut() {
            group.open = false;
        }
    }

    fn sub_agent_mut(&mut self, id: &str) -> Option<&mut SubAgentBlock> {
        self.bump();
        self.items.iter_mut().rev().find_map(|item| match item {
            TranscriptItem::SubAgent(b) if b.id == id => Some(b),
            _ => None,
        })
    }

    /// Record or update a running sub-agent, one block per id. A repeated running
    /// update for the same id refreshes its detail in place instead of pushing a
    /// duplicate block.
    pub fn push_sub_agent_started(
        &mut self,
        id: String,
        nickname: String,
        role: String,
        task: String,
        started_elapsed_secs: u64,
    ) {
        if let Some(block) = self.sub_agent_mut(&id) {
            block.detail = task;
            return;
        }
        // The spawn call's own cell is hidden (Silent), but a child starting
        // is visible work acting on the prose before it: that prose was not
        // the answer.
        //
        // The harness's own reviewer is the exception, and the reason is the
        // direction of the arrow. A child the MODEL spawns happens because the
        // model was still working. The reviewer happens BECAUSE an answer
        // already exists — it is launched at closure to read that answer. So
        // it is not work acting on the prose; it is work acting on the
        // finished turn, and demoting the answer it reviews is backwards.
        // `role` is the runtime's own label here, not anything the model can
        // set: `reviewer` is harness-only (`AgentRole::parse` refuses it).
        if role != HARNESS_REVIEWER_ROLE {
            self.decide_pending_assistants(AssistantKind::Progress);
        }
        self.close_tool_group();
        self.items.push(TranscriptItem::SubAgent(SubAgentBlock {
            expanded: false,
            id,
            nickname,
            role,
            status: ToolStatus::Running,
            task: task.clone(),
            title: None,
            detail: task,
            progress: SubAgentProgress::default(),
            recent_step: None,
            started_elapsed_secs,
            settled_elapsed_secs: None,
            contribution: crate::multi_agent::Contribution::Pending,
            stop: None,
            limit: None,
            interrupted: false,
            unreported: false,
        }));
    }

    /// Remember the short display name. A later event that omits it (a
    /// terminal does) must not erase the name fixed at spawn. An empty
    /// string is not a name.
    pub fn set_sub_agent_title(&mut self, id: &str, title: Option<String>) {
        let Some(title) = title.filter(|t| !t.trim().is_empty()) else {
            return;
        };
        if let Some(block) = self.sub_agent_mut(id) {
            block.title = Some(title.trim().to_string());
        }
    }

    /// Mark a sub-agent done, updating its status and result summary in place. If
    /// the finish arrives before/without a start (e.g. a dropped event), still
    /// show a completed block so the result isn't lost.
    /// Finish a child using the runtime's projected finding count.
    ///
    /// `None` means the runtime did not measure this child; it is not a zero,
    /// and the renderer must be able to tell the two apart.
    pub fn complete_sub_agent_with_contribution(
        &mut self,
        id: &str,
        nickname: &str,
        ok: bool,
        summary: String,
        contribution: crate::multi_agent::Contribution,
        stop: Option<leveler_client_protocol::ChildStop>,
        limit: Option<leveler_client_protocol::ChildLimit>,
        settled_elapsed_secs: u64,
    ) {
        let status = if ok {
            ToolStatus::Ok
        } else {
            ToolStatus::Failed
        };
        if let Some(block) = self.sub_agent_mut(id) {
            block.status = status;
            block.detail = summary;
            block.contribution = contribution.clone();
            block.stop = stop;
            block.limit = limit;
            block.settled_elapsed_secs = Some(settled_elapsed_secs);
            block.interrupted = false;
            block.unreported = false;
            return;
        }
        self.items.push(TranscriptItem::SubAgent(SubAgentBlock {
            id: id.to_string(),
            expanded: false,
            nickname: nickname.to_string(),
            role: String::new(),
            status,
            task: String::new(),
            title: None,
            detail: summary,
            progress: SubAgentProgress::default(),
            recent_step: None,
            started_elapsed_secs: 0,
            settled_elapsed_secs: Some(settled_elapsed_secs),
            contribution,
            stop,
            limit,
            interrupted: false,
            unreported: false,
        }));
    }

    pub fn complete_sub_agent(&mut self, id: &str, nickname: &str, ok: bool, summary: String) {
        self.bump();
        let status = if ok {
            ToolStatus::Ok
        } else {
            ToolStatus::Failed
        };
        // No projection reached us: the runtime did not measure this child.
        // Saying so is honest; scanning the model-facing summary for a count
        // is how the UI used to invent one.
        let contribution = crate::multi_agent::Contribution::NotMeasured;
        if let Some(block) = self.sub_agent_mut(id) {
            block.status = status;
            block.detail = summary;
            block.progress.active = false;
            block.settled_elapsed_secs = None;
            block.contribution = contribution.clone();
            return;
        }
        self.close_tool_group();
        self.items.push(TranscriptItem::SubAgent(SubAgentBlock {
            expanded: false,
            id: id.to_string(),
            nickname: nickname.to_string(),
            role: String::new(),
            status,
            task: String::new(),
            title: None,
            detail: summary,
            progress: SubAgentProgress::default(),
            recent_step: None,
            started_elapsed_secs: 0,
            settled_elapsed_secs: None,
            contribution,
            stop: None,
            limit: None,
            interrupted: false,
            unreported: false,
        }));
    }

    /// The runtime moved a child without a terminal: interrupted (its
    /// activation died) or running again. A settled block stays settled.
    pub fn set_sub_agent_state(&mut self, id: &str, state: leveler_client_protocol::UiChildState) {
        use leveler_client_protocol::UiChildState;
        if let Some(block) = self.sub_agent_mut(id) {
            match state {
                UiChildState::Interrupted
                    if block.status == ToolStatus::Running || block.unreported =>
                {
                    block.status = ToolStatus::Failed;
                    block.interrupted = true;
                    block.unreported = false;
                }
                UiChildState::Running if block.interrupted || block.unreported => {
                    block.status = ToolStatus::Running;
                    block.interrupted = false;
                    block.unreported = false;
                }
                _ => {}
            }
        }
    }

    pub fn update_sub_agent_progress(
        &mut self,
        id: &str,
        active: bool,
        input_tokens: u32,
        output_tokens: u32,
        cached_input_tokens: u32,
    ) {
        if let Some(block) = self.sub_agent_mut(id) {
            block.progress = SubAgentProgress {
                active,
                input_tokens,
                output_tokens,
                cached_input_tokens,
            };
            // A live progress report disproves "no terminal arrived": the
            // runtime just reported this child working. Reopen it; a settled
            // block is a real terminal and stays closed.
            if block.unreported {
                block.unreported = false;
                block.status = ToolStatus::Running;
            }
        }
    }

    /// Record the latest real tool/step for a running sub-agent.
    pub fn update_sub_agent_activity(&mut self, id: &str, step: String) {
        if let Some(block) = self.sub_agent_mut(id)
            && block.status == ToolStatus::Running
        {
            block.recent_step = Some(step);
        }
    }

    /// Clear every block (session switch; does not delete the session).
    pub fn clear(&mut self) {
        self.bump();
        self.items.clear();
        self.journal_inputs.clear();
        self.pending_task_outcomes.clear();
    }

    fn assistant_mut(&mut self, id: &MessageId) -> Option<&mut AssistantBlock> {
        self.bump();
        self.items.iter_mut().rev().find_map(|item| match item {
            TranscriptItem::Assistant(b) if &b.id == id => Some(b),
            _ => None,
        })
    }
}

/// A shell call that returned as soon as its process detached.
fn shell_detached(call: &ToolCallBlock) -> bool {
    matches!(
        call.name.as_str(),
        "command" | "run_command" | "shell_command"
    ) && serde_json::from_str::<serde_json::Value>(&call.arguments)
        .ok()
        .and_then(|value| value.get("background").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// The background registry task this call's execution continues as, if any.
///
/// Read from the runtime's own result, which names the task in a whole
/// `task_id:` line. A caller can ask for that (`background: true`) or the
/// runtime can hand a slow foreground run over after its window — both are the
/// same lifecycle, and the row must know either way. The arguments alone would
/// miss the handoff and let the row keep claiming the start was the result.
pub(crate) fn detached_task_id(call: &ToolCallBlock) -> Option<String> {
    if !matches!(
        call.name.as_str(),
        "command" | "run_command" | "shell_command"
    ) {
        return None;
    }
    let preview = call.preview.as_deref()?;
    let id = preview.lines().find_map(|line| {
        line.trim()
            .strip_prefix("task_id:")
            .map(str::trim)
            .filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))
    })?;
    Some(id.to_string())
}

/// Whether this call's execution continues as a background task, whether the
/// caller asked for it or the runtime moved it there.
pub(crate) fn runs_detached(call: &ToolCallBlock) -> bool {
    shell_detached(call) || detached_task_id(call).is_some()
}

/// Replace the runtime's `status: running` line and record the process facts
/// beside it. Other preview lines stay as the runtime wrote them.
fn rewrite_detached_preview(
    preview: &str,
    status: &str,
    exit_code: Option<i32>,
    duration_ms: Option<u64>,
) -> String {
    let mut saw_status = false;
    let mut saw_duration = false;
    let mut saw_exit = false;
    let mut lines = Vec::new();
    for line in preview.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("status:") {
            lines.push(format!("status: {status}"));
            saw_status = true;
        } else if trimmed.starts_with("duration_ms:") {
            match duration_ms {
                Some(ms) => lines.push(format!("duration_ms: {ms}")),
                // No measured lifetime in this fact: keep whatever an earlier
                // replay already stamped rather than inventing or dropping it.
                None => lines.push(line.to_string()),
            }
            saw_duration = true;
        } else if trimmed.starts_with("exit_code:") {
            if let Some(code) = exit_code {
                lines.push(format!("exit_code: {code}"));
            }
            saw_exit = true;
        } else {
            lines.push(line.to_string());
        }
    }
    if !saw_status {
        lines.push(format!("status: {status}"));
    }
    if !saw_duration && let Some(ms) = duration_ms {
        lines.push(format!("duration_ms: {ms}"));
    }
    if !saw_exit && let Some(code) = exit_code {
        lines.push(format!("exit_code: {code}"));
    }
    lines.join("\n")
}

/// Set one `key: value` line on a detached starter's preview, replacing an
/// existing one in place. Used for projection facts this client observed (a
/// readiness signal, the age of the last output chunk) so the collapsed row can
/// read them without a second store. The runtime's own lines are untouched.
fn stamp_detached_preview(preview: &str, key: &str, value: &str) -> String {
    let prefix = format!("{key}:");
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in preview.lines() {
        if line.trim().starts_with(&prefix) {
            lines.push(format!("{key}: {value}"));
            replaced = true;
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(format!("{key}: {value}"));
    }
    lines.join("\n")
}

/// The readiness evidence stamped on a detached starter's preview, if any.
pub(crate) fn detached_ready(call: &ToolCallBlock) -> Option<String> {
    let preview = call.preview.as_deref()?;
    preview.lines().find_map(|line| {
        line.trim()
            .strip_prefix("ready:")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

/// The turn-clock second at which this client last saw output for the task this
/// call started. A projection freshness clock, not a process fact.
pub(crate) fn detached_last_output_secs(call: &ToolCallBlock) -> Option<u64> {
    let preview = call.preview.as_deref()?;
    preview.lines().find_map(|line| {
        line.trim()
            .strip_prefix("last_output_secs:")?
            .trim()
            .parse()
            .ok()
    })
}

fn compact_summary(text: String, max_chars: usize) -> Option<String> {
    let compact = MdDoc::parse(&text).plain_text();
    if compact.is_empty() {
        return None;
    }
    let mut summary: String = compact.chars().take(max_chars).collect();
    if compact.chars().count() > max_chars {
        summary.push('…');
    }
    Some(summary)
}

/// Whether `call` opens a new execution ROUND instead of continuing `group`.
///
/// The round boundary is the real one the runtime observed: a different model
/// step made this call, so the previous group belongs to an earlier response.
/// This is the primary boundary and it does NOT consult tool kind, timing or
/// assistant prose — two prose-free rounds of the same tool still split.
///
/// When either side lacks the identity (a legacy persisted transcript, or a
/// synthesized start whose result arrived without one) the pre-round heuristic
/// decides, so old sessions read exactly as they did before.
fn starts_new_group(group: &ToolGroupBlock, call: &ToolCallBlock, model_step: Option<u32>) -> bool {
    match (group.round, model_step) {
        (Some(existing), Some(incoming)) => existing != incoming,
        _ => starts_new_activity(group, call),
    }
}

/// Whether `call` begins a new semantic activity instead of continuing `group`.
///
/// A transcript burst ("everything between two assistant messages") is a
/// runtime fact; an activity is what the reader sees. Welding reads, an edit
/// and a shell run into one block let the edit hold the whole burst open and
/// left the conversation with no narrative shape — so a fully settled group
/// yields to the next KIND of work. Superseded by [`starts_new_group`] wherever
/// the real execution-round identity exists.
fn starts_new_activity(group: &ToolGroupBlock, call: &ToolCallBlock) -> bool {
    // Still in flight: this is a real concurrent batch, never split it.
    if group.calls.iter().any(|c| c.status == ToolStatus::Running) {
        return false;
    }
    // Silent probes are not part of the visible narrative: they neither open a
    // boundary nor change what the current group is about.
    if !is_grouping_visible(call) {
        return false;
    }
    let Some(prev) = group.calls.iter().rev().find(|c| is_grouping_visible(c)) else {
        return false;
    };
    crate::tool_taxonomy::activity_class(&prev.name)
        != crate::tool_taxonomy::activity_class(&call.name)
}

/// Grouping reads the tool's declared visibility only — never its status,
/// which changes long after the grouping decision was made.
fn is_grouping_visible(call: &ToolCallBlock) -> bool {
    crate::tool_taxonomy::activity_visibility(&call.name, &call.arguments)
        != crate::tool_taxonomy::ActivityVisibility::Silent
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::ToolCallId;

    #[test]
    fn version_bumps_on_mutation_but_not_on_reads() {
        let mut t = TranscriptState::new();
        let v = t.version();

        // Reads never change the version.
        let _ = t.items();
        let _ = t.is_empty();
        let _ = t.len();
        assert_eq!(t.version(), v, "reads must not bump");

        // Representative mutations each advance it.
        t.push_user("hi".into());
        let v1 = t.version();
        assert!(v1 > v, "push_user must bump");

        t.push_tool_started(
            ToolCallId::new("t1"),
            "read".into(),
            "{}".into(),
            false,
            0,
            None,
            None,
        );
        let v2 = t.version();
        assert!(v2 > v1, "push_tool_started must bump");

        t.complete_tool(&ToolCallId::new("t1"), true, "ok".into(), 1, None);
        let v3 = t.version();
        assert!(v3 > v2, "complete_tool must bump");

        // In-place mutation via the slice escape hatch must also invalidate.
        let _ = t.items_mut();
        assert!(t.version() > v3, "items_mut must bump");
    }

    #[test]
    fn a_failed_edit_closes_the_empty_diff_drawer_but_keeps_the_error() {
        let mut t = TranscriptState::new();
        let id = ToolCallId::new("edit-failed");
        t.push_tool_started(
            id.clone(),
            "edit".into(),
            r#"{"path":"Cargo.toml","old":"a","new":"b"}"#.into(),
            false,
            0,
            Some(0),
            None,
        );
        t.complete_tool(
            &id,
            false,
            "action not permitted: [runtime_safety.write_reservation_conflict] busy".into(),
            1,
            None,
        );
        let call = t.tool_calls().into_iter().next().expect("the failed edit");
        assert_eq!(call.status, ToolStatus::Failed);
        assert!(
            !call.expanded,
            "a failed edit has no applied diff to open; its summary stays compact"
        );
        assert!(
            call.preview
                .as_deref()
                .is_some_and(|p| p.contains("write_reservation_conflict")),
            "the failure preview is retained for expansion"
        );
    }

    #[test]
    fn a_snapshot_replaces_shell_output_instead_of_duplicating_it() {
        let mut t = TranscriptState::new();
        let id = leveler_core::UserShellId::new("ush-snapshot");
        t.push_user_shell_started(id.clone(), "echo x".into(), "/repo".into(), 0);
        t.append_user_shell_output(&id, "x\n", false);
        // The lag/reconnect path applies the same retained tail to an existing
        // block; it must not append a second copy.
        t.replace_user_shell_output(&id, "x\n", false);
        let shell = t
            .items()
            .iter()
            .find_map(|item| match item {
                TranscriptItem::UserShell(shell) if shell.id == id => Some(shell),
                _ => None,
            })
            .expect("shell block");
        assert_eq!(shell.output, "x\n");
        assert!(!shell.output_truncated);
    }

    // ── Semantic activity boundaries ────────────────────────────────────────

    /// What a runtime of this build states for a call: the shared owner's
    /// answer (`leveler_tools::acts_on_answer`). The transcript no longer
    /// classifies a tool name itself, so these tests supply the fact exactly as
    /// the runtime would and exercise the use of it.
    fn stated(name: &str, args: &str) -> Option<AnswerEffect> {
        Some(if leveler_tools::acts_on_answer(name, args) {
            AnswerEffect::Work
        } else {
            AnswerEffect::Bookkeeping
        })
    }

    /// Push one call and settle it, so the next push sees a fully settled
    /// (but still open) group — the shape a sequential model turn produces.
    fn settled(t: &mut TranscriptState, id: &str, name: &str, args: &str) {
        t.push_tool_started(
            ToolCallId::new(id),
            name.into(),
            args.into(),
            false,
            0,
            None,
            stated(name, args),
        );
        t.complete_tool(&ToolCallId::new(id), true, "ok".into(), 1, None);
    }

    // ── §5: a parallel batch is observed, never inferred ────────────────────

    /// Announce a call without settling it: the shape the runtime produces
    /// when it dispatches a concurrent read-only batch (every member is
    /// announced, then they all run).
    fn announce(t: &mut TranscriptState, id: &str, name: &str, args: &str, parallel: bool) {
        t.push_tool_started(
            ToolCallId::new(id),
            name.into(),
            args.into(),
            parallel,
            0,
            None,
            stated(name, args),
        );
    }

    fn finish(t: &mut TranscriptState, id: &str) {
        t.complete_tool(&ToolCallId::new(id), true, "ok".into(), 1, None);
    }

    fn batches(t: &TranscriptState) -> Vec<Option<u32>> {
        t.items()
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::ToolGroup(g) => Some(g.calls.iter().map(|c| c.batch)),
                _ => None,
            })
            .flatten()
            .collect()
    }

    // ── Execution Round: the real model-step boundary ───────────────────────

    /// Calls per tool group, in transcript order.
    fn groups_len(t: &TranscriptState) -> Vec<usize> {
        t.items()
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::ToolGroup(g) if !g.calls.is_empty() => Some(g.calls.len()),
                _ => None,
            })
            .collect()
    }

    /// The round identity carried by each tool group, in transcript order.
    fn rounds(t: &TranscriptState) -> Vec<Option<u32>> {
        t.items()
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::ToolGroup(g) => Some(g.round),
                _ => None,
            })
            .collect()
    }

    /// One settled call the model requested in `round` (a model-step identity).
    fn call_in_round(t: &mut TranscriptState, id: &str, name: &str, args: &str, round: u32) {
        t.push_tool_started(
            ToolCallId::new(id),
            name.into(),
            args.into(),
            false,
            0,
            Some(round),
            None,
        );
        t.complete_tool(&ToolCallId::new(id), true, "ok".into(), 1, None);
    }

    fn announce_in_round(
        t: &mut TranscriptState,
        id: &str,
        name: &str,
        args: &str,
        parallel: bool,
        round: u32,
    ) {
        t.push_tool_started(
            ToolCallId::new(id),
            name.into(),
            args.into(),
            parallel,
            0,
            Some(round),
            None,
        );
    }

    /// A — two model responses, no visible assistant prose between them. The
    /// calls still split: the boundary is the response, not the prose.
    #[test]
    fn two_prose_free_responses_are_two_tool_groups() {
        let mut t = TranscriptState::new();
        call_in_round(&mut t, "a1", "run_command", r#"{"program":"ls"}"#, 1);
        call_in_round(&mut t, "a2", "run_command", r#"{"program":"pwd"}"#, 1);
        call_in_round(&mut t, "b1", "run_command", r#"{"program":"stat"}"#, 2);
        call_in_round(&mut t, "b2", "run_command", r#"{"program":"git"}"#, 2);

        assert_eq!(groups_len(&t), vec![2, 2], "one group per model response");
        assert_eq!(rounds(&t), vec![Some(1), Some(2)]);
    }

    /// B — one response, three calls: one group, three rows.
    #[test]
    fn one_response_with_three_calls_is_one_tool_group() {
        let mut t = TranscriptState::new();
        for (id, program) in [("c1", "ls"), ("c2", "pwd"), ("c3", "git")] {
            let args = format!(r#"{{"program":"{program}"}}"#);
            call_in_round(&mut t, id, "run_command", &args, 7);
        }
        assert_eq!(groups_len(&t), vec![3]);
        assert_eq!(rounds(&t), vec![Some(7)]);
    }

    /// C — a parallel batch is still ONE round: the observed batch is a
    /// presentation unit inside the round, never a boundary.
    #[test]
    fn a_parallel_batch_stays_one_round() {
        let mut t = TranscriptState::new();
        for (id, path) in [("r1", "a"), ("r2", "b"), ("r3", "c")] {
            let args = format!(r#"{{"path":"{path}"}}"#);
            announce_in_round(&mut t, id, "read", &args, true, 3);
        }
        assert_eq!(rounds(&t), vec![Some(3)]);
        assert_eq!(groups_len(&t), vec![3]);
        assert!(
            batches(&t).iter().all(|b| b.is_some()),
            "the observed batch identity survives the round boundary: {:?}",
            batches(&t)
        );
    }

    /// D — visible prose between two rounds neither merges them nor loses
    /// either: the second round is a fresh group.
    #[test]
    fn assistant_prose_between_rounds_keeps_both_groups() {
        let mut t = TranscriptState::new();
        call_in_round(&mut t, "a1", "run_command", r#"{"program":"ls"}"#, 1);
        t.begin_assistant(leveler_client_protocol::MessageId::new("m1"));
        t.finish_assistant(&leveler_client_protocol::MessageId::new("m1"));
        call_in_round(&mut t, "b1", "read", r#"{"path":"x"}"#, 2);
        assert_eq!(groups_len(&t), vec![1, 1]);
        assert_eq!(rounds(&t), vec![Some(1), Some(2)]);
    }

    /// E — the real Dogfood shape: ten prose-free rounds of 2–3 calls are ten
    /// groups, not one ~25-call group.
    #[test]
    fn many_prose_free_rounds_are_many_tool_groups() {
        let mut t = TranscriptState::new();
        let mut total = 0usize;
        for round in 1..=10u32 {
            let n = if round % 2 == 0 { 2 } else { 3 };
            for i in 0..n {
                call_in_round(
                    &mut t,
                    &format!("c{round}-{i}"),
                    "run_command",
                    r#"{"program":"ls"}"#,
                    round,
                );
                total += 1;
            }
        }
        assert_eq!(total, 25);
        assert_eq!(groups_len(&t), vec![3, 2, 3, 2, 3, 2, 3, 2, 3, 2]);
        assert_eq!(rounds(&t).first(), Some(&Some(1)));
        assert_eq!(rounds(&t).last(), Some(&Some(10)));
    }

    /// Without the runtime identity (a legacy persisted transcript) the old
    /// activity-class rule still applies — old sessions must not regress into
    /// one giant group or into a different shape.
    #[test]
    fn legacy_calls_without_a_round_keep_the_activity_class_boundary() {
        let mut t = TranscriptState::new();
        settled(&mut t, "a1", "read", r#"{"path":"a"}"#);
        settled(&mut t, "a2", "read", r#"{"path":"b"}"#);
        settled(
            &mut t,
            "a3",
            "run_command",
            r#"{"program":"cargo","args":["test"]}"#,
        );
        assert_eq!(
            groups_len(&t),
            vec![2, 1],
            "a settled read group yields to a command"
        );
        assert_eq!(rounds(&t), vec![None, None]);
    }

    /// B1: three reads announced before any finishes were in flight together,
    /// so they share one batch.
    #[test]
    fn calls_announced_while_another_runs_share_one_batch() {
        let mut t = TranscriptState::new();
        announce(&mut t, "a", "grep", r#"{"pattern":"x"}"#, true);
        announce(&mut t, "b", "grep", r#"{"pattern":"y"}"#, true);
        announce(&mut t, "c", "read", r#"{"path":"z"}"#, true);
        let b = batches(&t);
        assert_eq!(b.len(), 3, "{b:?}");
        assert!(b[0].is_some(), "{b:?}");
        assert!(b.iter().all(|x| *x == b[0]), "one burst, one batch: {b:?}");
    }

    /// B2: THE rule the old `parallel` flag could not express. Two rounds of
    /// one eligible read each are sequential — the first had already finished
    /// when the second was announced — and must never render as a batch,
    /// however close together they happened.
    #[test]
    fn sequential_eligible_calls_never_form_a_batch() {
        let mut t = TranscriptState::new();
        announce(&mut t, "a", "read", r#"{"path":"a"}"#, true);
        finish(&mut t, "a");
        announce(&mut t, "b", "read", r#"{"path":"b"}"#, true);
        finish(&mut t, "b");
        assert_eq!(batches(&t), vec![None, None]);
    }

    /// B3: a later call that overlaps only the surviving member joins its
    /// burst — it really did run alongside it.
    #[test]
    fn a_call_overlapping_a_survivor_joins_its_burst() {
        let mut t = TranscriptState::new();
        announce(&mut t, "a", "read", r#"{"path":"a"}"#, true);
        announce(&mut t, "b", "read", r#"{"path":"b"}"#, true);
        finish(&mut t, "a");
        announce(&mut t, "c", "read", r#"{"path":"c"}"#, true);
        let b = batches(&t);
        assert_eq!(b[0], b[2], "c overlapped b, which overlapped a: {b:?}");
    }

    /// B4: two bursts separated by a full settle get different ids, so a group
    /// holding both never presents six calls as one batch of six.
    #[test]
    fn two_separate_bursts_get_distinct_batches() {
        let mut t = TranscriptState::new();
        for id in ["a", "b"] {
            announce(&mut t, id, "read", &format!(r#"{{"path":"{id}"}}"#), true);
        }
        for id in ["a", "b"] {
            finish(&mut t, id);
        }
        for id in ["c", "d"] {
            announce(&mut t, id, "read", &format!(r#"{{"path":"{id}"}}"#), true);
        }
        let b = batches(&t);
        assert_eq!(b.len(), 4, "{b:?}");
        assert_eq!(b[0], b[1], "{b:?}");
        assert_eq!(b[2], b[3], "{b:?}");
        assert_ne!(b[0], b[2], "a second burst is not the first: {b:?}");
    }

    /// B5: a serial tool the runtime never put in a concurrent batch is not
    /// batched even if the event stream overlaps it (a guard denial announced
    /// mid-burst, say).
    #[test]
    fn a_call_the_runtime_did_not_dispatch_concurrently_is_never_batched() {
        let mut t = TranscriptState::new();
        announce(&mut t, "a", "read", r#"{"path":"a"}"#, true);
        announce(&mut t, "b", "apply_patch", r#"{"patch":"p"}"#, false);
        let b = batches(&t);
        assert_eq!(b[1], None, "a serial call joins no burst: {b:?}");
    }

    fn group_shapes(t: &TranscriptState) -> Vec<Vec<String>> {
        t.items()
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::ToolGroup(g) => {
                    Some(g.calls.iter().map(|c| c.name.clone()).collect())
                }
                _ => None,
            })
            .collect()
    }

    /// CASE A: read × 5 → edit → shell × 2 → read × 3, each phase settled
    /// before the next begins. One burst between two assistant messages is a
    /// runtime fact, not a unit of narrative: these are four separate pieces
    /// of work and must not be welded into one un-foldable group.
    #[test]
    fn settled_phases_of_different_kinds_start_their_own_activity_group() {
        let mut t = TranscriptState::new();
        for i in 0..5 {
            settled(&mut t, &format!("r{i}"), "read", r#"{"path":"a"}"#);
        }
        settled(&mut t, "e1", "apply_patch", r#"{"patch":"x"}"#);
        for i in 0..2 {
            settled(
                &mut t,
                &format!("s{i}"),
                "run_command",
                r#"{"command":"cargo test"}"#,
            );
        }
        for i in 0..3 {
            settled(&mut t, &format!("r2{i}"), "read", r#"{"path":"b"}"#);
        }
        let shapes = group_shapes(&t);
        assert_eq!(
            shapes.len(),
            4,
            "read / edit / shell / read are four activities: {shapes:?}"
        );
        assert_eq!(shapes[0].len(), 5);
        assert_eq!(shapes[1], vec!["apply_patch".to_string()]);
        assert_eq!(shapes[2].len(), 2);
        assert_eq!(shapes[3].len(), 3);
    }

    /// The stage boundary the reader sees: assistant progress text between two
    /// tool calls closes the running group, so the next call belongs to the new
    /// stage. Two consecutive shell calls with NO prose between them stay one
    /// group — the prose is the boundary, not the tool name.
    #[test]
    fn assistant_progress_text_starts_a_new_tool_group() {
        let mut t = TranscriptState::new();
        settled(
            &mut t,
            "s1",
            "run_command",
            r#"{"program":"make","args":["a"]}"#,
        );
        settled(
            &mut t,
            "s2",
            "run_command",
            r#"{"program":"make","args":["b"]}"#,
        );
        assert_eq!(
            group_shapes(&t).len(),
            1,
            "no prose: one stage, two commands: {:?}",
            group_shapes(&t)
        );
        say(&mut t, "m1", "第一批看完了。");
        settled(
            &mut t,
            "s3",
            "run_command",
            r#"{"program":"make","args":["c"]}"#,
        );
        let shapes = group_shapes(&t);
        assert_eq!(shapes.len(), 2, "the prose closed the stage: {shapes:?}");
        assert_eq!(shapes[0].len(), 2, "the first stage kept both calls");
        assert_eq!(shapes[1], vec!["run_command".to_string()]);
    }

    /// Reads and searches are one activity ("exploring"), not two.
    #[test]
    fn reads_and_searches_stay_in_one_exploration_group() {
        let mut t = TranscriptState::new();
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        settled(&mut t, "g1", "grep", r#"{"pattern":"x"}"#);
        settled(&mut t, "r2", "read", r#"{"path":"b"}"#);
        assert_eq!(group_shapes(&t).len(), 1, "{:?}", group_shapes(&t));
    }

    /// A group with work still in flight is a real parallel batch. The model
    /// streams the next call's arguments while earlier ones run; splitting
    /// there would shatter one concurrent burst into unrelated rows.
    #[test]
    fn a_group_with_running_work_never_splits() {
        let mut t = TranscriptState::new();
        t.push_tool_started(
            ToolCallId::new("r1"),
            "read".into(),
            r#"{"path":"a"}"#.into(),
            true,
            0,
            None,
            None,
        );
        t.push_tool_started(
            ToolCallId::new("e1"),
            "apply_patch".into(),
            r#"{"patch":"x"}"#.into(),
            true,
            0,
            None,
            None,
        );
        assert_eq!(group_shapes(&t).len(), 1, "{:?}", group_shapes(&t));
    }

    /// Silent probes (ls, goal bookkeeping) are invisible in the
    /// conversation, so they must not chop the visible activity into pieces
    /// nor redefine what kind of work the group is doing.
    #[test]
    fn silent_calls_never_form_an_activity_boundary() {
        let mut t = TranscriptState::new();
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        settled(&mut t, "l1", "ls", r#"{"path":"."}"#);
        settled(&mut t, "r2", "read", r#"{"path":"b"}"#);
        assert_eq!(group_shapes(&t).len(), 1, "{:?}", group_shapes(&t));
    }

    /// Consecutive edits are one activity and keep the same-file merge.
    #[test]
    fn consecutive_edits_stay_in_one_group() {
        let mut t = TranscriptState::new();
        settled(&mut t, "e1", "apply_patch", r#"{"patch":"a"}"#);
        settled(&mut t, "e2", "apply_patch", r#"{"patch":"b"}"#);
        assert_eq!(group_shapes(&t).len(), 1, "{:?}", group_shapes(&t));
    }

    // ---- Assistant progress / final classification (event order only) ----

    fn kinds(t: &TranscriptState) -> Vec<AssistantKind> {
        t.items()
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::Assistant(b) => Some(b.kind),
                _ => None,
            })
            .collect()
    }

    fn say(t: &mut TranscriptState, id: &str, text: &str) {
        let id = MessageId::new(id);
        t.begin_assistant(id.clone());
        t.append_assistant(&id, text);
        t.finish_assistant(&id);
    }

    /// An assistant message a tool call followed was demonstrably not the
    /// answer. Nothing about its wording is consulted.
    #[test]
    fn a_tool_call_makes_the_preceding_message_progress() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "先查一下现有实现");
        assert_eq!(kinds(&t), vec![AssistantKind::Pending], "not yet decided");
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        assert_eq!(kinds(&t), vec![AssistantKind::Progress]);
    }

    /// MA3 review M4: spawn_agent's own cell is hidden, but a spawned child
    /// is still visible work acting on the prose before it — that prose was
    /// not the answer.
    #[test]
    fn a_spawned_child_makes_the_preceding_message_progress() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "我把调研交给 explorer");
        t.push_sub_agent_started(
            "agent-1".into(),
            "Euclid".into(),
            "explorer".into(),
            "look".into(),
            0,
        );
        say(&mut t, "m2", "它找到了三个函数。");
        t.push_turn_end(TurnEndStatus::Completed, 1, 3, None, None);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Progress, AssistantKind::Final]
        );
    }

    /// The message a turn ended on, with no tool call after it, is the answer.
    #[test]
    fn the_message_a_turn_ends_on_is_final() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "先查一下");
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        say(&mut t, "m2", "改完了。");
        t.push_turn_end(TurnEndStatus::Completed, 1, 3, None, None);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Progress, AssistantKind::Final]
        );
    }

    /// Rounds are this turn's model steps. The previous turn's tools, and
    /// narration that belongs to a tool step, do not add one.
    #[test]
    fn rounds_count_this_turn_only() {
        let mut t = TranscriptState::new();
        say(&mut t, "m0", "上一轮。");
        t.push_turn_end(TurnEndStatus::Answered, 0, 1, None, None);
        assert_eq!(t.current_turn_rounds(), 0);

        say(&mut t, "m1", "先查。");
        t.push_tool_started(
            ToolCallId::new("a"),
            "read".into(),
            "{}".into(),
            false,
            0,
            Some(1),
            None,
        );
        t.complete_tool(&ToolCallId::new("a"), true, "ok".into(), 1, None);
        t.push_tool_started(
            ToolCallId::new("b"),
            "read".into(),
            "{}".into(),
            false,
            0,
            Some(2),
            None,
        );
        t.complete_tool(&ToolCallId::new("b"), true, "ok".into(), 1, None);
        say(&mut t, "m2", "改完了。");
        assert_eq!(t.current_turn_rounds(), 3);
    }

    /// The review arrives after the receipt. It follows that receipt, so the
    /// separator stays with the turn and the review reads as what is next.
    #[test]
    fn an_away_summary_follows_the_turn_receipt() {
        let mut t = TranscriptState::new();
        t.push_turn_end(TurnEndStatus::Answered, 13, 486, None, None);
        t.push_away_summary("本地 9 个库已重建".into());
        let items = t.items();
        assert!(
            matches!(items[items.len() - 2], TranscriptItem::TurnEnd(_)),
            "{items:?}"
        );
        assert!(
            matches!(
                items.last(),
                Some(TranscriptItem::AwaySummary(text)) if text.contains("已重建")
            ),
            "{items:?}"
        );
        t.push_away_summary("第二条不应出现".into());
        assert_eq!(
            t.items()
                .iter()
                .filter(|item| matches!(item, TranscriptItem::AwaySummary(_)))
                .count(),
            1
        );
    }

    /// Classification is retroactive and per-block: a long turn alternating
    /// prose and tools ends with exactly one Final.
    #[test]
    fn only_the_last_message_of_a_turn_is_final() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "a");
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        say(&mut t, "m2", "b");
        settled(&mut t, "e1", "apply_patch", r#"{"patch":"p"}"#);
        say(&mut t, "m3", "c");
        t.push_turn_end(TurnEndStatus::Completed, 2, 5, None, None);
        assert_eq!(
            kinds(&t),
            vec![
                AssistantKind::Progress,
                AssistantKind::Progress,
                AssistantKind::Final
            ]
        );
    }

    /// The lifecycle decides the kind in BOTH directions: wording never does.
    /// A message that reads like an answer but a tool call followed is still
    /// Progress, and one that reads like a promise the turn ended on is still
    /// Final. This is what keeps the classification structural — no renderer
    /// or bridge may ever parse the prose to re-derive it.
    #[test]
    fn wording_never_decides_the_kind() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "最终答案：两处都改好了。");
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        say(&mut t, "m2", "我会继续调查剩下的调用点。");
        t.push_turn_end(TurnEndStatus::Completed, 2, 4, None, None);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Progress, AssistantKind::Final]
        );
    }

    /// A resumed session carries no live event order: the same messages must be
    /// classified from turn shape alone. Live and replay must agree, or a
    /// restored turn would present a different hierarchy than the live one did.
    #[test]
    fn live_and_replayed_classification_agree() {
        let mut live = TranscriptState::new();
        live.push_user("第一个需求".into());
        say(&mut live, "m1", "先看代码");
        settled(&mut live, "r1", "read", r#"{"path":"a"}"#);
        say(&mut live, "m2", "继续改");
        settled(&mut live, "e1", "apply_patch", r#"{"patch":"p"}"#);
        say(&mut live, "m3", "改好了。");
        live.push_turn_end(TurnEndStatus::Completed, 2, 5, None, None);

        let mut replayed = TranscriptState::new();
        replayed.push_user("第一个需求".into());
        say(&mut replayed, "m1", "先看代码");
        say(&mut replayed, "m2", "继续改");
        say(&mut replayed, "m3", "改好了。");
        assert_eq!(
            kinds(&replayed),
            vec![
                AssistantKind::Pending,
                AssistantKind::Pending,
                AssistantKind::Pending
            ],
            "restored messages arrive undecided"
        );
        replayed.classify_replayed_history(true);

        assert_eq!(kinds(&live), kinds(&replayed));
        assert_eq!(
            kinds(&replayed),
            vec![
                AssistantKind::Progress,
                AssistantKind::Progress,
                AssistantKind::Final
            ]
        );
    }

    /// Goal bookkeeping is not acting on the prose. The real dogfood run
    /// ended `answer → update_goal(complete) → turn_finished`, and treating
    /// that silent call as a tool boundary folded the actual answer away.
    #[test]
    fn silent_bookkeeping_after_the_answer_does_not_demote_it() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "两处都改好了。");
        settled(
            &mut t,
            "g1",
            "update_goal",
            r#"{"status":"complete","summary":"done"}"#,
        );
        t.push_turn_end(TurnEndStatus::Completed, 1, 9, None, None);
        assert_eq!(kinds(&t), vec![AssistantKind::Final]);
    }

    /// Plan bookkeeping is not acting on the prose either — even though it is
    /// an Important (visible) row. The real dogfood run ended
    /// `answer → update_plan → update_goal(complete) → turn end`; letting the
    /// plan row act as a work boundary folded the committed answer away and
    /// made a completed turn render "未提交最终回答".
    #[test]
    fn plan_bookkeeping_after_the_answer_does_not_demote_it() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "调查完成，结论如下：两处都改好了。");
        settled(&mut t, "p1", "update_plan", r#"{"plan":"done"}"#);
        assert!(t.settle_final_answer());
        t.push_turn_end(TurnEndStatus::Completed, 1, 9, None, None);
        assert_eq!(kinds(&t), vec![AssistantKind::Final]);
    }

    /// The exact dogfood sequence: an answer, a plan update, then the goal
    /// closeout. Every later call is bookkeeping, so the answer stands.
    #[test]
    fn plan_then_goal_closeout_after_the_answer_does_not_demote_it() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "调查完成，结论如下。");
        settled(&mut t, "p1", "update_plan", r#"{"plan":"done"}"#);
        settled(
            &mut t,
            "g1",
            "update_goal",
            r#"{"status":"complete","summary":"done"}"#,
        );
        assert!(t.settle_final_answer());
        t.push_turn_end(TurnEndStatus::Completed, 2, 9, None, None);
        assert_eq!(kinds(&t), vec![AssistantKind::Final]);
    }

    /// The fix must not turn every plan update into an answer. Narration in
    /// front of a plan update is still narration when real work follows it,
    /// and a turn that never wrote an answer still has none.
    #[test]
    fn plan_bookkeeping_does_not_rescue_narration_before_real_work() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "我先做个计划，再开始改。");
        settled(&mut t, "p1", "update_plan", r#"{"plan":"start"}"#);
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        assert!(!t.settle_final_answer());
        t.push_turn_end(TurnEndStatus::Completed, 2, 9, None, None);
        assert_eq!(kinds(&t), vec![AssistantKind::Progress]);
    }

    /// A plan update on its own does not answer anything: with no prose at all
    /// the turn still has no committed answer.
    #[test]
    fn plan_bookkeeping_without_prose_commits_no_answer() {
        let mut t = TranscriptState::new();
        settled(&mut t, "p1", "update_plan", r#"{"plan":"start"}"#);
        assert!(!t.settle_final_answer());
    }

    /// A silent exploration probe is not a boundary either — the prose stays
    /// undecided until real work or the turn marker settles it.
    #[test]
    fn a_silent_probe_leaves_the_prose_undecided() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "先看看目录");
        settled(&mut t, "l1", "ls", r#"{"path":"."}"#);
        assert_eq!(kinds(&t), vec![AssistantKind::Pending]);
        settled(&mut t, "r1", "read", r#"{"path":"a"}"#);
        assert_eq!(kinds(&t), vec![AssistantKind::Progress]);
    }

    /// `update_goal(blocked)` IS user-facing work — it is why the run stopped —
    /// so prose in front of it was narration, not the answer.
    #[test]
    fn a_blocked_goal_update_is_visible_work_and_does_demote() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "卡住了，先说明");
        settled(
            &mut t,
            "g1",
            "update_goal",
            r#"{"status":"blocked","summary":"缺少凭据"}"#,
        );
        assert_eq!(kinds(&t), vec![AssistantKind::Progress]);
    }

    /// A cancelled or failed turn still classifies: the marker is the same
    /// mechanical signal, so no block is left Pending forever.
    #[test]
    fn a_cancelled_turn_still_classifies_its_last_message() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "正在改");
        t.push_turn_end(TurnEndStatus::Cancelled, 0, 1, None, None);
        assert_eq!(kinds(&t), vec![AssistantKind::Final]);
    }

    /// Replayed history carries no event order, so the turn shape decides:
    /// the last assistant message before the next user turn is that turn's
    /// answer, every earlier one was narration.
    #[test]
    fn replayed_history_classifies_by_turn_shape() {
        let mut t = TranscriptState::new();
        t.push_user("第一个需求".into());
        say(&mut t, "m1", "先看代码");
        say(&mut t, "m2", "改好了");
        t.push_user("第二个需求".into());
        say(&mut t, "m3", "又改好了");
        t.classify_replayed_history(true);
        assert_eq!(
            kinds(&t),
            vec![
                AssistantKind::Progress,
                AssistantKind::Final,
                AssistantKind::Final
            ]
        );
    }

    /// Replay must never demote an answer that live events already proved.
    #[test]
    fn replay_classification_leaves_decided_blocks_alone() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "答案");
        t.push_turn_end(TurnEndStatus::Completed, 0, 1, None, None);
        say(&mut t, "m2", "后续");
        t.classify_replayed_history(true);
        assert_eq!(kinds(&t), vec![AssistantKind::Final, AssistantKind::Final]);
    }

    /// The compensated-delivery shape: a transition message and the settlement
    /// call, then the runtime's delivery request, then the answer. The turn
    /// ends on the answer, so only that message is the answer — the earlier
    /// prose in the same turn was narration. Event order decides, not wording.
    #[test]
    fn the_turn_ends_on_one_final_answer_after_a_delivery_round() {
        let mut t = TranscriptState::new();
        say(
            &mut t,
            "m1",
            "The goal checker expects the requirements phrased exactly as stated.",
        );
        settled(
            &mut t,
            "g1",
            "update_goal",
            r#"{"status":"complete","summary":"done"}"#,
        );
        say(
            &mut t,
            "m2",
            "Implemented --doc-count; go test ./... exited 0.",
        );
        assert!(t.settle_final_answer());
        t.push_turn_end(TurnEndStatus::Completed, 1, 9, None, None);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Progress, AssistantKind::Final],
            "only the answer the turn ended on is final"
        );
    }

    /// The runtime committed an earlier answer, then the model sent a progress
    /// note and the turn ended on that note. Event order would present the
    /// note as the answer. The delivery record names the earlier text, so the
    /// note stays narration and the named block stays the answer.
    #[test]
    fn a_committed_delivery_keeps_the_earlier_answer_after_the_turn_ends() {
        let mut t = TranscriptState::new();
        let answer =
            "清理前 12 行，清理后 0 行。备份在 /tmp/db.bak。服务已恢复。运营账号尚未验收。";
        say(&mut t, "m0", "先核对现场。");
        say(&mut t, "m1", answer);
        say(&mut t, "m2", "我去掉附加说明后重新提交");
        t.commit_named_answer(answer);
        t.push_turn_end(TurnEndStatus::Completed, 1, 9, None, None);
        assert_eq!(
            kinds(&t),
            vec![
                AssistantKind::Progress,
                AssistantKind::Final,
                AssistantKind::Progress
            ]
        );
    }

    #[test]
    fn copy_keeps_the_delivery_when_settlement_narration_arrives_later() {
        let mut t = TranscriptState::new();
        let answer = "Report contents.";
        say(&mut t, "delivery", answer);
        t.commit_named_answer(answer);
        say(&mut t, "progress", "Still recording settlement.");
        t.push_turn_end(TurnEndStatus::Completed, 0, 1, None, None);

        let replies: Vec<_> = t
            .items()
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::Assistant(block) if block.is_copyable_reply() => {
                    Some(block.text.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(replies, [answer]);
    }

    /// The turn-end classifier may already have run (history replay, a late
    /// delivery fact). The record still wins over the note the turn ended on.
    #[test]
    fn a_committed_delivery_overrides_the_note_the_turn_ended_on() {
        let mut t = TranscriptState::new();
        let answer = "清理前 12 行，清理后 0 行。";
        say(&mut t, "m1", answer);
        say(&mut t, "m2", "我去掉附加说明后重新提交");
        t.push_turn_end(TurnEndStatus::Completed, 1, 9, None, None);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Progress, AssistantKind::Final]
        );
        let padded = format!("\n{answer}\n");
        t.commit_named_answer(&padded);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Final, AssistantKind::Progress]
        );
    }

    /// A delivery the transcript does not contain is not an answer to invent.
    #[test]
    fn a_delivery_that_matches_nothing_leaves_the_turn_alone() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "只有这句进度。");
        t.commit_named_answer("一份没有出现过的报告");
        assert_eq!(kinds(&t), vec![AssistantKind::Pending]);
        t.commit_named_answer("   ");
        assert_eq!(kinds(&t), vec![AssistantKind::Pending]);
        t.push_turn_end(TurnEndStatus::Completed, 0, 1, None, None);
        assert_eq!(kinds(&t), vec![AssistantKind::Final]);
    }

    /// The record names a block in this turn. A previous turn that happens to
    /// hold the same words keeps the classification it already settled.
    #[test]
    fn a_committed_delivery_stays_inside_the_current_turn() {
        let mut t = TranscriptState::new();
        say(&mut t, "m1", "上一轮的完整报告");
        t.push_turn_end(TurnEndStatus::Completed, 0, 1, None, None);
        say(&mut t, "m2", "这一轮还在核对。");
        t.commit_named_answer("上一轮的完整报告");
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Final, AssistantKind::Pending]
        );
    }

    /// A replayed turn has no event order, so its last message is the answer.
    /// An empty trailing message is not prose and cannot take that place.
    #[test]
    fn replayed_history_skips_an_empty_trailing_message() {
        let mut t = TranscriptState::new();
        t.push_user("do it".into());
        say(
            &mut t,
            "m1",
            "Implemented --doc-count; go test ./... exited 0.",
        );
        say(&mut t, "m2", "");
        t.classify_replayed_history(true);
        assert_eq!(
            kinds(&t),
            vec![AssistantKind::Final, AssistantKind::Progress],
            "the non-empty answer survives replay"
        );
    }

    fn group(expanded: bool) -> ToolGroupBlock {
        ToolGroupBlock {
            calls: vec![ToolCallBlock {
                timing: None,
                exit_code: None,
                output: String::new(),
                output_truncated: false,
                expanded: false,
                stop: Default::default(),
                id: ToolCallId::new("t1"),
                name: "read".into(),
                arguments: r#"{"path":"a"}"#.into(),
                status: ToolStatus::Ok,
                preview: Some("ok".into()),
                duration_ms: Some(1),
                parallel: false,
                batch: None,
                started_elapsed_secs: 0,
                applied_diff: None,
                images: None,
                supersedes_refusal: false,
                plan_created: None,
                plan_steps: None,
            }],
            open: false,
            display: if expanded {
                crate::fold::DisplayMode::Expanded
            } else {
                crate::fold::DisplayMode::Collapsed
            },
            round: None,
        }
    }

    /// Fold the last foldable entry, the way a caller with no viewport does.
    fn toggle_last(ts: &mut TranscriptState) -> Option<bool> {
        ts.last_foldable_index()
            .and_then(|i| ts.toggle_item_display(i))
            .map(DisplayMode::is_expanded)
    }

    #[test]
    fn toggle_last_collapsible_only_flips_latest() {
        let mut ts = TranscriptState::default();
        ts.items.push(TranscriptItem::ToolGroup(group(false)));
        ts.items.push(TranscriptItem::ToolGroup(group(false)));

        let new = toggle_last(&mut ts);
        assert_eq!(new, Some(true));

        let groups: Vec<_> = ts
            .items
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::ToolGroup(g) => Some(g.expanded()),
                _ => None,
            })
            .collect();
        assert_eq!(groups, vec![false, true], "only latest group expands");

        let new = toggle_last(&mut ts);
        assert_eq!(new, Some(false));
        let groups: Vec<_> = ts
            .items
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::ToolGroup(g) => Some(g.expanded()),
                _ => None,
            })
            .collect();
        assert_eq!(groups, vec![false, false]);
    }

    #[test]
    fn completing_a_sub_agent_without_a_projection_is_unmeasured_not_zero() {
        let mut ts = TranscriptState::default();
        ts.push_sub_agent_started(
            "agent-1".into(),
            "Euclid".into(),
            "explorer".into(),
            "look around".into(),
            0,
        );
        ts.complete_sub_agent(
            "agent-1",
            "Euclid",
            true,
            "Structured findings adopted: f-1 — judge each with resolve_finding.".into(),
        );
        let block = match ts.items.last() {
            Some(TranscriptItem::SubAgent(b)) => b,
            _ => panic!("expected sub-agent"),
        };
        assert_eq!(
            block.contribution,
            crate::multi_agent::Contribution::NotMeasured,
            "no projection reached the UI; inventing a count from the summary is what this replaced"
        );
        assert_eq!(block.status, ToolStatus::Ok);
    }

    #[test]
    fn completing_a_sub_agent_keeps_its_task_and_settled_clock_for_history() {
        let mut ts = TranscriptState::default();
        ts.push_sub_agent_started(
            "agent-1".into(),
            "Euclid".into(),
            "explorer".into(),
            "摸清前台手工发单全链路".into(),
            3,
        );
        ts.complete_sub_agent_with_contribution(
            "agent-1",
            "Euclid",
            true,
            "完成".into(),
            crate::multi_agent::Contribution::NotMeasured,
            Some(leveler_client_protocol::ChildStop::Completed),
            None,
            106,
        );

        let block = ts.items().iter().find_map(|item| match item {
            TranscriptItem::SubAgent(block) => Some(block),
            _ => None,
        });
        let block = block.expect("sub-agent history");
        assert_eq!(block.task, "摸清前台手工发单全链路");
        assert_eq!(block.settled_elapsed_secs, Some(106));
    }

    /// The typed bound travels with the typed stop onto the block. It used to
    /// be dropped at exactly this boundary, which is why the transcript could
    /// not tell a wall-clock timeout from a spent token budget.
    #[test]
    fn a_childs_typed_limit_is_kept_on_its_block() {
        use leveler_client_protocol::{ChildLimit, ChildStop};
        let mut ts = TranscriptState::default();
        ts.push_sub_agent_started(
            "agent-1".into(),
            "Euclid".into(),
            "explorer".into(),
            "look around".into(),
            0,
        );
        // The start-then-finish path.
        ts.complete_sub_agent_with_contribution(
            "agent-1",
            "Euclid",
            false,
            "stopped".into(),
            crate::multi_agent::Contribution::NotMeasured,
            Some(ChildStop::Budget),
            Some(ChildLimit::ModelTokens),
            5,
        );
        let block = match ts.items.last() {
            Some(TranscriptItem::SubAgent(b)) => b,
            _ => panic!("expected sub-agent"),
        };
        assert_eq!(block.stop, Some(ChildStop::Budget));
        assert_eq!(block.limit, Some(ChildLimit::ModelTokens));

        // The finish-without-a-start fallback must carry it too, and an old
        // record without a bound must stay `None` rather than be guessed.
        ts.complete_sub_agent_with_contribution(
            "agent-2",
            "Newton",
            false,
            "stopped".into(),
            crate::multi_agent::Contribution::NotMeasured,
            Some(ChildStop::Budget),
            None,
            5,
        );
        let block = match ts.items.last() {
            Some(TranscriptItem::SubAgent(b)) => b,
            _ => panic!("expected sub-agent"),
        };
        assert_eq!(block.stop, Some(ChildStop::Budget));
        assert_eq!(block.limit, None, "no bound was typed; none is invented");
    }
}
