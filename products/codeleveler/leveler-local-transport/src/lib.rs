//! Trusted local transport between CodeLeveler UI clients and the runtime.
#![forbid(unsafe_code)]

use std::path::Path;
#[cfg(any(unix, windows))]
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use leveler_client_protocol::{
    ApprovalPolicy, ClientCommand, ClientError, InteractiveRuntimeClient, ModelRef,
    PermissionProfile, ProtocolError, RuntimeEvent, RuntimeLinkFailure, RuntimeLinkFailureKind,
    RuntimeLinkState, SessionId, UiSessionSnapshot, UiTaskStatus,
};
#[cfg(any(unix, windows))]
use leveler_client_protocol::{CommandEnvelope, ProtocolEnvelope};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

fn event_for_tool_timing_peer(
    mut event: RuntimeEvent,
    supports_timing: bool,
) -> Option<RuntimeEvent> {
    if !supports_timing {
        match &mut event {
            RuntimeEvent::ToolTimingUpdated { .. } => return None,
            RuntimeEvent::SessionHistoryLoaded { entries, .. } => {
                let mut turn_start = false;
                entries.retain_mut(|entry| {
                    turn_start |= entry.turn_start;
                    if matches!(entry.event, RuntimeEvent::ToolTimingUpdated { .. }) {
                        return false;
                    }
                    entry.turn_start = turn_start;
                    turn_start = false;
                    true
                });
            }
            _ => {}
        }
    }
    Some(event)
}

/// Re-exported so every client that builds a
/// [`CreateSessionRequest`] names the collaboration axis through one type
/// instead of inventing its own string vocabulary.
pub use leveler_coding_workflow::CollaborationMode;

/// What kind of client opened a subscription.
///
/// The daemon serves every subscriber identically; this exists so the *count*
/// of attached local interactive UIs is knowable. The remote approval timeout
/// must not fire while a person could still be reading the prompt in their own
/// terminal, and that question cannot be answered without knowing who is
/// attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// A UI on this machine: the TUI, or the loopback web server.
    ///
    /// The default, and deliberately the safe direction for an older client
    /// that omits the field: counting an unknown subscriber as local can only
    /// suppress an auto-deny, whereas counting it as remote could expire a
    /// prompt a real person was answering.
    #[default]
    LocalInteractive,
    /// A remote client bridging a paired device.
    Remote,
}

/// Live count of attached local interactive UIs.
///
/// Cloned handles share one counter; a subscription holds a
/// [`LocalWaiterGuard`] for exactly as long as its connection is served, so a
/// dropped connection decrements even when the client vanished without saying
/// goodbye.
#[derive(Debug, Clone, Default)]
pub struct LocalWaiters(Arc<std::sync::Mutex<LocalPresence>>);

#[derive(Debug, Default)]
struct LocalPresence {
    count: usize,
    epoch: u64,
}

impl LocalWaiters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn count(&self) -> usize {
        self.0.lock().unwrap().count
    }

    /// A brief attachment invalidates a previously observed empty interval.
    pub fn idle_epoch(&self) -> Option<u64> {
        let presence = self.0.lock().unwrap();
        (presence.count == 0).then_some(presence.epoch)
    }

    /// Run the synchronous shutdown commit while no local client can attach.
    pub fn with_idle_epoch<T>(&self, epoch: u64, commit: impl FnOnce() -> T) -> Option<T> {
        let presence = self.0.lock().unwrap();
        (presence.count == 0 && presence.epoch == epoch).then(commit)
    }

    /// Count one attached local UI until the returned guard drops.
    pub fn attach(&self) -> LocalWaiterGuard {
        let mut presence = self.0.lock().unwrap();
        presence.count += 1;
        presence.epoch = presence.epoch.wrapping_add(1);
        LocalWaiterGuard(self.0.clone())
    }

    #[cfg(any(unix, windows))]
    fn attach_while_serving(&self, shutdown: &CancellationToken) -> Option<LocalWaiterGuard> {
        let mut presence = self.0.lock().unwrap();
        if shutdown.is_cancelled() {
            return None;
        }
        presence.count += 1;
        presence.epoch = presence.epoch.wrapping_add(1);
        Some(LocalWaiterGuard(self.0.clone()))
    }
}

/// Decrements its [`LocalWaiters`] on drop.
#[derive(Debug)]
pub struct LocalWaiterGuard(Arc<std::sync::Mutex<LocalPresence>>);

impl Drop for LocalWaiterGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap().count -= 1;
    }
}

/// Brings a dead local runtime back: called by the socket client when the
/// daemon stops answering. The implementation (the CLI's ensure-daemon path)
/// probes and, if needed, starts a fresh detached daemon for the same state
/// directory — same durable RuntimeId, fresh OwnerEpoch on reacquire; task
/// recovery itself stays in the daemon/engine. Idempotent: losing a
/// concurrent revival race and connecting to the winner is success.
#[async_trait]
pub trait RuntimeReviver: Send + Sync {
    /// Ensure a runtime is serving the endpoint again. `Err` = revival
    /// failed (reported, then retried by the caller's loop).
    async fn revive(&self) -> Result<(), String>;

    /// The build the endpoint answered with during the last FAILED revival,
    /// when it could be observed.
    ///
    /// A revival can fail precisely because the runtime that came up is not
    /// this client's build: the endpoint is reachable, but attaching would
    /// serve a generation this client was not built against. That observed
    /// identity is a fact the presentation layer needs — without it the only
    /// honest user-facing answer would be silence. `None` means nothing was
    /// proven and must not be read as a match.
    fn observed_build(&self) -> Option<leveler_client_protocol::BuildIdentity> {
        None
    }

    /// The failure that makes another revive attempt pointless.
    ///
    /// `revive()` returning `Err` only says this attempt failed; it does not
    /// say whether trying again could work. A pinned build conflict or a
    /// protocol major mismatch is resolved by a person (replacing/restarting
    /// the runtime), not by asking again every few seconds — that loop is how
    /// one 7.3-hour incident produced thousands of warnings and zero turns.
    /// The default is `None`: a reviver that cannot classify keeps the old
    /// retryable behavior.
    fn terminal_failure(&self) -> Option<leveler_client_protocol::RuntimeLinkFailure> {
        None
    }
}

/// Omitted legacy selection inherits only the connected runtime's workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CreateWorkspaceSelection {
    #[default]
    RuntimeDefault,
    None,
    Workspace {
        path: String,
    },
    /// A managed per-session directory rooted at the user's selected base.
    Managed {
        base: String,
    },
}

/// Everything the daemon needs to create a new interactive session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    /// Stable logical creation identity. Omission preserves legacy semantics;
    /// identified clients must reuse this ID after an unknown response.
    #[serde(default)]
    pub request_id: Option<leveler_client_protocol::CommandId>,
    #[serde(default)]
    pub workspace: CreateWorkspaceSelection,
    pub goal: String,
    pub model: Option<ModelRef>,
    pub mode: PermissionProfile,
    /// The permission contract to create the session under. `None` lets the
    /// runtime resolve it: V2 for a new session, V1 when an old project
    /// default explicitly asks for the legacy contract. A remote request must
    /// not use this field to widen anything; V1 is the stricter contract.
    #[serde(default)]
    pub permission_contract: Option<leveler_client_protocol::PermissionContract>,
    /// Whether this session auto-approves risky actions (unattended) or prompts.
    /// Carried on the trusted local transport so `--auto-approve` selects a
    /// per-session policy instead of forcing an in-process runtime. `default`
    /// keeps old clients (and any request that omits it) at `Interactive`; the
    /// remote boundary force-resets it so a remote client cannot elevate.
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    /// The collaboration axis this session is created with.
    ///
    /// `default` keeps old clients decodable. The value it fills in is the
    /// product default ([`CollaborationMode::Chat`]): an omitted field and an
    /// explicit `"chat"` are the same request, and neither can silently acquire
    /// the goal lifecycle. A goal is stated explicitly (`"goal"`). Resolved
    /// once at the daemon boundary and written to the session row, so
    /// TUI/Desktop/Web/CLI never each carry their own mode logic.
    #[serde(default)]
    pub collaboration: CollaborationMode,
}

/// Initial client state returned atomically with session creation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionBootstrap {
    pub session: UiSessionSnapshot,
    pub context_window: u32,
    /// A startup fact the runtime decided while creating this session that the
    /// person must see (today: the persisted default model could not be
    /// resolved here, so a configured model was used instead). It travels with
    /// the bootstrap because a client subscribes to the session's stream only
    /// after this call returns, and a notice emitted earlier would be lost.
    /// Additive: an older peer ignores it, a newer one treats absence as none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Bytes of one registered attachment, loaded from the runtime media store.
///
/// Remote clients never see a filesystem path. The content hash is the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentBytes {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Upper bound for a passive task-directory read on a single source.
pub const MAX_TASK_STATUS_IDS: usize = 256;

/// Runtime operations needed in addition to the stable interactive client
/// contract when a daemon owns session creation.
#[async_trait]
pub trait LocalRuntimeService: InteractiveRuntimeClient {
    /// Return known tasks from this source only. This must never open a
    /// session, subscribe, or resume work on behalf of a directory reader.
    async fn task_statuses(
        &self,
        _session_ids: &[SessionId],
    ) -> Result<Vec<(SessionId, UiTaskStatus)>, ClientError> {
        Err(ClientError::Runtime(
            "task status lookup is unsupported".into(),
        ))
    }

    fn supports_terminal(&self) -> bool {
        false
    }
    /// Direct terminal I/O; older runtimes explicitly reject this capability.
    async fn terminal(
        &self,
        _request: leveler_client_protocol::TerminalRequest,
    ) -> Result<Option<leveler_client_protocol::TerminalState>, ClientError> {
        Err(ClientError::Runtime(
            "integrated terminals are unsupported by this runtime".into(),
        ))
    }

    /// A no-workspace source may only serve peers that negotiated nullable snapshots.
    fn has_primary_workspace(&self) -> bool {
        true
    }

    async fn create_session(
        &self,
        request: CreateSessionRequest,
    ) -> Result<SessionBootstrap, ClientError>;

    /// Re-assert the effective approval policy for an EXISTING session on
    /// attach/resume (R006 R6-P2: `tui --session --auto-approve` silently lost
    /// the policy). Gated at the transport exactly like `create_session`; the
    /// default errs so test doubles and older daemons fail loudly instead of
    /// silently downgrading.
    async fn attach_session_policy(
        &self,
        _session_id: &SessionId,
        _policy: ApprovalPolicy,
    ) -> Result<(), ClientError> {
        Err(ClientError::Runtime(
            "attach_session_policy is not supported by this runtime".to_string(),
        ))
    }

    /// How many local interactive UIs are attached to this runtime right now.
    ///
    /// The remote approval timeout needs this: it must not expire a prompt while
    /// a person could still be reading it in their own terminal. The default
    /// answers `1` — "assume someone is watching" — because that direction can
    /// only suppress an auto-deny, whereas guessing zero would let a paired
    /// remote client's policy cut off a decision a human was making. The socket client
    /// asks the daemon for the real number.
    async fn local_waiter_count(&self) -> Result<usize, ClientError> {
        Ok(1)
    }

    /// This runtime's identity and process diagnostics.
    ///
    /// Used by clients to verify which runtime they discovered/reconnected to.
    /// The default errs so test doubles need not fake an identity; every
    /// production service (in-process runtime, socket client, daemon bridge,
    /// web router) overrides it.
    async fn runtime_info(&self) -> Result<leveler_client_protocol::RuntimeInfo, ClientError> {
        Err(ClientError::Runtime(
            "runtime identity is not available on this service".to_string(),
        ))
    }

    /// Ask whether this runtime may retire now, and commit the answer.
    ///
    /// The default is [`RetireDecision::Unsupported`] rather than a guess: a
    /// service that cannot make the atomic decision must say so, so the caller
    /// falls back to an explicit, visible path instead of believing a verdict
    /// nobody issued.
    async fn try_retire_if_idle(
        &self,
        _request: leveler_client_protocol::RetireRequest,
    ) -> Result<leveler_client_protocol::RetireDecision, ClientError> {
        Ok(leveler_client_protocol::RetireDecision::Unsupported)
    }

    /// Read an attachment only after verifying ownership in this session.
    /// Older runtimes must refuse rather than falling back to the local reader.
    async fn fetch_session_attachment(
        &self,
        _session_id: &SessionId,
        _sha256: &str,
    ) -> Result<AttachmentBytes, ClientError> {
        Err(ClientError::Runtime(
            "session attachment reads are unsupported".into(),
        ))
    }

    /// Legacy management read for trusted local callers with OS file authority.
    ///
    /// Default: unsupported. Production runtimes override. Callers must not
    /// invent a second store or open workspace paths.
    async fn fetch_attachment(&self, _sha256: &str) -> Result<AttachmentBytes, ClientError> {
        Err(ClientError::Runtime(
            "fetch_attachment is not supported by this runtime".to_string(),
        ))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("local transport io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("local transport json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("local transport protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("local runtime is already listening at {0}")]
    AlreadyRunning(String),
    #[error("local transport frame exceeds the {max_bytes}-byte limit: {actual_bytes} bytes")]
    FrameTooLarge {
        max_bytes: usize,
        actual_bytes: usize,
    },
    #[error("local transport is unavailable: {0}")]
    Unavailable(String),
    /// A live runtime on this endpoint does not speak the access-token
    /// handshake. It predates the credential every current runtime publishes
    /// before binding, so it cannot be shared or retired atomically; the
    /// operator has to stop it before this build can own the endpoint.
    #[error(
        "the local runtime at {} predates the access token; stop it and restart from this build",
        .0.display()
    )]
    PredatesAccessToken(std::path::PathBuf),
    /// The peer closed the connection without sending a single response byte.
    ///
    /// This is the shape an older runtime produces for a request whose tag it
    /// cannot decode: it reads the envelope, fails on the unknown request, and
    /// drops the connection. Kept apart from [`Self::Io`] because the two mean
    /// different things to a caller: a truncated or half-written reply may
    /// still have executed the request, while a peer that answered *nothing*
    /// never got as far as running it. Only a caller that can also prove the
    /// peer is still alive may read this as a capability statement.
    #[error("the local runtime closed the connection without answering")]
    PeerClosed,
    /// The endpoint accepted the call but did not answer within the deadline.
    ///
    /// Deliberately NOT `Io` and NOT a disconnect: a slow runtime is not a dead
    /// runtime, and this error must never authorize reviving, replaying or
    /// killing anything. It says only "no answer within the bound", which is
    /// exactly what a startup probe, a retirement status read and a client
    /// request each need to know.
    #[error("local runtime did not answer {operation} within {timeout_ms}ms")]
    NoAnswer {
        operation: &'static str,
        timeout_ms: u64,
    },
    /// A request failed mid-flight and was NOT replayed: its first attempt
    /// may already have taken effect. Callers must not treat this as a
    /// transient error and re-send the same mutation automatically.
    #[error("request outcome unknown; not replayed: {0}")]
    OutcomeUnknown(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "body", rename_all = "snake_case")]
#[cfg(any(unix, windows))]
enum WireRequest {
    TerminalSupported,
    Terminal(leveler_client_protocol::TerminalRequest),
    Ping,
    Send(ClientCommand),
    Deliver(ProtocolEnvelope<CommandEnvelope>),
    DeliverVersionedSettings(ProtocolEnvelope<CommandEnvelope>),
    Snapshot {
        session_id: SessionId,
    },
    /// Single-use, trusted-local directory read. No subscription or snapshot.
    TaskStatuses {
        session_ids: Vec<SessionId>,
    },
    CreateSession {
        request: CreateSessionRequest,
        /// The kind of client that opened this connection, as it declared itself
        /// when connecting (`connect_as`). Load-bearing for approval trust: only
        /// a `LocalInteractive` client on a trusted-local transport may create an
        /// `AutoApprove` session; a `Remote` kind (a remote client) or a
        /// TCP connection is normalized to `Interactive` at the daemon boundary
        /// (see `handle_connection`). Set by the connecting client, never from a
        /// relayed body, so a remote peer cannot spoof it.
        #[serde(default)]
        client_kind: ClientKind,
    },
    /// Distinct verb: old daemons cannot ignore the id and create before retry.
    CreateSessionIdentified {
        request: CreateSessionRequest,
        #[serde(default)]
        client_kind: ClientKind,
    },
    /// Explicit workspace selection has a distinct verb so an older daemon
    /// cannot ignore the new request field and create in its default repository.
    CreateSessionSelected {
        request: CreateSessionRequest,
        #[serde(default)]
        client_kind: ClientKind,
    },
    /// Re-assert the approval policy for an existing session on attach/resume.
    /// Same trust gate as `CreateSession` (R006 R6-P2). Additive: daemons built
    /// before this variant fail the request; clients surface that instead of
    /// silently downgrading.
    AttachSessionPolicy {
        session_id: SessionId,
        approval_policy: ApprovalPolicy,
        #[serde(default)]
        client_kind: ClientKind,
    },
    /// How many local interactive UIs are attached. Asked by a remote client,
    /// which cannot see this machine's terminals from its own process.
    LocalWaiters,
    /// The runtime's identity + process diagnostics. Additive: a daemon built
    /// before this variant fails the request, which clients treat as
    /// "identity unknown", never as a fatal error.
    RuntimeInfo,
    /// Ask the runtime whether it may retire NOW, and get its answer back.
    ///
    /// Distinct from `Send(ShutdownWhenIdle)`, which is a commitment the sender
    /// cannot take back: this one is refused outright while work is owed, so an
    /// upgrade request from one client cannot stop another client's runtime
    /// from admitting work. Additive: a daemon built before this variant fails
    /// the request, which the caller reports as `Unsupported` and falls back to
    /// the fire-and-forget path rather than assuming an answer.
    TryRetireIfIdle {
        request: leveler_client_protocol::RetireRequest,
    },
    // A distinct verb prevents an older daemon from silently ignoring the session.
    FetchSessionAttachment {
        session_id: SessionId,
        sha256: String,
    },
    /// Legacy local management read. Never available over TCP.
    FetchAttachment {
        sha256: String,
    },
    Subscribe {
        session_id: Option<SessionId>,
        /// Absent from clients built before this field existed; `default`
        /// makes those count as local, which is the safe direction.
        #[serde(default)]
        client_kind: ClientKind,
    },
}

#[cfg(any(unix, windows))]
impl WireRequest {
    /// Whether this request may be replayed after a transport failure whose
    /// outcome is unknown. Reads (Ping/Snapshot/LocalWaiters/RuntimeInfo)
    /// are always safe; Deliver is safe because the daemon deduplicates by
    /// CommandEnvelope command_id (the replay carries the SAME id, so the
    /// mutation runs at most once). Identified creation similarly carries its
    /// durable logical request_id. Raw Send and legacy CreateSession have no
    /// idempotency key: their first attempt may already have mutated state,
    /// so they must never be auto-replayed. Subscribe never goes through
    /// the request path (it has its own reconnect loop).
    fn safe_to_retry_after_transport_failure(&self) -> bool {
        match self {
            WireRequest::TerminalSupported => true,
            WireRequest::Terminal(request) => matches!(request.operation, leveler_client_protocol::TerminalOperation::Create {..} | leveler_client_protocol::TerminalOperation::Observe {..} | leveler_client_protocol::TerminalOperation::Resize {..} | leveler_client_protocol::TerminalOperation::Close),
            WireRequest::Ping
            | WireRequest::Snapshot { .. }
            | WireRequest::TaskStatuses { .. }
            | WireRequest::LocalWaiters
            | WireRequest::RuntimeInfo
            | WireRequest::FetchSessionAttachment { .. }
            | WireRequest::FetchAttachment { .. }
            // Idempotent per-session policy assertion — replaying it after a
            // transport failure converges to the same state.
            | WireRequest::AttachSessionPolicy { .. }
            | WireRequest::Deliver(_)
            | WireRequest::DeliverVersionedSettings(_) => true,
            WireRequest::CreateSessionIdentified { request, .. } => request.request_id.as_ref().is_some_and(|id| !id.as_str().is_empty()),
            WireRequest::Send(_)
            | WireRequest::CreateSession { .. }
            | WireRequest::CreateSessionSelected { .. }
            // Retiring is a state change AND the verdict is load-bearing: a
            // replayed attempt could close admission on a stale premise even
            // if a later attempt would have said Busy.
            | WireRequest::TryRetireIfIdle { .. }
            | WireRequest::Subscribe { .. } => false,
        }
    }

    /// The operation name a timeout reports. Deliberately the wire verb, not a
    /// human sentence: it is a fact about which call went unanswered.
    fn operation_name(&self) -> &'static str {
        match self {
            WireRequest::TerminalSupported => "terminal_supported",
            WireRequest::Terminal(_) => "terminal",
            WireRequest::Ping => "ping",
            WireRequest::Send(_) => "send",
            WireRequest::Deliver(_) => "deliver",
            WireRequest::DeliverVersionedSettings(_) => "deliver_versioned_settings",
            WireRequest::Snapshot { .. } => "snapshot",
            WireRequest::TaskStatuses { .. } => "task_statuses",
            WireRequest::CreateSession { .. }
            | WireRequest::CreateSessionSelected { .. }
            | WireRequest::CreateSessionIdentified { .. } => "create_session",
            WireRequest::AttachSessionPolicy { .. } => "attach_session_policy",
            WireRequest::LocalWaiters => "local_waiters",
            WireRequest::RuntimeInfo => "runtime_info",
            WireRequest::TryRetireIfIdle { .. } => "try_retire_if_idle",
            WireRequest::FetchSessionAttachment { .. } => "fetch_session_attachment",
            WireRequest::FetchAttachment { .. } => "fetch_attachment",
            WireRequest::Subscribe { .. } => "subscribe",
        }
    }
}

/// Deadline for one request/response round trip (and for the subscribe
/// handshake). `None` disables it — an explicit operator choice, never a
/// default, because these calls are the ones a client waits on.
///
/// This is a LIVENESS bound, not a performance budget: no request in the local
/// protocol waits for a turn to finish (`Deliver` is acknowledged after the
/// input is durable, not after the turn), so a call that has not answered in
/// this long is not going to answer for a client that is still waiting.
#[cfg(any(unix, windows))]
fn request_timeout() -> Option<std::time::Duration> {
    const DEFAULT: std::time::Duration = std::time::Duration::from_secs(30);
    const ENV: &str = "LEVELER_IPC_REQUEST_TIMEOUT_SECS";
    match std::env::var(ENV) {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(secs) => Some(std::time::Duration::from_secs(secs)),
            Err(_) => Some(DEFAULT),
        },
        Err(_) => Some(DEFAULT),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "body", rename_all = "snake_case")]
#[cfg(any(unix, windows))]
enum WireResponse {
    TerminalSupported(bool),
    Terminal(Option<leveler_client_protocol::TerminalState>),
    Ack,
    Snapshot(UiSessionSnapshot),
    TaskStatuses(Vec<(SessionId, UiTaskStatus)>),
    SessionCreated(SessionBootstrap),
    Event(RuntimeEvent),
    LocalWaiters(usize),
    RuntimeInfo(leveler_client_protocol::RuntimeInfo),
    /// The runtime's answer to `TryRetireIfIdle`. A decision, not an ack.
    RetireDecision(leveler_client_protocol::RetireDecision),
    Attachment {
        mime_type: String,
        data_base64: String,
    },
    Error(WireError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg(any(unix, windows))]
struct WireError {
    message: String,
    session_id: Option<SessionId>,
    /// [`ClientError::OutcomeUnknown`]: the runtime gave no answer. Absent
    /// from daemons that predate it, which decode as a plain runtime error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    outcome_unknown: bool,
    /// [`ClientError::Unresolvable`]. Absent from older daemons.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unresolvable: bool,
    /// [`ClientError::OwnershipConflict`]. Absent from older daemons.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ownership_conflict: bool,
    /// [`ClientError::RecoveryRequired`]. Absent from older daemons.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    recovery_required: bool,
    /// [`ClientError::Rejected`]: the runtime definitively refused the command
    /// before admitting it. Absent from older daemons, which decode it as a
    /// plain runtime error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    rejected: bool,
    /// [`ClientError::CredentialNotAdmitted`]. Absent from older daemons.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    credential_not_admitted: bool,
    /// [`ClientError::Coded`]: a stable machine code for the refusal. Absent
    /// from older daemons, which decode it as a plain runtime error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steer_conflict: Option<leveler_client_protocol::SteerConflict>,
}

#[cfg(any(unix, windows))]
impl From<ClientError> for WireError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::SessionNotFound(session_id) => Self {
                message: format!("session not found: {session_id}"),
                session_id: Some(session_id),
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
            ClientError::Runtime(message) => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
            ClientError::Rejected(message) => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: true,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
            ClientError::RecoveryRequired(message) => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: true,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
            ClientError::OutcomeUnknown(message) => Self {
                message,
                session_id: None,
                outcome_unknown: true,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
            ClientError::Unresolvable(message) => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: true,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
            ClientError::CredentialNotAdmitted(message) => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: true,
                code: None,
                steer_conflict: None,
            },
            ClientError::Coded { code, message } => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: Some(code),
                steer_conflict: None,
            },
            ClientError::SteerConflict(conflict) => Self {
                message: conflict.to_string(),
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: false,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: Some(conflict),
            },
            ClientError::OwnershipConflict(message) => Self {
                message,
                session_id: None,
                outcome_unknown: false,
                unresolvable: false,
                ownership_conflict: true,
                recovery_required: false,
                rejected: false,
                credential_not_admitted: false,
                code: None,
                steer_conflict: None,
            },
        }
    }
}

#[cfg(any(unix, windows))]
impl WireError {
    /// A generic runtime error with no structured flags.
    fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            session_id: None,
            outcome_unknown: false,
            unresolvable: false,
            ownership_conflict: false,
            recovery_required: false,
            rejected: false,
            credential_not_admitted: false,
            code: None,
            steer_conflict: None,
        }
    }

    fn into_client_error(self) -> ClientError {
        if let Some(code) = self.code {
            return ClientError::Coded {
                code,
                message: self.message,
            };
        }
        if let Some(conflict) = self.steer_conflict {
            return ClientError::SteerConflict(conflict);
        }
        match self.session_id {
            Some(session_id) => ClientError::SessionNotFound(session_id),
            None if self.outcome_unknown => ClientError::OutcomeUnknown(self.message),
            None if self.unresolvable => ClientError::Unresolvable(self.message),
            None if self.ownership_conflict => ClientError::OwnershipConflict(self.message),
            None if self.recovery_required => ClientError::RecoveryRequired(self.message),
            None if self.rejected => ClientError::Rejected(self.message),
            None if self.credential_not_admitted => {
                ClientError::CredentialNotAdmitted(self.message)
            }
            None => ClientError::Runtime(self.message),
        }
    }
}

/// A snapshot read failed in a way clients can distinguish.
///
/// A slow runtime that misses the request liveness bound answered nothing,
/// but it is neither failed nor gone: a read-only snapshot is safe to retry,
/// and the client's authoritative state is simply not confirmed yet.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// The runtime accepted the connection but did not answer the read
    /// within the liveness bound. Safe to retry; not a delivery-uncertain
    /// mutation.
    #[error("local runtime did not answer snapshot within {timeout_ms}ms")]
    Timeout { timeout_ms: u64 },
    /// A definitive failure (runtime error, protocol mismatch, transport
    /// failure other than the bound).
    #[error("{0}")]
    Failed(#[from] ClientError),
}

impl SnapshotError {
    /// Whether this failure is a bounded liveness timeout that a read-only
    /// snapshot can safely retry.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }

    pub fn into_client_error(self) -> ClientError {
        match self {
            Self::Timeout { timeout_ms } => ClientError::OutcomeUnknown(format!(
                "local runtime did not answer snapshot within {timeout_ms}ms"
            )),
            Self::Failed(error) => error,
        }
    }
}

/// The first frame a TCP client must send: it presents the shared bearer token
/// before any request is read. Unix-socket clients present the same shape with
/// the per-runtime access token; the socket's `0600` permission is not an
/// authorization decision by itself (a sandboxed same-UID process can otherwise
/// reach it).
#[derive(Clone, Serialize, Deserialize)]
#[cfg(any(unix, windows))]
struct Handshake {
    token: String,
}

#[cfg(any(unix, windows))]
impl std::fmt::Debug for Handshake {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Handshake")
            .field("token", &"[redacted]")
            .finish()
    }
}

#[cfg(any(unix, windows))]
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[cfg(any(unix, windows))]
mod transport {
    #[cfg(unix)]
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::sync::Mutex;
    use std::time::Duration;

    use serde::de::DeserializeOwned;
    use std::net::SocketAddr;

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    #[cfg(windows)]
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer};
    use tokio::net::{TcpListener, TcpStream};
    #[cfg(unix)]
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::broadcast;
    use tokio_util::either::Either;

    use super::*;
    use leveler_client_protocol::{RestartReason, RetireDecision, RetireRequest, RuntimeInfo};
    #[cfg(windows)]
    mod windows_adapter {
        include!("windows.rs");
    }
    #[cfg(windows)]
    pub use windows_adapter::LocalSocketServer;
    #[cfg(windows)]
    use windows_adapter::{connect_windows, open_windows_pipe};

    // A supplemental directory lookup must not hold up discovery or leave
    // server-side reads accumulating after its caller has given up.
    const STATUS_READ_TIMEOUT: Duration = Duration::from_secs(1);

    /// The access token beside a Unix socket. `repo.sock` → `repo.token`.
    #[cfg(unix)]
    fn access_token_path(socket: &Path) -> PathBuf {
        socket.with_extension("token")
    }

    /// Whether `parent` is the deterministic short-socket root
    /// `/tmp/leveler-<16 hex home hash>/` defined by `leveler-project` when a
    /// home root is too deep for `sun_path`.
    ///
    /// Every other socket directory lives under the caller's own home. This one
    /// is created inside a shared world-writable temp directory, and its name
    /// is derived from the home path, so another local user could pre-create
    /// it. The name alone is therefore never trust: the binder and every client
    /// verify the directory itself.
    #[cfg(unix)]
    fn is_shared_socket_root(parent: &Path) -> bool {
        let Some(name) = parent.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        let Some(hash) = name.strip_prefix("leveler-") else {
            return false;
        };
        if hash.len() != 16 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return false;
        }
        matches!(parent.parent(), Some(root)
            if root == Path::new("/tmp") || root == Path::new("/private/tmp"))
    }

    /// A shared short root is a trust boundary: it must be a real directory
    /// owned by this user and writable only by this user. A pre-existing
    /// directory is never adopted on the strength of its name.
    #[cfg(unix)]
    fn verify_shared_socket_root(parent: &Path) -> Result<(), TransportError> {
        use std::os::unix::fs::MetadataExt;

        let metadata = std::fs::symlink_metadata(parent)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(TransportError::Unavailable(format!(
                "refusing shared socket root {}: not a real directory",
                parent.display()
            )));
        }
        if metadata.uid() != nix::unistd::geteuid().as_raw() {
            return Err(TransportError::Unavailable(format!(
                "refusing shared socket root {}: not owned by this user",
                parent.display()
            )));
        }
        if metadata.mode() & 0o077 != 0 {
            return Err(TransportError::Unavailable(format!(
                "refusing shared socket root {}: not owner-only (mode {:o})",
                parent.display(),
                metadata.mode() & 0o777
            )));
        }
        Ok(())
    }

    /// Verify the trust boundary before reading a credential. This is the
    /// read-only side; the binder creates the directory in
    /// [`ensure_shared_socket_root`].
    #[cfg(unix)]
    fn verify_credential_location(socket: &Path) -> Result<(), TransportError> {
        let Some(parent) = socket.parent() else {
            return Ok(());
        };
        if is_shared_socket_root(parent) {
            verify_shared_socket_root(parent)?;
        }
        Ok(())
    }

    /// Create the short root if it is absent, otherwise verify it. Creation
    /// uses an explicit 0700 mode and `create` (not `create_all`) so an
    /// attacker cannot race an existing entry into acceptance.
    #[cfg(unix)]
    fn ensure_shared_socket_root(parent: &Path) -> Result<(), TransportError> {
        use std::os::unix::fs::DirBuilderExt;

        if !is_shared_socket_root(parent) {
            return Ok(());
        }
        match std::fs::symlink_metadata(parent) {
            Ok(_) => verify_shared_socket_root(parent),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut builder = std::fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(parent) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        return verify_shared_socket_root(parent);
                    }
                    Err(error) => return Err(error.into()),
                }
                verify_shared_socket_root(parent)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Generate and install a fresh per-runtime access token.
    ///
    /// The token is written `0600` beside the socket; a socket directory this
    /// bind creates is `0700`. Every client that reaches the socket must
    /// present it; the confined-execution sandbox masks this directory so a
    /// same-UID sandboxed process cannot read it.
    #[cfg(unix)]
    fn write_access_token(socket: &Path) -> Result<Arc<str>, TransportError> {
        use std::fmt::Write as _;
        use std::io::Write as _;

        let token_path = access_token_path(socket);
        let parent = token_path.parent().ok_or_else(|| {
            TransportError::Unavailable("the local socket has no parent directory".into())
        })?;
        std::fs::create_dir_all(parent)?;

        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).map_err(|error| {
            TransportError::Unavailable(format!("runtime access token CSPRNG failed: {error}"))
        })?;
        let mut token = String::with_capacity(64);
        for byte in bytes {
            let _ = write!(token, "{byte:02x}");
        }

        // Atomic replacement: a crashed writer must not leave a half token, and
        // a token from the previous runtime must never be mistaken for this one.
        let temp = token_path.with_extension(format!("token.{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&temp);
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?;
            file.write_all(token.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&temp, &token_path)?;
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Arc::from(token))
    }

    /// Read the token a client must present. A missing or unreadable token is a
    /// hard error: connecting without it would let a peer that can reach the
    /// socket fall back to the confused-deputy behaviour this gate removes.
    #[cfg(unix)]
    fn read_access_token(socket: &Path) -> Result<String, TransportError> {
        verify_credential_location(socket)?;
        let path = access_token_path(socket);
        // A missing token keeps its io::NotFound identity: a caller probing an
        // endpoint with no runtime behind it must read "absent", not "broken".
        // A token that exists but cannot be read stays a hard failure.
        let raw = std::fs::read(&path)?;
        let token = String::from_utf8(raw).map_err(|_| {
            TransportError::Unavailable(format!(
                "local runtime access token {} is not UTF-8; restart the runtime",
                path.display()
            ))
        })?;
        let token = token.trim().to_string();
        if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(TransportError::Unavailable(format!(
                "local runtime access token {} is malformed; restart the runtime",
                path.display()
            )));
        }
        Ok(token)
    }

    /// Read-only observation of a runtime that predates the access token.
    ///
    /// Such a runtime cannot be authenticated, but every generation answered
    /// `runtime_info`. Reading it without a handshake sends no command and
    /// adopts nothing: it lets a client tell an old runtime that still owes
    /// work (leave it alone) from an idle one (only its owner can free the
    /// endpoint) instead of guessing from silence.
    #[cfg(unix)]
    pub async fn legacy_runtime_info(
        path: &Path,
        timeout: Duration,
    ) -> Option<leveler_client_protocol::RuntimeInfo> {
        match legacy_read(path, timeout, WireRequest::RuntimeInfo).await? {
            WireResponse::RuntimeInfo(info) => Some(info),
            _ => None,
        }
    }

    /// Read legacy presence without subscribing or changing the count.
    #[cfg(unix)]
    pub async fn legacy_local_waiter_count(path: &Path, timeout: Duration) -> Option<usize> {
        match legacy_read(path, timeout, WireRequest::LocalWaiters).await? {
            WireResponse::LocalWaiters(count) => Some(count),
            _ => None,
        }
    }

    /// Ask a runtime that predates the access token to retire once its work
    /// settles.
    ///
    /// This is a COOPERATIVE request, not an authenticated decision: the legacy
    /// protocol has no token to prove who asked, and no atomic admission close.
    /// The receiving runtime stops admitting new work and exits only after the
    /// work it already owns drains, so sending it to a busy runtime delays but
    /// never cancels a task. Callers must still verify the endpoint's process
    /// identity and must not send it while a local UI is attached or work is
    /// owed — the runtime would stop serving that client.
    ///
    /// A peer that does not understand the command closes the connection
    /// (`PeerClosed`) or answers an error; both are surfaced, never treated as
    /// consent.
    ///
    /// `expected_peer_pid` is the runtime the caller verified a moment ago.
    /// The socket path alone proves nothing: another process can rebind it
    /// between the observation and this request, and a command line can be
    /// forged. The kernel names the process that actually accepted the
    /// connection, so the request is bound to that process, never to the path.
    #[cfg(unix)]
    pub async fn legacy_request_shutdown_when_idle(
        path: &Path,
        reason: leveler_client_protocol::RestartReason,
        timeout: Duration,
        expected_peer_pid: u32,
    ) -> Result<(), TransportError> {
        verify_credential_location(path)?;
        let exchange = async {
            let mut stream = UnixStream::connect(path).await?;
            // The kernel answers for the process that actually accepted this
            // connection. A path can be rebound and a command line can be
            // forged; this credential cannot be chosen by the peer.
            let peer = stream.peer_cred().map_err(|error| {
                TransportError::Unavailable(format!(
                    "the legacy runtime's peer identity could not be read: {error}"
                ))
            })?;
            let peer_pid = peer.pid().map(|pid| pid as u32);
            if peer_pid != Some(expected_peer_pid) {
                return Err(TransportError::Unavailable(format!(
                    "the endpoint is served by pid {peer_pid:?}, not the verified runtime pid \
                     {expected_peer_pid}; no retirement request was sent"
                )));
            }
            write_frame(
                &mut stream,
                &ProtocolEnvelope::wrap(WireRequest::Send(
                    leveler_client_protocol::ClientCommand::ShutdownWhenIdle { reason },
                )),
            )
            .await?;
            match read_response_frame(&mut stream).await? {
                WireResponse::Ack => Ok(()),
                WireResponse::Error(error) => Err(TransportError::Unavailable(error.message)),
                _ => Err(TransportError::Unavailable(
                    "the legacy runtime answered an unexpected reply to a retirement request"
                        .into(),
                )),
            }
        };
        tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| TransportError::NoAnswer {
                operation: "shutdown_when_idle",
                timeout_ms: timeout.as_millis() as u64,
            })?
    }

    #[cfg(unix)]
    async fn legacy_read(
        path: &Path,
        timeout: Duration,
        request: WireRequest,
    ) -> Option<WireResponse> {
        // A legacy endpoint in an untrusted short root is indistinguishable
        // from an impersonated runtime; observation must fail closed.
        if verify_credential_location(path).is_err() {
            return None;
        }
        let observe = async {
            let mut stream = UnixStream::connect(path).await.ok()?;
            write_frame(&mut stream, &ProtocolEnvelope::wrap(request))
                .await
                .ok()?;
            read_response_frame(&mut stream).await.ok()
        };
        tokio::time::timeout(timeout, observe).await.ok().flatten()
    }

    /// Whether a complete access token is readable beside `path` right now.
    ///
    /// A missing token and a token that exists but cannot be used are
    /// different facts: `Ok(false)` is only the former. A client that found no
    /// token can call this after proving a listener is live to tell a runtime
    /// that is publishing its credential right now from one that predates the
    /// credential entirely.
    #[cfg(unix)]
    pub fn access_token_is_published(path: &Path) -> Result<bool, TransportError> {
        match read_access_token(path) {
            Ok(_) => Ok(true),
            Err(TransportError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Compare two bearer tokens without an early-exit length-or-byte oracle.
    #[cfg(unix)]
    fn tokens_match(expected: &str, provided: &str) -> bool {
        let expected = expected.as_bytes();
        let provided = provided.as_bytes();
        if expected.len() != provided.len() {
            return false;
        }
        let mut difference = 0u8;
        for (left, right) in expected.iter().zip(provided) {
            difference |= left ^ right;
        }
        difference == 0
    }

    /// Whether the peer is in the same local session as this runtime.
    ///
    /// On Linux, a bubblewrap-confined child has its own mount namespace. The
    /// socket file is still reachable in principle through `/proc/<runtime>/root`
    /// even when the sandbox masks the directory, so the server refuses peers
    /// that do not share its mount namespace. The token remains the primary
    /// credential; this check closes that path-escape.
    #[cfg(target_os = "linux")]
    fn peer_is_local_session(stream: &UnixStream) -> bool {
        let Ok(credentials) = stream.peer_cred() else {
            return false;
        };
        if credentials.uid()
            != std::fs::metadata("/proc/self")
                .map(|m| m.uid())
                .unwrap_or(u32::MAX)
        {
            return false;
        }
        let Some(pid) = credentials.pid() else {
            return false;
        };
        let Ok(peer) = std::fs::read_link(format!("/proc/{pid}/ns/mnt")) else {
            return false;
        };
        let Ok(own) = std::fs::read_link("/proc/self/ns/mnt") else {
            return false;
        };
        peer == own
    }

    /// macOS has no mount namespaces. The token is protected by the Seatbelt
    /// read-deny on the runtime control directory, so a confined shell cannot
    /// read it; the credential itself is the gate here.
    #[cfg(all(unix, not(target_os = "linux")))]
    fn peer_is_local_session(_stream: &UnixStream) -> bool {
        true
    }

    /// Serve one authenticated local connection.
    ///
    /// The handshake happens before any request is parsed. A peer that cannot
    /// read the token receives an error frame and never reaches a runtime
    /// handler; it does not fall back to the unprivileged remote command set,
    /// because those include session steering, approvals and policy changes.
    #[cfg(unix)]
    async fn authenticate_local_peer(
        stream: &mut UnixStream,
        expected: &str,
    ) -> Result<(), TransportError> {
        if !peer_is_local_session(stream) {
            return Err(TransportError::Unavailable(
                "the local runtime refuses a client outside its session namespace".into(),
            ));
        }
        // Untagged so a legacy client that skipped the handshake gets an
        // actionable refusal instead of a bare EOF.
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Hello {
            Handshake(Handshake),
            Legacy(serde_json::Value),
        }
        let hello = read_frame::<Hello>(stream).await?;
        let hello = match hello.into_body() {
            Ok(hello) => hello,
            Err(error) => {
                let _ = send_response(
                    stream,
                    WireResponse::Error(WireError::message(error.to_string())),
                )
                .await;
                return Err(error.into());
            }
        };
        match hello {
            Hello::Handshake(handshake) => {
                if !tokens_match(expected, &handshake.token) {
                    return Err(TransportError::Unavailable(
                        "local runtime authentication failed".into(),
                    ));
                }
                send_response(stream, WireResponse::Ack).await?;
                Ok(())
            }
            Hello::Legacy(value) => {
                let _ = value;
                Err(TransportError::Unavailable(
                    "this client did not authenticate to the local runtime; restart it from the \
                     current build"
                        .into(),
                ))
            }
        }
    }

    async fn write_frame<T: Serialize>(
        writer: &mut (impl AsyncWrite + Unpin),
        value: &ProtocolEnvelope<T>,
    ) -> Result<(), TransportError> {
        let bytes = serde_json::to_vec(value)?;
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(TransportError::FrameTooLarge {
                max_bytes: MAX_FRAME_BYTES,
                actual_bytes: bytes.len(),
            });
        }
        writer.write_u32(bytes.len() as u32).await?;
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok(())
    }

    async fn read_frame<T: DeserializeOwned>(
        reader: &mut (impl AsyncRead + Unpin),
    ) -> Result<ProtocolEnvelope<T>, TransportError> {
        let length = reader.read_u32().await? as usize;
        if length > MAX_FRAME_BYTES {
            return Err(TransportError::FrameTooLarge {
                max_bytes: MAX_FRAME_BYTES,
                actual_bytes: length,
            });
        }
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn send_response<S: AsyncWrite + Unpin>(
        stream: &mut S,
        response: WireResponse,
    ) -> Result<(), TransportError> {
        tokio::time::timeout(
            Duration::from_secs(10),
            write_frame(stream, &ProtocolEnvelope::wrap(response)),
        )
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "response write timed out")
        })?
    }

    fn encode_attachment(blob: AttachmentBytes) -> WireResponse {
        use base64::Engine as _;
        WireResponse::Attachment {
            mime_type: blob.mime_type,
            data_base64: base64::engine::general_purpose::STANDARD.encode(&blob.bytes),
        }
    }

    async fn send_result<S: AsyncWrite + Unpin>(
        stream: &mut S,
        result: Result<WireResponse, ClientError>,
    ) -> Result<(), TransportError> {
        let response = result.unwrap_or_else(|error| WireResponse::Error(error.into()));
        send_response(stream, response).await
    }

    /// Commands that execute the person's own process. They are USER-originated
    /// direct execution, not ordinary session traffic: a TCP peer holds the
    /// runtime-connection token, which does not prove a person at this machine
    /// asked for them. Only the trusted-local transport may submit them.
    fn requires_trusted_local_direct_execution(
        command: &leveler_client_protocol::ClientCommand,
    ) -> bool {
        matches!(
            command,
            leveler_client_protocol::ClientCommand::RunUserShell { .. }
                | leveler_client_protocol::ClientCommand::RunInteractiveShell { .. }
                | leveler_client_protocol::ClientCommand::UserShellInput { .. }
                | leveler_client_protocol::ClientCommand::BackgroundUserShell { .. }
                | leveler_client_protocol::ClientCommand::CancelUserShell { .. }
        )
    }

    /// Commands that change who may execute, or that end the runtime itself.
    ///
    /// A TCP peer holding the runtime-connection token proves reachability,
    /// not that a person at this machine chose FullAccess or asked the daemon
    /// to retire. FullAccess is equivalent to direct execution (no sandbox, no
    /// approvals), and the retirement controls belong to the runtime owner.
    fn is_workspace_channel(id: &str) -> bool {
        matches!(
            id,
            leveler_client_protocol::mindspace::WORKSPACE_CHANNEL
                | leveler_client_protocol::bot::WORKSPACE_CHANNEL
        )
    }

    fn requires_trusted_local_control(command: &leveler_client_protocol::ClientCommand) -> bool {
        command
            .session_id()
            .is_some_and(|id| is_workspace_channel(id.as_str()))
            || matches!(
                command,
                ClientCommand::ConfigureMindSpace { .. }
                    | ClientCommand::ManageBots { .. }
                    | leveler_client_protocol::ClientCommand::SetPermissionProfile {
                        mode: PermissionProfile::FullAccess,
                        ..
                    }
                    | leveler_client_protocol::ClientCommand::ShutdownWhenIdle { .. }
                    | leveler_client_protocol::ClientCommand::ForceRetire { .. }
            )
    }

    /// Serve one connection. Generic over the stream so the same request
    /// handling backs both the Unix-socket server and the loopback TCP daemon.
    async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin>(
        mut stream: S,
        runtime: Arc<dyn LocalRuntimeService>,
        shutdown: CancellationToken,
        local_waiters: LocalWaiters,
        // Whether this listener is a trusted-local transport (the per-repo Unix
        // socket). `false` for the loopback TCP server: a TCP peer is never
        // trusted to grant AutoApprove, whatever `ClientKind` it declares.
        transport_trusted: bool,
    ) -> Result<(), TransportError> {
        let envelope = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Ok(()),
            envelope = read_frame::<WireRequest>(&mut stream) => envelope?,
        };
        let understands_optional_workspace = envelope
            .capabilities
            .contains(&leveler_client_protocol::ProtocolCapability::OptionalWorkspace);
        let understands_tool_timing = envelope
            .capabilities
            .contains(&leveler_client_protocol::ProtocolCapability::ToolExecutionTiming);
        let request = match envelope.into_body() {
            Ok(request) => request,
            Err(error) => {
                // A peer on another protocol major must learn which side
                // rejected it. Closing without a frame is indistinguishable
                // from a dead listener, and that ambiguity is what turns a
                // version conflict into an unattended reconnect loop.
                let _ = send_response(
                    &mut stream,
                    WireResponse::Error(WireError::message(error.to_string())),
                )
                .await;
                return Err(error.into());
            }
        };
        if !runtime.has_primary_workspace() && !understands_optional_workspace {
            return send_result(
                &mut stream,
                Err(ClientError::Runtime(
                    "this source requires the optional_workspace protocol capability".into(),
                )),
            )
            .await;
        }
        if matches!(&request, WireRequest::CreateSessionIdentified { request, .. } if request.request_id.as_ref().is_none_or(|id| id.as_str().is_empty()))
        {
            return send_result(
                &mut stream,
                Err(ClientError::Runtime(
                    "identified creation requires a nonempty request_id".into(),
                )),
            )
            .await;
        }
        let versioned_setting = matches!(&request, WireRequest::DeliverVersionedSettings(_));
        match request {
            WireRequest::Ping => send_response(&mut stream, WireResponse::Ack).await,
            WireRequest::Send(command) => {
                if !transport_trusted && requires_trusted_local_direct_execution(&command) {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "direct execution requires trusted local access".into(),
                        )),
                    )
                    .await;
                }
                if !transport_trusted && requires_trusted_local_control(&command) {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "runtime controls and knowledge configuration require trusted local access"
                                .into(),
                        )),
                    )
                    .await;
                }
                if !transport_trusted
                    && matches!(
                        &command,
                        ClientCommand::QueryGlobalTasks { .. }
                            | ClientCommand::QueryDiagnostics { .. }
                            | ClientCommand::QuerySettings { .. }
                            | ClientCommand::ManageMcp { .. }
                            | ClientCommand::ManageSchedule { .. }
                            | ClientCommand::ManageBots { .. }
                    )
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "global tasks and diagnostics require trusted local access".into(),
                        )),
                    )
                    .await;
                }
                if matches!(&command, ClientCommand::Quit) {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "only the runtime owner may shut down the daemon".to_string(),
                        )),
                    )
                    .await;
                }
                // A raw send carries no transport-assigned source. An untrusted
                // transport must use Deliver so the runtime can enforce the
                // source boundary on approval decisions.
                if !transport_trusted && matches!(&command, ClientCommand::ApprovalDecision { .. })
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "approval decisions require a source-tagged delivery".into(),
                        )),
                    )
                    .await;
                }
                send_result(
                    &mut stream,
                    runtime.send(command).await.map(|_| WireResponse::Ack),
                )
                .await
            }
            WireRequest::Deliver(envelope) | WireRequest::DeliverVersionedSettings(envelope) => {
                let protected = match envelope.body.command.requires_snapshot_version() {
                    Ok(value) => value,
                    Err(error) => {
                        return send_result(
                            &mut stream,
                            Err(ClientError::Runtime(error.to_string())),
                        )
                        .await;
                    }
                };
                if protected != versioned_setting
                    || (versioned_setting && envelope.body.expected_version.is_none())
                {
                    return send_result(&mut stream, Err(ClientError::Runtime("protected settings require the distinct versioned operation and an observed snapshot version".into()))).await;
                }
                if !transport_trusted
                    && requires_trusted_local_direct_execution(&envelope.body.command)
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "direct execution requires trusted local access".into(),
                        )),
                    )
                    .await;
                }
                if !transport_trusted && requires_trusted_local_control(&envelope.body.command) {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "runtime controls and knowledge configuration require trusted local access"
                                .into(),
                        )),
                    )
                    .await;
                }
                if !transport_trusted
                    && matches!(
                        &envelope.body.command,
                        ClientCommand::QueryGlobalTasks { .. }
                            | ClientCommand::QueryDiagnostics { .. }
                            | ClientCommand::QuerySettings { .. }
                            | ClientCommand::ManageMcp { .. }
                            | ClientCommand::ManageSchedule { .. }
                            | ClientCommand::ManageBots { .. }
                    )
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "global tasks and diagnostics require trusted local access".into(),
                        )),
                    )
                    .await;
                }
                if matches!(&envelope.body.command, ClientCommand::Quit) {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "only the runtime owner may shut down the daemon".to_string(),
                        )),
                    )
                    .await;
                }
                let source = if transport_trusted {
                    leveler_client_protocol::CommandSource::TrustedLocalInteractive
                } else {
                    leveler_client_protocol::CommandSource::RemoteService
                };
                send_result(
                    &mut stream,
                    runtime
                        .deliver_protocol_with_source(envelope, source)
                        .await
                        .map(|_| WireResponse::Ack),
                )
                .await
            }
            WireRequest::TaskStatuses { session_ids } => {
                let result = if !transport_trusted {
                    Err(ClientError::Rejected(
                        "task status lookup requires trusted local access".into(),
                    ))
                } else if !valid_status_ids(&session_ids) {
                    Err(ClientError::Rejected("invalid task status batch".into()))
                } else {
                    match tokio::time::timeout(
                        STATUS_READ_TIMEOUT,
                        runtime.task_statuses(&session_ids),
                    )
                    .await
                    {
                        Ok(rows) => rows.map(WireResponse::TaskStatuses),
                        Err(_) => Err(ClientError::Runtime("task status lookup timed out".into())),
                    }
                };
                send_result(&mut stream, result).await
            }
            WireRequest::Snapshot { session_id } => {
                static SNAPSHOTS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                let snapshot_id = SNAPSHOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let started = std::time::Instant::now();
                tracing::info!(
                    snapshot_id,
                    session = %session_id,
                    "snapshot entered runtime"
                );
                let result = runtime.snapshot(&session_id).await;
                tracing::info!(
                    snapshot_id,
                    session = %session_id,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    answered = result.is_ok(),
                    "snapshot left runtime"
                );
                send_result(&mut stream, result.map(WireResponse::Snapshot)).await
            }
            WireRequest::CreateSession {
                mut request,
                client_kind,
            }
            | WireRequest::CreateSessionSelected {
                mut request,
                client_kind,
            }
            | WireRequest::CreateSessionIdentified {
                mut request,
                client_kind,
            } => {
                // The single daemon-side trust boundary for AutoApprove. The
                // effective trust is the MORE restrictive of the transport
                // (TCP → Remote) and the client's declared kind (the bridge
                // declares Remote even over the local socket). AutoApprove is
                // honoured only for a LocalInteractive client on a trusted-local
                // transport; an explicit AutoApprove from any remote/TCP origin
                // is rejected (observable), never silently downgraded — while an
                // absent/Interactive policy is simply allowed.
                let effective_kind = if transport_trusted {
                    client_kind
                } else {
                    ClientKind::Remote
                };
                if effective_kind == ClientKind::Remote
                    && request.approval_policy == ApprovalPolicy::AutoApprove
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "auto-approve may only be requested from the trusted local transport"
                                .to_string(),
                        )),
                    )
                    .await;
                }
                // FullAccess is direct execution by another name: no sandbox,
                // no approvals, and the Agent may read the control plane.
                // The local socket's file permission is the human boundary;
                // a TCP token is not.
                if !transport_trusted
                    && matches!(request.workspace, CreateWorkspaceSelection::Managed { .. })
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "managed workspaces may only be requested from the trusted local transport".into(),
                        )),
                    ).await;
                }
                if !transport_trusted && request.mode == PermissionProfile::FullAccess {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "full-access may only be requested from the trusted local transport"
                                .to_string(),
                        )),
                    )
                    .await;
                }
                // Defence in depth: never let a non-trusted origin carry an
                // AutoApprove policy further into the runtime.
                if effective_kind == ClientKind::Remote {
                    request.approval_policy = ApprovalPolicy::Interactive;
                }
                send_result(
                    &mut stream,
                    runtime
                        .create_session(request)
                        .await
                        .map(WireResponse::SessionCreated),
                )
                .await
            }
            WireRequest::AttachSessionPolicy {
                session_id,
                approval_policy,
                client_kind,
            } => {
                // Identical trust boundary to CreateSession: AutoApprove only
                // for a LocalInteractive client on a trusted-local transport;
                // remote/TCP origins are rejected observably (R006 R6-P2).
                let effective_kind = if transport_trusted {
                    client_kind
                } else {
                    ClientKind::Remote
                };
                if effective_kind == ClientKind::Remote
                    && approval_policy == ApprovalPolicy::AutoApprove
                {
                    return send_result(
                        &mut stream,
                        Err::<WireResponse, _>(ClientError::Runtime(
                            "auto-approve may only be requested from the trusted local transport"
                                .to_string(),
                        )),
                    )
                    .await;
                }
                let policy = if effective_kind == ClientKind::Remote {
                    ApprovalPolicy::Interactive
                } else {
                    approval_policy
                };
                send_result(
                    &mut stream,
                    runtime
                        .attach_session_policy(&session_id, policy)
                        .await
                        .map(|()| WireResponse::Ack),
                )
                .await
            }
            // Answered from the daemon's own counter, not from the runtime:
            // this is a fact about who is connected here, which only the
            // transport knows.
            WireRequest::LocalWaiters => {
                send_response(
                    &mut stream,
                    WireResponse::LocalWaiters(local_waiters.count()),
                )
                .await
            }
            WireRequest::RuntimeInfo => {
                send_result(
                    &mut stream,
                    runtime.runtime_info().await.map(WireResponse::RuntimeInfo),
                )
                .await
            }
            WireRequest::TryRetireIfIdle { request } => {
                if !transport_trusted {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "runtime retirement requires trusted local access".into(),
                        )),
                    )
                    .await;
                }
                send_result(
                    &mut stream,
                    runtime
                        .try_retire_if_idle(request)
                        .await
                        .map(WireResponse::RetireDecision),
                )
                .await
            }
            WireRequest::TerminalSupported => {
                send_response(
                    &mut stream,
                    WireResponse::TerminalSupported(
                        transport_trusted && runtime.supports_terminal(),
                    ),
                )
                .await
            }
            WireRequest::Terminal(request) => {
                let result = if transport_trusted {
                    runtime.terminal(request).await
                } else {
                    Err(ClientError::Runtime(
                        "integrated terminals require trusted local access".into(),
                    ))
                };
                send_result(&mut stream, result.map(WireResponse::Terminal)).await
            }
            WireRequest::FetchSessionAttachment { session_id, sha256 } => {
                let result = runtime.fetch_session_attachment(&session_id, &sha256).await;
                send_result(&mut stream, result.map(encode_attachment)).await
            }
            WireRequest::FetchAttachment { sha256 } => {
                let result = if transport_trusted {
                    runtime.fetch_attachment(&sha256).await
                } else {
                    Err(ClientError::Runtime(
                        "attachment management requires trusted local access".into(),
                    ))
                };
                send_result(&mut stream, result.map(encode_attachment)).await
            }
            WireRequest::Subscribe {
                session_id,
                client_kind,
            } => {
                if session_id
                    .as_ref()
                    .is_some_and(|id| is_workspace_channel(id.as_str()))
                    && (!transport_trusted || client_kind == ClientKind::Remote)
                {
                    return send_result(
                        &mut stream,
                        Err(ClientError::Runtime(
                            "knowledge/Bot workspace requires trusted local access".into(),
                        )),
                    )
                    .await;
                }
                // Held for exactly as long as this subscription is served, so
                // a client that dies without closing still decrements.
                let _waiter = match client_kind {
                    ClientKind::LocalInteractive if transport_trusted => {
                        let Some(waiter) = local_waiters.attach_while_serving(&shutdown) else {
                            return Ok(());
                        };
                        Some(waiter)
                    }
                    _ => None,
                };
                let mut events = match session_id {
                    Some(session_id) => runtime.subscribe_session(&session_id),
                    None => runtime.subscribe(),
                };
                // The first query may arrive as soon as the peer sees the ACK.
                send_response(&mut stream, WireResponse::Ack).await?;
                // Split so the peer can be watched for EOF while events are
                // written. Without a reader here the loop only discovers a
                // departed client the next time it tries to write, which on an
                // idle session may be never — and a subscriber that is counted
                // long after it left would keep the remote approval timeout
                // permanently disarmed.
                let (mut reader, mut writer) = tokio::io::split(stream);
                loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => return Ok(()),
                        // A subscription carries no further client bytes, so
                        // EOF, an error, or unexpected data all mean "done".
                        _ = reader.read_u8() => return Ok(()),
                        event = events.recv() => match event {
                            Ok(RuntimeEvent::GlobalTasksLoaded { .. } | RuntimeEvent::DiagnosticsLoaded { .. })
                                if !transport_trusted || client_kind == ClientKind::Remote => continue,
                            Ok(event) => {
                                if let Some(event) = event_for_tool_timing_peer(event, understands_tool_timing) {
                                    tokio::select! {
                                        _ = shutdown.cancelled() => return Ok(()),
                                        _ = reader.read_u8() => return Ok(()),
                                        result = send_response(&mut writer, WireResponse::Event(event)) => result?,
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                tracing::warn!(skipped, "local socket event subscriber lagged");
                                // Force a reconnect. Session-scoped clients
                                // resync from a fresh snapshot after reconnect,
                                // so canonical state is never silently skipped.
                                return Ok(());
                            }
                            Err(broadcast::error::RecvError::Closed) => return Ok(()),
                        }
                    }
                }
            }
        }
    }

    /// A completed connection task keeps its whole future allocation — for a
    /// snapshot that is several kilobytes — until it is joined. A resident
    /// daemon serves one request per connection, so a `JoinSet` that is only
    /// drained at shutdown grows without bound: the 24-hour soak added about
    /// 3.4 GiB that way. Reap completed tasks on a bounded tick.
    fn connection_reaper() -> tokio::time::Interval {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    }

    pub(crate) fn reap_finished_connections(tasks: &mut tokio::task::JoinSet<()>) {
        while tasks.try_join_next().is_some() {}
    }

    /// A bound local runtime server.
    #[cfg(unix)]
    pub struct LocalSocketServer {
        path: PathBuf,
        socket_device: u64,
        socket_inode: u64,
        listener: UnixListener,
        runtime: Arc<dyn LocalRuntimeService>,
        local_waiters: LocalWaiters,
        /// Bearer token every local client presents before a request is read.
        /// Regenerated on each bind; the socket file alone is not authority.
        access_token: Arc<str>,
        /// Exclusive `flock` on `<path>.lock`, held for the server's whole
        /// lifetime. This is the single-daemon guarantee: two processes
        /// racing a stale socket used to both pass the connect probe, both
        /// remove the file, and both bind — leaving one daemon serving an
        /// unlinked socket nobody can reach. The lock makes the
        /// inspect-remove-bind sequence exclusive. Released implicitly when
        /// the file handle drops (including on crash).
        _lock: std::fs::File,
    }

    #[cfg(unix)]
    impl Drop for LocalSocketServer {
        fn drop(&mut self) {
            // Unlink and release the single-owner lock before the slower field
            // teardown. A caller that observes the lock free must also observe
            // that this endpoint is gone; releasing the lock only when the
            // `_lock` field drops left a window in which the next bind saw the
            // lock held after this server had already stopped serving.
            match std::fs::symlink_metadata(&self.path) {
                Ok(metadata)
                    if metadata.file_type().is_socket()
                        && metadata.dev() == self.socket_device
                        && metadata.ino() == self.socket_inode =>
                {
                    if let Err(error) = std::fs::remove_file(&self.path)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::warn!(%error, path = %self.path.display(), "failed to remove local socket");
                    }
                }
                Ok(_) => {
                    tracing::warn!(path = %self.path.display(), "local socket path was replaced; preserving replacement");
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "failed to inspect local socket");
                }
            }
            let _ = fs2::FileExt::unlock(&self._lock);
        }
    }

    #[cfg(unix)]
    impl LocalSocketServer {
        pub async fn bind(
            path: impl AsRef<Path>,
            runtime: Arc<dyn LocalRuntimeService>,
        ) -> Result<Self, TransportError> {
            Self::bind_with_waiters(path, runtime, LocalWaiters::new()).await
        }

        /// [`Self::bind`] with a caller-owned client-presence counter, so the
        /// runtime can see the SAME count the transport maintains.
        pub async fn bind_with_waiters(
            path: impl AsRef<Path>,
            runtime: Arc<dyn LocalRuntimeService>,
            local_waiters: LocalWaiters,
        ) -> Result<Self, TransportError> {
            let path = path.as_ref().to_path_buf();
            if let Some(parent) = path.parent() {
                // The directory holding the socket and its access token is
                // private. Only tighten a directory this bind creates: a
                // caller may point `--socket` at an existing shared directory
                // (a test temp root or an operator-chosen path), and silently
                // chmod-ing that would change unrelated files' access. The
                // socket and token files are 0600 either way.
                //
                // The short-path fallback root is the exception: it lives in
                // the shared temp directory and is derived from the home path,
                // so a pre-existing directory there is verified rather than
                // trusted.
                if is_shared_socket_root(parent) {
                    ensure_shared_socket_root(parent)?;
                } else {
                    let existed = parent.exists();
                    tokio::fs::create_dir_all(parent).await?;
                    if !existed {
                        tokio::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                            .await?;
                    }
                }
            }
            // Take the daemon ownership lock BEFORE inspecting the socket
            // path. A live daemon holds it for its whole lifetime, so a
            // failed try-lock means one is running; a crashed daemon's lock
            // is released by the OS, so a stale file never blocks startup.
            let lock_path = path.with_extension("lock");
            let lock = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&lock_path)?;
            if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
                return Err(TransportError::AlreadyRunning(path.display().to_string()));
            }
            if let Ok(metadata) = tokio::fs::symlink_metadata(&path).await {
                if !metadata.file_type().is_socket() {
                    return Err(TransportError::Unavailable(format!(
                        "refusing to replace non-socket path {}",
                        path.display()
                    )));
                }
                // Kept as a cross-version safety net: a daemon built before
                // the flock existed holds no lock but still answers here.
                if UnixStream::connect(&path).await.is_ok() {
                    return Err(TransportError::AlreadyRunning(path.display().to_string()));
                }
                tokio::fs::remove_file(&path).await?;
            }
            // Install the credential BEFORE publishing the endpoint. A client
            // has to read the token before it connects, and it treats a live
            // listener with no token as a runtime that predates the token.
            // Binding first left exactly that state observable, so a client
            // racing this startup failed with a legacy-runtime verdict.
            let access_token = write_access_token(&path)?;
            let listener = UnixListener::bind(&path)?;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
            let metadata = tokio::fs::symlink_metadata(&path).await?;
            Ok(Self {
                path,
                socket_device: metadata.dev(),
                socket_inode: metadata.ino(),
                listener,
                runtime,
                local_waiters,
                access_token,
                _lock: lock,
            })
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        /// Live count of attached local interactive UIs.
        ///
        /// A remote client reads this to decide whether an approval is
        /// remote-only; the handle stays valid after `serve` consumes the
        /// server.
        pub fn local_waiters(&self) -> LocalWaiters {
            self.local_waiters.clone()
        }

        pub async fn serve(mut self, shutdown: CancellationToken) -> Result<(), TransportError> {
            self.serve_until_shutdown(shutdown).await
        }

        /// Stop accepting and drain dispatched requests while retaining endpoint ownership.
        pub async fn serve_until_shutdown(
            &mut self,
            shutdown: CancellationToken,
        ) -> Result<(), TransportError> {
            let child_shutdown = shutdown.child_token();
            let mut tasks = tokio::task::JoinSet::new();
            let mut reap = connection_reaper();
            let result = loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break Ok(()),
                    _ = reap.tick() => reap_finished_connections(&mut tasks),
                    accepted = self.listener.accept() => {
                        let (mut stream, _) = match accepted {
                            Ok(peer) => peer,
                            Err(error) => break Err(error.into()),
                        };
                        let runtime = self.runtime.clone();
                        let connection_shutdown = child_shutdown.clone();
                        let waiters = self.local_waiters.clone();
                        let token = self.access_token.clone();
                        tasks.spawn(async move {
                            let authentication = tokio::select! {
                                biased;
                                _ = connection_shutdown.cancelled() => return,
                                result = authenticate_local_peer(&mut stream, &token) => result,
                            };
                            match authentication {
                                Ok(()) => {
                                    // The per-repo Unix socket is the
                                    // trusted-local transport only after the
                                    // peer proved it can read this runtime's
                                    // token.
                                    if let Err(error) = handle_connection(
                                        stream,
                                        runtime,
                                        connection_shutdown,
                                        waiters,
                                        /*transport_trusted*/ true,
                                    )
                                    .await
                                    {
                                        tracing::debug!(%error, "local socket connection ended");
                                    }
                                }
                                Err(error) => {
                                    tracing::warn!(%error, "refused unauthenticated local client");
                                    let _ = send_result(
                                        &mut stream,
                                        Err(ClientError::Runtime(error.to_string())),
                                    )
                                    .await;
                                }
                            }
                        });
                        // One request per connection: a burst must not wait for
                        // the tick before its completed tasks are reclaimed.
                        crate::transport::reap_finished_connections(&mut tasks);
                    }
                }
            };
            child_shutdown.cancel();
            while tasks.join_next().await.is_some() {}
            result
        }
    }

    /// Socket-backed implementation consumed by the TUI.
    pub struct LocalSocketRuntimeClient {
        endpoint: Endpoint,
        /// Announced on every subscription this client opens.
        client_kind: ClientKind,
        events: broadcast::Sender<RuntimeEvent>,
        session_events:
            Arc<Mutex<std::collections::HashMap<SessionId, broadcast::Sender<RuntimeEvent>>>>,
        shutdown: CancellationToken,
        /// Optional daemon revival hook (see [`RuntimeReviver`]); installed by
        /// the composition root, consulted by request retries and the
        /// subscription reconnect loop.
        reviver: Arc<std::sync::OnceLock<Arc<dyn RuntimeReviver>>>,
        /// Whether a different build may be attached when it speaks this
        /// protocol. Strict by default so a terminal refuses an unplanned
        /// generation; the Desktop's own host opts in because it must survive
        /// an upgraded runtime while the app is open.
        allow_compatible_builds: Arc<std::sync::atomic::AtomicBool>,
        /// Bounds for each subscription's reattach sequence.
        reconnect: Arc<ReconnectPolicy>,
    }

    /// An authenticated runtime observation for a subsequent retirement decision.
    /// The platform evidence is private and never included in diagnostics.
    pub struct RetirementTarget {
        info: RuntimeInfo,
        path: PathBuf,
        #[cfg(unix)]
        token: String,
        #[cfg(windows)]
        server: leveler_win_local_ipc::VerifiedServerProcess,
    }

    impl RetirementTarget {
        pub fn info(&self) -> &RuntimeInfo {
            &self.info
        }
    }

    impl LocalSocketRuntimeClient {
        fn local_retirement_path(&self) -> Result<&Path, ClientError> {
            match &self.endpoint {
                #[cfg(unix)]
                Endpoint::Unix(path) => Ok(path),
                #[cfg(windows)]
                Endpoint::Windows(path) => Ok(path),
                Endpoint::Tcp { .. } => Err(ClientError::Runtime(
                    "a retirement target requires local IPC".into(),
                )),
            }
        }

        pub async fn observe_retirement_target(&self) -> Result<RetirementTarget, ClientError> {
            let path = self.local_retirement_path()?;
            bounded_retirement_rpc("runtime_info", async {
                #[cfg(unix)]
                let token = read_access_token(path).map_err(transport_client_error)?;
                #[cfg(unix)]
                let mut stream = connect_unix_with_token(path, &token)
                    .await
                    .map_err(transport_client_error)?;
                #[cfg(windows)]
                let mut stream = open_windows_pipe(path)
                    .await
                    .map_err(transport_client_error)?;
                #[cfg(windows)]
                let server = leveler_win_local_ipc::verified_server_process(&stream)
                    .map_err(|error| transport_client_error(error.into()))?;
                let info = match exchange_request(&mut stream, WireRequest::RuntimeInfo)
                    .await
                    .map_err(transport_client_error)?
                {
                    WireResponse::RuntimeInfo(info) => info,
                    WireResponse::Error(error) => return Err(error.into_client_error()),
                    response => return Err(unexpected_response(response)),
                };
                #[cfg(windows)]
                if info.pid != server.pid() {
                    return Err(ClientError::Runtime(
                        "the runtime PID does not match the verified named-pipe process".into(),
                    ));
                }
                Ok(RetirementTarget {
                    info,
                    path: path.to_path_buf(),
                    #[cfg(unix)]
                    token,
                    #[cfg(windows)]
                    server,
                })
            })
            .await
        }

        /// Send an atomic retirement question only to the observed process.
        pub async fn try_retire_observed(
            &self,
            target: &RetirementTarget,
            reason: RestartReason,
        ) -> Result<RetireDecision, ClientError> {
            let path = self.local_retirement_path()?;
            if path != target.path {
                return Ok(RetireDecision::GenerationChanged);
            }
            bounded_retirement_rpc("try_retire_if_idle", async {
                #[cfg(unix)]
                let mut stream = {
                    let token = read_access_token(path);
                    if matches!(token, Ok(ref value) if !tokens_match(value, &target.token))
                        || matches!(token, Err(TransportError::Io(ref error)) if error.kind() == std::io::ErrorKind::NotFound)
                    {
                        return Ok(RetireDecision::GenerationChanged);
                    }
                    token.map_err(transport_client_error)?;
                    match connect_unix_with_token(path, &target.token).await {
                        Ok(stream) => stream,
                        Err(_) if read_access_token(path)
                            .is_ok_and(|token| !tokens_match(&token, &target.token)) =>
                        {
                            return Ok(RetireDecision::GenerationChanged);
                        }
                        Err(error) => return Err(transport_client_error(error)),
                    }
                };
                #[cfg(windows)]
                let mut stream = {
                    let stream = open_windows_pipe(path).await.map_err(transport_client_error)?;
                    let same_server = target.server.verify_same_server(&stream)
                        .map_err(|error| transport_client_error(error.into()))?;
                    if !same_server {
                        return Ok(RetireDecision::GenerationChanged);
                    }
                    stream
                };
                let request = RetireRequest {
                    reason,
                    expected_build: target.info.build.clone(),
                    expected_pid: target.info.pid,
                };
                decode_retirement_response(
                    exchange_request(&mut stream, WireRequest::TryRetireIfIdle { request }).await,
                )
            })
            .await
        }

        pub async fn connect(path: impl AsRef<Path>) -> Result<Self, TransportError> {
            Self::connect_as(path, ClientKind::LocalInteractive).await
        }

        /// Connect while declaring what kind of client this is.
        ///
        /// Only a remote client needs this; local UIs get
        /// [`ClientKind::LocalInteractive`] from [`Self::connect`], so a remote
        /// client cannot be miscounted as somebody sitting at the machine.
        pub async fn connect_as(
            path: impl AsRef<Path>,
            client_kind: ClientKind,
        ) -> Result<Self, TransportError> {
            #[cfg(unix)]
            let endpoint = Endpoint::Unix(path.as_ref().to_path_buf());
            #[cfg(windows)]
            let endpoint = Endpoint::Windows(path.as_ref().to_path_buf());
            Self::open(endpoint, client_kind).await
        }

        /// Connect to a loopback TCP daemon, authenticating with the bearer token
        /// on this and every subsequent (per-request, per-subscription) connection.
        pub async fn connect_tcp(
            addr: SocketAddr,
            token: impl Into<String>,
        ) -> Result<Self, TransportError> {
            Self::connect_tcp_as(addr, token, ClientKind::LocalInteractive).await
        }

        /// Loopback TCP variant of [`Self::connect_as`].
        pub async fn connect_tcp_as(
            addr: SocketAddr,
            token: impl Into<String>,
            client_kind: ClientKind,
        ) -> Result<Self, TransportError> {
            Self::open(
                Endpoint::Tcp {
                    addr,
                    token: Arc::from(token.into()),
                },
                client_kind,
            )
            .await
        }

        async fn open(endpoint: Endpoint, client_kind: ClientKind) -> Result<Self, TransportError> {
            Self::open_with_reconnect(endpoint, client_kind, ReconnectPolicy::default()).await
        }

        async fn open_with_reconnect(
            endpoint: Endpoint,
            client_kind: ClientKind,
            reconnect: ReconnectPolicy,
        ) -> Result<Self, TransportError> {
            let stream = open_subscription_deadline(&endpoint, None, client_kind).await?;
            let (events, _) = broadcast::channel(2048);
            let session_events = Arc::new(Mutex::new(std::collections::HashMap::new()));
            let shutdown = CancellationToken::new();
            let reviver: Arc<std::sync::OnceLock<Arc<dyn RuntimeReviver>>> =
                Arc::new(std::sync::OnceLock::new());
            let allow_compatible_builds = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let reconnect = Arc::new(reconnect);
            tokio::spawn(subscription_loop(
                endpoint.clone(),
                stream,
                events.clone(),
                None,
                shutdown.clone(),
                client_kind,
                reviver.clone(),
                reconnect.clone(),
                allow_compatible_builds.clone(),
            ));
            Ok(Self {
                endpoint,
                client_kind,
                events,
                session_events,
                shutdown,
                reviver,
                allow_compatible_builds,
                reconnect,
            })
        }

        /// Allow this client to attach to a runtime of a different build when
        /// the peer speaks this protocol.
        ///
        /// The decision is the host's, not a property of the transport: the
        /// Desktop is a long-lived shell that must keep working after the
        /// runtime binary is upgraded, while a terminal keeps its strict
        /// handover contract. It applies to reconnects on every subscription
        /// this client opens.
        pub fn allow_compatible_builds(&self) {
            self.allow_compatible_builds
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        /// Test-only: use short bounds so a terminal state is observable
        /// without waiting on production pacing. Only the Unix reconnect tests
        /// use it; compiling it on Windows leaves an unused test helper that
        /// `-D warnings` rejects.
        #[cfg(all(test, unix))]
        pub(crate) async fn connect_with_reconnect_policy(
            path: impl AsRef<Path>,
            policy: ReconnectPolicy,
        ) -> Result<Self, TransportError> {
            #[cfg(unix)]
            let endpoint = Endpoint::Unix(path.as_ref().to_path_buf());
            #[cfg(windows)]
            let endpoint = Endpoint::Windows(path.as_ref().to_path_buf());
            Self::open_with_reconnect(endpoint, ClientKind::LocalInteractive, policy).await
        }

        /// Install the daemon revival hook. All existing and future
        /// subscriptions and request retries use it from now on.
        pub fn set_reviver(&self, reviver: Arc<dyn RuntimeReviver>) {
            let _ = self.reviver.set(reviver);
        }

        async fn request(&self, request: WireRequest) -> Result<WireResponse, TransportError> {
            match request_endpoint(&self.endpoint, request.clone()).await {
                Ok(response) => Ok(response),
                // A timeout proves nothing about the process, so it must not
                // reach the revive-and-replay path below: reviving starts a
                // SECOND daemon against one that is merely slow (a losing racer
                // whose bind then fails), and replaying a mutation could double
                // its effect. The only truthful answer is the bound that ran
                // out; a non-idempotent request reports outcome-unknown because
                // its first attempt may still have taken effect.
                Err(error @ TransportError::NoAnswer { .. }) => {
                    if request.safe_to_retry_after_transport_failure() {
                        Err(error)
                    } else {
                        Err(TransportError::OutcomeUnknown(format!(
                            "the local runtime connection did not answer mid-request; the request \
                             was NOT replayed because its first attempt may already have taken \
                             effect ({error})"
                        )))
                    }
                }
                Err(error) => {
                    // Only REPLAY a request whose outcome cannot have mutated
                    // anything (reads) or that the daemon deduplicates
                    // (Deliver's CommandEnvelope). A raw Send or
                    // CreateSession whose response was lost may already have
                    // run: no matter whether a reviver exists, succeeds, or
                    // fails, the ONLY truthful answer is outcome-unknown —
                    // revival heals the daemon, it never resolves what the
                    // first attempt did. Safety over seamlessness.
                    if !request.safe_to_retry_after_transport_failure() {
                        let revival = match self.reviver.get() {
                            Some(reviver) => match reviver.revive().await {
                                Ok(()) => "the runtime was revived".to_string(),
                                Err(revive_error) => {
                                    format!("revival also failed: {revive_error}")
                                }
                            },
                            None => "no reviver installed".to_string(),
                        };
                        return Err(TransportError::OutcomeUnknown(format!(
                            "the local runtime connection failed mid-request; the request was \
                             NOT replayed because its first attempt may already have taken \
                             effect ({error}; {revival})"
                        )));
                    }
                    // Safe request: revive, then replay exactly once.
                    let Some(reviver) = self.reviver.get() else {
                        return Err(error);
                    };
                    reviver
                        .revive()
                        .await
                        .map_err(TransportError::Unavailable)?;
                    request_endpoint(&self.endpoint, request).await
                }
            }
        }

        async fn ensure_session_subscription(
            &self,
            session_id: &SessionId,
        ) -> Result<broadcast::Sender<RuntimeEvent>, TransportError> {
            if let Some(events) = self.session_events.lock().unwrap().get(session_id).cloned() {
                return Ok(events);
            }
            let stream = open_subscription_deadline(
                &self.endpoint,
                Some(session_id.clone()),
                self.client_kind,
            )
            .await?;
            let (events, _) = broadcast::channel(2048);
            self.session_events
                .lock()
                .unwrap()
                .insert(session_id.clone(), events.clone());
            tokio::spawn(subscription_loop(
                self.endpoint.clone(),
                stream,
                events.clone(),
                Some(session_id.clone()),
                self.shutdown.clone(),
                self.client_kind,
                self.reviver.clone(),
                self.reconnect.clone(),
                self.allow_compatible_builds.clone(),
            ));
            Ok(events)
        }

        /// Wait for the knowledge stream before sending the initial query.
        /// No chat snapshot or durable chat record exists for this stream.
        pub async fn subscribe_mindspace(
            &self,
        ) -> Result<broadcast::Receiver<RuntimeEvent>, ClientError> {
            let channel = SessionId::new(leveler_client_protocol::mindspace::WORKSPACE_CHANNEL);
            self.ensure_session_subscription(&channel)
                .await
                .map(|events| events.subscribe())
                .map_err(transport_client_error)
        }

        /// Wait for the trusted-local Bot management stream. No chat snapshot
        /// or durable chat record exists for this channel.
        pub async fn subscribe_bots(
            &self,
        ) -> Result<broadcast::Receiver<RuntimeEvent>, ClientError> {
            let channel = SessionId::new(leveler_client_protocol::bot::WORKSPACE_CHANNEL);
            self.ensure_session_subscription(&channel)
                .await
                .map(|events| events.subscribe())
                .map_err(transport_client_error)
        }

        /// Read a session snapshot while preserving whether the failure was a
        /// liveness timeout. Timeouts are retryable reads; every other failure
        /// keeps its typed client meaning.
        pub async fn snapshot_detailed(
            &self,
            session_id: &SessionId,
        ) -> Result<UiSessionSnapshot, SnapshotError> {
            self.ensure_session_subscription(session_id)
                .await
                .map_err(|error| match error {
                    TransportError::NoAnswer { timeout_ms, .. } => {
                        SnapshotError::Timeout { timeout_ms }
                    }
                    other => SnapshotError::Failed(transport_client_error(other)),
                })?;
            match self
                .request(WireRequest::Snapshot {
                    session_id: session_id.clone(),
                })
                .await
                .map_err(|error| match error {
                    TransportError::NoAnswer { timeout_ms, .. } => {
                        SnapshotError::Timeout { timeout_ms }
                    }
                    other => SnapshotError::Failed(transport_client_error(other)),
                })? {
                WireResponse::Snapshot(snapshot) => Ok(snapshot),
                WireResponse::Error(error) => Err(SnapshotError::Failed(error.into_client_error())),
                response => Err(SnapshotError::Failed(unexpected_response(response))),
            }
        }

        pub async fn create_session(
            &self,
            request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            match self
                .request(if request.request_id.is_some() {
                    WireRequest::CreateSessionIdentified {
                        request,
                        client_kind: self.client_kind,
                    }
                } else if request.workspace == CreateWorkspaceSelection::RuntimeDefault {
                    WireRequest::CreateSession {
                        request,
                        client_kind: self.client_kind,
                    }
                } else {
                    WireRequest::CreateSessionSelected {
                        request,
                        client_kind: self.client_kind,
                    }
                })
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::SessionCreated(bootstrap) => {
                    self.ensure_session_subscription(&bootstrap.session.id)
                        .await
                        .map_err(transport_client_error)?;
                    Ok(bootstrap)
                }
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }
    }

    impl Drop for LocalSocketRuntimeClient {
        fn drop(&mut self) {
            self.shutdown.cancel();
        }
    }

    /// The socket client speaks the full local-transport wire protocol, so it
    /// satisfies the daemon service contract directly; `create_session`
    /// delegates to the inherent method of the same name.
    #[async_trait]
    impl LocalRuntimeService for LocalSocketRuntimeClient {
        async fn terminal(
            &self,
            request: leveler_client_protocol::TerminalRequest,
        ) -> Result<Option<leveler_client_protocol::TerminalState>, ClientError> {
            request.validate().map_err(ClientError::Runtime)?;
            if self.client_kind == ClientKind::Remote {
                return Err(ClientError::Runtime(
                    "integrated terminals require a local interactive client".into(),
                ));
            }
            // A read-only negotiation precedes every mutation; legacy peers
            // cannot accidentally accept a write before reporting unsupported.
            match self.request(WireRequest::TerminalSupported).await {
                Ok(WireResponse::TerminalSupported(true)) => {}
                Ok(WireResponse::TerminalSupported(false)) | Err(TransportError::PeerClosed) => {
                    return Err(ClientError::Runtime(
                        "integrated terminals are unsupported by this runtime".into(),
                    ));
                }
                Ok(WireResponse::Error(error)) => return Err(error.into_client_error()),
                Ok(response) => return Err(unexpected_response(response)),
                Err(error) => return Err(transport_client_error(error)),
            }
            match self
                .request(WireRequest::Terminal(request))
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::Terminal(state) => Ok(state),
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }

        async fn attach_session_policy(
            &self,
            session_id: &SessionId,
            policy: ApprovalPolicy,
        ) -> Result<(), ClientError> {
            match self
                .request(WireRequest::AttachSessionPolicy {
                    session_id: session_id.clone(),
                    approval_policy: policy,
                    client_kind: self.client_kind,
                })
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::Ack => Ok(()),
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }

        async fn create_session(
            &self,
            request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            LocalSocketRuntimeClient::create_session(self, request).await
        }

        /// Ask the daemon, because a sidecar process cannot see this machine's
        /// terminals from inside its own.
        async fn local_waiter_count(&self) -> Result<usize, ClientError> {
            match self
                .request(WireRequest::LocalWaiters)
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::LocalWaiters(count) => Ok(count),
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }

        /// Ask the daemon for its identity. A daemon predating the request
        /// (or a transport failure) surfaces as `Err`, which callers treat as
        /// "identity unknown" — discovery still works, verification degrades.
        async fn runtime_info(&self) -> Result<leveler_client_protocol::RuntimeInfo, ClientError> {
            match self
                .request(WireRequest::RuntimeInfo)
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::RuntimeInfo(info) => Ok(info),
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }

        /// Ask the runtime whether it may retire now.
        ///
        /// A daemon that predates the request cannot answer it, and the honest
        /// reading of that is `Unsupported` — never `Busy` and never
        /// `Accepted`. Every other failure (a transport failure, a timeout, a
        /// lost reply) keeps its own meaning and is returned as an error: the
        /// caller must not turn "I did not understand the answer" into a
        /// decision it can act on.
        async fn try_retire_if_idle(
            &self,
            request: leveler_client_protocol::RetireRequest,
        ) -> Result<leveler_client_protocol::RetireDecision, ClientError> {
            // Deliberately NOT `self.request`. That path exists to decide
            // whether a failed mutation may be REPLAYED, and its answer for a
            // non-idempotent call is `OutcomeUnknown` — which would hide the
            // one distinction this call is about. Retiring is never replayed
            // (a second attempt could close admission on a premise the first
            // attempt already invalidated), so the raw transport error is both
            // safe and more informative here.
            decode_retirement_response(
                request_endpoint(&self.endpoint, WireRequest::TryRetireIfIdle { request }).await,
            )
        }

        async fn fetch_session_attachment(
            &self,
            session_id: &SessionId,
            sha256: &str,
        ) -> Result<AttachmentBytes, ClientError> {
            self.read_attachment(WireRequest::FetchSessionAttachment {
                session_id: session_id.clone(),
                sha256: sha256.to_string(),
            })
            .await
        }

        async fn fetch_attachment(&self, sha256: &str) -> Result<AttachmentBytes, ClientError> {
            self.read_attachment(WireRequest::FetchAttachment {
                sha256: sha256.to_string(),
            })
            .await
        }
    }

    impl LocalSocketRuntimeClient {
        async fn read_attachment(
            &self,
            request: WireRequest,
        ) -> Result<AttachmentBytes, ClientError> {
            match self
                .request(request)
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::Attachment {
                    mime_type,
                    data_base64,
                } => {
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data_base64.as_bytes())
                        .map_err(|error| ClientError::Runtime(error.to_string()))?;
                    Ok(AttachmentBytes { mime_type, bytes })
                }
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }
    }

    #[async_trait]
    impl InteractiveRuntimeClient for LocalSocketRuntimeClient {
        async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
            if self.client_kind == ClientKind::Remote
                && matches!(
                    &command,
                    ClientCommand::QueryGlobalTasks { .. }
                        | ClientCommand::QueryDiagnostics { .. }
                        | ClientCommand::QuerySettings { .. }
                        | ClientCommand::ConfigureMindSpace { .. }
                        | ClientCommand::ManageMcp { .. }
                        | ClientCommand::ManageSchedule { .. }
                        | ClientCommand::ManageBots { .. }
                        | ClientCommand::ListSkills { .. }
                        | ClientCommand::GetSkill { .. }
                        | ClientCommand::RunUserShell { .. }
                        | ClientCommand::RunInteractiveShell { .. }
                        | ClientCommand::UserShellInput { .. }
                        | ClientCommand::BackgroundUserShell { .. }
                        | ClientCommand::CancelUserShell { .. }
                )
            {
                return Err(ClientError::Runtime("this command is local-only".into()));
            }
            if let ClientCommand::OpenSession { session_id }
            | ClientCommand::OpenSessionFor { session_id, .. } = &command
            {
                // Subscribe before asking the daemon for the switch snapshot,
                // closing the snapshot→subscribe gap for an already-running
                // target session.
                self.ensure_session_subscription(session_id)
                    .await
                    .map_err(transport_client_error)?;
            }
            match self
                .request(WireRequest::Send(command))
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::Ack => Ok(()),
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }

        async fn deliver(&self, envelope: CommandEnvelope) -> Result<(), ClientError> {
            if self.client_kind == ClientKind::Remote
                && matches!(
                    &envelope.command,
                    ClientCommand::QueryGlobalTasks { .. }
                        | ClientCommand::QueryDiagnostics { .. }
                        | ClientCommand::QuerySettings { .. }
                        | ClientCommand::ConfigureMindSpace { .. }
                        | ClientCommand::ManageMcp { .. }
                        | ClientCommand::ManageSchedule { .. }
                        | ClientCommand::ManageBots { .. }
                        | ClientCommand::ListSkills { .. }
                        | ClientCommand::GetSkill { .. }
                        | ClientCommand::RunUserShell { .. }
                        | ClientCommand::RunInteractiveShell { .. }
                        | ClientCommand::UserShellInput { .. }
                        | ClientCommand::BackgroundUserShell { .. }
                        | ClientCommand::CancelUserShell { .. }
                )
            {
                return Err(ClientError::Runtime("this command is local-only".into()));
            }
            let protected = envelope
                .command
                .requires_snapshot_version()
                .map_err(|e| ClientError::Runtime(e.to_string()))?;
            let request = if protected {
                WireRequest::DeliverVersionedSettings(ProtocolEnvelope::wrap(envelope))
            } else {
                WireRequest::Deliver(ProtocolEnvelope::wrap(envelope))
            };
            match self
                .request(request)
                .await
                .map_err(transport_client_error)?
            {
                WireResponse::Ack => Ok(()),
                WireResponse::Error(error) => Err(error.into_client_error()),
                response => Err(unexpected_response(response)),
            }
        }

        fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
            self.events.subscribe()
        }

        fn subscribe_session(&self, session_id: &SessionId) -> broadcast::Receiver<RuntimeEvent> {
            if let Some(events) = self.session_events.lock().unwrap().get(session_id).cloned() {
                return events.subscribe();
            }
            let (events, receiver) = broadcast::channel(2048);
            self.session_events
                .lock()
                .unwrap()
                .insert(session_id.clone(), events.clone());
            let endpoint = self.endpoint.clone();
            let session_id = session_id.clone();
            let shutdown = self.shutdown.clone();
            let client_kind = self.client_kind;
            let reviver = self.reviver.clone();
            let policy = self.reconnect.clone();
            let allow_compatible_builds = self.allow_compatible_builds.clone();
            tokio::spawn(async move {
                let Some(stream) = open_initial_subscription(
                    &endpoint,
                    &session_id,
                    &events,
                    &shutdown,
                    client_kind,
                    &reviver,
                    &policy,
                )
                .await
                else {
                    return;
                };
                subscription_loop(
                    endpoint,
                    stream,
                    events,
                    Some(session_id),
                    shutdown,
                    client_kind,
                    reviver,
                    policy,
                    allow_compatible_builds,
                )
                .await;
            });
            receiver
        }

        async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
            self.snapshot_detailed(session_id)
                .await
                .map_err(SnapshotError::into_client_error)
        }
    }

    /// How a client reaches the runtime. Every local connection presents the
    /// runtime's access token; a TCP client presents a bearer token on every
    /// connection as well.
    #[derive(Clone)]
    enum Endpoint {
        #[cfg(unix)]
        Unix(PathBuf),
        #[cfg(windows)]
        Windows(PathBuf),
        Tcp {
            addr: SocketAddr,
            token: Arc<str>,
        },
    }

    /// One connection over either transport. `Either` yields a single concrete
    /// type that impls AsyncRead + AsyncWrite for both stream kinds.
    #[cfg(unix)]
    type ClientStream = Either<UnixStream, TcpStream>;
    #[cfg(windows)]
    type ClientStream = Either<NamedPipeClient, TcpStream>;

    #[cfg(unix)]
    async fn connect_unix_with_token(
        path: &Path,
        token: &str,
    ) -> Result<UnixStream, TransportError> {
        let mut stream = UnixStream::connect(path).await?;
        write_frame(
            &mut stream,
            &ProtocolEnvelope::wrap(Handshake {
                token: token.to_owned(),
            }),
        )
        .await?;
        // A peer that closes without answering is a protocol fact, not a
        // truncated reply. Keep it distinct for legacy discovery.
        match read_response_frame(&mut stream).await? {
            WireResponse::Ack => Ok(stream),
            WireResponse::Error(error) => Err(TransportError::Unavailable(error.message)),
            other => Err(TransportError::Unavailable(format!(
                "unexpected local handshake response: {other:?}"
            ))),
        }
    }

    /// Open (and authenticate) one connection to the endpoint.
    async fn connect_endpoint(endpoint: &Endpoint) -> Result<ClientStream, TransportError> {
        match endpoint {
            #[cfg(unix)]
            Endpoint::Unix(path) => Ok(Either::Left(
                connect_unix_with_token(path, &read_access_token(path)?).await?,
            )),
            #[cfg(windows)]
            Endpoint::Windows(path) => Ok(Either::Left(connect_windows(path).await?)),
            Endpoint::Tcp { addr, token } => {
                let mut stream = TcpStream::connect(addr).await?;
                write_frame(
                    &mut stream,
                    &ProtocolEnvelope::wrap(Handshake {
                        token: token.to_string(),
                    }),
                )
                .await?;
                match read_response_frame(&mut stream).await? {
                    WireResponse::Ack => Ok(Either::Right(stream)),
                    WireResponse::Error(error) => Err(TransportError::Unavailable(error.message)),
                    other => Err(TransportError::Unavailable(format!(
                        "unexpected handshake response: {other:?}"
                    ))),
                }
            }
        }
    }

    fn valid_status_ids(ids: &[SessionId]) -> bool {
        let mut seen = std::collections::HashSet::new();
        (1..=MAX_TASK_STATUS_IDS).contains(&ids.len())
            && ids.iter().all(|id| {
                let text = id.as_str();
                (1..=256).contains(&text.len())
                    && !text.chars().any(char::is_control)
                    && seen.insert(id)
            })
    }

    /// Read an already running source without creating a client. Even a
    /// short-lived subscription would change the unattended approval policy.
    /// Old peers can close on an unknown verb. Never revive or replay here.
    pub async fn query_task_statuses(
        path: &Path,
        session_ids: &[SessionId],
    ) -> Result<Vec<(SessionId, UiTaskStatus)>, ClientError> {
        if !valid_status_ids(session_ids) {
            return Err(ClientError::Rejected("invalid task status batch".into()));
        }
        #[cfg(unix)]
        let endpoint = Endpoint::Unix(path.to_path_buf());
        #[cfg(windows)]
        let endpoint = Endpoint::Windows(path.to_path_buf());
        let request = WireRequest::TaskStatuses {
            session_ids: session_ids.to_vec(),
        };
        let reply = tokio::time::timeout(
            STATUS_READ_TIMEOUT,
            request_endpoint_inner(&endpoint, request),
        )
        .await
        .map_err(|_| ClientError::Runtime("task status lookup timed out".into()))?
        .map_err(|error| {
            tracing::debug!(%error, "local task status lookup unavailable");
            ClientError::Runtime("task status lookup unavailable".into())
        })?;
        match reply {
            WireResponse::TaskStatuses(rows) => {
                let mut expected: std::collections::HashSet<_> = session_ids.iter().collect();
                if rows.iter().any(|(id, _)| !expected.remove(id)) {
                    return Err(ClientError::Runtime("invalid task status response".into()));
                }
                Ok(rows)
            }
            WireResponse::Error(error) => Err(error.into_client_error()),
            _ => Err(ClientError::Runtime(
                "unexpected task status response".into(),
            )),
        }
    }

    async fn request_endpoint(
        endpoint: &Endpoint,
        request: WireRequest,
    ) -> Result<WireResponse, TransportError> {
        static REQUESTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let operation = request.operation_name();
        let session = match &request {
            WireRequest::Snapshot { session_id } => Some(session_id.as_str().to_string()),
            _ => None,
        };
        let started = std::time::Instant::now();
        tracing::debug!(
            request_id,
            operation,
            session = session.as_deref().unwrap_or(""),
            "ipc request started"
        );
        let outcome = match request_timeout() {
            // No deadline configured: the operator has explicitly accepted an
            // unbounded wait, so nothing here invents one.
            None => request_endpoint_inner(endpoint, request).await,
            Some(timeout) => {
                match tokio::time::timeout(timeout, request_endpoint_inner(endpoint, request)).await
                {
                    Ok(result) => result,
                    Err(_) => {
                        let timeout_ms = timeout.as_millis() as u64;
                        tracing::warn!(
                            request_id,
                            operation,
                            session = session.as_deref().unwrap_or(""),
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            timeout_ms,
                            "ipc client read timed out before the runtime answered"
                        );
                        Err(TransportError::NoAnswer {
                            operation,
                            timeout_ms,
                        })
                    }
                }
            }
        };
        match &outcome {
            Ok(_) => tracing::debug!(
                request_id,
                operation,
                session = session.as_deref().unwrap_or(""),
                elapsed_ms = started.elapsed().as_millis() as u64,
                "ipc request answered"
            ),
            Err(TransportError::NoAnswer { .. }) => {}
            Err(error) => tracing::warn!(
                request_id,
                operation,
                session = session.as_deref().unwrap_or(""),
                elapsed_ms = started.elapsed().as_millis() as u64,
                %error,
                "ipc request failed"
            ),
        }
        outcome
    }

    async fn request_endpoint_inner(
        endpoint: &Endpoint,
        request: WireRequest,
    ) -> Result<WireResponse, TransportError> {
        let mut stream = connect_endpoint(endpoint).await?;
        exchange_request(&mut stream, request).await
    }

    async fn exchange_request<S: AsyncRead + AsyncWrite + Unpin>(
        stream: &mut S,
        request: WireRequest,
    ) -> Result<WireResponse, TransportError> {
        write_frame(stream, &ProtocolEnvelope::wrap(request)).await?;
        read_response_frame(stream).await
    }

    async fn bounded_retirement_rpc<T>(
        operation: &'static str,
        rpc: impl Future<Output = Result<T, ClientError>>,
    ) -> Result<T, ClientError> {
        let Some(timeout) = request_timeout() else {
            return rpc.await;
        };
        tokio::time::timeout(timeout, rpc).await.map_err(|_| {
            transport_client_error(TransportError::NoAnswer {
                operation,
                timeout_ms: timeout.as_millis() as u64,
            })
        })?
    }

    fn decode_retirement_response(
        response: Result<WireResponse, TransportError>,
    ) -> Result<RetireDecision, ClientError> {
        match response {
            Ok(WireResponse::RetireDecision(decision)) => Ok(decision),
            Ok(WireResponse::Error(error)) => Err(error.into_client_error()),
            Ok(response) => Err(unexpected_response(response)),
            // A peer unable to decode the request can close without a reply.
            Err(
                TransportError::PeerClosed | TransportError::Json(_) | TransportError::Protocol(_),
            ) => Ok(RetireDecision::Unsupported),
            Err(error) => Err(transport_client_error(error)),
        }
    }

    /// Read one response frame, preserving the difference between "the peer
    /// answered nothing at all" and "the peer started to answer and stopped".
    ///
    /// [`read_frame`] cannot express it: an EOF before the header and an EOF in
    /// the middle of the payload both surface as `UnexpectedEof`. The first is
    /// what a runtime that could not decode the request does; the second means
    /// a reply was lost, which says nothing about whether the request ran.
    async fn read_response_frame<S: AsyncRead + Unpin>(
        stream: &mut S,
    ) -> Result<WireResponse, TransportError> {
        let mut header = [0u8; 4];
        let mut filled = 0;
        while filled < 4 {
            let read = stream.read(&mut header[filled..]).await?;
            if read == 0 {
                if filled == 0 {
                    return Err(TransportError::PeerClosed);
                }
                return Err(TransportError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the local runtime closed the connection mid-frame",
                )));
            }
            filled += read;
        }
        let length = u32::from_be_bytes(header) as usize;
        if length > MAX_FRAME_BYTES {
            return Err(TransportError::FrameTooLarge {
                max_bytes: MAX_FRAME_BYTES,
                actual_bytes: length,
            });
        }
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await?;
        let envelope: ProtocolEnvelope<WireResponse> = serde_json::from_slice(&bytes)?;
        envelope.into_body().map_err(Into::into)
    }

    /// The `Subscribe` handshake, bounded the same way a request is. The event
    /// STREAM that follows it is long-lived and is deliberately not bounded:
    /// an idle session has nothing to say, and that is not a fault.
    async fn open_subscription_deadline(
        endpoint: &Endpoint,
        session_id: Option<SessionId>,
        client_kind: ClientKind,
    ) -> Result<ClientStream, TransportError> {
        match request_timeout() {
            None => open_subscription(endpoint, session_id, client_kind).await,
            Some(timeout) => match tokio::time::timeout(
                timeout,
                open_subscription(endpoint, session_id, client_kind),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(TransportError::NoAnswer {
                    operation: "subscribe",
                    timeout_ms: timeout.as_millis() as u64,
                }),
            },
        }
    }

    async fn open_subscription(
        endpoint: &Endpoint,
        session_id: Option<SessionId>,
        client_kind: ClientKind,
    ) -> Result<ClientStream, TransportError> {
        let mut stream = connect_endpoint(endpoint).await?;
        write_frame(
            &mut stream,
            &ProtocolEnvelope::wrap(WireRequest::Subscribe {
                session_id,
                client_kind,
            }),
        )
        .await?;
        match read_frame::<WireResponse>(&mut stream).await?.into_body()? {
            WireResponse::Ack => Ok(stream),
            WireResponse::Error(error) => Err(TransportError::Unavailable(error.message)),
            response => Err(TransportError::Unavailable(format!(
                "unexpected subscription response: {response:?}"
            ))),
        }
    }

    /// The runtime identity behind an endpoint, or `None` when it cannot be
    /// established.
    ///
    /// A reconnect compares the pid against the identity observed on the same
    /// stream before the break: equality proves the runtime process never
    /// died, a difference proves it did. The durable RuntimeId cannot answer
    /// this — it survives restarts by design. The build is carried so the
    /// presentation layer can tell whether the client is still served by the
    /// generation it was built from.
    async fn runtime_identity(
        endpoint: &Endpoint,
    ) -> Option<(u32, leveler_client_protocol::BuildIdentity)> {
        let query = async {
            match request_endpoint(endpoint, WireRequest::RuntimeInfo).await {
                Ok(WireResponse::RuntimeInfo(info)) => Some((info.pid, info.build)),
                _ => None,
            }
        };
        match request_timeout() {
            None => query.await,
            Some(timeout) => tokio::time::timeout(timeout, query).await.ok().flatten(),
        }
    }

    /// Whether `build` is a KNOWN identity that differs from this process's
    /// own. An unknown build proves nothing and is not treated as foreign, so
    /// an older daemon that cannot report an identity keeps its old behaviour.
    fn build_is_foreign(build: &leveler_client_protocol::BuildIdentity) -> bool {
        let expected = leveler_client_protocol::BuildIdentity::current();
        expected.is_known() && build.is_known() && !expected.matches(build)
    }

    /// Pacing for an event-stream reattach that keeps failing for the SAME
    /// reason.
    ///
    /// A fixed 200ms retry turns one stable conflict into a log flood — the
    /// 2026-10-09 logs are 137 "revival failed" lines in 6.7 minutes — and
    /// keeps asking the runtime host to perform a replacement that cannot
    /// succeed. The interval doubles only while the failure signature is
    /// identical. A different error, a different observed build, or a
    /// successful subscribe resets it, so a genuinely new situation is still
    /// acted on immediately.
    pub(crate) struct RetryPace {
        signature: Option<String>,
        delay: Duration,
        attempts: u32,
        initial: Duration,
        max: Duration,
    }

    impl RetryPace {
        pub(crate) fn new(initial: Duration, max: Duration) -> Self {
            Self {
                signature: None,
                delay: initial,
                attempts: 0,
                initial,
                max,
            }
        }

        /// The interval to wait before the next attempt. `signature` must
        /// describe the failure in a form that is stable across repeats of the
        /// same condition; anything that varies per attempt would defeat the
        /// pacing.
        pub(crate) fn next(&mut self, signature: String) -> Duration {
            if self.signature.as_deref() == Some(signature.as_str()) {
                self.attempts = self.attempts.saturating_add(1);
                self.delay = (self.delay * 2).min(self.max);
            } else {
                self.signature = Some(signature);
                self.delay = self.initial;
                self.attempts = 1;
            }
            self.delay
        }

        pub(crate) fn reset(&mut self) {
            self.signature = None;
            self.delay = self.initial;
            self.attempts = 0;
        }
    }

    /// Bounds for one subscription's reattach sequence.
    ///
    /// Retrying is a bounded repair, not a permanent condition: after
    /// `max_attempts` consecutive identical failures the link states
    /// `Unavailable` once and falls back to a sparse health probe. A
    /// transport-level failure that cannot change on its own (an incompatible
    /// protocol or a pinned build conflict) skips the attempts and states
    /// `Incompatible` immediately.
    #[derive(Debug, Clone)]
    pub(crate) struct ReconnectPolicy {
        pub(crate) initial: Duration,
        pub(crate) max: Duration,
        pub(crate) max_attempts: u32,
        /// How often a terminal link is re-probed. This is not a retry loop:
        /// it is how a link recovers when a person replaces or restarts the
        /// runtime, without a timer storm in the meantime.
        pub(crate) passive_interval: Duration,
    }

    impl Default for ReconnectPolicy {
        fn default() -> Self {
            Self {
                initial: Duration::from_millis(200),
                max: Duration::from_secs(5),
                max_attempts: 8,
                passive_interval: Duration::from_secs(30),
            }
        }
    }

    /// Whether a build difference is a reason to refuse an attach.
    ///
    /// A host that has proven it can drive this protocol may set the client's
    /// policy to adopt a compatible runtime regardless of the commit it was
    /// built from (the Desktop does this: an upgraded runtime must not strand
    /// the app that is already open). The default stays strict: a terminal
    /// that is not this build is reported, not silently driven.
    fn strict_build_identity(allow_compatible_builds: &std::sync::atomic::AtomicBool) -> bool {
        !allow_compatible_builds.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The terminal failure a transport error proves on its own, if any.
    ///
    /// A protocol-major mismatch cannot be fixed by reconnecting: the peer
    /// will answer with the same major every time. It is stated once and the
    /// link falls back to a sparse probe until a person replaces it.
    fn protocol_link_failure(error: &TransportError) -> Option<RuntimeLinkFailure> {
        match error {
            TransportError::Protocol(
                leveler_client_protocol::ProtocolError::IncompatibleMajor { got, ours: _ },
            ) => Some(RuntimeLinkFailure {
                kind: RuntimeLinkFailureKind::ProtocolIncompatible,
                detail: error.to_string(),
                expected_build: Some(leveler_client_protocol::BuildIdentity::current()),
                observed_build: None,
                observed_protocol: Some(leveler_client_protocol::ProtocolVersion {
                    major: *got,
                    minor: 0,
                }),
            }),
            _ => None,
        }
    }

    fn link_failure(
        kind: RuntimeLinkFailureKind,
        detail: String,
        observed_build: Option<leveler_client_protocol::BuildIdentity>,
    ) -> RuntimeLinkFailure {
        RuntimeLinkFailure {
            kind,
            detail,
            expected_build: Some(leveler_client_protocol::BuildIdentity::current()),
            observed_build,
            observed_protocol: None,
        }
    }

    /// Whether an attempt deserves a warning line.
    ///
    /// A stable failure that keeps repeating must not print the same warning
    /// forever; the first attempt, a changed signature and every tenth repeat
    /// are enough to keep the state observable without flooding the log.
    pub(crate) fn warn_on_attempt(attempt: u32, signature_changed: bool) -> bool {
        signature_changed || attempt == 1 || attempt.is_multiple_of(10)
    }

    /// Open a session's first event stream, bounded like every later reattach.
    ///
    /// A runtime that has not finished starting is retried briefly. A stable
    /// failure (a protocol-major mismatch) is stated once and the task falls
    /// back to a sparse probe, so a session that cannot attach never becomes a
    /// 200ms busy loop.
    async fn open_initial_subscription(
        endpoint: &Endpoint,
        session_id: &SessionId,
        events: &broadcast::Sender<RuntimeEvent>,
        shutdown: &CancellationToken,
        client_kind: ClientKind,
        reviver: &Arc<std::sync::OnceLock<Arc<dyn RuntimeReviver>>>,
        policy: &ReconnectPolicy,
    ) -> Option<ClientStream> {
        let mut pace = RetryPace::new(policy.initial, policy.max);
        let mut terminal: Option<RuntimeLinkFailure> = None;
        let mut first_failure = None;
        let mut last_signature: Option<String> = None;
        // Total failures in THIS attach sequence. Kept separate from the
        // per-signature attempt count: a crash loop whose error text changes
        // every time must still reach the policy boundary instead of retrying
        // at the initial delay forever.
        let mut consecutive_failures: u32 = 0;
        loop {
            if shutdown.is_cancelled() {
                return None;
            }
            if let Some(_failure) = terminal.clone() {
                tokio::select! {
                    _ = shutdown.cancelled() => return None,
                    _ = tokio::time::sleep(policy.passive_interval) => {}
                }
                match runtime_identity(endpoint).await {
                    Some(_) => match open_subscription_deadline(
                        endpoint,
                        Some(session_id.clone()),
                        client_kind,
                    )
                    .await
                    {
                        Ok(stream) => return Some(stream),
                        Err(error) => {
                            if let Some(next) = protocol_link_failure(&error)
                                && terminal.as_ref().map(|failure| &failure.kind)
                                    != Some(&next.kind)
                            {
                                let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                                    link: RuntimeLinkState::Incompatible {
                                        failure: next.clone(),
                                    },
                                });
                                terminal = Some(next);
                            }
                            continue;
                        }
                    },
                    None => {
                        if let Some(reviver) = reviver.get() {
                            let _ = reviver.revive().await;
                        }
                        continue;
                    }
                }
            }
            match open_subscription_deadline(endpoint, Some(session_id.clone()), client_kind).await
            {
                Ok(stream) => return Some(stream),
                Err(error) => {
                    if let Some(failure) = protocol_link_failure(&error) {
                        tracing::warn!(
                            session = Some(session_id.as_str()),
                            observed_protocol = ?failure.observed_protocol,
                            "local runtime session attach is protocol-incompatible; retrying stops"
                        );
                        let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                            link: RuntimeLinkState::Incompatible {
                                failure: failure.clone(),
                            },
                        });
                        terminal = Some(failure);
                        first_failure = None;
                        continue;
                    }
                    let signature = format!("not-subscribed:{error}");
                    let signal = first_failure.get_or_insert_with(std::time::Instant::now);
                    let changed = last_signature.as_deref() != Some(signature.as_str());
                    last_signature = Some(signature.clone());
                    let delay = pace.next(signature.clone());
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    let attempt = consecutive_failures;
                    let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                        link: RuntimeLinkState::Reconnecting {
                            attempt,
                            retry_in_ms: delay.as_millis() as u64,
                            max_attempts: Some(policy.max_attempts),
                        },
                    });
                    if consecutive_failures >= policy.max_attempts {
                        let failure = link_failure(
                            RuntimeLinkFailureKind::AttemptsExhausted,
                            format!(
                                "session attach attempts exhausted after {}s: {signature}",
                                signal.elapsed().as_secs()
                            ),
                            reviver.get().and_then(|reviver| reviver.observed_build()),
                        );
                        tracing::warn!(
                            session = Some(session_id.as_str()),
                            attempts = attempt,
                            elapsed_secs = signal.elapsed().as_secs(),
                            failure = %signature,
                            "local runtime session attach reached its policy boundary"
                        );
                        let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                            link: RuntimeLinkState::Unavailable {
                                failure: failure.clone(),
                            },
                        });
                        terminal = Some(failure);
                        first_failure = None;
                        continue;
                    }
                    if warn_on_attempt(attempt, changed) {
                        tracing::warn!(
                            session = Some(session_id.as_str()),
                            attempt,
                            next_delay_ms = delay.as_millis() as u64,
                            failure = %signature,
                            "local runtime session attach failed; backing off"
                        );
                    } else {
                        tracing::debug!(
                            session = Some(session_id.as_str()),
                            attempt,
                            next_delay_ms = delay.as_millis() as u64,
                            failure = %signature,
                            "local runtime session attach failed; backing off"
                        );
                    }
                    tokio::select! {
                        _ = shutdown.cancelled() => return None,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }

    async fn subscription_loop(
        endpoint: Endpoint,
        mut stream: ClientStream,
        events: broadcast::Sender<RuntimeEvent>,
        session_id: Option<SessionId>,
        shutdown: CancellationToken,
        client_kind: ClientKind,
        reviver: Arc<std::sync::OnceLock<Arc<dyn RuntimeReviver>>>,
        policy: Arc<ReconnectPolicy>,
        allow_compatible_builds: Arc<std::sync::atomic::AtomicBool>,
    ) {
        // Captured while this stream is known to be served, before any break:
        // it is the only fact that separates a runtime restart from a benign
        // stream reset.
        let mut live = runtime_identity(&endpoint).await;
        // Pacing belongs to THIS stream's reattach sequence: a fresh
        // subscription starts at the initial interval again.
        let mut pace = RetryPace::new(policy.initial, policy.max);
        // The first observation is not a reconnect: it only tells the client
        // which build serves it. A known-different build is the version
        // mismatch presentation state; unknown is not a change.
        if let Some((_, build)) = &live {
            let _ = events.send(RuntimeEvent::RuntimeBuildObserved {
                runtime_build: build.clone(),
            });
        }
        loop {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => return,
                    response = read_frame::<WireResponse>(&mut stream) => match response {
                        Ok(envelope) => match envelope.into_body() {
                            Ok(WireResponse::Event(event)) => { let _ = events.send(event); }
                            Ok(WireResponse::Error(error)) => {
                                let _ = events.send(RuntimeEvent::Notification {
                                    level: leveler_client_protocol::NotificationLevel::Error,
                                    message: error.message,
                                });
                            }
                            Ok(_) => {}
                            Err(error) => tracing::warn!(%error, "local event protocol mismatch"),
                        },
                        // The reason a stream ended is the only evidence that
                        // separates a runtime restart from a stream reset; it
                        // must not be discarded.
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                session = session_id.as_ref().map(SessionId::as_str),
                                "local runtime event stream broke; reconnecting"
                            );
                            break;
                        }
                    }
                }
            }

            // `Some` once the current sequence proved that retrying cannot
            // help. The link then states that fact once and re-probes at a
            // sparse cadence instead of rebuilding the same failed attempt
            // every few seconds.
            let mut terminal: Option<RuntimeLinkFailure> = None;
            let mut first_failure = None;
            let mut last_signature: Option<String> = None;
            // Total failures in THIS reattach sequence (see
            // `open_initial_subscription`): changing error wording must not
            // reset the policy boundary.
            let mut consecutive_failures: u32 = 0;
            'reattach: while !shutdown.is_cancelled() {
                // A terminal link is not retried. It is re-probed: when a
                // person replaces or restarts the runtime, the next probe
                // either sees a different identity or a failed one, and only
                // a successful subscribe produces a Ready/reconnected fact.
                if let Some(failure) = terminal.clone() {
                    tokio::select! {
                        _ = shutdown.cancelled() => return,
                        _ = tokio::time::sleep(policy.passive_interval) => {}
                    }
                    match runtime_identity(&endpoint).await {
                        Some((_, build)) => {
                            if strict_build_identity(&allow_compatible_builds)
                                && build_is_foreign(&build)
                            {
                                // Still a build this client refuses. Report
                                // the observation only when it changes.
                                if failure.observed_build.as_ref() != Some(&build) {
                                    let _ = events.send(RuntimeEvent::RuntimeBuildObserved {
                                        runtime_build: build.clone(),
                                    });
                                    let failure = link_failure(
                                        RuntimeLinkFailureKind::BuildMismatch,
                                        format!(
                                            "the runtime serving this endpoint is a different build: {}",
                                            build.diagnostic()
                                        ),
                                        Some(build),
                                    );
                                    let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                                        link: RuntimeLinkState::Incompatible {
                                            failure: failure.clone(),
                                        },
                                    });
                                    terminal = Some(failure);
                                }
                                continue 'reattach;
                            }
                            match open_subscription_deadline(
                                &endpoint,
                                session_id.clone(),
                                client_kind,
                            )
                            .await
                            {
                                Ok(new_stream) => {
                                    // Attach through the normal success path
                                    // below so the resync and the
                                    // RuntimeReconnected fact are identical
                                    // to any other reattach.
                                    stream = new_stream;
                                    pace.reset();
                                    let attached = runtime_identity(&endpoint).await;
                                    if let Some((_, build)) = &attached
                                        && strict_build_identity(&allow_compatible_builds)
                                        && build_is_foreign(build)
                                    {
                                        let _ = events.send(RuntimeEvent::RuntimeBuildObserved {
                                            runtime_build: build.clone(),
                                        });
                                        continue 'reattach;
                                    }
                                    if let Some((_, build)) = &attached {
                                        let _ = events.send(RuntimeEvent::RuntimeBuildObserved {
                                            runtime_build: build.clone(),
                                        });
                                    }
                                    pace.reset();
                                    let runtime_build = attached
                                        .as_ref()
                                        .map(|(_, build)| build.clone())
                                        .unwrap_or_default();
                                    let runtime_restarted = match (&live, &attached) {
                                        (Some((before, _)), Some((after, _))) => {
                                            Some(before != after)
                                        }
                                        _ => None,
                                    };
                                    tracing::info!(
                                        session = session_id.as_ref().map(SessionId::as_str),
                                        before_pid = live.as_ref().map(|(pid, _)| *pid),
                                        after_pid = attached.as_ref().map(|(pid, _)| *pid),
                                        "local runtime event stream recovered from a terminal state"
                                    );
                                    if let Some(identity) = attached {
                                        live = Some(identity);
                                    }
                                    let _ = events.send(RuntimeEvent::RuntimeReconnected {
                                        runtime_build,
                                        runtime_restarted,
                                    });
                                    if let Some(session_id) = session_id.clone() {
                                        resync_session(
                                            &endpoint,
                                            session_id,
                                            events.clone(),
                                            &shutdown,
                                        )
                                        .await;
                                    }
                                    break 'reattach;
                                }
                                Err(error) => {
                                    // A changed terminal cause is reported;
                                    // repeats stay silent.
                                    if let Some(next) = protocol_link_failure(&error)
                                        && terminal.as_ref().map(|f| &f.kind) != Some(&next.kind)
                                    {
                                        let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                                            link: RuntimeLinkState::Incompatible {
                                                failure: next.clone(),
                                            },
                                        });
                                        terminal = Some(next);
                                    }
                                    continue 'reattach;
                                }
                            }
                        }
                        None => {
                            // Nothing listens. A sparse revive is the repair
                            // for an idle-evicted or crashed runtime; it is
                            // not a retry loop, and its own ensure path owns
                            // the startup bounds.
                            if let Some(reviver) = reviver.get() {
                                let _ = reviver.revive().await;
                            }
                            continue 'reattach;
                        }
                    }
                }

                // Subscribing proves the endpoint ANSWERS, not that it is this
                // build. A strict client refuses to drive a live daemon of
                // another build; a host that has opted into compatible builds
                // (the Desktop) attaches and reports the difference instead.
                let opened = match open_subscription_deadline(
                    &endpoint,
                    session_id.clone(),
                    client_kind,
                )
                .await
                {
                    Ok(new_stream) => match runtime_identity(&endpoint).await {
                        Some((_, build))
                            if strict_build_identity(&allow_compatible_builds)
                                && build_is_foreign(&build) =>
                        {
                            let _ = events.send(RuntimeEvent::RuntimeBuildObserved {
                                runtime_build: build.clone(),
                            });
                            let failure = link_failure(
                                RuntimeLinkFailureKind::BuildMismatch,
                                format!(
                                    "the runtime serving this endpoint is a different build: {}",
                                    build.diagnostic()
                                ),
                                Some(build),
                            );
                            let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                                link: RuntimeLinkState::Incompatible {
                                    failure: failure.clone(),
                                },
                            });
                            tracing::warn!(
                                session = session_id.as_ref().map(SessionId::as_str),
                                expected = %leveler_client_protocol::BuildIdentity::current().diagnostic(),
                                observed = %failure
                                    .observed_build
                                    .as_ref()
                                    .map(|build| build.diagnostic())
                                    .unwrap_or_default(),
                                "local runtime build conflict is terminal; reconnects stop"
                            );
                            terminal = Some(failure);
                            continue 'reattach;
                        }
                        identity => Ok((new_stream, identity)),
                    },
                    Err(error) => Err(error),
                };
                match opened {
                    Ok((new_stream, reconnected)) => {
                        stream = new_stream;
                        // The stream is back: the next break is a new
                        // situation and must not inherit this one's delay.
                        pace.reset();
                        let runtime_build = reconnected
                            .as_ref()
                            .map(|(_, build)| build.clone())
                            .unwrap_or_default();
                        // `Some`: both sides of the break were observed and
                        // agree. `None`: nothing was proven — the runtime may
                        // or may not have been replaced.
                        let runtime_restarted = match (&live, &reconnected) {
                            (Some((before, _)), Some((after, _))) => Some(before != after),
                            _ => None,
                        };
                        tracing::info!(
                            session = session_id.as_ref().map(SessionId::as_str),
                            before_pid = live.as_ref().map(|(pid, _)| *pid),
                            after_pid = reconnected.as_ref().map(|(pid, _)| *pid),
                            "local runtime event stream reconnected"
                        );
                        if let Some(identity) = reconnected {
                            live = Some(identity);
                        }
                        // State what was observed: the stream is back, which
                        // build answers it, and whether the process changed.
                        // Whether that cost any in-progress work is not
                        // knowable here — the client's turn state owns it, so
                        // the presentation layer decides what the user hears.
                        // Sent BEFORE the snapshot, which replaces the client's
                        // view of the session.
                        let _ = events.send(RuntimeEvent::RuntimeReconnected {
                            runtime_build,
                            runtime_restarted,
                        });
                        if let Some(session_id) = session_id.clone() {
                            resync_session(&endpoint, session_id, events.clone(), &shutdown).await;
                        }
                        break 'reattach;
                    }
                    // A timeout means nobody ANSWERED. Reviving would start a
                    // second daemon against one that is merely slow, so the
                    // endpoint gets another attempt, not a competitor — the
                    // same distinction `request` makes.
                    Err(error) => {
                        let mut revive_terminal = None;
                        let signature = if matches!(error, TransportError::NoAnswer { .. }) {
                            format!("no-answer:{error}")
                        } else if let Some(reviver) = reviver.get() {
                            match reviver.revive().await {
                                Ok(()) => format!("not-subscribed:{error}"),
                                Err(revive_error) => {
                                    // A refusal can be based on a real
                                    // observation of the runtime that
                                    // answered (a different build). Report
                                    // that fact even though the attach stays
                                    // refused; otherwise the client knows
                                    // something is wrong and tells the user
                                    // nothing.
                                    if let Some(runtime_build) = reviver.observed_build() {
                                        let _ = events.send(RuntimeEvent::RuntimeBuildObserved {
                                            runtime_build,
                                        });
                                    }
                                    revive_terminal = reviver.terminal_failure();
                                    format!("revive:{revive_error}")
                                }
                            }
                        } else {
                            format!("not-subscribed:{error}")
                        };
                        // A cause that retrying cannot change is stated once
                        // and stops the sequence. The reviver's classification
                        // is preferred because it observed the endpoint; a
                        // protocol error is terminal even without a reviver.
                        if let Some(failure) =
                            revive_terminal.or_else(|| protocol_link_failure(&error))
                        {
                            let state = match failure.kind {
                                RuntimeLinkFailureKind::BuildMismatch
                                | RuntimeLinkFailureKind::ProtocolIncompatible => {
                                    RuntimeLinkState::Incompatible {
                                        failure: failure.clone(),
                                    }
                                }
                                _ => RuntimeLinkState::Unavailable {
                                    failure: failure.clone(),
                                },
                            };
                            tracing::warn!(
                                session = session_id.as_ref().map(SessionId::as_str),
                                kind = ?failure.kind,
                                detail = %failure.detail,
                                "local runtime link is terminal; retrying stops until the runtime changes"
                            );
                            let _ = events.send(RuntimeEvent::RuntimeLinkChanged { link: state });
                            terminal = Some(failure);
                            first_failure = None;
                            continue 'reattach;
                        }
                        let signal = first_failure.get_or_insert_with(std::time::Instant::now);
                        let changed = last_signature.as_deref() != Some(signature.as_str());
                        last_signature = Some(signature.clone());
                        let delay = pace.next(signature.clone());
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        let attempt = consecutive_failures;
                        let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                            link: RuntimeLinkState::Reconnecting {
                                attempt,
                                retry_in_ms: delay.as_millis() as u64,
                                max_attempts: Some(policy.max_attempts),
                            },
                        });
                        if consecutive_failures >= policy.max_attempts {
                            let failure = link_failure(
                                RuntimeLinkFailureKind::AttemptsExhausted,
                                format!(
                                    "reconnect attempts exhausted after {}s: {signature}",
                                    signal.elapsed().as_secs()
                                ),
                                reviver.get().and_then(|reviver| reviver.observed_build()),
                            );
                            tracing::warn!(
                                session = session_id.as_ref().map(SessionId::as_str),
                                attempts = attempt,
                                elapsed_secs = signal.elapsed().as_secs(),
                                failure = %signature,
                                "local runtime reconnect policy boundary reached; link is unavailable"
                            );
                            let _ = events.send(RuntimeEvent::RuntimeLinkChanged {
                                link: RuntimeLinkState::Unavailable {
                                    failure: failure.clone(),
                                },
                            });
                            terminal = Some(failure);
                            first_failure = None;
                            continue 'reattach;
                        }
                        if warn_on_attempt(attempt, changed) {
                            tracing::warn!(
                                session = session_id.as_ref().map(SessionId::as_str),
                                attempt,
                                next_delay_ms = delay.as_millis() as u64,
                                failure = %signature,
                                "local runtime reattach failed; backing off"
                            );
                        } else {
                            tracing::debug!(
                                session = session_id.as_ref().map(SessionId::as_str),
                                attempt,
                                next_delay_ms = delay.as_millis() as u64,
                                failure = %signature,
                                "local runtime reattach failed; backing off"
                            );
                        }
                        tokio::select! {
                            _ = shutdown.cancelled() => return,
                            _ = tokio::time::sleep(delay) => {}
                        }
                    }
                }
            }
        }
    }

    /// Re-read the selected session after a reconnect. A failure is reported
    /// as a fact (the view may be pre-break state), never as success. A
    /// read-only snapshot that missed the liveness bound is retried with
    /// bounded backoff while the runtime answers again; the server may simply
    /// be busy, and the client must converge on its own when it recovers.
    async fn resync_session(
        endpoint: &Endpoint,
        session_id: SessionId,
        events: broadcast::Sender<RuntimeEvent>,
        shutdown: &CancellationToken,
    ) {
        if matches!(
            session_id.as_str(),
            leveler_client_protocol::mindspace::WORKSPACE_CHANNEL
                | leveler_client_protocol::bot::WORKSPACE_CHANNEL
        ) {
            return;
        }
        let mut delay = Duration::from_millis(250);
        let mut timeout_reported = false;
        loop {
            let resync = request_endpoint(
                endpoint,
                WireRequest::Snapshot {
                    session_id: session_id.clone(),
                },
            )
            .await;
            match resync {
                Ok(WireResponse::Snapshot(snapshot)) => {
                    let _ = events.send(RuntimeEvent::SessionOpened { session: snapshot });
                    return;
                }
                // The client is now watching a session whose state it could
                // not re-read. Staying silent would present pre-break state
                // as current.
                Ok(WireResponse::Error(error)) => {
                    let _ = events.send(RuntimeEvent::SessionResyncFailed {
                        error: error.message,
                        retryable: false,
                    });
                    return;
                }
                Ok(response) => {
                    let _ = events.send(RuntimeEvent::SessionResyncFailed {
                        error: format!("unexpected response: {response:?}"),
                        retryable: false,
                    });
                    return;
                }
                Err(error @ TransportError::NoAnswer { .. }) => {
                    if !timeout_reported {
                        let _ = events.send(RuntimeEvent::SessionResyncFailed {
                            error: error.to_string(),
                            retryable: true,
                        });
                        timeout_reported = true;
                    }
                    tracing::warn!(
                        session = session_id.as_str(),
                        %error,
                        next_delay_ms = delay.as_millis() as u64,
                        "session resync snapshot timed out; retrying the read-only read"
                    );
                    tokio::select! {
                        _ = shutdown.cancelled() => return,
                        _ = tokio::time::sleep(delay) => {}
                    }
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
                Err(error) => {
                    let _ = events.send(RuntimeEvent::SessionResyncFailed {
                        error: error.to_string(),
                        retryable: false,
                    });
                    return;
                }
            }
        }
    }

    fn unexpected_response(response: WireResponse) -> ClientError {
        ClientError::Runtime(format!("unexpected local runtime response: {response:?}"))
    }

    /// A request that did not come back with a response carries no runtime
    /// answer — whatever the first bytes did on the other side is unknown.
    fn transport_client_error(error: TransportError) -> ClientError {
        ClientError::OutcomeUnknown(error.to_string())
    }

    // ---- Loopback TCP daemon with bearer-token auth ----------------------

    /// Constant-time equality for the bearer token. Length is compared first —
    /// a token's *length* is not the secret (we mint fixed-length tokens); its
    /// *value* is, and equal-length values are compared with no early exit so a
    /// timing side channel cannot recover the token byte by byte.
    fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }

    /// Gate one TCP connection on the bearer token, then hand it to the shared
    /// connection handler. The client MUST send a `Handshake` frame first; a
    /// wrong or absent token gets a generic "authentication failed" (no token
    /// echo, no distinct code) and the connection is dropped without service.
    async fn serve_authenticated_tcp<S: AsyncRead + AsyncWrite + Unpin>(
        mut stream: S,
        token: &str,
        runtime: Arc<dyn LocalRuntimeService>,
        shutdown: CancellationToken,
        local_waiters: LocalWaiters,
    ) -> Result<(), TransportError> {
        let presented = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Ok(()),
            frame = read_frame::<Handshake>(&mut stream) => match frame {
                Ok(frame) => match frame.into_body() {
                    Ok(handshake) => handshake,
                    Err(error) => {
                        let _ = send_response(
                            &mut stream,
                            WireResponse::Error(WireError::message(error.to_string())),
                        )
                        .await;
                        return Err(error.into());
                    }
                },
                Err(error) => return Err(error),
            },
        };
        if !constant_time_eq(presented.token.as_bytes(), token.as_bytes()) {
            send_response(
                &mut stream,
                WireResponse::Error(WireError {
                    message: "authentication failed".to_string(),
                    session_id: None,
                    outcome_unknown: false,
                    unresolvable: false,
                    ownership_conflict: false,
                    recovery_required: false,
                    rejected: false,
                    credential_not_admitted: false,
                    code: None,
                    steer_conflict: None,
                }),
            )
            .await?;
            return Ok(());
        }
        send_response(&mut stream, WireResponse::Ack).await?;
        // A loopback TCP peer is authenticated by the bearer token but is never
        // trusted to grant AutoApprove — it is treated as Remote regardless of
        // the ClientKind it declares.
        handle_connection(
            stream,
            runtime,
            shutdown,
            local_waiters,
            /*transport_trusted*/ false,
        )
        .await
    }

    /// A loopback TCP runtime server. Every connection presents a shared bearer
    /// token before any request is served; only loopback peers are accepted.
    pub struct TcpRuntimeServer {
        listener: TcpListener,
        runtime: Arc<dyn LocalRuntimeService>,
        token: Arc<str>,
        local_waiters: LocalWaiters,
    }

    impl TcpRuntimeServer {
        pub async fn bind(
            addr: SocketAddr,
            token: impl Into<String>,
            runtime: Arc<dyn LocalRuntimeService>,
        ) -> Result<Self, TransportError> {
            Self::bind_with_waiters(addr, token, runtime, LocalWaiters::new()).await
        }

        /// [`Self::bind`] with a caller-owned client-presence counter. See
        /// [`LocalSocketServer::bind_with_waiters`].
        pub async fn bind_with_waiters(
            addr: SocketAddr,
            token: impl Into<String>,
            runtime: Arc<dyn LocalRuntimeService>,
            local_waiters: LocalWaiters,
        ) -> Result<Self, TransportError> {
            let token = token.into();
            if token.is_empty() {
                return Err(TransportError::Unavailable(
                    "refusing to start a TCP daemon with an empty token".to_string(),
                ));
            }
            let listener = TcpListener::bind(addr).await?;
            Ok(Self {
                listener,
                runtime,
                token: Arc::from(token),
                local_waiters,
            })
        }

        /// The actually-bound address (resolves an ephemeral `:0` port).
        pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
            Ok(self.listener.local_addr()?)
        }

        /// Live count of attached local interactive UIs. See
        /// [`LocalSocketServer::local_waiters`].
        pub fn local_waiters(&self) -> LocalWaiters {
            self.local_waiters.clone()
        }

        pub async fn serve(self, shutdown: CancellationToken) -> Result<(), TransportError> {
            let child_shutdown = shutdown.child_token();
            let mut tasks = tokio::task::JoinSet::new();
            let mut reap = connection_reaper();
            let result = loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break Ok(()),
                    _ = reap.tick() => reap_finished_connections(&mut tasks),
                    accepted = self.listener.accept() => {
                        let (stream, _peer) = match accepted {
                            Ok(peer) => peer,
                            Err(error) => break Err(error.into()),
                        };
                        // Loopback only: never serve a non-loopback peer even if
                        // the OS routed one here (defence in depth vs a misbind).
                        if !stream.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(false) {
                            continue;
                        }
                        let runtime = self.runtime.clone();
                        let token = self.token.clone();
                        let connection_shutdown = child_shutdown.clone();
                        let waiters = self.local_waiters.clone();
                        tasks.spawn(async move {
                            if let Err(error) =
                                serve_authenticated_tcp(
                                    stream,
                                    &token,
                                    runtime,
                                    connection_shutdown,
                                    waiters,
                                )
                                    .await
                            {
                                tracing::debug!(%error, "tcp daemon connection ended");
                            }
                        });
                        crate::transport::reap_finished_connections(&mut tasks);
                    }
                }
            };
            child_shutdown.cancel();
            while tasks.join_next().await.is_some() {}
            result
        }
    }

    /// One authenticated request over TCP (the TCP analogue of `request_path`):
    /// connect, present the token, then send the request and read one response.
    /// Crate-internal: it speaks the private wire protocol, so a public
    /// `TcpRuntimeClient` will wrap it rather than exposing `WireRequest`.
    /// Test-only for now — it is the connect-and-authenticate primitive that a
    /// production `TcpRuntimeClient` will reuse; un-gate it when that lands.
    #[cfg(test)]
    pub(crate) async fn tcp_request(
        addr: SocketAddr,
        token: &str,
        request: WireRequest,
    ) -> Result<WireResponse, TransportError> {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        write_frame(
            &mut stream,
            &ProtocolEnvelope::wrap(Handshake {
                token: token.to_string(),
            }),
        )
        .await?;
        match read_frame::<WireResponse>(&mut stream).await?.into_body()? {
            WireResponse::Ack => {}
            WireResponse::Error(error) => return Err(TransportError::Unavailable(error.message)),
            other => {
                return Err(TransportError::Unavailable(format!(
                    "unexpected handshake response: {other:?}"
                )));
            }
        }
        write_frame(&mut stream, &ProtocolEnvelope::wrap(request)).await?;
        read_frame::<WireResponse>(&mut stream)
            .await?
            .into_body()
            .map_err(Into::into)
    }
}

#[cfg(unix)]
pub use transport::access_token_is_published;
#[cfg(all(any(unix, windows), test))]
pub(crate) use transport::tcp_request;
#[cfg(any(unix, windows))]
pub use transport::{
    LocalSocketRuntimeClient, LocalSocketServer, RetirementTarget, TcpRuntimeServer,
    query_task_statuses,
};
#[cfg(unix)]
pub use transport::{
    legacy_local_waiter_count, legacy_request_shutdown_when_idle, legacy_runtime_info,
};

#[cfg(not(any(unix, windows)))]
mod unsupported {
    use tokio::sync::broadcast;

    use super::*;

    pub struct LocalSocketServer;

    impl LocalSocketServer {
        pub async fn bind(
            _path: impl AsRef<Path>,
            _runtime: Arc<dyn LocalRuntimeService>,
        ) -> Result<Self, TransportError> {
            Err(TransportError::Unavailable(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }

        pub async fn bind_with_waiters(
            path: impl AsRef<Path>,
            runtime: Arc<dyn LocalRuntimeService>,
            _local_waiters: LocalWaiters,
        ) -> Result<Self, TransportError> {
            Self::bind(path, runtime).await
        }

        pub fn path(&self) -> &Path {
            Path::new("")
        }

        pub async fn serve(self, _shutdown: CancellationToken) -> Result<(), TransportError> {
            Err(TransportError::Unavailable(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }

        pub async fn serve_until_shutdown(
            &mut self,
            _shutdown: CancellationToken,
        ) -> Result<(), TransportError> {
            Err(TransportError::Unavailable(
                "local runtime endpoints are not supported on this platform".to_string(),
            ))
        }
    }

    pub struct LocalSocketRuntimeClient;

    impl LocalSocketRuntimeClient {
        pub async fn connect(_path: impl AsRef<Path>) -> Result<Self, TransportError> {
            Err(TransportError::Unavailable(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }

        pub async fn connect_tcp(
            _addr: std::net::SocketAddr,
            _token: impl Into<String>,
        ) -> Result<Self, TransportError> {
            Err(TransportError::Unavailable(
                "the TCP daemon is not supported on this platform".to_string(),
            ))
        }

        pub async fn create_session(
            &self,
            _request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            Err(ClientError::Runtime(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }
    }

    #[async_trait]
    impl InteractiveRuntimeClient for LocalSocketRuntimeClient {
        async fn send(&self, _command: ClientCommand) -> Result<(), ClientError> {
            Err(ClientError::Runtime(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }

        fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
            let (_sender, receiver) = broadcast::channel(1);
            receiver
        }

        async fn snapshot(
            &self,
            _session_id: &SessionId,
        ) -> Result<UiSessionSnapshot, ClientError> {
            Err(ClientError::Runtime(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }
    }

    #[async_trait]
    impl LocalRuntimeService for LocalSocketRuntimeClient {
        async fn create_session(
            &self,
            request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            LocalSocketRuntimeClient::create_session(self, request).await
        }

        /// The Unix build asks the daemon, because a sidecar process cannot
        /// see this machine's terminals from inside its own. Here there is no
        /// daemon to ask, so this reports unavailable like every other method
        /// on this stub rather than inventing a count. Both callers already
        /// read the error correctly: remote approvals assume a person is
        /// watching, and project reattach treats the handle as dead.
        async fn local_waiter_count(&self) -> Result<usize, ClientError> {
            Err(ClientError::Runtime(
                "Unix sockets are not supported on this platform".to_string(),
            ))
        }
    }

    pub struct TcpRuntimeServer;

    impl TcpRuntimeServer {
        pub async fn bind(
            _addr: std::net::SocketAddr,
            _token: impl Into<String>,
            _runtime: Arc<dyn LocalRuntimeService>,
        ) -> Result<Self, TransportError> {
            Err(TransportError::Unavailable(
                "the TCP daemon is not supported on this platform".to_string(),
            ))
        }

        pub async fn bind_with_waiters(
            addr: std::net::SocketAddr,
            token: impl Into<String>,
            runtime: Arc<dyn LocalRuntimeService>,
            _local_waiters: LocalWaiters,
        ) -> Result<Self, TransportError> {
            Self::bind(addr, token, runtime).await
        }

        pub fn local_addr(&self) -> Result<std::net::SocketAddr, TransportError> {
            Err(TransportError::Unavailable(
                "the TCP daemon is not supported on this platform".to_string(),
            ))
        }

        pub async fn serve(self, _shutdown: CancellationToken) -> Result<(), TransportError> {
            Err(TransportError::Unavailable(
                "the TCP daemon is not supported on this platform".to_string(),
            ))
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub use unsupported::{LocalSocketRuntimeClient, LocalSocketServer, TcpRuntimeServer};

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Mutex;
    #[cfg(unix)]
    use std::time::Duration;

    use leveler_client_protocol::{ClientCommand, RuntimeEvent, SessionId, UiSessionSnapshot};
    use tokio::sync::broadcast;

    use super::*;

    /// Install the token a real client reads before connecting to a fake Unix
    /// daemon. The fake daemon still has to acknowledge the handshake.
    #[cfg(unix)]
    fn install_test_token(path: &Path) -> String {
        let token = "a".repeat(64);
        std::fs::write(path.with_extension("token"), &token).unwrap();
        token
    }

    /// A fresh `/tmp/leveler-<16 hex>` root: the real short-path convention,
    /// with a unique name so parallel tests never share a credential.
    #[cfg(unix)]
    struct ShortRoot(std::path::PathBuf);

    #[cfg(unix)]
    impl ShortRoot {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64;
            let unique = nanos ^ (std::process::id() as u64) ^ SEQ.fetch_add(1, Ordering::Relaxed);
            Self(std::path::PathBuf::from("/tmp").join(format!("leveler-{unique:016x}")))
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn socket(&self) -> PathBuf {
            self.0.join("repo.sock")
        }
    }

    #[cfg(unix)]
    impl Drop for ShortRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[cfg(unix)]
    async fn read_json_frame(stream: &mut tokio::net::UnixStream) -> serde_json::Value {
        use tokio::io::AsyncReadExt as _;
        let length = stream.read_u32().await.unwrap() as usize;
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[cfg(unix)]
    async fn write_json_frame(stream: &mut tokio::net::UnixStream, value: serde_json::Value) {
        use tokio::io::AsyncWriteExt as _;
        let bytes = serde_json::to_vec(&value).unwrap();
        stream.write_u32(bytes.len() as u32).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
    }

    #[cfg(unix)]
    async fn write_ack(stream: &mut tokio::net::UnixStream) {
        write_json_frame(
            stream,
            serde_json::json!({
                "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                "body": {"type": "ack"}
            }),
        )
        .await;
    }

    /// Read the handshake a current client sends, acknowledge it, and return
    /// the first real request. A legacy client that skips the handshake is read
    /// as its request directly, so these fake daemons keep their old wire shape.
    #[cfg(unix)]
    async fn read_request_after_handshake(
        stream: &mut tokio::net::UnixStream,
    ) -> serde_json::Value {
        let request = read_json_frame(stream).await;
        if request
            .get("body")
            .and_then(|body| body.get("token"))
            .is_some()
        {
            write_ack(stream).await;
            return read_json_frame(stream).await;
        }
        request
    }

    /// Connect as a current client to a real test server.
    #[cfg(unix)]
    async fn connect_authenticated(path: &Path) -> tokio::net::UnixStream {
        use tokio::io::AsyncReadExt as _;
        let token = std::fs::read_to_string(path.with_extension("token")).unwrap();
        let mut stream = tokio::net::UnixStream::connect(path).await.unwrap();
        write_json_frame(
            &mut stream,
            serde_json::json!({
                "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                "body": {"token": token}
            }),
        )
        .await;
        let length = stream.read_u32().await.unwrap() as usize;
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await.unwrap();
        let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(response["body"]["type"], "ack", "{response}");
        stream
    }

    /// The endpoint is only published after the credential that authenticates
    /// it exists. A client that could connect to a socket with no token read
    /// that as a runtime predating the token — a hard startup failure — so a
    /// runtime that cannot install its credential must not become connectable
    /// at all.
    ///
    /// The failure is deterministic: the writer's staging name is occupied by
    /// a directory, so the token cannot be installed. What matters is where
    /// the sequence stops, not why it failed.
    /// A cooperative retirement request has to be the legacy wire verb with
    /// the typed reason, acknowledged by the peer — not a local shortcut.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_legacy_retirement_request_is_the_typed_shutdown_command() {
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let serving = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_json_frame(&mut stream).await;
            assert_eq!(request["body"]["type"], "send");
            assert_eq!(request["body"]["body"]["type"], "shutdown_when_idle");
            assert_eq!(request["body"]["body"]["reason"], "build_mismatch");
            write_ack(&mut stream).await;
        });
        legacy_request_shutdown_when_idle(
            &path,
            leveler_client_protocol::RestartReason::BuildMismatch,
            Duration::from_secs(2),
            std::process::id(),
        )
        .await
        .unwrap();
        serving.await.unwrap();
    }

    /// A socket path proves nothing about the process listening on it. The
    /// request must never be written to a peer other than the verified pid,
    /// even when the path is the expected one: the caller's identity check is
    /// about a process, and a rebind between observation and request must not
    /// turn into a command sent to an unverified instance.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_retirement_request_is_never_written_to_a_different_peer() {
        use tokio::io::AsyncReadExt;
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let serving = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            // The refused request must close without a frame. A delivered
            // command would leave these four length bytes readable.
            let mut header = [0u8; 4];
            let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut header))
                .await
                .expect("the refused connection closes");
            assert_eq!(read.unwrap_or(0), 0, "no frame may reach a mismatched peer");
        });
        let error = legacy_request_shutdown_when_idle(
            &path,
            leveler_client_protocol::RestartReason::BuildMismatch,
            Duration::from_secs(2),
            // pid 1 is never this test process, so its peer credential cannot
            // match. Whether pid 1 exists is irrelevant: the kernel's answer
            // for this connection names the test process.
            1,
        )
        .await
        .expect_err("a mismatched peer identity must refuse the request");
        assert!(
            error.to_string().contains("peer") || error.to_string().contains("pid"),
            "{error}"
        );
        serving.await.unwrap();
    }

    /// A peer that answers an error did NOT accept retirement; the caller must
    /// see a failure, never a silent success.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_legacy_retirement_request_is_an_error() {
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let serving = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = read_json_frame(&mut stream).await;
            write_json_frame(
                &mut stream,
                serde_json::json!({
                    "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                    "body": {"type": "error", "body": {"message": "not supported"}}
                }),
            )
            .await;
        });
        let error = legacy_request_shutdown_when_idle(
            &path,
            leveler_client_protocol::RestartReason::BuildMismatch,
            Duration::from_secs(2),
            std::process::id(),
        )
        .await
        .expect_err("an error reply is a refusal");
        assert!(error.to_string().contains("not supported"), "{error}");
        serving.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_access_token_publication_never_publishes_the_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publication.sock");
        let staging = path.with_extension(format!("token.{}.tmp", std::process::id()));
        std::fs::create_dir(&staging).unwrap();

        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());
        let result =
            LocalSocketServer::bind_with_waiters(&path, runtime, LocalWaiters::new()).await;

        assert!(
            result.is_err(),
            "a runtime that cannot install its credential must not start"
        );
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "the endpoint became connectable before its credential was installed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_short_socket_root_that_is_not_private_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        let root = ShortRoot::new();
        std::fs::create_dir(root.path()).unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        let path = root.socket();
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());

        let error = LocalSocketServer::bind(&path, runtime)
            .await
            .err()
            .expect("a shared /tmp root is only trusted when it is owner-only");
        assert!(
            matches!(error, TransportError::Unavailable(_)),
            "the refusal is a security error, not a busy endpoint: {error}"
        );
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "no endpoint may be published inside an untrusted root"
        );
        assert!(
            std::fs::symlink_metadata(path.with_extension("token")).is_err(),
            "no credential may be written inside an untrusted root"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_short_socket_root_cannot_redirect_the_endpoint() {
        let root = ShortRoot::new();
        let target = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(target.path(), root.path()).unwrap();
        let path = root.socket();
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());

        let error = LocalSocketServer::bind(&path, runtime)
            .await
            .err()
            .expect("a symlinked short root must not be followed");
        assert!(matches!(error, TransportError::Unavailable(_)), "{error}");
        assert!(
            std::fs::symlink_metadata(target.path().join("repo.token")).is_err(),
            "the access token must not escape through the link"
        );
        assert!(
            std::fs::symlink_metadata(target.path().join("repo.sock")).is_err(),
            "the endpoint must not be published outside the short root"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_short_socket_root_is_private() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let root = ShortRoot::new();
        let path = root.socket();
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());
        let _server = LocalSocketServer::bind(&path, runtime).await.unwrap();

        assert_eq!(
            std::fs::metadata(root.path()).unwrap().permissions().mode() & 0o777,
            0o700,
            "the fallback root holds the token and must be owner-only"
        );
        assert_eq!(
            std::fs::metadata(root.path()).unwrap().uid(),
            nix::unistd::geteuid().as_raw(),
            "the fallback root belongs to the running user"
        );
        assert_eq!(
            std::fs::metadata(path.with_extension("token"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            path.exists(),
            "the endpoint is published in the private root"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_existing_private_short_socket_root_is_reused() {
        use std::os::unix::fs::PermissionsExt;

        let root = ShortRoot::new();
        std::fs::create_dir(root.path()).unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.socket();
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());

        let _server = LocalSocketServer::bind(&path, runtime)
            .await
            .expect("a previous runtime's private root is reusable");
        assert_eq!(
            std::fs::metadata(path.with_extension("token"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    /// A caller-supplied `--socket` directory is not the shared fallback root;
    /// the transport must not chmod it even when it is broader than 0700.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_caller_supplied_socket_directory_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = shared.join("repo.sock");
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());

        let _server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        assert_eq!(
            std::fs::metadata(&shared).unwrap().permissions().mode() & 0o777,
            0o755,
            "an operator-chosen directory is not silently tightened"
        );
    }

    /// The token is the identity gate, but its directory is part of the trust
    /// boundary: a credential published in a group/other-accessible short root
    /// could have been planted by another local user.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_client_refuses_a_credential_published_in_an_untrusted_short_root() {
        use std::os::unix::fs::PermissionsExt;

        let root = ShortRoot::new();
        std::fs::create_dir(root.path()).unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        let path = root.socket();
        std::fs::write(path.with_extension("token"), "c".repeat(64)).unwrap();
        std::fs::set_permissions(
            path.with_extension("token"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        let error = super::access_token_is_published(&path)
            .expect_err("a credential in an untrusted root is not an identity");
        assert!(
            matches!(error, TransportError::Unavailable(_)),
            "the client names the trust failure instead of reading the token: {error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_connected_peer_awaiting_its_request_does_not_block_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let server = LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));
        // The handshake acknowledgement proves this peer has been accepted.
        // Keep its socket open while the daemon waits for the request frame.
        let _peer = connect_authenticated(&path).await;
        shutdown.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .expect("a peer that sent no request cannot hold the endpoint open")
            .unwrap()
            .unwrap();
        assert!(!path.exists());
        LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .expect("the previous server released its lock");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn draining_the_listener_can_retain_the_runtime_ownership_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let mut owner = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        owner.serve_until_shutdown(shutdown).await.unwrap();
        assert!(matches!(
            LocalSocketServer::bind(&path, runtime.clone()).await,
            Err(TransportError::AlreadyRunning(_))
        ));
        drop(owner);
        LocalSocketServer::bind(&path, runtime)
            .await
            .expect("the endpoint can be reacquired after cleanup");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_local_client_must_present_the_runtime_token() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        // Bind creates this directory, so it is the one whose mode the
        // transport owns. The temp root above it belongs to the caller and is
        // deliberately left as-is.
        let path = dir.path().join("sockets").join("auth.sock");
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        let token_path = path.with_extension("token");
        let token = std::fs::read_to_string(&token_path).unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777,
            0o600,
            "the token must not be group/other readable"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "the socket keeps its 0600 mode"
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "the socket directory is private"
        );

        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        // A legacy client that skips the handshake reaches no runtime handler.
        let mut legacy = tokio::net::UnixStream::connect(&path).await.unwrap();
        write_json_frame(
            &mut legacy,
            serde_json::json!({
                "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                "body": {"type": "ping"}
            }),
        )
        .await;
        let reply = read_json_frame(&mut legacy).await;
        assert_eq!(reply["body"]["type"], "error", "{reply}");
        assert!(
            reply["body"]["body"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("authenticate"),
            "{reply}"
        );

        // A wrong token is refused without naming the expected value.
        let mut wrong = tokio::net::UnixStream::connect(&path).await.unwrap();
        write_json_frame(
            &mut wrong,
            serde_json::json!({
                "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                "body": {"token": "b".repeat(64)}
            }),
        )
        .await;
        let reply = read_json_frame(&mut wrong).await;
        assert_eq!(reply["body"]["type"], "error", "{reply}");
        assert!(
            !reply.to_string().contains(&token),
            "the refusal must not echo the valid token"
        );

        // The real client handshake still works and reaches the runtime.
        let mut authenticated = connect_authenticated(&path).await;
        write_json_frame(
            &mut authenticated,
            serde_json::json!({
                "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                "body": {"type": "ping"}
            }),
        )
        .await;
        let reply = read_json_frame(&mut authenticated).await;
        assert_eq!(reply["body"]["type"], "ack", "{reply}");

        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_completed_connection_task_is_reaped_instead_of_held_forever() {
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..8 {
            tasks.spawn(async {});
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert_eq!(tasks.len(), 8, "completed but unjoined tasks are retained");
        crate::transport::reap_finished_connections(&mut tasks);
        assert_eq!(tasks.len(), 0, "every completed task is released");
    }

    #[test]
    fn legacy_peers_receive_no_unknown_timing_variant_even_inside_history() {
        let timing = RuntimeEvent::ToolTimingUpdated {
            id: leveler_client_protocol::ToolCallId::new("a"),
            timing: leveler_client_protocol::UiToolTiming {
                clock_id: "turn".into(),
                started_ms: 1000,
                elapsed_ms: 9000,
                finished: true,
            },
        };
        assert!(event_for_tool_timing_peer(timing.clone(), false).is_none());
        assert_eq!(
            event_for_tool_timing_peer(timing.clone(), true),
            Some(timing.clone())
        );
        let history = RuntimeEvent::SessionHistoryLoaded {
            query_id: None,
            session_id: SessionId::new("s"),
            omitted_turns: 3,
            entries: vec![
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_start: true,
                    turn_elapsed_ms: 1000,
                    event: timing,
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_start: false,
                    turn_elapsed_ms: 2000,
                    event: RuntimeEvent::TurnCompleted,
                },
            ],
        };
        let RuntimeEvent::SessionHistoryLoaded {
            entries,
            omitted_turns,
            ..
        } = event_for_tool_timing_peer(history, false).unwrap()
        else {
            panic!("history expected")
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].event, RuntimeEvent::TurnCompleted);
        assert!(entries[0].turn_start);
        assert_eq!(omitted_turns, 3);
        assert!(
            leveler_client_protocol::ProtocolEnvelope::wrap(())
                .capabilities
                .contains(&leveler_client_protocol::ProtocolCapability::ToolExecutionTiming)
        );
    }

    struct TestRuntime {
        events: broadcast::Sender<RuntimeEvent>,
        status_requests: Mutex<Vec<Vec<SessionId>>>,
        commands: Mutex<Vec<ClientCommand>>,
        /// CommandEnvelope ids received via deliver (dedup regression).
        deliveries: Mutex<Vec<leveler_client_protocol::CommandId>>,
        /// How many CreateSession mutations ran (replay regression).
        creates: std::sync::atomic::AtomicUsize,
        /// The approval policy the runtime actually received on the last
        /// CreateSession — lets a test assert the daemon boundary normalized it.
        last_approval: Mutex<Option<ApprovalPolicy>>,
        /// The policy received on the last AttachSessionPolicy (R006 R6-P2).
        last_attach: Mutex<Option<ApprovalPolicy>>,
        snapshot: Arc<Mutex<UiSessionSnapshot>>,
    }

    impl TestRuntime {
        fn new() -> Self {
            let (events, _) = broadcast::channel(32);
            Self {
                events,
                status_requests: Mutex::new(Vec::new()),
                commands: Mutex::new(Vec::new()),
                deliveries: Mutex::new(Vec::new()),
                creates: std::sync::atomic::AtomicUsize::new(0),
                last_approval: Mutex::new(None),
                last_attach: Mutex::new(None),
                snapshot: Arc::new(Mutex::new(UiSessionSnapshot {
                    identity: None,
                    history: None,
                    id: SessionId::new("s1"),
                    execution_workspace: None,
                    repository: Some("/repo".to_string()),
                    task_status: None,
                    task_terminal: None,
                    goal: "interactive session".to_string(),
                    title: None,
                    model: Some(ModelRef::new("mock", "m")),
                    configured_model: None,
                    model_switch: None,
                    mode: PermissionProfile::Assisted,
                    permission_contract: leveler_client_protocol::PermissionContract::V1,
                    branch: None,
                    status: "idle".to_string(),
                    finalization_stage: None,
                    messages: Vec::new(),
                    pending_interactions: Vec::new(),
                    available_models: vec![ModelRef::new("mock", "m")],
                    vision: false,
                    last_sequence: None,
                    latest_turn_ordinal: None,
                    active_tools: Vec::new(),
                    interrupted_tool_calls: Vec::new(),
                    active_background_tasks: Vec::new(),
                    background_tasks: Vec::new(),
                    plan: None,
                    diff: None,
                    checkpoints: Vec::new(),
                    recaps: Vec::new(),
                    user_shells: Vec::new(),
                    completion_report: None,
                    thinking: None,
                    work_profile: None,
                    collaboration: None,
                    execution_task: None,
                    children: Vec::new(),
                    foreign_origin: None,
                    startup_recovery: None,
                })),
            }
        }
    }

    #[async_trait]
    impl InteractiveRuntimeClient for TestRuntime {
        async fn deliver(
            &self,
            envelope: leveler_client_protocol::CommandEnvelope,
        ) -> Result<(), ClientError> {
            // Mirror the daemon's receipt dedup: the SAME command_id runs the
            // logical mutation at most once.
            let mut deliveries = self.deliveries.lock().unwrap();
            if !deliveries.contains(&envelope.command_id) {
                deliveries.push(envelope.command_id.clone());
            }
            Ok(())
        }

        async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
            // (deliver below records envelope ids; raw send records commands)
            if matches!(
                &command,
                ClientCommand::SubmitMessage { content, .. } if content == "finish after disconnect"
            ) {
                let snapshot = self.snapshot.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    snapshot.lock().unwrap().status = "completed".to_string();
                });
            }
            self.commands.lock().unwrap().push(command);
            Ok(())
        }

        fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
            self.events.subscribe()
        }

        async fn snapshot(
            &self,
            _session_id: &SessionId,
        ) -> Result<UiSessionSnapshot, ClientError> {
            Ok(self.snapshot.lock().unwrap().clone())
        }
    }

    #[async_trait]
    impl LocalRuntimeService for TestRuntime {
        async fn task_statuses(
            &self,
            ids: &[SessionId],
        ) -> Result<Vec<(SessionId, UiTaskStatus)>, ClientError> {
            assert_eq!(self.events.receiver_count(), 0);
            self.status_requests.lock().unwrap().push(ids.to_vec());
            Ok(ids
                .iter()
                .filter(|id| id.as_str() == "s1")
                .map(|id| (id.clone(), UiTaskStatus::WaitingUser))
                .collect())
        }

        async fn fetch_session_attachment(
            &self,
            session: &SessionId,
            sha256: &str,
        ) -> Result<AttachmentBytes, ClientError> {
            if session.as_str() != "owner" || sha256 != "ab".repeat(32) {
                return Err(ClientError::Runtime("attachment not found".into()));
            }
            Ok(AttachmentBytes {
                mime_type: "image/png".into(),
                bytes: vec![2],
            })
        }

        async fn fetch_attachment(&self, _sha256: &str) -> Result<AttachmentBytes, ClientError> {
            Ok(AttachmentBytes {
                mime_type: "image/png".into(),
                bytes: vec![1],
            })
        }

        fn has_primary_workspace(&self) -> bool {
            self.snapshot.lock().unwrap().repository.is_some()
        }
        async fn attach_session_policy(
            &self,
            _session_id: &SessionId,
            policy: ApprovalPolicy,
        ) -> Result<(), ClientError> {
            *self.last_attach.lock().unwrap() = Some(policy);
            Ok(())
        }

        async fn create_session(
            &self,
            request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            *self.last_approval.lock().unwrap() = Some(request.approval_policy);
            self.creates
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(SessionBootstrap {
                session: self.snapshot.lock().unwrap().clone(),
                context_window: 128_000,
                notice: None,
            })
        }

        async fn runtime_info(&self) -> Result<leveler_client_protocol::RuntimeInfo, ClientError> {
            Ok(leveler_client_protocol::RuntimeInfo {
                runtime_id: leveler_client_protocol::RuntimeId::new("rt-test"),
                version: "test".to_string(),
                build: leveler_client_protocol::BuildIdentity::default(),
                protocol: None,
                capabilities: Vec::new(),
                config_fingerprint: None,
                pid: std::process::id(),
                idle_eviction: None,
                health: leveler_client_protocol::RuntimeHealth {
                    background_tasks_unknown: false,
                    accepting_work: true,
                    active_turns: 0,
                    active_background_tasks: 0,
                    quiescent: true,
                    turn_capacity: Some(4),
                    shutting_down: false,
                    retiring_reason: None,
                    blockers: Vec::new(),
                    turn_blockers: Vec::new(),
                },
            })
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn task_statuses_local_wire_checks_ids_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let serving = tokio::spawn(server.serve(shutdown.clone()));
        for ids in [
            vec!["s1".into(), "s2".into()],
            vec![],
            vec![String::new()],
            vec!["s1".into(), "s1".into()],
            vec!["x".repeat(257)],
            (0..=MAX_TASK_STATUS_IDS).map(|i| i.to_string()).collect(),
        ] {
            let mut stream = connect_authenticated(&path).await;
            let request = ProtocolEnvelope::wrap(serde_json::json!({
                "type": "task_statuses", "body": { "session_ids": ids }
            }));
            write_json_frame(&mut stream, serde_json::to_value(request).unwrap()).await;
            let reply = read_json_frame(&mut stream).await;
            if ids == ["s1", "s2"] {
                assert_eq!(
                    reply["body"],
                    serde_json::json!({
                        "type": "task_statuses", "body": [["s1", "waiting_user"]]
                    })
                );
            } else {
                assert_eq!(reply["body"]["type"], "error");
            }
        }
        assert_eq!(runtime.status_requests.lock().unwrap().len(), 1);
        shutdown.cancel();
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn task_statuses_read_is_passive_and_local_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sock");
        let runtime = Arc::new(TestRuntime::new());
        let ids = vec![SessionId::new("s1"), SessionId::new("absent")];
        assert!(query_task_statuses(&path, &ids).await.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let waiters = server.local_waiters();
        let epoch = waiters.idle_epoch().unwrap();
        let shutdown = CancellationToken::new();
        let serving = tokio::spawn(server.serve(shutdown.clone()));
        let rows = query_task_statuses(&path, &ids).await.unwrap();
        assert_eq!(rows, vec![(ids[0].clone(), UiTaskStatus::WaitingUser)]);
        assert_eq!(
            runtime.status_requests.lock().unwrap().as_slice(),
            std::slice::from_ref(&ids)
        );
        assert_eq!(waiters.idle_epoch(), Some(epoch));
        assert!(runtime.commands.lock().unwrap().is_empty());
        assert!(runtime.deliveries.lock().unwrap().is_empty());
        shutdown.cancel();
        serving.await.unwrap().unwrap();

        let (addr, runtime, shutdown) = tcp_server("status-token").await;
        let response = tcp_request(
            addr,
            "status-token",
            WireRequest::TaskStatuses { session_ids: ids },
        )
        .await
        .unwrap();
        assert!(
            matches!(response, WireResponse::Error(error) if error.message.contains("trusted local"))
        );
        assert!(runtime.status_requests.lock().unwrap().is_empty());
        shutdown.cancel();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn task_statuses_abandon_a_stalled_peer_without_a_subscription() {
        use tokio::io::AsyncReadExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sock");
        install_test_token(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let serving = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_request_after_handshake(&mut stream).await;
            assert_eq!(request["body"]["type"], "task_statuses");
            assert_eq!(stream.read(&mut [0; 1]).await.unwrap(), 0);
        });
        let failure = tokio::time::timeout(
            Duration::from_secs(4),
            query_task_statuses(&path, &[SessionId::new("s1")]),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(failure.to_string().contains("timed out"));
        serving.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn task_statuses_reject_old_peers_and_unrequested_or_duplicate_rows() {
        for rows in [
            None,
            Some(serde_json::json!([["other", "running"]])),
            Some(serde_json::json!([
                ["s1", "running"],
                ["s1", "waiting_user"]
            ])),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("tasks.sock");
            install_test_token(&path);
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            let serving = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let request = read_request_after_handshake(&mut stream).await;
                assert_eq!(request["body"]["type"], "task_statuses");
                if let Some(rows) = rows {
                    write_json_frame(
                        &mut stream,
                        serde_json::json!({
                            "protocol": leveler_client_protocol::PROTOCOL_VERSION,
                            "body": { "type": "task_statuses", "body": rows }
                        }),
                    )
                    .await;
                }
            });
            assert!(
                query_task_statuses(&path, &[SessionId::new("s1")])
                    .await
                    .is_err()
            );
            serving.await.unwrap();
        }
    }

    async fn tcp_server(token: &str) -> (SocketAddr, Arc<TestRuntime>, CancellationToken) {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let runtime = Arc::new(TestRuntime::new());
        let server = TcpRuntimeServer::bind(addr, token, runtime.clone())
            .await
            .unwrap();
        let bound = server.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        (bound, runtime, shutdown)
    }

    #[tokio::test]
    async fn terminal_capability_negotiation_rejects_unsupported_runtime_and_remote_clients() {
        use leveler_client_protocol::{TerminalOperation, TerminalRequest};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let request = TerminalRequest {
            session_id: SessionId::new("s"),
            terminal_id: "12345678-1234-1234-1234-123456789abc".into(),
            operation: TerminalOperation::Create { cols: 80, rows: 24 },
        };
        let local = LocalSocketRuntimeClient::connect_as(&path, ClientKind::LocalInteractive)
            .await
            .unwrap();
        assert!(
            local
                .terminal(request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("unsupported")
        );
        let remote = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        assert!(
            remote
                .terminal(request)
                .await
                .unwrap_err()
                .to_string()
                .contains("local interactive")
        );
        shutdown.cancel();
    }

    #[test]
    fn terminal_input_is_never_automatically_replayed() {
        use leveler_client_protocol::{TerminalOperation, TerminalRequest};
        let make = |operation| {
            WireRequest::Terminal(TerminalRequest {
                session_id: SessionId::new("s"),
                terminal_id: "12345678-1234-1234-1234-123456789abc".into(),
                operation,
            })
        };
        assert!(
            !make(TerminalOperation::Write { data: vec![b'x'] })
                .safe_to_retry_after_transport_failure()
        );
        assert!(
            make(TerminalOperation::Create { cols: 80, rows: 24 })
                .safe_to_retry_after_transport_failure()
        );
        assert!(
            make(TerminalOperation::Observe {
                cursor: 0,
                max_bytes: 1024
            })
            .safe_to_retry_after_transport_failure()
        );
    }

    #[test]
    fn only_distinct_identified_creation_allows_transport_retry() {
        let request: CreateSessionRequest = serde_json::from_value(
            serde_json::json!({"goal":"g", "model":null, "mode":"assisted"}),
        )
        .unwrap();
        assert_eq!(request.request_id, None, "legacy wire remains decodable");
        assert!(
            !WireRequest::CreateSession {
                request: request.clone(),
                client_kind: ClientKind::LocalInteractive
            }
            .safe_to_retry_after_transport_failure()
        );
        assert!(
            !WireRequest::CreateSessionIdentified {
                request: request.clone(),
                client_kind: ClientKind::LocalInteractive
            }
            .safe_to_retry_after_transport_failure()
        );
        let request = CreateSessionRequest {
            request_id: Some(leveler_client_protocol::CommandId::new("logical-create")),
            ..request
        };
        assert!(
            WireRequest::CreateSessionIdentified {
                request,
                client_kind: ClientKind::LocalInteractive
            }
            .safe_to_retry_after_transport_failure()
        );
    }

    #[test]
    fn omitted_workspace_selection_remains_distinct_from_explicit_none() {
        let legacy = serde_json::json!({"goal":"chat", "model":null, "mode":"assisted"});
        let request: CreateSessionRequest = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(request.workspace, CreateWorkspaceSelection::RuntimeDefault);
        let mut explicit = legacy;
        explicit["workspace"] = serde_json::json!({"kind":"none"});
        let request: CreateSessionRequest = serde_json::from_value(explicit).unwrap();
        assert_eq!(request.workspace, CreateWorkspaceSelection::None);
    }

    /// The collaboration axis round-trips as a stable snake_case string. An
    /// omitted field is the product default (`chat`): a request that does not
    /// state a goal cannot silently acquire one. `goal` is only ever explicit.
    /// An unknown value is refused instead of guessed.
    #[test]
    fn collaboration_wire_contract_defaults_to_chat_and_refuses_unknown() {
        let base = serde_json::json!({"goal":"g", "model":null, "mode":"assisted"});
        let omitted: CreateSessionRequest = serde_json::from_value(base.clone()).unwrap();
        assert_eq!(omitted.collaboration, CollaborationMode::Chat);

        let chat: CreateSessionRequest =
            serde_json::from_value(with_collaboration(base.clone(), "chat")).unwrap();
        assert_eq!(chat.collaboration, CollaborationMode::Chat);
        assert_eq!(
            serde_json::to_value(&chat).unwrap()["collaboration"],
            serde_json::json!("chat")
        );

        let goal: CreateSessionRequest =
            serde_json::from_value(with_collaboration(base.clone(), "goal")).unwrap();
        assert_eq!(goal.collaboration, CollaborationMode::Goal);

        let unknown = with_collaboration(base, "pair");
        assert!(
            serde_json::from_value::<CreateSessionRequest>(unknown).is_err(),
            "an unknown collaboration value is a hard error, never a guessed mode"
        );
    }

    fn with_collaboration(mut value: serde_json::Value, collaboration: &str) -> serde_json::Value {
        value["collaboration"] = serde_json::json!(collaboration);
        value
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_none_cannot_be_silently_downgraded_by_legacy_daemon() {
        use tokio::io::AsyncWriteExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let _ = install_test_token(&path);
        let creates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = creates.clone();
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            let mut subscriptions = Vec::new();
            loop {
                let (mut stream, _) = tokio::select! {
                    _ = stop.cancelled() => return,
                    accepted = listener.accept() => accepted.unwrap(),
                };
                let request = read_request_after_handshake(&mut stream).await;
                let kind = request["body"]["type"].as_str().unwrap();
                if kind != "subscribe" {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                // This predates workspace selection: unknown request variants
                // are refused, while unknown fields of CreateSession were ignored.
                let response = match kind {
                    "subscribe" => serde_json::json!({"type":"ack"}),
                    "create_session" => {
                        serde_json::json!({"type":"session_created","body":{"session":TestRuntime::new().snapshot.lock().unwrap().clone(),"context_window":128000}})
                    }
                    _ => {
                        serde_json::json!({"type":"error","body":{"message":"unsupported legacy request","session_id":null}})
                    }
                };
                // A wire generation older than any this build can read: the
                // major is the boundary, and nothing below it may run.
                let reply = serde_json::to_vec(
                    &serde_json::json!({"protocol":{"major":0,"minor":0},"body":response}),
                )
                .unwrap();
                stream.write_u32(reply.len() as u32).await.unwrap();
                stream.write_all(&reply).await.unwrap();
                if kind == "subscribe" {
                    subscriptions.push(stream);
                }
            }
        });
        // A breaking protocol boundary rejects the peer during subscription,
        // before session creation or versioned delivery can fall back.
        let result = LocalSocketRuntimeClient::connect(&path).await;
        assert!(
            matches!(
                result,
                Err(TransportError::Protocol(
                    leveler_client_protocol::ProtocolError::IncompatibleMajor { got: 0, ours: 1 }
                ))
            ),
            "a legacy daemon must be explicitly refused at the major-version boundary"
        );
        assert_eq!(
            creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an incompatible daemon must receive no operation or fallback"
        );
        shutdown.cancel();
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn identified_creation_is_refused_by_legacy_daemon_without_fallback() {
        use tokio::io::AsyncWriteExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let _ = install_test_token(&path);
        let creates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = creates.clone();
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            let mut subscriptions = Vec::new();
            loop {
                let (mut stream, _) = tokio::select! {
                    _ = stop.cancelled() => return,
                    accepted = listener.accept() => accepted.unwrap(),
                };
                let request = read_request_after_handshake(&mut stream).await;
                let kind = request["body"]["type"].as_str().unwrap();
                if kind != "subscribe" {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                // This predates workspace selection: unknown request variants
                // are refused, while unknown fields of CreateSession were ignored.
                let response = match kind {
                    "subscribe" => serde_json::json!({"type":"ack"}),
                    "create_session" => {
                        serde_json::json!({"type":"session_created","body":{"session":TestRuntime::new().snapshot.lock().unwrap().clone(),"context_window":128000}})
                    }
                    _ => {
                        serde_json::json!({"type":"error","body":{"message":"unsupported legacy request","session_id":null}})
                    }
                };
                // A wire generation older than any this build can read: the
                // major is the boundary, and nothing below it may run.
                let reply = serde_json::to_vec(
                    &serde_json::json!({"protocol":{"major":0,"minor":0},"body":response}),
                )
                .unwrap();
                stream.write_u32(reply.len() as u32).await.unwrap();
                stream.write_all(&reply).await.unwrap();
                if kind == "subscribe" {
                    subscriptions.push(stream);
                }
            }
        });
        // A breaking protocol boundary rejects the peer during subscription,
        // before session creation or versioned delivery can fall back.
        let result = LocalSocketRuntimeClient::connect(&path).await;
        assert!(
            matches!(
                result,
                Err(TransportError::Protocol(
                    leveler_client_protocol::ProtocolError::IncompatibleMajor { got: 0, ours: 1 }
                ))
            ),
            "a legacy daemon must be explicitly refused at the major-version boundary"
        );
        assert_eq!(
            creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an incompatible daemon must receive no operation or fallback"
        );
        shutdown.cancel();
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn versioned_setting_is_refused_by_legacy_daemon_without_effect_or_fallback() {
        use tokio::io::AsyncWriteExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let _ = install_test_token(&path);
        let renames = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = renames.clone();
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            let mut subscriptions = Vec::new();
            loop {
                let (mut stream, _) = tokio::select! {
                    _ = stop.cancelled() => return,
                    accepted = listener.accept() => accepted.unwrap(),
                };
                let request = read_request_after_handshake(&mut stream).await;
                let kind = request["body"]["type"].as_str().unwrap();
                if kind != "subscribe" {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                // The old peer accepts legacy Deliver and ignores its optional
                // version field. Unknown operation names are refused.
                let response = match kind {
                    "subscribe" => serde_json::json!({"type":"ack"}),
                    "deliver" => {
                        assert_eq!(
                            request["body"]["body"]["body"]["command"]["type"],
                            "rename_session"
                        );
                        serde_json::json!({"type":"ack"})
                    }
                    _ => {
                        serde_json::json!({"type":"error","body":{"message":"unsupported legacy request","session_id":null}})
                    }
                };
                // A wire generation older than any this build can read: the
                // major is the boundary, and nothing below it may run.
                let reply = serde_json::to_vec(
                    &serde_json::json!({"protocol":{"major":0,"minor":0},"body":response}),
                )
                .unwrap();
                stream.write_u32(reply.len() as u32).await.unwrap();
                stream.write_all(&reply).await.unwrap();
                if kind == "subscribe" {
                    subscriptions.push(stream);
                }
            }
        });
        // A breaking protocol boundary rejects the peer during subscription,
        // before session creation or versioned delivery can fall back.
        let result = LocalSocketRuntimeClient::connect(&path).await;
        assert!(
            matches!(
                result,
                Err(TransportError::Protocol(
                    leveler_client_protocol::ProtocolError::IncompatibleMajor { got: 0, ours: 1 }
                ))
            ),
            "a legacy daemon must be explicitly refused at the major-version boundary"
        );
        assert_eq!(
            renames.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an incompatible daemon must receive no operation or fallback"
        );
        shutdown.cancel();
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn versioned_setting_boundary_rejects_legacy_missing_version_and_wrong_command() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("versioned.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));
        let rename = ClientCommand::RenameSession {
            session_id: SessionId::new("s1"),
            name: "new title".into(),
        };
        for (index, (verb, version, command)) in [
            ("deliver", Some(0), rename.clone()),
            ("deliver_versioned_settings", None, rename.clone()),
            (
                "deliver_versioned_settings",
                Some(0),
                ClientCommand::CancelTask {
                    session_id: SessionId::new("s1"),
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let envelope = ProtocolEnvelope::wrap(CommandEnvelope {
                command_id: leveler_client_protocol::CommandId::new(format!("invalid-{index}")),
                session_id: SessionId::new("s1"),
                expected_version: version,
                issued_at: "2026-10-09T00:00:00Z".into(),
                command,
            });
            let request =
                ProtocolEnvelope::wrap(serde_json::json!({ "type": verb, "body": envelope }));
            let bytes = serde_json::to_vec(&request).unwrap();
            let mut stream = connect_authenticated(&path).await;
            stream.write_u32(bytes.len() as u32).await.unwrap();
            stream.write_all(&bytes).await.unwrap();
            let len = stream.read_u32().await.unwrap();
            let mut reply = vec![0; len as usize];
            stream.read_exact(&mut reply).await.unwrap();
            let response: ProtocolEnvelope<WireResponse> = serde_json::from_slice(&reply).unwrap();
            assert!(
                matches!(response.into_body().unwrap(), WireResponse::Error(_)),
                "boundary must refuse {verb}/{version:?}"
            );
            assert_eq!(
                runtime.deliveries.lock().unwrap().len(),
                0,
                "refused delivery must never reach runtime"
            );
        }
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client
            .deliver(CommandEnvelope {
                command_id: leveler_client_protocol::CommandId::new("valid-versioned"),
                session_id: SessionId::new("s1"),
                expected_version: Some(0),
                issued_at: "2026-10-09T00:00:00Z".into(),
                command: rename,
            })
            .await
            .unwrap();
        assert_eq!(runtime.deliveries.lock().unwrap().len(), 1);
        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn tcp_versioned_setting_requires_observed_version_and_preserves_receipt_identity() {
        let (addr, runtime, shutdown) = tcp_server("versioned-token").await;
        let client = LocalSocketRuntimeClient::connect_tcp(addr, "versioned-token")
            .await
            .unwrap();
        let mut envelope = CommandEnvelope {
            command_id: leveler_client_protocol::CommandId::new("tcp-versioned"),
            session_id: SessionId::new("s1"),
            expected_version: None,
            issued_at: "2026-10-09T00:00:00Z".into(),
            command: ClientCommand::RenameSession {
                session_id: SessionId::new("s1"),
                name: "observed title".into(),
            },
        };
        assert!(client.deliver(envelope.clone()).await.is_err());
        assert_eq!(runtime.deliveries.lock().unwrap().len(), 0);
        envelope.expected_version = Some(0);
        client.deliver(envelope.clone()).await.unwrap();
        client.deliver(envelope).await.unwrap();
        assert_eq!(runtime.deliveries.lock().unwrap().len(), 1);
        shutdown.cancel();
    }

    #[cfg(unix)]
    async fn snapshot_with_capability(workspace: bool, capable: bool) -> serde_json::Value {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capability.sock");
        let runtime = Arc::new(TestRuntime::new());
        if !workspace {
            runtime.snapshot.lock().unwrap().repository = None;
        }
        let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));
        let mut stream = connect_authenticated(&path).await;
        let mut envelope = serde_json::json!({"protocol":leveler_client_protocol::PROTOCOL_VERSION,"body":{"type":"snapshot","body":{"session_id":"s1"}}});
        if capable {
            envelope["capabilities"] = serde_json::json!(["optional_workspace"]);
        }
        let bytes = serde_json::to_vec(&envelope).unwrap();
        stream.write_u32(bytes.len() as u32).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        let len = stream.read_u32().await.unwrap() as usize;
        let mut response = vec![0; len];
        stream.read_exact(&mut response).await.unwrap();
        shutdown.cancel();
        task.await.unwrap().unwrap();
        serde_json::from_slice::<serde_json::Value>(&response).unwrap()["body"].clone()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_capability_gate_preserves_legacy_repo_and_requires_opt_in_for_none() {
        for capable in [false, true] {
            let repo = snapshot_with_capability(true, capable).await;
            assert_eq!(repo["type"], "snapshot");
            assert_eq!(repo["body"]["repository"], "/repo");
        }
        let no_workspace = snapshot_with_capability(false, true).await;
        assert_eq!(no_workspace["type"], "snapshot");
        assert!(no_workspace["body"]["repository"].is_null());
        let rejected = snapshot_with_capability(false, false).await;
        assert_eq!(rejected["type"], "error");
        assert!(
            rejected["body"]["message"]
                .as_str()
                .unwrap()
                .contains("optional_workspace")
        );
    }

    #[tokio::test]
    async fn tcp_global_task_access_is_refused_and_local_answers_are_not_broadcast() {
        let (addr, runtime, shutdown) = tcp_server("global-token").await;
        let client = LocalSocketRuntimeClient::connect_tcp(addr, "global-token")
            .await
            .unwrap();
        let session = SessionId::new("s1");
        let command = ClientCommand::QueryGlobalTasks {
            requester_session_id: session.clone(),
            query_id: "global".into(),
            include_archived: false,
        };
        assert!(
            client
                .send(command.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("trusted local")
        );
        assert!(
            client
                .deliver(CommandEnvelope {
                    command_id: leveler_client_protocol::CommandId::new("global-tcp"),
                    session_id: session.clone(),
                    expected_version: None,
                    issued_at: "now".into(),
                    command,
                })
                .await
                .unwrap_err()
                .to_string()
                .contains("trusted local")
        );
        assert!(runtime.commands.lock().unwrap().is_empty());
        assert!(runtime.deliveries.lock().unwrap().is_empty());
        client.snapshot(&session).await.unwrap();
        let mut events = client.subscribe_session(&session);
        runtime
            .events
            .send(RuntimeEvent::GlobalTasksLoaded {
                requester_session_id: session,
                query_id: "local-query".into(),
                index: Default::default(),
            })
            .unwrap();
        runtime.events.send(RuntimeEvent::TurnAnswered).unwrap();
        // The subscription first announces which build serves it; the turn
        // answer under test follows.
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(event, RuntimeEvent::RuntimeBuildObserved { .. }) {
                continue;
            }
            assert!(matches!(event, RuntimeEvent::TurnAnswered), "{event:?}");
            break;
        }
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_diagnostics_access_is_refused_and_never_reaches_the_runtime() {
        let (addr, runtime, shutdown) = tcp_server("diagnostics-token").await;
        let client = LocalSocketRuntimeClient::connect_tcp(addr, "diagnostics-token")
            .await
            .unwrap();
        let session = SessionId::new("s1");
        let command = ClientCommand::QueryDiagnostics {
            requester_session_id: session.clone(),
            query_id: leveler_client_protocol::CommandId::new("diag-tcp"),
            locale: None,
        };
        assert!(
            client
                .send(command.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("trusted local")
        );
        assert!(
            client
                .deliver(CommandEnvelope {
                    command_id: leveler_client_protocol::CommandId::new("diag-tcp-deliver"),
                    session_id: session,
                    expected_version: None,
                    issued_at: "now".into(),
                    command,
                })
                .await
                .unwrap_err()
                .to_string()
                .contains("trusted local")
        );
        assert!(runtime.commands.lock().unwrap().is_empty());
        assert!(runtime.deliveries.lock().unwrap().is_empty());
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_scheduler_management_is_refused_and_never_reaches_the_runtime() {
        let (addr, runtime, shutdown) = tcp_server("scheduler-token").await;
        let client = LocalSocketRuntimeClient::connect_tcp(addr, "scheduler-token")
            .await
            .unwrap();
        let command = ClientCommand::ManageSchedule {
            requester_session_id: SessionId::new("s1"),
            query_id: leveler_client_protocol::CommandId::new("schedule-tcp"),
            request: Box::new(leveler_client_protocol::schedule::ScheduleRequest::Status),
        };
        assert!(
            client
                .send(command.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("trusted local")
        );
        assert!(
            client
                .deliver(CommandEnvelope {
                    command_id: leveler_client_protocol::CommandId::new("schedule-tcp-deliver"),
                    session_id: SessionId::new("s1"),
                    expected_version: None,
                    issued_at: "now".into(),
                    command,
                })
                .await
                .unwrap_err()
                .to_string()
                .contains("trusted local")
        );
        assert!(runtime.commands.lock().unwrap().is_empty());
        assert!(runtime.deliveries.lock().unwrap().is_empty());
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_daemon_serves_a_request_after_a_correct_token() {
        let (addr, _runtime, shutdown) = tcp_server("s3cret-token").await;
        let response = tcp_request(
            addr,
            "s3cret-token",
            WireRequest::CreateSession {
                request: CreateSessionRequest {
                    permission_contract: None,
                    request_id: None,
                    collaboration: CollaborationMode::Chat,
                    workspace: CreateWorkspaceSelection::RuntimeDefault,
                    approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
                    goal: "tcp session".to_string(),
                    model: None,
                    mode: PermissionProfile::Assisted,
                },
                client_kind: ClientKind::LocalInteractive,
            },
        )
        .await
        .unwrap();
        assert!(matches!(response, WireResponse::SessionCreated(_)));
        shutdown.cancel();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_binds_on_a_stale_socket_elect_exactly_one_server() {
        // Leave a stale socket file behind (dead daemon): every contender
        // sees "exists, nobody answers" — the historical double-bind window.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        {
            let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());
            let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
            // Simulate a crash: forget the server without letting Drop clean
            // up the file (std::mem::forget would leak the listener; instead
            // recreate the stale state by hand after a clean drop).
            drop(server);
        }
        std::os::unix::net::UnixListener::bind(&path).unwrap(); // stale, no accept loop after drop below
        // (bound listener dropped immediately; the file stays)
        let contenders = 6;
        let mut join = tokio::task::JoinSet::new();
        for _ in 0..contenders {
            let path = path.clone();
            join.spawn(async move {
                let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());
                LocalSocketServer::bind(&path, runtime).await
            });
        }
        let mut winners = Vec::new();
        let mut losers = 0;
        while let Some(result) = join.join_next().await {
            match result.unwrap() {
                Ok(server) => winners.push(server),
                Err(TransportError::AlreadyRunning(_)) => losers += 1,
                Err(other) => panic!("unexpected bind failure: {other}"),
            }
        }
        assert_eq!(
            winners.len(),
            1,
            "exactly one contender may own the socket ({losers} refused)"
        );
        // And the winner is actually reachable.
        let server = winners.pop().unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let info = LocalRuntimeService::runtime_info(&client).await.unwrap();
        assert_eq!(info.runtime_id.as_str(), "rt-test");
        shutdown.cancel();
    }

    /// ONE_PROJECT_ONE_RUNTIME: three interactive clients share a single local
    /// runtime, and the runtime counts them. Closing one decrements the count
    /// without disturbing the others. This is the transport fact behind "three
    /// TUIs on the same repo share one daemon".
    #[tokio::test]
    async fn three_clients_share_one_runtime_and_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi.sock");
        let runtime: Arc<dyn LocalRuntimeService> = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        let c1 = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let c2 = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let c3 = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        assert_eq!(
            c3.local_waiter_count().await.unwrap(),
            3,
            "three interactive clients must be counted"
        );

        drop(c1);
        for _ in 0..100 {
            if c3.local_waiter_count().await.unwrap() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(c3.local_waiter_count().await.unwrap(), 2);

        drop(c2);
        for _ in 0..100 {
            if c3.local_waiter_count().await.unwrap() == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(c3.local_waiter_count().await.unwrap(), 1);

        drop(c3);
        shutdown.cancel();
        let _ = task.await;
    }

    /// A reviver that performs a REAL ensure: binds a fresh LocalSocketServer
    /// for the same path and serves it. Called only by the client's genuine
    /// failure paths — the test itself never restarts anything.
    #[cfg(any(unix, windows))]
    struct TestReviver {
        path: PathBuf,
        runtime: Arc<TestRuntime>,
        calls: std::sync::atomic::AtomicUsize,
        shutdown: CancellationToken,
    }

    /// Whether a socket/pipe endpoint answers right now. The reviver's
    /// `AlreadyRunning` branch is only success once the endpoint is reachable.
    #[cfg(any(unix, windows))]
    async fn endpoint_answers(path: &Path) -> bool {
        #[cfg(unix)]
        {
            tokio::net::UnixStream::connect(path).await.is_ok()
        }
        #[cfg(windows)]
        {
            LocalSocketRuntimeClient::connect(path).await.is_ok()
        }
    }

    #[cfg(any(unix, windows))]
    #[async_trait]
    impl RuntimeReviver for TestReviver {
        async fn revive(&self) -> Result<(), String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // Idempotent ensure with a short retry (a dying predecessor may
            // still be tearing down its socket). Reporting success means the
            // runtime is REACHABLE — the same contract the real reviver keeps
            // by returning a connected client. Anything weaker breaks the
            // caller: a safe request replays exactly once after revival, so a
            // premature success spends that one attempt on a socket that is
            // not there yet.
            for _ in 0..40 {
                match LocalSocketServer::bind(
                    &self.path,
                    self.runtime.clone() as Arc<dyn LocalRuntimeService>,
                )
                .await
                {
                    Ok(server) => {
                        tokio::spawn(server.serve(self.shutdown.clone()));
                        return Ok(());
                    }
                    // Someone else owns the socket. That is only success once
                    // it answers: the ownership lock is taken BEFORE the
                    // socket file is created, so a concurrent binder can hold
                    // the lock while nothing is listening yet.
                    Err(TransportError::AlreadyRunning(_))
                        if endpoint_answers(&self.path).await =>
                    {
                        return Ok(());
                    }
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                }
            }
            Err("could not rebind the runtime socket".to_string())
        }
    }

    /// The transport's REAL failure path invokes the reviver, the daemon
    /// comes back, and the same client object reaches the same runtime —
    /// requests and the event stream both recover.
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn runtime_reviver_restarts_dead_daemon_for_connected_client() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let first_shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(first_shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let reviver = Arc::new(TestReviver {
            path: path.clone(),
            runtime: runtime.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
        });
        client.set_reviver(reviver.clone());

        // Kill the daemon. The test does NOT restart it.
        first_shutdown.cancel();
        let _ = serve.await;

        // A safe request through the real failure path: fails → reviver runs
        // the ensure → retried → succeeds against the revived daemon. A
        // short outer retry absorbs scheduler races between the old server's
        // teardown and the revived bind under a parallel test load.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let info = loop {
            match LocalRuntimeService::runtime_info(&client).await {
                Ok(info) => break info,
                Err(_) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await
                }
                Err(error) => panic!("revival never produced a reachable runtime: {error}"),
            }
        };
        assert_eq!(info.runtime_id.as_str(), "rt-test");
        assert!(
            reviver.calls.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "the transport must have invoked the reviver"
        );
        let session = SessionId::new("s1");
        assert_eq!(client.snapshot(&session).await.unwrap().id, session);

        // The event stream also recovers: an event emitted by the revived
        // runtime reaches the same client's subscription.
        let mut rx = client.subscribe();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let _ = runtime.events.send(RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Info,
                message: "revived".to_string(),
            });
            match tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await {
                Ok(Ok(_)) => break,
                _ if tokio::time::Instant::now() < deadline => continue,
                _ => panic!("the subscription never recovered after revival"),
            }
        }
        reviver.shutdown.cancel();
    }

    /// Losing the runtime mid-turn is invisible otherwise: the stream breaks,
    /// this loop reconnects (and may revive the daemon) without a word, and a
    /// client that was watching a turn sees it simply stop talking. Killing a
    /// daemon under a real TUI produced exactly that — nothing on screen for
    /// half a minute, and the turn the runtime had settled as interrupted was
    /// never marked.
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_reconnected_subscription_says_the_connection_broke() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();
        let reviver = Arc::new(TestReviver {
            path: path.clone(),
            runtime: runtime.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
        });
        client.set_reviver(reviver.clone());

        shutdown.cancel();
        let _ = serve.await;

        await_reconnect(&mut rx, "a broken connection").await;
        reviver.shutdown.cancel();
    }

    /// A runtime whose event stream can be reset without the process dying,
    /// and whose process identity can change across a restart. `TestRuntime`'s
    /// single broadcast sender cannot express either: replacing the sender is
    /// exactly the server's lag-forced close, and a different pid is the only
    /// evidence that a reconnect outlived its runtime.
    #[cfg(unix)]
    struct ReconnectRuntime {
        events: Mutex<broadcast::Sender<RuntimeEvent>>,
        pid: std::sync::atomic::AtomicU32,
        info_fails: std::sync::atomic::AtomicBool,
        /// What this runtime answers as its own build identity.
        build: Mutex<leveler_client_protocol::BuildIdentity>,
        snapshot: Mutex<Result<UiSessionSnapshot, String>>,
        /// Session-specific answers for the multi-session case; every other id
        /// falls back to the canonical fixture.
        by_session: Mutex<std::collections::HashMap<SessionId, UiSessionSnapshot>>,
        commands: Mutex<Vec<ClientCommand>>,
        creates: std::sync::atomic::AtomicUsize,
    }

    #[cfg(unix)]
    impl ReconnectRuntime {
        fn new(pid: u32) -> Self {
            let (events, _) = broadcast::channel(64);
            Self {
                events: Mutex::new(events),
                pid: std::sync::atomic::AtomicU32::new(pid),
                info_fails: std::sync::atomic::AtomicBool::new(false),
                build: Mutex::new(leveler_client_protocol::BuildIdentity::default()),
                // Reuse the canonical session fixture the other tests serve.
                snapshot: Mutex::new(Ok(TestRuntime::new().snapshot.lock().unwrap().clone())),
                by_session: Mutex::new(std::collections::HashMap::new()),
                commands: Mutex::new(Vec::new()),
                creates: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        /// The runtime no longer answers its identity — the reconnect can
        /// observe neither the old nor the new pid, and must say so.
        fn fail_info(&self) {
            self.info_fails
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        /// Give one session its own snapshot, so two subscriptions can prove
        /// they resync from their own session rather than a shared answer.
        fn set_session_snapshot(&self, session: UiSessionSnapshot) {
            self.by_session
                .lock()
                .unwrap()
                .insert(session.id.clone(), session);
        }

        /// Drop the current sender: the server's subscription receiver sees
        /// `Closed` and closes the connection, exactly as it does after a
        /// broadcast lag. The process (pid) is unchanged.
        fn reset_stream(&self) {
            let (events, _) = broadcast::channel(64);
            *self.events.lock().unwrap() = events;
        }

        fn fail_snapshots(&self, reason: &str) {
            *self.snapshot.lock().unwrap() = Err(reason.to_string());
        }

        fn set_build(&self, build: leveler_client_protocol::BuildIdentity) {
            *self.build.lock().unwrap() = build;
        }

        /// Replace the state the runtime will answer the next snapshot with —
        /// how a live runtime records work that continued across the break.
        fn set_snapshot(&self, snapshot: UiSessionSnapshot) {
            *self.snapshot.lock().unwrap() = Ok(snapshot);
        }
    }

    #[cfg(unix)]
    #[async_trait]
    impl InteractiveRuntimeClient for ReconnectRuntime {
        async fn deliver(
            &self,
            envelope: leveler_client_protocol::CommandEnvelope,
        ) -> Result<(), ClientError> {
            self.commands.lock().unwrap().push(envelope.command);
            Ok(())
        }

        async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
            self.commands.lock().unwrap().push(command);
            Ok(())
        }

        fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
            self.events.lock().unwrap().subscribe()
        }

        async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
            if let Some(snapshot) = self.by_session.lock().unwrap().get(session_id).cloned() {
                return Ok(snapshot);
            }
            match self.snapshot.lock().unwrap().clone() {
                Ok(snapshot) => Ok(snapshot),
                Err(reason) => Err(ClientError::Runtime(reason)),
            }
        }
    }

    #[cfg(unix)]
    #[async_trait]
    impl LocalRuntimeService for ReconnectRuntime {
        async fn create_session(
            &self,
            _request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            self.creates
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.snapshot.lock().unwrap().clone() {
                Ok(session) => Ok(SessionBootstrap {
                    session,
                    context_window: 128_000,
                    notice: None,
                }),
                Err(reason) => Err(ClientError::Runtime(reason)),
            }
        }

        async fn runtime_info(&self) -> Result<leveler_client_protocol::RuntimeInfo, ClientError> {
            if self.info_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ClientError::Runtime(
                    "runtime identity unavailable".to_string(),
                ));
            }
            Ok(leveler_client_protocol::RuntimeInfo {
                runtime_id: leveler_client_protocol::RuntimeId::new("rt-reconnect"),
                version: "test".to_string(),
                build: self.build.lock().unwrap().clone(),
                protocol: None,
                capabilities: Vec::new(),
                config_fingerprint: None,
                pid: self.pid.load(std::sync::atomic::Ordering::SeqCst),
                idle_eviction: None,
                health: leveler_client_protocol::RuntimeHealth {
                    background_tasks_unknown: false,
                    accepting_work: true,
                    active_turns: 0,
                    active_background_tasks: 0,
                    quiescent: true,
                    turn_capacity: Some(4),
                    shutting_down: false,
                    retiring_reason: None,
                    blockers: Vec::new(),
                    turn_blockers: Vec::new(),
                },
            })
        }
    }

    /// Wait until the client's subscription is actually served. The loop's
    /// baseline identity query runs before its read loop, so receiving an
    /// event also proves the baseline was captured.
    #[cfg(unix)]
    async fn await_subscribed(
        runtime: &ReconnectRuntime,
        rx: &mut broadcast::Receiver<RuntimeEvent>,
    ) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let _ = runtime
                .events
                .lock()
                .unwrap()
                .send(RuntimeEvent::Notification {
                    level: leveler_client_protocol::NotificationLevel::Info,
                    message: "subscribed".to_string(),
                });
            match tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv()).await {
                Ok(Ok(RuntimeEvent::Notification { message, .. })) if message == "subscribed" => {
                    return;
                }
                _ if tokio::time::Instant::now() < deadline => {}
                _ => panic!("the subscription was never served"),
            }
        }
    }

    #[cfg(unix)]
    async fn await_resync_failure(
        rx: &mut broadcast::Receiver<RuntimeEvent>,
        what: &str,
    ) -> String {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await {
                Ok(Ok(RuntimeEvent::SessionResyncFailed { error, .. })) => return error,
                Ok(Ok(_)) => {}
                _ if tokio::time::Instant::now() < deadline => {}
                _ => panic!("{what} was never reported"),
            }
        }
    }

    #[cfg(any(unix, windows))]
    async fn await_reconnect(
        rx: &mut broadcast::Receiver<RuntimeEvent>,
        what: &str,
    ) -> (leveler_client_protocol::BuildIdentity, Option<bool>) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await {
                Ok(Ok(RuntimeEvent::RuntimeReconnected {
                    runtime_build,
                    runtime_restarted,
                })) => return (runtime_build, runtime_restarted),
                Ok(Ok(RuntimeEvent::Notification { message, .. })) if message == "subscribed" => {}
                Ok(Ok(RuntimeEvent::Notification { message, .. })) => {
                    panic!("a reconnect must not narrate lost work: {message}")
                }
                Ok(Ok(_)) => {}
                _ if tokio::time::Instant::now() < deadline => {}
                _ => panic!("{what} was never reported"),
            }
        }
    }

    #[cfg(unix)]
    async fn await_build(
        rx: &mut broadcast::Receiver<RuntimeEvent>,
        what: &str,
    ) -> leveler_client_protocol::BuildIdentity {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await {
                Ok(Ok(RuntimeEvent::RuntimeBuildObserved { runtime_build })) => {
                    return runtime_build;
                }
                Ok(Ok(_)) => {}
                _ if tokio::time::Instant::now() < deadline => {}
                _ => panic!("{what} was never reported"),
            }
        }
    }

    /// A healthy start is not a reconnect, but the client still has to learn
    /// WHICH build serves it: a daemon can outlive an application update.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_first_connection_reports_which_build_serves_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let mut expected = leveler_client_protocol::BuildIdentity::current();
        expected.revision = "1111111111111111111111111111111111111111".into();
        expected.fingerprint = "the-serving-build".into();
        runtime.set_build(expected.clone());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();

        let observed = await_build(&mut rx, "the connected build").await;
        assert_eq!(
            observed, expected,
            "the client must know exactly which build answers"
        );
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "learning the build must not send a command"
        );
        shutdown.cancel();
    }

    /// A stream reset on a LIVE runtime is the server's lag-forced close or a
    /// brief IPC failure: the process never changed, and the client is told
    /// exactly that — never that its work may have stopped.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stream_reset_on_a_live_runtime_does_not_claim_work_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();
        await_subscribed(&runtime, &mut rx).await;

        runtime.reset_stream();

        let (build, restarted) = await_reconnect(&mut rx, "a reconnect").await;
        assert_eq!(
            restarted,
            Some(false),
            "the process was observed unchanged across the break"
        );
        assert!(
            !build.is_known(),
            "this runtime reports no build identity; unknown is not a version change"
        );
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "a reconnect must not replay client commands"
        );
        assert_eq!(
            runtime.creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a reconnect must not create a session"
        );
        shutdown.cancel();
    }

    /// A pid that changed across the reconnect is proof the process died. The
    /// transport reports that process change; whether it cost work is the
    /// presentation layer's verdict, not something the transport can know.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconnect_after_the_runtime_restarted_reports_the_process_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let first = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, first.clone()).await.unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();
        await_subscribed(&first, &mut rx).await;

        let second = Arc::new(ReconnectRuntime::new(7002));
        let reviver = Arc::new(RestartingReviver {
            path: path.clone(),
            runtime: second.clone(),
            shutdown: Mutex::new(None),
        });
        client.set_reviver(reviver);

        shutdown.cancel();
        let _ = serve.await;

        let (_, restarted) = await_reconnect(&mut rx, "a restart").await;
        assert_eq!(
            restarted,
            Some(true),
            "the pid changed, so the runtime process was replaced"
        );
        assert!(second.commands.lock().unwrap().is_empty());
    }

    /// A revival can fail because the runtime that answered is a DIFFERENT
    /// build — the gate is right to refuse the attach. The observation is
    /// still a fact, and without it the client cannot tell the user that the
    /// version changed. Refusal must not become silence.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_revival_reports_the_build_it_observed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();
        await_subscribed(&runtime, &mut rx).await;

        let mut other = leveler_client_protocol::BuildIdentity::current();
        other.revision = "2222222222222222222222222222222222222222".into();
        other.fingerprint = "the-build-that-answered".into();
        client.set_reviver(Arc::new(MismatchReviver {
            build: other.clone(),
        }));

        shutdown.cancel();
        let _ = serve.await;

        let observed = await_build(&mut rx, "the build observed by a failed revival").await;
        assert_eq!(
            observed, other,
            "a refused attach must still report which build answered"
        );
    }

    /// A runtime that answers is not necessarily THIS build. When the endpoint
    /// is taken over by a live daemon of another build, subscribing succeeds
    /// and the revival path — the only place that checks build identity — never
    /// runs. Without an explicit gate the client silently adopts the foreign
    /// runtime and drives it; that also keeps the build-conflict pin from ever
    /// being re-evaluated, so restoring the launcher could not recover.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_runtime_of_a_different_build_is_never_adopted_by_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut rx).await;

        let mut other = leveler_client_protocol::BuildIdentity::current();
        other.revision = "3333333333333333333333333333333333333333".into();
        other.fingerprint = "a-live-different-build".into();
        runtime.set_build(other.clone());
        runtime.reset_stream();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut reported = None;
        let mut adopted = false;
        let mut resynced = false;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(RuntimeEvent::RuntimeBuildObserved { runtime_build })) => {
                    reported = Some(runtime_build);
                }
                Ok(Ok(RuntimeEvent::RuntimeReconnected { .. })) => adopted = true,
                Ok(Ok(RuntimeEvent::SessionOpened { .. })) => resynced = true,
                Ok(Ok(_)) => {}
                _ => break,
            }
        }
        assert!(
            !adopted,
            "a reconnect must not adopt a runtime of a different build"
        );
        assert!(
            !resynced,
            "a refused attach must not resync a session from the foreign runtime"
        );
        assert_eq!(
            reported,
            Some(other),
            "refusing the attach must still report which build answers"
        );
        shutdown.cancel();
    }

    /// A host that has proven it can drive this protocol (the Desktop) may
    /// keep serving a runtime of another build. An upgrade replaces the
    /// runtime binary while the app is open; refusing the new generation is
    /// what left a live Desktop reattaching forever.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_host_that_allows_compatible_builds_reconnects_to_a_different_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect_with_reconnect_policy(
            &path,
            super::transport::ReconnectPolicy {
                initial: std::time::Duration::from_millis(10),
                max: std::time::Duration::from_millis(20),
                max_attempts: 3,
                passive_interval: std::time::Duration::from_secs(10),
            },
        )
        .await
        .unwrap();
        client.allow_compatible_builds();
        let mut rx = client.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut rx).await;

        let mut other = leveler_client_protocol::BuildIdentity::current();
        other.revision = "4444444444444444444444444444444444444444".into();
        other.fingerprint = "a-compatible-different-build".into();
        runtime.set_build(other.clone());
        runtime.reset_stream();

        let (build, _) = await_reconnect(&mut rx, "a compatible different build").await;
        assert_eq!(
            build, other,
            "an opted-in host attaches to the build that answers the protocol"
        );
        shutdown.cancel();
    }

    /// A strict build conflict is stated once and stops the sequence. The
    /// 2026-12-02 incident is 5,000+ identical reattach warnings over 7.3
    /// hours with zero turns; the link must become terminal instead of
    /// asking the same unchangeable question every five seconds.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_strict_build_conflict_is_terminal_and_stops_retrying() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect_with_reconnect_policy(
            &path,
            super::transport::ReconnectPolicy {
                initial: std::time::Duration::from_millis(10),
                max: std::time::Duration::from_millis(20),
                max_attempts: 2,
                passive_interval: std::time::Duration::from_secs(10),
            },
        )
        .await
        .unwrap();
        let mut rx = client.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut rx).await;

        let mut other = leveler_client_protocol::BuildIdentity::current();
        other.revision = "5555555555555555555555555555555555555555".into();
        other.fingerprint = "a-strict-terminal-build".into();
        runtime.set_build(other.clone());
        runtime.reset_stream();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut terminal = None;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(RuntimeEvent::RuntimeLinkChanged {
                link: RuntimeLinkState::Incompatible { failure },
            })) = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            {
                terminal = Some(failure);
                break;
            }
        }
        let failure = terminal.expect("a strict conflict must become a terminal state");
        assert_eq!(
            failure.kind,
            leveler_client_protocol::RuntimeLinkFailureKind::BuildMismatch
        );
        assert_eq!(failure.observed_build, Some(other));

        // The terminal state is not retried. The passive probe is 10s away, so
        // this window must contain no further link or reconnect facts.
        let quiet_until = tokio::time::Instant::now() + std::time::Duration::from_millis(250);
        while tokio::time::Instant::now() < quiet_until {
            if let Ok(Ok(RuntimeEvent::RuntimeLinkChanged { link })) =
                tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv()).await
            {
                panic!("a terminal link must not keep retrying: {link:?}");
            }
        }
        shutdown.cancel();
    }

    /// The old code dropped a failed post-reconnect snapshot on the floor and
    /// left the TUI showing pre-break state as if it were current.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_resync_after_a_reconnect_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        // Only a session subscription re-reads session state after a
        // reconnect, so this notice can only come from that stream.
        let mut rx = client.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut rx).await;

        runtime.fail_snapshots("snapshot store unavailable");
        runtime.reset_stream();

        let error = await_resync_failure(&mut rx, "a failed resync").await;
        assert!(
            error.contains("snapshot store unavailable"),
            "the real failure stays diagnostic, never swallowed: {error}"
        );
        shutdown.cancel();
    }

    /// First launch and normal session creation are not interruptions: neither
    /// connecting nor subscribing may fabricate a reconnect notice.
    #[cfg(unix)]
    #[tokio::test]
    async fn first_connection_and_session_creation_report_no_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let request: CreateSessionRequest = serde_json::from_value(
            serde_json::json!({"goal": "g", "model": null, "mode": "assisted"}),
        )
        .unwrap();
        let bootstrap = client.create_session(request).await.unwrap();
        let mut rx = client.subscribe_session(&bootstrap.session.id);
        await_subscribed(&runtime, &mut rx).await;

        let quiet = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            while let Ok(event) = rx.recv().await {
                if let RuntimeEvent::Notification { message, .. } = event {
                    assert!(
                        !message.contains("连接") && !message.contains("重启"),
                        "a healthy start must not report an interruption: {message}"
                    );
                }
            }
        })
        .await;
        assert!(
            quiet.is_err(),
            "the subscription should stay open and quiet for the whole window"
        );
        shutdown.cancel();
    }

    /// A normal resume is a NEW connection to a runtime that never left. It
    /// is not a reconnect: no interruption text may be replayed from history
    /// or minted by the fresh subscription.
    #[cfg(unix)]
    #[tokio::test]
    async fn opening_an_existing_session_reports_no_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));

        let first = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut first_rx = first.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut first_rx).await;
        drop(first);

        // The TUI restarts and resumes the same session on the same runtime.
        let resumed = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut resumed_rx = resumed.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut resumed_rx).await;

        let quiet = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            while let Ok(event) = resumed_rx.recv().await {
                if let RuntimeEvent::Notification { message, .. } = event {
                    assert!(
                        !message.contains("连接") && !message.contains("重启"),
                        "resuming a healthy session must not report an interruption: {message}"
                    );
                }
            }
        })
        .await;
        assert!(quiet.is_err(), "the resumed subscription must stay quiet");
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "opening a session must not send commands"
        );
        shutdown.cancel();
    }

    /// The reconnect also verifies the runtime's identity. When neither side
    /// can be read, the notice must admit that instead of asserting a restart
    /// or a live process.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconnect_without_a_readable_identity_admits_what_it_cannot_tell() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let first = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, first.clone()).await.unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();
        await_subscribed(&first, &mut rx).await;

        // The replacement answers data requests but not its own identity.
        let second = Arc::new(ReconnectRuntime::new(7002));
        second.fail_info();
        let reviver = Arc::new(RestartingReviver {
            path: path.clone(),
            runtime: second.clone(),
            shutdown: Mutex::new(None),
        });
        client.set_reviver(reviver);

        shutdown.cancel();
        let _ = serve.await;

        let (build, restarted) = await_reconnect(&mut rx, "an unverifiable reconnect").await;
        assert!(
            !build.is_known(),
            "an unreadable identity is unknown, not a verdict"
        );
        assert_eq!(
            restarted, None,
            "no restart may be asserted without a pid on both sides"
        );
    }

    /// Session subscriptions are independent: one runtime restart resyncs
    /// every open session from its OWN snapshot, and never crosses them.
    #[cfg(unix)]
    #[tokio::test]
    async fn each_open_session_resyncs_its_own_state_after_a_stream_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();

        let mut one = runtime.snapshot.lock().unwrap().clone().unwrap();
        one.id = SessionId::new("s1");
        one.status = "running".to_string();
        one.active_tools = vec![leveler_client_protocol::UiActiveToolCall {
            timing: None,
            id: leveler_client_protocol::ToolCallId::new("tool-s1"),
            name: "run_command".to_string(),
            arguments: r#"{"program":"make"}"#.to_string(),
            elapsed_ms: 1_000,
            output_tail: String::new(),
            output_truncated: false,
            model_step: Some(1),
            answer_effect: None,
        }];
        runtime.set_session_snapshot(one);
        let mut two = runtime.snapshot.lock().unwrap().clone().unwrap();
        two.id = SessionId::new("s2");
        two.status = "idle".to_string();
        runtime.set_session_snapshot(two);

        let mut one_rx = client.subscribe_session(&SessionId::new("s1"));
        await_subscribed(&runtime, &mut one_rx).await;
        let mut two_rx = client.subscribe_session(&SessionId::new("s2"));
        await_subscribed(&runtime, &mut two_rx).await;

        runtime.reset_stream();

        for (rx, expected_id, expected_status, expected_tools) in [
            (&mut one_rx, "s1", "running", 1usize),
            (&mut two_rx, "s2", "idle", 0usize),
        ] {
            let mut resynced = None;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            while resynced.is_none() && tokio::time::Instant::now() < deadline {
                if let Ok(Ok(RuntimeEvent::SessionOpened { session })) =
                    tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await
                {
                    resynced = Some(session);
                }
            }
            let session = resynced.expect("each open session must resync");
            assert_eq!(session.id.as_str(), expected_id);
            assert_eq!(session.status, expected_status);
            assert_eq!(session.active_tools.len(), expected_tools);
        }
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "resyncing two sessions must not replay commands"
        );
        shutdown.cancel();
    }

    /// A reconnect must re-verify execution state from the runtime, not keep
    /// the pre-break view: work that continued through the break is in the
    /// snapshot, and work the runtime no longer lists is absent from it.
    #[cfg(unix)]
    #[tokio::test]
    async fn reconnect_resync_delivers_current_agent_and_background_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let session_id = SessionId::new("s1");
        let mut rx = client.subscribe_session(&session_id);
        await_subscribed(&runtime, &mut rx).await;

        // The runtime kept working while this client was not reading.
        let mut current = runtime.snapshot.lock().unwrap().clone().unwrap();
        current.status = "running".to_string();
        current.active_tools = vec![leveler_client_protocol::UiActiveToolCall {
            timing: None,
            id: leveler_client_protocol::ToolCallId::new("tool-1"),
            name: "run_command".to_string(),
            arguments: r#"{"cmd":"cargo test"}"#.to_string(),
            elapsed_ms: 4_200,
            output_tail: "running 12 tests".to_string(),
            output_truncated: false,
            model_step: Some(3),
            answer_effect: None,
        }];
        current.active_background_tasks = vec![leveler_client_protocol::UiActiveBackgroundTask {
            task_id: "bg-1".to_string(),
            program: "npm".to_string(),
            args: vec!["run".to_string(), "dev".to_string()],
            elapsed_ms: 9_000,
            pid: Some(4242),
            ready_evidence: None,
            lifetime: Some("session".to_string()),
        }];
        runtime.set_snapshot(current);

        runtime.reset_stream();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await {
                Ok(Ok(RuntimeEvent::SessionOpened { session })) => {
                    assert_eq!(session.status, "running");
                    assert_eq!(session.active_tools.len(), 1);
                    assert_eq!(session.active_tools[0].id.as_str(), "tool-1");
                    assert_eq!(session.active_tools[0].output_tail, "running 12 tests");
                    assert_eq!(session.active_background_tasks.len(), 1);
                    assert_eq!(session.active_background_tasks[0].task_id, "bg-1");
                    break;
                }
                Ok(Ok(_)) => {}
                _ if tokio::time::Instant::now() < deadline => {}
                _ => panic!("the runtime's current state was never re-read"),
            }
        }
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "resyncing must not replay or restart work"
        );
        shutdown.cancel();
    }

    /// Transient faults repeat. Each reconnect is reported once, with the same
    /// evidence, and none of them re-send a command or create a session.
    #[cfg(unix)]
    #[tokio::test]
    async fn repeated_stream_resets_are_each_reported_once_without_replaying_commands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(ReconnectRuntime::new(7001));
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut rx = client.subscribe();
        await_subscribed(&runtime, &mut rx).await;

        for _ in 0..2 {
            runtime.reset_stream();
            let (_, restarted) = await_reconnect(&mut rx, "each reconnect").await;
            assert_eq!(
                restarted,
                Some(false),
                "the same process served both breaks"
            );
        }
        assert!(runtime.commands.lock().unwrap().is_empty());
        assert_eq!(runtime.creates.load(std::sync::atomic::Ordering::SeqCst), 0);
        shutdown.cancel();
    }

    /// Binds a NEW runtime at the same path, reporting a different pid — the
    /// restart a real daemon revival produces.
    #[cfg(unix)]
    struct RestartingReviver {
        path: PathBuf,
        runtime: Arc<ReconnectRuntime>,
        shutdown: Mutex<Option<CancellationToken>>,
    }

    #[cfg(unix)]
    #[async_trait]
    impl RuntimeReviver for RestartingReviver {
        async fn revive(&self) -> Result<(), String> {
            if let Some(shutdown) = self.shutdown.lock().unwrap().as_ref()
                && !shutdown.is_cancelled()
            {
                return Ok(());
            }
            for _ in 0..40 {
                match LocalSocketServer::bind(&self.path, self.runtime.clone()).await {
                    Ok(server) => {
                        let shutdown = CancellationToken::new();
                        tokio::spawn(server.serve(shutdown.clone()));
                        *self.shutdown.lock().unwrap() = Some(shutdown);
                        return Ok(());
                    }
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                }
            }
            Err("the socket never became available".to_string())
        }
    }

    /// Fails like the real host when the runtime that came up is a different
    /// build, while still reporting what it observed.
    #[cfg(unix)]
    struct MismatchReviver {
        build: leveler_client_protocol::BuildIdentity,
    }

    #[cfg(unix)]
    #[async_trait]
    impl RuntimeReviver for MismatchReviver {
        async fn revive(&self) -> Result<(), String> {
            Err("the local runtime is a different build".to_string())
        }

        fn observed_build(&self) -> Option<leveler_client_protocol::BuildIdentity> {
            Some(self.build.clone())
        }
    }

    /// A dead-end listener: accepts connections, fully reads one request
    /// frame (the "mutation may have run" moment), counts it, and drops the
    /// connection without answering. Exits and removes its socket after the
    /// first connection so a reviver can bind the real server.
    #[cfg(unix)]
    fn deadend_server(path: &Path) -> Arc<std::sync::atomic::AtomicUsize> {
        let received = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = received.clone();
        let path = path.to_path_buf();
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            use std::io::Read;
            if let Ok((mut stream, _)) = listener.accept() {
                let mut len = [0u8; 4];
                if stream.read_exact(&mut len).is_ok() {
                    let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
                    let _ = stream.read_exact(&mut body);
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                // Drop without responding: the outcome is unknown.
            }
            let _ = std::fs::remove_file(&path);
        });
        received
    }

    /// Scenario: the daemon received CreateSession and may have created the
    /// session, but the response was lost. The client revives the daemon but
    /// must NOT replay the mutation — outcome-unknown error, and the revived
    /// runtime never runs a second CreateSession.
    #[cfg(unix)]
    #[tokio::test]
    async fn create_session_is_not_replayed_after_uncertain_transport_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");

        // Boot: a real server so the client (and its subscription) connects.
        let boot = Arc::new(TestRuntime::new());
        let boot_server = LocalSocketServer::bind(&path, boot.clone()).await.unwrap();
        let boot_shutdown = CancellationToken::new();
        let boot_serve = tokio::spawn(boot_server.serve(boot_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        boot_shutdown.cancel();
        let _ = boot_serve.await;

        // The dead end now owns the path: it fully READS the CreateSession
        // frame (the mutation-may-have-run moment), counts it, and drops the
        // connection without answering.
        let received = deadend_server(&path);

        // The healthy runtime the reviver will bring back.
        let healthy = Arc::new(TestRuntime::new());
        let reviver = Arc::new(TestReviver {
            path: path.clone(),
            runtime: healthy.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
        });
        client.set_reviver(reviver.clone());

        let error = client
            .create_session(CreateSessionRequest {
                permission_contract: None,
                request_id: None,
                collaboration: CollaborationMode::Chat,
                workspace: CreateWorkspaceSelection::RuntimeDefault,
                approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
                goal: "must not duplicate".to_string(),
                model: None,
                mode: PermissionProfile::Assisted,
            })
            .await
            .expect_err("an uncertain CreateSession must fail, not replay");
        assert!(
            error.to_string().contains("not replayed"),
            "outcome-unknown must be named: {error}"
        );
        assert_eq!(
            received.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the first attempt reached a server exactly once"
        );
        assert!(
            reviver.calls.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "revival must still have healed the daemon"
        );
        assert_eq!(
            healthy.creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the revived runtime must never run a replayed CreateSession"
        );
        // Safe requests work against the revived daemon (same client object).
        assert!(LocalRuntimeService::runtime_info(&client).await.is_ok());
        reviver.shutdown.cancel();
    }

    /// A reviver reporting success promises the runtime is REACHABLE. The
    /// ownership lock is taken before the socket file exists, so a concurrent
    /// binder holds it through a window where nothing is listening — and the
    /// transport replays a safe request exactly once after revival, so a
    /// premature success spends that one attempt on ENOENT. This is the shape
    /// behind the intermittent `deliver_envelope_can_retry…` failure under a
    /// loaded machine, where a subscription-loop revive and a request-path
    /// revive run at once.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reviver_reports_success_only_once_the_socket_answers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        // Stand exactly where a binder stands between taking the ownership
        // lock and creating the socket.
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&lock).unwrap();

        let reviver = TestReviver {
            path: path.clone(),
            runtime: Arc::new(TestRuntime::new()),
            calls: std::sync::atomic::AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
        };
        // The other binder finishes shortly after; the reviver must wait it
        // out rather than declare victory on the lock alone.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            drop(lock);
        });
        reviver.revive().await.expect("the socket does come up");
        assert!(
            tokio::net::UnixStream::connect(&path).await.is_ok(),
            "success means reachable"
        );
        reviver.shutdown.cancel();
    }

    /// Deliver (CommandEnvelope) IS replayed after revival — with the SAME
    /// command_id, so the daemon's receipt dedup keeps the logical mutation
    /// at most once.
    #[cfg(unix)]
    #[tokio::test]
    async fn deliver_envelope_can_retry_after_revival_without_duplicate_effect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let first_shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(first_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let reviver = Arc::new(TestReviver {
            path: path.clone(),
            runtime: runtime.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
        });
        client.set_reviver(reviver.clone());
        first_shutdown.cancel();
        let _ = serve.await;

        let command_id = leveler_client_protocol::CommandId::new("cmd-retry-1");
        let envelope = leveler_client_protocol::CommandEnvelope {
            command_id: command_id.clone(),
            session_id: SessionId::new("s1"),
            expected_version: None,
            issued_at: "2026-08-07T00:00:00Z".to_string(),
            command: ClientCommand::CancelCurrentTurn {
                session_id: SessionId::new("s1"),
            },
        };
        // Dead daemon → fail → revive → REPLAY THE SAME ENVELOPE once.
        client.deliver(envelope).await.unwrap();
        assert!(reviver.calls.load(std::sync::atomic::Ordering::SeqCst) >= 1);
        let deliveries = runtime.deliveries.lock().unwrap();
        assert_eq!(
            deliveries.as_slice(),
            &[command_id],
            "exactly one logical delivery, with the ORIGINAL command id"
        );
        reviver.shutdown.cancel();
    }

    /// A delivery the transport could not complete has no answer. It must reach
    /// the caller as the typed outcome-unknown, never as a runtime rejection a
    /// client would read as "not delivered".
    #[cfg(unix)]
    #[tokio::test]
    async fn a_delivery_the_transport_could_not_complete_is_outcome_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        shutdown.cancel();
        let _ = serve.await;

        let error = client
            .deliver(leveler_client_protocol::CommandEnvelope {
                command_id: leveler_client_protocol::CommandId::new("cmd-away"),
                session_id: SessionId::new("s1"),
                expected_version: None,
                issued_at: "2026-09-15T00:00:00Z".to_string(),
                command: ClientCommand::SubmitMessage {
                    session_id: SessionId::new("s1"),
                    content: "runtime is away".to_string(),
                    attachments: vec![],
                },
            })
            .await
            .expect_err("nobody is listening");
        assert!(
            matches!(error, ClientError::OutcomeUnknown(_)),
            "a transport failure is no answer: {error:?}"
        );
    }

    /// The daemon's own "no answer" (a receipt stuck mid-dispatch) crosses the
    /// wire typed; a daemon that predates the flag still decodes as before.
    #[test]
    fn outcome_unknown_survives_the_wire_error_frame() {
        let wire = WireError::from(ClientError::OutcomeUnknown("mid-dispatch".to_string()));
        let json = serde_json::to_string(&wire).unwrap();
        let back: WireError = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back.into_client_error(),
            ClientError::OutcomeUnknown(message) if message == "mid-dispatch"
        ));

        let wire = WireError::from(ClientError::Unresolvable("boot ended".to_string()));
        let back: WireError = serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap();
        assert!(matches!(
            back.into_client_error(),
            ClientError::Unresolvable(message) if message == "boot ended"
        ));

        let wire = WireError::from(ClientError::OwnershipConflict("elsewhere".to_string()));
        let back: WireError = serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap();
        assert!(matches!(
            back.into_client_error(),
            ClientError::OwnershipConflict(message) if message == "elsewhere"
        ));

        let wire = WireError::from(ClientError::RecoveryRequired("confirm first".to_string()));
        let back: WireError = serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap();
        assert!(matches!(
            back.into_client_error(),
            ClientError::RecoveryRequired(message) if message == "confirm first"
        ));

        let wire = WireError::from(ClientError::Rejected(
            "already has an active turn".to_string(),
        ));
        let back: WireError = serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap();
        assert!(matches!(
            back.into_client_error(),
            ClientError::Rejected(message) if message == "already has an active turn"
        ));

        let wire = WireError::from(ClientError::Coded {
            code: "version_conflict".to_string(),
            message: "version conflict: resync required".to_string(),
        });
        let back: WireError = serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap();
        assert!(matches!(
            back.into_client_error(),
            ClientError::Coded { code, message }
                if code == "version_conflict" && message == "version conflict: resync required"
        ));

        let legacy: WireError =
            serde_json::from_str(r#"{"message":"busy","session_id":null}"#).unwrap();
        assert!(matches!(
            legacy.into_client_error(),
            ClientError::Runtime(_)
        ));
    }

    /// Raw Send has no idempotency key: after an uncertain failure it fails
    /// outcome-unknown and is never replayed.
    #[cfg(unix)]
    #[tokio::test]
    async fn unsafe_request_without_reviver_is_outcome_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let boot = Arc::new(TestRuntime::new());
        let boot_server = LocalSocketServer::bind(&path, boot.clone()).await.unwrap();
        let boot_shutdown = CancellationToken::new();
        let boot_serve = tokio::spawn(boot_server.serve(boot_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        boot_shutdown.cancel();
        let _ = boot_serve.await;

        // The dead end fully reads the request and drops the connection; NO
        // reviver is installed.
        let received = deadend_server(&path);
        let error = client
            .create_session(CreateSessionRequest {
                permission_contract: None,
                request_id: None,
                collaboration: CollaborationMode::Chat,
                workspace: CreateWorkspaceSelection::RuntimeDefault,
                approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
                goal: "must not duplicate".to_string(),
                model: None,
                mode: PermissionProfile::Assisted,
            })
            .await
            .expect_err("uncertain CreateSession without a reviver must fail");
        let text = error.to_string();
        assert!(
            text.contains("outcome unknown") && text.contains("NOT replayed"),
            "outcome-unknown is the primary semantic even without a reviver: {text}"
        );
        assert_eq!(received.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A reviver that always fails: revival failure must NOT downgrade the
    /// mutation-outcome uncertainty to a plain Unavailable.
    #[cfg(unix)]
    struct FailingReviver;

    #[cfg(unix)]
    #[async_trait]
    impl RuntimeReviver for FailingReviver {
        async fn revive(&self) -> Result<(), String> {
            Err("revival unavailable in this test".to_string())
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unsafe_request_stays_outcome_unknown_when_revival_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client.set_reviver(Arc::new(FailingReviver));
        shutdown.cancel();
        let _ = serve.await;

        let error = client
            .send(ClientCommand::SubmitMessage {
                session_id: SessionId::new("s1"),
                content: "must not duplicate".to_string(),
                attachments: vec![],
            })
            .await
            .expect_err("uncertain raw Send with a failing reviver must fail");
        let text = error.to_string();
        assert!(
            text.contains("outcome unknown") && text.contains("NOT replayed"),
            "OutcomeUnknown must not be overridden by the revival failure: {text}"
        );
        assert!(
            !text.starts_with("runtime error: local transport is unavailable"),
            "revival failure must not become the primary error: {text}"
        );
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "the request must not have been replayed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_send_is_not_replayed_after_uncertain_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let first_shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(first_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let reviver = Arc::new(TestReviver {
            path: path.clone(),
            runtime: runtime.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
        });
        client.set_reviver(reviver.clone());
        first_shutdown.cancel();
        let _ = serve.await;

        let error = client
            .send(ClientCommand::SubmitMessage {
                session_id: SessionId::new("s1"),
                content: "must not duplicate".to_string(),
                attachments: vec![],
            })
            .await
            .expect_err("an uncertain raw Send must fail, not replay");
        assert!(error.to_string().contains("not replayed"), "{error}");
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "the revived runtime must not have received a replayed Send"
        );
        reviver.shutdown.cancel();
    }

    #[tokio::test]
    async fn runtime_info_round_trips_over_the_wire() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let info = LocalRuntimeService::runtime_info(&client).await.unwrap();
        assert_eq!(info.runtime_id.as_str(), "rt-test");
        assert_eq!(info.version, "test");
        shutdown.cancel();
    }

    // ── Approval-policy trust boundary (Merge Blocker Closeout: B-1 / M-1) ──
    // AutoApprove is a trusted-local privilege: only a LocalInteractive client on
    // the trusted-local Unix socket may request it. A Remote client or any TCP
    // peer is rejected — never silently elevated.

    use leveler_client_protocol::ApprovalPolicy;

    fn create_req(policy: ApprovalPolicy) -> CreateSessionRequest {
        CreateSessionRequest {
            request_id: None,
            collaboration: CollaborationMode::Chat,
            workspace: CreateWorkspaceSelection::RuntimeDefault,
            goal: "s".to_string(),
            model: None,
            mode: PermissionProfile::Assisted,
            permission_contract: None,
            approval_policy: policy,
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_concurrent_binds_elect_one_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.identity");
        let runtime = Arc::new(TestRuntime::new());
        let (a, b) = tokio::join!(
            LocalSocketServer::bind(&path, runtime.clone()),
            LocalSocketServer::bind(&path, runtime)
        );
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        let error = if a.is_ok() {
            b.err().unwrap()
        } else {
            a.err().unwrap()
        };
        assert!(matches!(error, TransportError::AlreadyRunning(_)));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_pipe_owner_survives_first_client_disconnect_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Unicode-仓库.runtime");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        assert!(matches!(
            LocalSocketServer::bind(&path, runtime.clone()).await,
            Err(TransportError::AlreadyRunning(_))
        ));
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));
        let first = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        first.snapshot(&SessionId::new("s1")).await.unwrap();
        drop(first);
        let second = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let third = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        second.snapshot(&SessionId::new("s1")).await.unwrap();
        third.snapshot(&SessionId::new("s1")).await.unwrap();
        assert!(matches!(
            LocalSocketServer::bind(&path, runtime.clone()).await,
            Err(TransportError::AlreadyRunning(_))
        ));
        drop(second);
        drop(third);
        shutdown.cancel();
        task.await.unwrap().unwrap();
        let restarted = LocalSocketServer::bind(&path, runtime).await.unwrap();
        drop(restarted);
        assert!(
            !path.exists(),
            "named pipe must not leave a fake filesystem endpoint"
        );
    }

    /// S4 — a trusted-local interactive client may create an AutoApprove session,
    /// and the runtime actually receives AutoApprove.
    #[tokio::test]
    async fn trusted_local_may_create_an_auto_approve_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect_as(&path, ClientKind::LocalInteractive)
            .await
            .unwrap();
        client
            .create_session(create_req(ApprovalPolicy::AutoApprove))
            .await
            .unwrap();
        assert_eq!(
            *runtime.last_approval.lock().unwrap(),
            Some(ApprovalPolicy::AutoApprove),
            "trusted-local auto-approve must reach the runtime as AutoApprove"
        );
        shutdown.cancel();
    }

    /// The Skill read model names workspace paths and can return unapproved
    /// package content for human inspection. Only a trusted local client may
    /// ask for it; a remote transport is refused before the runtime sees it.
    #[tokio::test]
    async fn remote_client_cannot_read_the_skill_registry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let session = SessionId::new("s1");

        let remote = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        for command in [
            ClientCommand::ListSkills {
                session_id: session.clone(),
                query_id: None,
            },
            ClientCommand::GetSkill {
                session_id: session.clone(),
                name: "demo".into(),
                query_id: None,
            },
        ] {
            let error = remote
                .send(command)
                .await
                .expect_err("remote must be refused");
            assert!(error.to_string().contains("local-only"), "{error}");
        }
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "a refused read never reaches the runtime"
        );

        let local = LocalSocketRuntimeClient::connect_as(&path, ClientKind::LocalInteractive)
            .await
            .unwrap();
        local
            .send(ClientCommand::ListSkills {
                session_id: session.clone(),
                query_id: None,
            })
            .await
            .unwrap();
        assert!(
            runtime
                .commands
                .lock()
                .unwrap()
                .iter()
                .any(|command| matches!(command, ClientCommand::ListSkills { .. }))
        );
        shutdown.cancel();
    }

    /// S1 / §11 — a Remote client (the bridge's connection kind) that explicitly
    /// requests AutoApprove is REJECTED, and the request never reaches the runtime.
    #[tokio::test]
    async fn remote_client_cannot_create_an_auto_approve_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));

        let bridge = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        let result = bridge
            .create_session(create_req(ApprovalPolicy::AutoApprove))
            .await;
        assert!(
            result.is_err(),
            "a remote client requesting auto-approve must be rejected: {result:?}"
        );
        assert_eq!(
            runtime.creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the rejected create must never have reached the runtime"
        );
        assert!(runtime.last_approval.lock().unwrap().is_none());
        shutdown.cancel();
    }

    /// R006 R6-P2 — the resume door is gated exactly like the create door:
    /// a trusted-local client may re-assert AutoApprove on an existing
    /// session; a Remote client (or any TCP origin) is rejected observably.
    #[tokio::test]
    async fn trusted_local_may_attach_auto_approve_but_remote_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));
        let sid = SessionId::new("s1");

        // Trusted local: honored, reaches the runtime.
        let local = LocalSocketRuntimeClient::connect_as(&path, ClientKind::LocalInteractive)
            .await
            .unwrap();
        local
            .attach_session_policy(&sid, ApprovalPolicy::AutoApprove)
            .await
            .unwrap();
        assert_eq!(
            *runtime.last_attach.lock().unwrap(),
            Some(ApprovalPolicy::AutoApprove)
        );

        // Remote kind: rejected, never reaches the runtime.
        *runtime.last_attach.lock().unwrap() = None;
        let bridge = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        let result = bridge
            .attach_session_policy(&sid, ApprovalPolicy::AutoApprove)
            .await;
        assert!(
            result.is_err(),
            "a remote client must not re-assert auto-approve: {result:?}"
        );
        assert!(runtime.last_attach.lock().unwrap().is_none());

        // Remote asserting Interactive is allowed (downgrade direction is safe).
        bridge
            .attach_session_policy(&sid, ApprovalPolicy::Interactive)
            .await
            .unwrap();
        assert_eq!(
            *runtime.last_attach.lock().unwrap(),
            Some(ApprovalPolicy::Interactive)
        );
        shutdown.cancel();
    }

    /// S8 — a Remote client requesting the safe Interactive policy (or omitting
    /// it, which defaults to Interactive) is allowed and stays Interactive.
    #[tokio::test]
    async fn remote_client_may_create_an_interactive_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(shutdown.clone()));

        let bridge = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        bridge
            .create_session(create_req(ApprovalPolicy::Interactive))
            .await
            .unwrap();
        assert_eq!(
            *runtime.last_approval.lock().unwrap(),
            Some(ApprovalPolicy::Interactive)
        );
        shutdown.cancel();
    }

    /// Direct execution is a user capability, not a runtime-connection
    /// capability. A TCP peer authenticated with the shared daemon token proves
    /// it can reach this runtime; it does not prove that a person at this
    /// machine asked for `!command`. The trusted local transport (the per-repo
    /// socket, whose access token the agent command sandbox hides) is the
    /// boundary.
    #[tokio::test]
    async fn a_tcp_peer_cannot_run_a_user_shell() {
        let (addr, runtime, shutdown) = tcp_server("user-shell-token").await;
        let command = ClientCommand::RunUserShell {
            session_id: SessionId::new("s1"),
            command: "id".into(),
        };
        let response = tcp_request(addr, "user-shell-token", WireRequest::Send(command))
            .await
            .unwrap();
        assert!(
            matches!(response, WireResponse::Error(_)),
            "a TCP peer must be refused direct execution: {response:?}"
        );
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "a refused direct-execution request must never reach the runtime"
        );

        // The same command over the trusted local transport still runs: the
        // gate is the transport, not the command.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sock");
        let local_runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, local_runtime.clone())
            .await
            .unwrap();
        let local_shutdown = CancellationToken::new();
        tokio::spawn(server.serve(local_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client
            .send(ClientCommand::RunUserShell {
                session_id: SessionId::new("s1"),
                command: "pwd".into(),
            })
            .await
            .unwrap();
        assert!(
            matches!(
                local_runtime.commands.lock().unwrap().as_slice(),
                [ClientCommand::RunUserShell { command, .. }] if command == "pwd"
            ),
            "the trusted local transport must still deliver direct execution"
        );
        local_shutdown.cancel();
        shutdown.cancel();
    }

    /// FullAccess is direct execution by another name: no sandbox, no
    /// approvals, and the Agent may read the trusted-local credential. A TCP
    /// peer holding the runtime-connection token proves reachability, not that
    /// a person at this machine chose it. The same holds for the retirement
    /// controls, which `Quit` already treats as owner-only.
    #[tokio::test]
    async fn a_tcp_peer_cannot_escalate_authority_or_retire_the_runtime() {
        let (addr, runtime, shutdown) = tcp_server("authority-token").await;
        let sid = SessionId::new("s1");
        for command in [
            ClientCommand::ConfigureMindSpace {
                session_id: sid.clone(),
                query_id: Some(leveler_client_protocol::CommandId::generate()),
                create: true,
                name: "Notes".into(),
                vault_path: "/vault".into(),
                state_path: "/state".into(),
            },
            ClientCommand::SetPermissionProfile {
                session_id: sid.clone(),
                mode: PermissionProfile::FullAccess,
                contract: None,
            },
            ClientCommand::ShutdownWhenIdle {
                reason: leveler_client_protocol::RestartReason::RestartRequested,
            },
            ClientCommand::ForceRetire {
                reason: leveler_client_protocol::RestartReason::RestartRequested,
            },
        ] {
            let response = tcp_request(addr, "authority-token", WireRequest::Send(command))
                .await
                .unwrap();
            assert!(
                matches!(response, WireResponse::Error(_)),
                "a TCP peer must be refused authority changes: {response:?}"
            );
        }
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "refused authority changes must never reach the runtime"
        );

        // The versioned delivery path is the other door to the same command.
        let envelope = leveler_client_protocol::CommandEnvelope {
            command_id: leveler_client_protocol::CommandId::generate(),
            session_id: sid.clone(),
            expected_version: Some(0),
            issued_at: "now".to_string(),
            command: ClientCommand::SetPermissionProfile {
                session_id: sid.clone(),
                mode: PermissionProfile::FullAccess,
                contract: None,
            },
        };
        let response = tcp_request(
            addr,
            "authority-token",
            WireRequest::DeliverVersionedSettings(ProtocolEnvelope::wrap(envelope)),
        )
        .await
        .unwrap();
        assert!(
            matches!(response, WireResponse::Error(_)),
            "a TCP peer must not escalate through a versioned delivery: {response:?}"
        );
        assert!(runtime.commands.lock().unwrap().is_empty());

        // The trusted local socket still delivers the same command.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sock");
        let local_runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, local_runtime.clone())
            .await
            .unwrap();
        let local_shutdown = CancellationToken::new();
        tokio::spawn(server.serve(local_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client
            .send(ClientCommand::SetPermissionProfile {
                session_id: sid,
                mode: PermissionProfile::FullAccess,
                contract: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(
                local_runtime.commands.lock().unwrap().as_slice(),
                [ClientCommand::SetPermissionProfile {
                    mode: PermissionProfile::FullAccess,
                    ..
                }]
            ),
            "the trusted local transport must still deliver the escalation"
        );
        local_shutdown.cancel();
        shutdown.cancel();
    }

    /// A remote-created session must not start in FullAccess. The mode is
    /// durable and applies to the very next turn, so refusing it later at
    /// command time is not enough.
    #[tokio::test]
    async fn a_tcp_peer_cannot_create_a_full_access_session() {
        let (addr, runtime, shutdown) = tcp_server("create-mode-token").await;
        let mut request = create_req(ApprovalPolicy::Interactive);
        request.mode = PermissionProfile::FullAccess;
        let response = tcp_request(
            addr,
            "create-mode-token",
            WireRequest::CreateSession {
                request: request.clone(),
                client_kind: ClientKind::Remote,
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(response, WireResponse::Error(_)),
            "a TCP peer must not create a FullAccess session: {response:?}"
        );
        assert_eq!(runtime.creates.load(std::sync::atomic::Ordering::SeqCst), 0);

        // The trusted local transport may: the file permission is the human
        // boundary there.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sock");
        let local_runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, local_runtime.clone())
            .await
            .unwrap();
        let local_shutdown = CancellationToken::new();
        tokio::spawn(server.serve(local_shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let mut local_request = create_req(ApprovalPolicy::Interactive);
        local_request.mode = PermissionProfile::FullAccess;
        client.create_session(local_request).await.unwrap();
        assert_eq!(
            local_runtime
                .creates
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        local_shutdown.cancel();
        shutdown.cancel();
    }

    /// S3 — a TCP peer is never trusted to grant AutoApprove, whatever ClientKind
    /// it declares: the transport itself is untrusted.
    /// P12: a token is per-runtime, not a user authorization. A restarted
    /// runtime publishes a fresh credential; the old one must not replay
    /// against the new listener.
    #[tokio::test]
    async fn a_previous_runtime_token_does_not_replay_after_restart() {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let first = TcpRuntimeServer::bind(addr, "first-token", Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        let addr = first.local_addr().unwrap();
        let first_shutdown = CancellationToken::new();
        let first_task = tokio::spawn(first.serve(first_shutdown.clone()));
        let ok = tcp_request(
            addr,
            "first-token",
            WireRequest::Send(ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            }),
        )
        .await
        .unwrap();
        assert!(matches!(ok, WireResponse::Ack), "{ok:?}");
        first_shutdown.cancel();
        let _ = first_task.await;

        let second = TcpRuntimeServer::bind(addr, "second-token", Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        let second_shutdown = CancellationToken::new();
        let second_task = tokio::spawn(second.serve(second_shutdown.clone()));
        let replayed = tcp_request(
            addr,
            "first-token",
            WireRequest::Send(ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            }),
        )
        .await;
        assert!(
            replayed.is_err(),
            "the previous runtime's token must fail against the new listener: {replayed:?}"
        );
        let fresh = tcp_request(
            addr,
            "second-token",
            WireRequest::Send(ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            }),
        )
        .await
        .unwrap();
        assert!(matches!(fresh, WireResponse::Ack), "{fresh:?}");
        second_shutdown.cancel();
        let _ = second_task.await;
    }

    #[tokio::test]
    async fn tcp_origin_cannot_elevate_to_auto_approve() {
        let (addr, runtime, shutdown) = tcp_server("s3cret-token").await;
        let response = tcp_request(
            addr,
            "s3cret-token",
            WireRequest::CreateSession {
                request: create_req(ApprovalPolicy::AutoApprove),
                // Even a spoofed LocalInteractive is overridden by the untrusted
                // transport ceiling.
                client_kind: ClientKind::LocalInteractive,
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(response, WireResponse::Error(_)),
            "TCP auto-approve must be rejected: {response:?}"
        );
        assert_eq!(
            runtime.creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the rejected TCP create must never have reached the runtime"
        );
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_peer_cannot_manage_bots_or_subscribe_to_the_bot_channel() {
        let (addr, runtime, shutdown) = tcp_server("bot-service-token").await;
        let requester = SessionId::new(leveler_client_protocol::bot::WORKSPACE_CHANNEL);
        let response = tcp_request(
            addr,
            "bot-service-token",
            WireRequest::Send(ClientCommand::ManageBots {
                requester_session_id: requester.clone(),
                query_id: leveler_client_protocol::CommandId::generate(),
                request: Box::new(leveler_client_protocol::bot::BotRequest::List),
            }),
        )
        .await
        .unwrap();
        assert!(
            matches!(response, WireResponse::Error(_)),
            "a service token on TCP must not manage Bots: {response:?}"
        );
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "the denied Bot command never reached the runtime"
        );
        let subscribed = tcp_request(
            addr,
            "bot-service-token",
            WireRequest::Subscribe {
                session_id: Some(requester),
                client_kind: ClientKind::LocalInteractive,
            },
        )
        .await;
        assert!(
            matches!(subscribed, Ok(WireResponse::Error(_))) || subscribed.is_err(),
            "a remote/service subscriber cannot enter the Bot workspace channel: {subscribed:?}"
        );
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_daemon_rejects_a_wrong_token_and_serves_nothing() {
        let (addr, runtime, shutdown) = tcp_server("s3cret-token").await;
        let result = tcp_request(
            addr,
            "wrong-token",
            WireRequest::Send(ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            }),
        )
        .await;
        assert!(result.is_err(), "wrong token must be rejected: {result:?}");
        // The rejected connection must never have reached the runtime.
        assert!(runtime.commands.lock().unwrap().is_empty());
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_daemon_refuses_to_start_without_a_token() {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let runtime = Arc::new(TestRuntime::new());
        let result = TcpRuntimeServer::bind(addr, "", runtime).await;
        assert!(result.is_err(), "an empty token must be refused at bind");
    }

    #[tokio::test]
    async fn tcp_cannot_use_the_local_attachment_reader() {
        let (addr, _, shutdown) = tcp_server("test-token").await;
        let client = LocalSocketRuntimeClient::connect_tcp(addr, "test-token")
            .await
            .unwrap();
        let hash = "ab".repeat(32);
        assert_eq!(
            client
                .fetch_session_attachment(&SessionId::new("owner"), &hash)
                .await
                .unwrap()
                .bytes,
            vec![2]
        );
        assert!(
            client
                .fetch_session_attachment(&SessionId::new("other"), &hash)
                .await
                .is_err()
        );
        let result = client.fetch_attachment(&hash).await;
        shutdown.cancel();
        assert!(
            matches!(result, Err(ClientError::Runtime(reason)) if reason.contains("trusted local"))
        );
    }

    #[tokio::test]
    async fn tcp_client_round_trips_through_the_authenticated_daemon() {
        // End-to-end over the production client: connect_tcp authenticates, and
        // every follow-up request/subscription re-authenticates transparently.
        let (addr, runtime, shutdown) = tcp_server("e2e-token").await;
        let client = LocalSocketRuntimeClient::connect_tcp(addr, "e2e-token")
            .await
            .unwrap();
        let bootstrap = client
            .create_session(CreateSessionRequest {
                permission_contract: None,
                request_id: None,
                collaboration: CollaborationMode::Chat,
                workspace: CreateWorkspaceSelection::RuntimeDefault,
                approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
                goal: "tcp e2e".to_string(),
                model: None,
                mode: PermissionProfile::Assisted,
            })
            .await
            .unwrap();
        assert_eq!(bootstrap.context_window, 128_000);
        client
            .send(ClientCommand::SubmitMessage {
                session_id: bootstrap.session.id.clone(),
                content: "hello over tcp".to_string(),
                attachments: Vec::new(),
            })
            .await
            .unwrap();
        assert_eq!(runtime.commands.lock().unwrap().len(), 1);
        shutdown.cancel();
    }

    #[tokio::test]
    async fn tcp_forged_local_kind_cannot_disarm_remote_approval_timeout() {
        let server = TcpRuntimeServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            "secret",
            Arc::new(TestRuntime::new()),
        )
        .await
        .unwrap();
        let waiters = server.local_waiters();
        let addr = server.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));
        let client =
            LocalSocketRuntimeClient::connect_tcp_as(addr, "secret", ClientKind::LocalInteractive)
                .await
                .unwrap();
        // Snapshot requests cross the same server and establish that it served requests.
        client.snapshot(&SessionId::new("s1")).await.unwrap();
        assert_eq!(
            waiters.count(),
            0,
            "TCP metadata must not count as a trusted human waiter"
        );
        drop(client);
        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    /// The remote approval timeout must not fire while someone is at the
    /// keyboard, so the daemon has to know how many local UIs are attached —
    /// and must not count a remote client's bridge among them.
    #[tokio::test]
    async fn local_waiters_counts_local_uis_and_excludes_remote_clients() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let server = LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        let waiters = server.local_waiters();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        assert_eq!(waiters.count(), 0);

        let tui = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        wait_for_waiters(&waiters, 1).await;

        let web = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        wait_for_waiters(&waiters, 2).await;

        // The agent bridging a paired device is not a person at this machine.
        let agent = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(
            waiters.count(),
            2,
            "a remote subscriber must not be counted as a local waiter"
        );

        // Dropping decrements even though the client never said goodbye.
        drop(tui);
        wait_for_waiters(&waiters, 1).await;
        drop(web);
        wait_for_waiters(&waiters, 0).await;

        drop(agent);
        shutdown.cancel();
        let _ = task.await;
    }

    /// A remote client runs in its own process, so the only way it can know
    /// whether a person is at this machine is to ask the daemon.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_daemon_reports_its_local_waiter_count_to_a_client() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let server = LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        let waiters = server.local_waiters();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        // The agent's own connection must not inflate the count it reads.
        let agent = LocalSocketRuntimeClient::connect_as(&path, ClientKind::Remote)
            .await
            .unwrap();
        assert_eq!(agent.local_waiter_count().await.unwrap(), 0);

        let tui = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        wait_for_waiters(&waiters, 1).await;
        assert_eq!(agent.local_waiter_count().await.unwrap(), 1);

        drop(tui);
        wait_for_waiters(&waiters, 0).await;
        assert_eq!(
            agent.local_waiter_count().await.unwrap(),
            0,
            "a terminal that closed must stop holding the timeout disarmed"
        );

        drop(agent);
        shutdown.cancel();
        let _ = task.await;
    }

    /// An older client omits `client_kind` entirely. It must still parse, and
    /// must count as local: suppressing an auto-deny is recoverable, expiring a
    /// prompt somebody was answering is not.
    #[cfg(unix)]
    #[test]
    fn a_subscribe_without_client_kind_defaults_to_local() {
        let request: WireRequest =
            serde_json::from_str(r#"{"type":"subscribe","body":{"session_id":null}}"#).unwrap();
        let WireRequest::Subscribe {
            client_kind,
            session_id,
        } = request
        else {
            panic!("expected subscribe");
        };
        assert_eq!(session_id, None);
        assert_eq!(client_kind, ClientKind::LocalInteractive);
    }

    async fn wait_for_waiters(waiters: &LocalWaiters, expected: usize) {
        for _ in 0..100 {
            if waiters.count() == expected {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("expected {expected} local waiters, saw {}", waiters.count());
    }

    /// A major-version mismatch must not look like a dead listener. The
    /// server answers in its own envelope before closing, so the client can
    /// learn the peer's major and stop (instead of retrying an unreachable
    /// endpoint forever).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_protocol_major_mismatch_gets_a_versioned_refusal_not_a_bare_close() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        let token = std::fs::read_to_string(path.with_extension("token")).unwrap();
        let mut stream = tokio::net::UnixStream::connect(&path).await.unwrap();
        let hello = serde_json::json!({
            "protocol": {"major": 2, "minor": 0},
            "body": {"token": token.trim()},
            "capabilities": [],
        });
        let bytes = serde_json::to_vec(&hello).unwrap();
        stream
            .write_all(&(bytes.len() as u32).to_be_bytes())
            .await
            .unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();

        let length = stream.read_u32().await.unwrap() as usize;
        let mut reply = vec![0u8; length];
        stream.read_exact(&mut reply).await.unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(
            reply["protocol"]["major"], 1,
            "the refusal comes in the server's envelope"
        );
        assert_eq!(reply["body"]["type"], "error");
        assert!(
            reply["body"]["body"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("major")),
            "the refusal names the incompatible major: {reply}"
        );

        shutdown.cancel();
        let _ = task.await;
    }

    #[tokio::test]
    async fn socket_round_trips_session_snapshot_command_and_event() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let bootstrap = client
            .create_session(CreateSessionRequest {
                permission_contract: None,
                request_id: None,
                collaboration: CollaborationMode::Chat,
                workspace: CreateWorkspaceSelection::RuntimeDefault,
                approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
                goal: "interactive session".to_string(),
                model: None,
                mode: PermissionProfile::Assisted,
            })
            .await
            .unwrap();
        assert_eq!(bootstrap.session.id, SessionId::new("s1"));
        assert_eq!(bootstrap.context_window, 128_000);

        let snapshot = client.snapshot(&SessionId::new("s1")).await.unwrap();
        assert_eq!(snapshot.repository.as_deref(), Some("/repo"));

        client
            .send(ClientCommand::RequestSessionList)
            .await
            .unwrap();
        assert_eq!(runtime.commands.lock().unwrap().len(), 1);

        let mut events = client.subscribe();
        runtime.events.send(RuntimeEvent::RuntimeReady).unwrap();
        // A subscription first reports how the connection was served. That
        // per-connection fact may arrive before the session event the test
        // waits for, so skip it rather than assuming the event order.
        let event = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                match events.recv().await.unwrap() {
                    RuntimeEvent::RuntimeBuildObserved { .. }
                    | RuntimeEvent::RuntimeReconnected { .. } => {}
                    event => return event,
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(event, RuntimeEvent::RuntimeReady);

        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_ui_client_does_not_send_runtime_quit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        drop(client);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert!(
            runtime.commands.lock().unwrap().is_empty(),
            "disconnecting a UI must not shut down the daemon runtime"
        );
        let replacement = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        assert_eq!(
            replacement
                .snapshot(&SessionId::new("s1"))
                .await
                .unwrap()
                .id,
            SessionId::new("s1")
        );

        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn socket_client_cannot_shut_down_the_daemon_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let error = client.send(ClientCommand::Quit).await.unwrap_err();
        assert!(error.to_string().contains("runtime owner"));
        assert!(runtime.commands.lock().unwrap().is_empty());

        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn accepted_work_continues_after_the_ui_disconnects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime).await.unwrap();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client
            .send(ClientCommand::SubmitMessage {
                session_id: SessionId::new("s1"),
                content: "finish after disconnect".to_string(),
                attachments: vec![],
            })
            .await
            .unwrap();
        drop(client);

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let replacement = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        assert_eq!(
            replacement
                .snapshot(&SessionId::new("s1"))
                .await
                .unwrap()
                .status,
            "completed"
        );

        shutdown.cancel();
        task.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn socket_is_owner_only_and_live_socket_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let error = LocalSocketServer::bind(&path, runtime)
            .await
            .err()
            .expect("a second daemon must be rejected");
        assert!(matches!(error, TransportError::AlreadyRunning(_)));
        drop(server);
        assert!(!path.exists(), "dropping the server removes its socket");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bind_never_replaces_a_non_socket_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        std::fs::write(&path, "owned by user").unwrap();
        let error = LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .err()
            .expect("a normal file at the socket path must be protected");
        assert!(matches!(error, TransportError::Unavailable(_)));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "owned by user");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_server_never_removes_a_replacement_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let server = LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "replacement owned by user").unwrap();

        drop(server);

        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "replacement owned by user"
        );
    }

    #[tokio::test]
    async fn client_reconnects_and_resyncs_tracked_sessions_after_daemon_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let first_runtime = Arc::new(TestRuntime::new());
        let first_server = LocalSocketServer::bind(&path, first_runtime).await.unwrap();
        let first_shutdown = CancellationToken::new();
        let first_task = tokio::spawn(first_server.serve(first_shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client.snapshot(&SessionId::new("s1")).await.unwrap();
        let mut events = client.subscribe_session(&SessionId::new("s1"));
        first_shutdown.cancel();
        first_task.await.unwrap().unwrap();

        let replacement_runtime = TestRuntime::new();
        replacement_runtime.snapshot.lock().unwrap().repository =
            Some("/repo-after-restart".to_string());
        let replacement_events = replacement_runtime.events.clone();
        let second_shutdown = CancellationToken::new();
        let second_server = LocalSocketServer::bind(&path, Arc::new(replacement_runtime))
            .await
            .unwrap();
        let second_task = tokio::spawn(second_server.serve(second_shutdown.clone()));

        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let RuntimeEvent::SessionOpened { session } = events.recv().await.unwrap()
                    && session.repository.as_deref() == Some("/repo-after-restart")
                {
                    break session;
                }
            }
        })
        .await
        .expect("the existing client must reconnect and receive a fresh snapshot");
        assert_eq!(event.id, SessionId::new("s1"));
        // The resubscribed stream must keep carrying live events, not only the
        // one resync snapshot.
        replacement_events
            .send(RuntimeEvent::Notification {
                level: leveler_client_protocol::NotificationLevel::Info,
                message: "after reconnect".into(),
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let RuntimeEvent::Notification { message, .. } = events.recv().await.unwrap()
                    && message == "after reconnect"
                {
                    break;
                }
            }
        })
        .await
        .expect("events after a reconnect must reach the existing subscriber");

        second_shutdown.cancel();
        second_task.await.unwrap().unwrap();
    }

    /// A reconnect states WHAT it reconnected to, not what it cost.
    ///
    /// The transport cannot know whether a turn was running when the stream
    /// broke, so it must not tell the user that work may have stopped: that
    /// verdict belongs to the presentation layer, which owns the turn state.
    /// It must also report the build it landed on, so a client stuck on a
    /// previous generation can be told to restart.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconnect_reports_the_runtime_build_instead_of_asserting_lost_work() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.sock");
        let first_runtime = Arc::new(TestRuntime::new());
        let first_server = LocalSocketServer::bind(&path, first_runtime).await.unwrap();
        let first_shutdown = CancellationToken::new();
        let first_task = tokio::spawn(first_server.serve(first_shutdown.clone()));

        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        client.snapshot(&SessionId::new("s1")).await.unwrap();
        let mut events = client.subscribe_session(&SessionId::new("s1"));
        first_shutdown.cancel();
        first_task.await.unwrap().unwrap();

        let second_shutdown = CancellationToken::new();
        let second_server = LocalSocketServer::bind(&path, Arc::new(TestRuntime::new()))
            .await
            .unwrap();
        let second_task = tokio::spawn(second_server.serve(second_shutdown.clone()));

        let runtime_build = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                match events.recv().await.unwrap() {
                    RuntimeEvent::RuntimeReconnected {
                        runtime_build,
                        runtime_restarted,
                    } => break (runtime_build, runtime_restarted),
                    RuntimeEvent::Notification { message, .. } => {
                        panic!("the transport must not assert lost work on reconnect: {message}")
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("a reconnect must report the runtime it reconnected to");
        let (runtime_build, runtime_restarted) = runtime_build;
        assert!(
            !runtime_build.is_known(),
            "the test runtime reports no build identity; unknown must not read as a version change"
        );
        assert_eq!(
            runtime_restarted,
            Some(false),
            "the replacement runtime reports the test process's own pid"
        );

        second_shutdown.cancel();
        second_task.await.unwrap().unwrap();
    }

    /// Repeated identical failures must not each print a warning. The first
    /// attempt and a changed signature are loud; repeats are debug, with one
    /// periodic warning so a long sequence is still visible.
    #[test]
    fn repeated_failures_do_not_log_every_attempt() {
        let loud: Vec<u32> = (1..=25)
            .filter(|attempt| super::transport::warn_on_attempt(*attempt, false))
            .collect();
        assert_eq!(loud, vec![1, 10, 20]);
        assert!(super::transport::warn_on_attempt(7, true));
    }

    /// The pacing policy in isolation: identical failures double up to a
    /// ceiling; a new failure or a successful attach starts over immediately.
    #[test]
    fn identical_failures_back_off_and_a_new_failure_resets_the_delay() {
        let mut pace = super::transport::RetryPace::new(
            std::time::Duration::from_millis(200),
            std::time::Duration::from_secs(5),
        );
        let delays: Vec<u64> = (0..6)
            .map(|_| pace.next("same".into()).as_millis() as u64)
            .collect();
        assert_eq!(delays, vec![200, 400, 800, 1600, 3200, 5000]);
        assert_eq!(pace.next("same".into()).as_millis(), 5000);
        assert_eq!(
            pace.next("different".into()).as_millis(),
            200,
            "a changed failure signature is a new situation"
        );
        pace.reset();
        assert_eq!(pace.next("same".into()).as_millis(), 200);
    }

    /// A reviver that always refuses with the SAME error, recording when it
    /// was asked. The refusal is stable, so the transport must slow down; the
    /// 2026-10-09 logs show the opposite (137 identical failures in 6.7
    /// minutes) and that is what this locks out.
    #[cfg(unix)]
    #[derive(Default)]
    struct CountingFailingReviver {
        calls: std::sync::atomic::AtomicUsize,
        at: Mutex<Vec<std::time::Instant>>,
    }

    #[cfg(unix)]
    #[async_trait]
    impl RuntimeReviver for CountingFailingReviver {
        async fn revive(&self) -> Result<(), String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.at.lock().unwrap().push(std::time::Instant::now());
            Err("the same stable refusal".to_string())
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_repeated_identical_refusal_backs_off_instead_of_hammering() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.sock");
        let runtime = Arc::new(TestRuntime::new());
        let server = LocalSocketServer::bind(&path, runtime.clone())
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
        let reviver = Arc::new(CountingFailingReviver::default());
        client.set_reviver(reviver.clone());
        let mut events = client.subscribe();

        // Wait until the stream is ATTACHED: only a break of an attached
        // stream enters the revival path this test measures.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(RuntimeEvent::RuntimeBuildObserved { .. }) = events.recv().await {
                    break;
                }
            }
        })
        .await
        .expect("the subscription never attached");

        shutdown.cancel();
        let _ = serve.await;

        // Initial delay 200ms, then 400ms, then 800ms.
        tokio::time::sleep(std::time::Duration::from_millis(1400)).await;
        let at = reviver.at.lock().unwrap().clone();
        assert!(
            at.len() >= 2,
            "the reviver must still be retried while the fault persists"
        );
        assert!(
            at.len() <= 4,
            "a stable conflict must not be retried every 200ms: {} attempts in 1.4s",
            at.len()
        );
        let gaps: Vec<_> = at.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(
            gaps[0] >= std::time::Duration::from_millis(150),
            "the first repeat waits 200ms, observed {:?}",
            gaps[0]
        );
        if let Some(second) = gaps.get(1) {
            assert!(
                *second >= std::time::Duration::from_millis(350),
                "the second repeat waits 400ms, observed {second:?}"
            );
        }
        assert!(
            reviver.calls.load(std::sync::atomic::Ordering::SeqCst) == at.len(),
            "the recorded attempts are the calls the reviver received"
        );
    }
}
