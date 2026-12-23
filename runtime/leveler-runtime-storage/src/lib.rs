//! Domain-independent SQLite schema, stores and fenced runtime transactions.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod database;
pub mod envelope;
mod event_repo;
mod event_store;
mod message_repo;
mod message_store;
mod model_request_repo;
pub mod operation;
mod ownership_store;
mod runtime_command;
mod session_input_repo;
mod task_store;
mod terminal_repo;
mod terminal_store;
mod turn_repo;
mod turn_store;

pub use database::{Database, StorageError};
pub use event_repo::{EVENT_SCHEMA_VERSION, EventHeader, EventRecord, EventRepository};
pub use event_store::{EventStore, MemoryEventStore};
pub use message_repo::{MessageRepository, TimedMessage};
pub use message_store::{
    MemoryMessageStore, MemoryModelRequestStore, MessageStore, ModelRequestStore,
};
pub use model_request_repo::{
    ModelCallKind, ModelRequestRecord, ModelRequestRepository, ModelUsageGroupSummary,
    ModelUsageKindSummary, ModelUsageSummary, ScopedModelRequest, SessionUsageReconciliation,
    SessionUsageTotals,
};
pub use ownership_store::{
    MemoryOwnershipState, MemoryOwnershipStore, OwnershipError, OwnershipStore, TaskOwner,
};
pub use runtime_command::{
    RuntimeCommandClaim, RuntimeCommandRecord, RuntimeCommandRepository, RuntimeCommandState,
};
pub use session_input_repo::{
    SessionInputMutation, SessionInputRecord, SessionInputRepository, SessionInputState,
    SessionInputStore,
};
pub use task_store::{MemoryTaskStore, TaskStore};
pub use terminal_repo::TerminalRepository;
pub use terminal_store::{TaskTerminalCommit, TurnTerminalCommit};
pub use turn_repo::{TurnRecord, TurnRepository};
pub use turn_store::{MemoryTurnStore, TurnStore};

/// Validate and redact the JSON value before persisting an event or transcript.
#[doc(hidden)]
pub fn redact_json_payload_for_session(
    context: &str,
    payload: &str,
    session: Option<&str>,
) -> Result<String, StorageError> {
    leveler_core::redact_secrets_json_for_session(payload, session).map_err(|e| {
        StorageError::InvalidData(format!(
            "refusing to persist non-JSON {context} payload: {e}"
        ))
    })
}

#[doc(hidden)]
pub use ownership_store::sqlite_stale_error;
#[doc(hidden)]
pub use terminal_repo::turn_terminal_payload_matches;
#[doc(hidden)]
pub use terminal_store::task_terminal_payload_for_epoch;
#[doc(hidden)]
pub use turn_store::insert_owned_turn;
