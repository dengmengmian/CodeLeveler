//! CodeLeveler adapter for the persistent engine.
//!
//! This crate owns the Coding turn vocabulary, historical event protocol,
//! goal projections and client-facing recovery. Ownership, the input WAL,
//! boot identity and request accounting come from `leveler-engine-core`.
#![forbid(unsafe_code)]

mod engine;
mod event;
mod log;
pub mod ports;
mod reaper;
mod recorders;
mod session_context;
mod turn;
pub mod window;

pub use engine::{
    NewSession, NewSessionAxes, TaskEngine, TaskExecution, TaskTerminal,
    USER_ACKNOWLEDGED_CRASH_PREVIEW, acknowledge_crash_window, is_user_acknowledged_crash_marker,
};
pub use event::{
    DataClass, EngineEvent, ExecutionKind, NodeStatus, PublicAcceptanceStatus, PublicEvent,
    PublicTurnKind, TurnKind, TurnUsage,
};
// The engine produces terminal outcomes, but the type is owned by the shared
// lifecycle vocabulary so storage and clients speak it without a back-edge.
pub use leveler_lifecycle::{TaskOutcome, TurnOutcome};
pub use log::{
    AcknowledgedCall, BackgroundTaskFact, BackgroundTaskTerminal, ClarificationSettlement,
    ConversationCuts, DanglingCall, EventLog, FinishedChildFact, PendingClarification,
    SettledClarification, SnapshotView,
};
pub use ports::{
    ChildToolEvent, EventBarrier, ExecutionFence, GoalBinder, LostChild, LostChildNote,
    LostChildVoice, ModelCallKind, ModelRequestRecord, PortError, ResumedChild, TaskRelation,
    TranscriptSink,
};
pub use reaper::{
    ReapConflict, ReapOutcome, ReapRefusal, ReapScope, ReapedSession, reap_after_restart,
    reap_running_turns_owned, release_reaped,
};
pub use recorders::{EventEmitter, RecordingApprover, RecordingClarifier};
pub use session_context::{ContextSummarizer, RawTranscript, SessionContext, SummaryCallMetrics};
pub use turn::{
    MAX_CHILD_RESUMES, TurnContinuation, TurnFacts, TurnFailure, TurnPorts, TurnRecordedOutcome,
    TurnRunner, TurnSink, TurnStart, decode_turn_continuation, decode_turn_initiating_message,
    decode_turn_initiating_message_opt, storage_model_request,
};

pub use leveler_engine_core::{
    EngineBoot, EngineError, RuntimeBuilder, runtime_boot, runtime_identity,
};
