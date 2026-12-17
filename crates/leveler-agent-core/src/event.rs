//! Neutral events the kernel emits as a run progresses. A host maps these
//! onto its own event vocabulary; the kernel never renders them.

use leveler_model::{ContextAccounting, ModelError, TokenUsage};

/// What the loop observed. Deltas are token-level; tool events carry only a
/// bounded preview, never a full payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A model stream attempt is starting. Discard any in-flight deltas from
    /// the previous attempt before applying new ones.
    StreamAttemptStarted,
    /// A streamed chunk of assistant text.
    AssistantDelta(String),
    /// A model reasoning segment began. Synthesized from the first non-empty
    /// [`AgentEvent::ReasoningDelta`] of the segment — never from a provider
    /// lifecycle event, because the normalized provider vocabulary carries
    /// reasoning content only (see `model_round::stream_round`). Transient:
    /// presentation opens one mutable reasoning block on this.
    ReasoningStarted,
    /// A streamed chunk of model reasoning, rendered separately from the
    /// final assistant answer.
    ReasoningDelta(String),
    /// The current reasoning segment ended at the next non-reasoning output
    /// (answer text or a tool call) or at the end of the message, cleanly.
    /// `elapsed_ms` measures from the segment's first delta to this boundary.
    /// Transient: presentation freezes its mutable block into history on this.
    /// A segment that never reaches this event was interrupted, not completed.
    ReasoningCompleted { elapsed_ms: u64 },
    /// Token usage the model reported for one physical request. Emitted
    /// exactly once per attempt, after the attempt's durable record is
    /// accepted, carrying the provider's final value (incremental reports
    /// are folded, never emitted separately). A request that reported no
    /// usage emits nothing: unreported is not a measured zero.
    Usage(TokenUsage),
    /// The context accounting of the request the loop is ABOUT to send: what
    /// the exact next model-visible payload is made of, category by category.
    /// Computed from the real `messages` + `tools`, never from a UI transcript.
    /// Boxed so this variant does not inflate every other event.
    ContextUsage(Box<ContextAccounting>),
    /// A model round is about to retry the same request. Transient: a
    /// connectivity fact for a live status line, never a transcript item and
    /// never an executor outcome. This is the ONE retry lifecycle for a model
    /// request; the provider transport's fast pre-delivery retry is not
    /// counted here.
    ModelRetrying {
        /// The retry about to happen (1-based). `attempt == max_attempts` is
        /// the last one before the round fails terminally.
        attempt: u32,
        /// The retry budget, so a client can say `3/10`.
        max_attempts: u32,
        /// How long the loop will wait before the next attempt.
        delay_ms: u64,
        /// The typed failure that triggered this retry. Presentation derives
        /// its description and structured error code from this; retry policy
        /// never reads the event back.
        error: ModelError,
    },
    /// A tool call is about to execute. `id` pairs it with the matching
    /// [`AgentEvent::ToolCallFinished`].
    ToolCallStarted {
        id: String,
        name: String,
        arguments: String,
    },
    /// A tool finished. `id` matches its [`AgentEvent::ToolCallStarted`].
    ToolCallFinished {
        id: String,
        name: String,
        is_error: bool,
        preview: String,
    },
}

/// Bounded, terminal-safe preview of a payload.
pub(crate) fn preview(s: &str) -> String {
    const MAX: usize = 1200;
    if s.chars().count() <= MAX {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(MAX).collect();
        format!("{truncated}…")
    }
}
