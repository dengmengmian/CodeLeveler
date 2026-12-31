//! The transport trait: how a client talks to the runtime.

use async_trait::async_trait;
use tokio::sync::broadcast;

use leveler_core::{CommandId, SessionId};

use super::command::ClientCommand;
use super::command_envelope::CommandEnvelope;
use super::event::RuntimeEvent;
use super::snapshot::UiSessionSnapshot;
use super::version::ProtocolEnvelope;

/// Errors a client operation can fail with.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The requested session does not exist.
    #[error("session not found: {0}")]
    SessionNotFound(SessionId),
    /// The runtime rejected or failed to accept the command.
    #[error("runtime error: {0}")]
    Runtime(String),
    /// A runtime refusal with a stable machine code (for example
    /// `version_conflict`). Clients branch on `code`, never on diagnostic
    /// prose.
    #[error("runtime error: {message}")]
    Coded { code: String, message: String },
    /// A message was refused because it still carries an unadmitted credential
    /// candidate or credential placeholder. Structured so clients classify
    /// it without matching diagnostic prose.
    #[error("runtime error: {0}")]
    CredentialNotAdmitted(String),
    /// The runtime definitively refused the command before admitting it: no
    /// turn, journal row, or external effect was started. The caller saw a
    /// definite answer, so the idempotency receipt is released and a retry
    /// carrying the same command id is evaluated afresh instead of being
    /// reported as an unknown outcome.
    #[error("runtime rejected: {0}")]
    Rejected(String),
    /// Refused because an earlier tool call was interrupted before its outcome
    /// was recorded. Nothing was executed; the user must acknowledge the
    /// crash window before this session continues.
    #[error("{0}")]
    RecoveryRequired(String),
    /// No authoritative answer: the transport failed mid-request, or the
    /// runtime holds this command id in a dispatch that never settled. Nothing
    /// may be concluded — not delivered, not rejected. Only a retry carrying
    /// the SAME command id is safe; the runtime's receipt answers it.
    #[error("outcome unknown: {0}")]
    OutcomeUnknown(String),
    /// An authoritative answer that there is no answer: the runtime durably
    /// admitted this command, but the boot handling its dispatch ended before
    /// settling it, so its outcome cannot be recovered. It is not failed, not
    /// completed, not undelivered — and it is never dispatched again.
    #[error("outcome unresolvable: {0}")]
    Unresolvable(String),
    /// Refused because another live runtime process executes the session (or
    /// whether one still does cannot be established). Nothing was taken from
    /// it; the message says so in the user's words. Reading the session is
    /// unaffected.
    #[error("{0}")]
    OwnershipConflict(String),
    /// The pending instruction changed or is no longer available to this action.
    #[error("{0}")]
    SteerConflict(SteerConflict),
}

/// Which authoritative state refused a steer action.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error,
)]
#[serde(rename_all = "snake_case")]
pub enum SteerConflict {
    #[error("追加指令已经结算或不属于当前任务")]
    Unavailable,
    #[error("追加指令已更新，请刷新后重试")]
    StaleRevision,
    #[error("追加指令的编辑权已被占用或过期")]
    EditLease,
}

/// The seam between UI clients and the CodeLeveler runtime.
///
/// # Delivery ACK vs. execution terminal
///
/// A successful [`Self::send`] / [`Self::deliver`] is a *delivery* answer: the
/// command was admitted and its dispatch returned `Ok`. It is never a claim
/// that the command's effect has completed. For cancellation this matters:
///
/// - `CancelCurrentTurn` returning `Ok` means the request reached the runtime
///   that owns the turn. The turn ends later, at its durable terminal (the
///   persisted `interrupted` outcome and the matching `RuntimeEvent`). A
///   client must render "stopping", not "stopped", until that terminal.
/// - `CancelTask` returning `Ok` currently means only that this boot recorded
///   the logical-cancel intent in memory and stopped the running turn. That
///   intent is **not** durable across a crash: a boot that dies before the
///   `cancelled` terminal commits loses it, and recovery then settles the
///   orphan turn as the resumable `interrupted`. This is a known, unfixed
///   durability gap — a `CancelTask` ACK must never be presented as execution
///   terminated.
///
/// Implementations bridge the runtime's internal mechanics (synchronous
/// observer callbacks, cancellation tokens, approvers) into this async,
/// broadcast-shaped contract. Implementations may run in-process or bridge a
/// local daemon through a socket without changing clients.
#[async_trait]
pub trait InteractiveRuntimeClient: Send + Sync {
    /// Send a command into the runtime for immediate dispatch. This is the raw
    /// path used by tests and by [`Self::deliver`] after idempotency checks.
    async fn send(&self, command: ClientCommand) -> Result<(), ClientError>;

    /// Deliver a command wrapped in its idempotency/versioning [`CommandEnvelope`]
    /// — the path production clients use. The default implementation just
    /// dispatches (for mocks); a real runtime overrides this to dedup by
    /// `command_id` (at-least-once delivery) and check `expected_version`
    /// (optimistic concurrency) before dispatching.
    async fn deliver(&self, envelope: CommandEnvelope) -> Result<(), ClientError> {
        self.send(envelope.command).await
    }

    /// Deliver a command with the trust class assigned by the transport that
    /// received it. Only the runtime authority enforces human-only consent from
    /// this source; client implementations that forward over a transport ignore
    /// it because the receiving server assigns the source from the connection.
    async fn deliver_protocol_with_source(
        &self,
        envelope: ProtocolEnvelope<CommandEnvelope>,
        _source: super::CommandSource,
    ) -> Result<(), ClientError> {
        self.deliver_protocol(envelope).await
    }

    /// Validate the top-level wire version before handing a command envelope to
    /// the runtime. Local clients use this same boundary, so version validation
    /// is exercised before a remote transport exists; a socket/cloud adapter can
    /// deserialize and call this method without inventing another code path.
    async fn deliver_protocol(
        &self,
        envelope: ProtocolEnvelope<CommandEnvelope>,
    ) -> Result<(), ClientError> {
        let command = envelope
            .into_body()
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        self.deliver(command).await
    }

    /// Convenience for local (in-process) issuers: wrap `command` in an envelope
    /// targeting `session_id`, with a fresh id and no version check (a single
    /// local client has no concurrent writer to race), then [`Self::deliver`] it.
    /// This is the path the TUI/CLI use so every command flows through the
    /// idempotency envelope, not a raw `send`.
    async fn issue(
        &self,
        session_id: SessionId,
        command: ClientCommand,
    ) -> Result<(), ClientError> {
        self.deliver_protocol(ProtocolEnvelope::wrap(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id,
            expected_version: None,
            issued_at: leveler_core::now().to_rfc3339(),
            command,
        }))
        .await
    }

    /// Subscribe to the runtime event stream. Each subscriber gets its own
    /// receiver; late subscribers should follow up with [`Self::snapshot`].
    fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent>;

    /// Subscribe only to events owned by one session. Legacy clients default
    /// to the all-events stream; daemon-capable runtimes override this so two
    /// concurrent sessions cannot consume each other's model/tool output.
    fn subscribe_session(&self, _session_id: &SessionId) -> broadcast::Receiver<RuntimeEvent> {
        self.subscribe()
    }

    /// Fetch the current snapshot for a session (for initial render / resync
    /// after a lagged subscription).
    async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_not_found_display_includes_id() {
        let err = ClientError::SessionNotFound(SessionId::new("sess-1"));
        assert_eq!(err.to_string(), "session not found: sess-1");
    }

    #[test]
    fn runtime_error_display_includes_message() {
        let err = ClientError::Runtime("boom".to_string());
        assert_eq!(err.to_string(), "runtime error: boom");
    }
}
