//! `leveler-client-protocol` — the stable message contract between UI clients
//! (TUI today; Desktop / VS Code / Web / SDK later) and the CodeLeveler runtime.
//!
//! A client speaks two languages:
//!
//! - [`ClientCommand`] — intents sent *into* the runtime (submit a message,
//!   cancel a turn, quit).
//! - [`RuntimeEvent`] — facts flowing *out* of the runtime (a message was added,
//!   assistant text streamed in, a turn finished).
//!
//! The transport is the [`InteractiveRuntimeClient`] trait: `send` a command,
//! `subscribe` to the event stream, `snapshot` the current session. UI code
//! depends only on this crate — never on the concrete runtime, providers,
//! tools, or storage .
//!
//! Defines the protocol used by terminal clients
//! shell (multi-turn text, streaming). Later phases grow the enums (plan, diff,
//! approvals, attachments, multi-agent) — new variants only, so
//! existing clients keep compiling.
//!
//! ## Versioning, resync & data classification (M6)
//!
//! - **Versioning**: [`ProtocolEnvelope`] carries a [`ProtocolVersion`]. Same
//!   major = compatible (minor is additive); an unknown major is rejected, not
//!   mis-parsed. The in-process client skips the envelope; a future
//!   local-socket/cloud transport uses it. Golden serde fixtures pin the wire
//!   shape within a major.
//! - **Resync**: [`UiSessionSnapshot::last_sequence`] is the anchor. A client
//!   that fell behind (broadcast lag, reconnect) takes a fresh `snapshot()` and
//!   resumes the event stream *after* that sequence — no double-apply, no gap.
//!   Transient deltas are never re-sent (they carry no replay value); a
//!   canonical completion is always recoverable from the snapshot.
//! - **Data classification**: a public/syncable boundary accepts only the
//!   explicit `EngineEvent::public_projection()` DTO from `leveler-engine`.
//!   `DataClass` is audit metadata, not authorization; source, model output,
//!   commands, paths, prompts, and full context stay local.
#![forbid(unsafe_code)]

mod approval;
/// Persistent Bot identity, configuration and interaction wire contract.
pub mod bot;
/// Persistent Bot automation rules, runs and event-inbox wire contract.
pub mod bot_automation;
/// Persistent Bot business tasks and Workers wire contract.
pub mod bot_work;
/// The runtime's resource-budget status for the current task epoch.
mod budget;
mod client;
mod command;
mod command_envelope;
mod contribution;
/// Mid-turn authorization for untrusted definition content.
pub mod definition_trust;
/// Structured diagnostics shared by the CLI doctor and UI clients.
pub mod diagnostics;
mod event;
mod failure;
mod foreign;
mod global_tasks;
mod goal_command;
mod goals;
/// MCP server status and management shared by every client.
pub mod mcp;
mod media;
mod memory;
/// Typed MindSpace knowledge-space projection and commands.
pub mod mindspace;
mod observability;
mod origin;
mod progress;
mod retirement;
/// Manual, read-only review: scopes, summaries and reports.
pub mod review;
/// Structured scheduled-automation management shared by every client.
pub mod schedule;
/// Captured-credential wire types shared by every client.
pub mod secret;
/// The runtime's effective settings projection shared by every client.
pub mod settings;
mod skills;
mod snapshot;
mod terminal;
/// Read-only paging of a tool call's full recorded output.
pub mod tool_output;
/// Durable usage reporting: the runtime's own model-call ledger, projected.
mod usage;
mod version;
pub use budget::{
    DEFAULT_SOFT_LIMIT_PERCENT, UiBudgetDimension, UiBudgetLevel, UiBudgetLimits, UiBudgetStatus,
};
pub use terminal::{TerminalOperation, TerminalRequest, TerminalState};
pub use tool_output::{
    TOOL_OUTPUT_PAGE_DEFAULT_BYTES, TOOL_OUTPUT_PAGE_MAX_BYTES, UiToolOutput, UiToolOutputPart,
    UiToolOutputReference, UiToolOutputState, UiToolOutputUnavailable,
};
mod wire_types;

pub use approval::{
    ClarificationQuestionKind, UiApprovalRequest, UiClarificationQuestion, UiClarificationRequest,
    UiPendingInteraction,
};
pub use bot::{
    BOT_DESCRIPTION_MAX_CHARS, BOT_KNOWLEDGE_PREFIX_MAX_CHARS, BOT_KNOWLEDGE_PREFIX_MAX_ITEMS,
    BOT_MCP_NAME_MAX_CHARS, BOT_NAME_MAX_CHARS, BOT_SESSION_PAGE_MAX, BOT_SOUL_MAX_BYTES,
    BOT_TOOL_NAME_MAX_CHARS, BotCandidate, BotConfig, BotCreate, BotDefaultWorkspaceChange,
    BotExecutionTarget, BotGroupConversationView, BotId, BotInteractionKind, BotInteractionState,
    BotInteractionView, BotLifecycle, BotMemoryResult, BotRequest, BotResponse, BotRuntimeState,
    BotSessionPlacement, BotSessionView, BotUpdate, BotView, BotWorkspaceKind, UiSessionIdentity,
};
pub use client::{ClientError, InteractiveRuntimeClient, SteerConflict};
pub use command::{ClientCommand, RestartReason, UserShellPtyInput};
pub use command_envelope::{CommandEnvelope, CommandReceipts, Receipt};
pub use contribution::{CONTRIBUTION_FINDINGS_MAX, UiChildContribution, UiFinding};
pub use definition_trust::{
    DefinitionTrustDecision, UiDefinitionTrustRequest, UiDefinitionTrustState,
};
pub use diagnostics::{
    DiagnosticCategory, DiagnosticFinding, DiagnosticReport, DiagnosticSeverity, DiagnosticStatus,
    action_id, finding_id,
};
pub use failure::{
    FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
};
pub use foreign::{UiForeignOrigin, UiForeignSession, UiForeignTool};
pub use goal_command::{GoalCommand, parse_goal_command};
pub use skills::{
    UiShadowedSkill, UiSkillDelivery, UiSkillDeliveryEntry, UiSkillDeliveryFailure, UiSkillDetail,
    UiSkillEntry, UiSkillProblem, UiSkillScope, UiSkillSource, UiSkillStatus,
};

pub use command::SteerAction;
pub use event::{
    ChildContribution, ChildLimit, ChildOutcome, ChildStop, NotificationLevel, RecoveryStop,
    RuntimeEvent, RuntimeLinkFailure, RuntimeLinkFailureKind, RuntimeLinkState, UiActivityKind,
    UiChildAgent, UiChildState, UiCommandStop, UiHistoryEntry, UiPendingSteer, UiTurnUsage,
    parse_runtime_event,
};
pub use global_tasks::{
    UiGlobalTaskIndex, UiGlobalTaskSourceError, UiGlobalTaskSourceErrorKind, UiGlobalTaskSummary,
    UiTaskStatus, UiTaskTerminal,
};
pub use goals::{UiGoalRecap, UiUnfinishedGoal};
pub use media::{AttachmentId, AttachmentKind, AttachmentRef};
pub use memory::{
    UiMemoryActionResult, UiMemoryActivity, UiMemoryFile, UiMemoryFileContent, UiMemoryScope,
    UiMemorySession, UiMemoryStatus,
};
pub use mindspace::{
    MINDSPACE_CONTENT_MAX_BYTES, MINDSPACE_FILENAME_MAX_CHARS, MINDSPACE_GRAPH_EDGE_DEFAULT,
    MINDSPACE_GRAPH_EDGE_MAX, MINDSPACE_GRAPH_NODE_DEFAULT, MINDSPACE_GRAPH_NODE_MAX,
    MINDSPACE_HEALTH_FINDINGS_MAX, MINDSPACE_ID_MAX_BYTES, MINDSPACE_ISSUE_PAGE_DEFAULT,
    MINDSPACE_ISSUE_PAGE_MAX, MINDSPACE_NODE_PAGE_DEFAULT, MINDSPACE_NODE_PAGE_MAX,
    MINDSPACE_NOTE_MAX_BYTES, MINDSPACE_PATH_MAX_BYTES, MINDSPACE_PROPOSAL_PAGE_DEFAULT,
    MINDSPACE_PROPOSAL_PAGE_MAX, MINDSPACE_REASON_MAX_CHARS, MINDSPACE_SEARCH_LIMIT_DEFAULT,
    MINDSPACE_SEARCH_LIMIT_MAX, MINDSPACE_SEARCH_QUERY_MAX_CHARS, MINDSPACE_TITLE_MAX_CHARS,
    MINDSPACE_VISUAL_ANALYSES_MAX, MINDSPACE_VISUAL_PAGES_HARD_MAX,
    MINDSPACE_VISUAL_QUESTION_MAX_CHARS, UiMindSpaceActionResult, UiMindSpaceActivityView,
    UiMindSpaceAssetChunk, UiMindSpaceAssetDetail, UiMindSpaceAssetPage, UiMindSpaceAssetSearchHit,
    UiMindSpaceAssetSearchPage, UiMindSpaceAssetSummary, UiMindSpaceAuditEntry, UiMindSpaceAuthor,
    UiMindSpaceBackupCreateResult, UiMindSpaceBackupList, UiMindSpaceBackupSummary,
    UiMindSpaceBackupVerifyReport, UiMindSpaceCounts, UiMindSpaceCutoverDirection,
    UiMindSpaceCutoverOutcome, UiMindSpaceCutoverPreflight, UiMindSpaceCutoverStatus,
    UiMindSpaceCutoverView, UiMindSpaceDiffLine, UiMindSpaceDirectory,
    UiMindSpaceForgetRevivalRisk, UiMindSpaceGraph, UiMindSpaceGraphEdge, UiMindSpaceGraphNode,
    UiMindSpaceHealth, UiMindSpaceHealthFinding, UiMindSpaceHealthSummary, UiMindSpaceIndexHealth,
    UiMindSpaceInitializationState, UiMindSpaceIssue, UiMindSpaceIssueAction, UiMindSpaceIssuePage,
    UiMindSpaceIssueSummary, UiMindSpaceMigrationConflict, UiMindSpaceMigrationPlan,
    UiMindSpaceMigrationRename, UiMindSpaceMigrationResult, UiMindSpaceNodeDetail,
    UiMindSpaceNodePage, UiMindSpaceNodeSummary, UiMindSpaceObservation, UiMindSpacePageRange,
    UiMindSpaceProposalAction, UiMindSpaceProposalBaseTarget, UiMindSpaceProposalCommit,
    UiMindSpaceProposalDecision, UiMindSpaceProposalDetail, UiMindSpaceProposalEvent,
    UiMindSpaceProposalPage, UiMindSpaceProposalSummary, UiMindSpaceProposalTarget,
    UiMindSpaceRelation, UiMindSpaceRestoreOutcome, UiMindSpaceRestorePreflight,
    UiMindSpaceRevision, UiMindSpaceRevisionDetail, UiMindSpaceSearchHit, UiMindSpaceSearchPage,
    UiMindSpaceSettingsView, UiMindSpaceSource, UiMindSpaceSpaceSummary, UiMindSpaceStatus,
    UiMindSpaceUsage, UiMindSpaceUsageGroup, UiMindSpaceUsageLane, UiMindSpaceVisionModel,
    UiMindSpaceVisualAnalysis, UiMindSpaceVisualConsent, UiMindSpaceVisualElement,
    UiMindSpaceVisualResult, UiMindSpaceVisualUsage,
};
pub use observability::{
    OBSERVABILITY_REQUESTS_MAX, OBSERVABILITY_WINDOW_MAX, ObservationClass, UiAgentObservation,
    UiEventRelation, UiLaneAccounting, UiObservabilityLoaded, UiObservationField, UiObservationRow,
    UiRecoveryObservation, UiRequestObservation, UiSessionObservation, UiToolAggregate,
    classify_tool,
};
pub use origin::{ClientOrigin, CommandSource};
pub use progress::{
    FinalizationStage, PlanStepStatus, UiCompletionReport, UiDiff, UiDiffFile, UiPlan, UiPlanState,
    UiPlanStep,
};
pub use retirement::{RetireDecision, RetireRequest};
pub use review::{
    ReviewQueryId, ReviewRequest, UiReviewConclusion, UiReviewConfidence, UiReviewCounts,
    UiReviewCoverage, UiReviewCoverageStatus, UiReviewDimension, UiReviewFinding,
    UiReviewFindingDisposition, UiReviewInvestigation, UiReviewInvestigationState,
    UiReviewLimitation, UiReviewLimitationKind, UiReviewLimitationSource, UiReviewObject,
    UiReviewReport, UiReviewReportSource, UiReviewScope, UiReviewScopeFacts, UiReviewSeverity,
    UiReviewStatus, UiReviewSummary, UiReviewUsage, UiReviewVerdict,
};
pub use snapshot::{
    MessageId, RuntimeHealth, RuntimeIdleEviction, RuntimeIdleEvictionError,
    RuntimeIdleEvictionState, RuntimeInfo, RuntimeStatus, STALE_TURN_WARN_AFTER,
    UiActiveBackgroundTask, UiActiveToolCall, UiBackgroundTaskBlocker, UiBackgroundTaskRecord,
    UiBackgroundTaskState, UiCheckpoint, UiExecutionTask, UiInputState, UiInterruptedCallState,
    UiInterruptedToolCall, UiMessage, UiMessageKind, UiModelSwitch, UiModelSwitchRejection,
    UiModelSwitchState, UiRole, UiSessionHistory, UiSessionSnapshot, UiSessionSummary,
    UiStartupRecovery, UiStartupRecoveryFailure, UiTaskDeclaration, UiThinkingAccess,
    UiThinkingState, UiToolTiming, UiTurnBlocker, UiUserShell,
};
pub use usage::{UiModelUsage, UiUsageReport, UiUsageScope};
pub use version::{
    PROTOCOL_VERSION, ProtocolCapability, ProtocolEnvelope, ProtocolError, ProtocolVersion,
    current_capabilities,
};
pub use wire_types::{
    AnswerEffect, ApprovalDecision, ApprovalPolicy, PermissionContract, PermissionProfile,
};

/// Serde helper for integer fields whose zero value is omitted on the wire.
pub fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

#[cfg(feature = "testing")]
pub mod mock;

// Re-export the shared domain types the protocol references, so clients get one
// import surface and never generate provider-specific formats themselves.
pub use leveler_core::{
    ApprovalId, BuildIdentity, CheckpointId, ClarificationId, CommandId, RuntimeId, SessionId,
    ToolCallId, UserShellId,
};
pub use leveler_model::{ModelRef, ThinkingLevel};

/// Prefix stamped on the message that replaces compacted history, so clients can
/// render it as a distinct "history summary" block rather than a user message.
pub const COMPACTION_SUMMARY_PREFIX: &str = "对话摘要（已压缩历史）";

/// Prefix of the engine's compaction breadcrumb. A context fold replaces the
/// elided history with a message that begins with this marker; the `/compact`
/// summary (`COMPACTION_SUMMARY_PREFIX`) may follow it.
pub const COMPACTION_BREADCRUMB_PREFIX: &str = "[Earlier context was compacted";

/// Whether a message is a compaction summary rather than something the user
/// typed. Both shapes count: the `/compact` summary and the engine breadcrumb
/// (which may wrap a generated summary). Clients use one predicate so a fold
/// never reappears as a conversation row.
pub fn is_compaction_summary_text(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with(COMPACTION_SUMMARY_PREFIX) || text.starts_with(COMPACTION_BREADCRUMB_PREFIX)
}

/// Authoritative wire-tag policy for snapshot versioned replacements.
pub use command::SNAPSHOT_VERSIONED_COMMANDS;

#[cfg(test)]
mod compaction_summary_tests {
    use super::{
        COMPACTION_BREADCRUMB_PREFIX, COMPACTION_SUMMARY_PREFIX, is_compaction_summary_text,
    };

    #[test]
    fn both_compaction_shapes_are_recognised() {
        assert!(is_compaction_summary_text(&format!(
            "{COMPACTION_SUMMARY_PREFIX}：\nfolded"
        )));
        assert!(is_compaction_summary_text(&format!(
            "{COMPACTION_BREADCRUMB_PREFIX} to fit the window: 2 steps elided.]\n\n\
             {COMPACTION_SUMMARY_PREFIX}：\nfolded"
        )));
        assert!(!is_compaction_summary_text("please fix the parser"));
        assert!(!is_compaction_summary_text(&format!(
            "note: {COMPACTION_SUMMARY_PREFIX} appears in this sentence"
        )));
    }
}
