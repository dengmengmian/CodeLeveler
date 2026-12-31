//! The reducer's input ([`Action`]) and output ([`Effect`]).
//!
//! Terminal input and runtime events are both funneled into `Action`; the
//! reducer folds them into [`AppState`] and returns `Effect`s the event loop
//! performs at the edge (send a command, quit). This keeps the reducer pure and
//! testable without a terminal or a live client .

use crossterm::event::{KeyEvent, MouseEvent};

use leveler_client_protocol::{ClientCommand, CommandId, RuntimeEvent, UiSessionSnapshot};

use crate::state::PendingInteraction;

/// Result produced by an asynchronous edge effect and folded back through the
/// reducer. Keeping completions as actions prevents network and filesystem
/// latency from blocking terminal input or runtime events.
#[derive(Debug, Clone)]
pub enum EffectCompletion {
    /// Explicit client exit waits until its session has stopped executing.
    QuitFinished(Result<(), String>),
    /// A terminal-loss exit finished its stop path. Unlike [`Self::QuitFinished`]
    /// the client exits on failure too: the terminal is gone, and reporting is
    /// all that is left.
    TerminalLostCleanupFinished(Result<(), String>),
    CommandDelivered,
    SteerCommandDelivered(ClientCommand),
    /// The runtime answered with an error: it is reachable, and it did not
    /// accept the command.
    CommandRejected {
        /// The command that was refused, so a control waiting on it (a stop
        /// request) can settle.
        command: ClientCommand,
        /// Stable machine code from a structured runtime refusal (for example
        /// `version_conflict`), if the runtime supplied one.
        code: Option<String>,
        /// The envelope id this delivery used. A pending operation the
        /// reducer bound to that id (a model switch) settles only from this
        /// command's own answer.
        command_id: CommandId,
        message: String,
        /// Best-effort authoritative state used to roll back optimistic UI.
        snapshot: Option<Box<UiSessionSnapshot>>,
    },
    /// No answer: the command may or may not have run.
    CommandUncertain {
        command: ClientCommand,
        /// The envelope id this delivery used; see [`Self::CommandRejected`].
        command_id: CommandId,
        snapshot: Option<Box<UiSessionSnapshot>>,
    },
    /// The runtime admitted this turn input (now, or on an earlier attempt).
    SubmissionDelivered {
        command_id: CommandId,
        /// Present when the answer came after a reconnect, so the view resyncs
        /// with whatever the runtime did meanwhile.
        snapshot: Option<Box<UiSessionSnapshot>>,
    },
    /// The runtime answered that it did not run this turn input.
    SubmissionRejected {
        command_id: CommandId,
        message: String,
        /// The reason is a recovery stop: an earlier tool call may have run and
        /// the runtime will not guess. Presentation owns the user-facing copy.
        recovery: bool,
        snapshot: Option<Box<UiSessionSnapshot>>,
    },
    /// The runtime proved this turn input's outcome unrecoverable: admitted,
    /// but the boot dispatching it ended before recording what happened. Final:
    /// never re-delivered, and not a failure, a completion, or "not delivered".
    SubmissionUnresolvable {
        command_id: CommandId,
        snapshot: Option<Box<UiSessionSnapshot>>,
    },
    /// The first attempt got no answer; the same envelope is being re-delivered
    /// until the runtime gives one.
    SubmissionUnconfirmed {
        command_id: CommandId,
    },
    InteractionDelivered {
        key: String,
    },
    InteractionUncertain {
        key: String,
        restore: PendingInteraction,
        /// Boxed so the enum stays small (snapshot is a large reconnect payload).
        snapshot: Option<Box<UiSessionSnapshot>>,
    },
}

/// Something that happened and needs to be folded into state.
///
/// `Runtime` is the largest variant, but an `Action` is short-lived — one is
/// created per event and consumed by `reduce` immediately, never stored in
/// bulk — so boxing it would only add noise at every construction site.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Action {
    /// An event from the runtime.
    Runtime(RuntimeEvent),
    /// A key press.
    Key(KeyEvent),
    /// Mouse wheel / drag / click (Conversation viewport).
    Mouse(MouseEvent),
    /// Drive edge auto-scroll while a text selection drag is active.
    SelectionTick,
    /// Periodic wake. Recap and suggestion requests are made at turn end, not
    /// from this tick.
    IdleTick(std::time::Instant),
    /// A burst of plain text typed into the composer.
    TextInput(String),
    /// A bracketed-paste payload.
    Paste(String),
    /// The terminal was resized to (cols, rows).
    Resize(u16, u16),
    /// Project file paths loaded at the terminal edge for `@file` completion.
    FileCandidatesLoaded(Vec<String>),
    /// Deterministic shell completion finished. The reducer drops a result
    /// whose request no longer matches the live draft.
    ShellCompletionsLoaded(crate::shell_mode::CompletionResult),
    /// An asynchronous edge effect completed.
    EffectCompleted(EffectCompletion),
    /// The host finished handing a URL to the user's default browser.
    UrlOpened {
        url: String,
        result: Result<(), String>,
    },
    /// `$EDITOR` exited: `Ok(text)` is whatever was left in the buffer (empty
    /// means the user deleted everything and meant it), `Err(message)` is why
    /// it could not run.
    EditorFinished(Result<String, String>),
    /// One step of a `/update` in flight.
    UpdateStep(leveler_update::UpdateStep),
    /// `/update` ended: installed, already current, or failed with a reason.
    UpdateFinished(Result<leveler_update::UpdateOutcome, String>),
    /// A local storage scan finished: the plan, or why it could not be built.
    CleanScanned(Result<crate::clean::CleanPlanView, String>),
    /// A safe cleanup finished: what it reclaimed, or why it could not run.
    CleanRan(Result<crate::clean::CleanResultView, String>),
    /// A user-shell "Copy Output" finished: the delivery receipt and copied
    /// character count, or why the copy did not happen.
    UserShellOutputCopied(Result<(crate::clipboard::CopyReceipt, usize), String>),
    /// A reply clipboard write finished.
    ReplyCopied {
        session_id: leveler_client_protocol::SessionId,
        target: crate::conversation::reply_copy::ReplyTarget,
        result: Result<crate::clipboard::CopyReceipt, String>,
    },
    /// A complete output's index finished building. `result` is shared with
    /// the new [`crate::output_view::OutputView`]; the generation discards a
    /// result whose page was closed or whose width changed meanwhile.
    OutputIndexReady {
        generation: u64,
        result: Result<std::sync::Arc<crate::output_view::OutputIndex>, String>,
    },
    /// A transcript search finished. `generation` names the query it answers.
    FindTranscriptReady {
        generation: u64,
        hits: Vec<crate::find::FindHit>,
        capped: bool,
    },
    /// One saved tool output finished scanning (or could not be read).
    FindArtifactReady {
        generation: u64,
        request: crate::find::ArtifactRequest,
        outcome: crate::find::artifacts::ScanOutcome,
    },
    /// The full-output pager exited, or could not be started. The terminal has
    /// already been restored by the event loop.
    OutputPagerFinished(Result<(), String>),
    /// The exit-impact snapshot answer. `generation` discards an answer whose
    /// dialog was dismissed or replaced while the snapshot was in flight.
    ExitImpactLoaded {
        generation: u64,
        result: Result<crate::exit::ExitImpact, String>,
    },
    /// The pre-exit re-check for "continue in background". The reducer compares
    /// the current impact with the confirmed one and refuses to leave silently
    /// when new work appeared.
    ExitRechecked {
        generation: u64,
        result: Result<crate::exit::ExitImpact, String>,
    },
    /// The terminal is gone (EOF or a handled termination signal). There is no
    /// surface left to ask; run the stop path once and exit.
    TerminalLost,
}

/// Where a full-output pager reads from. A capture stays on disk (10 MiB must
/// not be loaded into the TUI); a complete retained result is written to a
/// temporary file beside it so the pager sees the same plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PagerSource {
    File(std::path::PathBuf),
    Text(String),
}

/// Injected at startup by the CLI: local storage cleanup for `/clean`.
///
/// Both calls are **blocking** (they walk the filesystem); the event loop runs
/// them on a blocking thread so the UI never freezes. Opaque so `leveler-tui`
/// need not depend on the storage engine.
#[derive(Clone)]
pub struct CleanHost {
    /// Build a fresh plan (scan). Also captures the frozen plan the host will
    /// execute, so the run operates on exactly what the user was shown.
    pub scan: std::sync::Arc<dyn Fn() -> crate::clean::CleanPlanView + Send + Sync>,
    /// Execute the safe subset of the plan the last scan produced.
    pub run_safe: std::sync::Arc<dyn Fn() -> crate::clean::CleanResultView + Send + Sync>,
}

/// A side effect for the event loop to carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Send a command to the runtime.
    Send(ClientCommand),
    /// Send a command under a [`CommandId`] the reducer minted and remembers.
    ///
    /// A control that must settle from ITS command's answer (a model switch)
    /// cannot match on the command text alone: another command carrying the
    /// same fields would answer for it. The id this delivery uses is what the
    /// completion names.
    SendTracked {
        command: ClientCommand,
        command_id: CommandId,
    },
    /// The second command is eligible only after the first is acknowledged.
    SendThen {
        command: ClientCommand,
        then: ClientCommand,
    },
    /// Deliver a turn input under the id the reducer minted for it and keeps
    /// in [`crate::state::AppState::pending_submissions`]. Retries reuse the id.
    Submit {
        command: ClientCommand,
        command_id: CommandId,
    },
    /// Send an approval/clarification answer with a stable [`CommandId`] for
    /// at-least-once retries. On transport failure the event loop confirms
    /// delivery via snapshot before restoring `restore`.
    SendInteraction {
        command: ClientCommand,
        restore: crate::state::PendingInteraction,
        /// Idempotency key — reused across retries of the same decision.
        command_id: CommandId,
    },
    /// Load repository files without blocking the pure reducer.
    LoadFileCandidates { repository: String },
    /// Scan the session cwd for deterministic shell candidates off-thread.
    ShellComplete {
        request: crate::shell_mode::CompletionRequest,
    },
    /// Open a URL in the default browser (conversation link click).
    OpenWebUrl(String),
    /// Suspend the TUI, open `$VISUAL`/`$EDITOR` on the current draft, and fold
    /// the result back as [`Action::EditorFinished`]. The composer is a poor
    /// place to write a long prompt; this is the standard way out of it.
    OpenExternalEditor { text: String },
    /// Run a self-update (`/update`). The event loop spawns it and folds
    /// progress back as [`Action::UpdateStep`] / [`Action::UpdateFinished`].
    /// The reducer only emits this while idle, so it cannot replace the binary
    /// under a running task.
    StartUpdate,
    /// Scan CodeLeveler-owned storage for reclaimable items (`/clean`). The
    /// event loop runs it on a blocking thread and folds the plan back as
    /// [`Action::CleanScanned`]; the UI stays responsive.
    StartCleanScan,
    /// Run the safe cleanup over the plan the scan produced. Blocking; folded
    /// back as [`Action::CleanRan`]. Only `Safety::Safe` items are removed.
    RunCleanSafe,
    /// Read a user shell's exact on-disk capture (or its retained output when
    /// no capture exists) off-thread and copy it. Multi-megabyte output must
    /// not freeze the event loop or the live animation. Folded back as
    /// [`Action::UserShellOutputCopied`].
    CopyUserShellOutput {
        directory: Option<std::path::PathBuf>,
        /// The retained text, used only when the execution has no complete
        /// capture. The reducer never sends this when the retained text is
        /// itself a truncated tail.
        retained: String,
    },
    /// Copy one complete reply via the terminal's clipboard routes.
    CopyReply {
        session_id: leveler_client_protocol::SessionId,
        target: crate::conversation::reply_copy::ReplyTarget,
        text: String,
    },
    /// Build the row index for a complete output off the paint loop. The
    /// source is file-backed for a real capture; the result is bounded by the
    /// number of logical lines, never by the rendered rows.
    LoadOutputIndex {
        source: crate::output_view::OutputSource,
        width: usize,
        generation: u64,
    },
    /// Copy a range of the full-output page, read from its source on a
    /// blocking thread. The index is shared so the worker reuses the same
    /// row mapping the page painted.
    CopyOutputSelection {
        index: std::sync::Arc<crate::output_view::OutputIndex>,
        source: crate::output_view::OutputSource,
        start: (usize, usize),
        end: (usize, usize),
    },
    /// Copy the complete output, read from its authoritative source.
    CopyOutputAll {
        source: crate::output_view::OutputSource,
    },
    /// Suspend the TUI and open the complete output in `$PAGER` (default
    /// `less -R`). A capture is paged from disk, never loaded whole.
    OpenOutputPager { source: PagerSource },
    /// Read one fresh snapshot and project the exit impact from it. The reducer
    /// opens the confirmation dialog only for this structured answer.
    InspectExit { generation: u64 },
    /// Re-read the runtime state before leaving work running. Emitted only
    /// after the user chose "continue in background and exit".
    ContinueExit { generation: u64 },
    /// Stop this session's affected work on a terminal that no longer exists,
    /// with a bounded wait. Unlike [`Self::Quit`] a failed stop still ends the
    /// client; the failure is reported after the terminal is restored.
    QuitSignal,
    /// Search the transcript documents off the paint loop. The corpus is a
    /// shared snapshot; a newer generation cancels this one's workers.
    RunFindTranscript {
        generation: u64,
        corpus: std::sync::Arc<crate::find::FindCorpus>,
        query: String,
    },
    /// Scan the session's saved tool outputs on disk, one bounded window at a
    /// time. Never loads a whole artifact into memory.
    RunFindArtifacts {
        generation: u64,
        cancel: crate::find::FindCancel,
        requests: Vec<crate::find::ArtifactRequest>,
        query: String,
    },
    /// Tear down the UI and exit.
    Quit,
}

/// Injected by the host: opens an HTTP URL in the user's default browser and
/// reports whether the operating system accepted the request.
pub type UrlOpener = std::sync::Arc<
    dyn Fn(
            String,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;
