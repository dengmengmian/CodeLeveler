//! The seams a host plugs into the loop, and the per-run state the loop
//! shares with it.
//!
//! [`AgentHarness`] is the whole contract between the kernel and whatever
//! embeds it. The kernel calls each seam at a fixed point of every model step; the
//! harness answers with a [`Flow`]. Every seam except the two that name the
//! tools and run them has a neutral default, so a plain tool-calling agent is
//! [`BasicHarness`] over a [`ToolRuntime`] and nothing else.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_model::{
    ControlContext, FinishReason, Message, ModelError, ModelErrorKind, ModelPricing, ModelRef,
    ReasoningEffort, ReasoningReplayContract, ReasoningRetention, TokenUsage, ToolCall,
    ToolDefinition,
};

use crate::error::AgentCoreError;
use crate::event::AgentEvent;
use crate::limits::{
    ModelStepAdmission, ModelStepAdmissionInput, ModelStepLimits, admit_next_model_step,
};
use crate::model_round::ModelRound;
use crate::stop::{LoopStop, StopReason};
use crate::tool_runtime::{ToolRuntime, dispatch_calls_at_step};
use crate::usage::UsageProjection;

/// What the loop does after a seam returns.
#[derive(Debug)]
pub enum Flow<S> {
    /// Proceed with this model step as the loop would on its own.
    Continue,
    /// Skip the rest of this model step and start the next one. The harness has
    /// already put whatever it wanted the model to see into the transcript.
    NextRound,
    /// End the run with the harness's own outcome.
    Stop(S),
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The loop's own state for one run, read and (for spend) extended by the
/// harness. The kernel owns the model-step counter, the limits, the usage
/// projection, the wall clock, and the cancellation token every seam and
/// tool runs under.
///
/// A **model step** is one admitted loop iteration: one logical model request
/// (its provider retries included) plus the tool batch it produced, or the
/// quiet exit that ended the run. It is a mechanical count of the agent's
/// own request cadence and says nothing about how far the *task* has got.
pub struct LoopContext {
    model_steps: u32,
    limits: ModelStepLimits,
    usage: UsageProjection,
    started: Instant,
    /// The run's token: a child of the caller's, also cancelled by the
    /// deadline timer. Every model stream, tool, and wait uses this one.
    cancellation: CancellationToken,
    deadline_expired: Arc<AtomicBool>,
    /// Set by the soft-deadline timer. It never cancels anything; the
    /// harness reads it to tell the model to bring the work to a close.
    finalization_requested: Arc<AtomicBool>,
    _deadline_guard: CancelOnDrop,
    last_text: String,
}

impl LoopContext {
    pub(crate) fn new(limits: ModelStepLimits, external: CancellationToken) -> Self {
        let run_cancellation = external.child_token();
        let deadline_expired = Arc::new(AtomicBool::new(false));
        let finalization_requested = Arc::new(AtomicBool::new(false));
        let deadline_done = CancellationToken::new();
        let guard = CancelOnDrop(deadline_done.clone());
        if let Some(max) = limits.max_duration {
            let remaining = max.saturating_sub(limits.spent_before.duration);
            let expired = Arc::clone(&deadline_expired);
            let deadline_token = run_cancellation.clone();
            let done = deadline_done.clone();
            let external = external.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = external.cancelled() => {}
                    _ = done.cancelled() => {}
                    _ = tokio::time::sleep(remaining) => {
                        expired.store(true, Ordering::Release);
                        deadline_token.cancel();
                    }
                }
            });
        }
        // Soft deadline: the hard bound above still owns cancellation. This
        // timer only raises a flag for the harness, and only strictly before
        // the hard bound — a finalization point at or past it is ignored, so
        // the request can never buy a run more wall clock.
        if let Some(at) = limits.finalize_at
            && limits.max_duration.is_some_and(|max| at < max)
        {
            let remaining = at.saturating_sub(limits.spent_before.duration);
            let requested = Arc::clone(&finalization_requested);
            let done = deadline_done.clone();
            let external = external.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = external.cancelled() => {}
                    _ = done.cancelled() => {}
                    _ = tokio::time::sleep(remaining) => {
                        requested.store(true, Ordering::Release);
                    }
                }
            });
        }
        Self {
            model_steps: 0,
            limits,
            usage: UsageProjection::default(),
            started: Instant::now(),
            cancellation: run_cancellation,
            deadline_expired,
            finalization_requested,
            _deadline_guard: guard,
            last_text: String::new(),
        }
    }

    /// Model steps started so far. Zero before the first model call; the
    /// counter advances when a step is admitted, before its model call.
    pub fn model_steps(&self) -> u32 {
        self.model_steps
    }

    pub fn limits(&self) -> &ModelStepLimits {
        &self.limits
    }

    /// Whether the pinned model-step window leaves room for a step after the
    /// current one.
    pub fn has_next_model_step(&self) -> bool {
        self.limits.allows_model_step_after(self.model_steps)
    }

    /// The token every model stream, tool, and wait in this run observes.
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Whether the run's own deadline timer cancelled it (as opposed to the
    /// caller).
    pub fn deadline_expired(&self) -> bool {
        self.deadline_expired.load(Ordering::Acquire)
    }

    /// Whether the run has crossed its finalization point: the harness should
    /// stop expanding the work and bring it to a close. This is a request to
    /// the harness, never a stop by itself — [`Self::deadline_expired`] and
    /// the `max_duration` bound remain the only things that end a run.
    pub fn finalization_requested(&self) -> bool {
        self.finalization_requested.load(Ordering::Acquire)
    }

    pub fn usage(&self) -> &UsageProjection {
        &self.usage
    }

    /// Tokens measured against the cap: prior spend plus this run's.
    pub fn model_tokens_spent(&self) -> u64 {
        self.limits
            .spent_before
            .model_tokens
            .saturating_add(self.usage.admission_model_tokens())
    }

    /// Cost measured against the cap: prior spend plus this run's.
    pub fn cost_spent_micros(&self) -> u64 {
        self.limits
            .spent_before
            .cost_usd_micros
            .saturating_add(self.usage.admission_cost_usd_micros())
    }

    /// Wall clock measured against the cap: prior spend plus this run's.
    pub fn elapsed(&self) -> Duration {
        self.limits
            .spent_before
            .duration
            .saturating_add(self.started.elapsed())
    }

    /// When this run started.
    pub fn run_started(&self) -> Instant {
        self.started
    }

    /// Fold a model call the harness made on its own account (a fold's
    /// summary, a delegated child's call) into the spend the limits read.
    /// The loop folds its own model steps automatically.
    pub fn record_spend(
        &mut self,
        usage: TokenUsage,
        cost_usd_micros: Option<u64>,
        estimated_tokens: Option<u64>,
    ) {
        self.usage.record(usage, cost_usd_micros, estimated_tokens);
    }

    /// The most recent non-empty assistant text.
    pub fn last_text(&self) -> &str {
        &self.last_text
    }

    pub(crate) fn admit(&self) -> ModelStepAdmission {
        admit_next_model_step(&ModelStepAdmissionInput {
            model_steps: self.model_steps,
            model_step_ceiling: self.limits.model_step_ceiling,
            model_step_window_limit: self.limits.model_step_window_limit,
            model_tokens_spent: self.model_tokens_spent(),
            max_model_tokens: self.limits.max_model_tokens,
            cost_spent_micros: self.cost_spent_micros(),
            max_cost_usd_micros: self.limits.max_cost_usd_micros,
            elapsed: self.elapsed(),
            max_duration: self.limits.max_duration,
            cancelled: self.cancellation.is_cancelled(),
            deadline_expired: self.deadline_expired(),
        })
    }

    pub(crate) fn advance_model_step(&mut self) {
        self.model_steps = self.model_steps.saturating_add(1);
    }

    pub(crate) fn note_text(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.last_text = text.to_string();
        }
    }

    pub(crate) fn stop(
        &self,
        reason: StopReason,
        model_steps: u32,
        messages: Vec<Message>,
    ) -> LoopStop {
        LoopStop {
            reason,
            model_steps,
            last_text: self.last_text.clone(),
            messages,
        }
    }
}

/// Everything the loop derives from ONE model when it assembles a request.
///
/// The kernel owns the loop and its mechanical limits; everything here names
/// the model the NEXT request addresses: which route the request goes to, how
/// the transcript is projected for that route, and the context/completion
/// budget resolved from that model's declared limits. A host that supports a
/// committed live model switch replaces this shape at a round boundary; the
/// loop reads it before every request, so the in-flight request finishes on
/// the model it started on and the next one is assembled for the new model.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestShape {
    /// The route this request addresses. The runtime resolves the provider,
    /// protocol and capabilities from it.
    pub model: ModelRef,
    /// The completion allowance ceiling for this request.
    pub max_output_tokens: Option<u32>,
    /// Per-request reasoning effort resolved from this model's capabilities.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Ask the route to turn thinking off (the user's `off` level).
    pub thinking_disabled: bool,
    /// Pricing for per-attempt cost attribution on this route.
    pub pricing: Option<ModelPricing>,
    /// How much historical reasoning this route's request carries.
    pub reasoning_retention: ReasoningRetention,
    /// What this route's protocol does with captured reasoning.
    pub reasoning_replay: ReasoningReplayContract,
    /// This model's declared context window (`None` = unknown).
    pub context_window: Option<u32>,
    /// The provider's published hard input limit, when it declares one. A
    /// request's estimated input must fit inside both this and the total
    /// context window; completion allowance is the room left in the window.
    pub max_input_tokens: Option<u32>,
    /// The SOFT fold threshold the harness folds at.
    pub compact_at: Option<u32>,
    /// The effective input capacity (window − reservation − headroom).
    pub input_capacity: Option<u32>,
    /// The completion reservation the accounting reports.
    pub output_reservation: Option<u32>,
    /// Safety headroom beyond the reservation.
    pub headroom: Option<u32>,
    /// Safety margin held back from the window for estimator/wire error.
    pub safety_margin_tokens: u32,
    /// Smallest completion allowance a request may carry.
    pub min_output_tokens: u32,
}

/// The seams the loop calls, in model-step order:
///
/// 1. [`on_round_start`](Self::on_round_start) — before the loop decides
///    whether another model step may start.
/// 2. [`on_round_admitted`](Self::on_round_admitted) — a model step will start;
///    last chance to shape the transcript before the request is built.
/// 3. [`tool_definitions`](Self::tool_definitions) — what the request
///    advertises.
/// 4. [`on_model_error`](Self::on_model_error) — the model round failed
///    after the loop's own retries.
/// 5. [`on_response`](Self::on_response) — the model answered; its spend is
///    already folded. Decide whether this response stands.
/// 6. [`on_quiet`](Self::on_quiet) — the response carried no tool calls.
/// 7. [`execute_calls`](Self::execute_calls) — the response carried tool
///    calls; run them and append their results.
/// 8. [`on_stop`](Self::on_stop) — the loop ended on a neutral reason; map
///    it onto the host's outcome.
#[async_trait]
pub trait AgentHarness: Send {
    /// The host's outcome type for a finished run.
    type Stop: Send;
    /// The host's error type. Kernel errors convert into it.
    type Error: From<AgentCoreError> + Send;

    /// A neutral event from the loop. Default: dropped.
    fn on_event(&mut self, _event: AgentEvent) {}

    /// The tool definitions the next request advertises.
    fn tool_definitions(&self) -> Vec<ToolDefinition>;

    /// Fresh host observations for this request only. Unlike transcript
    /// messages these projections are neither replayed as history nor folded
    /// into summaries. The host derives them from its authoritative state;
    /// the kernel accounts for the exact request including this context.
    fn request_context(&self, _ctx: &LoopContext) -> ControlContext {
        ControlContext::default()
    }

    /// Optional signal for replacing this model attempt before public
    /// output. Its lifetime does not extend to tool execution.
    fn model_attempt_interrupt(&self) -> Option<CancellationToken> {
        None
    }

    /// Receive the shape the loop reads before every model request.
    ///
    /// Called once, before the first model step. A host that supports a
    /// committed live model switch keeps this handle and replaces its contents
    /// at a round boundary; the kernel re-reads it before assembling the next
    /// request. The default ignores it: the loop then uses the shape its
    /// [`crate::agent::Agent`] was configured with.
    fn adopt_request_shape(&mut self, _shape: Arc<Mutex<RequestShape>>) {}

    /// Round top, before admission. Inject anything that must reach the model
    /// before it is asked (host input, settled background work).
    async fn on_round_start(
        &mut self,
        _ctx: &mut LoopContext,
        _messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error> {
        Ok(Flow::Continue)
    }

    /// A model step was admitted and the counter advanced; the request is built
    /// from `messages` when this returns.
    async fn on_round_admitted(
        &mut self,
        _ctx: &mut LoopContext,
        _messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error> {
        Ok(Flow::Continue)
    }

    /// The next request is about to be assembled: admission passed and nothing
    /// can stop the step before the request shape is read. A committed live
    /// model switch takes effect here; a round that admission refused (cancel,
    /// budget) or that the harness ended in [`Self::on_round_admitted`] never
    /// reaches this point.
    async fn on_request_boundary(
        &mut self,
        _ctx: &mut LoopContext,
        _messages: &mut Vec<Message>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// The physical request left the assembly boundary: the request was built,
    /// budget admission passed, cancellation was checked, and the runtime
    /// accepted the request (or the transport proved it may have been sent).
    /// Called once per physical attempt that actually starts; pre-send
    /// failures (local resolution/encode, connect failure, steer or
    /// cancellation) never call this.
    fn on_request_started(&mut self) {}

    /// The model call behind this model step failed after the loop's own
    /// retries. `Continue` or `NextRound` re-runs the round with whatever the
    /// harness appended;
    /// `Stop` ends the run. Default: the error aborts the run.
    async fn on_model_error(
        &mut self,
        _ctx: &mut LoopContext,
        error: AgentCoreError,
        _messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error> {
        Err(error.into())
    }

    /// Refresh host-owned shared admission before each physical attempt.
    /// Retries call this again after backoff; concurrent work may have spent
    /// budget since the logical round was first admitted.
    async fn before_model_attempt(&mut self, _ctx: &mut LoopContext) -> Result<(), Self::Error> {
        Ok(())
    }

    /// A physical invocation finished. The kernel has folded its known spend;
    /// persist it before allowing another attempt, including failure outcomes.
    async fn on_model_attempt(
        &mut self,
        _ctx: &mut LoopContext,
        _attempt: &leveler_model::ModelAttempt,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// The model answered. `Continue` lets the loop append the assistant
    /// message and proceed to [`on_quiet`](Self::on_quiet) or
    /// [`execute_calls`](Self::execute_calls); `NextRound` discards it (the
    /// harness has appended what it wants instead). The default treats a
    /// truncated, filtered, unknown, or tool-less `tool_calls` finish as a
    /// model error.
    /// `round` is the completed request's result — the request half of the
    /// model step: assistant message, usage, finish reason, retry count.
    async fn on_response(
        &mut self,
        _ctx: &mut LoopContext,
        round: &ModelRound,
        _messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error> {
        let error = match round.finish_reason {
            FinishReason::Length => Some(ModelError::new(
                ModelErrorKind::Truncated,
                "model output ended at the token limit",
            )),
            FinishReason::ContentFilter => Some(ModelError::new(
                ModelErrorKind::ContentFiltered,
                "provider content filtering stopped the response before a complete answer",
            )),
            FinishReason::InsufficientSystemResource | FinishReason::Aborted => {
                Some(ModelError::new(
                    ModelErrorKind::StreamInterrupted,
                    "provider interrupted the response before completion",
                ))
            }
            FinishReason::Other => Some(ModelError::new(
                ModelErrorKind::Other,
                "provider returned an unknown terminal finish reason",
            )),
            FinishReason::ToolCalls if round.tool_calls().is_empty() => Some(ModelError::new(
                ModelErrorKind::Decode,
                "provider reported tool_calls but supplied no complete tool call",
            )),
            FinishReason::Stop | FinishReason::ToolCalls => None,
        };
        match error {
            Some(error) => Err(AgentCoreError::Model(error).into()),
            None => Ok(Flow::Continue),
        }
    }

    /// The response carried no tool calls. The assistant message is already
    /// in `messages`; `assistant` is the same message for the harness to
    /// record. `Continue` ends the run with [`StopReason::ModelEnd`];
    /// `NextRound` asks the model again (the harness appended a prompt).
    async fn on_quiet(
        &mut self,
        _ctx: &mut LoopContext,
        _assistant: Message,
        _messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error> {
        Ok(Flow::Continue)
    }

    /// The response carried tool calls. The assistant message is already in
    /// `messages`; the harness runs the calls and appends their results in
    /// call order. `Continue` and `NextRound` both start the next model step.
    async fn execute_calls(
        &mut self,
        ctx: &mut LoopContext,
        assistant: Message,
        calls: Vec<ToolCall>,
        messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error>;

    /// The loop ended on a neutral reason. Map it onto the host's outcome —
    /// or into an error, when that is what the host reports for it.
    async fn on_stop(
        &mut self,
        ctx: &mut LoopContext,
        stop: LoopStop,
    ) -> Result<Self::Stop, Self::Error>;
}

/// A plain tool-calling agent: every call goes to one [`ToolRuntime`] in
/// order, events go to one callback, and the run ends where the model stops.
pub struct BasicHarness<T: ToolRuntime> {
    tools: T,
    events: Box<dyn FnMut(AgentEvent) + Send>,
}

impl<T: ToolRuntime> BasicHarness<T> {
    pub fn new(tools: T) -> Self {
        Self {
            tools,
            events: Box::new(|_| {}),
        }
    }

    /// Receive the loop's events.
    pub fn with_events(mut self, events: impl FnMut(AgentEvent) + Send + 'static) -> Self {
        self.events = Box::new(events);
        self
    }

    pub fn tools(&self) -> &T {
        &self.tools
    }
}

#[async_trait]
impl<T: ToolRuntime> AgentHarness for BasicHarness<T> {
    type Stop = LoopStop;
    type Error = AgentCoreError;

    fn on_event(&mut self, event: AgentEvent) {
        (self.events)(event);
    }

    fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools.definitions()
    }

    async fn execute_calls(
        &mut self,
        ctx: &mut LoopContext,
        _assistant: Message,
        calls: Vec<ToolCall>,
        messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, Self::Error> {
        let results = dispatch_calls_at_step(
            &self.tools,
            calls,
            Some(ctx.model_steps()),
            ctx.cancellation(),
            &mut *self.events,
        )
        .await?;
        messages.push(results);
        Ok(Flow::Continue)
    }

    async fn on_stop(
        &mut self,
        _ctx: &mut LoopContext,
        stop: LoopStop,
    ) -> Result<Self::Stop, Self::Error> {
        Ok(stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::ModelStepLimits;

    /// The soft deadline is a request, never a stop. It raises the flag while
    /// the run keeps its full hard bound, so the harness can ask the model to
    /// synthesize before the hard timer cancels anything.
    #[tokio::test(start_paused = true)]
    async fn the_soft_deadline_requests_finalization_without_stopping() {
        let limits = ModelStepLimits {
            max_duration: Some(Duration::from_secs(600)),
            finalize_at: Some(Duration::from_secs(300)),
            ..ModelStepLimits::default()
        };
        let ctx = LoopContext::new(limits, CancellationToken::new());
        assert!(!ctx.finalization_requested());
        assert!(!ctx.deadline_expired());

        tokio::time::sleep(Duration::from_secs(310)).await;
        assert!(
            ctx.finalization_requested(),
            "the soft deadline must request finalization"
        );
        assert!(
            !ctx.deadline_expired() && !ctx.cancellation().is_cancelled(),
            "the soft deadline must not cancel in-flight work"
        );

        // Past the hard bound the timer cancels through the run's token.
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(ctx.deadline_expired(), "the hard deadline must cancel");
        assert!(ctx.cancellation().is_cancelled());
    }

    /// A finalization point at or beyond the hard bound is ignored: the soft
    /// deadline can never extend a run.
    #[tokio::test(start_paused = true)]
    async fn a_finalization_point_past_the_hard_bound_is_ignored() {
        let limits = ModelStepLimits {
            max_duration: Some(Duration::from_secs(60)),
            finalize_at: Some(Duration::from_secs(120)),
            ..ModelStepLimits::default()
        };
        let ctx = LoopContext::new(limits, CancellationToken::new());
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(!ctx.finalization_requested());
        assert!(ctx.deadline_expired());
    }

    /// Prior spend is measured into both deadlines, so a continuation that
    /// already used most of its budget is asked to finalize immediately.
    #[tokio::test(start_paused = true)]
    async fn prior_spend_is_measured_into_the_soft_deadline() {
        let limits = ModelStepLimits {
            max_duration: Some(Duration::from_secs(600)),
            finalize_at: Some(Duration::from_secs(300)),
            spent_before: crate::limits::SpentBefore {
                duration: Duration::from_secs(400),
                ..crate::limits::SpentBefore::default()
            },
            ..ModelStepLimits::default()
        };
        let ctx = LoopContext::new(limits, CancellationToken::new());
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(ctx.finalization_requested());
        assert!(!ctx.deadline_expired());
    }
}
