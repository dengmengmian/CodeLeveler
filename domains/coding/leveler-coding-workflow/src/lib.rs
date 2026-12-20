//! **Coding-domain workflow** vocabulary.
//!
//! Everything in this crate refines or extends the generic runtime lifecycle
//! in `leveler-lifecycle` for Coding work: [`AgentState`], plans, progress,
//! evidence ledgers, requirements, verification reports, review findings, goal
//! checkpoints, objective anchors, collaboration axes, user intent and the
//! Coding child spawn snapshot. It is a Domain crate: generic runtime crates
//! must not depend on it, and it may depend only on generic contracts.
//!
//! Persisted wire strings are unchanged by the split out of
//! `leveler-lifecycle`: the enums keep the same `snake_case` representations,
//! legacy aliases and fail-closed unknown-value errors.
#![forbid(unsafe_code)]

mod axes;
mod checkpoint;
mod child;
mod findings;
mod ledger;
mod objective;
mod plan;
mod progress;
mod requirement;
mod user_intent;
mod verification;
pub mod workflow;

pub use axes::CollaborationMode;
pub use checkpoint::{
    CheckpointChild, CheckpointDecision, CheckpointEvidence, CheckpointExecution,
    CheckpointFindings, CheckpointPlan, CheckpointQuestion, CheckpointReason, CheckpointWindow,
    CheckpointWorkspace, GOAL_CHECKPOINT_SCHEMA_VERSION, GoalCheckpoint, MAX_EXECUTION_EVIDENCE,
};
pub use child::{ChildAgentSnapshot, ChildSpawnSpec};
pub use findings::{
    ChildResultProjection, ChildStatus, FindingAdjudication, FindingConfidence, FindingDetails,
    FindingDisposition, FindingKind, FindingRecord, FindingSeverity, InvestigationFact,
    InvestigationRecord, ReviewConclusion, ReviewCoverage, ReviewCoverageStatus, ReviewDimension,
    ReviewLimitation, ReviewLimitationKind, ReviewVerdict,
};
pub use ledger::{EvidenceLedger, InterceptRecord, MutationRecord, MutationScope};
pub use objective::{ObjectiveAnchor, ObjectiveSource};
pub use plan::{ABANDONED, PlanOrigin, PlanState, PlanStep};
pub use progress::{LengthReplyV1, ProgressCaps, ProgressLedger, TurnPhase};
pub use requirement::{
    AppliedRequirementEvent, EvidencePolicy, REQUIREMENT_REASON_MAX_CHARS,
    REQUIREMENT_TARGET_MAX_CHARS, REQUIREMENT_TEXT_MAX_CHARS, RequirementItem, RequirementKind,
    RequirementSeed, RequirementState, RequirementVerification, SCOPE_OPERATIONS_MAX,
    SCOPE_REQUIREMENTS_MAX, SCOPE_SOURCE_QUOTE_MAX_CHARS, ScopeDeclaration, ScopeError,
    ScopeOperation, ScopeOperationKind, ScopeProjection, apply_scope_declaration,
    apply_scope_declaration_with_evidence, fold_scope_events, initial_scope, next_requirement_id,
    normalized_cwd, validate_declaration, validate_operation_shape,
};
pub use user_intent::{
    INTENT_OPERATIONS_MAX, INTENT_SOURCE_QUOTE_MAX_CHARS, IntentError, IntentProjection,
    PauseBoundary, SourceSpan, SourceSpanError, StageRef, UserIntentDeclaration,
    UserIntentOperation, project_intent, quote_is_in_input, resolve_source_span,
};
pub use verification::{
    VerificationRecord, VerificationRecordState, VerificationReport, VerificationStatus,
};
pub use workflow::AgentState;
