//! The engine's persistence dependency bundle.
//!
//! A plain composition struct — NOT a trait — aggregating the narrow ports
//! the engine needs. Each field stays an independent capability; bundling
//! them changes nothing about their contracts, it only keeps constructor
//! signatures sane. The SQLite constructor lives here so the composition
//! root (and tests) wire the production adapter in one line while the engine
//! itself never names `Database`.

use std::sync::Arc;

use crate::{
    Database, EventStore, MessageStore, ModelRequestStore, SessionInputStore, SessionStore,
    TaskCreationStore, TaskStore, TerminalStore, TurnStore,
};

/// Every persistence port the engine consumes. Cloning is cheap (Arc per
/// field); one bundle is built at composition time and shared.
#[derive(Clone)]
pub struct EngineStores {
    /// Atomic creation of the configured session and task association.
    pub task_creation: Arc<dyn TaskCreationStore>,
    /// Canonical append-only event log.
    pub events: Arc<dyn EventStore>,
    /// Durable task identity and task↔session association.
    pub tasks: Arc<dyn TaskStore>,
    /// Session rows: create, execution config, the Running transition.
    pub sessions: Arc<dyn SessionStore>,
    /// Turn rows: start + the running-turn recovery query.
    pub turns: Arc<dyn TurnStore>,
    /// Transcript payloads: turn-stamped append + whole-session load.
    pub messages: Arc<dyn MessageStore>,
    /// Model-call telemetry rows.
    pub model_requests: Arc<dyn ModelRequestStore>,
    /// Atomic terminal commits (event + projection in one transaction).
    pub terminal: Arc<dyn TerminalStore>,
    /// Durable task ownership (CAS acquire + current-owner reads).
    pub ownership: Arc<dyn crate::OwnershipStore>,
    /// Durable dispatch and settlement of external operations.
    pub operations: Option<Arc<dyn crate::operation::OperationStore>>,
    /// Durable goal identity: what long-lived intent still owes work.
    pub goals: Arc<dyn crate::GoalStore>,
    /// Durable goal checkpoints: derived semantic continuity boundaries.
    pub goal_checkpoints: Arc<dyn crate::GoalCheckpointStore>,
    /// Delivered user input from the journal, independent of transcript
    /// compaction. Reads only rows a model actually received.
    pub inputs: Arc<dyn SessionInputStore>,
}

impl EngineStores {
    /// The production wiring: every port backed by the same SQLite database
    /// (shared connection pool; the clones are pool handles, not new pools).
    pub fn from_database(db: &Database) -> Self {
        let database = Arc::new(db.clone());
        Self {
            task_creation: database.clone(),
            events: database.clone(),
            tasks: database.clone(),
            sessions: database.clone(),
            turns: database.clone(),
            messages: database.clone(),
            model_requests: database.clone(),
            terminal: database.clone(),
            ownership: database.clone(),
            operations: Some(database.clone()),
            goals: database.clone(),
            goal_checkpoints: database.clone(),
            inputs: database,
        }
    }
}
