//! Local control protocol for hosts built from the generic runtime.

use crate::envelope::EventEnvelope;
use async_trait::async_trait;
use leveler_core::{CommandId, SessionId, TurnId};
use leveler_lifecycle::SessionStatus;
use leveler_model::Message;
use leveler_storage::EventRecord;
use serde::{Deserialize, Serialize};

mod interactions;
mod runtime;
pub use interactions::HostInteractions;
pub use runtime::RuntimeHost;

#[cfg(unix)]
mod transport;
#[cfg(unix)]
pub use transport::{Host, HostClient, HostEndpoint, HostSubscription};

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_EVENT_PAGE: u32 = 128;

/// Stable categories of local control failures. Diagnostics do not expose
/// provider errors, secrets, raw database failures or internal paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum HostError {
    #[error("local transport unavailable")]
    Transport,
    #[error("local request timed out")]
    Timeout,
    #[error("unsupported host protocol version")]
    UnsupportedVersion,
    #[error("local authentication failed")]
    Unauthorized,
    #[error("invalid host request")]
    InvalidRequest,
    #[error("host frame limit exceeded")]
    FrameTooLarge,
    #[error("session not found")]
    NotFound,
    #[error("session or command is already active")]
    Busy,
    #[error("session is not active")]
    NotActive,
    #[error("configured runtime state is already in use")]
    AlreadyRunning,
    #[error("command id identifies a different request")]
    CommandConflict,
    #[error("command outcome is unknown")]
    OutcomeUnknown,
    #[error("a confirmed effect is missing from the session transcript")]
    UnprojectedEffects,
    #[error("session generation changed")]
    StaleGeneration,
    #[error("interaction is absent, expired or already answered")]
    StaleInteraction,
    #[error("runtime storage is unavailable")]
    Persistence,
    #[error("runtime operation failed")]
    Runtime,
}

/// The same request may be redelivered with the same command ID after a lost reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRequest {
    pub command_id: CommandId,
    pub expected_generation: Option<u64>,
    pub command: HostCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostCommand {
    Create,
    Send {
        session: SessionId,
        text: String,
    },
    Steer {
        session: SessionId,
        text: String,
    },
    Resume {
        session: SessionId,
    },
    Cancel {
        session: SessionId,
    },
    ApprovalAnswer {
        session: SessionId,
        interaction_id: String,
        allow: bool,
    },
    ClarificationAnswer {
        session: SessionId,
        interaction_id: String,
        answer: String,
    },
}

impl HostCommand {
    fn session(&self) -> Option<&SessionId> {
        match self {
            Self::Create => None,
            Self::Send { session, .. }
            | Self::Steer { session, .. }
            | Self::Resume { session }
            | Self::Cancel { session }
            | Self::ApprovalAnswer { session, .. }
            | Self::ClarificationAnswer { session, .. } => Some(session),
        }
    }
}

/// Host acceptance of a control request. Task settlement arrives independently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReceipt {
    pub command_id: CommandId,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session_id: SessionId,
    pub task_id: leveler_core::TaskId,
    pub turn_id: Option<TurnId>,
    pub generation: u64,
    pub status: SessionStatus,
    pub outcome_unknown: bool,
    /// An authority confirmed an effect that the model-facing history lacks.
    pub has_unprojected_effects: bool,
    pub messages: Vec<Message>,
    pub pending: Vec<PendingInteraction>,
}

/// A live request belongs to one session generation and has one answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PendingInteraction {
    Approval {
        id: String,
        turn_id: TurnId,
        generation: u64,
        action: String,
        resource: String,
    },
    Clarification {
        id: String,
        turn_id: TurnId,
        generation: u64,
        prompt: String,
        choices: Vec<String>,
    },
}

impl PendingInteraction {
    pub fn id(&self) -> &str {
        match self {
            Self::Approval { id, .. } | Self::Clarification { id, .. } => id,
        }
    }
}

/// The application's control handler. It is also called directly when embedded.
#[async_trait]
pub trait HostHandler: Send + Sync {
    /// Runs under the exclusive endpoint lease before client admission.
    async fn start(&self) -> Result<(), HostError> {
        Ok(())
    }
    /// Settle the handler's live work before releasing the endpoint lease.
    async fn shutdown(&self) -> Result<(), HostError> {
        Ok(())
    }
    async fn command(&self, request: CommandRequest) -> Result<CommandReceipt, HostError>;
    async fn snapshot(&self, session: &SessionId) -> Result<SessionSnapshot, HostError>;
    /// The transport reuses the canonical persisted event envelope codec.
    async fn event_rows(
        &self,
        session: &SessionId,
        after: i64,
        limit: u32,
    ) -> Result<Vec<EventRecord>, HostError>;
}

fn decode_events(
    rows: Vec<EventRecord>,
    session: &SessionId,
    after: i64,
) -> Result<Vec<EventEnvelope>, HostError> {
    let mut expected = after;
    rows.iter()
        .map(|row| {
            expected = expected.checked_add(1).ok_or(HostError::InvalidRequest)?;
            if row.sequence != expected || row.session_id != session.as_str() {
                return Err(HostError::Persistence);
            }
            EventEnvelope::decode(row).map_err(|_| HostError::Persistence)
        })
        .collect()
}

fn valid_event_page(after: i64, limit: u32) -> bool {
    after >= 0 && (1..=MAX_EVENT_PAGE).contains(&limit)
}
