//! The execution lifecycle vocabulary.
//!
//! Session status, agent state, and task outcome are persisted by
//! `leveler-storage`, produced by `leveler-engine`, projected by clients, and
//! mapped by the app. They are one shared, typed vocabulary rather than strings
//! passed across layer boundaries — so every layer speaks the same language and
//! the low-level storage crate can persist them without a back-edge to a
//! high-level crate.
//!
//! ## Runtime lifecycle vs Coding workflow
//!
//! The crate is split along the runtime-evolution boundary:
//!
//! - [`runtime`] — the **generic runtime lifecycle**: [`SessionStatus`],
//!   [`TaskOutcome`], [`TurnOutcome`]. Domain-neutral; a future non-Coding
//!   domain depends on this module without pulling Coding semantics.
//! - [`workflow`] — the **Coding workflow**: [`AgentState`] and, over time,
//!   the other Coding-phase structures. Refines the runtime lifecycle, never
//!   redefines it. `runtime` must not reference `workflow`.
//!
//! The remaining modules (plan, progress, ledger, impact, axes,
//! objective) are Coding/product vocabulary and conceptually sit on
//! the workflow side; they keep their top-level paths until a consumer needs
//! the split to be physical.
//!
//! Four axes are kept deliberately distinct (see the M1A ADR):
//! - [`SessionStatus`] — the *operational* position in the lifecycle.
//! - [`TaskOutcome`] — how the task *ended* (completed / blocked / failed…).
//! - [`TurnOutcome`] — whether one engine turn completed, failed, or was
//!   interrupted.
//!
//! ## Runtime authority boundary
//!
//! The runtime owns mechanical truth: which files changed, which commands ran
//! and how they exited, whether a check ran after the latest edit. The model
//! owns semantic interpretation of the goal, and the user owns acceptance.
//! Nothing in this crate claims that a green check proves the user's request
//! was satisfied.
//!
//! Each enum round-trips through a lowercase wire string: `as_str` for
//! persistence, [`std::str::FromStr`] for decode. An unknown persisted value is
//! a named [`UnknownVariant`] error — never a guessed default.

#![forbid(unsafe_code)]

mod axes;
mod checkpoint;
mod findings;
mod ledger;
mod objective;
mod plan;
mod progress;
mod requirement;
pub mod runtime;
mod user_intent;
mod verification;
pub mod workflow;

pub use axes::CollaborationMode;
pub use checkpoint::{
    CheckpointChild, CheckpointDecision, CheckpointEvidence, CheckpointExecution,
    CheckpointFindings, CheckpointPlan, CheckpointQuestion, CheckpointReason, CheckpointWindow,
    CheckpointWorkspace, GOAL_CHECKPOINT_SCHEMA_VERSION, GoalCheckpoint, MAX_EXECUTION_EVIDENCE,
};
pub use findings::{
    ChildResultProjection, ChildStatus, FindingAdjudication, FindingConfidence, FindingDetails,
    FindingDisposition, FindingKind, FindingRecord, FindingSeverity, InvestigationFact,
    InvestigationRecord, ReviewConclusion, ReviewCoverage, ReviewCoverageStatus, ReviewDimension,
    ReviewLimitation, ReviewLimitationKind, ReviewVerdict,
};
pub use ledger::{EvidenceLedger, InterceptRecord, MutationRecord, MutationScope};
pub use objective::{ObjectiveAnchor, ObjectiveSource};
pub use plan::{ABANDONED, PlanOrigin, PlanState, PlanStep};
pub use progress::{ProgressCaps, ProgressLedger, TurnPhase};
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
pub use verification::{VerificationRecord, VerificationRecordState, VerificationReport};
// Original top-level paths stay valid: the module split is semantic first,
// physical second — no consumer changes required.
pub use runtime::{
    ChildAgentSnapshot, ChildLimit, ChildSpawnSpec, ChildStop, SessionStatus, StopReason,
    TaskOutcome, TurnOutcome, UnknownVariant, VerificationStatus,
};
pub use workflow::AgentState;
