//! [`ClientCommand`] — intents a client sends into the runtime.
//!
//! Commands submit messages, cancel a running turn or the logical task, and
//! quit. Later phases add plan approval, clarifications, permission decisions,
//! model/mode switches, attachments, checkpoints — as new variants.

use serde::{Deserialize, Serialize};

use leveler_core::{
    ApprovalId, CheckpointId, ClarificationId, CommandId, DefinitionTrustRequestId, SessionId,
    ToolCallId,
};
use leveler_model::{ModelRef, ThinkingLevel};

use super::definition_trust::DefinitionTrustDecision;
use super::media::AttachmentRef;
use super::secret::{SecretCapture, SecretValue};
use super::snapshot::MessageId;
use super::{ApprovalDecision, PermissionProfile};

/// Why a runtime is being asked to retire.
///
/// Typed rather than a string because the updater will reuse this exact
/// lifecycle: install an artifact, ask the running runtime to retire, verify
/// the replacement's identity. Only the reason differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RestartReason {
    /// The connecting client is a different build than this runtime.
    BuildMismatch,
    /// The connecting client sees a different effective configuration source
    /// generation than the running daemon loaded at boot.
    ConfigChanged,
    /// A newer artifact is installed and waiting to take over. Reserved for
    /// the updater; nothing sends it yet.
    UpdateReady,
    /// An operator asked this project's runtime to restart (the Web project
    /// action, or any client acting on a person's explicit request).
    ///
    /// Distinct from the generation reasons on purpose: `BuildMismatch` and
    /// `ConfigChanged` describe WHY a new generation is wanted, and reporting
    /// either for a plain operator restart would be a lie in the health a
    /// waiting client reads.
    RestartRequested,
}

/// Default for [`ClientCommand::InterruptCurrentTurn::start_next`]: a client
/// that interrupts without saying otherwise asked for Esc semantics.
fn default_start_next() -> bool {
    true
}

/// One interactive input step for a PTY-backed user shell.
///
/// Bytes are the terminal's own input (key sequences, paste, control bytes),
/// base64-encoded only for the JSON wire. They are not text the runtime
/// decodes, and they are never stored in a journal, session row, or log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum UserShellPtyInput {
    Write { data_base64: String },
    Resize { cols: u16, rows: u16 },
}

/// A command from a UI client to the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientCommand {
    /// Read local durable sources; never starts their runtimes.
    ///
    /// Reserved for a client-facing global task view. The runtime answers it
    /// read-only, but no in-tree client sends it yet; current clients build
    /// their task view from session and background events.
    QueryGlobalTasks {
        requester_session_id: SessionId,
        query_id: String,
        #[serde(default)]
        include_archived: bool,
    },
    /// Read the runtime's structured diagnostics. Safe while a turn runs:
    /// local, read-only checks that open no provider request and mutate
    /// nothing. Answers with [`crate::RuntimeEvent::DiagnosticsLoaded`].
    ///
    /// Reserved for trusted local clients: the report names configuration
    /// paths and provider identities, which remote clients must not receive.
    QueryDiagnostics {
        requester_session_id: SessionId,
        query_id: CommandId,
        /// UI language for user-readable evidence (`zh` or `en`). Absent means
        /// English, which keeps the CLI's JSON machine contract stable. The
        /// report structure, finding ids, statuses and raw facts never change
        /// with this hint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
    },
    /// Manage user-global scheduled automation.
    ///
    /// The schedule store remains the single authority; this command is the
    /// structured adapter every client uses, so no client parses human-readable
    /// CLI output back into state. The answer is
    /// [`crate::RuntimeEvent::ScheduleManaged`] carrying the same `query_id`.
    ManageSchedule {
        requester_session_id: SessionId,
        query_id: CommandId,
        request: Box<crate::schedule::ScheduleRequest>,
    },
    /// Read or manage MCP servers through the runtime's single authority.
    ///
    /// Answers with [`crate::RuntimeEvent::McpManaged`] carrying the same
    /// `query_id`. Reserved for trusted local clients: the answer names
    /// configuration paths, commands and tool schemas.
    ManageMcp {
        requester_session_id: SessionId,
        query_id: CommandId,
        request: Box<crate::mcp::McpRequest>,
    },
    /// Read the runtime's effective settings projection.
    ///
    /// Answers with [`crate::RuntimeEvent::SettingsLoaded`]. Read-only and
    /// local: the projection names configuration paths and provider
    /// identities, never secret values. Reserved for trusted local clients.
    QuerySettings {
        requester_session_id: SessionId,
        query_id: CommandId,
    },
    /// Read or manage persistent Bot identities, configuration, SOUL and
    /// linked Runtime sessions. Trusted-local only: a service token cannot
    /// create, edit or grant a Bot, and SOUL changes need a local person.
    ///
    /// Answers with [`crate::RuntimeEvent::BotManaged`] carrying the same
    /// `query_id`.
    ManageBots {
        requester_session_id: SessionId,
        query_id: CommandId,
        request: Box<crate::bot::BotRequest>,
    },
    /// Ask the runtime for one best-effort prediction of the user's next
    /// prompt. The request is advisory UI chrome: it starts no task, persists
    /// no message, and may produce no event when there is insufficient context.
    RequestPromptSuggestion { session_id: SessionId },
    /// Generate a one-shot recap after the UI has observed a post-turn idle
    /// window. The runtime may decline when the conversation is too short.
    RequestAwaySummary { session_id: SessionId },
    /// Submit a user message; the runtime drives a turn in the given session.
    SubmitMessage {
        session_id: SessionId,
        content: String,
        #[serde(default)]
        attachments: Vec<AttachmentRef>,
    },
    /// Submit a user message that hands one or more credentials to the
    /// runtime instead of to the model.
    ///
    /// Each [`SecretCapture::placeholder`] must appear exactly once in
    /// `content`. The runtime replaces it with an opaque
    /// `[secret:sec_…]` token, stores the value in its vault, and only then
    /// admits the message. This is one command on purpose: capture and
    /// admission succeed or fail together, so a client can never believe a
    /// value was protected while the plaintext was sent.
    ///
    /// Clients that predate this variant keep using `SubmitMessage`; the
    /// runtime still refuses a high-confidence credential arriving that way
    /// unless `plaintext_secret_ack` is set on this variant.
    SubmitUserInput {
        session_id: SessionId,
        content: String,
        #[serde(default)]
        attachments: Vec<AttachmentRef>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secret_captures: Vec<SecretCapture>,
        /// The person explicitly chose to send a detected credential as
        /// ordinary visible text. It travels as plaintext, is visible to the
        /// model and may be stored by the provider. Default false.
        #[serde(default)]
        plaintext_secret_ack: bool,
    },
    /// [`ClientCommand::SteerCurrentTurn`] with captured credentials.
    SteerUserInput {
        session_id: SessionId,
        content: String,
        /// Images that belong to this append. A running turn delivers them in
        /// the same next-round user message as `content`; the input journal
        /// keeps the refs until the transcript row consumes them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
        #[serde(default)]
        secret_captures: Vec<SecretCapture>,
        /// See [`ClientCommand::SubmitUserInput`].
        #[serde(default)]
        plaintext_secret_ack: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<MessageId>,
    },
    /// Revoke a capture the person no longer wants the runtime to hold. The
    /// reference stops resolving immediately; the transcript's dead token is
    /// harmless.
    RevokeSecret {
        session_id: SessionId,
        secret_ref: String,
    },
    /// Hand one credential to the runtime vault and answer with its reference,
    /// without submitting a message. Used by the explicit "secure paste"
    /// entry, where the person still wants to type the instruction.
    CaptureSecret {
        session_id: SessionId,
        request_id: CommandId,
        value: SecretValue,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_hint: Option<String>,
    },
    /// Steer the turn that is already running: the text is injected at the top
    /// of the next round instead of waiting for the turn to end. This is the
    /// default meaning of Enter while a turn runs.
    ///
    /// The runtime persists accepted text before acknowledging it. Input
    /// accepted by a live turn stays with its execution lineage.
    ///
    /// When no turn is running the runtime starts one with the same text, so
    /// the busy/idle race in the client cannot lose the message.
    ///
    /// `message_id` is the client's stable identity for this input. The
    /// runtime echoes it in `InputAdmitted` and every later state event, so a
    /// retry cannot create a second row and a client can update the exact row
    /// it drew. Legacy clients omit it; the runtime generates one.
    SteerCurrentTurn {
        session_id: SessionId,
        content: String,
        /// Images that belong to this append. The runtime persists the refs
        /// with the input before acknowledging it and delivers the pictures in
        /// the same next-round user message as `content`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<MessageId>,
    },
    /// Read or modify the authoritative journal of undelivered steers.
    ManageSteer {
        session_id: SessionId,
        action: SteerAction,
    },
    /// Run an explicit goal task. Unlike ordinary chat messages, this enables
    /// goal-mode completion (`update_goal`) in the agent loop.
    RunGoal {
        session_id: SessionId,
        content: String,
        /// Images that belong to the goal's opening request. They stay with
        /// the goal's first user message; a goal continued in a later window
        /// keeps the transcript row that carried them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
        /// Refuse to join a turn another client is already running instead of
        /// steering into it. An unattended delivery must own the turn it
        /// starts, so its terminal can be attributed to that delivery alone.
        /// Defaulted for wire compatibility with clients that predate it.
        #[serde(default)]
        require_new_turn: bool,
    },
    /// Continue the session's interrupted logical task through the runtime's
    /// existing resume path, instead of starting a fresh turn.
    ///
    /// This is an EXPLICIT client command: the user chose to resume, so the
    /// client does not need to classify their words. The runtime remains the
    /// authority on whether a resumable task actually exists. When none does,
    /// the runtime falls back to the ordinary submit path, so a `ResumeTask` is
    /// never lost — it is either a resume or a normal message.
    ///
    /// `content` is the user's own text, preserved alongside the original
    /// objective and added to it, never replacing it.
    ResumeTask {
        session_id: SessionId,
        content: String,
    },
    /// Import a file as an attachment; the runtime processes and stores it.
    ///
    /// `name` overrides the display name that would otherwise come from the
    /// file name. A terminal that answers Cmd+V on an image by writing a
    /// scratch file and pasting its path knows the file name is its own
    /// bookkeeping (`clipboard-2026-09-16-215212-CE7C9522.png`) and not
    /// something the user chose — only the client that made the gesture knows
    /// that, so only it can say so.
    AddAttachment {
        session_id: SessionId,
        path: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Import an attachment from immutable base64-encoded bytes already read
    /// by a trusted client. This avoids reopening an ambient path after a
    /// security-sensitive upload or file-picker validation.
    AddAttachmentData {
        session_id: SessionId,
        name: String,
        data_base64: String,
    },
    /// Import an image from the system clipboard (spec §38.1).
    AddClipboardImage { session_id: SessionId },
    /// Retire this runtime once its current work has settled.
    ///
    /// One mechanism covers both cases the caller cares about: an idle
    /// runtime drains instantly and exits, a busy one stops taking new work
    /// and exits when the work it already owns is done. The caller never
    /// polls for idleness and never kills anything — the runtime owns the
    /// drain, because only it knows what "still working" means.
    ShutdownWhenIdle { reason: RestartReason },
    /// End this runtime NOW for a generation handover, cancelling the main
    /// turns it still owns instead of waiting for them to reach a terminal.
    ///
    /// The explicit, user-chosen escape from a handover whose drain cannot
    /// finish — a turn that will never terminate on its own. Distinct from
    /// `Quit`: this is a version handover, not a user shutdown, so it never
    /// kills background work. The caller must have settled those first; the
    /// runtime keeps waiting for them if any remain.
    ForceRetire { reason: RestartReason },
    /// Re-read every configured source and apply what can be applied without a
    /// restart (the `/reload` command).
    ///
    /// Session-less by design: configuration is runtime-wide, and the answer
    /// belongs to the requester, not to one conversation. The runtime keeps
    /// executing turns on the generation they started with; only later turns
    /// see the new one.
    ReloadConfig {
        /// Correlation token for [`crate::RuntimeEvent::ConfigReloaded`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Cooperatively cancel the running turn (graceful; resumable).
    ///
    /// This is the only turn cancel the protocol offers: it asks the runtime
    /// to stop the current work window and settle the turn as resumable
    /// `interrupted`. Older 1.x clients may still put
    /// `force_cancel_current_turn` on the wire; that payload is accepted as
    /// this same command and produces the same terminal. There is no separate
    /// force-cancel capability to escalate to, so the protocol must not imply
    /// one.
    ///
    /// Input the runtime accepted for this turn but never delivered is
    /// settled cancelled with it. A person stopping the current execution
    /// sends [`Self::InterruptCurrentTurn`] instead; text they already sent
    /// is not part of what they asked to stop.
    #[serde(alias = "force_cancel_current_turn")]
    CancelCurrentTurn { session_id: SessionId },
    /// Stop the running turn but carry its accepted, undelivered input into
    /// the session's next turn.
    ///
    /// With `start_next`, the runtime settles the current turn first and then
    /// starts the next one from that input, without another user action
    /// (Esc). Without it, the input is reserved durably but no new task is
    /// opened (client exit). Distinct from [`Self::CancelCurrentTurn`]: that
    /// is an abort and settles the input cancelled. Distinct from
    /// [`Self::CancelTask`]: the logical task stays resumable.
    InterruptCurrentTurn {
        session_id: SessionId,
        #[serde(default = "default_start_next")]
        start_next: bool,
    },
    /// Cancel the logical task, not just the running turn.
    ///
    /// Distinct from [`Self::CancelCurrentTurn`]: that interrupts the current
    /// work window and leaves the task resumable, while this is the user
    /// saying the task itself is over. The runtime commits a terminal
    /// `cancelled` outcome, settles the goal, and refuses a later
    /// continuation — a `继续` must not silently reopen it.
    CancelTask { session_id: SessionId },
    /// Cancel ONE running delegated child of the session's turn. The child
    /// settles as cancelled; its parent turn keeps running.
    CancelChild {
        session_id: SessionId,
        child_id: String,
    },
    /// Stop ONE running tool call of the session's turn (for a command, its
    /// whole process tree). The call settles with its own stop outcome; the
    /// turn keeps running. Rejected when no such call is executing.
    CancelToolCall {
        session_id: SessionId,
        call_id: ToolCallId,
    },
    /// Acknowledge the session's crash window: close every tool call that
    /// started but never recorded an outcome with an explicit
    /// "outcome unknown, not replayed" marker, so the next turn may run.
    ///
    /// This is the interactive counterpart of `run --resume
    /// --confirm-recovery`. It asserts only that the user inspected the
    /// workspace; it never turns an unknown result into success, never
    /// replays a call, and is refused while a turn is executing. The runtime
    /// answers with [`crate::RuntimeEvent::CrashWindowAcknowledged`] and a
    /// fresh snapshot.
    AcknowledgeCrashWindow { session_id: SessionId },
    /// Resolve a pending permission request .
    ApprovalDecision {
        request_id: ApprovalId,
        decision: ApprovalDecision,
        /// The session that owns the pending waiter. An approval is a
        /// session-scoped authority decision; a bare request id is not enough
        /// to answer another session's question. The runtime refuses a
        /// mismatch before resolving the waiter.
        session_id: SessionId,
    },
    /// Resolve a pending definition-trust request raised by a running tool.
    ///
    /// This answers "may this exact definition content be used", not "may this
    /// action run". `session_id` binds the answer to the session that owns the
    /// waiter; a runtime that has no live waiter refuses rather than guessing.
    DefinitionTrustDecision {
        request_id: DefinitionTrustRequestId,
        decision: DefinitionTrustDecision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Answer a pending clarification (spec §35). An empty answer means "skip".
    AnswerClarification {
        request_id: ClarificationId,
        answer: String,
        /// Pictures the person attached to this answer. They are part of the
        /// same decision as `answer`: a request settles as answered when either
        /// the text or the pictures carry the reply. An empty answer with no
        /// attachments is still an explicit skip.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
        /// The session that owns the request. A live waiter is found by
        /// request id alone; the session is what lets a runtime with no
        /// in-memory waiter — a restarted daemon — settle the durable request
        /// and continue the goal. Older clients omit it and can answer only a
        /// live waiter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Switch the model used for subsequent turns .
    SelectModel {
        session_id: SessionId,
        model: ModelRef,
    },
    /// The user's explicit "use this model from now on": switch the active
    /// session's model AND persist it as the user's default model for future
    /// sessions.
    ///
    /// Distinct from [`Self::SelectModel`] on purpose. Only this command carries
    /// the authority to rewrite the user's persisted configuration, because only
    /// an explicit user action does. Runtime fallbacks, provider failover,
    /// retries, temporary CLI/session overrides and internal routing MUST use
    /// [`Self::SelectModel`] (session-scoped) and never touch the default.
    SetDefaultModel {
        session_id: SessionId,
        model: ModelRef,
    },
    /// Switch the execution mode used for subsequent turns .
    SetPermissionProfile {
        session_id: SessionId,
        mode: PermissionProfile,
        /// `None` keeps the session's stored contract. `Some(V2)` is an
        /// explicit adoption; changing the tier alone never adopts V2.
        #[serde(default)]
        contract: Option<super::PermissionContract>,
    },
    /// Set or clear this session's Thinking Level.
    ///
    /// `Some(level)` sets an explicit level for this session — including
    /// `auto`, which is a choice ("do not override") and NOT the same as
    /// clearing one. `None` clears the override, so the session goes back to
    /// the level configured for the model or globally.
    ///
    /// The stored value is always CodeLeveler's canonical level. What that
    /// becomes on the wire is resolved per request from the model's declared
    /// capability, so switching models re-resolves instead of carrying one
    /// model's parameter to another.
    SetThinkingLevel {
        session_id: SessionId,
        level: Option<ThinkingLevel>,
    },
    /// Set collaboration (`chat | plan | goal`). `work_profile` is a deprecated
    /// compatibility field accepted from old clients and ignored by the runtime.
    SetProductAxes {
        session_id: SessionId,
        work_profile: String,
        collaboration: String,
    },
    /// Confirm a plan and execute it in Chat.
    ///
    /// This is the ordinary plan-confirmation path: the runtime persists the
    /// session axis as `chat` and starts an ordinary Chat turn whose user
    /// instruction is the confirmed plan. A durable Goal is a separate user
    /// choice (`RunGoal` or the Goal mode picker); a plan confirmation never
    /// creates one.
    ConfirmPlan {
        session_id: SessionId,
        /// The plan body the user confirmed. Non-empty: the client owns the
        /// proposal text it is confirming.
        content: String,
    },
    /// Recompute and return the working-tree diff.
    RequestDiff {
        session_id: SessionId,
        /// Correlates the response to the requesting client. Automatic diff
        /// updates remain uncorrelated broadcasts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Summarize and compact the conversation history (spec §28, §53).
    CompactContext { session_id: SessionId },
    /// Start a fresh conversation: drop the session's stored message history so
    /// the next turn carries no prior context (a real "new chat", not a screen
    /// clear).
    ///
    /// Retained for compatibility: the TUI's `/clear` starts a new session
    /// instead, and no in-tree client sends this command.
    ClearConversation { session_id: SessionId },
    /// Ask for the list of stored sessions (spec §52).
    RequestSessionList,
    /// Ask for the session list and route the response only to the requesting
    /// session's event stream.
    RequestSessionListFor { requester_session_id: SessionId },
    /// List the locally stored sessions of another coding agent, newest first.
    /// Read-only: discovery never opens a picker entry into CodeLeveler, and
    /// the answer is a [`crate::RuntimeEvent::ForeignSessionList`] routed to
    /// the requesting session.
    ListForeignSessionsFor {
        requester_session_id: SessionId,
        tool: crate::UiForeignTool,
    },
    /// Import one foreign session by exact native id and continue its work in a
    /// NEW CodeLeveler session. The source file is read, never modified.
    ImportForeignSession {
        requester_session_id: SessionId,
        tool: crate::UiForeignTool,
        native_id: String,
    },
    /// Start a FRESH session and switch the requester's view to it, leaving
    /// the current one intact in the session list.
    ///
    /// This is what `/clear` does. Wiping the current session in place would
    /// be destructive and unrecoverable (it takes the checkpoints with it),
    /// which is why that shape needed a confirmation; starting a new session
    /// loses nothing, so it needs none.
    NewSessionFor { requester_session_id: SessionId },
    /// Open a stored session, loading its transcript into the view.
    OpenSession { session_id: SessionId },
    /// Open a stored session on behalf of another currently displayed session.
    /// The switch event is delivered to the requester before the client moves
    /// its subscription to the target.
    OpenSessionFor {
        requester_session_id: SessionId,
        session_id: SessionId,
    },
    /// Delete a stored session.
    DeleteSession { session_id: SessionId },
    /// Delete a stored session and route the refreshed list to the requester.
    DeleteSessionFor {
        requester_session_id: SessionId,
        session_id: SessionId,
    },
    /// Rename a stored session (overwrite its goal/title text).
    RenameSession { session_id: SessionId, name: String },
    /// Archive a stored session: it keeps its transcript but leaves the
    /// default session list. Reversible with [`Self::UnarchiveSession`].
    ArchiveSession { session_id: SessionId },
    /// Restore an archived session to the default list. Its transcript and
    /// metadata were never deleted.
    UnarchiveSession { session_id: SessionId },
    /// Fork a stored session: create a new session with a copy of the
    /// transcript, so an alternative direction can be explored without
    /// touching the original.
    ForkSession { session_id: SessionId },
    /// Restore the conversation to a checkpoint (spec §68).
    RestoreCheckpoint {
        session_id: SessionId,
        checkpoint_id: CheckpointId,
    },
    /// Side question (`/btw`): single-turn answer using current session
    /// context, without tools and without appending to the transcript store.
    /// Run an explicit user shell command (`!command`) in the session's
    /// repository. USER-ORIGINATED DIRECT EXECUTION: never reaches the model,
    /// the agent loop, or the tool registry. `command` is the raw shell
    /// string after the `!` prefix.
    RunUserShell {
        session_id: SessionId,
        command: String,
    },
    /// Run an explicit user shell command with a real terminal, so interactive
    /// programs (`sudo`, pagers, editors, full-screen tools) can read the
    /// person's input. USER-ORIGINATED DIRECT EXECUTION with the same trust
    /// rules as [`Self::RunUserShell`]. `cols`/`rows` are the client's
    /// initial window; input and resize arrive through [`Self::UserShellInput`].
    RunInteractiveShell {
        session_id: SessionId,
        command: String,
        cols: u16,
        rows: u16,
    },
    /// One interactive terminal input step for a running
    /// [`Self::RunInteractiveShell`].
    ///
    /// Input is delivered exactly once and is never journaled, replayed, or
    /// persisted: it goes straight to the live PTY. A lost write is an input
    /// the child never saw, not a command to retry.
    UserShellInput {
        session_id: SessionId,
        execution_id: leveler_core::UserShellId,
        input: UserShellPtyInput,
    },
    /// Move exactly one running foreground user shell to the background.
    /// This is an ownership transfer, not a re-run: the runtime keeps the
    /// same process and execution identity. Idempotent; it never spawns a
    /// second process.
    BackgroundUserShell {
        session_id: SessionId,
        execution_id: leveler_core::UserShellId,
    },
    /// Cancel exactly one user shell execution. Deliberately separate from
    /// `CancelCurrentTurn`: a user shell is not an agent turn, and the id
    /// match ensures a stale cancel can never kill a newer execution.
    CancelUserShell {
        session_id: SessionId,
        execution_id: leveler_core::UserShellId,
    },
    /// Stop one background task the runtime is still running. The registry
    /// signals the process tree through its own lifecycle; the task settles
    /// as killed. Deliberately separate from `CancelCurrentTurn` and
    /// `CancelUserShell`: a background task outlives the turn that started it,
    /// and stopping it must not stop the turn.
    CancelBackgroundTask {
        session_id: SessionId,
        task_id: String,
    },
    Btw {
        session_id: SessionId,
        question: String,
    },
    /// Stop the in-flight `/btw` side answer for a session. Deliberately
    /// separate from `CancelCurrentTurn`: a side thread's answer has its own
    /// lifecycle, and stopping it must never stop the main turn.
    CancelBtw { session_id: SessionId },
    /// Start a manual, read-only review. This is the ONLY entry into review:
    /// no ordinary message is classified, and a running turn is never
    /// interrupted or silently queued behind it.
    ///
    /// `focus` is the user's review request in their own words. The reviewer
    /// model reads it and decides where to look; `scope` names the object the
    /// runtime resolved for it. `model` overrides the session's current model
    /// for this review only.
    RunReview {
        session_id: SessionId,
        focus: String,
        scope: crate::UiReviewScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelRef>,
    },
    /// Cancel one running manual review. Read-only work settles with whatever
    /// it already established; the source session's task is untouched.
    CancelReview {
        session_id: SessionId,
        review_id: String,
    },
    /// Load the full report behind a review summary card. A query, not a
    /// subscription: the durable review row is the authority.
    QueryReviewReport {
        session_id: SessionId,
        review_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// List this session's stored reviews, newest first, for history replay.
    ListReviews {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Read the Git facts a bare `/review` needs to offer its scope picker:
    /// whether the working tree has uncommitted changes, and whether the
    /// branch is ahead of the upstream Git records for it. Read-only: nothing
    /// is fetched, no review is started, and no repository state changes.
    /// Answers with [`crate::RuntimeEvent::ReviewScopesLoaded`].
    QueryReviewScopes {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Read-only observatory query. Does not mutate runtime, tools, or
    /// verification. Results arrive as [`crate::RuntimeEvent::ObservabilityLoaded`].
    QueryObservability {
        session_id: SessionId,
        /// Correlation token for [`crate::RuntimeEvent::ObservabilityLoaded`].
        /// Distinct from envelope `command_id` (delivery idempotency): this
        /// names the query so a client can ignore another client's (or its
        /// own stale) observatory response. Absent on protocol 1.5 peers.
        /// Not a session identity.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// Sequence to center the event window on. `None` = latest durable seq.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center_seq: Option<i64>,
        /// Events strictly before the center (capped by the runtime).
        #[serde(default)]
        before: u32,
        /// Events at/after the center (capped by the runtime).
        #[serde(default)]
        after: u32,
    },
    /// Read-only context-accounting query. Does not mutate the runtime or the
    /// conversation. Answers with [`crate::RuntimeEvent::ContextLoaded`].
    QueryContext {
        session_id: SessionId,
        /// Correlation token for [`crate::RuntimeEvent::ContextLoaded`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Read-only usage query over the runtime's durable model-call ledger.
    ///
    /// Read-only in the strictest sense: it opens no turn, sends no provider
    /// request, and mutates nothing. Answers with
    /// [`crate::RuntimeEvent::UsageLoaded`]. A client may issue it while a
    /// turn runs; the numbers come from rows that already settled.
    QueryUsage {
        session_id: SessionId,
        /// Correlation token for [`crate::RuntimeEvent::UsageLoaded`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// Which window to aggregate. The runtime resolves it into an explicit
        /// range and echoes that range back.
        scope: crate::UiUsageScope,
        /// The caller's UTC offset in minutes, so `today`/`last 7 days`/
        /// `last 30 days` are the caller's own calendar days instead of the
        /// runtime host's. Range is validated by the runtime (`-1440..=1440`).
        utc_offset_minutes: i32,
    },
    /// Read-only budget status for the session's current task epoch.
    ///
    /// Answers with [`crate::RuntimeEvent::BudgetLoaded`]. The figures are
    /// recomputed from the durable progress ledger on every call, so a
    /// reconnect or a second client sees the same spend. It never drives a
    /// model request and nothing on the wire is accumulated.
    QueryBudget {
        session_id: SessionId,
        /// Correlation token for [`crate::RuntimeEvent::BudgetLoaded`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Read-only memory status: the two scope manifests' counters and the
    /// files a page may list. Answers with [`crate::RuntimeEvent::MemoryLoaded`].
    /// Opens no model turn and mutates nothing.
    QueryMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Load one memory file for the preview pane. The runtime bounds the path
    /// to the named scope and caps the payload. Answers with
    /// [`crate::RuntimeEvent::MemoryFileLoaded`].
    ReadMemoryFile {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// `global` or `workspace`.
        scope: String,
        /// Scope-relative path exactly as [`crate::UiMemoryFile::path`] listed it.
        path: String,
    },
    /// Store a user-authored note in the global memory scope. A typed
    /// management action: it creates no agent turn and reaches no model.
    /// Answers with [`crate::RuntimeEvent::MemoryActionFinished`].
    RememberMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        content: String,
    },
    /// Run one Dream pass now. `batch = false` is the normal consolidation;
    /// `batch = true` is the read-then-edit Batch Dream. Both answer with
    /// [`crate::RuntimeEvent::MemoryActionFinished`] once settled.
    RunMemoryDream {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        batch: bool,
    },
    /// Drain this session's capture queue now, then run the normal
    /// promotion/maintenance follow-ups. A failed extraction is reported as a
    /// failure (never as an empty queue); an already drained queue is a
    /// success with no new observations. Answers with
    /// [`crate::RuntimeEvent::MemoryActionFinished`].
    FlushMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Turn cross-session memory on or off for one session.
    ///
    /// The configured `[memory].rollout` stays the authority: this can only
    /// pause a rollout that is already on, and refuses to promote a
    /// configuration that says `off`. The change is session-scoped and lasts
    /// for this process; a new session starts from the configuration again.
    /// Answers with [`crate::RuntimeEvent::MemoryActionFinished`].
    ToggleMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        enabled: bool,
    },
    /// Forget exactly the file the user inspected. The expected content hash
    /// binds the tombstone to those bytes; a changed file is refused rather
    /// than silently deleted. Answers with
    /// [`crate::RuntimeEvent::MemoryActionFinished`].
    ForgetMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// `global` or `workspace`.
        scope: String,
        /// Scope-relative path.
        path: String,
        /// BLAKE3 from [`crate::UiMemoryFile::content_hash`].
        content_hash: String,
    },
    /// Replace one fact line inside a memory note in place. The Host locates
    /// the exact line (0 or several matches are a structured refusal), keeps
    /// the note identity and the other facts, and records the suppression of
    /// the replaced fact. Answers with [`crate::RuntimeEvent::MemoryActionFinished`].
    CorrectMemoryFact {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// Vault path or node id of the memory note.
        path: String,
        /// Existing fact line to replace; must match exactly one line.
        fact: String,
        /// Replacement fact line (single line).
        new_fact: String,
    },
    /// Forget one fact line inside a memory note, bound to the previewed
    /// content hash. Other facts in the note stay. Answers with
    /// [`crate::RuntimeEvent::MemoryActionFinished`].
    ForgetMemoryFact {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// `global` or `workspace`.
        scope: String,
        /// Scope-relative path.
        path: String,
        /// BLAKE3 from the inspected note.
        content_hash: String,
        /// Fact line to forget; must match exactly one line.
        fact: String,
    },
    /// Move a memory note to the archived lifecycle state. Answers with
    /// [`crate::RuntimeEvent::MemoryActionFinished`].
    ArchiveMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// Vault path or node id of the memory note.
        path: String,
    },
    /// Restore an archived memory note to the active lifecycle state. Answers
    /// with [`crate::RuntimeEvent::MemoryActionFinished`].
    RestoreMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// Vault path or node id of the memory note.
        path: String,
    },
    /// Promote one or more memory notes into a formal knowledge note through
    /// the canonical approval-free user promotion path; the source notes are
    /// archived and the knowledge note records `derived_from` provenance.
    /// Answers with [`crate::RuntimeEvent::MemoryActionFinished`].
    PromoteMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        /// Vault paths or node ids of the memory notes to promote.
        paths: Vec<String>,
        /// Knowledge note title.
        title: String,
        /// Knowledge note Markdown body.
        content: String,
        /// Relative Vault directory (default `03-Knowledge`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
    },
    /// Inspect or control the incremental memory Dream pass of the bound
    /// Space. Answers with [`crate::RuntimeEvent::MemoryActionFinished`], whose
    /// result carries the structured `dream` state.
    ControlMemoryDream {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        action: MemoryDreamControl,
    },
    /// Rebuild the derived MindSpace search/graph index from Vault Markdown
    /// and state. Answers with [`crate::RuntimeEvent::MemoryActionFinished`].
    ReindexMemory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Read one delegated child's real persisted session history.
    ///
    /// Scoped to the owning parent session; a child of another session is
    /// refused. Answers with [`crate::RuntimeEvent::ChildHistoryLoaded`].
    QueryChildHistory {
        session_id: SessionId,
        child_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Send a new user turn to a settled/stopped/failed delegated child in its
    /// own session context. Never forwarded to the parent session and never
    /// restarts the parent task.
    SubmitChildMessage {
        session_id: SessionId,
        child_id: String,
        content: String,
    },
    /// Load one child's findings for the Contribution Inspector.
    ///
    /// A query, not a subscription: findings live in the ledger, and pushing
    /// them through the event stream would duplicate the record and re-grow
    /// the payloads the event pipeline was trimmed of. The client asks when
    /// the user opens a detail view.
    QueryChildContribution {
        session_id: SessionId,
        /// Which child. Joins `FindingRecord::source_child`.
        child_id: String,
        /// Correlation token for [`crate::RuntimeEvent::ChildContributionLoaded`],
        /// so a client ignores another client's — or its own stale — response.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Cut a durable goal checkpoint for the session's current goal and
    /// surface it as a Recap (long-goal P3, `/recap`).
    ///
    /// This is NOT "summarize the visible transcript": the runtime projects
    /// authoritative facts (event log, evidence ledger, goal row) into a
    /// persisted GoalCheckpoint and answers with
    /// [`crate::RuntimeEvent::GoalRecapCreated`]. Idempotent at the same
    /// event boundary — a transport retry returns the same checkpoint.
    Recap { session_id: SessionId },
    /// List goals that still owe work (long-goal P2).
    ///
    /// Read-only, and there is deliberately no companion command that
    /// continues one: resume is a policy this runtime has not decided, and a
    /// protocol that can only report is a protocol that cannot accidentally
    /// restart somebody's half-finished mutation.
    ///
    /// Reserved: the runtime answers it, but no in-tree client sends it yet.
    ListUnfinishedGoals {
        session_id: SessionId,
        /// Correlation token for [`crate::RuntimeEvent::UnfinishedGoalsLoaded`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// The session's past turns as clients saw them live: its durable event
    /// log projected through the same client projection, with the user's
    /// messages in place. Answered by [`crate::RuntimeEvent::SessionHistoryLoaded`].
    QuerySessionHistory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// Read one page of a tool call's full recorded result.
    ///
    /// The transcript stores the exact text the model received; when that text
    /// was bounded, the runtime saved the complete output to its
    /// content-addressed artifact store and the result names the saved file.
    /// `index` selects one of those complete artifacts (as listed in the
    /// answer's `references`); `None` pages the model-visible result itself.
    ///
    /// The request never carries a path: the runtime resolves references from
    /// the stored result of THIS session's call and serves only files inside
    /// its own artifact store. Answered by
    /// [`crate::RuntimeEvent::ToolOutputLoaded`].
    ///
    /// Reserved for trusted local clients: the text is raw tool output, which
    /// may name workspace paths and command lines.
    QueryToolOutput {
        session_id: SessionId,
        query_id: CommandId,
        /// The tool call whose recorded result is read.
        call_id: String,
        /// Which complete artifact to page; `None` is the model-visible result.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        /// Byte offset into the selected part.
        #[serde(default)]
        offset: u64,
        /// Page size. The runtime clamps it to
        /// [`crate::TOOL_OUTPUT_PAGE_MAX_BYTES`].
        #[serde(default = "default_tool_output_page_bytes")]
        max_bytes: u32,
    },
    /// List the Skills the session's workspace resolves.
    ///
    /// Read-only and local: the runtime answers from the same
    /// [`leveler_skills`] registry the model index, `$mention`, `load_skill`
    /// and explicit `/name` use, so a client can never disagree with what a
    /// turn would load. Untrusted packages are listed with their trust state;
    /// their descriptions and bodies are not treated as usable metadata.
    /// Answered by [`crate::RuntimeEvent::SkillsLoaded`].
    ListSkills {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// One Skill with its body and bundled files for human inspection.
    ///
    /// An untrusted package returns a bounded preview of its exact package and
    /// its trust state; that preview is for the person reviewing it and never
    /// enters the model's context. Answered by
    /// [`crate::RuntimeEvent::SkillLoaded`].
    GetSkill {
        session_id: SessionId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
    },
    /// The runtime owner is shutting down; all work should stop. Disconnecting
    /// an individual UI client must not issue this command.
    Quit,
    /// Explicitly create or open an existing Space and select its global paths.
    /// Local clients only. The channel identifies where to send the outcome.
    ConfigureMindSpace {
        session_id: SessionId,
        query_id: Option<CommandId>,
        create: bool,
        name: String,
        vault_path: String,
        state_path: String,
    },
    /// Read-only MindSpace overview for the bound (or authorized selected)
    /// Space: backend facts, counters, watcher/capture/dream activity,
    /// settings, health summary, directories and recent notes.
    /// Answered by [`crate::RuntimeEvent::MindSpaceLoaded`].
    QueryMindSpace {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
    },
    /// Paginated list of notes in one Vault directory (or the whole Space).
    /// Answered by [`crate::RuntimeEvent::MindSpaceNodesLoaded`].
    ListMindSpaceNodes {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// Read one note's bounded content, metadata, sources, relations and
    /// revision summaries. Answered by [`crate::RuntimeEvent::MindSpaceNodeLoaded`].
    ReadMindSpaceNode {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_content_bytes: Option<u32>,
        /// Zero-based offset into both ordered lists of distinct note links.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        links_offset: Option<u32>,
    },
    /// Read one historical revision's bounded Markdown content. Answered by
    /// [`crate::RuntimeEvent::MindSpaceRevisionLoaded`].
    ReadMindSpaceRevision {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        revision_id: String,
    },
    /// Search the rebuildable MindSpace index. Answered by
    /// [`crate::RuntimeEvent::MindSpaceSearchLoaded`].
    SearchMindSpace {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// Bounded node/relation/wikilink graph for one Space. Answered by
    /// [`crate::RuntimeEvent::MindSpaceGraphLoaded`].
    QueryMindSpaceGraph {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_nodes: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_edges: Option<u16>,
    },
    /// Paginated proposal queue, optionally filtered by state. Answered by
    /// [`crate::RuntimeEvent::MindSpaceProposalsLoaded`].
    ListMindSpaceProposals {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// Proposal detail with evidence, trust levels, diff/preview and history.
    /// Answered by [`crate::RuntimeEvent::MindSpaceProposalLoaded`].
    ReadMindSpaceProposal {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        proposal_id: String,
    },
    /// Approve, reject, defer or resume one proposal. `expected_content_hash`
    /// binds the decision to the inspected proposal; a changed hash is refused.
    /// Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    DecideMindSpaceProposal {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        proposal_id: String,
        action: crate::UiMindSpaceProposalAction,
        expected_content_hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Commit an approved proposal through the single commit authority.
    /// Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    CommitMindSpaceProposal {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        proposal_id: String,
        expected_content_hash: String,
    },
    /// Paginated attention queue (defer/conflict issues). Answered by
    /// [`crate::RuntimeEvent::MindSpaceIssuesLoaded`].
    ListMindSpaceIssues {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// One attention issue with its durable evidence, sources and history.
    /// Answered by [`crate::RuntimeEvent::MindSpaceIssueLoaded`].
    ReadMindSpaceIssue {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        issue_id: String,
    },
    /// Resolve, defer, ignore or reopen an attention issue at an exact
    /// revision. Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    DecideMindSpaceIssue {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        issue_id: String,
        issue_revision: u64,
        action: crate::UiMindSpaceIssueAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Request a controlled re-evaluation of one issue's persisted evidence.
    /// The immediate answer records `reassessing`; a later
    /// [`crate::RuntimeEvent::MindSpaceIssueReassessmentFinished`] carries the
    /// settled outcome.
    ReassessMindSpaceIssue {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        issue_id: String,
        issue_revision: u64,
    },
    /// Create a user-authored Markdown note through the managed write
    /// authority. `directory` is a relative Vault directory; `None` uses the
    /// canonical Inbox. Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    CreateMindSpaceNote {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
        title: String,
        content: String,
    },
    /// Replace an existing note's content with user-authored Markdown. The
    /// inspected base hash and revision are required; a changed note returns a
    /// conflict and is never overwritten. Answered by
    /// [`crate::RuntimeEvent::MindSpaceActionFinished`].
    UpdateMindSpaceNote {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        content: String,
        expected_content_hash: String,
        expected_revision_id: String,
    },
    /// Create an empty directory under an existing relative Vault directory.
    /// Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    CreateMindSpaceDirectory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        name: String,
    },
    /// Rename a note file, syncing its H1 and `mkp_title` in the same write.
    /// The inspected base hash/revision are required for CAS refusal.
    RenameMindSpaceNode {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        new_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_content_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision_id: Option<String>,
    },
    /// Move a note file to another relative Vault directory at an exact base.
    MoveMindSpaceNode {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        target_directory: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_content_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision_id: Option<String>,
    },
    /// Rename a Vault directory and migrate directory-qualified links.
    RenameMindSpaceDirectory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        directory: String,
        new_name: String,
    },
    /// Move a Vault directory under another existing directory and migrate links.
    MoveMindSpaceDirectory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        directory: String,
        target_parent: String,
    },
    /// Move a note file into the Vault-local trash (recoverable, not Forget).
    DeleteMindSpaceNode {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_content_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision_id: Option<String>,
    },
    /// Move a Vault directory into the Vault-local trash.
    DeleteMindSpaceDirectory {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        directory: String,
    },
    /// Restore a trashed note or directory by its opaque trash id.
    RestoreMindSpaceTrash {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        trash_id: String,
    },
    /// Restore an earlier revision as a new revert revision at an exact base.
    /// Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    RestoreMindSpaceRevision {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        node_id: String,
        revision_id: String,
        expected_content_hash: String,
        expected_revision_id: String,
    },
    /// Explicitly enable or disable the low-risk Inbox auto-commit policy for
    /// the Space. Default off; the change is audited. Answered by
    /// [`crate::RuntimeEvent::MindSpaceActionFinished`].
    SetMindSpaceAutoCommit {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        enabled: bool,
    },
    /// Health、watcher、index、intent 与冲突的完整体检报告。Answered by
    /// [`crate::RuntimeEvent::MindSpaceHealthLoaded`].
    QueryMindSpaceHealth {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
    },
    /// Dry-run Vault layout migration plan. Answered by
    /// [`crate::RuntimeEvent::MindSpaceLayoutPlanLoaded`].
    PreviewMindSpaceLayoutMigration {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
    },
    /// Apply a previously previewed layout migration. The expected plan hash
    /// binds the explicit user confirmation to the inspected plan; mixed
    /// layouts or pending conflicts are refused. Answered by
    /// [`crate::RuntimeEvent::MindSpaceActionFinished`].
    ApplyMindSpaceLayoutMigration {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        expected_plan_hash: String,
    },
    /// Re-run the Organizer on a conflicted proposal's persisted evidence to
    /// create controlled proposal(s) against the latest content. The immediate
    /// answer records acceptance; a later
    /// [`crate::RuntimeEvent::MindSpaceProposalReassessmentFinished`] carries
    /// the settled outcome.
    ReassessMindSpaceProposal {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        proposal_id: String,
        expected_content_hash: String,
    },
    /// Paginated list of managed/external knowledge assets. Answered by
    /// [`crate::RuntimeEvent::MindSpaceAssetsLoaded`].
    ListMindSpaceAssets {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parse_status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// Read one asset's metadata, bounded chunks, related knowledge and
    /// optionally bounded original bytes for preview. Answered by
    /// [`crate::RuntimeEvent::MindSpaceAssetLoaded`].
    ReadMindSpaceAsset {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_original_bytes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chunks: Option<u16>,
    },
    /// Search asset filenames and extracted document chunks. Answered by
    /// [`crate::RuntimeEvent::MindSpaceAssetSearchLoaded`].
    SearchMindSpaceAssets {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// Import a user-selected file into the Space (managed copy by default, or
    /// an external reference with `reference_only`). Answered by
    /// [`crate::RuntimeEvent::MindSpaceActionFinished`].
    ImportMindSpaceAsset {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        /// User-selected absolute path from a native picker. The model has no
        /// tool that emits this command.
        path: String,
        #[serde(default)]
        reference_only: bool,
    },
    /// Re-parse and re-index an existing asset from its verified original.
    /// Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    RetryMindSpaceAsset {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
    },
    /// Explicitly authorize extraction of one external reference. Answered by
    /// [`crate::RuntimeEvent::MindSpaceActionFinished`].
    ExtractMindSpaceAsset {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
    },
    /// Forget an asset's derived data and optionally its managed original.
    /// `remove_original = None` defaults to true for managed originals.
    /// Answered by [`crate::RuntimeEvent::MindSpaceActionFinished`].
    ForgetMindSpaceAsset {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
        expected_content_hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remove_original: Option<bool>,
    },
    /// Ask the Organizer to build knowledge proposals from bounded extracted
    /// asset evidence. Immediate acceptance is answered by
    /// [`crate::RuntimeEvent::MindSpaceActionFinished`]; the settled outcome
    /// arrives later as
    /// [`crate::RuntimeEvent::MindSpaceAssetProposalFinished`].
    ProposeMindSpaceAsset {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus: Option<String>,
    },
    /// Request model-native OCR or image understanding for an image asset or
    /// selected PDF pages. `consent = false` only creates waiting rows and
    /// returns the consent summary; no file bytes leave the host until a
    /// later explicit consent command (or `consent = true` here).
    RequestMindSpaceVisualAnalysis {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
        /// Exact asset content hash inspected by the client.
        expected_content_hash: String,
        /// `ocr` or `understand`.
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pages: Option<Vec<u32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_range: Option<crate::UiMindSpacePageRange>,
        #[serde(default)]
        all_pages: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<String>,
        #[serde(default)]
        consent: bool,
        #[serde(default)]
        reanalyze: bool,
        #[serde(default)]
        allow_unknown_remote_retry: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_id: Option<String>,
    },
    /// Grant the previewed remote-processing consent for one visual request
    /// task (bound to the asset's current content hash).
    ConsentMindSpaceVisualAnalysis {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
        task_id: String,
        expected_content_hash: String,
    },
    /// Cancel queued visual pages and ask any in-flight request to stop.
    /// Completed pages keep their valid results; an in-flight unknown outcome
    /// is recorded as unknown, never as success.
    CancelMindSpaceVisualAnalysis {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        asset_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<String>,
    },
    /// List consistent MindSpace backups under the configured Space. Read-only.
    /// Answered by [`crate::RuntimeEvent::MindSpaceBackupsLoaded`].
    QueryMindSpaceBackups {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
    },
    /// Create one consistent backup of the selected Space. Answered by
    /// [`crate::RuntimeEvent::MindSpaceBackupFinished`].
    CreateMindSpaceBackup {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
    },
    /// Verify one backup's manifest, file hashes and state database. Read-only.
    /// Answered by [`crate::RuntimeEvent::MindSpaceBackupVerifyFinished`].
    VerifyMindSpaceBackup {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        backup_id: String,
    },
    /// Read-only restore preflight. Never writes. Answered by
    /// [`crate::RuntimeEvent::MindSpaceRestorePreflightLoaded`].
    PreviewMindSpaceRestore {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        backup_id: String,
        #[serde(default)]
        replace_existing: bool,
        #[serde(default)]
        allow_forget_revival: bool,
    },
    /// Apply a restore after re-running the same preflight. The target Vault
    /// and state are displaced and retained, never deleted. Answered by
    /// [`crate::RuntimeEvent::MindSpaceRestoreFinished`].
    ApplyMindSpaceRestore {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space_id: Option<String>,
        backup_id: String,
        #[serde(default)]
        replace_existing: bool,
        #[serde(default)]
        allow_forget_revival: bool,
    },
    /// Read the active knowledge backend route and the preflight for
    /// switching in `direction`. Read-only. Answered by
    /// [`crate::RuntimeEvent::MindSpaceCutoverLoaded`].
    QueryMindSpaceCutover {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        direction: crate::UiMindSpaceCutoverDirection,
    },
    /// Apply the backend switch in `direction`: enable MindSpace or roll back
    /// to Legacy Memory. Only `[mindspace].enabled` changes; neither backend's
    /// data is moved or deleted. Answered by
    /// [`crate::RuntimeEvent::MindSpaceCutoverFinished`].
    ApplyMindSpaceCutover {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        direction: crate::UiMindSpaceCutoverDirection,
    },
    /// Read provider token usage from the one durable `model_requests` ledger,
    /// aggregated by call lane plus provider/model. Read-only. Answered by
    /// [`crate::RuntimeEvent::MindSpaceUsageLoaded`].
    QueryMindSpaceUsage {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query_id: Option<CommandId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
}

/// The closed set of memory Dream control actions. The Space is derived from
/// the runtime's bound Space, never named by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MemoryDreamControl {
    Status,
    Pause,
    Resume,
    Cancel,
}

impl MemoryDreamControl {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "dream_status",
            Self::Pause => "dream_pause",
            Self::Resume => "dream_resume",
            Self::Cancel => "dream_cancel",
        }
    }
}

/// Commands replacing a user-selected setting require an observed snapshot version.
/// Other commands retain their own queue, merge, or request-identity semantics.
pub const SNAPSHOT_VERSIONED_COMMANDS: &[&str] = &[
    "rename_session",
    "select_model",
    "set_default_model",
    "set_permission_profile",
    "set_thinking_level",
    "set_product_axes",
];

/// An operation on the pending steer journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SteerAction {
    List,
    BeginEdit {
        message_id: MessageId,
        revision: i64,
        lease_id: String,
    },
    SaveEdit {
        message_id: MessageId,
        revision: i64,
        lease_id: String,
        content: String,
    },
    CancelEdit {
        message_id: MessageId,
        revision: i64,
        lease_id: String,
    },
    Withdraw {
        message_id: MessageId,
        revision: i64,
    },
    Prioritize {
        message_id: MessageId,
        revision: i64,
    },
    PrioritizeAll,
    /// Start the session's carried-forward input as the next turn, oldest
    /// first. Only valid while no turn is running. This is the explicit
    /// recovery action for input a stopped turn reserved but no next turn has
    /// delivered yet.
    ResumePromoted,
}

impl ClientCommand {
    /// Use the serialized wire tag as the single classification key.
    pub fn requires_snapshot_version(&self) -> Result<bool, serde_json::Error> {
        let value = serde_json::to_value(self)?;
        let tag = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                <serde_json::Error as serde::ser::Error>::custom("command has no wire type")
            })?;
        Ok(SNAPSHOT_VERSIONED_COMMANDS.contains(&tag))
    }

    /// The session this command targets, if any. Session-less commands
    /// (`RequestSessionList`/`Quit`) return `None`.
    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            ClientCommand::RequestPromptSuggestion { session_id }
            | ClientCommand::RequestAwaySummary { session_id }
            | ClientCommand::ApprovalDecision { session_id, .. }
            | ClientCommand::SubmitMessage { session_id, .. }
            | ClientCommand::SubmitUserInput { session_id, .. }
            | ClientCommand::SteerCurrentTurn { session_id, .. }
            | ClientCommand::SteerUserInput { session_id, .. }
            | ClientCommand::CaptureSecret { session_id, .. }
            | ClientCommand::RevokeSecret { session_id, .. }
            | ClientCommand::ManageSteer { session_id, .. }
            | ClientCommand::RunGoal { session_id, .. }
            | ClientCommand::ResumeTask { session_id, .. }
            | ClientCommand::AddAttachment { session_id, .. }
            | ClientCommand::AddAttachmentData { session_id, .. }
            | ClientCommand::AddClipboardImage { session_id }
            | ClientCommand::CancelCurrentTurn { session_id }
            | ClientCommand::InterruptCurrentTurn { session_id, .. }
            | ClientCommand::CancelTask { session_id }
            | ClientCommand::CancelChild { session_id, .. }
            | ClientCommand::CancelToolCall { session_id, .. }
            | ClientCommand::AcknowledgeCrashWindow { session_id }
            | ClientCommand::SelectModel { session_id, .. }
            | ClientCommand::SetDefaultModel { session_id, .. }
            | ClientCommand::SetPermissionProfile { session_id, .. }
            | ClientCommand::SetThinkingLevel { session_id, .. }
            | ClientCommand::SetProductAxes { session_id, .. }
            | ClientCommand::ConfirmPlan { session_id, .. }
            | ClientCommand::RequestDiff { session_id, .. }
            | ClientCommand::CompactContext { session_id }
            | ClientCommand::ClearConversation { session_id }
            | ClientCommand::OpenSession { session_id }
            | ClientCommand::DeleteSession { session_id }
            | ClientCommand::RenameSession { session_id, .. }
            | ClientCommand::ArchiveSession { session_id }
            | ClientCommand::UnarchiveSession { session_id }
            | ClientCommand::ForkSession { session_id }
            | ClientCommand::RestoreCheckpoint { session_id, .. }
            | ClientCommand::RunUserShell { session_id, .. }
            | ClientCommand::RunInteractiveShell { session_id, .. }
            | ClientCommand::UserShellInput { session_id, .. }
            | ClientCommand::BackgroundUserShell { session_id, .. }
            | ClientCommand::CancelUserShell { session_id, .. }
            | ClientCommand::CancelBackgroundTask { session_id, .. }
            | ClientCommand::Btw { session_id, .. }
            | ClientCommand::CancelBtw { session_id }
            | ClientCommand::RunReview { session_id, .. }
            | ClientCommand::CancelReview { session_id, .. }
            | ClientCommand::QueryReviewReport { session_id, .. }
            | ClientCommand::ListReviews { session_id, .. }
            | ClientCommand::QueryReviewScopes { session_id, .. }
            | ClientCommand::Recap { session_id }
            | ClientCommand::QueryChildContribution { session_id, .. }
            | ClientCommand::QueryChildHistory { session_id, .. }
            | ClientCommand::SubmitChildMessage { session_id, .. }
            | ClientCommand::ListUnfinishedGoals { session_id, .. }
            | ClientCommand::QuerySessionHistory { session_id, .. }
            | ClientCommand::QueryToolOutput { session_id, .. }
            | ClientCommand::ListSkills { session_id, .. }
            | ClientCommand::GetSkill { session_id, .. }
            | ClientCommand::QueryObservability { session_id, .. }
            | ClientCommand::QueryUsage { session_id, .. }
            | ClientCommand::QueryBudget { session_id, .. }
            | ClientCommand::QueryMemory { session_id, .. }
            | ClientCommand::ReadMemoryFile { session_id, .. }
            | ClientCommand::RememberMemory { session_id, .. }
            | ClientCommand::RunMemoryDream { session_id, .. }
            | ClientCommand::FlushMemory { session_id, .. }
            | ClientCommand::ToggleMemory { session_id, .. }
            | ClientCommand::ForgetMemory { session_id, .. }
            | ClientCommand::CorrectMemoryFact { session_id, .. }
            | ClientCommand::ForgetMemoryFact { session_id, .. }
            | ClientCommand::ArchiveMemory { session_id, .. }
            | ClientCommand::RestoreMemory { session_id, .. }
            | ClientCommand::PromoteMemory { session_id, .. }
            | ClientCommand::ControlMemoryDream { session_id, .. }
            | ClientCommand::ReindexMemory { session_id, .. }
            | ClientCommand::ConfigureMindSpace { session_id, .. }
            | ClientCommand::QueryMindSpace { session_id, .. }
            | ClientCommand::ListMindSpaceNodes { session_id, .. }
            | ClientCommand::ReadMindSpaceNode { session_id, .. }
            | ClientCommand::ReadMindSpaceRevision { session_id, .. }
            | ClientCommand::SearchMindSpace { session_id, .. }
            | ClientCommand::QueryMindSpaceGraph { session_id, .. }
            | ClientCommand::ListMindSpaceProposals { session_id, .. }
            | ClientCommand::ReadMindSpaceProposal { session_id, .. }
            | ClientCommand::DecideMindSpaceProposal { session_id, .. }
            | ClientCommand::CommitMindSpaceProposal { session_id, .. }
            | ClientCommand::ListMindSpaceIssues { session_id, .. }
            | ClientCommand::ReadMindSpaceIssue { session_id, .. }
            | ClientCommand::DecideMindSpaceIssue { session_id, .. }
            | ClientCommand::ReassessMindSpaceIssue { session_id, .. }
            | ClientCommand::CreateMindSpaceNote { session_id, .. }
            | ClientCommand::CreateMindSpaceDirectory { session_id, .. }
            | ClientCommand::RenameMindSpaceNode { session_id, .. }
            | ClientCommand::MoveMindSpaceNode { session_id, .. }
            | ClientCommand::RenameMindSpaceDirectory { session_id, .. }
            | ClientCommand::MoveMindSpaceDirectory { session_id, .. }
            | ClientCommand::DeleteMindSpaceNode { session_id, .. }
            | ClientCommand::DeleteMindSpaceDirectory { session_id, .. }
            | ClientCommand::RestoreMindSpaceTrash { session_id, .. }
            | ClientCommand::UpdateMindSpaceNote { session_id, .. }
            | ClientCommand::RestoreMindSpaceRevision { session_id, .. }
            | ClientCommand::SetMindSpaceAutoCommit { session_id, .. }
            | ClientCommand::QueryMindSpaceHealth { session_id, .. }
            | ClientCommand::PreviewMindSpaceLayoutMigration { session_id, .. }
            | ClientCommand::ApplyMindSpaceLayoutMigration { session_id, .. }
            | ClientCommand::ReassessMindSpaceProposal { session_id, .. }
            | ClientCommand::ListMindSpaceAssets { session_id, .. }
            | ClientCommand::ReadMindSpaceAsset { session_id, .. }
            | ClientCommand::SearchMindSpaceAssets { session_id, .. }
            | ClientCommand::ImportMindSpaceAsset { session_id, .. }
            | ClientCommand::RetryMindSpaceAsset { session_id, .. }
            | ClientCommand::ExtractMindSpaceAsset { session_id, .. }
            | ClientCommand::ForgetMindSpaceAsset { session_id, .. }
            | ClientCommand::ProposeMindSpaceAsset { session_id, .. }
            | ClientCommand::RequestMindSpaceVisualAnalysis { session_id, .. }
            | ClientCommand::ConsentMindSpaceVisualAnalysis { session_id, .. }
            | ClientCommand::CancelMindSpaceVisualAnalysis { session_id, .. }
            | ClientCommand::QueryMindSpaceBackups { session_id, .. }
            | ClientCommand::CreateMindSpaceBackup { session_id, .. }
            | ClientCommand::VerifyMindSpaceBackup { session_id, .. }
            | ClientCommand::PreviewMindSpaceRestore { session_id, .. }
            | ClientCommand::ApplyMindSpaceRestore { session_id, .. }
            | ClientCommand::QueryMindSpaceCutover { session_id, .. }
            | ClientCommand::ApplyMindSpaceCutover { session_id, .. }
            | ClientCommand::QueryMindSpaceUsage { session_id, .. }
            | ClientCommand::QueryContext { session_id, .. } => Some(session_id),
            ClientCommand::QueryGlobalTasks { requester_session_id, .. }
            | ClientCommand::QueryDiagnostics {
                requester_session_id,
                ..
            }
            | ClientCommand::ManageSchedule {
                requester_session_id,
                ..
            }
            | ClientCommand::ManageMcp {
                requester_session_id,
                ..
            }
            | ClientCommand::QuerySettings {
                requester_session_id,
                ..
            }
            | ClientCommand::ManageBots {
                requester_session_id,
                ..
            }
            | ClientCommand::RequestSessionListFor {
                requester_session_id,
            }
            | ClientCommand::ListForeignSessionsFor {
                requester_session_id,
                ..
            }
            | ClientCommand::ImportForeignSession {
                requester_session_id,
                ..
            }
            | ClientCommand::NewSessionFor {
                requester_session_id,
            }
            | ClientCommand::OpenSessionFor {
                requester_session_id,
                ..
            }
            | ClientCommand::DeleteSessionFor {
                requester_session_id,
                ..
            } => Some(requester_session_id),
            ClientCommand::DefinitionTrustDecision { session_id, .. } => session_id.as_ref(),
            ClientCommand::AnswerClarification { session_id, .. } => session_id.as_ref(),
            ClientCommand::ReloadConfig { .. }
            | ClientCommand::RequestSessionList
            // Retiring the runtime is a process-lifecycle request: it belongs
            // to no session, and it must not be attributed to one.
            | ClientCommand::ShutdownWhenIdle { .. }
            | ClientCommand::ForceRetire { .. }
            | ClientCommand::Quit => None,
        }
    }
}

fn default_tool_output_page_bytes() -> u32 {
    crate::TOOL_OUTPUT_PAGE_DEFAULT_BYTES
}

#[cfg(test)]
mod tests {
    #[test]
    fn retired_memory_command_is_rejected() {
        assert!(
            serde_json::from_str::<super::ClientCommand>(
                r#"{"type":"list_memory","session_id":"session","include_archived":false}"#
            )
            .is_err()
        );
    }

    use super::*;

    fn roundtrip(cmd: ClientCommand, expected_type: &str) {
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(
            json.contains(&format!("\"type\":\"{expected_type}\"")),
            "json did not contain expected type: {json}"
        );
        let back: ClientCommand = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cmd);
    }

    #[test]
    fn interactive_user_shell_commands_roundtrip_through_serde() {
        roundtrip(
            ClientCommand::RunInteractiveShell {
                session_id: SessionId::new("s1"),
                command: "vim /tmp/x".to_string(),
                cols: 120,
                rows: 40,
            },
            "run_interactive_shell",
        );
        roundtrip(
            ClientCommand::UserShellInput {
                session_id: SessionId::new("s1"),
                execution_id: leveler_core::UserShellId::new("ush-1"),
                input: UserShellPtyInput::Write {
                    data_base64: "aGVsbG8K".to_string(),
                },
            },
            "user_shell_input",
        );
        roundtrip(
            ClientCommand::UserShellInput {
                session_id: SessionId::new("s1"),
                execution_id: leveler_core::UserShellId::new("ush-1"),
                input: UserShellPtyInput::Resize { cols: 91, rows: 37 },
            },
            "user_shell_input",
        );
    }

    #[test]
    fn user_shell_commands_roundtrip_through_serde() {
        roundtrip(
            ClientCommand::RunUserShell {
                session_id: SessionId::new("s1"),
                command: "cargo test --workspace".to_string(),
            },
            "run_user_shell",
        );
        roundtrip(
            ClientCommand::BackgroundUserShell {
                session_id: SessionId::new("s1"),
                execution_id: leveler_core::UserShellId::new("ush-1"),
            },
            "background_user_shell",
        );
        roundtrip(
            ClientCommand::CancelUserShell {
                session_id: SessionId::new("s1"),
                execution_id: leveler_core::UserShellId::new("ush-1"),
            },
            "cancel_user_shell",
        );
    }

    #[test]
    fn submit_message_roundtrips_through_serde() {
        roundtrip(
            ClientCommand::SubmitMessage {
                session_id: SessionId::new("s1"),
                content: "你好".to_string(),
                attachments: Vec::new(),
            },
            "submit_message",
        );
    }

    #[test]
    fn generated_chrome_requests_roundtrip() {
        roundtrip(
            ClientCommand::RequestPromptSuggestion {
                session_id: SessionId::new("s1"),
            },
            "request_prompt_suggestion",
        );
        roundtrip(
            ClientCommand::RequestAwaySummary {
                session_id: SessionId::new("s1"),
            },
            "request_away_summary",
        );
    }

    #[test]
    fn run_goal_roundtrips_through_serde() {
        roundtrip(
            ClientCommand::RunGoal {
                session_id: SessionId::new("s1"),
                content: "修复测试".to_string(),
                attachments: Vec::new(),
                require_new_turn: false,
            },
            "run_goal",
        );
        roundtrip(
            ClientCommand::RunGoal {
                session_id: SessionId::new("s1"),
                content: "按这张图修复布局".to_string(),
                attachments: vec![image_attachment()],
                require_new_turn: true,
            },
            "run_goal",
        );
    }

    #[test]
    fn resume_task_roundtrips_through_serde() {
        roundtrip(
            ClientCommand::ResumeTask {
                session_id: SessionId::new("s1"),
                content: "继续，但是先不要跑测试".to_string(),
            },
            "resume_task",
        );
    }

    #[test]
    fn add_attachment_roundtrips() {
        roundtrip(
            ClientCommand::AddAttachment {
                session_id: SessionId::new("s1"),
                path: "/tmp/file.rs".to_string(),
                name: None,
            },
            "add_attachment",
        );
    }

    #[test]
    fn add_attachment_data_roundtrips() {
        roundtrip(
            ClientCommand::AddAttachmentData {
                session_id: SessionId::new("s1"),
                name: "image.png".to_string(),
                data_base64: "aW1tdXRhYmxl".to_string(),
            },
            "add_attachment_data",
        );
    }

    #[test]
    fn add_clipboard_image_roundtrips() {
        roundtrip(
            ClientCommand::AddClipboardImage {
                session_id: SessionId::new("s1"),
            },
            "add_clipboard_image",
        );
    }

    #[test]
    fn session_menu_commands_roundtrip() {
        roundtrip(
            ClientCommand::RenameSession {
                session_id: SessionId::new("s1"),
                name: "登录修复".to_string(),
            },
            "rename_session",
        );
        roundtrip(
            ClientCommand::ArchiveSession {
                session_id: SessionId::new("s1"),
            },
            "archive_session",
        );
        roundtrip(
            ClientCommand::UnarchiveSession {
                session_id: SessionId::new("s1"),
            },
            "unarchive_session",
        );
        roundtrip(
            ClientCommand::ForkSession {
                session_id: SessionId::new("s1"),
            },
            "fork_session",
        );
    }

    #[test]
    fn cancel_current_turn_roundtrips() {
        roundtrip(
            ClientCommand::CancelCurrentTurn {
                session_id: SessionId::new("s1"),
            },
            "cancel_current_turn",
        );
        roundtrip(
            ClientCommand::InterruptCurrentTurn {
                session_id: SessionId::new("s1"),
                start_next: true,
            },
            "interrupt_current_turn",
        );
    }

    #[test]
    fn cancel_child_roundtrips() {
        roundtrip(
            ClientCommand::CancelChild {
                session_id: SessionId::new("s1"),
                child_id: "c1".to_string(),
            },
            "cancel_child",
        );
        roundtrip(
            ClientCommand::QueryChildHistory {
                session_id: SessionId::new("s1"),
                child_id: "c1".to_string(),
                query_id: None,
            },
            "query_child_history",
        );
        roundtrip(
            ClientCommand::SubmitChildMessage {
                session_id: SessionId::new("s1"),
                child_id: "c1".to_string(),
                content: "继续".to_string(),
            },
            "submit_child_message",
        );
    }

    #[test]
    fn cancel_tool_call_roundtrips() {
        roundtrip(
            ClientCommand::CancelToolCall {
                session_id: SessionId::new("s1"),
                call_id: ToolCallId::new("c1"),
            },
            "cancel_tool_call",
        );
    }

    /// A 1.x client that still sends `force_cancel_current_turn` must be
    /// accepted, and must arrive as the ONE cancel the runtime has. The real
    /// wire payload is used, not a Rust value: the compatibility promise is
    /// about bytes on the socket.
    #[test]
    fn legacy_force_cancel_wire_payload_is_a_plain_cancel() {
        let legacy = r#"{"type":"force_cancel_current_turn","session_id":"s1"}"#;
        let parsed: ClientCommand = serde_json::from_str(legacy)
            .expect("a legacy force-cancel payload must deserialize, not be rejected");
        assert_eq!(
            parsed,
            ClientCommand::CancelCurrentTurn {
                session_id: SessionId::new("s1"),
            },
            "the legacy payload must resolve to the one turn cancel"
        );

        // And the runtime never emits the legacy tag: one canonical spelling.
        let json = serde_json::to_string(&parsed).unwrap();
        assert!(
            json.contains("\"type\":\"cancel_current_turn\""),
            "a cancel must serialize canonically: {json}"
        );
        assert!(
            !json.contains("force_cancel"),
            "no force-cancel semantics may be re-emitted: {json}"
        );
    }

    #[test]
    fn cancel_task_roundtrips() {
        roundtrip(
            ClientCommand::CancelTask {
                session_id: SessionId::new("s1"),
            },
            "cancel_task",
        );
    }

    #[test]
    fn query_diagnostics_roundtrips_with_its_requester_and_correlation() {
        roundtrip(
            ClientCommand::QueryDiagnostics {
                requester_session_id: SessionId::new("s1"),
                query_id: CommandId::new("q1"),
                locale: Some("zh".into()),
            },
            "query_diagnostics",
        );
    }

    #[test]
    fn mcp_management_roundtrips_with_its_request() {
        roundtrip(
            ClientCommand::ManageMcp {
                requester_session_id: SessionId::new("s1"),
                query_id: CommandId::new("q1"),
                request: Box::new(crate::mcp::McpRequest::Reconnect {
                    server: "fs".into(),
                }),
            },
            "manage_mcp",
        );
    }

    #[test]
    fn settings_query_roundtrips_with_its_requester_and_correlation() {
        roundtrip(
            ClientCommand::QuerySettings {
                requester_session_id: SessionId::new("s1"),
                query_id: CommandId::new("q1"),
            },
            "query_settings",
        );
    }

    #[test]
    fn approval_decision_roundtrips() {
        for decision in [
            ApprovalDecision::ApproveOnce,
            ApprovalDecision::ApproveSession,
            ApprovalDecision::Deny,
        ] {
            roundtrip(
                ClientCommand::ApprovalDecision {
                    request_id: ApprovalId::new("a1"),
                    decision,
                    session_id: SessionId::new("s1"),
                },
                "approval_decision",
            );
        }
    }

    fn image_attachment() -> AttachmentRef {
        AttachmentRef {
            id: crate::AttachmentId::new("att-1"),
            kind: crate::AttachmentKind::Image,
            name: "error.png".to_string(),
            mime_type: "image/png".to_string(),
            size_bytes: 1024,
            sha256: "deadbeef".to_string(),
            width: Some(640),
            height: Some(480),
            source_path: None,
            preview_path: None,
        }
    }

    #[test]
    fn answer_clarification_roundtrips() {
        roundtrip(
            ClientCommand::AnswerClarification {
                request_id: ClarificationId::new("c1"),
                answer: "yes".to_string(),
                attachments: Vec::new(),
                session_id: None,
            },
            "answer_clarification",
        );
        roundtrip(
            ClientCommand::AnswerClarification {
                request_id: ClarificationId::new("c1"),
                answer: String::new(),
                attachments: vec![image_attachment()],
                session_id: Some(SessionId::new("s1")),
            },
            "answer_clarification",
        );
    }

    /// A client from before multimodal answers omits `attachments`. That is an
    /// empty list, not a different decision.
    #[test]
    fn legacy_answer_clarification_without_attachments_decodes() {
        let command: ClientCommand = serde_json::from_str(
            r#"{"type":"answer_clarification","request_id":"c1","answer":"yes"}"#,
        )
        .unwrap();
        assert_eq!(
            command,
            ClientCommand::AnswerClarification {
                request_id: ClarificationId::new("c1"),
                answer: "yes".to_string(),
                attachments: Vec::new(),
                session_id: None,
            }
        );
    }

    #[test]
    fn steer_current_turn_carries_attachments() {
        roundtrip(
            ClientCommand::SteerCurrentTurn {
                session_id: SessionId::new("s1"),
                content: "这里应该是红色".to_string(),
                attachments: vec![image_attachment()],
                message_id: Some(MessageId::new("input-1")),
            },
            "steer_current_turn",
        );
    }

    #[test]
    fn steer_user_input_carries_attachments() {
        roundtrip(
            ClientCommand::SteerUserInput {
                session_id: SessionId::new("s1"),
                content: "使用这个 key".to_string(),
                attachments: vec![image_attachment()],
                secret_captures: Vec::new(),
                plaintext_secret_ack: false,
                message_id: Some(MessageId::new("input-2")),
            },
            "steer_user_input",
        );
    }

    #[test]
    fn legacy_steer_without_attachments_decodes() {
        let command: ClientCommand = serde_json::from_str(
            r#"{"type":"steer_current_turn","session_id":"s1","content":"继续"}"#,
        )
        .unwrap();
        assert_eq!(
            command,
            ClientCommand::SteerCurrentTurn {
                session_id: SessionId::new("s1"),
                content: "继续".to_string(),
                attachments: Vec::new(),
                message_id: None,
            }
        );
    }

    #[test]
    fn select_model_roundtrips() {
        roundtrip(
            ClientCommand::SelectModel {
                session_id: SessionId::new("s1"),
                model: ModelRef::new("openai", "gpt-4o"),
            },
            "select_model",
        );
    }

    #[test]
    fn set_default_model_roundtrips() {
        roundtrip(
            ClientCommand::SetDefaultModel {
                session_id: SessionId::new("s1"),
                model: ModelRef::new("openai", "gpt-4o"),
            },
            "set_default_model",
        );
    }

    #[test]
    fn set_thinking_level_roundtrips_without_a_provider_parameter() {
        for level in [
            Some(leveler_model::ThinkingLevel::Auto),
            Some(leveler_model::ThinkingLevel::Max),
            // `None` is reset, and is a different payload from `auto`.
            None,
        ] {
            roundtrip(
                ClientCommand::SetThinkingLevel {
                    session_id: SessionId::new("s1"),
                    level,
                },
                "set_thinking_level",
            );
        }
    }

    #[test]
    fn set_permission_profile_roundtrips() {
        roundtrip(
            ClientCommand::SetPermissionProfile {
                session_id: SessionId::new("s1"),
                mode: PermissionProfile::FullAccess,
                contract: None,
            },
            "set_permission_profile",
        );
    }

    #[test]
    fn query_observability_roundtrips() {
        roundtrip(
            ClientCommand::QueryObservability {
                session_id: SessionId::new("s1"),
                query_id: Some(CommandId::new("q1")),
                center_seq: Some(42),
                before: 10,
                after: 20,
            },
            "query_observability",
        );
    }

    #[test]
    fn query_observability_decodes_protocol_1_5_without_query_id() {
        let cmd: ClientCommand = serde_json::from_str(
            r#"{"type":"query_observability","session_id":"s1","before":0,"after":80}"#,
        )
        .expect("1.5 query_observability must decode on a current client");
        match cmd {
            ClientCommand::QueryObservability {
                session_id,
                query_id,
                center_seq,
                before,
                after,
            } => {
                assert_eq!(session_id.as_str(), "s1");
                assert_eq!(query_id, None);
                assert_eq!(center_seq, None);
                assert_eq!(before, 0);
                assert_eq!(after, 80);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn query_usage_roundtrips_and_keeps_its_correlation_id() {
        roundtrip(
            ClientCommand::QueryUsage {
                session_id: SessionId::new("s1"),
                query_id: Some(CommandId::new("q1")),
                scope: crate::UiUsageScope::Last7Days,
                utc_offset_minutes: -480,
            },
            "query_usage",
        );
        // A 1.5-era peer omits the id; a current client must then treat the
        // answer as unowned rather than as its own.
        let json = serde_json::to_string(&ClientCommand::QueryUsage {
            session_id: SessionId::new("s1"),
            query_id: None,
            scope: crate::UiUsageScope::Session,
            utc_offset_minutes: 0,
        })
        .unwrap();
        assert!(!json.contains("query_id"), "{json}");
        let decoded: ClientCommand = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            ClientCommand::QueryUsage { query_id: None, .. }
        ));
    }

    #[test]
    fn query_observability_omits_absent_query_id_on_the_wire() {
        let json = serde_json::to_string(&ClientCommand::QueryObservability {
            session_id: SessionId::new("s1"),
            query_id: None,
            center_seq: None,
            before: 0,
            after: 80,
        })
        .unwrap();
        assert!(
            !json.contains("query_id"),
            "legacy-shaped query must not emit query_id: {json}"
        );
    }

    #[test]
    fn request_diff_roundtrips() {
        roundtrip(
            ClientCommand::RequestDiff {
                session_id: SessionId::new("s1"),
                query_id: Some(CommandId::new("q1")),
            },
            "request_diff",
        );
    }

    #[test]
    fn compact_context_roundtrips() {
        roundtrip(
            ClientCommand::CompactContext {
                session_id: SessionId::new("s1"),
            },
            "compact_context",
        );
    }

    #[test]
    fn clear_conversation_roundtrips() {
        roundtrip(
            ClientCommand::ClearConversation {
                session_id: SessionId::new("s1"),
            },
            "clear_conversation",
        );
    }

    #[test]
    fn request_session_list_roundtrips() {
        roundtrip(ClientCommand::RequestSessionList, "request_session_list");
        roundtrip(
            ClientCommand::RequestSessionListFor {
                requester_session_id: SessionId::new("s1"),
            },
            "request_session_list_for",
        );
    }

    #[test]
    fn open_session_roundtrips() {
        roundtrip(
            ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            },
            "open_session",
        );
        roundtrip(
            ClientCommand::OpenSessionFor {
                requester_session_id: SessionId::new("s1"),
                session_id: SessionId::new("s2"),
            },
            "open_session_for",
        );
    }

    #[test]
    fn delete_session_roundtrips() {
        roundtrip(
            ClientCommand::DeleteSession {
                session_id: SessionId::new("s1"),
            },
            "delete_session",
        );
        roundtrip(
            ClientCommand::DeleteSessionFor {
                requester_session_id: SessionId::new("s1"),
                session_id: SessionId::new("s2"),
            },
            "delete_session_for",
        );
    }

    #[test]
    fn restore_checkpoint_roundtrips() {
        roundtrip(
            ClientCommand::RestoreCheckpoint {
                session_id: SessionId::new("s1"),
                checkpoint_id: CheckpointId::new("chk-1"),
            },
            "restore_checkpoint",
        );
    }

    #[test]
    fn review_commands_roundtrip_through_serde() {
        roundtrip(
            ClientCommand::RunReview {
                session_id: SessionId::new("s1"),
                focus: "检查支付模块的安全边界".into(),
                scope: crate::UiReviewScope::Workspace,
                model: None,
            },
            "run_review",
        );
        roundtrip(
            ClientCommand::CancelReview {
                session_id: SessionId::new("s1"),
                review_id: "review-1".into(),
            },
            "cancel_review",
        );
        roundtrip(
            ClientCommand::QueryReviewReport {
                session_id: SessionId::new("s1"),
                review_id: "review-1".into(),
                query_id: Some(CommandId::new("q1")),
            },
            "query_review_report",
        );
        roundtrip(
            ClientCommand::ListReviews {
                session_id: SessionId::new("s1"),
                query_id: None,
            },
            "list_reviews",
        );
    }

    #[test]
    fn quit_roundtrips() {
        roundtrip(ClientCommand::Quit, "quit");
    }

    #[test]
    fn btw_roundtrips() {
        roundtrip(
            ClientCommand::Btw {
                session_id: SessionId::new("s1"),
                question: "这个函数做什么？".to_string(),
            },
            "btw",
        );
    }

    #[test]
    fn cancel_btw_roundtrips() {
        roundtrip(
            ClientCommand::CancelBtw {
                session_id: SessionId::new("s1"),
            },
            "cancel_btw",
        );
    }
}
