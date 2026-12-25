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
#[cfg(feature = "coding")]
mod foreign_session_repo;
#[cfg(feature = "coding")]
mod goal_checkpoint_store;
#[cfg(feature = "coding")]
mod goal_store;
#[cfg(feature = "coding")]
mod message_repo;
#[cfg(feature = "coding")]
mod resource_grant_store;
#[cfg(feature = "coding")]
mod review_facts;
#[cfg(feature = "coding")]
mod review_repo;
#[cfg(feature = "coding")]
mod session_facts;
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
#[cfg(feature = "coding")]
mod terminal_repo;
#[cfg(feature = "coding")]
mod terminal_store;
#[cfg(feature = "coding")]
mod turn_repo;
#[cfg(feature = "coding")]
mod turn_store;

#[cfg(feature = "coding")]
pub use coding_terminal::{GoalTerminalUpdate, MemoryTerminalStore, TerminalStore};
#[cfg(feature = "coding")]
pub use command_receipt_repo::{Admission, CommandReceiptRepository, DispatchingBoot};
#[cfg(feature = "coding")]
pub use context_epoch_repo::EpochEventRow;
#[cfg(feature = "coding")]
pub use database::peek_repository;
pub use database::{Database, SESSION_COMPACTION_MAX_PAGES, StorageError, compact_session_store};
#[cfg(feature = "coding")]
pub use engine_stores::EngineStores;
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
pub use leveler_runtime_storage::TimedMessage;
pub use leveler_runtime_storage::TurnRecord;
pub use leveler_runtime_storage::{
    EVENT_SCHEMA_VERSION, EventHeader, EventRecord, EventRepository,
};
pub use leveler_runtime_storage::{EventStore, MemoryEventStore};
pub use leveler_runtime_storage::{
    MemoryMessageStore, MemoryModelRequestStore, MessageStore, ModelRequestStore,
};
pub use leveler_runtime_storage::{
    MemoryOwnershipState, MemoryOwnershipStore, OwnershipError, OwnershipStore, TaskOwner,
};
pub use leveler_runtime_storage::{MemoryTaskStore, TaskStore};
#[cfg(not(feature = "coding"))]
pub use leveler_runtime_storage::{
    MemoryTurnStore, MessageRepository, TaskTerminalCommit, TerminalRepository, TurnRepository,
    TurnStore, TurnTerminalCommit,
};
pub use leveler_runtime_storage::{
    ModelCallKind, ModelRequestRecord, ModelRequestRepository, ModelUsageGroupSummary,
    ModelUsageKindSummary, ModelUsageSummary, ScopedModelRequest, SessionUsageReconciliation,
    SessionUsageTotals,
};
pub use leveler_runtime_storage::{
    SessionInputMutation, SessionInputRecord, SessionInputRepository, SessionInputState,
    SessionInputStore,
};
pub use leveler_runtime_storage::{envelope, operation};
#[cfg(feature = "coding")]
pub use message_repo::MessageRepository;
#[cfg(feature = "coding")]
pub use review_facts::{
    ReviewCheckpointFact, ReviewGoalFact, ReviewRequirementFact, ReviewSessionCounts,
};
#[cfg(feature = "coding")]
pub use review_repo::{NewReview, ReviewFinish, ReviewRecord, ReviewRepository};
#[cfg(feature = "coding")]
pub use session_facts::SessionFacts;
#[cfg(feature = "coding")]
pub use session_media_repo::SessionMediaRepository;
#[cfg(feature = "coding")]
pub use session_recap_repo::{SessionRecapRecord, SessionRecapRepository};
#[cfg(feature = "coding")]
pub use session_repo::{
    LinkedSessionRecord, SessionAutomaticBehavior, SessionEdit, SessionEditResult, SessionIdentity,
    SessionRecord, SessionRepository, SessionSettingsSnapshot,
};
#[cfg(feature = "coding")]
pub use session_store::{MemorySessionStore, SessionCapabilityStore, SessionStore};
#[cfg(feature = "coding")]
pub use task_creation_store::TaskCreationStore;
#[cfg(feature = "coding")]
pub use terminal_repo::TerminalRepository;
#[cfg(feature = "coding")]
pub use terminal_store::{TaskTerminalCommit, TurnTerminalCommit};
#[cfg(feature = "coding")]
pub use turn_repo::{MemoryCaptureDisposition, TurnRepository};
#[cfg(feature = "coding")]
pub use turn_store::{MemoryTurnStore, TurnStore};

#[cfg(feature = "coding")]
pub(crate) use leveler_runtime_storage::redact_json_payload_for_session;

#[cfg(feature = "coding")]
pub use resource_grant_store::{MemoryResourceGrantStore, ResourceGrantStore, StoredResourceGrant};
