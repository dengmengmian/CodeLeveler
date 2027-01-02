//! Background process tasks (TL-4/5): spawn, get, wait, kill with log caps.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use leveler_coding_grants::{Capability, GrantScope, ResourceIdentity};
use leveler_core::{BootId, BootLiveness, BootLivenessProbe, GoalId};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::sync::{Mutex, Notify, broadcast};
use tokio_util::sync::CancellationToken;

use crate::command::{
    CommandRunner, ManagedProcess, OutputChunk, OutputStream, ProcessHandoff, ProcessIdentity,
    ProcessRequest,
};
use crate::encoding::OutputDecoder;
use crate::snapshot::SnapshotId;

/// Pre-spawn workspace snapshot and write authority, used to settle a
/// background task when its process exits.
///
/// The allowlist travels with the baseline rather than being read at
/// settlement time because the authority a task runs under is the one it was
/// spawned with. A background process outlives the round that started it, so
/// there is no later scope to consult.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MutationBaseline {
    pub snapshot: SnapshotId,
    pub workspace_root: PathBuf,
    /// Namespace admitted at spawn, retained through process-group settlement.
    pub write_scope: crate::WriteScope,
}

/// What the runtime found when the task's process exited.
///
/// Produced exactly once per task, by the reaper, without any tool call. A
/// waiter reads it; it never computes it (`docs/ARCHITECTURE.md` §18.3 H).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackgroundSettlement {
    /// Workspace-relative paths changed in this task's admitted namespace.
    pub modified: Vec<String>,
    /// An execution invariant failure, when one was mechanically observed.
    pub violation: Option<String>,
    /// Why the change set is unknown, when the workspace could not be diffed.
    pub note: Option<String>,
    /// A full-workspace recovery snapshot, absent for scoped accounting trees.
    pub snapshot: Option<SnapshotId>,
}

/// Another owner is already committing this task's settlement.
///
/// The durable record is intact and the reservation is retained; a read path
/// must not turn a concurrent-but-correct reconcile into a failed observation.
/// The next read retries, and the reconciler that owns the lock finishes the
/// one-time commit. This is the read side of the journal's "retryable" contract.
fn reconciliation_in_progress(error: &str) -> bool {
    error.contains("semantic reconciliation busy")
}

/// Whether recovery now has proof that an archived workload is over.
///
/// A terminal status alone is not proof. An `Unknown` record whose host is gone
/// keeps the presence it recorded; a fresh read-only probe may upgrade that
/// answer to `Gone`, but nothing weaker. The status stays `Unknown`: what is
/// proven is that no process is left, not how it exited.
fn exit_is_proven(task: &crate::execution_host::HostedTask) -> bool {
    task.settlement_proven()
        || (task.snapshot.status == BackgroundTaskStatus::Unknown
            && task.loss.is_some()
            && task.observed_process_presence() == crate::execution_host::ProcessPresence::Gone)
}

const MAX_CONCURRENT: usize = 4;
const MAX_LOG_BYTES: usize = 256 * 1024;
/// Completed task records kept for later `get`/`wait` calls. Pruning happens
/// when a new task is spawned, so a waiter cannot lose the task that just woke
/// it. At most `MAX_CONCURRENT` newly terminal records can temporarily sit
/// above this bound before the next spawn.
const MAX_RETAINED_TERMINAL_TASKS: usize = 64;

/// How often the post-reap watcher probes whether the task's process group is
/// gone. Low frequency on purpose: an owned dev server can run for hours, and
/// this is a single `signal(0)` probe, not a process scan.
const GROUP_WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
/// How long the terminal fact waits for every group member to disappear after
/// the workload has been killed. A zombie that nobody reaps cannot mutate, so
/// it must not hold the durable terminal fact forever.
const GROUP_TERMINAL_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// A failed inventory observation cannot authorize retirement.
const UPDATE_BLOCKER_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the reaper lets the output pumps flush after the process group is
/// confirmed gone, before it finishes the task anyway. Bounded on purpose: an
/// fd inherited by a process outside the group must not extend the task.
const LOG_DRAIN_GRACE: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BackgroundTaskStatus {
    Running,
    /// Kill requested; process has been signaled but has not reaped yet.
    Killing,
    Exited,
    Killed,
    /// The runtime lost the ability to observe the process (for example an
    /// adopted driver task panicked). Never report this as a natural exit.
    Unknown,
}

/// The outcome of one background task as a lifecycle observation reports it.
///
/// Kept separate from a tool result's `is_error`, which says whether the tool
/// operation itself failed. A stopped task, a failed task, and a task whose
/// state could not be proven are distinct facts; none of them may be collapsed
/// into "the wait failed", and none may be reported as success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskOutcome {
    /// The task is still alive (running or being stopped).
    Running,
    /// The process exited cleanly with status 0 and no rejected mutation.
    Completed,
    /// The process exited non-zero, exited without a code, or its settlement
    /// rejected the recorded mutation.
    Failed,
    /// The task was stopped (killed) rather than finishing on its own.
    Stopped,
    /// The runtime could not establish the task's state.
    Unknown,
}

impl BackgroundTaskOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        }
    }
}

/// How long the runtime retains ownership of a background process.
///
/// Every lifetime retains its creating session. Goal work belongs to the
/// admitting runtime even when supervised by the Execution Host. Runtime,
/// Session and Persistent services can outlive the generation that launched them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BackgroundTaskLifetime {
    /// Default: stop the process when the creating goal reaches a terminal state.
    Goal,
    /// Keep the process until it exits or is explicitly stopped. Intended for
    /// user-requested dev servers and watchers. Owned by the independent
    /// Execution Host, so it survives a runtime generation handover intact.
    Runtime,
    /// Hosted work recoverable across runtime replacement; session deletion stops it.
    Session,
    /// Explicitly requested service, owned by the independent Execution Host.
    Persistent,
}

/// Wire name of a lifetime, as it appears in tool results and events.
impl BackgroundTaskLifetime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Runtime => "runtime",
            Self::Session => "session",
            Self::Persistent => "persistent",
        }
    }

    /// What ends this task's process, as one phrase for a model and a user.
    ///
    /// The same sentence appears when the task starts and when it is observed,
    /// so a caller that has to decide "will this service still be running when
    /// I report back" never has to derive the answer from a lifetime name.
    pub fn stop_condition(self) -> &'static str {
        match self {
            Self::Goal => "the current goal finishes",
            Self::Runtime => "the independent Execution Host shuts down",
            Self::Session => "the session is deleted",
            Self::Persistent => "it is stopped explicitly",
        }
    }
}

impl BackgroundTaskStatus {
    fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Killing)
    }

    /// A status this task cannot leave. Terminal records are retained for
    /// later reads; nothing in the lifecycle reopens them.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Exited | Self::Killed | Self::Unknown)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackgroundTaskSnapshot {
    pub id: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub status: BackgroundTaskStatus,
    pub exit_code: Option<i32>,
    pub log: String,
    pub duration_ms: u64,
    /// The process-group leader's OS pid, captured at spawn and retained for
    /// the task's whole record. A mechanical fact for a detail view; it carries
    /// no authority — stopping a task still goes through this registry, never a
    /// raw signal. `None` only for a task that never reached a process.
    #[serde(default)]
    pub pid: Option<u32>,
    /// The session that owns this task, when known. Session-owned tasks can be
    /// stopped by their owner through the runtime; daemon-scoped tasks have no
    /// owner and are not addressable by a client session.
    pub owner_scope: Option<String>,
    /// Goal that admitted this process, if it was started during goal work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<GoalId>,
    /// Starting tool call, captured with the process fact so later registry
    /// eviction cannot remove its attribution from an already emitted event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_call_id: Option<String>,
    /// True when the retained log dropped earlier bytes. The marker is also in
    /// the log; this is the machine-readable form for projections.
    #[serde(default)]
    pub log_truncated: bool,
    /// Readiness observed for a task that is still running, when a caller
    /// waited for a real signal in the task's own output.
    ///
    /// This is an OBSERVATION, not a health verdict: it records the line that
    /// matched and when, and never turns a live process into a finished one.
    /// `None` means no readiness signal has been observed — not "not ready".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<TaskReadiness>,
    /// How long the task's own output has been silent, in milliseconds.
    ///
    /// A wait that expires has to say whether it saw anything. Without this a
    /// caller cannot tell "the command is working silently" from "nothing has
    /// happened in ten minutes", and those two need opposite decisions.
    #[serde(default)]
    pub silent_ms: u64,
    /// The cleanup boundary this task was spawned with, so an observer can see
    /// that completing the goal will stop it without re-reading the spawn call.
    #[serde(default = "default_lifetime")]
    pub lifetime: BackgroundTaskLifetime,
    /// How many `until: exit` waits on this task have already expired without
    /// the task reaching a terminal status. A repeat is a fact the waiter must
    /// see: an identical probe that changed nothing is not new information.
    #[serde(default)]
    pub expired_exit_waits: u32,
    /// Total bytes this task has produced on its own streams. `0` with a
    /// running status means the command has not written anything at all — a
    /// fact a caller cannot infer from an empty log delta alone.
    #[serde(default)]
    pub output_bytes: u64,
    /// Platform start token captured from the OS at spawn.
    ///
    /// A PID is reused; this token is what lets a later runtime tell the same
    /// process from an unrelated one. Windows uses the process creation time
    /// (`windows:<FILETIME>`); macOS/Linux use their own kernel start token.
    /// `None` means the read failed, never that the pid is an identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_identity: Option<String>,
    /// The signal that terminated the process, when the OS reported one.
    ///
    /// A signal-terminated child has no exit code, so this is the only honest
    /// termination fact. `None` with a terminal status means the process exited
    /// normally or the platform did not report a signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
}

fn default_lifetime() -> BackgroundTaskLifetime {
    BackgroundTaskLifetime::Goal
}

/// Why the registry keeps each task's starting call id.
///
/// A terminal task must be attributable to the call — and therefore the goal
/// window — that asked for the work. The call's name, arguments and model step
/// live in the durable engine event log under that id, so this registry stores
/// the link only: one fact, one owner.
/// Evidence that a still-running task announced its own readiness.
///
/// Produced only by a caller that observed the task's output matching a
/// pattern it chose; the registry stores it so every projection reads the same
/// fact instead of re-deriving it from the command line.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TaskReadiness {
    /// The output line that matched. Bounded, single line, control-free.
    pub evidence: String,
    /// Milliseconds from process start to the observation.
    pub elapsed_ms: u64,
}

impl BackgroundTaskSnapshot {
    /// The direct child has exited non-zero while this task is still running.
    /// The exit is the command's result; leftover group members keep the task
    /// stoppable and are not a reason to keep waiting.
    pub fn command_already_failed(&self) -> bool {
        self.status == BackgroundTaskStatus::Running && self.exit_code.is_some_and(|code| code != 0)
    }
}

/// One atomic observation of status and a bounded slice of retained output.
/// `snapshot.log` is the delta, not a second copy of the full task log.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackgroundTaskObservation {
    pub snapshot: BackgroundTaskSnapshot,
    /// Terminal truth is retained even after its mutation report is delivered.
    pub settlement: Option<BackgroundSettlement>,
    pub dropped_bytes: u64,
    pub next_cursor: u64,
    pub log_remaining: bool,
}

/// The runtime-stamped origin of a tool process.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BackgroundTaskOrigin {
    pub call_id: Option<String>,
    pub goal_id: Option<GoalId>,
}

/// Metadata for adopting an already-running foreground process.
///
/// The process itself arrives in a [`ProcessHandoff`]; this is only the
/// identity and accounting the registry needs to publish the same task
/// lifecycle it would have published for a background spawn.
#[derive(Clone)]
pub struct AdoptedTaskSpec {
    pub owner_scope: Option<String>,
    pub goal_id: Option<GoalId>,
    pub writer_scope: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub write_scope: crate::WriteScope,
    pub lifetime: BackgroundTaskLifetime,
    /// The tool call that started the foreground run this task takes over, when
    /// it came from one. Carried so the eventual terminal fact can be
    /// attributed to that call.
    pub origin_call_id: Option<String>,
    /// The foreground process start, not the adoption time: duration is the
    /// whole execution, as the user saw it.
    pub started: Instant,
    /// The caller's own execution deadline, measured from [`Self::started`].
    ///
    /// `None` is the ordinary case for a process that left the foreground: the
    /// calling tool's wait budget is NOT a process lifetime, so adoption must
    /// not inherit one. The task then lives under its [`Self::lifetime`] until
    /// it exits, the owner stops it, or that lifecycle ends. `Some` is a
    /// deadline the caller stated (`timeout_seconds`); it follows the execution
    /// into the registry and is never extended by the transfer.
    pub deadline: Option<Duration>,
    /// Output already streamed before the handoff. It stays visible in the
    /// background task's log; it is never replayed as a new chunk.
    pub initial_output: String,
    /// A session-owned observer for live chunks (the user-shell transcript).
    /// It receives the same chunks the registry records, once per chunk.
    pub observer: Option<Arc<dyn Fn(OutputStream, &str) + Send + Sync>>,
    /// Runs with the committed task id after the registry owns the process
    /// and before its reaper can publish a terminal event. The originating
    /// view uses this to establish the execution↔task link first, so no
    /// terminal fact can overtake the transfer in that view.
    pub on_adopted: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// Pre-command snapshot captured by the foreground owner. `None` for a
    /// user shell, which does not attribute workspace writes. The reaper
    /// settles it once, after the process group is gone.
    pub mutation_baseline: Option<MutationBaseline>,
}

/// A refused adoption. The caller still owns the running process and its
/// output stream, so it can resume the foreground lifecycle unchanged.
pub struct AdoptError {
    pub error: String,
    pub handoff: ProcessHandoff,
    pub chunks: tokio::sync::mpsc::Receiver<OutputChunk>,
}

/// Registry-owned lifecycle facts for UI/runtime projections.
#[derive(Debug, Clone)]
pub enum BackgroundTaskEvent {
    Started {
        owner_scope: Option<String>,
        task: BackgroundTaskSnapshot,
    },
    /// A stream-tagged chunk of the task's stdout/stderr, after sanitization
    /// and the registry's own log cap. Live output for a detail view; the
    /// final snapshot on [`Self::Exited`] stays authoritative.
    Output {
        owner_scope: Option<String>,
        task_id: String,
        chunk: String,
    },
    /// A caller observed the still-running task's own output signalling
    /// readiness. The process keeps running; this is not an exit.
    Ready {
        owner_scope: Option<String>,
        task_id: String,
        evidence: String,
        elapsed_ms: u64,
    },
    Exited {
        owner_scope: Option<String>,
        task: BackgroundTaskSnapshot,
    },
}

#[derive(Debug, Clone, Copy)]
enum BackgroundOutputStream {
    Stdout,
    Stderr,
}

impl BackgroundOutputStream {
    fn label(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

/// Tracks live process identities for kill-on-drop of the registry handle.
///
/// Strong refs live only on [`BackgroundTaskRegistry`] (and its `Clone`s).
/// Reapers hold a [`std::sync::Weak`] and upgrade only to `remove` on exit —
/// so session/registry drop drops this while wait reapers still hold the task
/// map, and `Drop` reaps remaining Running processes (design §2.4).
#[derive(Default)]
struct KillOnDrop {
    live: std::sync::Mutex<HashMap<String, ProcessIdentity>>,
}

impl KillOnDrop {
    fn insert(&self, id: String, identity: ProcessIdentity) {
        if let Ok(mut map) = self.live.lock() {
            map.insert(id, identity);
        }
    }

    fn remove(&self, id: &str) {
        if let Ok(mut map) = self.live.lock() {
            map.remove(id);
        }
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Ok(map) = self.live.get_mut() {
            for identity in map.values() {
                identity.kill_tree();
            }
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TerminalObservation {
    pub snapshot: BackgroundTaskSnapshot,
    pub cols: u16,
    pub rows: u16,
    pub output_start: u64,
    pub output_end: u64,
    pub next_cursor: u64,
    pub data: Vec<u8>,
    pub truncated: bool,
    #[serde(default)]
    pub output_error: Option<String>,
}

#[cfg(unix)]
struct TerminalIo {
    master: Arc<crate::pty::PtyMaster>,
    size: crate::command::PtySize,
    bytes: std::collections::VecDeque<u8>,
    end: u64,
    output_error: Option<String>,
}

/// Windows terminal state: bytes come from the ConPTY driver's output pump;
/// input and resize travel to that driver over `TaskInner::terminal_input`.
#[cfg(windows)]
struct TerminalIo {
    size: crate::command::PtySize,
    bytes: std::collections::VecDeque<u8>,
    end: u64,
    output_error: Option<String>,
}

struct TaskInner {
    #[cfg(any(unix, windows))]
    terminal: Option<TerminalIo>,
    #[cfg(windows)]
    terminal_input: Option<tokio::sync::mpsc::Sender<crate::command::PtyInput>>,
    id: String,
    /// Which session started this task, when known. Daemon-scoped tasks have
    /// no owner. Session-owned task cleanup follows `lifetime`; runtime shutdown
    /// reaps every remaining task regardless of lifetime (R004 F7).
    owner_scope: Option<String>,
    origin: BackgroundTaskOrigin,
    writer_scope: String,
    write_scope: crate::WriteScope,
    lifetime: BackgroundTaskLifetime,
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    status: BackgroundTaskStatus,
    exit_code: Option<i32>,
    /// The signal reported by the OS for the direct child, when it did not exit
    /// normally. Retained beside the exit code so a signal death is never
    /// reported as a code-less success.
    signal: Option<i32>,
    /// Platform start token read while the child was freshly spawned. It is the
    /// only durable identity a later runtime may compare against; the pid alone
    /// is never identity.
    start_identity: Option<String>,
    /// The process-group leader's OS pid, recorded at spawn and kept after the
    /// identity is dropped so a finished task's detail can still name it.
    pid: Option<u32>,
    log: String,
    /// Absolute byte position in the sanitized output stream. The retained
    /// log may be truncated, so a plain index into `log` is not a cursor.
    log_end: u64,
    log_prefix_len: usize,
    default_log_cursor: u64,
    started: Instant,
    finished: Option<Instant>,
    /// When the task's own output last grew. Set at spawn so "silent since"
    /// is measured from the process start, not from an arbitrary observation.
    last_output: Instant,
    /// Expiries of `until: exit` waits on this task that saw no terminal
    /// status. Counted here so the fact survives the tool call that observed it.
    expired_exit_waits: u32,
    child: Option<ManagedProcess>,
    identity: Option<ProcessIdentity>,
    done: Arc<Notify>,
    changed: Arc<Notify>,
    /// For a process adopted from a foreground owner: the token that stops the
    /// same driver. `child` still owns the process handle and the reaper.
    adopted_cancel: Option<CancellationToken>,
    process_done: bool,
    log_pumps_remaining: u8,
    /// The process group this task owns has been confirmed gone, so any log
    /// pump still open is an fd held outside our tree and must not keep the
    /// task Running. Set by the post-reap group watcher.
    group_reaped: bool,
    /// Consumed by the reaper when the process exits, so the diff and any
    /// accounting runs exactly once and without waiting for a tool call.
    mutation_baseline: Option<MutationBaseline>,
    /// What the reaper found. Read by a waiter; never produced by one.
    settlement: Option<BackgroundSettlement>,
    settlement_reported: bool,
    /// Keeps the private scratch, its OS lease and (on Windows) the write-root
    /// labels alive until the child and log pumps finish — so a backgrounded
    /// command holds its whole confinement for its whole life.
    /// [`finalize_if_drained`] drops it at that point.
    sandbox_scratch: Option<crate::command::SandboxScratch>,
}

/// Structured terminal operation failure: a stable machine code plus the
/// diagnostic text. Clients branch on [`Self::code`], never on prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalError {
    code: &'static str,
    message: String,
}

impl TerminalError {
    pub fn coded(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn code(&self) -> &'static str {
        self.code
    }
}
impl std::fmt::Display for TerminalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TerminalError {}
impl From<String> for TerminalError {
    fn from(message: String) -> Self {
        Self::coded("terminal_failed", message)
    }
}
impl From<&str> for TerminalError {
    fn from(message: &str) -> Self {
        Self::coded("terminal_failed", message)
    }
}
impl From<TerminalError> for String {
    fn from(error: TerminalError) -> Self {
        error.message
    }
}

/// Only the runtime constructs these from a frozen call. The Execution Host
/// compares any one-shot binding with its own live task at the signal boundary.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum StopAuthority {
    #[default]
    Direct,
    BackgroundOnly,
    Once(ResourceIdentity),
}

impl TaskInner {
    fn is_user_terminal(&self) -> bool {
        // Only direct user execution attaches an interactive PTY. Neither a
        // session lifetime nor a particular shell executable implies one.
        #[cfg(any(unix, windows))]
        return self.terminal.is_some();
        #[cfg(not(any(unix, windows)))]
        false
    }
}

/// Process-backed background task registry shared via [`Arc`] on tool context.
#[derive(Clone)]
pub struct BackgroundTaskRegistry {
    instance_identity: Arc<str>,
    stable_task_ids: bool,
    inner: Arc<Mutex<RegistryState>>,
    /// Spawn reservations live outside the async mutex so dropping a
    /// cancelled spawn future can release its slot synchronously.
    pending_spawns: Arc<AtomicUsize>,
    #[cfg(test)]
    spawn_registration_hook: Arc<std::sync::Mutex<Option<Arc<SpawnRegistrationHook>>>>,
    /// The one spawn path, shared with foreground execution (PR 4).
    runner: CommandRunner,
    lifecycle_events: broadcast::Sender<BackgroundTaskEvent>,
    /// Dropped when the last registry handle is dropped (session end).
    kill_on_drop: Arc<KillOnDrop>,
    execution_host: Option<crate::execution_host::ExecutionHostConfig>,
    /// Set once when the independent supervisor cannot be reached. Goal-lifetime
    /// work may still run, but it must run locally: a supervisor that is not
    /// there cannot be the owner of a durable result.
    supervisor_unavailable: Arc<std::sync::atomic::AtomicBool>,
    retain_process_facts: bool,
    hosted_monitors: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// Cached session scopes read from the Execution Host archive. Reading the
    /// archive is synchronous; request composition must not do it on every
    /// model round. Two seconds is far shorter than a turn's edit/observe
    /// cycle, and a task spawned by this generation is tracked in
    /// `hosted_monitors` before this cache is consulted.
    hosted_scope_cache:
        Arc<std::sync::Mutex<Option<(std::time::Instant, std::collections::HashSet<String>)>>>,
    /// Goal spawn requests issued by this registry without a definitive reply.
    /// A durable active intent for one of these IDs is work this boot still owes.
    uncertain_goal_spawns: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// The runtime generation this registry belongs to. Startup reconciliation
    /// uses it to prove whether the generation that admitted a hosted goal
    /// task still exists. Unbound (tests, standalone helpers) disables
    /// owner-loss convergence rather than guessing.
    runtime_boot: Arc<std::sync::Mutex<Option<RuntimeBootBinding>>>,
}

#[derive(Clone)]
struct RuntimeBootBinding {
    boot: BootId,
    probe: Arc<dyn BootLivenessProbe>,
}

/// The one settlement gate for a hosted task's write reservation.
///
/// A terminal status does not prove the workload stopped. Only the host's own
/// exit fact (`Exited`/`Killed`) or recovery's `Gone` evidence authorizes the
/// one-time diff; an `Unknown` record whose process may still exist — including
/// the same fact re-observed after a replacement host starts — keeps the
/// reservation. A recovery-proven exit settles with the loss note attached.
///
/// This is a free function rather than a method so the runtime's hosted monitor
/// can apply the same gate without retaining the registry (and its KillOnDrop)
/// for the life of a remote monitor.
/// Settle a task whose host record proves the exit, using the ownership facts
/// the record still carries.
///
/// The archive can outlive the journal (a recreated state root, or a task
/// admitted by an older build). A proven exit still authorizes settling, but
/// only with the change set stated as unknown — never a fabricated empty
/// baseline. A corrupt record remains an error and keeps its reservation.
async fn settle_proven_hosted_task(
    config: &crate::execution_host::ExecutionHostConfig,
    task: &crate::execution_host::HostedTask,
) -> Result<BackgroundSettlement, String> {
    let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())?;
    let loss_note = task
        .loss
        .as_ref()
        .map(|_| crate::host_settlement::LOST_EXIT_NOTE);
    journal
        .reconcile_recovered(&task.snapshot.id, &recovered_admission(task), loss_note)
        .await
}

/// The ownership facts an archived task still carries, in the form recovery
/// uses when the semantic journal has no record for it.
fn recovered_admission(
    task: &crate::execution_host::HostedTask,
) -> crate::host_settlement::RecoveredAdmission {
    crate::host_settlement::RecoveredAdmission {
        owner: task.snapshot.owner_scope.clone().unwrap_or_default(),
        writer: task.writer_scope.clone(),
        origin: BackgroundTaskOrigin {
            call_id: task.snapshot.origin_call_id.clone(),
            goal_id: task.snapshot.goal_id.clone(),
        },
        write_scope: task.write_scope.clone(),
    }
}

async fn settle_proven_hosted_record(
    config: &crate::execution_host::ExecutionHostConfig,
    task_id: &str,
) -> Result<Option<BackgroundSettlement>, String> {
    let records = crate::execution_host::HostRecords::read(&config.state_dir)?;
    let Some(record) = records.task(task_id) else {
        return Ok(None);
    };
    if !record.settlement_proven() {
        return Ok(None);
    }
    Ok(Some(settle_proven_hosted_task(config, record).await?))
}

impl Default for BackgroundTaskRegistry {
    fn default() -> Self {
        Self::with_environment(Arc::new(leveler_core::environment().clone()))
    }
}

#[derive(Default)]
struct RegistryState {
    next: u64,
    tasks: HashMap<String, TaskInner>,
    /// Observed readiness, keyed by task id. Kept beside the task records
    /// because a host-owned task's record lives in the Execution Host while
    /// its readiness is observed by this runtime.
    readiness: HashMap<String, TaskReadiness>,
}

impl RegistryState {
    /// Attach observed readiness to one snapshot. The readiness map is the
    /// single source; no projection reconstructs it from the command line.
    fn attach_readiness(&self, snap: &mut BackgroundTaskSnapshot) {
        if let Some(ready) = self.readiness.get(&snap.id) {
            snap.ready = Some(ready.clone());
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct SpawnRegistrationHook {
    reached: Notify,
    release: Notify,
}

/// Cancellation-safe ownership of one reserved background slot and, once the
/// OS spawn succeeds, its not-yet-registered process.
///
/// There is deliberately no async work in `Drop`: a future cancelled while it
/// waits to re-enter the registry releases the capacity slot and kills the
/// process tree immediately, so no child can escape the registry boundary.
struct SpawnReservation {
    pending_spawns: Arc<AtomicUsize>,
    process: Option<ManagedProcess>,
    committed: bool,
}

impl SpawnReservation {
    fn new(pending_spawns: Arc<AtomicUsize>) -> Self {
        Self {
            pending_spawns,
            process: None,
            committed: false,
        }
    }

    fn attach(&mut self, process: ManagedProcess) {
        self.process = Some(process);
    }

    fn process_mut(&mut self) -> &mut ManagedProcess {
        self.process
            .as_mut()
            .expect("spawned process must remain owned by its reservation")
    }

    fn take_process(&mut self) -> ManagedProcess {
        self.process
            .take()
            .expect("spawned process must be transferred into the registry")
    }

    fn commit(mut self) {
        self.committed = true;
        self.pending_spawns.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for SpawnReservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Some(mut process) = self.process.take() {
            process.identity().kill_tree();
            process.start_kill();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = process.wait().await;
                });
            }
        }
        self.pending_spawns.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Immutable set of process identities detached before a terminal is
/// published and safe to settle afterwards.
pub struct BackgroundCleanupTicket {
    registry: BackgroundTaskRegistry,
    ids: Vec<String>,
}

impl BackgroundCleanupTicket {
    /// Signal every process captured by this ticket. Processes admitted later
    /// under the same scope are not part of the ticket and remain untouched.
    pub async fn settle(self) -> usize {
        let mut reaped = 0;
        for id in self.ids {
            if self.registry.kill(&id).await.is_ok() {
                reaped += 1;
            }
        }
        reaped
    }

    /// Whether the ticket captured no active process.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

impl BackgroundTaskRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_environment(environment: Arc<leveler_core::EnvSnapshot>) -> Self {
        let (lifecycle_events, _) = broadcast::channel(256);
        Self {
            instance_identity: Arc::from(leveler_core::new_uuid_string()),
            stable_task_ids: false,
            inner: Arc::new(Mutex::new(RegistryState::default())),
            pending_spawns: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            spawn_registration_hook: Arc::new(std::sync::Mutex::new(None)),
            kill_on_drop: Arc::new(KillOnDrop::default()),
            execution_host: None,
            supervisor_unavailable: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            retain_process_facts: false,
            hosted_monitors: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            hosted_scope_cache: Arc::new(std::sync::Mutex::new(None)),
            uncertain_goal_spawns: Arc::new(
                std::sync::Mutex::new(std::collections::HashSet::new()),
            ),
            runtime_boot: Arc::new(std::sync::Mutex::new(None)),
            runner: CommandRunner::with_environment(environment).without_parent_death_signal(),
            lifecycle_events,
        }
    }

    /// Use globally unique task identities when facts outlive this registry.
    pub fn with_stable_task_ids(mut self) -> Self {
        self.stable_task_ids = true;
        self
    }

    fn next_local_task_id(&self, state: &mut RegistryState) -> String {
        state.next += 1;
        if self.stable_task_ids {
            format!("bg-{}-{}", self.instance_identity, state.next)
        } else {
            format!("bg-{}", state.next)
        }
    }

    pub(crate) fn retain_process_facts(mut self) -> Self {
        self.retain_process_facts = true;
        self
    }
    pub(crate) async fn forget_terminal_fact(&self, id: &str) -> Result<(), String> {
        let mut st = self.inner.lock().await;
        if st.tasks.get(id).is_some_and(|t| !t.status.is_terminal()) {
            return Err("cannot forget a live process fact".into());
        }
        st.tasks.remove(id);
        Ok(())
    }

    /// Configure independent ownership for explicitly hosted lifetimes.
    pub fn with_execution_host(
        mut self,
        config: crate::execution_host::ExecutionHostConfig,
    ) -> Self {
        self.execution_host = Some(config);
        self
    }

    /// Bind this registry to the runtime generation whose tools it serves.
    ///
    /// The boot id is written into every hosted spawn, and the probe is the
    /// only authority startup recovery consults before marking a goal task's
    /// owner lost. Binding is idempotent: a runtime has exactly one boot.
    pub fn bind_runtime_boot(&self, boot: BootId, probe: Arc<dyn BootLivenessProbe>) {
        *self
            .runtime_boot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(RuntimeBootBinding { boot, probe });
    }

    fn runtime_boot_binding(&self) -> Option<RuntimeBootBinding> {
        self.runtime_boot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn owner_boot_wire(&self) -> Option<String> {
        self.runtime_boot_binding()
            .map(|binding| binding.boot.as_str().to_string())
    }

    /// Durably record goal tasks whose admitting runtime generation is gone.
    ///
    /// Only `BootLiveness::Dead` authorizes the record: an alive owner keeps
    /// the task, and an unknowable one is left for a later probe rather than
    /// being called lost. The host keeps owning the process, so this pass
    /// never signals, replays or forgets it. Returns the ids marked in this
    /// pass; an already-marked record is left untouched, which is what makes
    /// repeated startups idempotent.
    async fn converge_owner_loss(
        &self,
        client: &crate::execution_host::ExecutionHostClient,
        tasks: &[crate::execution_host::HostedTask],
    ) -> Result<std::collections::HashSet<String>, String> {
        let mut lost = std::collections::HashSet::new();
        let Some(binding) = self.runtime_boot_binding() else {
            return Ok(lost);
        };
        for task in tasks {
            if !task.is_live()
                || task.lifetime != BackgroundTaskLifetime::Goal
                || task.owner_loss.is_some()
            {
                continue;
            }
            let Some(owner_boot) = task.owner_boot.as_deref() else {
                // A spawn from a client that predates attribution. The engine
                // can still tell the story from its own start fact, but the
                // host cannot be given a fact it has no field for.
                continue;
            };
            if owner_boot == binding.boot.as_str() {
                continue;
            }
            match binding.probe.liveness(&BootId::new(owner_boot)) {
                BootLiveness::Dead => {
                    if !client.supports(crate::execution_host::OWNER_LOSS_CAPABILITY) {
                        tracing::warn!(
                            task = %task.snapshot.id,
                            owner_boot,
                            "execution host cannot record owner loss; the task stays attributed to its dead generation only in the engine"
                        );
                        continue;
                    }
                    let owner = task
                        .snapshot
                        .owner_scope
                        .as_deref()
                        .ok_or("hosted goal task has no session owner")?;
                    client
                        .owner_lost(&task.snapshot.id, owner, owner_boot)
                        .await?;
                    tracing::warn!(
                        task = %task.snapshot.id,
                        owner_boot,
                        "goal background task lost its runtime generation; the host retained the process and its output"
                    );
                    lost.insert(task.snapshot.id.clone());
                }
                BootLiveness::Alive => {}
                BootLiveness::Unknown => {
                    tracing::warn!(
                        task = %task.snapshot.id,
                        owner_boot,
                        "cannot prove the owning runtime generation gone; task attribution retained"
                    );
                }
            }
        }
        Ok(lost)
    }

    fn journal(&self) -> Result<crate::host_settlement::SettlementJournal, String> {
        let config = self
            .execution_host
            .as_ref()
            .ok_or("persistent execution is not configured")?;
        crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
    }

    async fn host_client(&self) -> Result<crate::execution_host::ExecutionHostClient, String> {
        let config = self
            .execution_host
            .clone()
            .ok_or("persistent execution is not configured")?;
        crate::execution_host::ExecutionHostClient::connect(config).await
    }

    /// Settle one terminal hosted record, but only when its exit is proven.
    ///
    /// `Unknown` is terminal, not proof: a lost host that could still own the
    /// workload must keep its write reservation. Only the host's own exit fact
    /// or recovery's `Gone` evidence authorizes the one-time diff, and a
    /// recovery-proven exit carries the loss note instead of pretending it was
    /// observed at process exit.
    async fn settle_hosted_terminal(&self, task_id: &str) -> Result<bool, String> {
        let config = self
            .execution_host
            .as_ref()
            .ok_or("persistent execution is not configured")?;
        Ok(settle_proven_hosted_record(config, task_id)
            .await?
            .is_some())
    }

    /// Reconcile process facts without launching a new host.
    ///
    /// A terminal record is settled only when its exit is proven: either the
    /// host observed it, or recovery proved the process identity gone. A record
    /// whose workload may still exist keeps its write reservation and is never
    /// signalled or replayed. Unknown owner state remains an error. A converged
    /// lost host is returned so the caller can tell the user.
    pub async fn reconcile_hosted(&self) -> Result<Option<crate::HostRecovery>, String> {
        let Some(config) = &self.execution_host else {
            return Ok(None);
        };
        let probe = crate::execution_host::ExecutionHostClient::probe(config).await?;
        let Some(client) = probe.client else {
            let absent = self.reconcile_absent_host(config).await?;
            return Ok(absent.or(probe.recovery));
        };
        let tasks = client.list().await?;
        let owner_lost = self.converge_owner_loss(&client, &tasks).await?;
        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())?;
        for task in tasks {
            if task.is_live() {
                // A task whose admitting generation is gone is not this
                // runtime's work to adopt: monitoring it here would rewrite
                // its eventual result as this boot's event. The host keeps
                // draining it, and a later read still finds its output.
                if task.owner_loss.is_some() || owner_lost.contains(&task.snapshot.id) {
                    continue;
                }
                // A live workload must protect its namespace even when its
                // admission was lost. The recovered record carries no
                // baseline; only a proven exit settles it.
                if let Err(error) =
                    journal.admit_recovered(&task.snapshot.id, &recovered_admission(&task))
                {
                    tracing::warn!(
                        task = %task.snapshot.id,
                        %error,
                        "could not restore the live task's write reservation; write ownership stays fail-closed"
                    );
                }
                self.monitor_hosted(task.snapshot)?;
                continue;
            }
            if !exit_is_proven(&task) {
                // `Unknown` is not proof: the process may still exist. Keep
                // the reservation (creating it when the admission is gone)
                // and never signal, adopt or replay the workload.
                if let Err(error) =
                    journal.admit_recovered(&task.snapshot.id, &recovered_admission(&task))
                {
                    tracing::warn!(
                        task = %task.snapshot.id,
                        %error,
                        "could not restore the unresolved task's write reservation; write ownership stays fail-closed"
                    );
                }
                tracing::warn!(
                    task = %task.snapshot.id,
                    "this task has no proven exit (and its process may still exist); write reservation retained"
                );
                continue;
            }
            // One unreadable historical record must not close the runtime. The
            // record's reservation is retained (and write paths fail closed on
            // it), so continuing is safe; the failure is reported here.
            match settle_proven_hosted_task(config, &task).await {
                Ok(_) => {}
                Err(error) if reconciliation_in_progress(&error) => {
                    tracing::debug!(
                        task = %task.snapshot.id,
                        %error,
                        "another owner is committing this settlement during boot"
                    );
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        task = %task.snapshot.id,
                        %error,
                        "hosted task settlement is unresolved; write reservation retained"
                    );
                    continue;
                }
            }
            let Some(owner) = task.snapshot.owner_scope.as_deref() else {
                tracing::warn!(
                    task = %task.snapshot.id,
                    "the settled record has no owner; it stays in the host archive"
                );
                continue;
            };
            if let Err(error) = client.acknowledge(&task.snapshot.id, owner).await {
                tracing::warn!(
                    task = %task.snapshot.id,
                    %error,
                    "the settled record could not be acknowledged; the next pass retries"
                );
            }
        }
        Ok(None)
    }

    /// The host is gone. A reservation whose spawn the host never admitted owns
    /// no process: `intents.json` (persisted before any OS spawn) holds nothing
    /// outstanding and the archive has no fact for it, so releasing the write
    /// reservation loses nothing — while keeping it blocks every future start
    /// forever, since no host will ever report that task's exit.
    ///
    /// A reservation whose task the archive records as finished, with the
    /// process identity proven gone, is settled here: the diff is the same one
    /// the runtime would have run on the host's exit report, so no change set is
    /// lost. Everything else — an unresolved spawn intent, or a workload that
    /// may still exist — keeps its reservation. That reservation is scoped to the
    /// owning session, so it never blocks an unrelated session from starting, and
    /// this pass reports it instead of failing the whole runtime.
    async fn reconcile_absent_host(
        &self,
        config: &crate::execution_host::ExecutionHostConfig,
    ) -> Result<Option<crate::execution_host::HostRecovery>, String> {
        let journal = self.journal()?;
        let records = match crate::execution_host::HostRecords::read(&config.state_dir) {
            Ok(records) => records,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "the Execution Host archive is unreadable; write reservations retained"
                );
                return Ok(None);
            }
        };
        // Settlements this pass newly commits are the residue a client can
        // truthfully show. A reservation that already had a settlement is not
        // new work and must not keep re-reporting itself on every boot.
        let mut recovered = Vec::new();
        let mut unresolved = Vec::new();
        // The archive can outlive the journal. Apply the same matrix here that
        // the live-host path applies: settle a proven exit with the change set
        // unknown, and restore the reservation for a workload that may still
        // exist. Neither decision may depend on an admission file that can be
        // gone.
        for task in records.tasks() {
            if exit_is_proven(task) {
                let had_settlement = journal
                    .read(&task.snapshot.id)
                    .ok()
                    .and_then(|record| record.settlement)
                    .is_some();
                match settle_proven_hosted_task(config, task).await {
                    Ok(_) if !had_settlement => {
                        recovered.push(crate::execution_host::RecoveredTask {
                            task_id: task.snapshot.id.clone(),
                            program: task.snapshot.program.clone(),
                            args: task.snapshot.args.clone(),
                            previous: task.snapshot.status,
                            process: task.observed_process_presence(),
                        });
                    }
                    Ok(_) => {}
                    Err(error) if reconciliation_in_progress(&error) => {
                        tracing::debug!(
                            task = %task.snapshot.id,
                            %error,
                            "another owner is committing this settlement"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(
                            task = %task.snapshot.id,
                            %error,
                            "hosted task settlement is unresolved; write reservation retained"
                        );
                    }
                }
                continue;
            }
            if let Err(error) =
                journal.admit_recovered(&task.snapshot.id, &recovered_admission(task))
            {
                tracing::warn!(
                    task = %task.snapshot.id,
                    %error,
                    "could not restore the unresolved task's write reservation; write ownership stays fail-closed"
                );
            }
        }
        let pending = match journal.pending() {
            Ok(pending) => pending,
            Err(error) => {
                // An unreadable journal cannot authorize releasing anything.
                // Write paths already fail closed on it, so the runtime can
                // still start and report the diagnostic instead of refusing
                // every session forever.
                tracing::warn!(
                    %error,
                    "the semantic journal is unreadable; write reservations stay fail-closed"
                );
                return Ok((!recovered.is_empty()).then_some(
                    crate::execution_host::HostRecovery {
                        observed_at_ms: std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64,
                        tasks: recovered,
                        unresolved_intents: Vec::new(),
                    },
                ));
            }
        };
        if pending.is_empty() {
            return Ok(
                (!recovered.is_empty()).then_some(crate::execution_host::HostRecovery {
                    observed_at_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    tasks: recovered,
                    unresolved_intents: unresolved,
                }),
            );
        }
        for record in &pending {
            match records.task(&record.task_id) {
                None if records.has_active_intent(&record.task_id) => {
                    unresolved.push(record.task_id.clone());
                    tracing::warn!(
                        task = %record.task_id,
                        "this task's spawn may have been launched and was never recorded; write reservation retained"
                    );
                }
                None if records.has_unresolved_intent(&record.task_id) => {
                    unresolved.push(record.task_id.clone());
                    tracing::warn!(
                        task = %record.task_id,
                        "a spawn intent may have launched this task and was never proven; write reservation retained"
                    );
                }
                None => journal.abandon_prepared(&record.task_id)?,
                Some(task) if task.settlement_proven() => {
                    // A task whose exit the host reported settles as before; one
                    // whose exit recovery proved keeps the same diff with a note
                    // saying it was not observed at exit. Retrying a failed diff
                    // on the next start is the recovery path; the reservation
                    // stays valid until it commits.
                    let settled = if task.loss.is_some() {
                        journal.reconcile_lost(&record.task_id).await
                    } else {
                        journal.reconcile(&record.task_id).await
                    };
                    if let Err(error) = settled {
                        tracing::warn!(
                            task = %record.task_id,
                            %error,
                            "could not settle a finished hosted task; write reservation retained"
                        );
                    }
                }
                Some(task) => {
                    tracing::warn!(
                        task = %record.task_id,
                        process = ?task.loss.as_ref().map(|loss| loss.process),
                        "a lost host never proved this task's exit; write reservation retained"
                    );
                }
            }
        }
        Ok((!recovered.is_empty() || !unresolved.is_empty()).then_some(
            crate::execution_host::HostRecovery {
                observed_at_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64,
                tasks: recovered,
                unresolved_intents: unresolved,
            },
        ))
    }

    /// Read terminal local tool tasks for one owner without moving a log
    /// cursor, reconciling mutations, or making an execution-host request.
    pub async fn local_terminal_snapshots_for_scope(
        &self,
        scope: Option<&str>,
        is_pending: impl Fn(&str) -> bool + Send,
        limit: usize,
    ) -> Vec<BackgroundTaskSnapshot> {
        let state = self.inner.lock().await;
        let mut tasks: Vec<_> = state
            .tasks
            .values()
            .filter(|task| {
                task.owner_scope
                    .as_deref()
                    .is_some_and(|owner| scope.is_none_or(|scope| scope == owner))
                    && task.status.is_terminal()
                    && task.origin.call_id.is_some()
                    && is_pending(&task.id)
            })
            .collect();
        tasks.sort_by(|a, b| a.finished.cmp(&b.finished).then_with(|| a.id.cmp(&b.id)));
        tasks.into_iter().take(limit).map(snapshot).collect()
    }

    /// Terminal process facts retained by the Execution Host. Reading the
    /// atomic archive neither claims a process nor acknowledges its result.
    pub fn hosted_terminal_snapshots_for_scope(
        &self,
        scope: &str,
    ) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        let Some(config) = &self.execution_host else {
            return Ok(Vec::new());
        };
        let records = crate::execution_host::HostRecords::read(&config.state_dir)?;
        let mut tasks: Vec<_> = records
            .tasks()
            .iter()
            .filter(|task| {
                task.snapshot.status.is_terminal()
                    && task.snapshot.owner_scope.as_deref() == Some(scope)
            })
            .collect();
        tasks.sort_by(|a, b| {
            a.finished_at_ms
                .cmp(&b.finished_at_ms)
                .then_with(|| a.snapshot.id.cmp(&b.snapshot.id))
        });
        Ok(tasks
            .into_iter()
            .map(|task| task.snapshot.clone())
            .collect())
    }

    /// Live goal tasks whose admitting runtime generation is proven gone.
    ///
    /// The host's archive is the durable fact; this read claims nothing and
    /// signals nothing. The projection needs the record even when the engine
    /// never wrote a start row (a crash before the tool could report), so the
    /// task is reported Lost instead of silently disappearing.
    ///
    /// The reported duration ends when the loss was proven. Time the process
    /// spends afterwards has no runtime owner and must not keep extending the
    /// work's apparent lifetime.
    pub fn hosted_owner_lost_snapshots_for_scope(
        &self,
        scope: &str,
    ) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        let Some(config) = &self.execution_host else {
            return Ok(Vec::new());
        };
        let records = crate::execution_host::HostRecords::read(&config.state_dir)?;
        let mut tasks: Vec<_> = records
            .tasks()
            .iter()
            .filter(|task| {
                task.is_live()
                    && task.owner_loss.is_some()
                    && task.snapshot.owner_scope.as_deref() == Some(scope)
            })
            .collect();
        tasks.sort_by(|a, b| a.started_at_ms.cmp(&b.started_at_ms));
        Ok(tasks
            .into_iter()
            .map(|task| {
                let mut snapshot = task.snapshot.clone();
                if let Some(loss) = &task.owner_loss {
                    snapshot.duration_ms = loss.observed_at_ms.saturating_sub(task.started_at_ms);
                }
                snapshot
            })
            .collect())
    }

    pub async fn try_all_snapshots(&self) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        let mut snapshots = {
            let st = self.inner.lock().await;
            st.tasks
                .values()
                .map(|task| {
                    let mut snap = snapshot(task);
                    st.attach_readiness(&mut snap);
                    snap
                })
                .collect::<Vec<_>>()
        };
        if let Some(config) = &self.execution_host {
            let probe = crate::execution_host::ExecutionHostClient::probe(config).await?;
            if let Some(client) = probe.client {
                let tasks = client.list().await?;
                let owner_lost = self.converge_owner_loss(&client, &tasks).await?;
                for mut task in tasks {
                    // A live task whose admitting generation is gone is not
                    // live work of this runtime. Excluding it here is what
                    // lets the durable projection report Lost instead of a
                    // process that appears to belong to a healthy runtime.
                    if task.is_live()
                        && (task.owner_loss.is_some() || owner_lost.contains(&task.snapshot.id))
                    {
                        continue;
                    }
                    if task.settlement_proven() {
                        // A projection must stay answerable: an unreadable
                        // historical record keeps its reservation but does not
                        // fail the whole snapshot.
                        match settle_proven_hosted_task(config, &task).await {
                            Ok(_) => {
                                if let Some(owner) = task.snapshot.owner_scope.as_deref() {
                                    if let Err(error) =
                                        client.acknowledge(&task.snapshot.id, owner).await
                                    {
                                        tracing::warn!(
                                            task = %task.snapshot.id,
                                            %error,
                                            "the settled record could not be acknowledged; the next read retries"
                                        );
                                    }
                                } else {
                                    tracing::warn!(
                                        task = %task.snapshot.id,
                                        "the settled record has no owner; it stays in the host archive"
                                    );
                                }
                            }
                            Err(error) if reconciliation_in_progress(&error) => {
                                tracing::debug!(
                                    task = %task.snapshot.id,
                                    %error,
                                    "another owner is committing this settlement; reading the fact without acknowledging it"
                                );
                            }
                            Err(error) => {
                                tracing::warn!(
                                    task = %task.snapshot.id,
                                    %error,
                                    "hosted task settlement is unresolved; write reservation retained"
                                );
                            }
                        }
                    }
                    if task.snapshot.ready.is_none() {
                        task.snapshot.ready = self.readiness_of(&task.snapshot.id).await;
                    }
                    snapshots.push(task.snapshot);
                }
            } else {
                // Retained reservations are scoped to the session that admitted
                // them and never idle proof for this runtime: an unrelated
                // session must still be able to open its own state. An
                // unreadable journal is reported, not fatal; write ownership
                // still fails closed on it.
                match self.journal().and_then(|journal| journal.pending()) {
                    Ok(pending) => {
                        for record in pending {
                            tracing::warn!(
                                task = %record.task_id,
                                owner = %record.owner,
                                "write reservation retained after Execution Host loss"
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "the semantic journal is unreadable; write reservations stay fail-closed"
                        );
                    }
                }
            }
        }
        Ok(snapshots)
    }

    pub async fn try_active_snapshots_for_scope(
        &self,
        scope: &str,
    ) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        Ok(self
            .try_active_snapshots()
            .await?
            .into_iter()
            .filter(|t| t.owner_scope.as_deref() == Some(scope))
            .collect())
    }

    /// Active tasks this process already holds, across every session, WITHOUT
    /// calling the Execution Host.
    pub async fn local_active_snapshots(&self) -> Vec<BackgroundTaskSnapshot> {
        let st = self.inner.lock().await;
        st.tasks
            .values()
            .map(|task| {
                let mut snap = snapshot(task);
                st.attach_readiness(&mut snap);
                snap
            })
            .filter(|snap| snap.status.is_active())
            .collect()
    }

    /// Active tasks this process already holds, WITHOUT calling the Execution
    /// Host.
    ///
    /// A client projection must stay answerable while the host is slow or
    /// unreachable. Hosted tasks are still visible through the durable task
    /// records and the host's local archive; this only omits the live RPC
    /// refresh, which the background recovery performs.
    pub async fn local_active_snapshots_for_scope(
        &self,
        scope: &str,
    ) -> Vec<BackgroundTaskSnapshot> {
        let st = self.inner.lock().await;
        st.tasks
            .values()
            .filter(|task| task.owner_scope.as_deref() == Some(scope))
            .map(|task| {
                let mut snap = snapshot(task);
                st.attach_readiness(&mut snap);
                snap
            })
            .filter(|snap| snap.status.is_active())
            .collect()
    }

    pub async fn try_active_snapshots(&self) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        Ok(self
            .try_all_snapshots()
            .await?
            .into_iter()
            .filter(|t| t.status.is_active())
            .collect())
    }

    /// Ask this generation's Execution Host to reclaim itself when it holds no
    /// workload.
    ///
    /// The host owns the decision (`ShutdownIfIdle`): it refuses while a child
    /// process or an unresolved spawn intent exists, and the service keeps
    /// running through the replacement. Only a host with nothing left to own
    /// exits, and the next runtime re-spawns one on demand.
    pub async fn retire_execution_host_if_idle(&self) -> Result<(), String> {
        let Some(config) = &self.execution_host else {
            return Ok(());
        };
        let probe = crate::execution_host::ExecutionHostClient::probe(config).await?;
        let Some(client) = probe.client else {
            return Ok(());
        };
        client.shutdown_if_idle().await
    }

    /// Work that graceful Quit would end must finish before retirement.
    pub async fn try_update_blockers(&self) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        tokio::time::timeout(UPDATE_BLOCKER_TIMEOUT, self.observe_update_blockers())
            .await
            .map_err(|_| "timed out observing retirement background work".to_string())?
    }

    async fn observe_update_blockers(&self) -> Result<Vec<BackgroundTaskSnapshot>, String> {
        let mut blockers = Vec::new();
        if let Some(config) = &self.execution_host {
            // Keep observation independent from settlement and acknowledgement.
            // A failed RPC leaves the idle decision unknown.
            let probe = crate::execution_host::ExecutionHostClient::probe(config).await?;
            if let Some(client) = probe.client {
                let current_boot = self.owner_boot_wire();
                blockers.extend(
                    client
                        .list()
                        .await?
                        .into_iter()
                        .filter(|task| Self::quit_owns_hosted_task(task, current_boot.as_deref()))
                        .map(|task| task.snapshot),
                );
            }
            let mut uncertain = self.uncertain_goal_spawns.lock().unwrap();
            if !uncertain.is_empty() {
                let records = crate::execution_host::HostRecords::read(&config.state_dir)?;
                uncertain.retain(|id| records.has_active_intent(id));
                if !uncertain.is_empty() {
                    return Err("a Goal spawn from this runtime still has an active intent".into());
                }
            }
        }
        blockers.extend(self.active_snapshots().await);
        Ok(blockers)
    }

    fn quit_owns_hosted_task(
        task: &crate::execution_host::HostedTask,
        current_boot: Option<&str>,
    ) -> bool {
        task.lifetime == BackgroundTaskLifetime::Goal
            && task.snapshot.status.is_active()
            && match (current_boot, task.owner_boot.as_deref()) {
                (Some(current), Some(owner)) => owner == current,
                _ => true,
            }
    }

    pub async fn kill_session(&self, owner: &str) -> Result<(), String> {
        let local_ids = self.active_ids_for_scope(owner).await;
        for id in local_ids {
            self.kill_owned(&id, owner).await?;
        }
        if let Some(config) = &self.execution_host
            && let Some(client) = crate::execution_host::ExecutionHostClient::probe(config)
                .await?
                .client
        {
            let ids = client
                .list()
                .await?
                .into_iter()
                .filter(|t| {
                    matches!(
                        t.lifetime,
                        BackgroundTaskLifetime::Session | BackgroundTaskLifetime::Goal
                    ) && t.snapshot.owner_scope.as_deref() == Some(owner)
                        && t.snapshot.status.is_active()
                })
                .map(|t| t.snapshot.id)
                .collect::<Vec<_>>();
            for id in ids {
                self.kill_owned(&id, owner).await?;
                let result = self
                    .wait_owned(
                        &id,
                        owner,
                        Some(Duration::from_secs(5)),
                        &CancellationToken::new(),
                    )
                    .await?;
                if !result.status.is_terminal() {
                    return Err(format!("session task `{id}` has not stopped"));
                }
            }
        }
        Ok(())
    }

    /// Create an idempotent, session-owned PTY in the persistent Execution Host.
    pub async fn create_terminal(
        &self,
        id: &str,
        request: ProcessRequest,
        owner: &str,
    ) -> Result<TerminalObservation, TerminalError> {
        if request.pty.is_none() {
            return Err("terminal requires PTY dimensions".into());
        }
        let size = request.pty.expect("checked above");
        let config = self
            .execution_host
            .clone()
            .ok_or("persistent execution is not configured")?;
        let already_exists =
            match crate::execution_host::ExecutionHostClient::ensure(config.clone()).await {
                Ok(client) => client
                    .list()
                    .await?
                    .iter()
                    .any(|task| task.snapshot.id == id),
                Err(_) => false,
            };
        self.journal()?
            .prepare_with_scope(id, owner, owner, None, request.write_scope.clone())
            .await?;
        let (client, task) = match crate::execution_host::ExecutionHostClient::spawn_recovering(
            config,
            id,
            request,
            owner,
            owner,
            BackgroundTaskLifetime::Session,
            BackgroundTaskOrigin::default(),
            // A session terminal survives runtime replacement by design;
            // it is not owned by the generation that opened it.
            None,
        )
        .await
        {
            Ok(admitted) => admitted,
            Err(crate::execution_host::SpawnError::TerminalUnsupported(error)) => {
                if !already_exists {
                    self.journal()?.abandon_prepared(id)?;
                }
                return Err(TerminalError::coded("terminal_unsupported", error));
            }
            Err(crate::execution_host::SpawnError::Rejected(error)) => {
                if !already_exists {
                    self.journal()?.abandon_prepared(id)?;
                }
                return Err(error.into());
            }
            Err(crate::execution_host::SpawnError::OutcomeUnknown(error)) => {
                return Err(error.into());
            }
        };
        if !task.status.is_terminal() {
            self.monitor_hosted(task.clone())?;
        }
        self.invalidate_hosted_scope_cache();
        match client {
            Some(client) => client.terminal_observe(id, owner, 0, 64 * 1024).await,
            // The host was already gone when the admitted fact was recovered.
            // The retained log is the only real output left; report exactly
            // that window instead of inventing a live terminal.
            None => Ok(crate::background::TerminalObservation {
                snapshot: task.clone(),
                cols: size.cols,
                rows: size.rows,
                output_start: task.log.len().saturating_sub(64 * 1024) as u64,
                output_end: task.log.len() as u64,
                next_cursor: task.log.len() as u64,
                data: task
                    .log
                    .as_bytes()
                    .get(task.log.len().saturating_sub(64 * 1024)..)
                    .unwrap_or_default()
                    .to_vec(),
                truncated: task.log.len() > 64 * 1024,
                output_error: None,
            }),
        }
    }

    pub async fn terminal_write(
        &self,
        id: &str,
        owner: &str,
        data: Vec<u8>,
    ) -> Result<(), TerminalError> {
        if data.len() > 64 * 1024 {
            return Err("terminal input exceeds 64 KiB".into());
        }
        if self.execution_host.is_some() {
            return self
                .host_client()
                .await?
                .terminal_write(id, owner, data)
                .await;
        }
        #[cfg(unix)]
        {
            let state = self.inner.lock().await;
            let task = state
                .tasks
                .get(id)
                .ok_or_else(|| TerminalError::coded("terminal_not_found", "unknown terminal"))?;
            if task.owner_scope.as_deref() != Some(owner) {
                return Err("terminal belongs to another session".into());
            }
            if task.status != BackgroundTaskStatus::Running {
                return Err("terminal is not running".into());
            }
            let master = task
                .terminal
                .as_ref()
                .ok_or("task is not a terminal")?
                .master
                .clone();
            drop(state);
            // A failed write may already have delivered a prefix. Never replay it.
            return master
                .write(&data)
                .await
                .map_err(|e| TerminalError::from(format!("terminal input outcome unknown: {e}")));
        }
        #[cfg(windows)]
        {
            let sender = {
                let state = self.inner.lock().await;
                let task = state.tasks.get(id).ok_or_else(|| {
                    TerminalError::coded("terminal_not_found", "unknown terminal")
                })?;
                if task.owner_scope.as_deref() != Some(owner) {
                    return Err("terminal belongs to another session".into());
                }
                if task.status != BackgroundTaskStatus::Running {
                    return Err("terminal is not running".into());
                }
                if task.terminal.is_none() {
                    return Err("task is not a terminal".into());
                }
                task.terminal_input.clone().ok_or_else(|| {
                    TerminalError::coded("terminal_not_found", "terminal is not running")
                })?
            };
            return sender
                .send(crate::command::PtyInput::Write(data))
                .await
                .map_err(|_| {
                    TerminalError::coded("terminal_not_found", "terminal is not running")
                });
        }
        #[cfg(not(any(unix, windows)))]
        Err("Unsupported: PTY terminals on this platform".into())
    }

    pub async fn terminal_resize(
        &self,
        id: &str,
        owner: &str,
        size: crate::command::PtySize,
    ) -> Result<(), TerminalError> {
        if size.cols == 0 || size.rows == 0 || size.cols > 1000 || size.rows > 1000 {
            return Err("invalid PTY size".into());
        }
        if self.execution_host.is_some() {
            return self
                .host_client()
                .await?
                .terminal_resize(id, owner, size)
                .await;
        }
        #[cfg(unix)]
        {
            let mut state = self.inner.lock().await;
            let task = state
                .tasks
                .get_mut(id)
                .ok_or_else(|| TerminalError::coded("terminal_not_found", "unknown terminal"))?;
            if task.owner_scope.as_deref() != Some(owner) {
                return Err("terminal belongs to another session".into());
            }
            if task.status != BackgroundTaskStatus::Running {
                return Err("terminal is not running".into());
            }
            let terminal = task.terminal.as_mut().ok_or("task is not a terminal")?;
            terminal.master.resize(size).map_err(|e| e.to_string())?;
            terminal.size = size;
            Ok(())
        }
        #[cfg(windows)]
        {
            let sender = {
                let state = self.inner.lock().await;
                let task = state.tasks.get(id).ok_or_else(|| {
                    TerminalError::coded("terminal_not_found", "unknown terminal")
                })?;
                if task.owner_scope.as_deref() != Some(owner) {
                    return Err("terminal belongs to another session".into());
                }
                if task.status != BackgroundTaskStatus::Running {
                    return Err("terminal is not running".into());
                }
                if task.terminal.is_none() {
                    return Err("task is not a terminal".into());
                }
                task.terminal_input.clone().ok_or_else(|| {
                    TerminalError::coded("terminal_not_found", "terminal is not running")
                })?
            };
            sender
                .send(crate::command::PtyInput::Resize(size))
                .await
                .map_err(|_| {
                    TerminalError::coded("terminal_not_found", "terminal is not running")
                })?;
            let mut state = self.inner.lock().await;
            if let Some(task) = state.tasks.get_mut(id) {
                if let Some(terminal) = task.terminal.as_mut() {
                    terminal.size = size;
                }
                task.changed.notify_waiters();
            }
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        Err("Unsupported: PTY terminals on this platform".into())
    }

    pub async fn terminal_observe(
        &self,
        id: &str,
        owner: &str,
        cursor: u64,
        max_bytes: usize,
    ) -> Result<TerminalObservation, TerminalError> {
        if max_bytes == 0 || max_bytes > 64 * 1024 {
            return Err("terminal read size must be 1..65536".into());
        }
        if self.execution_host.is_some() {
            return self
                .host_client()
                .await?
                .terminal_observe(id, owner, cursor, max_bytes)
                .await;
        }
        #[cfg(any(unix, windows))]
        {
            let state = self.inner.lock().await;
            let task = state
                .tasks
                .get(id)
                .ok_or_else(|| TerminalError::coded("terminal_not_found", "unknown terminal"))?;
            if task.owner_scope.as_deref() != Some(owner) {
                return Err("terminal belongs to another session".into());
            }
            let terminal = task.terminal.as_ref().ok_or("task is not a terminal")?;
            if cursor > terminal.end {
                return Err("terminal cursor beyond output end".into());
            }
            let start = terminal.end - terminal.bytes.len() as u64;
            let position = cursor.max(start);
            let data: Vec<u8> = terminal
                .bytes
                .iter()
                .skip((position - start) as usize)
                .take(max_bytes)
                .copied()
                .collect();
            Ok(TerminalObservation {
                snapshot: snapshot(task),
                cols: terminal.size.cols,
                rows: terminal.size.rows,
                output_start: start,
                output_end: terminal.end,
                next_cursor: position + data.len() as u64,
                data,
                truncated: cursor < start,
                output_error: terminal.output_error.clone(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        Err("Unsupported: PTY terminals on this platform".into())
    }

    async fn spawn_hosted(
        &self,
        request: ProcessRequest,
        baseline: Option<MutationBaseline>,
        owner: Option<&str>,
        writer: &str,
        lifetime: BackgroundTaskLifetime,
        origin: BackgroundTaskOrigin,
    ) -> Result<String, String> {
        let owner = owner.ok_or("hosted service requires a creating session")?;
        let config = self
            .execution_host
            .clone()
            .ok_or("persistent execution is not configured")?;
        let id = format!("host-{}", crate::execution_host::fresh_id()?);
        // The semantic admission is durable before the process can exist.
        // A later runtime can attribute an exit from the same Execution Host.
        self.journal()?
            .prepare_with_origin(
                &id,
                owner,
                writer,
                baseline,
                request.write_scope.clone(),
                origin.clone(),
            )
            .await?;
        // A host retired between discovery and this request is a normal
        // lifecycle event, not a user-visible failure: the same id is retried
        // against a rediscovered host, and the host's identity-keyed admission
        // makes a replay return the existing fact instead of a second process.
        let (client, task) = match crate::execution_host::ExecutionHostClient::spawn_recovering(
            config,
            &id,
            request,
            owner,
            writer,
            lifetime,
            origin,
            self.owner_boot_wire().as_deref(),
        )
        .await
        {
            Ok(admitted) => admitted,
            Err(crate::execution_host::SpawnError::TerminalUnsupported(error))
            | Err(crate::execution_host::SpawnError::Rejected(error)) => {
                self.journal()?.abandon_prepared(&id)?;
                return Err(error);
            }
            Err(crate::execution_host::SpawnError::OutcomeUnknown(error)) => {
                if lifetime == BackgroundTaskLifetime::Goal {
                    self.uncertain_goal_spawns.lock().unwrap().insert(id);
                }
                return Err(error);
            }
        };
        let _ = self.lifecycle_events.send(BackgroundTaskEvent::Started {
            owner_scope: Some(owner.into()),
            task: task.clone(),
        });
        // The host archive now holds this task. A negative scope cache read
        // before the spawn must not hide the task's lifecycle tools on the
        // next request, even if the process already exited.
        self.invalidate_hosted_scope_cache();
        // A terminal fact recovered from a host that is already gone has
        // nothing left to observe. Emit the paired terminal event here; the
        // journal reconciliation settles its semantic changes. A live task is
        // monitored until its own exit.
        if task.status.is_terminal() {
            let _ = self.lifecycle_events.send(BackgroundTaskEvent::Exited {
                owner_scope: Some(owner.into()),
                task,
            });
        } else if client.is_some() {
            self.monitor_hosted(task)?;
        }
        Ok(id)
    }

    fn monitor_hosted(&self, task: BackgroundTaskSnapshot) -> Result<(), String> {
        let config = self
            .execution_host
            .clone()
            .ok_or("execution host is not configured")?;
        let owner = task.owner_scope.ok_or("hosted task has no session owner")?;
        let id = task.id;
        let monitors = self.hosted_monitors.clone();
        {
            let mut monitored = monitors
                .lock()
                .map_err(|_| "hosted monitor lock poisoned")?;
            if monitored.contains_key(&id) {
                return Ok(());
            }
            monitored.insert(id.clone(), owner.clone());
        }
        let events = self.lifecycle_events.clone();
        // Do not retain the local registry's KillOnDrop through a remote monitor.
        tokio::spawn(async move {
            let mut cursor = Some(0);
            let mut reported_error: Option<String> = None;
            loop {
                let result: Result<bool, String> = async {
                    let client =
                        crate::execution_host::ExecutionHostClient::connect(config.clone()).await?;
                    let observation = client
                        .observe_owned(&id, &owner, cursor, 64 * 1024, Duration::from_secs(1))
                        .await?;
                    let mut terminal_snapshot = None;
                    if observation.snapshot.status.is_terminal() {
                        // A terminal observation is not proof of exit. The
                        // archived `Unknown` fact a replacement host serves
                        // keeps its write reservation; only a proven exit is
                        // settled and acknowledged. Any failure leaves the
                        // terminal unpublished and its namespace reserved.
                        if settle_proven_hosted_record(&config, &id).await?.is_some() {
                            client.acknowledge(&id, &owner).await?;
                        }
                        // Exit events carry the complete retained log, not the
                        // last observation page which could omit its tail.
                        terminal_snapshot = Some(client.get_owned(&id, &owner).await?);
                    }
                    cursor = Some(observation.next_cursor);
                    if observation.dropped_bytes > 0 {
                        let _ = events.send(BackgroundTaskEvent::Output {
                            owner_scope: Some(owner.clone()),
                            task_id: id.clone(),
                            chunk: format!(
                                "[log history truncated: {} bytes unavailable]\n",
                                observation.dropped_bytes
                            ),
                        });
                    }
                    if !observation.snapshot.log.is_empty() {
                        let _ = events.send(BackgroundTaskEvent::Output {
                            owner_scope: Some(owner.clone()),
                            task_id: id.clone(),
                            chunk: observation.snapshot.log.clone(),
                        });
                    }
                    if observation.snapshot.status.is_terminal() {
                        let _ = events.send(BackgroundTaskEvent::Exited {
                            owner_scope: Some(owner.clone()),
                            task: terminal_snapshot.ok_or("missing terminal snapshot")?,
                        });
                        return Ok(true);
                    }
                    Ok(false)
                }
                .await;
                match result {
                    Ok(true) => break,
                    Ok(false) => reported_error = None,
                    Err(error) => {
                        if reported_error.as_ref() != Some(&error) {
                            tracing::error!("hosted task observation pending: {error}");
                            reported_error = Some(error);
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
            }
            if let Ok(mut active) = monitors.lock() {
                active.remove(&id);
            }
        });
        Ok(())
    }

    /// Spawn an interactive terminal on Windows through ConPTY and supervise
    /// it in the same task registry as every other process. The driver reuses
    /// the one ConPTY implementation in `CommandRunner`; terminal input and
    /// resize travel over a bounded channel, and output bytes feed the same
    /// retained terminal ring as the Unix PTY path.
    #[cfg(windows)]
    async fn spawn_windows_terminal(
        &self,
        request: ProcessRequest,
        mutation_baseline: Option<MutationBaseline>,
        owner_scope: Option<&str>,
        writer_scope: &str,
        lifetime: BackgroundTaskLifetime,
        origin: BackgroundTaskOrigin,
    ) -> Result<String, String> {
        let Some(size) = request.pty else {
            return Err("terminal requires PTY dimensions".into());
        };
        let program = request.program.clone();
        let (id, reservation) = {
            let mut st = self.inner.lock().await;
            if !self.retain_process_facts {
                prune_terminal_tasks(&mut st);
            }
            let running = st.tasks.values().filter(|t| t.status.is_active()).count();
            if running + self.pending_spawns.load(Ordering::Acquire) >= MAX_CONCURRENT {
                return Err(format!(
                    "background task limit reached ({MAX_CONCURRENT} concurrent)"
                ));
            }
            self.pending_spawns.fetch_add(1, Ordering::AcqRel);
            (
                self.next_local_task_id(&mut st),
                SpawnReservation::new(self.pending_spawns.clone()),
            )
        };
        let runner = self.runner.clone();
        let cancel = CancellationToken::new();
        let driver_cancel = cancel.clone();
        let (pid_tx, pid_rx) = tokio::sync::oneshot::channel::<u32>();
        let (input_tx, input_rx) = tokio::sync::mpsc::channel::<crate::command::PtyInput>(64);
        let (chunks_tx, chunks_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let driver_request = request.clone();
        let mut driver = tokio::spawn(async move {
            let guard = Box::new(
                move |identity: crate::command::ProcessIdentity| -> Result<(), String> {
                    let _ = pid_tx.send(identity.pid());
                    Ok(())
                },
            );
            runner
                .run_pty_streaming_guarded(
                    driver_request,
                    driver_cancel,
                    chunks_tx,
                    input_rx,
                    Some(guard),
                )
                .await
        });
        let pid = match tokio::time::timeout(Duration::from_secs(15), pid_rx).await {
            Ok(Ok(pid)) => pid,
            Ok(Err(_)) => {
                let failure = match tokio::time::timeout(Duration::from_secs(5), &mut driver).await
                {
                    Ok(Ok(Err(error))) => error.to_string(),
                    Ok(Ok(Ok(_))) => "the terminal exited before admission".to_string(),
                    Ok(Err(error)) => format!("PTY driver failed: {error}"),
                    Err(_) => "the PTY driver did not report a spawn failure".to_string(),
                };
                return Err(format!("spawn terminal {program}: {failure}"));
            }
            Err(_) => {
                cancel.cancel();
                let _ = tokio::time::timeout(Duration::from_secs(5), &mut driver).await;
                return Err(format!(
                    "spawn terminal {program}: timed out waiting for ConPTY admission"
                ));
            }
        };
        let identity = crate::command::ProcessIdentity::for_pid(pid);
        let start_identity = crate::process_identity::process_start_identity(pid);
        let done = Arc::new(Notify::new());
        let kill_on_drop = Arc::downgrade(&self.kill_on_drop);
        let events = self.lifecycle_events.clone();
        let reg = self.inner.clone();
        let tid = id.clone();
        {
            let mut st = self.inner.lock().await;
            self.kill_on_drop.insert(id.clone(), identity);
            st.tasks.insert(
                id.clone(),
                TaskInner {
                    terminal: Some(TerminalIo {
                        size,
                        bytes: Default::default(),
                        end: 0,
                        output_error: None,
                    }),
                    terminal_input: Some(input_tx),
                    id: id.clone(),
                    owner_scope: owner_scope.map(str::to_string),
                    origin,
                    writer_scope: writer_scope.to_string(),
                    write_scope: request.write_scope.clone(),
                    lifetime,
                    program: request.program.clone(),
                    args: request.args.clone(),
                    cwd: request.cwd.clone(),
                    status: BackgroundTaskStatus::Running,
                    exit_code: None,
                    signal: None,
                    start_identity,
                    pid: Some(pid),
                    log: String::new(),
                    log_end: 0,
                    log_prefix_len: 0,
                    default_log_cursor: 0,
                    started: Instant::now(),
                    finished: None,
                    last_output: Instant::now(),
                    expired_exit_waits: 0,
                    child: None,
                    identity: Some(identity),
                    done: done.clone(),
                    changed: Arc::new(Notify::new()),
                    adopted_cancel: Some(cancel.clone()),
                    process_done: false,
                    log_pumps_remaining: 1,
                    group_reaped: false,
                    mutation_baseline,
                    settlement: None,
                    settlement_reported: false,
                    sandbox_scratch: None,
                },
            );
            if let Some(task) = st.tasks.get(&id) {
                let _ = events.send(BackgroundTaskEvent::Started {
                    owner_scope: task.owner_scope.clone(),
                    task: snapshot(task),
                });
            }
        }
        reservation.commit();
        spawn_windows_terminal_pump(reg.clone(), tid.clone(), chunks_rx, events.clone());
        tokio::spawn(async move {
            let result = (&mut driver).await;
            let mut announced: Option<BackgroundTaskSnapshot> = None;
            {
                let mut st = reg.lock().await;
                if let Some(task) = st.tasks.get_mut(&tid) {
                    task.process_done = true;
                    task.identity = None;
                    task.terminal_input = None;
                    task.adopted_cancel = None;
                    match result {
                        Ok(Ok(output)) => {
                            task.group_reaped = true;
                            task.exit_code = output.exit_code;
                        }
                        Ok(Err(crate::command::ProcessError::Cancelled)) => {
                            task.group_reaped = true;
                            if task.status == BackgroundTaskStatus::Running {
                                task.status = BackgroundTaskStatus::Killing;
                            }
                        }
                        other => {
                            let message = match other {
                                Ok(Err(error)) => error.to_string(),
                                Ok(Ok(_)) => unreachable!(),
                                Err(error) => format!("PTY driver failed: {error}"),
                            };
                            task.status = BackgroundTaskStatus::Unknown;
                            task.finished = Some(Instant::now());
                            if let Some(terminal) = task.terminal.as_mut() {
                                terminal.output_error = Some(message);
                            }
                            task.done.notify_waiters();
                            task.changed.notify_waiters();
                            announced = Some(snapshot(task));
                        }
                    }
                    if announced.is_none() && finalize_if_drained(task) {
                        announced = Some(snapshot(task));
                    }
                }
            }
            if let Some(task) = announced {
                let _ = events.send(BackgroundTaskEvent::Exited {
                    owner_scope: task.owner_scope.clone(),
                    task,
                });
            }
            if let Some(kod) = kill_on_drop.upgrade() {
                kod.remove(&tid);
            }
        });
        Ok(id)
    }

    pub async fn spawn(
        &self,
        request: ProcessRequest,
        mutation_baseline: Option<MutationBaseline>,
    ) -> Result<String, String> {
        self.spawn_owned(request, mutation_baseline, None).await
    }

    /// Spawn with an owner scope (typically the session id). Owned tasks can
    /// be reaped as a group via [`Self::kill_scope`]; unowned tasks stay
    /// daemon-scoped (R004 F7).
    pub async fn spawn_owned(
        &self,
        request: ProcessRequest,
        mutation_baseline: Option<MutationBaseline>,
        owner_scope: Option<&str>,
    ) -> Result<String, String> {
        self.spawn_owned_with_lifetime(
            request,
            mutation_baseline,
            owner_scope,
            BackgroundTaskLifetime::Goal,
        )
        .await
    }

    /// Spawn an owned task with an explicit cleanup boundary. Runtime-lived
    /// tasks retain their session owner so list/logs/stop keep working after
    /// the goal that created them has completed.
    pub async fn spawn_owned_with_lifetime(
        &self,
        request: ProcessRequest,
        mutation_baseline: Option<MutationBaseline>,
        owner_scope: Option<&str>,
        lifetime: BackgroundTaskLifetime,
    ) -> Result<String, String> {
        self.spawn_for_writer(
            request,
            mutation_baseline,
            owner_scope,
            "parent",
            lifetime,
            None,
        )
        .await
    }

    pub async fn spawn_for_writer(
        &self,
        request: ProcessRequest,
        mutation_baseline: Option<MutationBaseline>,
        owner_scope: Option<&str>,
        writer_scope: &str,
        lifetime: BackgroundTaskLifetime,
        origin_call_id: Option<String>,
    ) -> Result<String, String> {
        self.spawn_with_origin(
            request,
            mutation_baseline,
            owner_scope,
            writer_scope,
            lifetime,
            BackgroundTaskOrigin {
                call_id: origin_call_id,
                goal_id: None,
            },
        )
        .await
    }

    pub async fn spawn_with_origin(
        &self,
        request: ProcessRequest,
        mutation_baseline: Option<MutationBaseline>,
        owner_scope: Option<&str>,
        writer_scope: &str,
        lifetime: BackgroundTaskLifetime,
        origin: BackgroundTaskOrigin,
    ) -> Result<String, String> {
        // A dev server / watcher belongs to the persistent execution substrate,
        // not to the generation that happened to launch it: `Runtime` is
        // therefore hosted exactly like `Session`/`Persistent`. That is what
        // lets a handover retire the runtime without destroying the process,
        // and what lets the next runtime re-attach to it.
        let hosted_lifetime = matches!(
            lifetime,
            BackgroundTaskLifetime::Persistent
                | BackgroundTaskLifetime::Session
                | BackgroundTaskLifetime::Runtime
        );
        if hosted_lifetime
            && (self.execution_host.is_some()
                || !matches!(lifetime, BackgroundTaskLifetime::Runtime))
        {
            return self
                .spawn_hosted(
                    request,
                    mutation_baseline,
                    owner_scope,
                    writer_scope,
                    lifetime,
                    origin,
                )
                .await;
        }
        // Goal-lifetime work is the DEFAULT `run_command`/`shell` background
        // path, so it is the one a crash actually loses. It is supervised too
        // whenever an independent supervisor is configured and the task has a
        // session owner to attribute a recovered result to.
        //
        // The supervisor is a separate OS process; when it cannot be started
        // (no workspace, a build without the helper, a broken state dir) the
        // task still runs locally. That is the pre-existing behaviour, not a
        // silent conversion of a durable task into an unverified one: the
        // failure is reported once, and a local task's id is never `host-`.
        if lifetime == BackgroundTaskLifetime::Goal
            && owner_scope.is_some()
            && let Some(config) = self.execution_host.clone()
            && !self.supervisor_unavailable.load(Ordering::Acquire)
        {
            match crate::execution_host::ExecutionHostClient::ensure(config).await {
                // A legacy supervisor predates Goal ownership. It must not be
                // handed a lifetime it cannot represent; the task keeps the
                // pre-existing local behaviour instead of being refused.
                Ok(client) if client.peer_major() < crate::execution_host::PROTOCOL_MAJOR => {
                    self.supervisor_unavailable.store(true, Ordering::Release);
                    tracing::warn!(
                        peer_major = client.peer_major(),
                        "background supervisor is too old for durable goal tasks; running locally"
                    );
                }
                Ok(_) => {
                    return self
                        .spawn_hosted(
                            request,
                            mutation_baseline,
                            owner_scope,
                            writer_scope,
                            lifetime,
                            origin,
                        )
                        .await;
                }
                Err(error) => {
                    self.supervisor_unavailable.store(true, Ordering::Release);
                    tracing::warn!(
                        %error,
                        "background supervisor unavailable; this task runs without durable recovery"
                    );
                }
            }
        }
        #[cfg(windows)]
        if request.pty.is_some() {
            return self
                .spawn_windows_terminal(
                    request,
                    mutation_baseline,
                    owner_scope,
                    writer_scope,
                    lifetime,
                    origin,
                )
                .await;
        }

        let (id, mut reservation) = {
            let mut st = self.inner.lock().await;
            if !self.retain_process_facts {
                prune_terminal_tasks(&mut st);
            }
            let running = st.tasks.values().filter(|t| t.status.is_active()).count();
            if running + self.pending_spawns.load(Ordering::Acquire) >= MAX_CONCURRENT {
                return Err(format!(
                    "background task limit reached ({MAX_CONCURRENT} concurrent)"
                ));
            }
            self.pending_spawns.fetch_add(1, Ordering::AcqRel);
            (
                self.next_local_task_id(&mut st),
                SpawnReservation::new(self.pending_spawns.clone()),
            )
        };

        // `CommandRunner::spawn` is the one confining spawn on every host, so a
        // background command is confined exactly like a foreground one and
        // fails closed in exactly the same place. This registry adds no policy
        // of its own.
        let mut process = self
            .runner
            .spawn(&request)
            .await
            .map_err(|error| format!("spawn background {}: {error}", request.program))?;
        let background_exit = process.take_background_exit();
        reservation.attach(process);
        #[cfg(test)]
        if let Some(hook) = self
            .spawn_registration_hook
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
        {
            hook.reached.notify_one();
            hook.release.notified().await;
        }
        #[cfg(unix)]
        let pty = reservation.process_mut().take_pty();
        let identity = reservation.process_mut().identity();
        let pid = process_identity_pid(&identity);
        // Read the start token while the child is definitely ours and alive.
        // This is the durable half of the identity; the pid is only its slot.
        let start_identity = crate::process_identity::process_start_identity(pid);
        let stdout = reservation.process_mut().take_stdout();
        let stderr = reservation.process_mut().take_stderr();
        let sandbox_scratch = reservation.process_mut().take_sandbox_scratch();
        let log_pumps_remaining = u8::from(stdout.is_some()) + u8::from(stderr.is_some());
        #[cfg(unix)]
        let log_pumps_remaining = log_pumps_remaining + u8::from(pty.is_some());
        let done = Arc::new(Notify::new());
        let reg = self.inner.clone();
        // Weak: must not keep KillOnDrop alive past registry handle drop.
        let kill_on_drop = Arc::downgrade(&self.kill_on_drop);
        let tid = id.clone();

        let mut st = self.inner.lock().await;
        self.kill_on_drop.insert(id.clone(), identity);
        let process = reservation.take_process();
        st.tasks.insert(
            id.clone(),
            TaskInner {
                // Publish the PTY and the task together, before the Started event.
                #[cfg(unix)]
                terminal: pty.as_ref().map(|master| TerminalIo {
                    master: master.clone(),
                    size: request.pty.expect("PTY size"),
                    bytes: Default::default(),
                    end: 0,
                    output_error: None,
                }),
                #[cfg(windows)]
                terminal: None,
                #[cfg(windows)]
                terminal_input: None,
                id: id.clone(),
                owner_scope: owner_scope.map(str::to_string),
                origin,
                writer_scope: writer_scope.to_string(),
                write_scope: request.write_scope.clone(),
                lifetime,
                program: request.program.clone(),
                args: request.args.clone(),
                cwd: request.cwd.clone(),
                status: BackgroundTaskStatus::Running,
                exit_code: None,
                signal: None,
                start_identity,
                pid: Some(pid),
                log: String::new(),
                log_end: 0,
                log_prefix_len: 0,
                default_log_cursor: 0,
                started: Instant::now(),
                finished: None,
                last_output: Instant::now(),
                expired_exit_waits: 0,
                child: Some(process),
                identity: Some(identity),
                done: done.clone(),
                changed: Arc::new(Notify::new()),
                adopted_cancel: None,
                process_done: false,
                log_pumps_remaining,
                group_reaped: false,
                mutation_baseline,
                settlement: None,
                settlement_reported: false,
                sandbox_scratch,
            },
        );
        if let Some(task) = st.tasks.get(&id) {
            let _ = self.lifecycle_events.send(BackgroundTaskEvent::Started {
                owner_scope: task.owner_scope.clone(),
                task: snapshot(task),
            });
        }
        reservation.commit();
        drop(st);

        let log_cancel = CancellationToken::new();
        #[cfg(unix)]
        if let Some(master) = pty {
            spawn_terminal_pump(
                reg.clone(),
                tid.clone(),
                master,
                self.lifecycle_events.clone(),
                log_cancel.clone(),
            );
        }
        spawn_log_pump(
            reg.clone(),
            tid.clone(),
            stdout,
            BackgroundOutputStream::Stdout,
            self.lifecycle_events.clone(),
            log_cancel.clone(),
        );
        spawn_log_pump(
            reg.clone(),
            tid.clone(),
            stderr,
            BackgroundOutputStream::Stderr,
            self.lifecycle_events.clone(),
            log_cancel.clone(),
        );

        let lifecycle_events = self.lifecycle_events.clone();
        tokio::spawn(async move {
            // Capture the owned process-group identity BEFORE waiting. The
            // direct child's exit is not the task's exit: descendants that
            // share its process group are still this task's workload, and
            // dropping the identity here is what used to make them
            // unstoppable (and the task immortal).
            let (mut child, identity) = {
                let mut st = reg.lock().await;
                let Some(task) = st.tasks.get_mut(&tid) else {
                    return;
                };
                let Some(child) = task.child.take() else {
                    return;
                };
                (child, task.identity)
            };
            // The Linux background wrapper reports the requested command's own
            // exit while it keeps the sandbox PID namespace alive for leftover
            // descendants. Without that report (other platforms or an
            // unwrapped spawn) the direct child's exit is the only signal.
            let mut announced = false;
            let mut launcher_left_descendants: Option<bool> = None;
            let status = if let Some(report) = background_exit {
                let child_wait = child.wait();
                tokio::pin!(child_wait);
                tokio::select! {
                    biased;
                    reported = report => {
                        if let Ok(exit) = reported {
                            launcher_left_descendants = Some(exit.left_descendants);
                            if exit.left_descendants {
                                let mut st = reg.lock().await;
                                if let Some(task) = st.tasks.get_mut(&tid) {
                                    task.process_done = true;
                                    task.exit_code = Some(exit.exit_code);
                                    if task.status == BackgroundTaskStatus::Running
                                        && exit.exit_code != 0
                                    {
                                        announced = true;
                                        task.done.notify_waiters();
                                    }
                                }
                            }
                        }
                        Some(child_wait.await)
                    }
                    waited = &mut child_wait => Some(waited),
                }
            } else {
                Some(child.wait().await)
            };
            let status = status.and_then(|result| result.ok());
            let direct_code = status.as_ref().and_then(|status| status.code());
            let direct_signal = exit_signal(status.as_ref());
            let failed_launcher = {
                let mut st = reg.lock().await;
                let Some(task) = st.tasks.get_mut(&tid) else {
                    return;
                };
                task.process_done = true;
                // A report without descendants is held until the namespace
                // exits, so its code reaches the task only through the direct
                // child's own wait here. A report with descendants may already
                // have recorded the launcher's exit; preserve it if a stop
                // later kills the keeper, and add a signal if one arrived.
                if task.exit_code.is_none() {
                    task.exit_code = direct_code;
                }
                if direct_signal.is_some() {
                    task.signal = direct_signal;
                }
                task.status == BackgroundTaskStatus::Running
                    && task.exit_code.is_some_and(|code| code != 0)
            };
            // The process group, not its launcher, owns the write lifetime.
            // Keep the baseline and prohibit terminal publication until every
            // member is gone and its final mutations have been settled.
            // A non-zero exit is already the command's result. When the group
            // still has members, wake waiters now so the turn can handle the
            // failure; the task stays running and stoppable until the group ends.
            if let Some(identity) = identity {
                // A zombie grandchild left in the group keeps `killpg` from
                // reporting ESRCH until its new parent reaps it; a container
                // whose PID 1 does not reap would otherwise hold the task
                // forever. A zombie cannot mutate, so bound the wait and keep
                // the terminal fact rather than blocking on an unreapable
                // member.
                let group_deadline = tokio::time::Instant::now() + GROUP_TERMINAL_WAIT;
                while !identity.group_gone().await {
                    // A launcher report with no descendants is a soon-terminal
                    // command (the keeper exits at once), so the transient
                    // namespace teardown must not publish a running failure.
                    if !announced && failed_launcher && launcher_left_descendants != Some(false) {
                        announced = true;
                        let st = reg.lock().await;
                        if let Some(task) = st.tasks.get(&tid)
                            && launcher_failed(task)
                        {
                            task.done.notify_waiters();
                        }
                    }
                    if tokio::time::Instant::now() >= group_deadline {
                        tracing::warn!(
                            task = %tid,
                            "process group still has members after the terminal wait"
                        );
                        break;
                    }
                    tokio::time::sleep(GROUP_WATCH_INTERVAL).await;
                }
            }
            let baseline = {
                let mut st = reg.lock().await;
                st.tasks.get_mut(&tid).and_then(|task| {
                    // Group identity expires when the group is gone, before
                    // potentially slow git accounting can reuse that pgid.
                    task.identity = None;
                    task.mutation_baseline.take()
                })
            };
            let settlement = match baseline {
                Some(baseline) => Some(settle(&baseline).await),
                None => None,
            };
            // Pipes may have been inherited outside the owned group. Allow a
            // bounded drain; no log pump can publish terminal before this block.
            let deadline = Instant::now() + LOG_DRAIN_GRACE;
            loop {
                let drained = {
                    let st = reg.lock().await;
                    st.tasks
                        .get(&tid)
                        .is_none_or(|task| task.log_pumps_remaining == 0)
                };
                if drained || Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            log_cancel.cancel();
            {
                let mut st = reg.lock().await;
                if let Some(task) = st.tasks.get_mut(&tid) {
                    task.settlement = settlement;
                    task.group_reaped = true;
                    if finalize_if_drained(task) {
                        let _ = lifecycle_events.send(BackgroundTaskEvent::Exited {
                            owner_scope: task.owner_scope.clone(),
                            task: snapshot(task),
                        });
                    }
                }
            }
            if let Some(kod) = kill_on_drop.upgrade() {
                kod.remove(&tid);
            }
        });

        Ok(id)
    }

    /// Adopt an already-running foreground process into this registry.
    ///
    /// This is an ownership transfer, not a spawn: the process, both pipe
    /// readers and their output channel are the ones the foreground created.
    /// The registry becomes the lifecycle authority (wait, kill, terminal,
    /// log) and the foreground driver is gone. The same output chunks are
    /// forwarded to `spec.observer` for the originating view.
    pub async fn adopt(
        &self,
        mut handoff: ProcessHandoff,
        mut chunks: tokio::sync::mpsc::Receiver<OutputChunk>,
        spec: AdoptedTaskSpec,
        cancel: CancellationToken,
    ) -> Result<String, AdoptError> {
        let (id, identity, process, stdout_task, stderr_task, drain) = {
            let mut st = self.inner.lock().await;
            if !self.retain_process_facts {
                prune_terminal_tasks(&mut st);
            }
            let running = st.tasks.values().filter(|t| t.status.is_active()).count();
            if running + self.pending_spawns.load(Ordering::Acquire) >= MAX_CONCURRENT {
                return Err(AdoptError {
                    error: format!("background task limit reached ({MAX_CONCURRENT} concurrent)"),
                    handoff,
                    chunks,
                });
            }
            let sandbox_scratch = handoff.process.take_sandbox_scratch();
            let identity = handoff.process.identity();
            let pid = process_identity_pid(&identity);
            let start_identity = crate::process_identity::process_start_identity(pid);
            let process = handoff.process;
            let stdout_task = handoff.stdout_task;
            let stderr_task = handoff.stderr_task;
            let drain = handoff.drain;
            let id = self.next_local_task_id(&mut st);
            let done = Arc::new(Notify::new());
            let changed = Arc::new(Notify::new());
            let mut log = leveler_core::sanitize_terminal_output(&spec.initial_output);
            let log_prefix_len = truncate_log(&mut log).unwrap_or(0);
            st.tasks.insert(
                id.clone(),
                TaskInner {
                    #[cfg(any(unix, windows))]
                    terminal: None,
                    #[cfg(windows)]
                    terminal_input: None,
                    id: id.clone(),
                    owner_scope: spec.owner_scope.clone(),
                    origin: BackgroundTaskOrigin {
                        call_id: spec.origin_call_id.clone(),
                        goal_id: spec.goal_id.clone(),
                    },
                    writer_scope: spec.writer_scope.clone(),
                    write_scope: spec.write_scope.clone(),
                    lifetime: spec.lifetime,
                    program: spec.program.clone(),
                    args: spec.args.clone(),
                    cwd: spec.cwd.clone(),
                    status: BackgroundTaskStatus::Running,
                    exit_code: None,
                    signal: None,
                    start_identity,
                    pid: Some(pid),
                    log_end: log.len() as u64,
                    log,
                    log_prefix_len,
                    default_log_cursor: 0,
                    started: spec.started,
                    finished: None,
                    last_output: Instant::now(),
                    expired_exit_waits: 0,
                    // The adopted reaper owns the process handle directly;
                    // kill reaches it through the identity and token below.
                    child: None,
                    identity: Some(identity),
                    done: done.clone(),
                    changed: changed.clone(),
                    adopted_cancel: Some(cancel.clone()),
                    process_done: false,
                    log_pumps_remaining: 0,
                    group_reaped: false,
                    mutation_baseline: spec.mutation_baseline,
                    settlement: None,
                    settlement_reported: false,
                    sandbox_scratch,
                },
            );
            (id, identity, process, stdout_task, stderr_task, drain)
        };
        self.kill_on_drop.insert(id.clone(), identity);
        {
            let st = self.inner.lock().await;
            if let Some(task) = st.tasks.get(&id) {
                let _ = self.lifecycle_events.send(BackgroundTaskEvent::Started {
                    owner_scope: task.owner_scope.clone(),
                    task: snapshot(task),
                });
            }
        }

        if let Some(on_adopted) = spec.on_adopted.as_ref() {
            // No reaper exists yet, so nothing can publish Exited before the
            // caller has linked this task to the execution it adopted.
            on_adopted(&id);
        }

        let observer = spec.observer;
        let pump_reg = self.inner.clone();
        let pump_events = self.lifecycle_events.clone();
        let pump_id = id.clone();
        let pump = tokio::spawn(async move {
            while let Some(chunk) = chunks.recv().await {
                if let Some(observer) = &observer {
                    observer(chunk.stream, &chunk.text);
                }
                let stream = match chunk.stream {
                    OutputStream::Stdout => BackgroundOutputStream::Stdout,
                    OutputStream::Stderr => BackgroundOutputStream::Stderr,
                };
                if let Some((owner_scope, text)) =
                    append_text_log(&pump_reg, &pump_id, stream, &chunk.text).await
                {
                    let _ = pump_events.send(BackgroundTaskEvent::Output {
                        owner_scope,
                        task_id: pump_id.clone(),
                        chunk: text,
                    });
                }
            }
        });

        let reg = self.inner.clone();
        let tid = id.clone();
        let lifecycle_events = self.lifecycle_events.clone();
        let kill_on_drop = Arc::downgrade(&self.kill_on_drop);
        let reaper_identity = identity;
        // The caller's deadline belongs to the execution, not to the new owner:
        // a transfer must not extend how long the process may run. An execution
        // with no caller deadline gets none here either — the foreground wait
        // budget is not a process lifetime.
        let deadline_left = spec
            .deadline
            .map(|deadline| deadline.saturating_sub(spec.started.elapsed()));
        let deadline_secs = spec.deadline.map(|deadline| deadline.as_secs());
        let supervisor_reg = reg.clone();
        let supervisor_tid = tid.clone();
        let supervisor_events = lifecycle_events.clone();
        let supervisor_kill_on_drop = kill_on_drop.clone();
        let reaper = tokio::spawn(async move {
            let mut process = process;
            let first = match deadline_left {
                Some(left) => tokio::select! {
                    biased;
                    status = process.wait() => AdoptedFirst::Exited(status),
                    _ = cancel.cancelled() => AdoptedFirst::Cancelled,
                    _ = tokio::time::sleep(left) => AdoptedFirst::TimedOut,
                },
                None => tokio::select! {
                    biased;
                    status = process.wait() => AdoptedFirst::Exited(status),
                    _ = cancel.cancelled() => AdoptedFirst::Cancelled,
                },
            };
            let mut cancelled = false;
            let mut timed_out = false;
            let (code, signal) = match first {
                AdoptedFirst::Exited(status) => (
                    status.as_ref().ok().and_then(|s| s.code()),
                    exit_signal(status.as_ref().ok()),
                ),
                AdoptedFirst::Cancelled => {
                    cancelled = true;
                    drain.cancel();
                    process.terminate_tree().await;
                    let status = process.wait_deadline().await.ok();
                    (
                        status.as_ref().and_then(|s| s.code()),
                        exit_signal(status.as_ref()),
                    )
                }
                AdoptedFirst::TimedOut => {
                    timed_out = true;
                    process.terminate_tree().await;
                    let status = process.wait_deadline().await.ok();
                    (
                        status.as_ref().and_then(|s| s.code()),
                        exit_signal(status.as_ref()),
                    )
                }
            };
            // The process group, not the launcher, owns the workload. Bound
            // the wait: a zombie member cannot mutate, and a task must not
            // stay "Killing" forever because nobody reaped it.
            let group_deadline = tokio::time::Instant::now() + GROUP_TERMINAL_WAIT;
            while !reaper_identity.group_gone().await {
                if tokio::time::Instant::now() >= group_deadline {
                    tracing::warn!(
                        task = %tid,
                        "process group still has members after the terminal wait"
                    );
                    break;
                }
                tokio::time::sleep(GROUP_WATCH_INTERVAL).await;
            }
            // Group identity expires when the group is gone, before a slow
            // diff can observe a recycled process-group id. A handoff with no
            // baseline (the user shell) keeps the old identity until the
            // terminal lock, so this wait does not change that path.
            let baseline = {
                let mut st = reg.lock().await;
                st.tasks.get_mut(&tid).and_then(|task| {
                    let baseline = task.mutation_baseline.take();
                    if baseline.is_some() {
                        task.identity = None;
                    }
                    baseline
                })
            };
            let settlement = match baseline {
                Some(baseline) => Some(settle(&baseline).await),
                None => None,
            };
            // Detached grandchildren may hold the pipes; the child's own
            // output is already buffered. Bound the drain exactly like the
            // foreground path.
            tokio::time::sleep(LOG_DRAIN_GRACE).await;
            drain.cancel();
            let (stdout, stdout_dropped, stdout_live) = stdout_task.await.unwrap_or_default();
            let (stderr, stderr_dropped, stderr_live) = stderr_task.await.unwrap_or_default();
            // Reader tasks have dropped their senders; the pump is finite.
            let _ = pump.await;
            let dropped = stdout_dropped.max(stdout_live) + stderr_dropped.max(stderr_live);
            if dropped > 0 {
                let note = format!("\n[background output omitted: {dropped} bytes]\n");
                let _ = append_text_log(&reg, &tid, BackgroundOutputStream::Stderr, &note).await;
            }
            let authoritative = if stdout_live > 0 || stderr_live > 0 {
                let mut text = stdout;
                text.push_str(&stderr);
                Some(text)
            } else {
                None
            };
            if timed_out && let Some(secs) = deadline_secs {
                let note = format!(
                    "[terminated at the caller's execution deadline: timeout_seconds={secs}; \
                     the process group was stopped]\n"
                );
                let _ = append_text_log(&reg, &tid, BackgroundOutputStream::Stderr, &note).await;
            }
            {
                let mut st = reg.lock().await;
                if let Some(task) = st.tasks.get_mut(&tid) {
                    task.process_done = true;
                    task.exit_code = code;
                    task.signal = signal;
                    task.group_reaped = true;
                    task.identity = None;
                    task.settlement = settlement;
                    if cancelled
                        && !matches!(task.status, BackgroundTaskStatus::Killing)
                        && !task.status.is_terminal()
                    {
                        task.status = BackgroundTaskStatus::Killing;
                    }
                    if let Some(text) = authoritative {
                        let prefix = format!("[stdout] {text}");
                        task.log.push_str(&prefix);
                        task.log_end = task.log_end.saturating_add(prefix.len() as u64);
                        if let Some(prefix_len) = truncate_log(&mut task.log) {
                            task.log_prefix_len = prefix_len;
                        }
                    }
                    if finalize_if_drained(task) {
                        let _ = lifecycle_events.send(BackgroundTaskEvent::Exited {
                            owner_scope: task.owner_scope.clone(),
                            task: snapshot(task),
                        });
                    }
                }
            }
            if let Some(kod) = kill_on_drop.upgrade() {
                kod.remove(&tid);
            }
        });

        // A panicked reaper must not leave a Running ghost. Its JoinHandle is
        // the only supervisor; no second lifecycle registry is introduced.
        tokio::spawn(async move {
            if reaper.await.is_ok() {
                return;
            }
            reaper_identity.kill_tree();
            let mut st = supervisor_reg.lock().await;
            if let Some(task) = st.tasks.get_mut(&supervisor_tid) {
                task.status = BackgroundTaskStatus::Unknown;
                task.finished = Some(Instant::now());
                task.identity = None;
                task.sandbox_scratch.take();
                task.done.notify_waiters();
                task.changed.notify_waiters();
                let _ = supervisor_events.send(BackgroundTaskEvent::Exited {
                    owner_scope: task.owner_scope.clone(),
                    task: snapshot(task),
                });
            }
            if let Some(kod) = supervisor_kill_on_drop.upgrade() {
                kod.remove(&supervisor_tid);
            }
        });

        Ok(id)
    }

    /// One atomic process/log fact. Persisting separately read cursors and logs
    /// can corrupt archive offsets when an output pump truncates between reads.
    pub(crate) async fn process_fact(
        &self,
        id: &str,
    ) -> Option<(BackgroundTaskSnapshot, Option<u32>, u64, usize)> {
        let state = self.inner.lock().await;
        state.tasks.get(id).map(|task| {
            let pid = task.identity.map(|identity| {
                #[cfg(unix)]
                {
                    identity.pgid() as u32
                }
                #[cfg(not(unix))]
                {
                    identity.pid()
                }
            });
            (snapshot(task), pid, task.log_end, task.log_prefix_len)
        })
    }

    pub async fn get(&self, id: &str) -> Option<BackgroundTaskSnapshot> {
        let st = self.inner.lock().await;
        st.tasks.get(id).map(|task| {
            let mut snap = snapshot(task);
            st.attach_readiness(&mut snap);
            snap
        })
    }

    /// Inspect ownership without reconciling terminal facts, acknowledging them,
    /// advancing a log cursor, or consuming a settlement report.
    pub async fn peek_task_owner(&self, id: &str) -> Result<Option<String>, String> {
        if id.starts_with("host-") {
            return Ok(self
                .host_client()
                .await?
                .get_unrestricted(id)
                .await?
                .owner_scope);
        }
        let state = self.inner.lock().await;
        state
            .tasks
            .get(id)
            .map(|task| task.owner_scope.clone())
            .ok_or_else(|| format!("unknown task `{id}`"))
    }

    /// Inspect ownership and any active user terminal without consuming output.
    pub async fn peek_task_control(
        &self,
        id: &str,
    ) -> Result<(Option<String>, Option<ResourceIdentity>), String> {
        if id.starts_with("host-") {
            return self.host_client().await?.peek_task_control(id).await;
        }
        self.peek_local_control(id, id).await
    }

    pub(crate) async fn peek_local_control(
        &self,
        id: &str,
        public_id: &str,
    ) -> Result<(Option<String>, Option<ResourceIdentity>), String> {
        let state = self.inner.lock().await;
        let task = state
            .tasks
            .get(id)
            .ok_or_else(|| format!("unknown task `{public_id}`"))?;
        let terminal = if task.status.is_active() && task.is_user_terminal() {
            Some(
                self.task_identity(task, public_id)
                    .ok_or("terminal has no process identity")?,
            )
        } else {
            None
        };
        Ok((task.owner_scope.clone(), terminal))
    }

    /// Resolve local task creation and ownership proof without consuming output.
    /// Hosted tasks require host incarnation proof and currently earn no grant.
    pub async fn resource_identity(
        &self,
        id: &str,
    ) -> Result<Option<leveler_coding_grants::ResourceIdentity>, String> {
        if id.starts_with("host-") {
            return Ok(None);
        }
        let state = self.inner.lock().await;
        let task = state
            .tasks
            .get(id)
            .ok_or_else(|| format!("unknown task `{id}`"))?;
        // A user PTY must never earn a reusable control grant.
        if task.is_user_terminal() {
            return Ok(None);
        }
        Ok(self.task_identity(task, id))
    }

    fn task_identity(&self, task: &TaskInner, public_id: &str) -> Option<ResourceIdentity> {
        let pid = task.pid?;
        Some(ResourceIdentity::BackgroundTask {
            runtime: self.instance_identity.to_string(),
            task_id: public_id.to_owned(),
            owner: task
                .owner_scope
                .clone()
                .unwrap_or_else(|| format!("runtime:{}", self.instance_identity)),
            process_identity: format!("{}:{}:{pid}", self.instance_identity, task.id),
        })
    }

    pub async fn get_owned(&self, id: &str, owner: &str) -> Result<BackgroundTaskSnapshot, String> {
        self.get_authorized(id, owner, false).await
    }

    /// Record that a caller OBSERVED this task's own output signalling
    /// readiness. The process keeps running: this is not an exit, not a
    /// health check, and never a substitute for waiting on a finite task.
    ///
    /// The first observation wins, so a later pattern cannot rewrite the
    /// evidence the UI already showed. A terminal task refuses: readiness is a
    /// running fact.
    pub async fn mark_ready_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
        evidence: &str,
    ) -> Result<TaskReadiness, String> {
        let evidence = readiness_evidence(evidence)?;
        // Authorization and the real status come from the same read path every
        // other caller uses; the overlay below never invents a task.
        let snapshot = self.get_authorized(id, owner, unrestricted).await?;
        if snapshot.status.is_terminal() {
            return Err(format!(
                "task `{id}` already finished; readiness is a running fact"
            ));
        }
        let ready = TaskReadiness {
            evidence,
            elapsed_ms: snapshot.duration_ms,
        };
        {
            let mut st = self.inner.lock().await;
            if let Some(existing) = st.readiness.get(id) {
                return Ok(existing.clone());
            }
            st.readiness.insert(id.to_string(), ready.clone());
        }
        let _ = self.lifecycle_events.send(BackgroundTaskEvent::Ready {
            owner_scope: snapshot.owner_scope,
            task_id: id.to_string(),
            evidence: ready.evidence.clone(),
            elapsed_ms: ready.elapsed_ms,
        });
        Ok(ready)
    }

    /// The readiness observed for one task, if any. Read-only.
    pub async fn readiness_of(&self, id: &str) -> Option<TaskReadiness> {
        self.inner.lock().await.readiness.get(id).cloned()
    }

    /// The trusted tool and Goal attribution retained at task admission.
    pub fn hosted_task_origin(&self, id: &str, owner: &str) -> Option<BackgroundTaskOrigin> {
        if !id.starts_with("host-") {
            return None;
        }
        let admission = self.journal().ok()?.read(id).ok()?;
        (admission.owner == owner).then_some(admission.origin)
    }

    pub async fn get_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
    ) -> Result<BackgroundTaskSnapshot, String> {
        if id.starts_with("host-") {
            let client = self.host_client().await?;
            let task = if unrestricted {
                client.get_unrestricted(id).await?
            } else {
                client.get_owned(id, owner).await?
            };
            if task.status.is_terminal() {
                match self.settle_hosted_terminal(id).await {
                    Ok(true) => {
                        if unrestricted {
                            client.acknowledge_unrestricted(id).await?;
                        } else {
                            client.acknowledge(id, owner).await?;
                        };
                    }
                    Ok(false) => {
                        tracing::warn!(
                            task = %id,
                            "terminal hosted fact is not proven; write reservation retained"
                        );
                    }
                    Err(error) if reconciliation_in_progress(&error) => {
                        tracing::debug!(
                            task = %id,
                            %error,
                            "settlement is being committed by another observer; reading the fact"
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            let ready = self.inner.lock().await.readiness.get(id).cloned();
            let mut task = task;
            if task.ready.is_none() {
                task.ready = ready;
            }
            return Ok(task);
        }
        let st = self.inner.lock().await;
        let task = st
            .tasks
            .get(id)
            .ok_or_else(|| format!("unknown task `{id}`"))?;
        if !unrestricted {
            check_owner(task, owner)?;
        }
        let mut snap = snapshot(task);
        st.attach_readiness(&mut snap);
        Ok(snap)
    }

    pub async fn wait_owned(
        &self,
        id: &str,
        owner: &str,
        timeout: Option<Duration>,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskSnapshot, String> {
        self.wait_authorized(id, owner, false, timeout, cancellation)
            .await
    }

    pub async fn wait_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
        timeout: Option<Duration>,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskSnapshot, String> {
        if id.starts_with("host-") {
            let deadline = timeout.map(|t| tokio::time::Instant::now() + t);
            loop {
                let task = self.get_authorized(id, owner, unrestricted).await?;
                if task.status.is_terminal()
                    || task.command_already_failed()
                    || deadline.is_some_and(|d| tokio::time::Instant::now() >= d)
                {
                    return Ok(task);
                }
                tokio::select! { _ = cancellation.cancelled() => return Err("wait cancelled".into()), _ = tokio::time::sleep(Duration::from_millis(50)) => {} }
            }
        }
        // Task IDs are never reused and owner_scope is immutable. The wait
        // subscribes only after this locked authorization; observation checks
        // ownership again before delivering bytes or advancing a cursor.
        self.get_authorized(id, owner, unrestricted).await?;
        self.wait(id, timeout, cancellation).await
    }

    /// Record that an `until: exit` wait expired on a still-running task and
    /// return the running total for that task.
    ///
    /// Counting is the registry's job because the fact must outlive the call
    /// that observed it: a repeat is only recognizable against a prior one.
    pub async fn note_expired_exit_wait_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
    ) -> Result<u32, String> {
        if id.starts_with("host-") {
            // A hosted record's snapshot already carries its own count; the
            // runtime keeps no second copy it could increment.
            let snap = self.get_authorized(id, owner, unrestricted).await?;
            return Ok(snap.expired_exit_waits);
        }
        let mut st = self.inner.lock().await;
        let task = st
            .tasks
            .get_mut(id)
            .ok_or_else(|| format!("unknown task `{id}`"))?;
        if !unrestricted {
            check_owner(task, owner)?;
        }
        task.expired_exit_waits = task.expired_exit_waits.saturating_add(1);
        Ok(task.expired_exit_waits)
    }

    /// Wait for a terminal status OR new output, without consuming a reader
    /// cursor.
    ///
    /// [`Self::wait`] wakes only on the task's end, so a caller that also has to
    /// notice output cannot use it to bound a long wait: it would sit out the
    /// whole interval on a task that is talking. This registers on the task's
    /// change notification AND compares the output length across the wait, so a
    /// notification that arrives between two registrations cannot be lost — a
    /// lost wake-up here means a caller waits its full bound on output it should
    /// have seen immediately.
    pub async fn wait_or_output_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskSnapshot, String> {
        if id.starts_with("host-") {
            // A hosted record is observed through the Execution Host; the
            // runtime keeps no local copy of its output position.
            self.get_authorized(id, owner, unrestricted).await?;
            return self
                .wait_owned(id, owner, Some(timeout), cancellation)
                .await;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let mut output_at_start = None;
        loop {
            if cancellation.is_cancelled() {
                return Err("wait cancelled".into());
            }
            let mut st = self.inner.lock().await;
            let task = st
                .tasks
                .get_mut(id)
                .ok_or_else(|| format!("unknown task `{id}`"))?;
            if !unrestricted {
                check_owner(task, owner)?;
            }
            let output_at_start = *output_at_start.get_or_insert(task.log_end);
            let grew = task.log_end > output_at_start;
            if task.status != BackgroundTaskStatus::Running
                || launcher_failed(task)
                || grew
                || tokio::time::Instant::now() >= deadline
            {
                let mut snap = snapshot(task);
                st.readiness
                    .get(id)
                    .cloned()
                    .into_iter()
                    .for_each(|ready| snap.ready = Some(ready));
                return Ok(snap);
            }
            // Two notifications carry two different facts: `changed` is new
            // output, `done` is the terminal transition (or a launcher that
            // already failed while its descendants keep the group alive). This
            // caller waits for either, so it subscribes to both.
            let changed = task.changed.clone();
            let done = task.done.clone();
            let notified = changed.notified();
            let finished = done.notified();
            tokio::pin!(notified);
            tokio::pin!(finished);
            notified.as_mut().enable();
            finished.as_mut().enable();
            drop(st);
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err("wait cancelled".into()),
                _ = &mut notified => {},
                _ = &mut finished => {},
                _ = tokio::time::sleep_until(deadline) => {},
            }
        }
    }

    pub async fn take_settlement_owned(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<Option<BackgroundSettlement>, String> {
        self.take_settlement_authorized(id, owner, false).await
    }

    pub async fn take_settlement_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
    ) -> Result<Option<BackgroundSettlement>, String> {
        if id.starts_with("host-") {
            let task = self.get_authorized(id, owner, unrestricted).await?;
            if !task.status.is_terminal() {
                return Ok(None);
            }
            return Ok(self.journal()?.read(id)?.settlement);
        }
        let mut st = self.inner.lock().await;
        let task = st
            .tasks
            .get_mut(id)
            .ok_or_else(|| format!("unknown task `{id}`"))?;
        if !unrestricted {
            check_owner(task, owner)?;
        }
        if task.settlement_reported {
            return Ok(None);
        }
        let settlement = task.settlement.clone();
        if settlement.is_some() {
            task.settlement_reported = true;
        }
        Ok(settlement)
    }

    /// End a writer's processes before its path ownership can be released.
    /// Failure keeps the writer's ownership live; signalling alone is not proof.
    pub async fn settle_writer(&self, owner: &str, writer: &str) -> Result<(), String> {
        let ids: Vec<String> = {
            let st = self.inner.lock().await;
            st.tasks
                .values()
                .filter(|task| {
                    task.owner_scope.as_deref() == Some(owner)
                        && task.writer_scope == writer
                        && task.status.is_active()
                })
                .map(|task| task.id.clone())
                .collect()
        };
        // Hosted services retain their durable namespace independently of a
        // writer token. write_conflicts/foreign_write_paths consult the journal
        // even after this writer retires; cleanup must not change their lifetime.
        for id in &ids {
            self.kill_owned(id, owner).await?;
        }
        for id in &ids {
            let state = self
                .wait_owned(
                    id,
                    owner,
                    Some(Duration::from_secs(5)),
                    &CancellationToken::new(),
                )
                .await?;
            if !state.status.is_terminal() {
                return Err(format!("background task `{id}` has not finished settling"));
            }
        }
        Ok(())
    }

    /// Live workloads retain their namespace until settlement. The ownership
    /// authority checks this before granting overlapping paths to a new writer.
    ///
    /// The workspace is shared by every session in this runtime, so a live
    /// task from another session is as real a writer as one from this session.
    pub async fn write_conflicts(&self, _owner: &str, paths: &[String]) -> Vec<String> {
        let st = self.inner.lock().await;
        let mut conflicts = st
            .tasks
            .values()
            .filter(|task| {
                task.status.is_active()
                    && paths
                        .iter()
                        .any(|path| scope_overlaps(&task.write_scope, &task.cwd, path))
            })
            .map(|task| task.id.clone())
            .collect::<Vec<_>>();
        drop(st);
        if let Some(config) = &self.execution_host {
            match self.journal().and_then(|j| j.pending()) {
                Ok(tasks) => conflicts.extend(
                    tasks
                        .into_iter()
                        .filter(|t| {
                            paths
                                .iter()
                                .any(|p| scope_overlaps(&t.write_scope, &config.repo_root, p))
                        })
                        .map(|t| t.task_id),
                ),
                Err(e) => {
                    tracing::error!("could not establish hosted write ownership: {e}");
                    conflicts.push(format!("hosted write ownership unavailable: {e}"));
                }
            }
        }
        conflicts
    }

    /// Every live or unresolved write reservation this call must respect.
    ///
    /// `owner`/`writer` identify the caller. A task is that writer's own
    /// namespace only when BOTH identities match; a sibling writer in the same
    /// session and any writer in another session are foreign. A recovered
    /// reservation has no known change set and is foreign to everyone.
    ///
    /// `Err` means ownership is unknowable (the semantic journal is corrupt or
    /// unreadable). Callers must fail closed for mutating work; there is no
    /// safe empty answer.
    pub async fn write_reservations(
        &self,
        owner: &str,
        writer: &str,
    ) -> Result<Vec<WriteReservation>, String> {
        let state = self.inner.lock().await;
        let mut reservations: Vec<WriteReservation> = state
            .tasks
            .values()
            .filter(|task| {
                task.status.is_active()
                    && !(task.owner_scope.as_deref() == Some(owner) && task.writer_scope == writer)
            })
            .map(|task| WriteReservation {
                task_id: task.id.clone(),
                owner: task.owner_scope.clone().unwrap_or_default(),
                writer: task.writer_scope.clone(),
                recovered: false,
                write_scope: task.write_scope.clone(),
                workspace_root: task.cwd.clone(),
            })
            .collect();
        drop(state);
        if let Some(config) = &self.execution_host {
            let pending = self.journal().and_then(|j| j.pending())?;
            for task in pending {
                if reservations
                    .iter()
                    .any(|reservation| reservation.task_id == task.task_id)
                {
                    continue;
                }
                if task.recovered || task.owner != owner || task.writer != writer {
                    reservations.push(WriteReservation {
                        task_id: task.task_id,
                        owner: task.owner,
                        writer: task.writer,
                        recovered: task.recovered,
                        write_scope: task.write_scope,
                        workspace_root: config.repo_root.clone(),
                    });
                }
            }
        }
        reservations.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        Ok(reservations)
    }

    /// The actual namespaces still leased by other writers, including writers
    /// from an earlier turn whose cleanup did not complete. The current host's
    /// ownership map may be new; active process capabilities remain authoritative.
    pub async fn foreign_write_paths(&self, owner: &str, writer: &str) -> Vec<String> {
        match self.write_reservations(owner, writer).await {
            Ok(reservations) => reservations_to_paths(&reservations),
            Err(error) => {
                tracing::error!("could not establish hosted write ownership: {error}");
                vec![".".into()]
            }
        }
    }

    /// Subscribe to authoritative process lifecycle transitions.
    pub fn subscribe(&self) -> broadcast::Receiver<BackgroundTaskEvent> {
        self.lifecycle_events.subscribe()
    }

    /// Deliver the mutation report once without consuming the terminal facts.
    /// Independent observers must still see a rejected mutation as failure.
    pub async fn take_settlement(&self, id: &str) -> Option<BackgroundSettlement> {
        let mut st = self.inner.lock().await;
        let task = st.tasks.get_mut(id)?;
        if task.settlement_reported {
            return None;
        }
        let settlement = task.settlement.clone()?;
        task.settlement_reported = true;
        Some(settlement)
    }

    /// Settle a terminal hosted task's write reservation when its durable
    /// record proves the exit; `Ok(None)` keeps the reservation.
    ///
    /// Hosted tasks settle through the semantic journal because the process
    /// outlives the runtime that admitted it. This is the registry-level entry
    /// for callers outside the process paths (for example publishing a durable
    /// terminal fact): a terminal status alone never authorizes the diff, so an
    /// `Unknown` record whose process may still exist is not settled here.
    pub async fn reconcile_settlement(
        &self,
        id: &str,
    ) -> Result<Option<BackgroundSettlement>, String> {
        if !id.starts_with("host-") {
            return Err(format!(
                "task `{id}` is not hosted; it settles in its reaper"
            ));
        }
        let config = self
            .execution_host
            .as_ref()
            .ok_or("persistent execution is not configured")?;
        settle_proven_hosted_record(config, id).await
    }

    /// The workspace paths this still-running task has changed since its spawn
    /// baseline, without stopping it or consuming any terminal settlement.
    ///
    /// `Ok(None)` means the runtime cannot establish a set: the task is not
    /// active, it had no mutation baseline (read-only or unaccounted), or the
    /// task record has no baseline yet. `Some(vec![])` is an observed empty
    /// set. A diff failure is an error, not an empty set.
    pub async fn live_changes_for(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
    ) -> Result<Option<Vec<String>>, String> {
        if id.starts_with("host-") {
            let record = self.journal()?.read(id)?;
            if !unrestricted && record.owner != owner {
                return Err("background task is not owned by this session".into());
            }
            let Some(baseline) = record.baseline.as_ref() else {
                return Ok(None);
            };
            return crate::snapshot::WorkspaceSnapshot::changed_since_for_scope(
                &baseline.workspace_root,
                &baseline.snapshot,
                &baseline.write_scope,
            )
            .await
            .map(Some)
            .map_err(|error| {
                format!("could not diff the workspace while task `{id}` runs: {error}")
            });
        }
        let baseline = {
            let st = self.inner.lock().await;
            let task = st
                .tasks
                .get(id)
                .ok_or_else(|| format!("unknown task `{id}`"))?;
            if !unrestricted {
                check_owner(task, owner)?;
            }
            if !task.status.is_active() {
                return Ok(None);
            }
            task.mutation_baseline.clone()
        };
        let Some(baseline) = baseline else {
            return Ok(None);
        };
        crate::snapshot::WorkspaceSnapshot::changed_since_for_scope(
            &baseline.workspace_root,
            &baseline.snapshot,
            &baseline.write_scope,
        )
        .await
        .map(Some)
        .map_err(|error| format!("could not diff the workspace while task `{id}` runs: {error}"))
    }

    /// The workspace paths a terminal task's settlement observed changing in
    /// its admitted namespace, WITHOUT consuming the one-time report a
    /// `wait_task` reader receives.
    ///
    /// `Ok(None)` means the runtime could not establish a change set: the task
    /// is not terminal or not settled, no mutation baseline existed, or the
    /// diff failed. A caller must keep that uncertainty — it is not the same
    /// fact as `Some(vec![])`, which is an observed empty change set.
    pub async fn settlement_changes_for(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
    ) -> Result<Option<Vec<String>>, String> {
        if id.starts_with("host-") {
            let record = self.journal()?.read(id)?;
            if !unrestricted && record.owner != owner {
                return Err("background task is not owned by this session".into());
            }
            // A task admitted without a baseline has no change set at all; the
            // journal's empty `modified` plus its note means UNKNOWN, not "no
            // change". Only a diffed baseline yields a reportable set.
            if record.baseline.is_none() {
                return Ok(None);
            }
            return Ok(record.settlement.map(|settlement| settlement.modified));
        }
        let st = self.inner.lock().await;
        let task = st
            .tasks
            .get(id)
            .ok_or_else(|| format!("unknown task `{id}`"))?;
        if !unrestricted {
            check_owner(task, owner)?;
        }
        // A failed diff is recorded as an empty list plus a note; it is not an
        // observation that the workspace stayed unchanged.
        match task.settlement.as_ref() {
            Some(settlement) if settlement.note.is_none() => Ok(Some(settlement.modified.clone())),
            _ => Ok(None),
        }
    }

    pub async fn wait(
        &self,
        id: &str,
        timeout: Option<Duration>,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskSnapshot, String> {
        if id.starts_with("host-") {
            let record = self.journal()?.read(id)?;
            return Box::pin(self.wait_owned(id, &record.owner, timeout, cancellation)).await;
        }
        let notify = {
            let st = self.inner.lock().await;
            let task = st
                .tasks
                .get(id)
                .ok_or_else(|| format!("unknown task `{id}`"))?;
            if task.status.is_terminal() || launcher_failed(task) {
                return Ok(snapshot(task));
            }
            task.done.clone()
        };
        // Register before the final state check. `notify_waiters` does not
        // retain a permit, so registering afterwards can lose completion.
        let wait_fut = notify.notified();
        tokio::pin!(wait_fut);
        wait_fut.as_mut().enable();
        {
            let st = self.inner.lock().await;
            if let Some(task) = st.tasks.get(id)
                && (task.status.is_terminal() || launcher_failed(task))
            {
                return Ok(snapshot(task));
            }
        }
        if let Some(t) = timeout {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err("wait cancelled".into()),
                _ = &mut wait_fut => {}
                _ = tokio::time::sleep(t) => {
                    // Interval elapsed: return current snapshot. Do not kill
                    // the process. A still-running status is truthful, not an
                    // error — the waiter gets control back.
                    return self
                        .get(id)
                        .await
                        .ok_or_else(|| format!("task `{id}` disappeared"));
                }
            }
        } else {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err("wait cancelled".into()),
                _ = &mut wait_fut => {}
            }
        }
        self.get(id)
            .await
            .ok_or_else(|| format!("task `{id}` disappeared"))
    }

    /// Wait for unread output, a non-running status, or the bounded interval.
    /// Registration, cursor validation and delivery share the task lock, so
    /// output cannot land in a gap between checking and subscribing. Explicit
    /// cursors never consume the convenience reader's position. Completion-only
    /// consumers continue to use `wait`; log arrival must not settle a process.
    pub async fn observe(
        &self,
        id: &str,
        cursor: Option<u64>,
        max_bytes: usize,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskObservation, String> {
        self.observe_scoped(id, None, cursor, max_bytes, timeout, cancellation)
            .await
    }

    pub async fn observe_owned(
        &self,
        id: &str,
        owner: &str,
        cursor: Option<u64>,
        max_bytes: usize,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskObservation, String> {
        self.observe_scoped(id, Some(owner), cursor, max_bytes, timeout, cancellation)
            .await
    }

    pub async fn observe_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
        cursor: Option<u64>,
        max_bytes: usize,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskObservation, String> {
        self.observe_scoped(
            id,
            if unrestricted { None } else { Some(owner) },
            cursor,
            max_bytes,
            timeout,
            cancellation,
        )
        .await
    }

    async fn observe_scoped(
        &self,
        id: &str,
        owner: Option<&str>,
        cursor: Option<u64>,
        max_bytes: usize,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<BackgroundTaskObservation, String> {
        if id.starts_with("host-") {
            let client = self.host_client().await?;
            let mut result = tokio::select! {
                _ = cancellation.cancelled() => return Err("wait cancelled".into()),
                result = async { match owner { Some(owner) => client.observe_owned(id, owner, cursor, max_bytes, timeout).await, None => client.observe_unrestricted(id, cursor, max_bytes, timeout).await } } => result?,
            };
            if result.snapshot.status.is_terminal() {
                match self.journal()?.reconcile(id).await {
                    Ok(settlement) => {
                        result.settlement = Some(settlement);
                        match owner {
                            Some(owner) => client.acknowledge(id, owner).await?,
                            None => client.acknowledge_unrestricted(id).await?,
                        };
                    }
                    Err(error) if reconciliation_in_progress(&error) => {
                        tracing::debug!(
                            task = %id,
                            %error,
                            "settlement is being committed by another observer; returning the exit fact"
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            if result.snapshot.ready.is_none() {
                result.snapshot.ready = self.inner.lock().await.readiness.get(id).cloned();
            }
            return Ok(result);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if cancellation.is_cancelled() {
                return Err("wait cancelled".into());
            }
            let mut st = self.inner.lock().await;
            let ready = st.readiness.get(id).cloned();
            let task = st
                .tasks
                .get_mut(id)
                .ok_or_else(|| format!("unknown task `{id}`"))?;
            if let Some(owner) = owner {
                check_owner(task, owner)?;
            }
            let mut position = cursor.unwrap_or(task.default_log_cursor);
            if position > task.log_end {
                return Err(format!(
                    "log cursor {position} is beyond task `{id}` output"
                ));
            }
            if position < task.log_end
                || task.status != BackgroundTaskStatus::Running
                || tokio::time::Instant::now() >= deadline
            {
                let (log, dropped_bytes) = take_log_delta(
                    &task.log,
                    task.log_end,
                    task.log_prefix_len,
                    &mut position,
                    max_bytes,
                )?;
                if cursor.is_none() {
                    task.default_log_cursor = position;
                }
                let mut snapshot = snapshot_with_log(task, log);
                if snapshot.ready.is_none() {
                    snapshot.ready = ready;
                }
                return Ok(BackgroundTaskObservation {
                    snapshot,
                    settlement: task.settlement.clone(),
                    dropped_bytes,
                    next_cursor: position,
                    log_remaining: position < task.log_end,
                });
            }
            // Two notifications carry two different facts: `changed` is new
            // output, `done` is the terminal transition (or a launcher that
            // already failed while its descendants keep the group alive). A
            // caller waiting for either must subscribe to both, or it sits out
            // the interval on a task that has already ended.
            let changed = task.changed.clone();
            let done = task.done.clone();
            let notified = changed.notified();
            let finished = done.notified();
            tokio::pin!(notified);
            tokio::pin!(finished);
            notified.as_mut().enable();
            finished.as_mut().enable();
            drop(st);
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err("wait cancelled".into()),
                _ = &mut notified => {},
                _ = &mut finished => {},
                _ = tokio::time::sleep_until(deadline) => {},
            }
        }
    }

    /// Kill every non-terminal task regardless of owner. Used on runtime
    /// shutdown paths where Drop-based reaping may never run (R004 F7).
    /// How many background tasks are still alive.
    ///
    /// A runtime is not idle just because no turn is running: the wait_task
    /// incident was a `cargo check` that outlived its turn by half an hour,
    /// and replacing the process under it would have thrown that work away.
    pub async fn alive_count(&self) -> usize {
        self.inner
            .lock()
            .await
            .tasks
            .values()
            .filter(|t| t.status.is_active())
            .count()
    }

    /// Every active task across all scopes, oldest first.
    ///
    /// This is the read-only blocker list a retiring runtime reports: it is
    /// the SAME `is_active` predicate `alive_count` counts, so a client can
    /// never be shown a task the drain does not also wait on. It carries no
    /// authority — stopping a task still goes through the session-scoped
    /// runtime command.
    pub async fn active_snapshots(&self) -> Vec<BackgroundTaskSnapshot> {
        let st = self.inner.lock().await;
        let mut active: Vec<&TaskInner> =
            st.tasks.values().filter(|t| t.status.is_active()).collect();
        active.sort_by_key(|t| t.started);
        active.into_iter().map(snapshot).collect()
    }

    pub async fn kill_all(&self) -> usize {
        let mut ids: Vec<String> = {
            let st = self.inner.lock().await;
            st.tasks
                .values()
                .filter(|t| !t.status.is_terminal())
                .map(|t| t.id.clone())
                .collect()
        };
        // Goal-lifetime work is owned by this runtime generation even when the
        // host supervises its process: a graceful runtime shutdown ends it.
        // Session/Runtime/Persistent services are deliberately left alive.
        //
        // "This generation" is literal: a goal task another boot admitted is
        // already owner-lost and must not be killed by an unrelated shutdown.
        // Legacy records without attribution keep the previous contract.
        if let Some(config) = &self.execution_host
            && let Ok(client) =
                crate::execution_host::ExecutionHostClient::connect(config.clone()).await
            && let Ok(tasks) = client.list().await
        {
            let current_boot = self.owner_boot_wire();
            ids.extend(
                tasks
                    .into_iter()
                    .filter(|task| Self::quit_owns_hosted_task(task, current_boot.as_deref()))
                    .map(|task| task.snapshot.id),
            );
        }
        let mut n = 0;
        for id in ids {
            if self.kill(&id).await.is_ok() {
                n += 1;
            }
        }
        n
    }

    /// Kill every non-terminal task owned by `scope` (best-effort; errors on
    /// individual tasks are ignored). Returns how many tasks were signalled.
    pub async fn kill_scope(&self, scope: &str) -> usize {
        let ids = self.active_ids_for_scope(scope).await;
        let mut n = 0;
        for id in ids {
            if self.kill(&id).await.is_ok() {
                n += 1;
            }
        }
        n
    }

    /// Snapshot the active process identities owned by one scope. Terminal
    /// settlement captures this list before publishing completion, then may
    /// reap exactly these ids afterwards without touching work admitted by a
    /// later turn in the same session.
    pub async fn active_ids_for_scope(&self, scope: &str) -> Vec<String> {
        {
            let st = self.inner.lock().await;
            st.tasks
                .values()
                .filter(|t| t.owner_scope.as_deref() == Some(scope) && !t.status.is_terminal())
                .map(|t| t.id.clone())
                .collect()
        }
    }

    /// Snapshot the tasks that are genuinely still live for one session.
    ///
    /// Reconnect projections use this rather than replaying task-start events:
    /// the registry owns process lifecycle truth, while terminal records are
    /// retained only for later `get`/`wait` calls.
    pub async fn active_snapshots_for_scope(&self, scope: &str) -> Vec<BackgroundTaskSnapshot> {
        let mut snapshots = {
            let st = self.inner.lock().await;
            st.tasks
                .values()
                .filter(|task| {
                    task.owner_scope.as_deref() == Some(scope) && task.status.is_active()
                })
                .map(|task| {
                    let mut snap = snapshot(task);
                    st.attach_readiness(&mut snap);
                    snap
                })
                .collect::<Vec<_>>()
        };
        // A resumed turn must see the same task that survived the crash. Its
        // process fact lives in the independent host, not in this registry.
        // Read-only: use `list` rather than the reconciling snapshot path so a
        // turn projection never acknowledges or settles anything.
        if let Some(config) = &self.execution_host
            && let Ok(client) =
                crate::execution_host::ExecutionHostClient::connect(config.clone()).await
        {
            match client.list().await {
                Ok(tasks) => snapshots.extend(
                    tasks
                        .into_iter()
                        .filter(|task| {
                            task.snapshot.owner_scope.as_deref() == Some(scope)
                                && task.snapshot.status.is_active()
                        })
                        .map(|task| task.snapshot),
                ),
                Err(error) => {
                    tracing::warn!(%error, "could not read active supervised tasks for a turn")
                }
            }
        }
        snapshots.sort_by(|a, b| a.id.cmp(&b.id));
        snapshots
    }

    /// Detach an immutable cleanup ticket for one scope. The registry never
    /// holds its lock across process I/O, so this synchronization is bounded
    /// to an in-memory snapshot; process signalling happens only when the
    /// caller settles the ticket later.
    pub async fn detach_cleanup(
        &self,
        scope: &str,
        goal_id: Option<&GoalId>,
    ) -> BackgroundCleanupTicket {
        let mut ids = {
            let st = self.inner.lock().await;
            st.tasks
                .values()
                .filter(|task| {
                    task.owner_scope.as_deref() == Some(scope)
                        && task.origin.goal_id.as_ref() == goal_id
                        && task.lifetime == BackgroundTaskLifetime::Goal
                        && !task.status.is_terminal()
                })
                .map(|task| task.id.clone())
                .collect::<Vec<_>>()
        };
        // Goal-lifetime work is supervised by the independent host too. Its
        // records are not in this registry, so the ticket must come from the
        // host; otherwise completing the goal would leave its process behind.
        if let Some(config) = &self.execution_host
            && let Ok(client) =
                crate::execution_host::ExecutionHostClient::connect(config.clone()).await
            && let Ok(tasks) = client.list().await
        {
            ids.extend(
                tasks
                    .into_iter()
                    .filter(|task| {
                        task.lifetime == BackgroundTaskLifetime::Goal
                            && task.snapshot.owner_scope.as_deref() == Some(scope)
                            && task.snapshot.goal_id.as_ref() == goal_id
                            && task.snapshot.status.is_active()
                    })
                    .map(|task| task.snapshot.id),
            );
        }
        BackgroundCleanupTicket {
            registry: self.clone(),
            ids,
        }
    }

    fn invalidate_hosted_scope_cache(&self) {
        if let Ok(mut cache) = self.hosted_scope_cache.lock() {
            *cache = None;
        }
    }

    /// Best-effort non-blocking answer to "does this session own any task
    /// record (active or terminal)?". `None` means the registry lock was
    /// contended; the caller must treat that as "cannot prove absence".
    pub fn try_has_tasks_for_scope(&self, scope: &str) -> Option<bool> {
        let Ok(st) = self.inner.try_lock() else {
            return None;
        };
        if st
            .tasks
            .values()
            .any(|task| task.owner_scope.as_deref() == Some(scope))
        {
            return Some(true);
        }
        // A supervised task's record lives in the Execution Host, not in this
        // local map. The monitor registry carries its session owner while this
        // generation watches it; after a restart the host archive is the
        // durable fact. An unreadable archive cannot prove absence.
        let Ok(monitored) = self.hosted_monitors.try_lock() else {
            return None;
        };
        if monitored.values().any(|owner| owner == scope) {
            return Some(true);
        }
        drop(monitored);
        let Some(config) = &self.execution_host else {
            return Some(false);
        };
        let now = std::time::Instant::now();
        if let Ok(cache) = self.hosted_scope_cache.lock()
            && let Some((read_at, scopes)) = cache.as_ref()
            && now.duration_since(*read_at) < std::time::Duration::from_secs(2)
        {
            return Some(scopes.contains(scope));
        }
        let Ok(records) = crate::execution_host::HostRecords::read(&config.state_dir) else {
            return None;
        };
        let scopes: std::collections::HashSet<String> = records
            .tasks()
            .iter()
            .filter_map(|task| task.snapshot.owner_scope.clone())
            .collect();
        let found = scopes.contains(scope);
        if let Ok(mut cache) = self.hosted_scope_cache.lock() {
            *cache = Some((now, scopes));
        }
        Some(found)
    }

    /// Best-effort non-blocking answer to "could the task lifecycle tools be
    /// needed for this session?" True when this session owns any task record,
    /// or when another writer still holds a live/unsettled reservation in this
    /// workspace: a write refusal names that task id, so the model must be able
    /// to see and call `get_task` / `wait_task` / `kill_task` even before it
    /// has started a task of its own. `None` means the state could not be
    /// established; the caller must advertise rather than prove absence.
    pub fn try_may_need_lifecycle_tools(&self, scope: &str) -> Option<bool> {
        match self.try_has_tasks_for_scope(scope) {
            Some(true) => return Some(true),
            None => return None,
            Some(false) => {}
        }
        let Ok(state) = self.inner.try_lock() else {
            return None;
        };
        if state.tasks.values().any(|task| task.status.is_active()) {
            return Some(true);
        }
        drop(state);
        let Some(config) = &self.execution_host else {
            return Some(false);
        };
        let semantic_dir = config.semantic_dir();
        if !semantic_dir.exists() {
            return Some(false);
        }
        match self.journal().and_then(|journal| journal.pending()) {
            Ok(pending) => Some(!pending.is_empty()),
            // An unreadable journal cannot prove there is no reservation; keep
            // the lifecycle tools available to inspect what a refusal names.
            Err(_) => None,
        }
    }

    /// Best-effort non-blocking scope inspection for diagnostics and tests.
    pub fn try_active_ids_for_scope(&self, scope: &str) -> Option<Vec<String>> {
        let Ok(st) = self.inner.try_lock() else {
            return None;
        };
        Some(
            st.tasks
                .values()
                .filter(|t| t.owner_scope.as_deref() == Some(scope) && !t.status.is_terminal())
                .map(|t| t.id.clone())
                .collect(),
        )
    }

    pub async fn kill(&self, id: &str) -> Result<BackgroundTaskSnapshot, String> {
        self.kill_scoped(id, None, StopAuthority::Direct).await
    }

    pub async fn kill_owned(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<BackgroundTaskSnapshot, String> {
        self.kill_scoped(id, Some(owner), StopAuthority::Direct)
            .await
    }

    pub async fn kill_authorized(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
    ) -> Result<BackgroundTaskSnapshot, String> {
        self.kill_scoped(
            id,
            if unrestricted { None } else { Some(owner) },
            StopAuthority::Direct,
        )
        .await
    }

    /// An ownership exemption for ordinary tasks never implies authority over
    /// an interactive terminal, even when the caller owns the same session.
    pub async fn kill_for_agent(
        &self,
        id: &str,
        owner: &str,
        unrestricted: bool,
        policy: Option<&crate::ResolvedExecutionPolicy>,
    ) -> Result<BackgroundTaskSnapshot, String> {
        use crate::{AuthorizationEvidence, PermissionProfile};
        let authority = match policy.map(|policy| &policy.authorization) {
            Some(AuthorizationEvidence::Policy {
                profile: PermissionProfile::FullAccess,
            }) => {
                return self.kill_authorized(id, owner, unrestricted).await;
            }
            Some(AuthorizationEvidence::ResourceGrant {
                scope: GrantScope::Once,
                request,
            }) => {
                let [binding] = request.bindings.as_slice() else {
                    return Err("expected a single task control binding".into());
                };
                if binding.capability != Capability::BackgroundTaskControl
                    || !matches!(&binding.resource, ResourceIdentity::BackgroundTask { task_id, .. } if task_id == id)
                {
                    return Err("task control binding does not match the requested task".into());
                }
                StopAuthority::Once(binding.resource.clone())
            }
            _ => StopAuthority::BackgroundOnly,
        };
        let check_owner = !unrestricted && matches!(authority, StopAuthority::BackgroundOnly);
        self.kill_scoped(id, check_owner.then_some(owner), authority)
            .await
    }

    async fn kill_scoped(
        &self,
        id: &str,
        owner: Option<&str>,
        authority: StopAuthority,
    ) -> Result<BackgroundTaskSnapshot, String> {
        if id.starts_with("host-") {
            let client = self.host_client().await?;
            let task = client.stop(id, owner, authority).await?;
            if task.status.is_terminal() {
                match self.settle_hosted_terminal(id).await {
                    Ok(true) => match owner {
                        Some(owner) => client.acknowledge(id, owner).await?,
                        None => client.acknowledge_unrestricted(id).await?,
                    },
                    Ok(false) => {
                        tracing::warn!(
                            task = %id,
                            "stop fact is not a proven exit; write reservation retained"
                        );
                    }
                    Err(error) if reconciliation_in_progress(&error) => {
                        tracing::debug!(
                            task = %id,
                            %error,
                            "settlement is being committed by another observer; returning the stop fact"
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            return Ok(task);
        }
        self.kill_local(id, id, owner, authority).await
    }

    pub(crate) async fn kill_local(
        &self,
        id: &str,
        public_id: &str,
        owner: Option<&str>,
        authority: StopAuthority,
    ) -> Result<BackgroundTaskSnapshot, String> {
        let identity = {
            let mut st = self.inner.lock().await;
            let task = st
                .tasks
                .get_mut(id)
                .ok_or_else(|| format!("unknown task `{id}`"))?;
            if let Some(owner) = owner {
                check_owner(task, owner)?;
            }
            match authority {
                StopAuthority::Once(expected)
                    if self.task_identity(task, public_id).as_ref() != Some(&expected) =>
                {
                    return Err("task control identity changed; request fresh approval".into());
                }
                StopAuthority::BackgroundOnly
                    if task.status.is_active() && task.is_user_terminal() =>
                {
                    return Err(
                        "stopping a user terminal requires one-time approval for this terminal"
                            .into(),
                    );
                }
                _ => {}
            }
            if task.status.is_terminal() {
                return Ok(snapshot(task));
            }
            if task.status == BackgroundTaskStatus::Killing {
                return Ok(snapshot(task));
            }
            let identity = task.identity;
            let adopted_cancel = task.adopted_cancel.clone();
            let has_child = task.child.is_some();
            // Without pid/pgid and without Child we cannot signal at all.
            if identity.is_none() && !has_child {
                if task.process_done {
                    return Ok(snapshot(task));
                }
                return Err(format!(
                    "task `{id}` has no process identity to signal (Child already taken)"
                ));
            }
            // Running → Killing; prefer pid/pgid so kill works after reaper take().
            task.status = BackgroundTaskStatus::Killing;
            task.changed.notify_waiters();
            if let Some(child) = task.child.as_mut() {
                child.start_kill();
            }
            if let Some(token) = adopted_cancel {
                // The adopted driver treats this as a stop, not a natural
                // exit, and terminates the same process tree it was handed.
                token.cancel();
            }
            identity
        };

        if let Some(identity) = identity {
            // SIGTERM then SIGKILL so stubborn children still die after
            // the reaper has taken `Child`.
            identity.terminate_tree().await;
        }

        let st = self.inner.lock().await;
        st.tasks
            .get(id)
            .map(snapshot)
            .ok_or_else(|| format!("task `{id}` disappeared"))
    }

    /// Test-only: whether the wait reaper has already `take()`n `Child`.
    #[cfg(all(test, unix))]
    async fn child_taken_for_test(&self, id: &str) -> Option<bool> {
        let st = self.inner.lock().await;
        st.tasks.get(id).map(|t| t.child.is_none())
    }
}

/// One live or unresolved writer whose namespace the runtime must protect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReservation {
    pub task_id: String,
    pub owner: String,
    pub writer: String,
    /// True when recovery restored the reservation without a baseline: its
    /// change set is unknown.
    pub recovered: bool,
    pub write_scope: crate::WriteScope,
    /// Root the scope and relative targets belong to.
    pub workspace_root: std::path::PathBuf,
}

impl WriteReservation {
    /// Whether a target (workspace-relative or absolute) can fall inside this
    /// reservation's write scope.
    pub fn overlaps(&self, target: &str) -> bool {
        scope_overlaps(&self.write_scope, &self.workspace_root, target)
    }
}

fn reservations_to_paths(reservations: &[WriteReservation]) -> Vec<String> {
    let mut paths = Vec::new();
    for reservation in reservations {
        match &reservation.write_scope {
            crate::WriteScope::None => {}
            crate::WriteScope::ScopedWorkspace { root, allowed, .. } => {
                for path in allowed {
                    let relative = path.strip_prefix(root).unwrap_or(std::path::Path::new("."));
                    paths.push(if relative.as_os_str().is_empty() {
                        ".".into()
                    } else {
                        relative.to_string_lossy().into_owned()
                    });
                }
            }
            _ => paths.push(".".into()),
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn scope_overlaps(scope: &crate::WriteScope, cwd: &std::path::Path, path: &str) -> bool {
    let root = scope.root().unwrap_or(cwd);
    let path = root.join(path);
    let overlaps =
        |allowed: &std::path::Path| path.starts_with(allowed) || allowed.starts_with(&path);
    match scope {
        crate::WriteScope::None => false,
        crate::WriteScope::Unrestricted => true,
        crate::WriteScope::Workspace { root } | crate::WriteScope::WorkspaceWithGit { root } => {
            overlaps(root)
        }
        crate::WriteScope::ScopedWorkspace {
            allowed, excluded, ..
        } => allowed.iter().any(|a| overlaps(a)) && !excluded.iter().any(|e| path.starts_with(e)),
    }
}

fn check_owner(task: &TaskInner, owner: &str) -> Result<(), String> {
    if task.owner_scope.as_deref() != Some(owner) {
        return Err("background task is not owned by this session".into());
    }
    Ok(())
}

/// Bound and clean readiness evidence before it is stored or broadcast.
///
/// One line, control-free, and capped: a chatty process must not be able to
/// put an unbounded or terminal-repainting string into every projection.
fn readiness_evidence(raw: &str) -> Result<String, String> {
    let cleaned = leveler_core::sanitize_terminal_output(raw);
    let line = cleaned
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.is_empty() {
        return Err("readiness evidence is empty".into());
    }
    Ok(line.chars().take(200).collect())
}

/// Evict the oldest completed records while preserving every running/killing
/// task. Called only before a spawn: completion waiters therefore get a stable
/// chance to observe their terminal snapshot.
fn prune_terminal_tasks(state: &mut RegistryState) {
    let mut terminal: Vec<(Instant, String)> = state
        .tasks
        .iter()
        .filter(|(_, task)| task.status.is_terminal())
        .map(|(id, task)| (task.finished.unwrap_or(task.started), id.clone()))
        .collect();
    let remove_count = terminal.len().saturating_sub(MAX_RETAINED_TERMINAL_TASKS);
    if remove_count == 0 {
        return;
    }
    terminal.sort_unstable();
    for (_, id) in terminal.into_iter().take(remove_count) {
        state.tasks.remove(&id);
        state.readiness.remove(&id);
    }
}

#[cfg(windows)]
fn spawn_windows_terminal_pump(
    reg: Arc<Mutex<RegistryState>>,
    id: String,
    mut chunks: tokio::sync::mpsc::Receiver<Vec<u8>>,
    events: broadcast::Sender<BackgroundTaskEvent>,
) {
    tokio::spawn(async move {
        while let Some(chunk) = chunks.recv().await {
            let mut state = reg.lock().await;
            if let Some(task) = state.tasks.get_mut(&id) {
                if let Some(terminal) = task.terminal.as_mut() {
                    terminal.bytes.extend(&chunk);
                    terminal.end += chunk.len() as u64;
                    let excess = terminal.bytes.len().saturating_sub(MAX_LOG_BYTES);
                    terminal.bytes.drain(..excess);
                }
                task.changed.notify_waiters();
            }
        }
        let mut state = reg.lock().await;
        if let Some(task) = state.tasks.get_mut(&id) {
            task.log_pumps_remaining = task.log_pumps_remaining.saturating_sub(1);
            if finalize_if_drained(task) {
                let _ = events.send(BackgroundTaskEvent::Exited {
                    owner_scope: task.owner_scope.clone(),
                    task: snapshot(task),
                });
            }
        }
    });
}

#[cfg(unix)]
fn spawn_terminal_pump(
    reg: Arc<Mutex<RegistryState>>,
    id: String,
    master: Arc<crate::pty::PtyMaster>,
    events: broadcast::Sender<BackgroundTaskEvent>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let mut bytes = [0u8; 8192];
        loop {
            let read = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                read = master.read(&mut bytes) => read,
            };
            match read {
                Ok(0) => break,
                Ok(n) => {
                    let mut state = reg.lock().await;
                    if let Some(task) = state.tasks.get_mut(&id)
                        && let Some(terminal) = &mut task.terminal
                    {
                        terminal.bytes.extend(&bytes[..n]);
                        terminal.end += n as u64;
                        let excess = terminal.bytes.len().saturating_sub(MAX_LOG_BYTES);
                        terminal.bytes.drain(..excess);
                        task.changed.notify_waiters();
                    }
                }
                // PTY masters signal EIO after their final slave closes.
                Err(error) if error.raw_os_error() == Some(nix::libc::EIO) => break,
                Err(error) => {
                    let mut state = reg.lock().await;
                    if let Some(task) = state.tasks.get_mut(&id) {
                        if let Some(terminal) = &mut task.terminal {
                            terminal.output_error =
                                Some(format!("terminal output read failed: {error}"));
                        }
                        task.changed.notify_waiters();
                    }
                    break;
                }
            }
        }
        let mut state = reg.lock().await;
        if let Some(task) = state.tasks.get_mut(&id) {
            task.log_pumps_remaining = task.log_pumps_remaining.saturating_sub(1);
            if finalize_if_drained(task) {
                let _ = events.send(BackgroundTaskEvent::Exited {
                    owner_scope: task.owner_scope.clone(),
                    task: snapshot(task),
                });
            }
        }
    });
}

fn spawn_log_pump<R>(
    reg: Arc<Mutex<RegistryState>>,
    tid: String,
    stream: Option<R>,
    output_stream: BackgroundOutputStream,
    lifecycle_events: broadcast::Sender<BackgroundTaskEvent>,
    cancellation: CancellationToken,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let Some(stream) = stream else {
        return;
    };
    tokio::spawn(async move {
        let mut reader = BufReader::new(stream);
        let mut decoder = OutputDecoder::new();
        let mut buf = [0u8; 4096];
        loop {
            let read = tokio::select! {
                biased;
                _ = cancellation.cancelled() => break,
                read = reader.read(&mut buf) => read,
            };
            match read {
                Ok(0) => break,
                Ok(n) => {
                    if let Some((owner_scope, chunk)) =
                        append_log(&reg, &tid, output_stream, &mut decoder, &buf[..n]).await
                    {
                        let _ = lifecycle_events.send(BackgroundTaskEvent::Output {
                            owner_scope,
                            task_id: tid.clone(),
                            chunk,
                        });
                    }
                }
                Err(_) => break,
            }
        }
        // A character split by the final read has no later bytes to wait for.
        let rest = decoder.finish();
        if !rest.is_empty()
            && let Some((owner_scope, chunk)) =
                append_text_log(&reg, &tid, output_stream, &rest).await
        {
            let _ = lifecycle_events.send(BackgroundTaskEvent::Output {
                owner_scope,
                task_id: tid.clone(),
                chunk,
            });
        }
        let mut st = reg.lock().await;
        if let Some(task) = st.tasks.get_mut(&tid) {
            task.log_pumps_remaining = task.log_pumps_remaining.saturating_sub(1);
            if finalize_if_drained(task) {
                let _ = lifecycle_events.send(BackgroundTaskEvent::Exited {
                    owner_scope: task.owner_scope.clone(),
                    task: snapshot(task),
                });
            }
        }
    });
}

/// Account only the namespace enforced at spawn, after its entire process
/// group has exited. Settlement never rewrites the shared workspace.
async fn settle(baseline: &MutationBaseline) -> BackgroundSettlement {
    let root = &baseline.workspace_root;
    let id = &baseline.snapshot;

    let mut modified = Vec::new();
    let mut note = None;
    match crate::snapshot::WorkspaceSnapshot::changed_since_for_scope(
        root,
        id,
        &baseline.write_scope,
    )
    .await
    {
        Ok(changed) => modified = changed,
        Err(error) => {
            note = Some(format!(
                "could not diff the workspace after this background task ({error}); \
                 its file changes were not tracked"
            ));
        }
    }

    BackgroundSettlement {
        modified,
        violation: None,
        note,
        snapshot: (!matches!(
            baseline.write_scope,
            crate::WriteScope::ScopedWorkspace { .. }
        ))
        .then(|| id.clone()),
    }
}

/// The direct child has exited non-zero and the task is still the owner of
/// whatever it left behind. That exit is the command's result. The task is
/// not finished: its process group is still stoppable.
fn launcher_failed(task: &TaskInner) -> bool {
    task.status == BackgroundTaskStatus::Running
        && task.process_done
        && task.exit_code.is_some_and(|code| code != 0)
}

fn finalize_if_drained(task: &mut TaskInner) -> bool {
    // The task owns its process group: the direct child is not the task. A
    // workload is over only when the child has been reaped AND the group it
    // owned is confirmed gone. The output pumps are a delivery channel, not
    // liveness — a pipe still held outside the group must not keep the task
    // Running, and an EOF before the group ends must not finish it either.
    if !task.process_done || !task.group_reaped {
        return false;
    }
    if task.status.is_terminal() {
        return false;
    }
    // Capture diagnostics are independent of the observed process lifecycle.
    task.status = match task.status {
        BackgroundTaskStatus::Killing => BackgroundTaskStatus::Killed,
        BackgroundTaskStatus::Running => BackgroundTaskStatus::Exited,
        terminal => terminal,
    };
    task.finished = Some(Instant::now());
    // Ownership ends with the terminal state: a later signal must never reach
    // a process group id the kernel may have recycled.
    task.identity = None;
    // The process and any still-open output pumps are done, so no child can
    // use TMPDIR. Release potentially large temp files independently of
    // history retention.
    task.sandbox_scratch.take();
    task.done.notify_waiters();
    task.changed.notify_waiters();
    true
}

enum AdoptedFirst {
    Exited(std::io::Result<std::process::ExitStatus>),
    Cancelled,
    TimedOut,
}

/// Append one read to the task log and return the sanitized chunk with the
/// task's owner scope, so the caller can publish live output. `None` when the
/// task is gone or the read carried nothing printable.
async fn append_log(
    reg: &Arc<Mutex<RegistryState>>,
    id: &str,
    stream: BackgroundOutputStream,
    decoder: &mut OutputDecoder,
    bytes: &[u8],
) -> Option<(Option<String>, String)> {
    let raw = decoder.push(bytes);
    if raw.is_empty() {
        return None;
    }
    append_text_log(reg, id, stream, &raw).await
}

/// The same log append for an already-decoded chunk (the adopted path, whose
/// output was decoded by the foreground reader).
async fn append_text_log(
    reg: &Arc<Mutex<RegistryState>>,
    id: &str,
    stream: BackgroundOutputStream,
    text: &str,
) -> Option<(Option<String>, String)> {
    let mut st = reg.lock().await;
    let task = st.tasks.get_mut(id)?;
    if task.status.is_terminal() {
        return None;
    }
    // Sanitize BEFORE the registry buffer: the log cap and every projection are
    // then measured on the same clean text.
    let sanitized = leveler_core::sanitize_terminal_output(text);
    if sanitized.is_empty() {
        return None;
    }
    let chunk = format!("[{}] {sanitized}", stream.label());
    task.log.push_str(&chunk);
    task.log_end = task.log_end.saturating_add(chunk.len() as u64);
    task.last_output = Instant::now();
    if let Some(prefix_len) = truncate_log(&mut task.log) {
        task.log_prefix_len = prefix_len;
    }
    task.changed.notify_waiters();
    Some((task.owner_scope.clone(), chunk))
}

fn truncate_log(log: &mut String) -> Option<usize> {
    if log.len() > MAX_LOG_BYTES {
        // The marker embeds the dropped byte count, which depends on the
        // boundary-adjusted cut point — compute it first, then truncate.
        let dropped = leveler_core::ceil_char_boundary(log, log.len() - MAX_LOG_BYTES);
        let marker = format!("…[truncated {dropped} bytes]…");
        *log = leveler_core::truncate_tail_bytes(log, MAX_LOG_BYTES, &marker);
        return Some(marker.len());
    }
    None
}

pub(crate) fn take_log_delta(
    log: &str,
    end: u64,
    prefix_len: usize,
    cursor: &mut u64,
    max_bytes: usize,
) -> Result<(String, u64), String> {
    let retained = &log[prefix_len..];
    let retained_start = end.saturating_sub(retained.len() as u64);
    let gap = retained_start.saturating_sub(*cursor);
    let start = (*cursor).max(retained_start);
    let offset = (start - retained_start) as usize;
    if !retained.is_char_boundary(offset) {
        return Err(format!("log cursor {} splits a UTF-8 character", *cursor));
    }
    if max_bytes < 4 && offset < retained.len() {
        return Err("log output budget is too small".into());
    }
    let limit = leveler_core::floor_char_boundary(
        retained,
        offset.saturating_add(max_bytes).min(retained.len()),
    );
    let delta = retained[offset..limit].to_string();
    *cursor = start + delta.len() as u64;
    Ok((delta, gap))
}

fn snapshot(task: &TaskInner) -> BackgroundTaskSnapshot {
    snapshot_with_log(task, task.log.clone())
}

fn snapshot_with_log(task: &TaskInner, log: String) -> BackgroundTaskSnapshot {
    let duration_ms = task
        .finished
        .unwrap_or_else(Instant::now)
        .duration_since(task.started)
        .as_millis() as u64;
    BackgroundTaskSnapshot {
        id: task.id.clone(),
        program: task.program.clone(),
        args: task.args.clone(),
        cwd: task.cwd.clone(),
        status: task.status,
        exit_code: task.exit_code,
        log,
        duration_ms,
        pid: task.pid,
        owner_scope: task.owner_scope.clone(),
        goal_id: task.origin.goal_id.clone(),
        origin_call_id: task.origin.call_id.clone(),
        log_truncated: task.log_prefix_len > 0,
        ready: None,
        silent_ms: task
            .finished
            .unwrap_or_else(Instant::now)
            .duration_since(task.last_output)
            .as_millis() as u64,
        lifetime: task.lifetime,
        expired_exit_waits: task.expired_exit_waits,
        output_bytes: task.log_end,
        start_identity: task.start_identity.clone(),
        signal: task.signal,
    }
}

/// The signal the OS reported for a waited child, when it reported one.
///
/// A signal death has no exit code. Recording the signal separately is what
/// keeps it from being projected as a code-less success.
fn exit_signal(status: Option<&std::process::ExitStatus>) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.and_then(std::process::ExitStatus::signal)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// The pid a detail view shows for a task: the process-group leader on unix
/// (every spawn uses `process_group(0)`, so the leader is the child) and the
/// direct pid on Windows.
fn process_identity_pid(identity: &ProcessIdentity) -> u32 {
    #[cfg(unix)]
    {
        identity.pgid() as u32
    }
    #[cfg(not(unix))]
    {
        identity.pid()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::ProcessRequest;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use crate::command::prepare_sandbox_paths;

    /// A registry whose runner sees the real host environment. The default
    /// `BackgroundTaskRegistry::new()` reads the installed process snapshot,
    /// which a unit test never installs — so a confined command would resolve
    /// no home, no PATH and no temp directory.
    pub(super) fn host_registry() -> BackgroundTaskRegistry {
        BackgroundTaskRegistry::with_environment(Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn abort_during_registration_releases_capacity_and_kills_the_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        let reg = host_registry();
        let hook = Arc::new(SpawnRegistrationHook::default());
        *reg.spawn_registration_hook.lock().expect("hook lock") = Some(hook.clone());

        let spawn = tokio::spawn({
            let reg = reg.clone();
            let request = ProcessRequest::new(
                "sh",
                vec![
                    "-c".into(),
                    format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
                ],
                dir.path().to_path_buf(),
            );
            async move { reg.spawn(request, None).await }
        });

        hook.reached.notified().await;
        let pid = wait_for_pid_file(&pid_file, Duration::from_secs(5))
            .await
            .expect("spawned child pid");
        spawn.abort();
        assert!(
            spawn
                .await
                .expect_err("spawn future must be cancelled")
                .is_cancelled()
        );
        assert_eq!(
            reg.pending_spawns.load(Ordering::Acquire),
            0,
            "a dropped reservation must release its capacity slot"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_alive(pid),
            "an aborted, not-yet-registered child must not escape the registry"
        );
        assert!(reg.active_ids_for_scope("unused").await.is_empty());

        *reg.spawn_registration_hook.lock().expect("hook lock") = None;
        let id = reg
            .spawn(
                ProcessRequest::new("true", Vec::new(), dir.path().to_path_buf()),
                None,
            )
            .await
            .expect("released capacity can be reused");
        let finished = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("replacement task finishes");
        assert_eq!(finished.exit_code, Some(0));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn adopted_foreground_process_keeps_identity_output_and_terminal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = CommandRunner::new();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let handoff = CancellationToken::new();
        let request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo before; sleep 1; echo after".into()],
            dir.path().to_path_buf(),
        );
        let run = tokio::spawn({
            let handoff = handoff.clone();
            let runner = runner.clone();
            async move {
                runner
                    .run_streaming_handoff(request, CancellationToken::new(), tx, handoff)
                    .await
            }
        });
        let first = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .expect("output before handoff")
            .expect("channel open");
        assert!(first.text.contains("before"), "{first:?}");
        handoff.cancel();
        let parts = match tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("handoff returned")
            .expect("driver task")
        {
            crate::command::StreamOutcome::HandedOff(parts) => *parts,
            _ => panic!("a live process must be handed off"),
        };
        let pgid = parts.process.identity().pgid();
        let reg = host_registry();
        let id = reg
            .adopt(
                parts,
                rx,
                AdoptedTaskSpec {
                    owner_scope: Some("session".into()),
                    goal_id: None,
                    writer_scope: "user-shell".into(),
                    program: "sh".into(),
                    args: vec!["-c".into(), "echo before; sleep 1; echo after".into()],
                    cwd: dir.path().to_path_buf(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Runtime,
                    started: Instant::now() - Duration::from_millis(100),
                    deadline: None,
                    initial_output: first.text,
                    observer: None,
                    on_adopted: None,
                    mutation_baseline: None,
                    origin_call_id: None,
                },
                CancellationToken::new(),
            )
            .await
            .map_err(|error| error.error)
            .expect("adopt");
        let running = reg.get(&id).await.expect("task");
        assert_eq!(running.status, BackgroundTaskStatus::Running);
        assert_eq!(running.pid, Some(pgid as u32));
        assert!(running.log.contains("before"), "{:?}", running.log);
        assert!(
            process_alive(pgid as u32),
            "adoption must not respawn or restart the process"
        );

        let terminal = reg
            .wait(&id, Some(Duration::from_secs(6)), &CancellationToken::new())
            .await
            .expect("terminal");
        assert_eq!(
            terminal.status,
            BackgroundTaskStatus::Exited,
            "{terminal:?}"
        );
        assert_eq!(terminal.exit_code, Some(0));
        assert!(terminal.log.contains("before") && terminal.log.contains("after"));
        assert_eq!(terminal.pid, Some(pgid as u32), "identity stayed stable");
        assert!(!process_alive(pgid as u32), "the adopted tree was reaped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_adoption_link_runs_before_any_terminal_event() {
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().expect("tempdir");
        let runner = CommandRunner::new();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let handoff = CancellationToken::new();
        let request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo linked; sleep 0.2".into()],
            dir.path().to_path_buf(),
        );
        let run = tokio::spawn({
            let handoff = handoff.clone();
            let runner = runner.clone();
            async move {
                runner
                    .run_streaming_handoff(request, CancellationToken::new(), tx, handoff)
                    .await
            }
        });
        let first = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .expect("output before handoff")
            .expect("channel open");
        assert!(first.text.contains("linked"), "{first:?}");
        handoff.cancel();
        let parts = match tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("handoff returned")
            .expect("driver task")
        {
            crate::command::StreamOutcome::HandedOff(parts) => *parts,
            _ => panic!("a live process must be handed off"),
        };
        let reg = host_registry();
        let mut events = reg.subscribe();
        let linked = std::sync::Arc::new(AtomicBool::new(false));
        let flag = linked.clone();
        let id = reg
            .adopt(
                parts,
                rx,
                AdoptedTaskSpec {
                    owner_scope: Some("session".into()),
                    goal_id: None,
                    writer_scope: "user-shell".into(),
                    program: "sh".into(),
                    args: vec!["-c".into(), "echo linked; sleep 0.2".into()],
                    cwd: dir.path().to_path_buf(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Runtime,
                    started: Instant::now(),
                    deadline: None,
                    initial_output: first.text,
                    observer: None,
                    on_adopted: Some(std::sync::Arc::new(move |_task_id: &str| {
                        flag.store(true, Ordering::SeqCst);
                    })),
                    mutation_baseline: None,
                    origin_call_id: None,
                },
                CancellationToken::new(),
            )
            .await
            .map_err(|error| error.error)
            .expect("adopt");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        loop {
            let event = tokio::time::timeout(
                deadline.saturating_duration_since(tokio::time::Instant::now()),
                events.recv(),
            )
            .await
            .expect("terminal event before deadline")
            .expect("lifecycle stream open");
            if matches!(
                &event,
                BackgroundTaskEvent::Exited { task, .. } if task.id == id
            ) {
                assert!(
                    linked.load(Ordering::SeqCst),
                    "the link callback must run before Exited is published"
                );
                break;
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_adopted_task_keeps_the_executions_timeout_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = CommandRunner::new();
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let handoff = CancellationToken::new();
        let mut request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 30".into()],
            dir.path().to_path_buf(),
        );
        request.timeout = Duration::from_millis(700);
        let run = tokio::spawn({
            let handoff = handoff.clone();
            let runner = runner.clone();
            async move {
                runner
                    .run_streaming_handoff(request, CancellationToken::new(), tx, handoff)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        handoff.cancel();
        let parts = match tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("handoff returned")
            .expect("driver task")
        {
            crate::command::StreamOutcome::HandedOff(parts) => *parts,
            _ => panic!("a live process must be handed off"),
        };
        let reg = host_registry();
        let adopted_at = Instant::now();
        let id = reg
            .adopt(
                parts,
                rx,
                AdoptedTaskSpec {
                    owner_scope: Some("session".into()),
                    goal_id: None,
                    writer_scope: "user-shell".into(),
                    program: "sh".into(),
                    args: vec!["-c".into(), "sleep 30".into()],
                    cwd: dir.path().to_path_buf(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Runtime,
                    // 600ms of the 700ms budget was already spent in the
                    // foreground; adoption must not reset the clock.
                    started: Instant::now() - Duration::from_millis(600),
                    deadline: Some(Duration::from_millis(700)),
                    initial_output: String::new(),
                    observer: None,
                    on_adopted: None,
                    mutation_baseline: None,
                    origin_call_id: None,
                },
                CancellationToken::new(),
            )
            .await
            .map_err(|error| error.error)
            .expect("adopt");
        let terminal = reg
            .wait(&id, Some(Duration::from_secs(3)), &CancellationToken::new())
            .await
            .expect("terminal");
        let elapsed = adopted_at.elapsed();
        assert_eq!(terminal.status, BackgroundTaskStatus::Exited);
        assert!(
            elapsed < Duration::from_millis(550),
            "the original budget must not restart at adoption: {elapsed:?}"
        );
    }

    /// A process that left the foreground because it was still running is not
    /// killed by that call's wait budget.
    ///
    /// The reported failure: `make up` was moved to the background after 15s
    /// with `timeout_seconds=600`, the adopted reaper kept enforcing that
    /// number, and the API/MCP/portal processes it started died with it. The
    /// wait budget belongs to the call that returned; an execution with no
    /// caller deadline has none here.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_adopted_task_without_a_caller_deadline_outlives_the_foreground_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = CommandRunner::new();
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let handoff = CancellationToken::new();
        let mut request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 30".into()],
            dir.path().to_path_buf(),
        );
        // The call's own foreground window, already shorter than the process.
        request.timeout = Duration::from_millis(700);
        let run = tokio::spawn({
            let handoff = handoff.clone();
            let runner = runner.clone();
            async move {
                runner
                    .run_streaming_handoff(request, CancellationToken::new(), tx, handoff)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        handoff.cancel();
        let parts = match tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("handoff returned")
            .expect("driver task")
        {
            crate::command::StreamOutcome::HandedOff(parts) => *parts,
            _ => panic!("a live process must be handed off"),
        };
        let reg = host_registry();
        let id = reg
            .adopt(
                parts,
                rx,
                AdoptedTaskSpec {
                    owner_scope: Some("session".into()),
                    goal_id: None,
                    writer_scope: "parent".into(),
                    program: "sh".into(),
                    args: vec!["-c".into(), "sleep 30".into()],
                    cwd: dir.path().to_path_buf(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Goal,
                    started: Instant::now(),
                    // No `timeout_seconds` was set by the caller: the process
                    // is a hosted execution, not a bounded call.
                    deadline: None,
                    initial_output: String::new(),
                    observer: None,
                    on_adopted: None,
                    mutation_baseline: None,
                    origin_call_id: None,
                },
                CancellationToken::new(),
            )
            .await
            .map_err(|error| error.error)
            .expect("adopt");
        // Strictly beyond the request's own 700ms window.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let snap = reg.get(&id).await.expect("task");
        assert_eq!(
            snap.status,
            BackgroundTaskStatus::Running,
            "the foreground wait budget is not a process lifetime: {:?}",
            snap.log
        );
        assert!(snap.exit_code.is_none(), "{:?}", snap.log);
        reg.kill(&id).await.expect("stop the service explicitly");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn killing_an_adopted_task_stops_the_same_process_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = CommandRunner::new();
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let handoff = CancellationToken::new();
        let request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 30".into()],
            dir.path().to_path_buf(),
        );
        let run = tokio::spawn({
            let handoff = handoff.clone();
            let runner = runner.clone();
            async move {
                runner
                    .run_streaming_handoff(request, CancellationToken::new(), tx, handoff)
                    .await
            }
        });
        let parts = {
            handoff.cancel();
            match tokio::time::timeout(Duration::from_secs(2), run)
                .await
                .expect("handoff returned")
                .expect("driver task")
            {
                crate::command::StreamOutcome::HandedOff(parts) => *parts,
                _ => panic!("a live process must be handed off"),
            }
        };
        let pgid = parts.process.identity().pgid();
        let reg = host_registry();
        let id = reg
            .adopt(
                parts,
                tokio::sync::mpsc::channel(64).1,
                AdoptedTaskSpec {
                    owner_scope: Some("session".into()),
                    goal_id: None,
                    writer_scope: "user-shell".into(),
                    program: "sh".into(),
                    args: vec!["-c".into(), "sleep 30".into()],
                    cwd: dir.path().to_path_buf(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Runtime,
                    started: Instant::now(),
                    deadline: None,
                    initial_output: String::new(),
                    observer: None,
                    on_adopted: None,
                    mutation_baseline: None,
                    origin_call_id: None,
                },
                CancellationToken::new(),
            )
            .await
            .map_err(|error| error.error)
            .expect("adopt");
        assert!(process_alive(pgid as u32));
        reg.kill_owned(&id, "session").await.expect("kill");
        let terminal = reg
            .wait_owned(
                &id,
                "session",
                Some(Duration::from_secs(6)),
                &CancellationToken::new(),
            )
            .await
            .expect("terminal");
        assert_eq!(
            terminal.status,
            BackgroundTaskStatus::Killed,
            "{terminal:?}"
        );
        assert!(!process_alive(pgid as u32), "the same process tree is gone");
    }

    /// A wait that also watches output must wake on the FIRST chunk, not at the
    /// end of its slice: a silent-window bound is useless if the notification
    /// it depends on is lost.
    #[tokio::test]
    async fn wait_or_output_wakes_on_the_first_chunk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 0.2; echo first; sleep 30".into()],
            dir.path().to_path_buf(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        let started = std::time::Instant::now();
        let snap = reg
            .wait_or_output_authorized(
                &id,
                "parent",
                true,
                Duration::from_secs(10),
                &CancellationToken::new(),
            )
            .await
            .expect("wait");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "output must wake the wait, not the slice: {elapsed:?} {:?}",
            snap.output_bytes
        );
        assert!(snap.output_bytes > 0, "the chunk is visible: {snap:?}");
        let _ = reg.kill(&id).await;
    }

    #[tokio::test]
    async fn notify_waiters_wakes_an_enabled_notified_future() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let handle = notify.clone();
        let notified = handle.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let n = notify.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            n.notify_waiters();
        });
        tokio::select! {
            _ = &mut notified => {},
            _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("lost wakeup"),
        }
    }

    #[tokio::test]
    async fn the_log_pump_delivers_promptly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 0.2; echo first; sleep 30".into()],
            dir.path().to_path_buf(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        tokio::time::sleep(Duration::from_millis(800)).await;
        let snap = reg.get(&id).await.expect("task");
        assert!(
            snap.output_bytes > 0,
            "the pump must have delivered the chunk: {snap:?}"
        );
        assert!(snap.silent_ms < 800, "silence accounting: {snap:?}");
        let _ = reg.kill(&id).await;
    }

    #[tokio::test]
    async fn wait_interval_returns_running_snapshot_without_killing() {
        let dir = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let pid_file = dir.path().join("pid");
        #[cfg(unix)]
        let (program, args) = (
            "sh",
            vec![
                "-c".into(),
                format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
            ],
        );
        #[cfg(windows)]
        let (program, args) = ("ping", vec!["-n".into(), "30".into(), "127.0.0.1".into()]);
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new(program, args, dir.path().to_path_buf());
        let id = reg.spawn(req, None).await.expect("spawn");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_millis(200)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait interval should return a snapshot, not an error");
        assert_eq!(
            snap.status,
            BackgroundTaskStatus::Running,
            "interval expiry is not terminal: {:?}",
            snap.status
        );
        assert!(snap.exit_code.is_none());
        let still = reg.get(&id).await.expect("task retained");
        assert_eq!(still.status, BackgroundTaskStatus::Running);
        #[cfg(unix)]
        {
            let pid = wait_for_pid_file(&pid_file, Duration::from_secs(5))
                .await
                .expect("pid file");
            assert!(
                process_alive(pid),
                "wait interval must not kill background pid {pid}"
            );
        }
        let _ = reg.kill(&id).await;
    }

    #[tokio::test]
    async fn wait_cancel_returns_without_killing() {
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir());
        let id = reg.spawn(req, None).await.expect("spawn");
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let wait = tokio::spawn({
            let reg = reg.clone();
            let id = id.clone();
            async move {
                reg.wait(&id, Some(Duration::from_secs(10)), &cancel_clone)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
        let err = wait
            .await
            .expect("join")
            .expect_err("cancelled wait is an error");
        assert!(
            err.contains("cancelled"),
            "expected wait cancelled, got {err}"
        );
        let snap = reg.get(&id).await.expect("still listed");
        assert!(
            snap.status.is_active(),
            "cancel waits; it does not kill: {:?}",
            snap.status
        );
        let _ = reg.kill(&id).await;
    }

    #[tokio::test]
    async fn kill_wakes_a_pending_wait() {
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir());
        let id = reg.spawn(req, None).await.expect("spawn");
        let wait = tokio::spawn({
            let reg = reg.clone();
            let id = id.clone();
            async move {
                reg.wait(
                    &id,
                    Some(Duration::from_secs(10)),
                    &CancellationToken::new(),
                )
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = reg.kill(&id).await;
        let snap = tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("wait must wake after kill")
            .expect("join")
            .expect("wait after kill");
        assert_eq!(snap.status, BackgroundTaskStatus::Killed);
    }

    /// A batch script is a normal background workload. `cmd` cannot execute
    /// one without `SystemRoot` (it exits 1 and prints nothing), so this must
    /// use the host environment the product installs — the same one that
    /// makes arbitrary `.cmd`/`.bat` test entry points work for real users.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_background_batch_script_runs_with_the_host_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("run.cmd"),
            "@echo off\r\necho marker\r\nexit /b 0\r\n",
        )
        .unwrap();
        let request = ProcessRequest::new(
            "cmd",
            vec!["/C".into(), ".\\run.cmd".into()],
            dir.path().to_path_buf(),
        );
        let reg = host_registry();
        let id = reg.spawn(request, None).await.expect("spawn");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_secs(10)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait");
        assert_eq!(snap.status, BackgroundTaskStatus::Exited, "{snap:?}");
        assert_eq!(snap.exit_code, Some(0), "{snap:?}");
        assert!(snap.log.contains("marker"), "{snap:?}");
    }

    #[tokio::test]
    async fn spawn_wait_echo() {
        let reg = BackgroundTaskRegistry::new();
        #[cfg(unix)]
        let echo = "/bin/echo";
        #[cfg(windows)]
        let echo = "cmd";
        #[cfg(unix)]
        let args = vec!["hello-bg".into()];
        #[cfg(windows)]
        let args = vec!["/C".into(), "echo hello-bg".into()];
        let req = ProcessRequest::new(echo, args, std::env::temp_dir());
        let id = reg.spawn(req, None).await.expect("spawn");
        let snap = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("wait");
        assert_eq!(snap.status, BackgroundTaskStatus::Exited);
        assert_eq!(snap.exit_code, Some(0));
        assert!(
            snap.log.contains("hello-bg"),
            "log should capture stdout: {}",
            snap.log
        );
    }

    #[test]
    fn log_truncation_preserves_utf8_boundaries() {
        let mut log = "🙂".repeat(MAX_LOG_BYTES / 4 + 2);
        truncate_log(&mut log);
        assert!(log.is_char_boundary(log.len()));
        assert!(log.contains('🙂'));
    }

    #[test]
    fn wait_delta_reports_gap_after_log_truncation() {
        let mut cursor = 0;
        let marker = "…[truncated]…";
        let retained = "🙂new output\n";
        let log = format!("{marker}{retained}");
        let end = 100 + retained.len() as u64;
        let (first, gap) = take_log_delta(&log, end, marker.len(), &mut cursor, 1024).unwrap();
        assert_eq!(gap, 100);
        assert_eq!(first, retained);
        assert_eq!(cursor, end);
        let (second, gap) = take_log_delta(&log, end, marker.len(), &mut cursor, 1024).unwrap();
        assert_eq!(gap, 0);
        assert!(second.is_empty());
    }

    #[test]
    fn wait_delta_keeps_undelivered_bytes_for_next_call() {
        let mut cursor = 0;
        let log = "🙂abcdef";
        let end = log.len() as u64;
        let (first, gap) = take_log_delta(log, end, 0, &mut cursor, 5).unwrap();
        assert_eq!(first, "🙂a");
        assert_eq!(gap, 0);
        assert_eq!(cursor, 5);
        let (second, gap) = take_log_delta(log, end, 0, &mut cursor, 5).unwrap();
        assert_eq!(second, "bcdef");
        assert_eq!(gap, 0);
        assert_eq!(cursor, end);
    }

    #[test]
    fn wait_delta_rejects_cursor_inside_utf8_character() {
        let mut cursor = 1;
        let error = take_log_delta("🙂", 4, 0, &mut cursor, 1024).unwrap_err();
        assert!(error.contains("UTF-8"));
        assert_eq!(cursor, 1);
    }

    #[test]
    fn terminal_history_is_bounded_without_evicting_active_tasks() {
        let now = Instant::now();
        let mut state = RegistryState::default();
        for index in 0..(MAX_RETAINED_TERMINAL_TASKS + 3) {
            let id = format!("terminal-{index:03}");
            // Build ascending instants by ADDING to `now` (higher index = more
            // recent), never subtracting a large Duration from Instant::now():
            // on Windows Instant is QPC-from-boot, so `now - 1000s` underflows
            // the monotonic epoch on a low-uptime runner and panics. prune only
            // needs relative ordering, which addition preserves identically.
            let finished = now + Duration::from_secs(index as u64);
            state.tasks.insert(
                id.clone(),
                TaskInner {
                    #[cfg(any(unix, windows))]
                    terminal: None,
                    #[cfg(windows)]
                    terminal_input: None,
                    id,
                    owner_scope: None,
                    origin: BackgroundTaskOrigin::default(),
                    writer_scope: "parent".into(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Goal,
                    program: "true".into(),
                    args: Vec::new(),
                    cwd: PathBuf::new(),
                    status: BackgroundTaskStatus::Exited,
                    exit_code: Some(0),
                    signal: None,
                    start_identity: None,
                    pid: None,
                    log: String::new(),
                    log_end: 0,
                    log_prefix_len: 0,
                    default_log_cursor: 0,
                    started: finished,
                    finished: Some(finished),
                    last_output: Instant::now(),
                    expired_exit_waits: 0,
                    child: None,
                    identity: None,
                    done: Arc::new(Notify::new()),
                    changed: Arc::new(Notify::new()),
                    adopted_cancel: None,
                    process_done: true,
                    log_pumps_remaining: 0,
                    group_reaped: false,
                    mutation_baseline: None,
                    settlement: None,
                    settlement_reported: false,
                    sandbox_scratch: None,
                },
            );
        }
        for (id, status) in [
            ("still-running", BackgroundTaskStatus::Running),
            ("being-killed", BackgroundTaskStatus::Killing),
        ] {
            state.tasks.insert(
                id.into(),
                TaskInner {
                    #[cfg(any(unix, windows))]
                    terminal: None,
                    #[cfg(windows)]
                    terminal_input: None,
                    id: id.into(),
                    owner_scope: None,
                    origin: BackgroundTaskOrigin::default(),
                    writer_scope: "parent".into(),
                    write_scope: crate::WriteScope::Unrestricted,
                    lifetime: BackgroundTaskLifetime::Goal,
                    program: "sleep".into(),
                    args: Vec::new(),
                    cwd: PathBuf::new(),
                    status,
                    exit_code: None,
                    signal: None,
                    start_identity: None,
                    pid: None,
                    log: String::new(),
                    log_end: 0,
                    log_prefix_len: 0,
                    default_log_cursor: 0,
                    started: now,
                    finished: None,
                    last_output: Instant::now(),
                    expired_exit_waits: 0,
                    child: None,
                    identity: None,
                    done: Arc::new(Notify::new()),
                    changed: Arc::new(Notify::new()),
                    adopted_cancel: None,
                    process_done: false,
                    log_pumps_remaining: 0,
                    group_reaped: false,
                    mutation_baseline: None,
                    settlement: None,
                    settlement_reported: false,
                    sandbox_scratch: None,
                },
            );
        }

        prune_terminal_tasks(&mut state);

        assert_eq!(
            state
                .tasks
                .values()
                .filter(|task| task.status.is_terminal())
                .count(),
            MAX_RETAINED_TERMINAL_TASKS
        );
        assert!(!state.tasks.contains_key("terminal-000"));
        assert!(state.tasks.contains_key("terminal-066"));
        assert!(state.tasks.contains_key("still-running"));
        assert!(state.tasks.contains_key("being-killed"));
    }

    #[test]
    fn finalization_releases_private_scratch_immediately() {
        let scratch = tempfile::tempdir().expect("scratch");
        let scratch_path = scratch.path().to_path_buf();
        let mut task = TaskInner {
            #[cfg(any(unix, windows))]
            terminal: None,
            #[cfg(windows)]
            terminal_input: None,
            id: "done".into(),
            owner_scope: None,
            origin: BackgroundTaskOrigin::default(),
            writer_scope: "parent".into(),
            write_scope: crate::WriteScope::Unrestricted,
            lifetime: BackgroundTaskLifetime::Goal,
            program: "true".into(),
            args: Vec::new(),
            cwd: PathBuf::new(),
            status: BackgroundTaskStatus::Running,
            exit_code: Some(0),
            signal: None,
            start_identity: None,
            pid: None,
            log: String::new(),
            log_end: 0,
            log_prefix_len: 0,
            default_log_cursor: 0,
            started: Instant::now(),
            finished: None,
            last_output: Instant::now(),
            expired_exit_waits: 0,
            child: None,
            identity: None,
            done: Arc::new(Notify::new()),
            changed: Arc::new(Notify::new()),
            adopted_cancel: None,
            process_done: true,
            log_pumps_remaining: 0,
            group_reaped: true,
            mutation_baseline: None,
            settlement: None,
            settlement_reported: false,
            sandbox_scratch: Some(crate::command::SandboxScratch::unleased(scratch)),
        };

        finalize_if_drained(&mut task);

        assert_eq!(task.status, BackgroundTaskStatus::Exited);
        assert!(task.sandbox_scratch.is_none());
        assert!(!scratch_path.exists());
    }

    #[tokio::test]
    async fn killing_a_reaped_group_waits_for_settlement_without_signalling() {
        let task = TaskInner {
            #[cfg(any(unix, windows))]
            terminal: None,
            #[cfg(windows)]
            terminal_input: None,
            id: "done".into(),
            owner_scope: Some("owner".into()),
            origin: BackgroundTaskOrigin::default(),
            writer_scope: "parent".into(),
            write_scope: crate::WriteScope::Unrestricted,
            lifetime: BackgroundTaskLifetime::Goal,
            program: "true".into(),
            args: Vec::new(),
            cwd: PathBuf::new(),
            status: BackgroundTaskStatus::Running,
            exit_code: Some(0),
            signal: None,
            start_identity: None,
            pid: None,
            log: String::new(),
            log_end: 0,
            log_prefix_len: 0,
            default_log_cursor: 0,
            started: Instant::now(),
            finished: None,
            last_output: Instant::now(),
            expired_exit_waits: 0,
            child: None,
            identity: None,
            done: Arc::new(Notify::new()),
            changed: Arc::new(Notify::new()),
            adopted_cancel: None,
            process_done: true,
            log_pumps_remaining: 0,
            group_reaped: false,
            mutation_baseline: None,
            settlement: None,
            settlement_reported: false,
            sandbox_scratch: None,
        };

        let registry = BackgroundTaskRegistry::new();
        registry
            .inner
            .lock()
            .await
            .tasks
            .insert("done".into(), task);
        let state = registry
            .kill_owned("done", "owner")
            .await
            .expect("already reaped is a valid settling state");
        assert_eq!(state.status, BackgroundTaskStatus::Running);
        let state = registry
            .wait_owned(
                "done",
                "owner",
                Some(Duration::ZERO),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            !state.status.is_terminal(),
            "only settlement can publish terminal"
        );
        {
            let mut state = registry.inner.lock().await;
            let task = state.tasks.get_mut("done").unwrap();
            task.group_reaped = true;
            assert!(finalize_if_drained(task));
        }
        assert!(
            registry
                .get_owned("done", "owner")
                .await
                .unwrap()
                .status
                .is_terminal()
        );
    }

    #[tokio::test]
    async fn writer_settlement_keeps_other_writers_alive_and_releases_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let reg = host_registry();
        // `sleep` is not a native Windows program, and MSYS binaries cannot
        // initialize under the Low-integrity write sandbox. A native command
        // keeps this a test of writer settlement rather than of the host's
        // coreutils compatibility.
        let (program, args) = if cfg!(windows) {
            (
                "ping",
                vec!["-n".to_string(), "30".to_string(), "127.0.0.1".to_string()],
            )
        } else {
            ("sleep", vec!["30".to_string()])
        };
        let mut request = ProcessRequest::new(program, args, dir.path().to_path_buf());
        request.write_scope = crate::WriteScope::Workspace {
            root: dir.path().to_path_buf(),
        };
        let child = reg
            .spawn_for_writer(
                request.clone(),
                None,
                Some("session"),
                "child",
                BackgroundTaskLifetime::Goal,
                None,
            )
            .await
            .unwrap();
        let peer = reg
            .spawn_for_writer(
                request,
                None,
                Some("session"),
                "peer",
                BackgroundTaskLifetime::Goal,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            reg.write_conflicts("session", &["src".into()]).await.len(),
            2
        );
        assert_eq!(
            reg.foreign_write_paths("session", "parent").await,
            vec!["."]
        );
        assert_eq!(
            reg.foreign_write_paths("other-session", "parent").await,
            vec!["."],
            "a live writer in another session is foreign to this session too"
        );
        reg.settle_writer("session", "child").await.unwrap();
        assert!(reg.get(&child).await.unwrap().status.is_terminal());
        assert_eq!(
            reg.get(&peer).await.unwrap().status,
            BackgroundTaskStatus::Running
        );
        assert_eq!(
            reg.write_conflicts("session", &["src".into()]).await,
            vec![peer.clone()]
        );
        reg.settle_writer("session", "peer").await.unwrap();
        assert!(
            reg.foreign_write_paths("session", "parent")
                .await
                .is_empty()
        );
        assert!(
            reg.write_conflicts("session", &["src".into()])
                .await
                .is_empty()
        );
    }

    /// The baseline is consumed by the reaper, so a task is diffed and
    /// accounted at most once however many times it is inspected afterwards.
    #[tokio::test]
    async fn a_task_is_settled_at_most_once() {
        use crate::snapshot::WorkspaceSnapshot;

        // git repo so we can capture a real SnapshotId
        let dir = leveler_test_support::git::scratch_repo();
        std::fs::write(dir.path().join("a"), "x\n").expect("seed file");
        leveler_test_support::git::run(dir.path(), &["add", "-A"]);
        leveler_test_support::git::run(dir.path(), &["commit", "-qm", "i"]);
        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .expect("capture")
            .expect("git repo");
        let baseline = MutationBaseline {
            snapshot: snap,
            workspace_root: dir.path().to_path_buf(),
            write_scope: crate::WriteScope::Unrestricted,
        };

        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("echo", vec!["ok".into()], dir.path().to_path_buf());
        let id = reg.spawn(req, Some(baseline)).await.expect("spawn");
        let _ = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await;
        let first = reg.take_settlement(&id).await.expect("settled once");
        assert!(first.modified.is_empty(), "{:?}", first.modified);
        assert!(first.violation.is_none(), "{:?}", first.violation);
        assert!(
            reg.take_settlement(&id).await.is_none(),
            "a settlement is reported exactly once"
        );
    }

    /// A settlement's change set can be read by every result consumer without
    /// consuming the one-time report, and a task admitted without a baseline
    /// is UNKNOWN — never an observed empty set.
    #[cfg(unix)]
    #[tokio::test]
    async fn settlement_changes_are_readable_without_consuming_the_report() {
        use crate::snapshot::WorkspaceSnapshot;

        let dir = leveler_test_support::git::scratch_repo();
        std::fs::write(dir.path().join("a"), "x\n").expect("seed file");
        leveler_test_support::git::run(dir.path(), &["add", "-A"]);
        leveler_test_support::git::run(dir.path(), &["commit", "-qm", "i"]);
        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .expect("capture")
            .expect("git repo");
        let baseline = MutationBaseline {
            snapshot: snap,
            workspace_root: dir.path().to_path_buf(),
            write_scope: crate::WriteScope::WorkspaceWithGit {
                root: dir.path().to_path_buf(),
            },
        };

        let reg = host_registry();
        let id = reg
            .spawn_owned(
                ProcessRequest::new(
                    "sh",
                    vec!["-c".into(), "printf y > changed.txt".into()],
                    dir.path().to_path_buf(),
                ),
                Some(baseline),
                Some("owner"),
            )
            .await
            .expect("spawn");
        reg.wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("terminal");
        let first = reg
            .settlement_changes_for(&id, "owner", false)
            .await
            .expect("readable")
            .expect("a diffed baseline is a known set");
        assert!(first.iter().any(|path| path == "changed.txt"), "{first:?}");
        assert_eq!(
            reg.settlement_changes_for(&id, "owner", false)
                .await
                .expect("readable again"),
            Some(first.clone()),
            "every reader sees the same observation"
        );
        let taken = reg
            .take_settlement(&id)
            .await
            .expect("the waiter's report is still available");
        assert_eq!(taken.modified, first);
        assert!(
            reg.take_settlement(&id).await.is_none(),
            "the report itself is still delivered exactly once"
        );

        // No baseline: the change set is unknown, not empty.
        let id = reg
            .spawn_owned(
                ProcessRequest::new(
                    "sh",
                    vec!["-c".into(), "exit 0".into()],
                    dir.path().to_path_buf(),
                ),
                None,
                Some("owner"),
            )
            .await
            .expect("spawn");
        reg.wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("terminal");
        assert_eq!(
            reg.settlement_changes_for(&id, "owner", false)
                .await
                .expect("readable"),
            None,
            "an unobserved change set must stay unknown"
        );
    }

    /// A task's durable snapshot must carry the OS start token and the signal
    /// that ended it, not just a reusable pid and a missing exit code.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_task_records_start_identity_and_the_signal_that_ended_it() {
        let dir = tempfile::tempdir().unwrap();
        let reg = host_registry();
        let id = reg
            .spawn(
                ProcessRequest::new(
                    "sh",
                    vec!["-c".into(), "sleep 5".into()],
                    dir.path().to_path_buf(),
                ),
                None,
            )
            .await
            .expect("spawn");
        let running = reg.get(&id).await.expect("running snapshot");
        let pid = running.pid.expect("pid");
        let start = running
            .start_identity
            .clone()
            .expect("the platform start token is captured at spawn");
        assert_eq!(
            crate::process_identity::verify_process_identity(pid, &start),
            crate::process_identity::ProcessIdentity::Matches
        );
        reg.kill(&id).await.expect("kill");

        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let snapshot = reg.get(&id).await.expect("snapshot");
            if snapshot.status.is_terminal() {
                if snapshot.status == BackgroundTaskStatus::Killed {
                    assert_eq!(
                        snapshot.signal,
                        Some(nix::sys::signal::Signal::SIGKILL as i32),
                        "a signalled child must not be reported as a code-less success"
                    );
                }
                break;
            }
            assert!(Instant::now() < deadline, "task never became terminal");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Terminal state implies completed accounting even without wait_task.
    #[tokio::test]
    async fn a_background_task_is_settled_on_exit_without_anyone_waiting() {
        use crate::snapshot::WorkspaceSnapshot;

        let dir = leveler_test_support::git::scratch_repo();
        std::fs::create_dir_all(dir.path().join("allowed")).expect("mkdir");
        std::fs::write(dir.path().join("allowed/keep"), "keep\n").expect("seed");
        std::fs::write(dir.path().join("protected"), "original\n").expect("seed");
        leveler_test_support::git::run(dir.path(), &["add", "-A"]);
        leveler_test_support::git::run(dir.path(), &["commit", "-qm", "i"]);
        let scope = crate::WriteScope::ScopedWorkspace {
            root: dir.path().to_path_buf(),
            allowed: vec![dir.path().join("allowed")],
            excluded: Vec::new(),
        };
        let snapshot = WorkspaceSnapshot::capture_for_scope(dir.path(), &scope)
            .await
            .expect("capture")
            .expect("git repo");

        let reg = host_registry();
        let mut request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo tampered > protected".into()],
            dir.path().to_path_buf(),
        );
        request.write_scope = scope.clone();
        let id = reg
            .spawn(
                request,
                Some(MutationBaseline {
                    snapshot,
                    workspace_root: dir.path().to_path_buf(),
                    write_scope: scope,
                }),
            )
            .await
            .expect("spawn");

        // Nobody calls wait_task: this only observes the terminal state. The
        // reaper stores the settlement in the same lock acquisition that marks
        // the process done, so a terminal status already implies a settlement.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !reg
            .get(&id)
            .await
            .is_some_and(|snap| snap.status.is_terminal())
        {
            assert!(
                Instant::now() < deadline,
                "task never reached a terminal state"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let settlement = reg.take_settlement(&id).await.expect("settlement recorded");
        assert!(settlement.modified.is_empty(), "{settlement:?}");
        assert_ne!(reg.get(&id).await.unwrap().exit_code, Some(0));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("protected")).expect("read"),
            "original\n",
            "the sandbox must prevent the unauthorized write"
        );
        assert!(
            reg.take_settlement(&id).await.is_none(),
            "a settlement is reported once"
        );
    }

    /// R004 F7 / T7: session-owned tasks are reaped as a group; tasks owned
    /// by another scope (or daemon-scoped) are untouched by kill_scope.
    #[tokio::test]
    async fn kill_scope_reaps_only_the_owning_session() {
        let reg = BackgroundTaskRegistry::new();
        let mk = || ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir());
        let owned = reg
            .spawn_owned(mk(), None, Some("session-a"))
            .await
            .expect("spawn owned");
        let other = reg
            .spawn_owned(mk(), None, Some("session-b"))
            .await
            .expect("spawn other");
        let daemon = reg.spawn(mk(), None).await.expect("spawn daemon-scoped");

        let n = reg.kill_scope("session-a").await;
        assert_eq!(n, 1, "exactly the session-a task is reaped");
        let snap = reg
            .wait(
                &owned,
                Some(Duration::from_secs(5)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait owned");
        assert_eq!(snap.status, BackgroundTaskStatus::Killed);
        // The other two are still running (then cleaned up).
        for id in [&other, &daemon] {
            let snap = reg.get(id).await.expect("get");
            assert!(
                snap.status.is_active(),
                "{id} must survive: {:?}",
                snap.status
            );
            let _ = reg.kill(id).await;
        }
    }

    #[tokio::test]
    async fn active_snapshots_for_scope_excludes_terminal_and_other_owners() {
        let reg = BackgroundTaskRegistry::new();
        let mk = || ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir());
        let active = reg
            .spawn_owned(mk(), None, Some("session-a"))
            .await
            .expect("spawn active");
        let terminal = reg
            .spawn_owned(mk(), None, Some("session-a"))
            .await
            .expect("spawn terminal");
        let other = reg
            .spawn_owned(mk(), None, Some("session-b"))
            .await
            .expect("spawn other");
        reg.kill(&terminal).await.expect("kill terminal");
        reg.wait(
            &terminal,
            Some(Duration::from_secs(5)),
            &CancellationToken::new(),
        )
        .await
        .expect("terminal settles");

        let snapshots = reg.active_snapshots_for_scope("session-a").await;
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].id, active);
        assert!(snapshots[0].status.is_active());

        for id in [&active, &other] {
            let _ = reg.kill(id).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lagged_lifecycle_stream_can_reconcile_from_active_snapshots() {
        let reg = BackgroundTaskRegistry::new();
        let mut events = reg.subscribe();
        for _ in 0..130 {
            let id = reg
                .spawn_owned(
                    ProcessRequest::new("true", vec![], std::env::temp_dir()),
                    None,
                    Some("session-a"),
                )
                .await
                .expect("spawn");
            reg.wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
                .await
                .expect("settles");
        }

        assert!(matches!(
            events.recv().await,
            Err(broadcast::error::RecvError::Lagged(_))
        ));
        assert!(reg.active_snapshots_for_scope("session-a").await.is_empty());
    }

    /// Answers from a fixed table so a test controls what the engine can prove.
    #[cfg(unix)]
    struct LivenessByBoot(HashMap<&'static str, BootLiveness>);

    #[cfg(unix)]
    impl BootLivenessProbe for LivenessByBoot {
        fn liveness(&self, boot: &BootId) -> BootLiveness {
            self.0
                .get(boot.as_str())
                .copied()
                .unwrap_or(BootLiveness::Unknown)
        }
    }

    /// Graceful shutdown ends this generation's goal work and nothing else.
    /// A goal task admitted by a dead generation is not this boot's to kill:
    /// the host kept its process because no runtime can own its result, and
    /// `kill_all` must not turn that retained evidence into a silent kill.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn kill_all_spares_goal_work_admitted_by_another_generation() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: root.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        let server = tokio::spawn(crate::execution_host::serve(config.clone()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while crate::execution_host::ExecutionHostClient::connect(config.clone())
                .await
                .is_err()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Execution Host became reachable");
        let probe = || {
            let mut table = HashMap::new();
            table.insert("boot-a", BootLiveness::Dead);
            table.insert("boot-b", BootLiveness::Alive);
            Arc::new(LivenessByBoot(table)) as Arc<dyn BootLivenessProbe>
        };
        let goal_request = || {
            ProcessRequest::new(
                "sh",
                vec![
                    "-c".into(),
                    "while :; do echo HEARTBEAT; sleep 0.05; done".into(),
                ],
                repo.clone(),
            )
        };

        let crashed = host_registry().with_execution_host(config.clone());
        crashed.bind_runtime_boot(BootId::new("boot-a"), probe());
        let orphan = crashed
            .spawn_owned_with_lifetime(
                goal_request(),
                None,
                Some("session-1"),
                BackgroundTaskLifetime::Goal,
            )
            .await
            .expect("dead generation's goal task");

        let current = host_registry().with_execution_host(config.clone());
        current.bind_runtime_boot(BootId::new("boot-b"), probe());
        let owned = current
            .spawn_owned_with_lifetime(
                goal_request(),
                None,
                Some("session-1"),
                BackgroundTaskLifetime::Goal,
            )
            .await
            .expect("current generation's goal task");

        let client = crate::execution_host::ExecutionHostClient::connect(config.clone())
            .await
            .expect("host client");
        let orphan_pid = client
            .get_owned(&orphan, "session-1")
            .await
            .expect("orphan record")
            .pid
            .expect("host reports a pid");
        let owned_pid = client
            .get_owned(&owned, "session-1")
            .await
            .expect("owned record")
            .pid
            .expect("host reports a pid");

        current.reconcile_hosted().await.unwrap();
        let records = crate::execution_host::HostRecords::read(&config.state_dir).unwrap();
        assert!(
            records.task(&orphan).unwrap().owner_loss.is_some(),
            "the dead generation's task must be marked lost before shutdown"
        );
        assert!(
            records.task(&owned).unwrap().owner_loss.is_none(),
            "the live generation's task must stay attributed to it"
        );
        let retirement_blockers = current.try_update_blockers().await.unwrap();

        current.kill_all().await;

        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(owned_pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_alive(owned_pid),
            "graceful shutdown must end this generation's goal work"
        );
        assert!(
            process_alive(orphan_pid),
            "another generation's goal task is not this shutdown's to kill"
        );

        current.kill_owned(&orphan, "session-1").await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(orphan_pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!process_alive(orphan_pid), "explicit cleanup must reap it");
        let intent_id = "host-00112233445566778899aabbccddeeff";
        let active_intents = config.state_dir.join("intents.json");
        std::fs::write(
            &active_intents,
            serde_json::to_vec(&serde_json::json!([{
                "id": intent_id, "owner": "session-1", "program": "sh", "args": [],
                "cwd": repo, "started_at_ms": 0
            }]))
            .unwrap(),
        )
        .unwrap();
        let foreign_intent = current.try_update_blockers().await;
        current
            .uncertain_goal_spawns
            .lock()
            .unwrap()
            .insert(intent_id.into());
        let attributable_intent = current.try_update_blockers().await;
        std::fs::remove_file(active_intents).unwrap();
        let resolved_intent = current.try_update_blockers().await;
        server.abort();
        assert_eq!(
            retirement_blockers
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![owned.as_str()],
            "retirement must wait for the hosted work ownership would let Quit kill"
        );
        assert!(
            foreign_intent.is_ok(),
            "unknown attribution cannot name work of this boot"
        );
        assert!(
            attributable_intent.is_err(),
            "an active intent prevents a claim of quiescence"
        );
        assert!(resolved_intent.is_ok(), "no still-active intent remains");
    }

    /// R004 F7 / T7: kill_all reaps everything for daemon shutdown paths.
    #[tokio::test]
    async fn kill_all_reaps_every_scope() {
        let reg = BackgroundTaskRegistry::new();
        let mk = || ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir());
        let a = reg.spawn_owned(mk(), None, Some("s1")).await.expect("a");
        let b = reg.spawn(mk(), None).await.expect("b");
        let n = reg.kill_all().await;
        assert_eq!(n, 2);
        for id in [&a, &b] {
            let snap = reg
                .wait(id, Some(Duration::from_secs(5)), &CancellationToken::new())
                .await
                .expect("wait");
            assert_eq!(snap.status, BackgroundTaskStatus::Killed);
        }
    }

    #[tokio::test]
    async fn kill_running_sleep() {
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir());
        let id = reg.spawn(req, None).await.expect("spawn");
        let snap = reg.kill(&id).await.expect("kill");
        assert!(
            matches!(
                snap.status,
                BackgroundTaskStatus::Killing | BackgroundTaskStatus::Killed
            ),
            "kill should leave Killing or Killed, got {:?}",
            snap.status
        );
        let final_snap = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("wait after kill");
        assert_eq!(final_snap.status, BackgroundTaskStatus::Killed);
    }

    /// Core PR-3a guarantee: after the wait reaper `take()`s `Child`, kill must
    /// still terminate the process via recorded pid/pgid.
    /// Unix-only: pid/reaper semantics; Windows kills via Job Objects
    /// (windows_job_ tests) and MSYS shell pids are not Win32 pids.
    #[cfg(unix)]
    #[tokio::test]
    async fn kill_after_reaper_takes_child_terminates_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 60", pid_file.display());
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("sh", vec!["-c".into(), script], dir.path().to_path_buf());
        let id = reg.spawn(req, None).await.expect("spawn");

        let pid = wait_for_pid_file(&pid_file, Duration::from_secs(5))
            .await
            .expect("pid file");
        // Strict precondition: reaper has taken Child (not just a fixed sleep).
        wait_until_child_taken(&reg, &id, Duration::from_secs(5))
            .await
            .expect("reaper should take Child");

        assert!(
            process_alive(pid),
            "precondition: sleep child pid {pid} should be alive"
        );

        let snap = reg.kill(&id).await.expect("kill");
        assert!(
            matches!(
                snap.status,
                BackgroundTaskStatus::Killing | BackgroundTaskStatus::Killed
            ),
            "unexpected status {:?}",
            snap.status
        );

        let final_snap = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("wait after kill");
        assert_eq!(final_snap.status, BackgroundTaskStatus::Killed);

        for _ in 0..50 {
            if !process_alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_alive(pid),
            "kill must terminate sleep child pid {pid} even after Child was taken"
        );
    }

    /// Session/registry drop must reap Running processes without an explicit kill
    /// (KillOnDrop must not be kept alive by reaper tasks).
    /// Unix-only for the same pid-namespace reason as above.
    #[cfg(unix)]
    #[tokio::test]
    async fn registry_drop_reaps_running_sleep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 60", pid_file.display());
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("sh", vec!["-c".into(), script], dir.path().to_path_buf());
        let _id = reg.spawn(req, None).await.expect("spawn");
        let pid = wait_for_pid_file(&pid_file, Duration::from_secs(5))
            .await
            .expect("pid file");
        assert!(
            process_alive(pid),
            "precondition: sleep child pid {pid} should be alive"
        );

        drop(reg);

        for _ in 0..50 {
            if !process_alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !process_alive(pid),
            "dropping the registry handle must reap sleep pid {pid}"
        );
    }

    /// Complement to `registry_drop_reaps_running_sleep`: a per-turn engine holds
    /// a *clone* of the process-lived registry, so dropping that clone at turn end
    /// must NOT reap background processes — only the last handle (process exit)
    /// does. This is the invariant the app-level registry hoist relies on so
    /// `background=true` servers survive across turns.
    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_registry_clone_keeps_tasks_alive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 60", pid_file.display());
        let reg = BackgroundTaskRegistry::new();
        let req = ProcessRequest::new("sh", vec!["-c".into(), script], dir.path().to_path_buf());
        let id = reg.spawn(req, None).await.expect("spawn");
        let pid = wait_for_pid_file(&pid_file, Duration::from_secs(5))
            .await
            .expect("pid file");

        // Simulate a turn ending: the engine's registry clone goes out of scope.
        let clone = reg.clone();
        drop(clone);

        // The process must stay alive and the task must remain queryable on the
        // surviving handle across a window that comfortably exceeds reap timing.
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(
                process_alive(pid),
                "a clone drop must not reap background pid {pid}"
            );
        }
        assert!(
            reg.get(&id).await.is_some(),
            "surviving handle must still know the task id after a clone drop"
        );

        drop(reg); // last handle: reaping is allowed now.
    }

    #[tokio::test]
    async fn spawn_honors_sandbox_fields_on_process_request() {
        // Smoke: confined ProcessRequest spawns and produces stdout (wrap path
        // does not refuse a normal confined command). OS confinement canaries
        // are `background_confined_blocks_write_outside_workspace` below and
        // `windows_confine::windows_canaries`.
        let reg = host_registry();
        let ws = tempfile::tempdir().expect("ws");
        let (program, args) = leveler_test_support::echo_command("sandboxed-bg");
        let mut req = ProcessRequest::new(program, args, ws.path().to_path_buf());
        // Ask for a network deny only where this spawn can actually enforce
        // one: the Unix wrappers carry it for any scope, while Windows only
        // enforces it on the AppContainer read-confined path. This request is
        // not read-confined, so a Windows deny would be refused rather than
        // run open (asserted in `windows_sandbox`).
        req.deny_network =
            !cfg!(windows) && crate::windows_sandbox::probe_sandbox_capabilities().network_deny;
        req.write_scope = crate::WriteScope::Workspace {
            root: ws.path().to_path_buf(),
        };
        let id = reg.spawn(req, None).await.expect("spawn confined");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_secs(10)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait");
        assert_eq!(snap.status, BackgroundTaskStatus::Exited);
        assert_eq!(snap.exit_code, Some(0));
        assert!(
            snap.log.contains("sandboxed-bg"),
            "sandboxed background echo should produce log: {}",
            snap.log
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn retained_log_identifies_stdout_and_stderr() {
        let reg = BackgroundTaskRegistry::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "printf out; printf err >&2".into()],
            dir.path().to_path_buf(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        let snap = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("wait");

        assert!(snap.log.contains("[stdout] out"), "log: {}", snap.log);
        assert!(snap.log.contains("[stderr] err"), "log: {}", snap.log);
    }

    /// Four concurrently spawned tasks must keep their own stdout/stderr and
    /// their own pid: the live `Output` stream is tagged by task id, so a
    /// viewer (and a `/btw` reader) can never attribute one task's line to
    /// another. Also covers the mechanical fact the detail pane shows (pid).
    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_tasks_keep_output_and_pid_separate() {
        let reg = host_registry();
        let dir = tempfile::tempdir().expect("tempdir");
        let mut rx = reg.subscribe();
        let mut ids = Vec::new();
        for i in 0..4 {
            let script = format!("printf 'out-{i}-{i}-{i}\\n'; printf 'err-{i}-{i}-{i}\\n' >&2");
            let req =
                ProcessRequest::new("sh", vec!["-c".into(), script], dir.path().to_path_buf());
            let id = reg.spawn(req, None).await.expect("spawn");
            let snap = reg.get(&id).await.expect("live snapshot");
            assert!(
                snap.pid.is_some_and(|pid| pid > 0),
                "task {id} must expose its pid"
            );
            ids.push(id);
        }

        // Drain the lifecycle stream until every task has exited terminally.
        let mut chunks: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut exited = std::collections::HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while exited.len() < ids.len() && Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Ok(BackgroundTaskEvent::Output { task_id, chunk, .. })) => {
                    chunks.entry(task_id).or_default().push_str(&chunk);
                }
                Ok(Ok(BackgroundTaskEvent::Exited { task, .. })) => {
                    exited.insert(task.id);
                }
                Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                Err(_) => break,
            }
        }

        for (i, id) in ids.iter().enumerate() {
            let seen = chunks.get(id).cloned().unwrap_or_default();
            assert!(
                seen.contains(&format!("out-{i}-{i}-{i}")),
                "task {id} must see its own stdout, got {seen:?}"
            );
            assert!(
                seen.contains(&format!("err-{i}-{i}-{i}")),
                "task {id} must see its own stderr, got {seen:?}"
            );
            for other in 0..4 {
                if other != i {
                    let foreign = format!("out-{other}-{other}-{other}");
                    assert!(
                        !seen.contains(&foreign),
                        "task {id} leaked another task's line {foreign}: {seen:?}"
                    );
                }
            }
        }
    }

    /// A chatty process must not grow the registry's retained log without
    /// bound: the cap holds, UTF-8 stays valid, and the truncation is explicit.
    #[cfg(unix)]
    #[tokio::test]
    async fn high_volume_output_stays_bounded() {
        let reg = host_registry();
        let dir = tempfile::tempdir().expect("tempdir");
        // ~12k lines, far past the 256 KiB cap.
        let script = "i=0; while [ $i -lt 12000 ]; do printf 'line-%05d-xxxxxxxxxxxxxxxxxxxxxxxx\\n' $i; i=$((i+1)); done";
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), script.to_string()],
            dir.path().to_path_buf(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_secs(30)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait");
        assert!(
            snap.log.len() <= MAX_LOG_BYTES + 64,
            "retained log must stay bounded, was {} bytes",
            snap.log.len()
        );
        assert!(
            snap.log.contains("truncated"),
            "early output must be explicitly marked as dropped"
        );
        assert!(snap.log.is_char_boundary(snap.log.len()));
        // The newest output is what a live reader needs, so the tail survives.
        assert!(
            snap.log.contains("line-11999"),
            "the retained window must keep the newest lines"
        );
    }

    /// Real OS confinement canary for background spawn (mirrors foreground
    /// seatbelt/bwrap write-outside tests).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn background_confined_blocks_write_outside_workspace() {
        #[cfg(target_os = "linux")]
        {
            if std::process::Command::new("bwrap")
                .arg("--version")
                .output()
                .is_err()
            {
                eprintln!("skipping: bubblewrap is not installed");
                return;
            }
        }

        let home = std::path::PathBuf::from(std::env::var("HOME").expect("HOME set"));
        let base = home.join(format!(".leveler-bg-sbtest-{}", std::process::id()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ws = ws.canonicalize().unwrap();

        let reg = host_registry();

        // Write inside workspace: allowed.
        let mut inside = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo hi > ok.txt".into()],
            ws.clone(),
        );
        inside.write_scope = crate::WriteScope::Workspace { root: ws.clone() };
        let id = reg.spawn(inside, None).await.expect("spawn inside");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_secs(10)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait inside");
        assert_eq!(
            snap.exit_code,
            Some(0),
            "write inside workspace should succeed: {snap:?}"
        );
        assert!(ws.join("ok.txt").exists());

        // Write to a sibling under $HOME (outside writable roots): blocked.
        let escape = base.join("escape.txt");
        let _ = std::fs::remove_file(&escape);
        let mut outside = ProcessRequest::new(
            "sh",
            vec!["-c".into(), format!("echo x > {}", escape.display())],
            ws.clone(),
        );
        outside.write_scope = crate::WriteScope::Workspace { root: ws.clone() };
        let id = reg.spawn(outside, None).await.expect("spawn outside");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_secs(10)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait outside");
        assert!(
            snap.exit_code != Some(0),
            "write outside workspace must be blocked: {snap:?}"
        );
        assert!(
            !escape.exists(),
            "escape file must not exist after confined background write"
        );

        // Cache contents are writable, but the trusted leaf itself must not be
        // unlinked and replaced by a background child.
        let prepared = prepare_sandbox_paths(reg.runner.environment(), &ws, false, false).unwrap();
        let registry_root = prepared.tool_cache_path().join("cargo/registry");
        drop(prepared);
        let sentinel_dir = base.join("cache-escape");
        std::fs::create_dir_all(&sentinel_dir).unwrap();
        std::fs::write(sentinel_dir.join("sentinel"), "unchanged").unwrap();
        let script = "target=$(readlink \"$CARGO_HOME/registry\")\nrm -rf \"$target\" || exit 91\nln -s \"$1\" \"$target\"";
        let mut poison = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                script.into(),
                "sh".into(),
                sentinel_dir.display().to_string(),
            ],
            ws.clone(),
        );
        poison.write_scope = crate::WriteScope::Workspace { root: ws.clone() };
        let id = reg.spawn(poison, None).await.expect("spawn cache poison");
        let snap = reg
            .wait(
                &id,
                Some(Duration::from_secs(10)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait cache poison");
        assert_ne!(snap.exit_code, Some(0), "cache leaf replacement: {snap:?}");
        assert!(registry_root.is_dir());
        assert!(
            !std::fs::symlink_metadata(&registry_root)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(sentinel_dir.join("sentinel")).unwrap(),
            "unchanged"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// CASE A + CASE C: a task whose direct child exits while a descendant
    /// keeps the log pipes open is still the owner of that descendant's
    /// process group. It must stay non-terminal, stay stoppable after the
    /// `Child` handle is gone, and a kill must terminate the whole group.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_descendant_outliving_the_direct_child_keeps_the_task_stoppable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let child_pid_file = dir.path().join("child.pid");
        let desc_pid_file = dir.path().join("desc.pid");
        let reg = host_registry();
        // `sh` exits at once; the backgrounded `sleep` inherits the child's
        // stdout/stderr (so the pumps never see EOF) and its process group.
        let req = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                format!(
                    "echo $$ > '{}'; sleep 30 & echo $! > '{}'",
                    child_pid_file.display(),
                    desc_pid_file.display()
                ),
            ],
            dir.path().to_path_buf(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        let child = wait_for_pid_file(&child_pid_file, Duration::from_secs(5))
            .await
            .expect("direct child pid");
        let descendant = wait_for_pid_file(&desc_pid_file, Duration::from_secs(5))
            .await
            .expect("descendant pid");

        wait_until_child_taken(&reg, &id, Duration::from_secs(5))
            .await
            .expect("reaper must hold the Child handle");
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(child) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!process_alive(child), "the direct child must have exited");
        assert!(
            process_alive(descendant),
            "the descendant must still be running"
        );

        let snap = reg.get(&id).await.expect("retained");
        assert!(
            snap.status.is_active(),
            "the task still owns the live descendant: {:?}",
            snap.status
        );
        assert_eq!(reg.alive_count().await, 1);

        // This is the defect: with the identity dropped at child reap, kill
        // failed with "no process identity to signal".
        reg.kill(&id)
            .await
            .expect("kill must reach the retained process group");

        let deadline = Instant::now() + Duration::from_secs(5);
        while reg.get(&id).await.is_some_and(|s| s.status.is_active()) && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let final_snap = reg.get(&id).await.expect("retained");
        assert_eq!(final_snap.status, BackgroundTaskStatus::Killed);
        assert!(
            !process_alive(descendant),
            "kill must terminate the descendant too"
        );
        assert_eq!(
            reg.alive_count().await,
            0,
            "no ghost Running task may remain"
        );
    }

    /// CASE B + CASE E (group gone first): a descendant that ends on its own
    /// terminates the task without a kill — even when it redirected its own
    /// output, so no pipe EOF ever signalled its end.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_descendant_that_exits_naturally_finishes_the_task() {
        let dir = tempfile::tempdir().expect("tempdir");
        let desc_pid_file = dir.path().join("desc.pid");
        let reg = host_registry();
        // The descendant redirects its own stdio, so the task's pipes EOF as
        // soon as `sh` exits; only the process group still proves it lives.
        let req = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                format!(
                    "sleep 1 >/dev/null 2>&1 & echo $! > '{}'",
                    desc_pid_file.display()
                ),
            ],
            dir.path().to_path_buf(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        let descendant = wait_for_pid_file(&desc_pid_file, Duration::from_secs(5))
            .await
            .expect("descendant pid");

        // The direct child is reaped and the pipes EOF well before `sleep 1`
        // ends; EOF must not be read as task liveness.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mid = reg.get(&id).await.expect("retained");
        assert!(
            mid.status.is_active(),
            "pipe EOF alone must not finish a task whose group is alive: {:?}",
            mid.status
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while reg.get(&id).await.is_some_and(|s| s.status.is_active()) && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let final_snap = reg.get(&id).await.expect("retained");
        assert_eq!(final_snap.status, BackgroundTaskStatus::Exited);
        assert!(
            !process_alive(descendant),
            "the descendant exited on its own"
        );
        assert_eq!(reg.alive_count().await, 0);
    }

    /// CASE D: an ordinary short command still finishes promptly and keeps its
    /// captured output — the group watcher and bounded final drain add no
    /// visible stall.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_short_command_finishes_promptly_with_its_output() {
        let reg = host_registry();
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo done-marker".into()],
            std::env::temp_dir(),
        );
        let id = reg.spawn(req, None).await.expect("spawn");
        let started = Instant::now();
        let snap = reg
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .expect("wait");
        assert_eq!(snap.status, BackgroundTaskStatus::Exited);
        assert!(snap.log.contains("done-marker"), "log: {}", snap.log);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "a short task must not stall on the group/drain step: {:?}",
            started.elapsed()
        );
        assert_eq!(reg.alive_count().await, 0);
    }

    /// CASE F: a kill racing natural completion settles the task exactly once,
    /// with no panic and no ghost `Running` record.
    #[cfg(unix)]
    #[tokio::test]
    async fn kill_racing_natural_exit_is_idempotent() {
        for _ in 0..20 {
            let reg = host_registry();
            let id = reg
                .spawn(
                    ProcessRequest::new("true", Vec::new(), std::env::temp_dir()),
                    None,
                )
                .await
                .expect("spawn");
            // The kill may land before or after the reaper finalizes; both
            // must be safe and produce exactly one terminal.
            let _ = reg.kill(&id).await;
            let deadline = Instant::now() + Duration::from_secs(5);
            while reg.get(&id).await.is_some_and(|s| s.status.is_active())
                && Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let snap = reg.get(&id).await.expect("retained");
            assert!(
                snap.status.is_terminal(),
                "a raced kill must settle once: {:?}",
                snap.status
            );
            assert_eq!(reg.alive_count().await, 0);
        }
    }

    /// The read-only blocker list a retiring runtime reports is the SAME set
    /// `alive_count` counts, and it names the command.
    #[cfg(unix)]
    #[tokio::test]
    async fn active_snapshots_name_every_live_blocker() {
        let reg = host_registry();
        let id = reg
            .spawn(
                ProcessRequest::new("sleep", vec!["30".into()], std::env::temp_dir()),
                None,
            )
            .await
            .expect("spawn");
        let blockers = reg.active_snapshots().await;
        assert_eq!(blockers.len(), 1, "{blockers:?}");
        assert_eq!(blockers[0].id, id);
        assert_eq!(blockers[0].program, "sleep");
        assert_eq!(reg.alive_count().await, blockers.len());
        let _ = reg.kill(&id).await;
    }

    #[cfg(unix)]
    async fn wait_for_pid_file(path: &std::path::Path, timeout: Duration) -> Option<u32> {
        let start = Instant::now();
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                return Some(pid);
            }
            if start.elapsed() > timeout {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[cfg(unix)]
    async fn wait_until_child_taken(
        reg: &BackgroundTaskRegistry,
        id: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        let start = Instant::now();
        loop {
            match reg.child_taken_for_test(id).await {
                Some(true) => return Ok(()),
                Some(false) => {}
                None => return Err(format!("task `{id}` disappeared before Child take")),
            }
            if start.elapsed() > timeout {
                return Err(format!(
                    "timed out waiting for reaper to take Child of `{id}`"
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        use nix::sys::signal::kill;
        use nix::unistd::Pid;
        // signal 0 = existence check
        kill(Pid::from_raw(pid as i32), None).is_ok()
    }
}

/// PR 4: the background registry spawns through the same `CommandRunner`
/// as the foreground, so one policy yields one result in both.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod unified_runner_tests {
    use super::tests::host_registry;
    use super::*;
    use crate::WriteScope;
    use crate::command::ProcessRequest;

    #[cfg(target_os = "linux")]
    fn bwrap_available() -> bool {
        std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    fn bwrap_available() -> bool {
        true
    }

    fn confined_request(ws: &std::path::Path, script: String) -> ProcessRequest {
        let mut req = ProcessRequest::new("sh", vec!["-c".into(), script], ws.to_path_buf());
        req.write_scope = WriteScope::Workspace {
            root: ws.to_path_buf(),
        };
        req
    }

    /// Same policy, foreground and background: an outside write is blocked
    /// the same way on both paths, and the workspace write succeeds on both.
    #[tokio::test]
    async fn foreground_and_background_enforce_the_same_write_scope() {
        if !bwrap_available() {
            eprintln!("skipping: bubblewrap is not installed");
            return;
        }
        let home = std::path::PathBuf::from(std::env::var("HOME").expect("HOME set"));
        let base = home.join(format!(".leveler-unified-{}", std::process::id()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ws = ws.canonicalize().unwrap();
        let reg = super::tests::host_registry();
        let runner = reg.runner.clone();

        for (label, escape) in [
            ("fg", base.join("fg-escape.txt")),
            ("bg", base.join("bg-escape.txt")),
        ] {
            let _ = std::fs::remove_file(&escape);
            let inside = confined_request(&ws, format!("echo hi > {label}-ok.txt"));
            let outside = confined_request(&ws, format!("echo x > {}", escape.display()));
            let (inside_code, outside_code) = if label == "fg" {
                let a = runner.run(inside, CancellationToken::new()).await.unwrap();
                let b = runner.run(outside, CancellationToken::new()).await.unwrap();
                (a.exit_code, b.exit_code)
            } else {
                let a = reg.spawn(inside, None).await.unwrap();
                let a = reg
                    .wait(&a, Some(Duration::from_secs(10)), &CancellationToken::new())
                    .await
                    .unwrap();
                let b = reg.spawn(outside, None).await.unwrap();
                let b = reg
                    .wait(&b, Some(Duration::from_secs(10)), &CancellationToken::new())
                    .await
                    .unwrap();
                (a.exit_code, b.exit_code)
            };
            assert_eq!(
                inside_code,
                Some(0),
                "{label}: workspace write must succeed"
            );
            assert_ne!(
                outside_code,
                Some(0),
                "{label}: outside write must be blocked"
            );
            assert!(ws.join(format!("{label}-ok.txt")).exists(), "{label}");
            assert!(!escape.exists(), "{label}: escape file must not exist");
        }
        std::fs::remove_dir_all(&base).ok();
    }

    /// Network deny/allow, measured against a real local listener, through
    /// both paths.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn network_policy_is_enforced_the_same_way_fg_and_bg() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let reg = super::tests::host_registry();
        let runner = reg.runner.clone();
        let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");

        for deny in [true, false] {
            let mut fg = ProcessRequest::new(
                "bash",
                vec!["-c".into(), connect.clone()],
                dir.path().to_path_buf(),
            );
            fg.deny_network = deny;
            let bg = fg.clone();
            let fg_out = runner.run(fg, CancellationToken::new()).await.unwrap();
            let id = reg.spawn(bg, None).await.unwrap();
            let bg_out = reg
                .wait(
                    &id,
                    Some(Duration::from_secs(10)),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            if deny {
                assert_ne!(
                    fg_out.exit_code,
                    Some(0),
                    "fg: connect must fail under deny_network"
                );
                assert_ne!(
                    bg_out.exit_code,
                    Some(0),
                    "bg: connect must fail under deny_network"
                );
            } else {
                assert_eq!(
                    fg_out.exit_code,
                    Some(0),
                    "fg: connect must succeed: {fg_out:?}"
                );
                assert_eq!(
                    bg_out.exit_code,
                    Some(0),
                    "bg: connect must succeed: {bg_out:?}"
                );
            }
        }
        drop(listener);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn settlement_waits_for_descendant_writes() {
        let dir = leveler_test_support::git::scratch_repo();
        let snapshot = crate::WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        let registry = super::tests::host_registry();
        let request = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "(while [ ! -e release ]; do sleep 0.01; done; printf late > late.txt) &".into(),
            ],
            dir.path().to_path_buf(),
        );
        let id = registry
            .spawn(
                request,
                Some(MutationBaseline {
                    snapshot,
                    workspace_root: dir.path().to_path_buf(),
                    write_scope: crate::WriteScope::Unrestricted,
                }),
            )
            .await
            .unwrap();
        let before_release = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let st = registry.inner.lock().await;
                let task = st.tasks.get(&id).unwrap();
                if task.process_done {
                    break task.settlement.is_some();
                }
                drop(st);
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("direct child must exit");
        std::fs::write(dir.path().join("release"), "go").unwrap();
        let _ = registry
            .wait(&id, Some(Duration::from_secs(5)), &CancellationToken::new())
            .await
            .unwrap();
        let settlement = registry.take_settlement(&id).await.unwrap();
        assert!(
            !before_release,
            "settlement must remain pending while the descendant can write"
        );
        assert!(
            settlement.modified.contains(&"late.txt".to_string()),
            "{settlement:?}"
        );
    }

    /// A reservation for a spawn the host never admitted owns no process: the
    /// intent was never persisted to `intents.json` and the archive has no fact
    /// for it. Releasing it loses nothing and unblocks the runtime; keeping it
    /// forever blocks every future start.
    #[tokio::test]
    async fn reconcile_releases_reservations_the_host_never_admitted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo,
            executable: PathBuf::from("unused-test-executable"),
        };
        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        journal
            .prepare("host-never-admitted", "owner", "parent", None)
            .await
            .expect("admission");
        let registry = host_registry().with_execution_host(config.clone());
        registry
            .reconcile_hosted()
            .await
            .expect("residue must not block the runtime forever");
        assert!(
            journal.pending().unwrap().is_empty(),
            "the released reservation must be gone"
        );
    }

    /// An absent host's archive can still hold proven terminal tasks whose
    /// semantic admission was lost. Recovery commits them and reports the
    /// residue a client can show; a second pass reports nothing new.
    #[tokio::test]
    async fn absent_host_reports_newly_recovered_tasks_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        std::fs::create_dir_all(&config.state_dir).unwrap();
        secure_test_state_dir(&config);
        std::fs::write(
            config.state_dir.join("tasks.json"),
            task_archive("host-recovered", "Exited", &config.repo_root),
        )
        .unwrap();
        let registry = host_registry().with_execution_host(config);

        let first = registry
            .reconcile_hosted()
            .await
            .unwrap()
            .expect("new settlements are reported");
        assert_eq!(first.tasks.len(), 1);
        assert_eq!(first.tasks[0].task_id, "host-recovered");
        assert_eq!(first.tasks[0].previous, BackgroundTaskStatus::Exited);
        let second = registry.reconcile_hosted().await.unwrap();
        assert!(
            second.is_none(),
            "already-settled residue must not be reported again: {second:?}"
        );
    }

    /// A reservation is settled once its task is finished and its process is
    /// proven gone; every case that may still own a process keeps it. Retaining
    /// one is a report, not a startup failure: the reservation is scoped to the
    /// session that admitted it.
    #[tokio::test]
    async fn reconcile_settles_finished_tasks_and_keeps_unprovable_ones() {
        for case in [
            "finished",
            "gone-unobserved",
            "unknown-without-evidence",
            "live-group",
            "unresolved-intent",
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let repo = dir.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            let config = crate::execution_host::ExecutionHostConfig {
                state_dir: dir.path().join("host"),
                repo_root: repo.clone(),
                executable: PathBuf::from("unused-test-executable"),
            };
            std::fs::create_dir_all(&config.state_dir).unwrap();
            secure_test_state_dir(&config);
            let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
                .expect("journal");
            journal
                .prepare("host-case", "owner", "parent", None)
                .await
                .expect("admission");
            let mut live_group = None;
            match case {
                "finished" => std::fs::write(
                    config.state_dir.join("tasks.json"),
                    task_archive("host-case", "Exited", &config.repo_root),
                )
                .unwrap(),
                "gone-unobserved" => std::fs::write(
                    config.state_dir.join("tasks.json"),
                    lossy_task_archive("host-case", "Unknown", &config.repo_root, "Gone", 4242),
                )
                .unwrap(),
                // `Unknown` with no recovery evidence means the owner lost
                // observation of a process it could not prove dead.
                "unknown-without-evidence" => std::fs::write(
                    config.state_dir.join("tasks.json"),
                    task_archive("host-case", "Unknown", &config.repo_root),
                )
                .unwrap(),
                "live-group" => {
                    let pid = spawn_live_group();
                    std::fs::write(
                        config.state_dir.join("tasks.json"),
                        lossy_task_archive(
                            "host-case",
                            "Unknown",
                            &config.repo_root,
                            "Present",
                            pid,
                        ),
                    )
                    .unwrap();
                    live_group = Some(pid);
                }
                "unresolved-intent" => {
                    std::fs::write(config.state_dir.join("intents.json"), b"[]").unwrap();
                    std::fs::write(
                        config.state_dir.join("intents.unresolved.json"),
                        br#"[{"intent":{"id":"host-case","owner":"owner","program":"sh","args":[],"cwd":"/tmp","started_at_ms":0},"observed_at_ms":0}]"#,
                    )
                    .unwrap();
                }
                other => panic!("unknown case {other}"),
            }
            let registry = host_registry().with_execution_host(config.clone());
            registry
                .reconcile_hosted()
                .await
                .expect("retaining a reservation must not fail the runtime");
            let pending = journal.pending().unwrap().len();
            match case {
                "finished" | "gone-unobserved" => {
                    assert_eq!(pending, 0, "case {case} is proven finished")
                }
                _ => assert_eq!(pending, 1, "case {case} may still own a process"),
            }
            if let Some(pid) = live_group {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid as i32),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
        }
    }

    /// The reported failure: a host died while its archive still said `Running`.
    /// Recovery converges that fact from OS evidence and settles the write
    /// reservation, so the next start is not blocked forever.
    #[cfg(unix)]
    #[tokio::test]
    async fn reconcile_converges_a_running_task_left_by_a_dead_host() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        std::fs::create_dir_all(&config.state_dir).unwrap();
        secure_test_state_dir(&config);
        std::fs::write(
            config.state_dir.join("tasks.json"),
            task_archive_with_pid("host-lost", "Running", &repo, exited_group_leader()),
        )
        .unwrap();
        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        journal
            .prepare("host-lost", "owner", "parent", None)
            .await
            .expect("admission");

        let registry = host_registry().with_execution_host(config.clone());
        registry
            .reconcile_hosted()
            .await
            .expect("a dead host's finished task must not block the runtime");
        assert!(
            journal.pending().unwrap().is_empty(),
            "the settled task no longer reserves its namespace"
        );
        let records = crate::execution_host::HostRecords::read(&config.state_dir).unwrap();
        let task = records.task("host-lost").expect("the record is kept");
        assert_eq!(task.snapshot.status, BackgroundTaskStatus::Unknown);
        assert_eq!(
            task.loss.as_ref().map(|loss| loss.process),
            Some(crate::execution_host::ProcessPresence::Gone)
        );
    }

    /// A historical task can outlive the semantic journal: the archive is the
    /// host's own file, while admissions live in the runtime's state dir. When
    /// that dir is recreated (or the task predates it), the exit fact survives
    /// but the baseline does not. Startup must record that uncertainty instead
    /// of failing every turn on the missing file.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconcile_settles_a_proven_task_whose_admission_is_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        std::fs::create_dir_all(&config.state_dir).unwrap();
        secure_test_state_dir(&config);
        let mut archive: Vec<serde_json::Value> =
            serde_json::from_slice(&task_archive("host-legacy", "Exited", &repo)).unwrap();
        archive.extend(
            serde_json::from_slice::<Vec<serde_json::Value>>(&lossy_task_archive(
                "host-lost-legacy",
                "Unknown",
                &repo,
                "Gone",
                4242,
            ))
            .unwrap(),
        );
        std::fs::write(
            config.state_dir.join("tasks.json"),
            serde_json::to_vec(&archive).unwrap(),
        )
        .unwrap();
        // No `journal.prepare`: this is the production residue.
        let server = tokio::spawn(crate::execution_host::serve(config.clone()));
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if crate::execution_host::ExecutionHostClient::connect(config.clone())
                    .await
                    .is_ok()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("in-process host must answer");

        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        let registry = host_registry().with_execution_host(config.clone());
        registry
            .reconcile_hosted()
            .await
            .expect("a missing historical admission must not block recovery");

        let record = journal.read("host-legacy").expect("compatibility record");
        let settlement = record
            .settlement
            .clone()
            .expect("the proven exit is settled");
        assert!(
            settlement
                .note
                .as_deref()
                .is_some_and(|note| note.contains("no semantic admission")),
            "the missing baseline must be stated, not fabricated: {settlement:?}"
        );
        assert!(
            settlement.modified.is_empty(),
            "there is no observed change set: {settlement:?}"
        );
        // A recovery-proven exit takes the same path and additionally says the
        // exit was not observed at process exit.
        let lost = journal.read("host-lost-legacy").expect("lost record");
        let lost_settlement = lost.settlement.expect("the gone process is settled");
        let lost_note = lost_settlement.note.as_deref().unwrap_or_default();
        assert!(lost_note.contains("lost"), "{lost_note}");
        assert!(lost_note.contains("no semantic admission"), "{lost_note}");
        // A second startup reads the same settlement instead of diffing again
        // and must stay quiet; the acknowledged archive record is retained by
        // the host until its bounded retention evicts it.
        registry
            .reconcile_hosted()
            .await
            .expect("a repeated recovery is idempotent");
        let again = journal.read("host-legacy").unwrap();
        assert_eq!(
            serde_json::to_value(&again.settlement).unwrap(),
            serde_json::to_value(&record.settlement).unwrap()
        );
        server.abort();
    }

    /// Two runtimes may boot against the same host state. The semantic owner
    /// lock selects one settlement; the other reads the committed result. No
    /// task is settled twice and neither boot fails.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_recoveries_commit_one_settlement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        std::fs::create_dir_all(&config.state_dir).unwrap();
        secure_test_state_dir(&config);
        std::fs::write(
            config.state_dir.join("tasks.json"),
            task_archive("host-legacy", "Exited", &repo),
        )
        .unwrap();
        let server = tokio::spawn(crate::execution_host::serve(config.clone()));
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if crate::execution_host::ExecutionHostClient::connect(config.clone())
                    .await
                    .is_ok()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("in-process host must answer");

        let first = host_registry().with_execution_host(config.clone());
        let second = host_registry().with_execution_host(config.clone());
        let (first, second) = tokio::join!(first.reconcile_hosted(), second.reconcile_hosted());
        first.expect("the first boot must settle or observe the settlement");
        second.expect("the second boot must settle or observe the settlement");

        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        let record = journal.read("host-legacy").expect("compatibility record");
        assert!(record.settlement.is_some(), "the exit is settled once");
        let files = std::fs::read_dir(config.semantic_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .count();
        assert_eq!(files, 1, "one durable record, not one per runtime");
        server.abort();
    }

    /// A corrupt journal entry proves nothing and must keep its reservation,
    /// but it must not close the runtime or the session projection. Write
    /// ownership stays fail-closed through `write_conflicts`.
    #[tokio::test]
    async fn reconcile_reports_a_corrupt_journal_without_blocking_startup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo,
            executable: PathBuf::from("unused-test-executable"),
        };
        std::fs::create_dir_all(&config.state_dir).unwrap();
        secure_test_state_dir(&config);
        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        journal
            .prepare("host-corrupt", "owner", "parent", None)
            .await
            .expect("admission");
        let record = std::fs::read_dir(config.semantic_dir())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
            .expect("admission file");
        std::fs::write(&record, b"{not json").unwrap();

        let registry = host_registry().with_execution_host(config.clone());
        registry
            .reconcile_hosted()
            .await
            .expect("a corrupt entry must not close the runtime");
        let conflicts = registry
            .write_conflicts("owner", &["src/lib.rs".into()])
            .await;
        assert!(
            conflicts
                .iter()
                .any(|conflict| conflict.contains("write ownership unavailable")),
            "write ownership must fail closed: {conflicts:?}"
        );
    }

    /// A live workload whose admission was lost still owns its namespace. The
    /// recovered reservation blocks overlapping writes for its session and is
    /// settled only after a proven exit.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_live_task_without_an_admission_keeps_its_write_reservation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        let server = tokio::spawn(crate::execution_host::serve(config.clone()));
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if crate::execution_host::ExecutionHostClient::connect(config.clone())
                    .await
                    .is_ok()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("in-process host must answer");
        let client = crate::execution_host::ExecutionHostClient::connect(config.clone())
            .await
            .expect("host client");
        // Spawn directly through the host, as a runtime without the semantic
        // journal would have: the archive has the fact, the journal does not.
        let request = ProcessRequest::new("sleep", vec!["30".into()], repo.clone());
        let (_, task) = crate::execution_host::ExecutionHostClient::spawn_recovering(
            config.clone(),
            "host-0123456789abcdef0123456789abcdef",
            request,
            "owner",
            "parent",
            BackgroundTaskLifetime::Runtime,
            BackgroundTaskOrigin::default(),
            None,
        )
        .await
        .expect("host admits the process");
        assert!(task.status.is_active());

        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        let registry = host_registry().with_execution_host(config.clone());
        registry
            .reconcile_hosted()
            .await
            .expect("a live unadmitted task must not block recovery");
        let pending = journal.pending().expect("pending reservations");
        assert_eq!(pending.len(), 1, "the live task must be protected");
        assert_eq!(pending[0].task_id, "host-0123456789abcdef0123456789abcdef");
        assert!(pending[0].baseline.is_none(), "no baseline is invented");
        assert!(
            registry
                .write_conflicts("owner", &["src/lib.rs".into()])
                .await
                .iter()
                .any(|conflict| conflict == "host-0123456789abcdef0123456789abcdef"),
            "the owning session must be blocked from overlapping writes"
        );
        assert!(
            registry
                .write_conflicts("another-session", &["src/lib.rs".into()])
                .await
                .iter()
                .any(|conflict| conflict == "host-0123456789abcdef0123456789abcdef"),
            "a recovered reservation has no known change set and protects the workspace"
        );

        client
            .kill_owned("host-0123456789abcdef0123456789abcdef", "owner")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if journal
                    .read("host-0123456789abcdef0123456789abcdef")
                    .ok()
                    .and_then(|record| record.settlement)
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the proven exit must settle");
        let settled = journal
            .read("host-0123456789abcdef0123456789abcdef")
            .unwrap()
            .settlement
            .expect("settlement");
        assert!(
            settled
                .note
                .as_deref()
                .is_some_and(|note| note.contains("no semantic admission")),
            "the recovered reservation keeps its provenance when it settles: {settled:?}"
        );
        assert!(journal.pending().unwrap().is_empty());
        server.abort();
    }

    /// A stale `Unknown/Present` record is not a permanent unknown: recovery
    /// re-observes the OS evidence, and only proof of absence settles it. The
    /// status stays `Unknown` because no exit code was ever observed.
    #[cfg(unix)]
    #[tokio::test]
    async fn reconcile_reproves_a_stale_unknown_record_and_settles_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: dir.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        std::fs::create_dir_all(&config.state_dir).unwrap();
        secure_test_state_dir(&config);
        std::fs::write(
            config.state_dir.join("tasks.json"),
            lossy_task_archive(
                "host-stale",
                "Unknown",
                &repo,
                "Present",
                exited_group_leader(),
            ),
        )
        .unwrap();
        let registry = host_registry().with_execution_host(config.clone());
        registry
            .reconcile_hosted()
            .await
            .expect("a proven-gone stale record must not block recovery");
        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        let record = journal.read("host-stale").expect("settled record");
        let note = record
            .settlement
            .expect("the gone process is settled")
            .note
            .unwrap_or_default();
        assert!(note.contains("lost"), "{note}");
        assert!(note.contains("no semantic admission"), "{note}");
        assert!(journal.pending().unwrap().is_empty());
        let records = crate::execution_host::HostRecords::read(&config.state_dir).unwrap();
        assert_eq!(
            records.task("host-stale").unwrap().snapshot.status,
            BackgroundTaskStatus::Unknown,
            "the recovery does not invent an exit code"
        );
    }

    /// A hosted task that exits before the next model round must keep the
    /// lifecycle tools advertised: the scope cache read before the spawn must
    /// not outlive the task record that the host archive now holds.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_hosted_task_completed_within_the_scope_cache_ttl_keeps_lifecycle_tools() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let config = crate::execution_host::ExecutionHostConfig {
            state_dir: root.path().join("host"),
            repo_root: repo.clone(),
            executable: PathBuf::from("unused-test-executable"),
        };
        let server = tokio::spawn(crate::execution_host::serve(config.clone()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while crate::execution_host::ExecutionHostClient::connect(config.clone())
                .await
                .is_err()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Execution Host became reachable");
        let registry = host_registry().with_execution_host(config.clone());
        // Prime the negative scope cache the way a model request before the
        // spawn does.
        assert_eq!(
            registry.try_may_need_lifecycle_tools("session-1"),
            Some(false)
        );
        let id = registry
            .spawn_owned_with_lifetime(
                ProcessRequest::new("sh", vec!["-c".into(), "exit 7".into()], repo.clone()),
                None,
                Some("session-1"),
                BackgroundTaskLifetime::Goal,
            )
            .await
            .expect("hosted task spawns");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if registry
                    .hosted_monitors
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("hosted monitor observes the exit");
        // The runtime settles the exited task's semantic admission; the host
        // archive keeps the task record.
        let journal = crate::host_settlement::SettlementJournal::open(&config.semantic_dir())
            .expect("journal");
        journal.reconcile(&id).await.expect("journal settles");
        assert!(journal.pending().unwrap().is_empty());
        assert_eq!(
            registry.try_may_need_lifecycle_tools("session-1"),
            Some(true),
            "a completed hosted task must keep wait_task visible to its owner"
        );
        server.abort();
    }

    /// The host state dir is owner-only in production; recovery validates that
    /// before it writes, so a fixture must be too.
    fn secure_test_state_dir(config: &crate::execution_host::ExecutionHostConfig) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&config.state_dir, std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
    }

    #[cfg(unix)]
    fn exited_group_leader() -> u32 {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .process_group(0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn group leader");
        let pid = child.id();
        child.wait().expect("reap group leader");
        pid
    }

    #[cfg(unix)]
    fn spawn_live_group() -> u32 {
        use std::os::unix::process::CommandExt;
        std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn live group")
            .id()
    }

    fn task_archive(id: &str, status: &str, root: &std::path::Path) -> Vec<u8> {
        task_archive_with_pid(id, status, root, 4242)
    }

    fn task_archive_with_pid(id: &str, status: &str, root: &std::path::Path, pid: u32) -> Vec<u8> {
        let task = serde_json::json!({
            "snapshot": {
                "id": id, "program": "sleep", "args": ["30"],
                "cwd": root, "status": status, "exit_code": null,
                "log": "", "duration_ms": 0, "pid": pid, "owner_scope": "owner"
            },
            "lifetime": "Persistent",
            "writer_scope": "parent",
            "write_scope": "Unrestricted",
            "process_id": pid,
            "started_at_ms": 0,
            "finished_at_ms": null,
            "log_end": 0,
            "log_prefix_len": 0
        });
        serde_json::to_vec(&vec![task]).unwrap()
    }

    /// A record as recovery writes it: terminal `Unknown` with the evidence that
    /// says whether a workload may still exist.
    fn lossy_task_archive(
        id: &str,
        status: &str,
        root: &std::path::Path,
        presence: &str,
        pid: u32,
    ) -> Vec<u8> {
        let bytes = task_archive_with_pid(id, status, root, pid);
        let mut tasks: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
        tasks[0]["loss"] = serde_json::json!({
            "observed_at_ms": 0,
            "previous": "Running",
            "process": presence,
        });
        serde_json::to_vec(&tasks).unwrap()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod terminal_acceptance_tests {
    use super::*;
    use nix::{
        sys::signal::kill,
        unistd::{Pid, getpgid},
    };

    async fn wait_until(mut ready: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("observable terminal condition deadline");
    }

    #[tokio::test]
    async fn agent_stop_requires_exact_user_terminal_consent_even_for_owner() {
        let workspace = tempfile::tempdir().unwrap();
        let registry = BackgroundTaskRegistry::new();
        let mut request = ProcessRequest::new(
            "/bin/sh",
            vec!["-c".into(), "read line".into()],
            workspace.path().into(),
        );
        request.unrestricted_execution = true;
        request.pty = Some(crate::command::PtySize { cols: 80, rows: 24 });
        let id = registry
            .spawn_owned(request, None, Some("owner"))
            .await
            .unwrap();
        let pid = registry.get_owned(&id, "owner").await.unwrap().pid.unwrap();
        let result = registry.kill_for_agent(&id, "owner", false, None).await;
        assert!(
            result.is_err(),
            "same-session stop without consent: {result:?}"
        );
        let (owner, terminal) = registry.peek_task_control(&id).await.unwrap();
        assert_eq!(owner.as_deref(), Some("owner"));
        assert!(terminal.is_some());
        assert!(registry.resource_identity(&id).await.unwrap().is_none());
        kill(Pid::from_raw(pid as i32), None).unwrap();
        registry.kill_owned(&id, "owner").await.unwrap();
        wait_until(|| kill(Pid::from_raw(pid as i32), None).is_err()).await;
    }

    #[tokio::test]
    async fn terminal_output_failure_preserves_observed_process_exit() {
        let workspace = tempfile::tempdir().unwrap();
        let registry = BackgroundTaskRegistry::new();
        for expected in [BackgroundTaskStatus::Exited, BackgroundTaskStatus::Killed] {
            let mut request = ProcessRequest::new(
                "/bin/sh",
                vec!["-c".into(), "read line; exit 7".into()],
                workspace.path().into(),
            );
            request.unrestricted_execution = true;
            request.pty = Some(crate::command::PtySize { cols: 80, rows: 24 });
            let id = registry
                .spawn_owned(request, None, Some("owner"))
                .await
                .unwrap();
            // Inject a capture failure at the capture boundary. The process
            // exit below is real and independent of this diagnostic fact.
            registry
                .inner
                .lock()
                .await
                .tasks
                .get_mut(&id)
                .unwrap()
                .terminal
                .as_mut()
                .unwrap()
                .output_error = Some("injected PTY capture failure".into());
            if expected == BackgroundTaskStatus::Killed {
                registry.kill_owned(&id, "owner").await.unwrap();
            } else {
                registry
                    .terminal_write(&id, "owner", b"done\r".to_vec())
                    .await
                    .unwrap();
            }
            let result = registry
                .wait_owned(
                    &id,
                    "owner",
                    Some(Duration::from_secs(5)),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.status, expected);
            if expected == BackgroundTaskStatus::Exited {
                assert_eq!(result.exit_code, Some(7));
            }
            let observed = registry
                .terminal_observe(&id, "owner", 0, 1024)
                .await
                .unwrap();
            assert_eq!(observed.snapshot.status, expected);
            assert_eq!(
                observed.output_error.as_deref(),
                Some("injected PTY capture failure")
            );
            assert_eq!(
                registry.kill_owned(&id, "owner").await.unwrap().status,
                expected
            );
        }
    }

    #[tokio::test]
    async fn terminal_concurrent_input_preserves_complete_chunks() {
        let workspace = tempfile::tempdir().unwrap();
        let registry = BackgroundTaskRegistry::new();
        let mut request = ProcessRequest::new(
            "/bin/sh",
            vec![
                "-c".into(),
                "stty raw -echo; printf READY; dd bs=1 count=131072 of=input.bin 2>/dev/null"
                    .into(),
            ],
            workspace.path().into(),
        );
        request.unrestricted_execution = true;
        request.pty = Some(crate::command::PtySize { cols: 80, rows: 24 });
        let id = registry
            .spawn_owned(request, None, Some("owner"))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if registry
                    .terminal_observe(&id, "owner", 0, 1024)
                    .await
                    .unwrap()
                    .data
                    .windows(5)
                    .any(|value| value == b"READY")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let (a, b) = tokio::join!(
            registry.terminal_write(&id, "owner", vec![b'A'; 65536]),
            registry.terminal_write(&id, "owner", vec![b'B'; 65536])
        );
        a.unwrap();
        b.unwrap();
        let result = registry
            .wait_owned(
                &id,
                "owner",
                Some(Duration::from_secs(8)),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.status, BackgroundTaskStatus::Exited);
        let bytes = std::fs::read(workspace.path().join("input.bin")).unwrap();
        assert_eq!(bytes.len(), 131072);
        assert!(bytes[..65536].iter().all(|byte| *byte == bytes[0]));
        assert!(bytes[65536..].iter().all(|byte| *byte != bytes[0]));
    }

    #[tokio::test]
    async fn terminal_zsh_jobs_ctrl_c_resize_and_close() {
        let workspace = tempfile::tempdir().unwrap();
        let owner = "terminal-owner";
        let registry = BackgroundTaskRegistry::new();
        let mut request = ProcessRequest::new(
            "/bin/zsh",
            vec!["-f".into(), "-i".into()],
            workspace.path().into(),
        );
        request.unrestricted_execution = true;
        request.pty = Some(crate::command::PtySize { cols: 91, rows: 37 });
        let id = registry
            .spawn_owned(request, None, Some(owner))
            .await
            .unwrap();
        let shell = registry.get_owned(&id, owner).await.unwrap().pid.unwrap() as i32;
        let pid_file = workspace.path().join("background.pid");
        let foreground_pid_file = workspace.path().join("foreground.pid");
        registry
            .terminal_write(
                &id,
                owner,
                b"stty -echo; sleep 300 & print -r -- $! > background.pid; /bin/sh -c 'echo $$ > foreground.pid; exec sleep 300'\r".to_vec(),
            )
            .await
            .unwrap();
        wait_until(|| {
            pid_file.exists()
                && std::fs::read_to_string(&pid_file).is_ok_and(|s| s.trim().parse::<i32>().is_ok())
        })
        .await;
        let background: i32 = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // A fork is visible in the session before zsh assigns its job group.
        // The foreground command's own marker proves it has started instead.
        wait_until(|| {
            std::fs::read_to_string(&foreground_pid_file)
                .is_ok_and(|s| s.trim().parse::<i32>().is_ok())
        })
        .await;
        let foreground: i32 = std::fs::read_to_string(foreground_pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_ne!(
            getpgid(Some(Pid::from_raw(background))).unwrap().as_raw(),
            shell
        );
        assert_ne!(
            getpgid(Some(Pid::from_raw(foreground))).unwrap().as_raw(),
            shell
        );
        assert!(kill(Pid::from_raw(shell), None).is_ok());
        assert!(kill(Pid::from_raw(background), None).is_ok());
        assert!(kill(Pid::from_raw(foreground), None).is_ok());
        assert!(
            registry
                .terminal_write(&id, "foreign-owner", vec![3])
                .await
                .is_err()
        );
        registry.terminal_write(&id, owner, vec![3]).await.unwrap();
        wait_until(|| kill(Pid::from_raw(foreground), None).is_err()).await;
        assert!(
            kill(Pid::from_raw(shell), None).is_ok(),
            "Ctrl-C preserves shell"
        );
        assert!(
            kill(Pid::from_raw(background), None).is_ok(),
            "Ctrl-C preserves background job"
        );
        registry
            .terminal_resize(
                &id,
                owner,
                crate::command::PtySize {
                    cols: 113,
                    rows: 41,
                },
            )
            .await
            .unwrap();
        registry
            .terminal_write(
                &id,
                owner,
                b"stty size > dimensions; pwd > actual-cwd; sleep 300\r".to_vec(),
            )
            .await
            .unwrap();
        wait_until(|| {
            std::fs::read_to_string(workspace.path().join("dimensions"))
                .is_ok_and(|s| s.trim() == "41 113")
                && workspace.path().join("actual-cwd").exists()
                && crate::pty::session_members(shell).unwrap().len() >= 3
        })
        .await;
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("dimensions"))
                .unwrap()
                .trim(),
            "41 113"
        );
        assert_eq!(
            std::fs::canonicalize(
                std::fs::read_to_string(workspace.path().join("actual-cwd"))
                    .unwrap()
                    .trim()
            )
            .unwrap(),
            std::fs::canonicalize(workspace.path()).unwrap()
        );
        let owned = crate::pty::session_members(shell).unwrap();
        registry.kill_owned(&id, owner).await.unwrap();
        wait_until(|| owned.iter().all(|pid| kill(*pid, None).is_err())).await;
        let done = registry
            .wait_owned(
                &id,
                owner,
                Some(Duration::from_secs(5)),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(done.status, BackgroundTaskStatus::Killed);
        registry
            .kill_owned(&id, owner)
            .await
            .expect("idempotent close");
    }
}
