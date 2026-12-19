//! `leveler-model` — the model-agnostic core of CodeLeveler.
//!
//! Everything above the protocol layer speaks *only* the unified vocabulary
//! defined here: [`ModelRequest`], [`ModelResponse`], [`ModelEvent`],
//! [`ModelError`]. No crate that consumes these types is ever allowed to know
//! which vendor produced them (spec §2.2).
//!
//! The two central traits also live here so they sit next to the types they
//! reference:
//! - [`ModelRuntime`] — what the agent calls to talk to a model.
//! - [`ProtocolAdapter`] — encodes/decodes a specific wire protocol (impl in
//!   `leveler-protocol`).
#![forbid(unsafe_code)]

pub mod attempt;
pub use attempt::ModelAttempt;
pub mod authority;
pub mod compaction_ledger;
pub mod context_accounting;
pub mod context_budget;
pub mod error;
pub mod estimate;
pub mod event;
pub mod message;
pub mod profile;
pub mod projection;
pub mod protocol;
pub mod provenance;
pub mod reasoning_route;
pub mod request;
pub mod response;
pub mod retention;
pub mod route_capabilities;
pub mod runtime;
pub mod thinking;
pub mod tool_exchange;
pub mod tool_output;

pub use authority::{
    DomainTag, InstructionPrecedence, OriginClass, PromptAuthority, PromptSource,
    ProtocolRepairKind, RuntimeNoticeKind, SegmentLifecycle, SegmentProvenance,
    TranscriptAuthority, TranscriptOrigin, classify_transcript_origin, legacy_system_authority,
    scoped_rule_paths_in_legacy_system,
};
pub use compaction_ledger::{
    CompactionEstimateScope, CompactionLedger, CompactionOutcome, CompactionStrategy,
    CompactionTrigger,
};
pub use context_accounting::{
    COMPACTION_BREADCRUMB_MARKER, CompactionRecord, ContextAccounting, ContextCategory,
    ContextPressure, FoldRequirement, TokenCountKind,
};
pub use context_budget::{
    ContextUsageAnchor, DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS, MIN_EFFECTIVE_OUTPUT_TOKENS,
    OutputBudgetConstraint, OutputBudgetShortfall, SharedContextUsageAnchor, anchor_message_prefix,
    effective_output_budget, effective_output_budget_with_input_limit, message_prefix_hash,
};
pub use error::{
    DeliveryState, ModelError, ModelErrorKind, Retryability, StreamProgress, TransportFault,
    TransportObservation,
};
pub use estimate::{
    IMAGE_BYTE_EQUIV, TokenEstimate, estimate_message, estimate_text, estimate_tokens,
    estimate_tool_definitions,
};
pub use event::{FinishReason, ModelEvent, TokenUsage};
pub use message::{
    ContentPart, ImageSource, Message, ReasoningSegment, Role, StoredImageRef, ToolCall,
    ToolChoice, ToolDefinition, ToolResultContent,
};
pub use profile::{
    CompatibilityConfig, ContextLimitSource, ModelCapabilities, ModelLimits, ModelPricing,
    ModelProfile, ProtocolKind, ProviderDefaultEffort, ReasoningConfig, ReasoningEffort,
    ReasoningEffortSource, ReasoningStyle, ResolvedReasoning, ThinkingOffMode,
    normalize_reasoning_effort, resolve_reasoning_effort, validate_model_limits,
    validate_reasoning_config,
};
pub use projection::{
    ConversationStateOwnership, MissingReasoningReplay, NativeContextCapabilities,
    ProjectedMessage, ProjectedReasoning, ReasoningContractReport, ReasoningIntegrity,
    ReasoningProjectionSummary, ReasoningReplayContract, ReasoningReplayScope,
    ReasoningRepresentation, RequestProjection,
};
pub use protocol::{
    EncodedRequest, ProtocolAdapter, ProtocolContext, ProtocolError, RawByteStream,
};
pub use provenance::{RouteIdentity, deployment_identity};
pub use reasoning_route::{
    PreservedThinkingWire, ReasoningReplayEnforcement, ReasoningRouteConflict,
    RequiredReasoningReplay, accepts_thinking_field, preserved_thinking_wire,
    required_reasoning_replay, required_reasoning_replay_for,
};
pub use request::{
    ControlContext, ModelRef, ModelRequest, PromptSegment, RequestMetadata, TransportPolicy,
};
pub use response::ModelResponse;
pub use retention::ReasoningRetention;
pub use route_capabilities::{
    EffectiveRouteCapabilities, ProtocolCapabilities, RouteCapabilityConstraint,
    ToolCallingCondition,
};
pub use runtime::{
    DEFAULT_MAX_RETRIES, DEFAULT_RECOVERY_SECONDS, ModelEventStream, ModelRuntime, RetryBudget,
    stream_from_response,
};
pub use thinking::{ThinkingAccess, ThinkingCapabilities, ThinkingLevel, ThinkingProjection};
pub use tool_exchange::{ToolExchangeViolation, validate_tool_exchange};
