//! The Coding harness.
//!
//! Everything that makes this a *coding* agent is composed here: the executor
//! and its policy, the closure reviewer, and the mapping from loop
//! events onto the engine's durable vocabulary.
//!
//! `leveler-engine` sits underneath and owns lifecycle alone. The dependency
//! runs one way — this module knows the engine, the engine does not know it.

pub mod checkpoint;
mod child_followup;
mod child_session;
mod event;
pub mod factory;
mod goal_authority;
pub mod policy;
pub mod run;
pub mod turn;
pub mod workspace;

pub use checkpoint::{
    CheckpointTerminalFact, GoalCheckpointScope, ProjectedCheckpoint, SemanticRecap,
    WorkspaceFacts, checkpoint_created_event, create_goal_checkpoint,
    create_goal_checkpoint_with_terminal, latest_goal_checkpoint_scope,
    latest_session_goal_checkpoint_scope, project_goal_checkpoint, resume_prior_from_checkpoint,
};
pub use child_followup::ChildFollowupOutcome;
pub use factory::{ExecutorFactory, SharedSoftFoldRetry, TurnProfile, profile_enables_goal_mode};
pub use leveler_model::ReasoningRetention;
pub use policy::{
    ExecutionOverrides, ExecutionRole, IndependentReviewPolicy, PostEditThroughputMode,
    ResolvedExecutionPolicy, resolve_execution_policy, resolve_tool_limits,
};
pub use run::{
    CodingRuntime, CodingTaskSpec, GoalRecoveryContext, RuntimeTaskSpec, TaskReport, TaskSpec,
    mode_str, task_outcome_is_resumable,
};
pub use turn::TurnInput;
pub use workspace::GitWorkspace;
