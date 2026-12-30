//! `leveler-agent` — the agent execution loop.
//!
//! The crate provides an **executor**: given a goal and the tool registry, it
//! drives a model↔tool loop (call model → run requested tools → feed results
//! back → repeat). Top-level turns run until the model resolves the goal;
//! delegated and measured units may carry an explicit round budget.
//!
//! Authority boundary: the loop owns mechanical truth — which tools ran,
//! which files changed, which commands exited how, what the budgets allow.
//! It never judges whether the model's work satisfies the user's request;
//! that reading belongs to the model, and acceptance belongs to the user.
#![forbid(unsafe_code)]

mod authorization;
mod budget;
pub mod capability;
mod child_profile;
pub mod coding;
pub mod executor;
mod injected_tools;
pub mod live_model;
mod nudges;
pub mod ownership;
mod prompt;
mod sub_agent;
mod test_barrier;
mod update_plan;

// The kernel owns these: one definition of what a spent budget is, shared by
// the loop that enforces it and the outcome that reports it.
pub use child_profile::child_profile_trace;
pub use child_profile::validate_child_activation;
pub use executor::DelegatedChildResult;
pub use executor::host::{PriorlyAdmitted, reconcile};
pub use executor::{
    AbortedFacts, AdvisoryKind, AdvisorySpend, AgentError, AgentEvent, AgentOutcome,
    CompactionCheckpoint, ContinuationPolicy, DriveAborted, Executor, NoopSink, PendingUserInput,
    SteeringSource, StepLimits, SubAgentExecutionPolicies, SubAgentExecutionPolicy, TurnPolicy,
    auxiliary_budget_available, closeout,
};
pub use injected_tools::{
    COMMIT_INVALID_DECLARATION_KIND, COMMIT_REFUSED_KIND, COMMIT_TASK_TOOL, UPDATE_GOAL_TOOL,
    is_commit_refusal_kind,
};
pub use leveler_agent_core::{
    BudgetDimension, BudgetExhaustion, DEFAULT_MODEL_STEP_CEILING, ModelStepLimits,
};
pub use leveler_coding_context::compact_messages;
pub use leveler_coding_workflow::{
    CollaborationMode, EvidenceLedger, ObjectiveAnchor, ObjectiveSource, PlanOrigin, PlanState,
    PlanStep, ProgressCaps, ProgressLedger, TurnPhase,
};
pub use leveler_context::{COMPACT_KEEP_RECENT, estimate_tokens};
pub use leveler_engine::{
    ChildToolEvent, EventBarrier, ExecutionFence, ModelCallKind, ModelRequestRecord, PortError,
    TranscriptSink,
};
pub use leveler_execution::{
    AutoClarify, ClarificationImage, ClarificationImageRef, ClarificationQuestion,
    ClarificationQuestionKind, ClarificationReply, ClarificationRequest, Clarifier, ClarifyOutcome,
};
pub use leveler_lifecycle::{ChildLimit, ChildStop, StopReason};
pub use live_model::{
    LiveModelSwitch, LiveModelSwitchHost, ModelSwitchRequest, ModelSwitchStatus, SwitchRejection,
};
pub use sub_agent::{CHILD_MAX_DURATION, multi_agent_steer_hint, should_inject_delegation_hint};
pub use sub_agent::{ChildResult, ChildStatus, RUNTIME_NOTICE_HEADERS, SettledChildNotice};
pub use update_plan::{
    HarnessControls, UpdatePlanTool, register_harness_controls, register_harness_controls_with,
};

/// Recover the task budget before a host-initiated paid auxiliary request.
pub use coding::turn::load_auxiliary_budget_progress;
