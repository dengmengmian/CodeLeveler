//! The one model↔tool loop.

use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use leveler_model::{
    CompactionRecord, ContextAccounting, Message, ModelPricing, ModelRef, ModelRequest,
    ModelRuntime, ReasoningEffort, ReasoningReplayContract, ReasoningRetention, RequestProjection,
    ToolChoice,
};

use crate::error::AgentCoreError;
use crate::event::AgentEvent;
use crate::harness::{AgentHarness, Flow, LoopContext, RequestShape};
use crate::limits::{ModelStepAdmission, ModelStepLimits};
use crate::model_round::{ModelRoundObserver, run_model_round_observed};
use crate::stop::StopReason;
use crate::usage::estimate_tokens;

/// A model, the request shape every model step uses, and the mechanical limits
/// the loop enforces. Everything else about a run comes from the
/// [`AgentHarness`] handed to [`Agent::run`].
#[derive(Clone)]
pub struct Agent {
    runtime: Arc<dyn ModelRuntime>,
    model: ModelRef,
    max_output_tokens: Option<u32>,
    reasoning_effort: Option<ReasoningEffort>,
    /// Ask the provider to turn reasoning off for this run (the user's `off`).
    thinking_disabled: bool,
    pricing: Option<ModelPricing>,
    limits: ModelStepLimits,
    /// How much historical assistant reasoning this run re-sends to the
    /// provider. Production default is [`ReasoningRetention::All`] (no
    /// projection). The policy is applied when each request is assembled and
    /// never mutates the durable transcript.
    reasoning_retention: ReasoningRetention,
    /// The route's resolved reasoning-replay contract. It is a MODEL/route fact
    /// the host resolved; the kernel only applies it when it projects each
    /// request, and never learns a provider name from it.
    reasoning_replay: ReasoningReplayContract,
    /// The model's declared context window (exact fact), when the host knows it.
    context_window: Option<u32>,
    /// The provider's published hard input limit, when the host knows one.
    max_input_tokens: Option<u32>,
    /// The SOFT fold threshold the host resolved, when it knows one.
    compact_at: Option<u32>,
    /// The EFFECTIVE INPUT CAPACITY (window − completion reservation − safety
    /// headroom) the host resolved. `None` = no hard bound could be formed.
    /// The accounting publishes it so compaction utilization has a
    /// model-agnostic denominator; the kernel never derives it.
    input_capacity: Option<u32>,
    /// The completion reservation an older budget view reports. Dynamic
    /// requests carry `output_budget` instead; kept for the accounting fields.
    output_reservation: Option<u32>,
    /// Safety headroom beyond the reservation.
    headroom: Option<u32>,
    /// Safety margin held back from the window when deriving the per-request
    /// output budget (estimator/wire error and unmodeled framing).
    safety_margin_tokens: u32,
    /// Smallest completion allowance a request may carry.
    min_output_tokens: u32,
    /// Most recent still-valid provider prompt measurement, shared with the
    /// harness that owns compaction so both judge the same context version.
    context_usage_anchor: Arc<Mutex<Option<leveler_model::ContextUsageAnchor>>>,
    /// Shared record of the most recent compaction fold, written by the
    /// harness that owns folding and read here when the accounting snapshot
    /// is built. The kernel never folds — it only reports what the fold did.
    compaction: Arc<Mutex<Option<CompactionRecord>>>,
}

impl Agent {
    /// Reuse provider configuration for an independent turn.
    pub fn for_turn(&self) -> Self {
        self.clone()
            .with_context_usage_anchor(Default::default())
            .with_compaction_record(Default::default())
    }

    pub fn new(runtime: Arc<dyn ModelRuntime>, model: ModelRef) -> Self {
        Self {
            runtime,
            model,
            max_output_tokens: None,
            reasoning_effort: None,
            thinking_disabled: false,
            pricing: None,
            limits: ModelStepLimits::default(),
            reasoning_retention: ReasoningRetention::All,
            reasoning_replay: ReasoningReplayContract::NONE,
            context_window: None,
            max_input_tokens: None,
            compact_at: None,
            input_capacity: None,
            output_reservation: None,
            headroom: None,
            safety_margin_tokens: leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
            min_output_tokens: leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS,
            context_usage_anchor: Arc::new(Mutex::new(None)),
            compaction: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_limits(mut self, limits: ModelStepLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Apply an explicitly composed request shape.
    ///
    /// The host that composes the shape owns every model-derived field; this
    /// is the same shape a live switch later replaces through
    /// [`AgentHarness::adopt_request_shape`], so the first and every later
    /// request are described by one mapping.
    pub fn with_request_shape(mut self, shape: RequestShape) -> Self {
        self.model = shape.model;
        self.max_output_tokens = shape.max_output_tokens;
        self.reasoning_effort = shape.reasoning_effort;
        self.thinking_disabled = shape.thinking_disabled;
        self.pricing = shape.pricing;
        self.reasoning_retention = shape.reasoning_retention;
        self.reasoning_replay = shape.reasoning_replay;
        self.context_window = shape.context_window;
        self.compact_at = shape.compact_at;
        self.input_capacity = shape.input_capacity;
        self.output_reservation = shape.output_reservation;
        self.headroom = shape.headroom;
        self.safety_margin_tokens = shape.safety_margin_tokens;
        self.min_output_tokens = shape.min_output_tokens;
        self
    }

    /// Cap the model's output tokens per request. `None` keeps the
    /// provider's default.
    pub fn with_max_output_tokens(mut self, max_output_tokens: Option<u32>) -> Self {
        self.max_output_tokens = max_output_tokens;
        self
    }

    pub fn with_reasoning_effort(mut self, reasoning_effort: Option<ReasoningEffort>) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    /// Ask the provider to turn reasoning off for this run.
    pub fn with_thinking_disabled(mut self, thinking_disabled: bool) -> Self {
        self.thinking_disabled = thinking_disabled;
        self
    }

    /// Set the historical-reasoning retention policy for this run. `All` is the
    /// production default and performs no projection.
    pub fn with_reasoning_retention(mut self, retention: ReasoningRetention) -> Self {
        self.reasoning_retention = retention;
        self
    }

    /// Set the route's resolved reasoning-replay contract (which turns carry
    /// captured reasoning, and what a turn that captured none carries).
    /// Resolved by the host from the model profile; the kernel applies it but
    /// never interprets it.
    pub fn with_reasoning_replay(mut self, contract: ReasoningReplayContract) -> Self {
        self.reasoning_replay = contract;
        self
    }

    /// Price every model step's usage so a cost cap can bind. Required when
    /// [`ModelStepLimits::max_cost_usd_micros`] is set.
    pub fn with_pricing(mut self, pricing: Option<ModelPricing>) -> Self {
        self.pricing = pricing;
        self
    }

    /// Declare the model's context window so the accounting can report a
    /// real `free` figure and pressure level. `None` (or omitted) keeps the
    /// window unknown rather than inventing one.
    pub fn with_context_window(mut self, context_window: u32) -> Self {
        self.context_window = Some(context_window);
        self
    }

    /// Declare the provider's published hard input limit, when it has one.
    pub fn with_max_input_tokens(mut self, max_input_tokens: u32) -> Self {
        self.max_input_tokens = Some(max_input_tokens);
        self
    }

    /// Declare the SOFT fold threshold the harness folds at.
    pub fn with_compact_at(mut self, compact_at: u32) -> Self {
        self.compact_at = Some(compact_at);
        self
    }

    /// Declare the resolved input budget this request is measured against:
    /// the effective input capacity, the completion reservation and the safety
    /// headroom. All three come from the harness's `ResolvedContextPolicy`; the
    /// kernel does not compute a threshold and does not re-derive a percent.
    pub fn with_input_budget(
        mut self,
        input_capacity: Option<u32>,
        output_reservation: u32,
        headroom: u32,
    ) -> Self {
        self.input_capacity = input_capacity;
        self.output_reservation = (output_reservation > 0).then_some(output_reservation);
        self.headroom = (headroom > 0).then_some(headroom);
        self
    }

    /// Declare the output-budget policy constants: the safety margin held back
    /// from the window and the minimum meaningful completion allowance.
    pub fn with_output_budget_policy(
        mut self,
        safety_margin_tokens: u32,
        min_output_tokens: u32,
    ) -> Self {
        self.safety_margin_tokens = safety_margin_tokens;
        self.min_output_tokens = min_output_tokens;
        self
    }

    /// Share the provider-usage anchor handle with the harness that owns
    /// compaction, so pressure decisions and per-request budgets read one
    /// anchored context estimate.
    pub fn with_context_usage_anchor(
        mut self,
        anchor: Arc<Mutex<Option<leveler_model::ContextUsageAnchor>>>,
    ) -> Self {
        self.context_usage_anchor = anchor;
        self
    }

    pub fn context_usage_anchor(&self) -> Arc<Mutex<Option<leveler_model::ContextUsageAnchor>>> {
        self.context_usage_anchor.clone()
    }

    /// Share the compaction record handle with the harness that owns folding.
    /// The harness writes `Some(record)` when it folds; the kernel reads it
    /// when it builds the next accounting snapshot.
    pub fn with_compaction_record(
        mut self,
        compaction: Arc<Mutex<Option<CompactionRecord>>>,
    ) -> Self {
        self.compaction = compaction;
        self
    }

    pub fn compaction_record(&self) -> Arc<Mutex<Option<CompactionRecord>>> {
        self.compaction.clone()
    }

    pub fn model(&self) -> &ModelRef {
        &self.model
    }

    /// The per-model facts this loop derives each request from, as configured.
    /// A host may replace them for later rounds through
    /// [`AgentHarness::adopt_request_shape`].
    pub fn request_shape(&self) -> RequestShape {
        RequestShape {
            model: self.model.clone(),
            max_output_tokens: self.max_output_tokens,
            reasoning_effort: self.reasoning_effort,
            thinking_disabled: self.thinking_disabled,
            pricing: self.pricing,
            reasoning_retention: self.reasoning_retention,
            reasoning_replay: self.reasoning_replay,
            context_window: self.context_window,
            max_input_tokens: self.max_input_tokens,
            compact_at: self.compact_at,
            input_capacity: self.input_capacity,
            output_reservation: self.output_reservation,
            headroom: self.headroom,
            safety_margin_tokens: self.safety_margin_tokens,
            min_output_tokens: self.min_output_tokens,
        }
    }

    pub fn runtime(&self) -> &Arc<dyn ModelRuntime> {
        &self.runtime
    }

    pub fn pricing(&self) -> Option<&ModelPricing> {
        self.pricing.as_ref()
    }

    pub fn limits(&self) -> &ModelStepLimits {
        &self.limits
    }

    /// Run the loop over `messages` until the model stops, the harness stops
    /// it, or a limit fires.
    ///
    /// One iteration is one **model step**: the kernel admits it, calls the
    /// model once (provider retries are internal to that call), hands the
    /// response to the harness, and runs whatever tool batch it produced.
    ///
    /// ```text
    /// loop {
    ///     harness.on_round_start
    ///     admit next model step   (limits, cancellation, deadline)
    ///     harness.on_round_admitted
    ///     model call              (stream, retry, fold spend)
    ///     harness.on_response
    ///     no tool calls → harness.on_quiet → StopReason::ModelEnd
    ///     tool calls    → harness.execute_calls
    /// }
    /// ```
    pub async fn run<H: AgentHarness>(
        &self,
        mut messages: Vec<Message>,
        harness: &mut H,
        cancellation: CancellationToken,
    ) -> Result<H::Stop, H::Error> {
        if self.limits.max_cost_usd_micros.is_some() && self.pricing.is_none() {
            return Err(AgentCoreError::InvalidLimits(
                "a cost limit requires pricing on the agent".to_string(),
            )
            .into());
        }
        let mut ctx = LoopContext::new(self.limits, cancellation);
        // The request shape is a shared, host-replaceable fact: the loop reads
        // it before every model step, and a host that supports a committed
        // live model switch replaces it at a round boundary. Everything else
        // (limits, cancellation, anchor) is per-run state and stays here.
        let shape_source = Arc::new(Mutex::new(self.request_shape()));
        harness.adopt_request_shape(shape_source.clone());

        loop {
            match harness.on_round_start(&mut ctx, &mut messages).await? {
                Flow::Continue => {}
                Flow::NextRound => continue,
                Flow::Stop(stop) => return Ok(stop),
            }

            // The one place that decides whether another model call happens.
            // Applied in two phases because the model-step counter advances between
            // them, and what a stop reports depends on which side of that it
            // falls: a spent budget names the model steps that COMPLETED, while the
            // cancel and deadline paths report the step they were about to
            // start.
            let verdict = ctx.admit();
            match &verdict {
                ModelStepAdmission::StopBudget(exhaustion)
                    if exhaustion.dimension != crate::limits::BudgetDimension::Duration =>
                {
                    let stop = ctx.stop(
                        StopReason::BudgetExhausted(exhaustion.clone()),
                        ctx.model_steps(),
                        messages,
                    );
                    return harness.on_stop(&mut ctx, stop).await;
                }
                ModelStepAdmission::StopModelStepCeiling { ceiling } => {
                    let stop = ctx.stop(
                        StopReason::ModelStepCeiling { ceiling: *ceiling },
                        ctx.model_steps(),
                        messages,
                    );
                    return harness.on_stop(&mut ctx, stop).await;
                }
                ModelStepAdmission::StopModelStepWindowLimit => {
                    let limit = self
                        .limits
                        .model_step_window_limit
                        .expect("a window limit only fires when one is pinned");
                    let stop = ctx.stop(
                        StopReason::ModelStepWindowLimit { limit },
                        ctx.model_steps(),
                        messages,
                    );
                    return harness.on_stop(&mut ctx, stop).await;
                }
                _ => {}
            }
            ctx.advance_model_step();
            match verdict {
                ModelStepAdmission::Cancelled => {
                    let stop = ctx.stop(StopReason::Cancelled, ctx.model_steps(), messages);
                    return harness.on_stop(&mut ctx, stop).await;
                }
                // Only the duration dimension reaches here: the token and cost
                // caps returned in the phase above.
                ModelStepAdmission::StopBudget(exhaustion) => {
                    let model_steps = ctx.model_steps().saturating_sub(1);
                    let stop = ctx.stop(
                        StopReason::BudgetExhausted(exhaustion),
                        model_steps,
                        messages,
                    );
                    return harness.on_stop(&mut ctx, stop).await;
                }
                _ => {}
            }

            match harness.on_round_admitted(&mut ctx, &mut messages).await? {
                Flow::Continue => {}
                Flow::NextRound => continue,
                Flow::Stop(stop) => return Ok(stop),
            }
            // The next request is about to be assembled. A host that supports
            // a committed live model switch replaces the request shape here.
            harness.on_request_boundary(&mut ctx, &mut messages).await?;

            // This request's model facts, read at the assembly point. The host
            // replaces the shape at a round boundary when a committed live
            // model switch takes effect; the request, its accounting and its
            // cost attribution all describe the model they actually address.
            let shape = {
                let guard = shape_source
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.clone()
            };
            // The route this request addresses, when the runtime can name it.
            // Projected requests need it to tell their own historical reasoning
            // from another model's; a runtime that reports no identity leaves
            // it unknown, which is a recorded fact rather than an assumption.
            let route = self.runtime.route_identity(&shape.model);

            // The provider request is a PROJECTION of the durable transcript,
            // computed once here by the projection owner: the retention arm
            // says how much historical reasoning is requested, the route
            // contract says what this provider's protocol does with it. The
            // projection travels on the request, so the wire encoder and the
            // accounting below read one decision instead of deriving two.
            // `messages` itself is never touched, so persistence, telemetry
            // and re-analysis still see the full reasoning.
            let mut request = ModelRequest::new(shape.model.clone(), messages.clone());
            request.control_context = harness.request_context(&ctx);
            request.tools = harness.tool_definitions();
            request.projection = Some(RequestProjection::project_with_control_context(
                &request.messages,
                &request.tools,
                shape.reasoning_replay,
                shape.reasoning_retention,
                &request.control_context,
                route.as_ref(),
            ));
            request.tool_choice = ToolChoice::Auto;
            request.reasoning_effort = shape.reasoning_effort;
            request.thinking_disabled = shape.thinking_disabled;

            let estimated_request_tokens = request
                .projection
                .as_ref()
                .map(|p| p.estimated_tokens())
                .unwrap_or_else(|| estimate_tokens(&request.messages));
            // The last provider measurement still describing this message
            // prefix anchors the context estimate; estimated growth since that
            // request is added at the estimator's margin. A compaction/edit/
            // model switch/resume invalidates the anchor and falls back to the
            // full projection.
            let anchored_input_tokens = self.context_usage_anchor.lock().ok().and_then(|guard| {
                guard
                    .as_ref()
                    .and_then(|anchor| anchor.estimate(&request.messages, estimated_request_tokens))
            });
            let effective_input_tokens = anchored_input_tokens.unwrap_or(estimated_request_tokens);
            // Per-request completion allowance: min(configured/model limit,
            // window - estimated input - safety margin), and the estimated
            // input must fit the provider's published hard input limit when
            // the route declares one. The configured maximum is a ceiling,
            // never a fixed deduction from every request.
            let mut output_budget = shape.max_output_tokens;
            let window = shape.context_window.unwrap_or(0);
            let has_any_bound = window > 0 || shape.max_input_tokens.is_some();
            if has_any_bound && let Some(configured) = shape.max_output_tokens {
                match leveler_model::effective_output_budget_with_input_limit(
                    window,
                    shape.max_input_tokens,
                    effective_input_tokens,
                    configured,
                    shape.safety_margin_tokens,
                    shape.min_output_tokens,
                ) {
                    Ok(budget) => output_budget = Some(budget),
                    Err(shortfall) => {
                        let message = match shortfall.constraint {
                            leveler_model::OutputBudgetConstraint::ProviderInputLimit => format!(
                                "estimated input {effective_input_tokens} exceeds the provider's \
                                 maximum input tokens ({}); the request cannot be sent",
                                shortfall.limit_tokens.unwrap_or(0),
                            ),
                            leveler_model::OutputBudgetConstraint::ContextWindow => format!(
                                "estimated input {effective_input_tokens} leaves {} tokens after \
                                 the {} safety margin, below the {} minimum completion allowance",
                                shortfall.remaining_after_safety,
                                shape.safety_margin_tokens,
                                shortfall.minimum_output_tokens,
                            ),
                        };
                        return Err(AgentCoreError::ContextExhausted(message).into());
                    }
                }
            }
            request.max_output_tokens = output_budget;
            let compaction_reserve = match (shape.input_capacity, shape.compact_at) {
                (Some(capacity), Some(compact_at)) => {
                    Some(u64::from(capacity).saturating_sub(u64::from(compact_at)))
                }
                _ => None,
            };
            // Publish the accounting of the EXACT request about to be sent —
            // its projection, not a second reading of the transcript. This is
            // the runtime's single source of truth for "what is my context
            // made of"; the TUI only renders it.
            let accounting = {
                let projection = request
                    .projection
                    .as_ref()
                    .expect("the projection was just set");
                ContextAccounting::compute(
                    shape.model.clone(),
                    projection,
                    shape.context_window,
                    shape.compact_at,
                    self.compaction.lock().ok().and_then(|g| *g),
                )
                .with_context_budget(
                    shape.input_capacity,
                    anchored_input_tokens,
                    shape.max_output_tokens,
                    output_budget,
                    shape.safety_margin_tokens,
                    compaction_reserve,
                )
            };
            harness.on_event(AgentEvent::ContextUsage(Box::new(accounting)));

            let (anchor_message_count, anchor_prefix_hash) =
                leveler_model::anchor_message_prefix(&request.messages);

            let cancellation = ctx.cancellation().clone();
            let round = run_model_round_observed(
                self.runtime.as_ref(),
                request,
                &cancellation,
                &mut KernelObserver {
                    harness,
                    ctx: &mut ctx,
                    pricing: shape.pricing.as_ref(),
                    limits: &self.limits,
                },
            )
            .await;
            let mut round = match round {
                Ok(round) => round,
                Err(KernelRoundError::Host(error)) => return Err(error),
                Err(KernelRoundError::Core(AgentCoreError::Cancelled))
                    if ctx.deadline_expired() =>
                {
                    continue;
                }
                Err(KernelRoundError::Core(error)) => match harness
                    .on_model_error(&mut ctx, error, &mut messages)
                    .await?
                {
                    Flow::Continue | Flow::NextRound => continue,
                    Flow::Stop(stop) => return Ok(stop),
                },
            };
            // Anchor the provider's prompt measurement to the exact request
            // projection it measured. A reported count past a declared window
            // is not this request's prompt (cumulative/mislabelled usage) and
            // is not carried forward.
            // A provider count is a measurement of this request only when a
            // window was declared and the count fits in it (the same contract
            // the measured-gap correction uses).
            if round.usage.input_tokens > 0
                && shape.context_window.is_some_and(|window| {
                    window > 0 && round.usage.input_tokens <= u64::from(window)
                })
                && let Ok(mut slot) = self.context_usage_anchor.lock()
            {
                *slot = leveler_model::ContextUsageAnchor::from_counts(
                    anchor_message_count,
                    anchor_prefix_hash,
                    estimated_request_tokens,
                    round.usage.input_tokens,
                );
            }
            // Answer-local statistics remain distinct from the per-attempt
            // task spend already folded by the observer.
            round.cost_usd_micros = shape
                .pricing
                .as_ref()
                .and_then(|p| p.cost_for_usage(&round.usage));
            round.estimated_tokens = (round.usage.total() == 0).then(|| {
                estimated_request_tokens
                    .saturating_add(estimate_tokens(std::slice::from_ref(&round.message)))
            });

            match harness.on_response(&mut ctx, &round, &mut messages).await? {
                Flow::Continue => {}
                Flow::NextRound => continue,
                Flow::Stop(stop) => return Ok(stop),
            }

            let assistant = round.message;
            let calls = assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    leveler_model::ContentPart::ToolCall { call } => Some(call.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            ctx.note_text(&assistant.text_content());
            messages.push(assistant.clone());

            if calls.is_empty() {
                match harness.on_quiet(&mut ctx, assistant, &mut messages).await? {
                    Flow::Continue => {
                        let stop = ctx.stop(StopReason::ModelEnd, ctx.model_steps(), messages);
                        return harness.on_stop(&mut ctx, stop).await;
                    }
                    Flow::NextRound => continue,
                    Flow::Stop(stop) => return Ok(stop),
                }
            }

            match harness
                .execute_calls(&mut ctx, assistant, calls, &mut messages)
                .await?
            {
                Flow::Continue | Flow::NextRound => {}
                Flow::Stop(stop) => return Ok(stop),
            }
        }
    }
}

enum KernelRoundError<E> {
    Core(AgentCoreError),
    Host(E),
}
impl<E> From<AgentCoreError> for KernelRoundError<E> {
    fn from(error: AgentCoreError) -> Self {
        Self::Core(error)
    }
}
struct KernelObserver<'a, H> {
    harness: &'a mut H,
    ctx: &'a mut LoopContext,
    pricing: Option<&'a ModelPricing>,
    limits: &'a ModelStepLimits,
}
#[async_trait::async_trait]
impl<H: AgentHarness> ModelRoundObserver for KernelObserver<'_, H> {
    type Error = KernelRoundError<H::Error>;
    fn model_attempt_interrupt(&self) -> Option<CancellationToken> {
        self.harness.model_attempt_interrupt()
    }

    async fn before_attempt(&mut self) -> Result<(), Self::Error> {
        self.harness
            .before_model_attempt(self.ctx)
            .await
            .map_err(KernelRoundError::Host)
    }
    fn on_event(&mut self, event: AgentEvent) {
        self.harness.on_event(event);
    }
    fn on_request_started(&mut self) {
        self.harness.on_request_started();
    }
    async fn on_attempt(
        &mut self,
        mut attempt: leveler_model::ModelAttempt,
    ) -> Result<(), Self::Error> {
        if attempt.cost_usd_micros.is_none() {
            attempt.cost_usd_micros = attempt.usage.and_then(|usage| {
                self.pricing
                    .and_then(|pricing| pricing.cost_for_usage(&usage))
            });
        }
        self.ctx.record_spend(
            attempt.usage.unwrap_or_default(),
            attempt.cost_usd_micros,
            attempt.estimated_tokens,
        );
        self.harness
            .on_model_attempt(self.ctx, &attempt)
            .await
            .map_err(KernelRoundError::Host)?;
        if self.limits.max_cost_usd_micros.is_some() && attempt.cost_usd_micros.is_none() {
            return Err(AgentCoreError::InvalidLimits("provider usage is unavailable; the configured cost budget cannot admit further model calls".into()).into());
        }
        if attempt.error.is_some()
            && (self
                .limits
                .max_model_tokens
                .is_some_and(|cap| self.ctx.model_tokens_spent() >= cap)
                || self
                    .limits
                    .max_cost_usd_micros
                    .is_some_and(|cap| self.ctx.cost_spent_micros() >= cap))
        {
            return Err(AgentCoreError::InvalidLimits(
                "model budget exhausted by a failed attempt; retry refused".into(),
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::BasicHarness;
    use crate::limits::BudgetDimension;
    use crate::tool_runtime::{ToolOutcome, ToolRuntime, ToolRuntimeError};
    use async_trait::async_trait;
    use leveler_core::{RequestId, ToolCallId};
    use leveler_model::{
        ContentPart, FinishReason, ModelError, ModelEventStream, ModelProfile, ModelResponse, Role,
        TokenUsage, ToolCall, ToolDefinition, stream_from_response,
    };
    use std::sync::Mutex;

    /// A model that replays scripted responses in order.
    struct Scripted {
        responses: Mutex<Vec<ModelResponse>>,
        requests: Mutex<Vec<ModelRequest>>,
        /// The route this runtime reports, as a real provider registry does.
        /// `None` = a runtime that cannot name itself (the default).
        route: Option<leveler_model::RouteIdentity>,
    }

    impl Scripted {
        fn new(responses: Vec<ModelResponse>) -> Self {
            Self {
                responses: Mutex::new(responses),
                requests: Mutex::new(Vec::new()),
                route: None,
            }
        }

        fn with_route(mut self, route: leveler_model::RouteIdentity) -> Self {
            self.route = Some(route);
            self
        }
    }

    #[async_trait]
    impl ModelRuntime for Scripted {
        async fn stream(
            &self,
            request: ModelRequest,
            cancellation: CancellationToken,
        ) -> Result<ModelEventStream, ModelError> {
            Ok(stream_from_response(
                self.generate(request, cancellation).await?,
            ))
        }

        async fn generate(
            &self,
            request: ModelRequest,
            _cancellation: CancellationToken,
        ) -> Result<ModelResponse, ModelError> {
            self.requests.lock().unwrap().push(request);
            let mut responses = self.responses.lock().unwrap();
            if responses.is_empty() {
                return Err(ModelError::new(
                    leveler_model::ModelErrorKind::Other,
                    "script exhausted",
                ));
            }
            Ok(responses.remove(0))
        }

        async fn profile(&self, _model: &ModelRef) -> Result<ModelProfile, ModelError> {
            Err(ModelError::new(
                leveler_model::ModelErrorKind::Other,
                "unused",
            ))
        }

        fn route_identity(&self, _model: &ModelRef) -> Option<leveler_model::RouteIdentity> {
            self.route.clone()
        }
    }

    fn text(t: &str) -> ModelResponse {
        ModelResponse {
            request_id: RequestId::generate(),
            message: Message::text(Role::Assistant, t),
            finish_reason: FinishReason::Stop,
            usage: TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cached_input_tokens: 0,
                cached_input_tokens_reported: false,
                cache_creation_input_tokens: 0,
                reasoning_tokens: None,
            },
        }
    }

    fn call(name: &str, args: serde_json::Value) -> ModelResponse {
        ModelResponse {
            request_id: RequestId::generate(),
            message: Message {
                origin: None,
                role: Role::Assistant,
                content: vec![ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new("c1"),
                        name: name.to_string(),
                        arguments: args,
                    },
                }],
                route: None,
            },
            finish_reason: FinishReason::ToolCalls,
            usage: TokenUsage::default(),
        }
    }

    /// One assistant message carrying two tool calls.
    fn two_calls() -> ModelResponse {
        ModelResponse {
            request_id: RequestId::generate(),
            message: Message {
                origin: None,
                role: Role::Assistant,
                content: vec![
                    ContentPart::ToolCall {
                        call: ToolCall {
                            id: ToolCallId::new("c1"),
                            name: "echo".to_string(),
                            arguments: serde_json::json!({"text": "one"}),
                        },
                    },
                    ContentPart::ToolCall {
                        call: ToolCall {
                            id: ToolCallId::new("c2"),
                            name: "echo".to_string(),
                            arguments: serde_json::json!({"text": "two"}),
                        },
                    },
                ],
                route: None,
            },
            finish_reason: FinishReason::ToolCalls,
            usage: TokenUsage::default(),
        }
    }

    struct Echo;

    #[async_trait]
    impl ToolRuntime for Echo {
        fn definitions(&self) -> Vec<ToolDefinition> {
            vec![ToolDefinition {
                name: "echo".into(),
                description: "echo".into(),
                input_schema: serde_json::json!({"type": "object"}),
            }]
        }

        async fn execute(
            &self,
            call: ToolCall,
            _cancellation: CancellationToken,
        ) -> Result<ToolOutcome, ToolRuntimeError> {
            Ok(ToolOutcome::ok(
                call.arguments["text"].as_str().unwrap_or("").to_string(),
            ))
        }
    }

    #[test]
    fn concurrent_turns_never_share_accounting_handles() {
        let (template, _) = agent(Scripted::new(vec![]));
        let first = template.for_turn();
        let second = template.for_turn();
        assert!(!Arc::ptr_eq(
            &first.context_usage_anchor(),
            &second.context_usage_anchor()
        ));
        assert!(!Arc::ptr_eq(
            &first.compaction_record(),
            &second.compaction_record()
        ));
    }

    fn agent(model: Scripted) -> (Agent, Arc<Scripted>) {
        let model = Arc::new(model);
        (Agent::new(model.clone(), ModelRef::new("mock", "m")), model)
    }

    #[tokio::test]
    async fn tool_runtime_receives_model_step_when_provider_reuses_call_id() {
        struct StepAware;

        #[async_trait]
        impl ToolRuntime for StepAware {
            fn definitions(&self) -> Vec<ToolDefinition> {
                Echo.definitions()
            }

            async fn execute(
                &self,
                _call: ToolCall,
                _cancellation: CancellationToken,
            ) -> Result<ToolOutcome, ToolRuntimeError> {
                Ok(ToolOutcome::ok("missing model step"))
            }

            async fn execute_at_step(
                &self,
                _call: ToolCall,
                step: u32,
                _cancellation: CancellationToken,
            ) -> Result<ToolOutcome, ToolRuntimeError> {
                Ok(ToolOutcome::ok(format!("step {step}")))
            }
        }

        let (agent, model) = agent(Scripted::new(vec![
            call("echo", serde_json::json!({"text": "one"})),
            call("echo", serde_json::json!({"text": "two"})),
            text("done"),
        ]));
        agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut BasicHarness::new(StepAware),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = model.requests.lock().unwrap();
        let results: Vec<_> = requests[2]
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => {
                    Some((result.call_id.as_str(), result.content.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(results, [("c1", "step 1"), ("c1", "step 2")]);
    }

    #[tokio::test]
    async fn request_observations_are_fresh_and_count_against_unreported_usage() {
        struct Observed(BasicHarness<Echo>, u64, Vec<u64>);
        #[async_trait]
        impl AgentHarness for Observed {
            type Stop = crate::stop::LoopStop;
            type Error = AgentCoreError;
            fn on_event(&mut self, event: AgentEvent) {
                if let AgentEvent::ContextUsage(accounting) = event {
                    self.2.push(accounting.used_tokens);
                }
            }
            fn tool_definitions(&self) -> Vec<ToolDefinition> {
                self.0.tool_definitions()
            }
            fn request_context(&self, ctx: &LoopContext) -> leveler_model::ControlContext {
                leveler_model::ControlContext {
                    blocks: vec![leveler_model::PromptSegment::control(
                        "execution_state",
                        leveler_model::PromptSource::ExecutionState,
                        leveler_model::PromptAuthority::RuntimeFact,
                        leveler_model::SegmentLifecycle::RequestEphemeral,
                        false,
                        format!(
                            "observation step={} {}",
                            ctx.model_steps(),
                            "state ".repeat(100)
                        ),
                    )],
                }
            }
            async fn execute_calls(
                &mut self,
                ctx: &mut LoopContext,
                assistant: Message,
                calls: Vec<ToolCall>,
                messages: &mut Vec<Message>,
            ) -> Result<Flow<Self::Stop>, Self::Error> {
                self.0.execute_calls(ctx, assistant, calls, messages).await
            }
            async fn on_stop(
                &mut self,
                ctx: &mut LoopContext,
                stop: Self::Stop,
            ) -> Result<Self::Stop, Self::Error> {
                self.1 = ctx.usage().estimated_model_tokens;
                self.0.on_stop(ctx, stop).await
            }
        }
        let first = call("echo", serde_json::json!({"text":"a"}));
        let first_message = first.message.clone();
        let (agent, model) = agent(Scripted::new(vec![first, text("done")]));
        let mut harness = Observed(BasicHarness::new(Echo), 0, Vec::new());
        let stop = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for (i, request) in requests.iter().enumerate() {
            assert!(
                !request
                    .messages
                    .iter()
                    .any(|m| m.text_content().starts_with("observation step=")),
                "host control context must never become a conversation message"
            );
            let observations = &request.control_context.blocks;
            assert_eq!(observations.len(), 1);
            assert_eq!(observations[0].name, "execution_state");
            assert!(!observations[0].stable);
            assert!(
                observations[0]
                    .text
                    .starts_with(&format!("observation step={}", i + 1))
            );
            let without_control = RequestProjection::project(
                &request.messages,
                &request.tools,
                ReasoningReplayContract::NONE,
                ReasoningRetention::All,
            );
            assert!(
                request.projection.as_ref().unwrap().estimated_tokens()
                    > without_control.estimated_tokens(),
                "context accounting must include host control blocks"
            );
            let accounting_without_control = ContextAccounting::compute(
                request.model.clone(),
                &without_control,
                None,
                None,
                None,
            );
            assert!(
                harness.2[i] > accounting_without_control.used_tokens,
                "published context usage must include host control blocks"
            );
        }
        assert!(
            !stop
                .messages
                .iter()
                .any(|m| m.text_content().starts_with("observation step="))
        );
        assert_eq!(
            harness.1,
            requests[0]
                .projection
                .as_ref()
                .expect("the kernel projects every request")
                .estimated_tokens()
                + estimate_tokens(&[first_message]),
            "missing provider usage must still bill the entire request projection, \
             tool schemas included"
        );
    }

    /// The retention policy is a REQUEST projection, and on a route that
    /// replays captured reasoning the provider requires every retained turn's
    /// reasoning, so the arm is reported as protocol-protected rather than
    /// applied. The transcript handed back to the caller keeps every block.
    #[tokio::test]
    async fn reasoning_retention_projects_the_request_without_touching_the_transcript() {
        /// The route this transcript was produced by. Provenance is recorded by
        /// the runtime; an unproven turn's reasoning is withheld, so a test
        /// about replay must build history this route could have produced.
        fn own_route() -> leveler_model::RouteIdentity {
            leveler_model::RouteIdentity {
                provider: "p".into(),
                model: "m".into(),
                api: Some(leveler_model::ProtocolKind::OpenAiChat),
                deployment: None,
            }
        }
        fn reasoning_turn(i: usize) -> Message {
            Message {
                origin: None,
                role: Role::Assistant,
                content: vec![
                    ContentPart::Reasoning {
                        text: format!("r{i}"),
                    },
                    ContentPart::Text {
                        text: format!("t{i}"),
                    },
                ],
                route: Some(own_route()),
            }
        }
        fn tool_turn(i: usize) -> Message {
            Message {
                origin: None,
                role: Role::Tool,
                content: vec![ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: ToolCallId::new(format!("c{i}")),
                        content: format!("o{i}"),
                        is_error: false,
                    },
                }],
                route: None,
            }
        }
        fn transcript() -> Vec<Message> {
            let mut messages = vec![Message::text(Role::User, "go")];
            for i in 1..=5 {
                messages.push(reasoning_turn(i));
                messages.push(tool_turn(i));
            }
            messages
        }
        /// Reasoning the provider actually receives, read from the request's
        /// projection — the one owner of that decision.
        fn projected_reasoning(request: &ModelRequest) -> Vec<String> {
            request
                .projection
                .as_ref()
                .expect("the kernel projects every request")
                .messages()
                .iter()
                .filter_map(|m| match &m.reasoning {
                    leveler_model::ProjectedReasoning::Captured(text) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        }

        /// Reasoning the request still carries as its semantic source: the
        /// kernel never rewrites the conversation it was given.
        fn source_reasoning(request: &ModelRequest) -> usize {
            request
                .messages
                .iter()
                .map(|m| {
                    m.content
                        .iter()
                        .filter(|p| matches!(p, ContentPart::Reasoning { .. }))
                        .count()
                })
                .sum()
        }
        fn assistant_texts(request: &ModelRequest) -> Vec<String> {
            request
                .messages
                .iter()
                .filter(|m| m.role == Role::Assistant)
                .map(|m| m.text_content())
                .collect()
        }

        // A route that replays captured reasoning requires all of it, so the
        // arm's window is reported as protocol-protected, never applied.
        for (policy, expected, protected) in [
            (ReasoningRetention::All, 5, 0),
            (ReasoningRetention::LastTurns(3), 5, 2),
            (ReasoningRetention::None, 5, 5),
        ] {
            let (agent, model) = agent(Scripted::new(vec![text("done")]).with_route(own_route()));
            let agent = agent
                .with_reasoning_replay(leveler_model::ReasoningReplayContract::raw_field(
                    leveler_model::ReasoningReplayScope::Always,
                    leveler_model::MissingReasoningReplay::Omit,
                ))
                .with_reasoning_retention(policy);
            let mut harness = BasicHarness::new(Echo);
            let stop = agent
                .run(transcript(), &mut harness, CancellationToken::new())
                .await
                .unwrap();
            let requests = model.requests.lock().unwrap();
            assert_eq!(requests.len(), 1, "{policy:?}");
            assert_eq!(
                projected_reasoning(&requests[0]).len(),
                expected,
                "{policy:?}: every retained turn's reasoning is replayed"
            );
            assert_eq!(
                requests[0]
                    .projection
                    .as_ref()
                    .expect("the kernel projects every request")
                    .summary()
                    .protocol_protected_turns,
                protected,
                "{policy:?}: the arm's difference is reported, not absorbed"
            );
            assert_eq!(
                source_reasoning(&requests[0]),
                5,
                "{policy:?}: the request's semantic source is never rewritten"
            );
            assert_eq!(
                assistant_texts(&requests[0]),
                vec!["t1", "t2", "t3", "t4", "t5"],
                "{policy:?} must keep every assistant text"
            );
            // The transcript handed back to the caller is untouched: the
            // policy only ever projects the provider request.
            let visible_reasoning: usize = stop
                .messages
                .iter()
                .map(|m| {
                    m.content
                        .iter()
                        .filter(|p| matches!(p, ContentPart::Reasoning { .. }))
                        .count()
                })
                .sum();
            assert_eq!(
                visible_reasoning, 5,
                "{policy:?} must not mutate the transcript"
            );
        }
    }

    /// A cross-model handover, end to end through the kernel.
    ///
    /// Model A runs a tool round with private reasoning, the user switches to
    /// model B, B continues the same task, and then switches back to A. What
    /// must hold:
    ///
    /// * B never receives A's reasoning as if it were its own thinking;
    /// * B receives the whole task: the user turn, A's assistant text, A's tool
    ///   call and the tool result;
    /// * switching back to A makes A's own earlier reasoning replayable again;
    /// * the transcript handed to the caller is never rewritten.
    #[tokio::test]
    async fn a_cross_model_handover_keeps_the_task_and_drops_private_reasoning() {
        let route_a = leveler_model::RouteIdentity {
            provider: "deepseek".into(),
            model: "deepseek-flash".into(),
            api: Some(leveler_model::ProtocolKind::OpenAiChat),
            deployment: None,
        };
        let route_b = leveler_model::RouteIdentity {
            provider: "bigmodel".into(),
            model: "glm-5.3".into(),
            api: Some(leveler_model::ProtocolKind::OpenAiChat),
            deployment: None,
        };

        // A: one tool round whose assistant turn reasons before calling.
        let reasoning_call = ModelResponse {
            request_id: RequestId::generate(),
            message: Message {
                origin: None,
                role: Role::Assistant,
                content: vec![
                    ContentPart::Reasoning {
                        text: "A's private reasoning".into(),
                    },
                    ContentPart::Text {
                        text: "checking the clock".into(),
                    },
                    ContentPart::ToolCall {
                        call: ToolCall {
                            id: ToolCallId::new("c1"),
                            name: "echo".into(),
                            arguments: serde_json::json!({"text": "12:00 UTC"}),
                        },
                    },
                ],
                route: None,
            },
            finish_reason: FinishReason::ToolCalls,
            usage: TokenUsage::default(),
        };
        let (agent_a, model_a) = agent(
            Scripted::new(vec![reasoning_call, text("A finished")]).with_route(route_a.clone()),
        );
        let agent_a =
            agent_a.with_reasoning_replay(leveler_model::ReasoningReplayContract::raw_field(
                leveler_model::ReasoningReplayScope::WhenToolsPresent,
                leveler_model::MissingReasoningReplay::EmptyString,
            ));
        let mut harness = BasicHarness::new(Echo);
        let stop = agent_a
            .run(
                vec![Message::user_input("what time is it? use the tool")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let transcript = stop.messages;
        {
            let requests = model_a.requests.lock().unwrap();
            assert_eq!(requests.len(), 2);
            // Same route: the second A request replays A's own reasoning.
            let replayed: Vec<String> = requests[1]
                .projection
                .as_ref()
                .unwrap()
                .messages()
                .iter()
                .filter_map(|m| match &m.reasoning {
                    leveler_model::ProjectedReasoning::Captured(text) => Some(text.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(replayed, vec!["A's private reasoning"]);
        }
        // The kernel stamped the producing route on the assistant turn.
        let authored = transcript
            .iter()
            .find(|m| m.role == Role::Assistant)
            .expect("an assistant turn");
        assert_eq!(authored.route.as_ref(), Some(&route_a));

        // B continues the same transcript. Its route is not A's.
        let (agent_b, model_b) =
            agent(Scripted::new(vec![text("B continued")]).with_route(route_b.clone()));
        let agent_b =
            agent_b.with_reasoning_replay(leveler_model::ReasoningReplayContract::raw_field(
                leveler_model::ReasoningReplayScope::WhenToolsPresent,
                leveler_model::MissingReasoningReplay::Omit,
            ));
        let mut harness = BasicHarness::new(Echo);
        let stop_b = agent_b
            .run(transcript.clone(), &mut harness, CancellationToken::new())
            .await
            .unwrap();
        {
            let requests = model_b.requests.lock().unwrap();
            // The handover request is the first one B sends.
            let projection = requests[0].projection.as_ref().unwrap();
            let summary = projection.summary();
            assert_eq!(
                summary.foreign_turns, 2,
                "both of A's assistant turns are another route's"
            );
            assert_eq!(summary.carried_turns, 0);
            for message in projection.messages() {
                if message.role == Role::Assistant {
                    assert_ne!(
                        message.reasoning.as_wire(),
                        Some("A's private reasoning"),
                        "another model's reasoning must never be replayed"
                    );
                }
            }
            // The task survives: assistant text, tool call and tool result.
            let contents: Vec<&ContentPart> = projection
                .messages()
                .iter()
                .flat_map(|m| m.content.iter())
                .collect();
            assert!(contents.iter().any(|part| matches!(
                part,
                ContentPart::Text { text } if text == "checking the clock"
            )));
            assert!(
                contents
                    .iter()
                    .any(|part| matches!(part, ContentPart::ToolCall { .. })),
                "B must see the tool call A made"
            );
            assert!(
                contents
                    .iter()
                    .any(|part| matches!(part, ContentPart::ToolResult { .. })),
                "B must see the tool result the task depends on"
            );
        }

        // Switching back to A: A's own turn is this model's reasoning again, and
        // B's prose joins the same history as plain task context.
        let switched_back = stop_b.messages;
        let (agent_a2, model_a2) =
            agent(Scripted::new(vec![text("A resumed")]).with_route(route_a.clone()));
        let agent_a2 =
            agent_a2.with_reasoning_replay(leveler_model::ReasoningReplayContract::raw_field(
                leveler_model::ReasoningReplayScope::WhenToolsPresent,
                leveler_model::MissingReasoningReplay::EmptyString,
            ));
        let mut harness = BasicHarness::new(Echo);
        agent_a2
            .run(switched_back, &mut harness, CancellationToken::new())
            .await
            .unwrap();
        {
            let requests = model_a2.requests.lock().unwrap();
            let projection = requests[0].projection.as_ref().unwrap();
            let replayed: Vec<String> = projection
                .messages()
                .iter()
                .filter_map(|m| match &m.reasoning {
                    leveler_model::ProjectedReasoning::Captured(text) => Some(text.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                replayed,
                vec!["A's private reasoning"],
                "A's own history is replayable again after switching back"
            );
            assert!(
                projection.summary().foreign_turns >= 1,
                "B's turn is foreign"
            );
            assert!(
                projection
                    .messages()
                    .iter()
                    .any(|m| m.role == Role::Assistant
                        && m.content.iter().any(|p| matches!(
                            p,
                            ContentPart::Text { text } if text == "B continued"
                        ))),
                "B's answer stays in the task context"
            );
        }
    }

    /// §A: one logical model request plus the tool batch it produced is exactly
    /// ONE model step, however many calls that batch carried. Two steps here =
    /// the batched request, then the request that ends the run.
    #[tokio::test]
    async fn one_model_step_covers_a_whole_tool_batch() {
        let (agent, _) = agent(Scripted::new(vec![two_calls(), text("done")]));
        let mut harness = BasicHarness::new(Echo);
        let stop = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            stop.model_steps, 2,
            "a two-call batch is one step, and the closing request is the second"
        );
    }

    #[tokio::test]
    async fn a_tool_result_is_fed_back_in_call_order_and_the_run_ends_where_the_model_stops() {
        let (agent, model) = agent(Scripted::new(vec![
            call("echo", serde_json::json!({"text": "pong"})),
            text("done"),
        ]));
        let mut harness = BasicHarness::new(Echo);
        let stop = agent
            .run(
                vec![Message::text(Role::User, "ping")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(stop.reason, StopReason::ModelEnd);
        assert_eq!(stop.model_steps, 2);
        assert_eq!(stop.last_text, "done");
        // user, assistant(call), tool(result), assistant(done)
        assert_eq!(stop.messages.len(), 4);
        assert_eq!(stop.messages[2].role, Role::Tool);
        assert!(matches!(
            &stop.messages[2].content[0],
            ContentPart::ToolResult { result } if result.content == "pong" && !result.is_error
        ));
        // The second request carried the tool result and advertised the tool.
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].messages.len(), 3);
        assert_eq!(requests[1].tools.len(), 1);
    }

    #[tokio::test]
    async fn the_window_limit_ends_the_run_without_another_model_call() {
        let (agent, model) = agent(Scripted::new(vec![
            call("echo", serde_json::json!({"text": "a"})),
            call("echo", serde_json::json!({"text": "b"})),
            text("never asked"),
        ]));
        let agent = agent.with_limits(ModelStepLimits {
            model_step_window_limit: Some(2),
            ..ModelStepLimits::default()
        });
        let stop = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut BasicHarness::new(Echo),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(stop.reason, StopReason::ModelStepWindowLimit { limit: 2 });
        assert_eq!(stop.model_steps, 2);
        assert_eq!(model.requests.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn the_token_cap_binds_on_reported_usage() {
        let (agent, _) = agent(Scripted::new(vec![text("first"), text("second")]));
        let agent = agent.with_limits(ModelStepLimits {
            max_model_tokens: Some(15),
            ..ModelStepLimits::default()
        });
        // A harness that always asks for another model step, so only the cap ends it.
        struct Again;
        #[async_trait]
        impl AgentHarness for Again {
            type Stop = crate::stop::LoopStop;
            type Error = AgentCoreError;
            fn tool_definitions(&self) -> Vec<ToolDefinition> {
                Vec::new()
            }
            async fn on_quiet(
                &mut self,
                _ctx: &mut LoopContext,
                _assistant: Message,
                messages: &mut Vec<Message>,
            ) -> Result<Flow<Self::Stop>, Self::Error> {
                messages.push(Message::text(Role::User, "more"));
                Ok(Flow::NextRound)
            }
            async fn execute_calls(
                &mut self,
                _ctx: &mut LoopContext,
                _assistant: Message,
                _calls: Vec<ToolCall>,
                _messages: &mut Vec<Message>,
            ) -> Result<Flow<Self::Stop>, Self::Error> {
                unreachable!()
            }
            async fn on_stop(
                &mut self,
                _ctx: &mut LoopContext,
                stop: crate::stop::LoopStop,
            ) -> Result<Self::Stop, Self::Error> {
                Ok(stop)
            }
        }
        let stop = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut Again,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        match stop.reason {
            StopReason::BudgetExhausted(e) => {
                assert_eq!(e.dimension, BudgetDimension::ModelTokens);
                assert_eq!(e.spent, 15);
            }
            other => panic!("expected a token budget stop, got {other:?}"),
        }
        assert_eq!(stop.model_steps, 1);
    }

    #[tokio::test]
    async fn missing_usage_is_not_a_free_call_under_a_cost_cap() {
        let mut response = text("answer");
        response.usage = TokenUsage::default();
        let (agent, model) = agent(Scripted::new(vec![response]));
        let agent = agent
            .with_pricing(Some(ModelPricing {
                input_usd_per_mtok: 1.0,
                output_usd_per_mtok: 2.0,
                cached_input_usd_per_mtok: None,
            }))
            .with_limits(ModelStepLimits {
                max_cost_usd_micros: Some(1000),
                ..Default::default()
            });
        let error = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut BasicHarness::new(Echo),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, AgentCoreError::InvalidLimits(_)));
        assert_eq!(model.requests.lock().unwrap().len(), 1);
    }
    #[tokio::test]
    async fn a_cost_cap_without_pricing_is_refused_before_any_model_call() {
        let (agent, model) = agent(Scripted::new(vec![text("x")]));
        let agent = agent.with_limits(ModelStepLimits {
            max_cost_usd_micros: Some(1),
            ..ModelStepLimits::default()
        });
        let err = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut BasicHarness::new(Echo),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AgentCoreError::InvalidLimits(_)), "{err}");
        assert!(model.requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_external_cancel_ends_the_run_as_cancelled() {
        let (agent, _) = agent(Scripted::new(vec![text("x")]));
        let token = CancellationToken::new();
        token.cancel();
        let stop = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut BasicHarness::new(Echo),
                token,
            )
            .await
            .unwrap();
        assert_eq!(stop.reason, StopReason::Cancelled);
    }
    // ── Dynamic output budget and provider-usage anchoring ───────────────

    struct CapturingHarness {
        inner: BasicHarness<Echo>,
        accounting: Arc<Mutex<Vec<ContextAccounting>>>,
    }

    #[async_trait]
    impl AgentHarness for CapturingHarness {
        type Stop = crate::stop::LoopStop;
        type Error = AgentCoreError;
        fn on_event(&mut self, event: AgentEvent) {
            if let AgentEvent::ContextUsage(accounting) = event {
                self.accounting.lock().unwrap().push(*accounting);
            }
        }
        fn tool_definitions(&self) -> Vec<ToolDefinition> {
            self.inner.tool_definitions()
        }
        async fn execute_calls(
            &mut self,
            ctx: &mut LoopContext,
            assistant: Message,
            calls: Vec<ToolCall>,
            messages: &mut Vec<Message>,
        ) -> Result<Flow<Self::Stop>, Self::Error> {
            self.inner
                .execute_calls(ctx, assistant, calls, messages)
                .await
        }
        async fn on_stop(
            &mut self,
            ctx: &mut LoopContext,
            stop: Self::Stop,
        ) -> Result<Self::Stop, Self::Error> {
            self.inner.on_stop(ctx, stop).await
        }
    }

    fn tool_call_with_usage() -> ModelResponse {
        let mut response = call("echo", serde_json::json!({"text": "a"}));
        response.usage = TokenUsage {
            input_tokens: 20,
            output_tokens: 5,
            cached_input_tokens: 0,
            cached_input_tokens_reported: false,
            cache_creation_input_tokens: 0,
            reasoning_tokens: None,
        };
        response
    }

    #[tokio::test]
    async fn a_request_output_budget_is_the_remaining_room_bounded_by_the_limit() {
        let (agent, model) = agent(Scripted::new(vec![text("done")]));
        let agent = agent
            .with_context_window(500)
            .with_max_output_tokens(Some(1_000))
            .with_output_budget_policy(100, 50);
        let accounting = Arc::new(Mutex::new(Vec::new()));
        let mut harness = CapturingHarness {
            inner: BasicHarness::new(Echo),
            accounting: accounting.clone(),
        };
        agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let projected = requests[0].projection.as_ref().unwrap().estimated_tokens();
        let expected = (500u64.saturating_sub(projected).saturating_sub(100)).min(1_000) as u32;
        assert!(
            expected > 0 && expected < 1_000,
            "fixture needs a clamped budget: {expected}"
        );
        assert_eq!(
            requests[0].max_output_tokens,
            Some(expected),
            "the configured 1 000 output limit is a ceiling, not a fixed reservation"
        );
        let snapshots = accounting.lock().unwrap();
        let snapshot = snapshots.last().unwrap();
        assert_eq!(snapshot.output_budget_tokens, Some(u64::from(expected)));
        assert_eq!(snapshot.output_limit_tokens, Some(1_000));
        assert_eq!(snapshot.safety_margin_tokens, Some(100));
        assert_eq!(snapshot.effective_input_tokens, None);
    }

    #[tokio::test]
    async fn a_provider_prompt_measurement_anchors_the_next_request_budget() {
        let (agent, model) = agent(Scripted::new(vec![tool_call_with_usage(), text("done")]));
        let agent = agent
            .with_context_window(4_000)
            .with_max_output_tokens(Some(3_000))
            .with_output_budget_policy(100, 50);
        let accounting = Arc::new(Mutex::new(Vec::new()));
        let mut harness = CapturingHarness {
            inner: BasicHarness::new(Echo),
            accounting: accounting.clone(),
        };
        agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let p1 = requests[0].projection.as_ref().unwrap().estimated_tokens();
        let p2 = requests[1].projection.as_ref().unwrap().estimated_tokens();
        assert!(p2 > p1);
        let growth = p2.saturating_sub(p1);
        let scaled_growth = if p1 == 0 {
            growth
        } else {
            (u128::from(growth) * 20).div_ceil(u128::from(p1)) as u64
        };
        let anchored = 20u64.saturating_add(scaled_growth);
        let expected = (4_000u64.saturating_sub(anchored).saturating_sub(100)).min(3_000) as u32;
        let snapshots = accounting.lock().unwrap();
        assert_eq!(snapshots[0].effective_input_tokens, None);
        let second = &snapshots[1];
        assert_eq!(second.effective_input_tokens, Some(anchored));
        assert_eq!(second.context_usage_tokens(), anchored);
        assert_eq!(second.output_budget_tokens, Some(u64::from(expected)));
        assert_eq!(requests[1].max_output_tokens, Some(expected));
    }

    #[tokio::test]
    async fn a_rebuilt_retained_facts_row_does_not_drop_the_cross_turn_anchor() {
        let mut first_response = text("first answer");
        first_response.usage = TokenUsage {
            input_tokens: 20,
            output_tokens: 5,
            cached_input_tokens: 0,
            cached_input_tokens_reported: false,
            cache_creation_input_tokens: 0,
            reasoning_tokens: None,
        };
        let shared: leveler_model::SharedContextUsageAnchor = Arc::new(Mutex::new(None));
        let (first_agent, first_model) = agent(Scripted::new(vec![first_response]));
        let first_agent = first_agent
            .with_context_window(4_000)
            .with_max_output_tokens(Some(3_000))
            .with_output_budget_policy(100, 50)
            .with_context_usage_anchor(shared.clone());
        let opening = vec![
            Message::text(Role::System, "system prompt"),
            Message::text(Role::User, "long user message"),
            Message::text(Role::User, "[Earlier context was compacted]"),
            Message::text(
                Role::System,
                "## Retained execution facts (deterministic, not the model summary)\nExecution so far: model_steps=1",
            ),
            Message::text(Role::User, "retained tail"),
        ];
        let mut harness = BasicHarness::new(Echo);
        let stop = first_agent
            .run(opening.clone(), &mut harness, CancellationToken::new())
            .await
            .unwrap();
        let first_request_messages = first_model.requests.lock().unwrap()[0].messages.clone();
        let p1 = first_model.requests.lock().unwrap()[0]
            .projection
            .as_ref()
            .unwrap()
            .estimated_tokens();
        assert!(stop.messages.len() >= 2);

        // Next turn: the same conversation prefix plus a rebuilt facts row (its
        // progress counters advanced), the assistant reply, and a new user row.
        let mut next_messages = first_request_messages;
        next_messages[3] = Message::text(
            Role::System,
            "## Retained execution facts (deterministic, not the model summary)\nExecution so far: model_steps=2",
        );
        next_messages.push(Message::text(Role::Assistant, "first answer"));
        next_messages.push(Message::text(Role::User, "next question"));

        let (second_agent, second_model) = agent(Scripted::new(vec![text("second answer")]));
        let accounting = Arc::new(Mutex::new(Vec::new()));
        let second_agent = second_agent
            .with_context_window(4_000)
            .with_max_output_tokens(Some(3_000))
            .with_output_budget_policy(100, 50)
            .with_context_usage_anchor(shared);
        let mut second_harness = CapturingHarness {
            inner: BasicHarness::new(Echo),
            accounting: accounting.clone(),
        };
        second_agent
            .run(next_messages, &mut second_harness, CancellationToken::new())
            .await
            .unwrap();
        let requests = second_model.requests.lock().unwrap();
        let p2 = requests[0].projection.as_ref().unwrap().estimated_tokens();
        assert!(p2 > p1, "fixture needs growth: {p1} -> {p2}");
        let growth = p2 - p1;
        let scaled_growth = (u128::from(growth) * 20).div_ceil(u128::from(p1)) as u64;
        let anchored = 20u64 + scaled_growth;
        let expected = (4_000u64.saturating_sub(anchored).saturating_sub(100)).min(3_000) as u32;
        let snapshots = accounting.lock().unwrap();
        assert_eq!(
            snapshots[0].effective_input_tokens,
            Some(anchored),
            "the provider measurement must survive the rebuilt facts row"
        );
        assert_eq!(requests[0].max_output_tokens, Some(expected));
    }

    #[tokio::test]
    async fn a_request_without_a_meaningful_output_allowance_is_refused_not_sent() {
        let (agent, model) = agent(Scripted::new(vec![text("never")]));
        let agent = agent
            .with_context_window(60)
            .with_max_output_tokens(Some(500))
            .with_output_budget_policy(40, 50);
        let mut harness = BasicHarness::new(Echo);
        let error = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, AgentCoreError::ContextExhausted(_)),
            "{error}"
        );
        assert!(
            model.requests.lock().unwrap().is_empty(),
            "a request that cannot fund a meaningful answer must not be sent"
        );
    }

    #[tokio::test]
    async fn a_request_over_the_provider_input_limit_is_refused_not_sent() {
        let (agent, model) = agent(Scripted::new(vec![text("never")]));
        let agent = agent
            .with_max_input_tokens(5)
            .with_max_output_tokens(Some(100))
            .with_output_budget_policy(10, 10);
        let mut harness = BasicHarness::new(Echo);
        let error = agent
            .run(
                vec![Message::text(
                    Role::User,
                    "this prompt is far longer than five tokens",
                )],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        match error {
            AgentCoreError::ContextExhausted(message) => {
                assert!(message.contains("maximum input tokens"), "{message}")
            }
            other => panic!("expected ContextExhausted, got {other}"),
        }
        assert!(
            model.requests.lock().unwrap().is_empty(),
            "a request over max_input_tokens must not be sent"
        );
    }

    /// A committed live model switch takes effect at the NEXT request
    /// boundary: the request already admitted keeps the route it started on,
    /// and the request assembled after the boundary addresses the new model
    /// under that model's own completion and context budget.
    #[tokio::test]
    async fn a_host_can_replace_the_request_shape_at_a_round_boundary() {
        struct Switching {
            inner: BasicHarness<Echo>,
            shape: Option<Arc<Mutex<RequestShape>>>,
            boundary: u32,
        }
        #[async_trait]
        impl AgentHarness for Switching {
            type Stop = crate::stop::LoopStop;
            type Error = AgentCoreError;

            fn tool_definitions(&self) -> Vec<ToolDefinition> {
                self.inner.tool_definitions()
            }

            fn adopt_request_shape(&mut self, shape: Arc<Mutex<RequestShape>>) {
                self.shape = Some(shape);
            }

            async fn on_round_start(
                &mut self,
                ctx: &mut LoopContext,
                messages: &mut Vec<Message>,
            ) -> Result<Flow<Self::Stop>, Self::Error> {
                if ctx.model_steps() == self.boundary
                    && let Some(shape) = &self.shape
                {
                    let mut shape = shape.lock().unwrap();
                    shape.model = ModelRef::new("mock", "b");
                    shape.max_output_tokens = Some(2048);
                    shape.context_window = Some(200_000);
                }
                self.inner.on_round_start(ctx, messages).await
            }

            async fn execute_calls(
                &mut self,
                ctx: &mut LoopContext,
                assistant: Message,
                calls: Vec<ToolCall>,
                messages: &mut Vec<Message>,
            ) -> Result<Flow<Self::Stop>, Self::Error> {
                self.inner
                    .execute_calls(ctx, assistant, calls, messages)
                    .await
            }

            async fn on_stop(
                &mut self,
                ctx: &mut LoopContext,
                stop: Self::Stop,
            ) -> Result<Self::Stop, Self::Error> {
                self.inner.on_stop(ctx, stop).await
            }
        }

        let (agent, model) = agent(Scripted::new(vec![
            call("echo", serde_json::json!({"text": "a"})),
            text("done"),
        ]));
        let mut harness = Switching {
            inner: BasicHarness::new(Echo),
            shape: None,
            // The round that starts after the first one completed.
            boundary: 1,
        };
        let stop = agent
            .run(
                vec![Message::text(Role::User, "go")],
                &mut harness,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(stop.model_steps, 2);
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].model,
            ModelRef::new("mock", "m"),
            "the admitted request keeps the shape it started on"
        );
        assert_eq!(
            requests[1].model,
            ModelRef::new("mock", "b"),
            "the request after the boundary uses the committed model"
        );
        assert_eq!(
            requests[1].max_output_tokens,
            Some(2048),
            "the new model's completion ceiling is re-read, not the old one's"
        );
    }
}
