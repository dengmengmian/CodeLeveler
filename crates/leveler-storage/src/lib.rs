//! `leveler-storage` — SQLite persistence.
//!
//! Owns the connection pool, embedded migrations, and repositories. Business
//! logic never issues SQL directly; it goes through a repository (spec §8.15).
//! Migrations are embedded at compile time so no `DATABASE_URL` is required to
//! build (spec §6.7 offline note).
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(feature = "coding")]
mod coding_terminal;
#[cfg(feature = "coding")]
mod command_receipt_repo;
#[cfg(feature = "coding")]
mod context_epoch_repo;
mod database;
#[cfg(feature = "coding")]
mod engine_stores;
pub mod envelope;
mod event_repo;
mod event_store;
#[cfg(feature = "coding")]
mod foreign_session_repo;
#[cfg(feature = "coding")]
mod goal_checkpoint_store;
#[cfg(feature = "coding")]
mod goal_store;
mod message_repo;
mod message_store;
mod model_request_repo;
pub mod operation;
mod ownership_store;
#[cfg(feature = "coding")]
mod resource_grant_store;
#[cfg(feature = "coding")]
mod review_facts;
#[cfg(feature = "coding")]
mod review_repo;
#[cfg(feature = "coding")]
mod session_facts;
mod session_input_repo;
#[cfg(feature = "coding")]
mod session_media_repo;
#[cfg(feature = "coding")]
mod session_recap_repo;
#[cfg(feature = "coding")]
mod session_repo;
#[cfg(feature = "coding")]
mod session_store;
#[cfg(feature = "coding")]
mod task_creation_store;
mod task_store;
mod terminal_repo;
mod terminal_store;
mod turn_repo;
mod turn_store;

#[cfg(feature = "coding")]
pub use coding_terminal::{GoalTerminalUpdate, MemoryTerminalStore, TerminalStore};
#[cfg(feature = "coding")]
pub use command_receipt_repo::{Admission, CommandReceiptRepository, DispatchingBoot};
#[cfg(feature = "coding")]
pub use context_epoch_repo::EpochEventRow;
#[cfg(feature = "coding")]
pub use database::peek_repository;
pub use database::{Database, StorageError};
#[cfg(feature = "coding")]
pub use engine_stores::EngineStores;
pub use event_repo::{EVENT_SCHEMA_VERSION, EventHeader, EventRecord, EventRepository};
pub use event_store::{EventStore, MemoryEventStore};
#[cfg(feature = "coding")]
pub use foreign_session_repo::{ForeignSessionOriginRecord, ForeignSessionOriginRepository};
#[cfg(feature = "coding")]
pub use goal_checkpoint_store::{
    GoalCheckpointRecord, GoalCheckpointStore, MemoryGoalCheckpointStore, NewGoalCheckpoint,
};
#[cfg(feature = "coding")]
pub use goal_store::{
    GoalIntentRecord, GoalRecord, GoalRequirementRecord, GoalState, GoalStore, MemoryGoalStore,
    ScopeWriteError,
};
pub use message_repo::{MessageRepository, TimedMessage};
pub use message_store::{
    MemoryMessageStore, MemoryModelRequestStore, MessageStore, ModelRequestStore,
};
pub use model_request_repo::{
    ModelCallKind, ModelRequestRecord, ModelRequestRepository, ScopedModelRequest,
    SessionUsageReconciliation, SessionUsageTotals,
};
pub use ownership_store::{
    MemoryOwnershipState, MemoryOwnershipStore, OwnershipError, OwnershipStore, TaskOwner,
};
#[cfg(feature = "coding")]
pub use review_facts::{
    ReviewCheckpointFact, ReviewGoalFact, ReviewRequirementFact, ReviewSessionCounts,
};
#[cfg(feature = "coding")]
pub use review_repo::{NewReview, ReviewFinish, ReviewRecord, ReviewRepository};
#[cfg(feature = "coding")]
pub use session_facts::SessionFacts;
pub use session_input_repo::{
    SessionInputMutation, SessionInputRecord, SessionInputRepository, SessionInputState,
    SessionInputStore,
};
#[cfg(feature = "coding")]
pub use session_media_repo::SessionMediaRepository;
#[cfg(feature = "coding")]
pub use session_recap_repo::{SessionRecapRecord, SessionRecapRepository};
#[cfg(feature = "coding")]
pub use session_repo::{
    SessionEdit, SessionEditResult, SessionRecord, SessionRepository, SessionSettingsSnapshot,
};
#[cfg(feature = "coding")]
pub use session_store::{MemorySessionStore, SessionStore};
#[cfg(feature = "coding")]
pub use task_creation_store::TaskCreationStore;
pub use task_store::{MemoryTaskStore, TaskStore};
pub use terminal_repo::TerminalRepository;
pub use terminal_store::{TaskTerminalCommit, TurnTerminalCommit};
pub use turn_repo::{MemoryCaptureDisposition, TurnRecord, TurnRepository};
pub use turn_store::{MemoryTurnStore, TurnStore};

/// Redact secrets in a durable JSON payload without touching its structure,
/// refusing loudly when the input is not valid JSON (R007 F2), and scrub any
/// concrete secret value already identified for this session (R007 F6).
///
/// Every writer of a JSON-contract column (events, session messages, turn
/// payloads) must go through this boundary: the serialized-text scrubber used
/// to swallow JSON structural bytes and persist unreplayable rows. `context`
/// names the plane for the error message and must never contain payload bytes.
pub(crate) fn redact_json_payload_for_session(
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

#[cfg(feature = "coding")]
pub use resource_grant_store::{MemoryResourceGrantStore, ResourceGrantStore, StoredResourceGrant};
