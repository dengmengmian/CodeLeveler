//! Shared conversion of normalized model attempt facts into the request ledger.

use leveler_core::SessionId;
use leveler_model::{FinishReason, ModelAttempt, ModelRef, ReasoningEffort, TokenUsage};
pub use leveler_storage::ModelCallKind;

/// Diagnostic facts for one provider attempt, including failed attempts.
/// Persisting the normalized finish reason distinguishes truncation from completion.
#[derive(Debug, Clone)]
pub struct ModelRequestRecord<K = ModelCallKind> {
    /// Host-selected attribution scope for budgeting and recovery, such as a root turn.
    pub budget_scope: Option<String>,
    /// Admission estimate when usage is absent; never provider-reported usage.
    pub estimated_tokens: Option<u64>,
    /// The provider's request id, when it reported one. A diagnostic, not a
    /// key: the engine generates the row's identity, because a repeated
    /// provider id used to abort the turn on a UNIQUE violation.
    pub provider_request_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub usage: TokenUsage,
    pub finish_reason: Option<FinishReason>,
    /// Stable failure class for attempts that did not finish normally.
    pub error_kind: Option<String>,
    /// JSON observation of the response whose body could not be read, when the
    /// failure carried one. Diagnostic only; never an input to delivery, retry
    /// or settlement.
    pub error_detail: Option<String>,
    pub latency_ms: u64,
    /// Wall-clock duration of this attempt. `None` on a path that never
    /// measured it — an absent measurement, never a zero.
    pub attempt_ms: Option<u64>,
    /// Request start to response headers.
    pub connect_ms: Option<u64>,
    /// Request start to the first generated content event. Synthetic start
    /// markers and usage-only events are not tokens.
    pub ttft_ms: Option<u64>,
    /// Longest stretch inside the stream with no event at all.
    pub max_event_gap_ms: Option<u64>,
    /// Retry contribution: 1 for a retried attempt, 0 for an initial attempt.
    /// Legacy rows aggregate retries for a logical call; summing this field
    /// retains the total number of retries across both formats.
    pub retry_count: u32,
    /// The runtime's own estimate of the prompt it sent, priced over the
    /// provider-visible request projection. Beside — never instead of —
    /// `usage.input_tokens`: the provider's number is what was billed.
    /// `None` on a path that never projected a request (an auxiliary call).
    pub projected_input_tokens: Option<u64>,
    /// The runtime's own estimate of how much of that projected prompt was the
    /// historical-reasoning channel — the replayed thinking the route carries.
    /// `Some(0)` is "projected, and this route carries no reasoning"; `None`
    /// is "no projection was measured". Beside
    /// [`Self::usage`]`.reasoning_tokens`, which is a SUBSET of the
    /// provider's *output*; this is a slice of the *input*.
    pub projected_reasoning_tokens: Option<u64>,
    /// Which lane this call belongs to. A fold's summarization is a provider
    /// call like any other; recording it under its own lane is what lets a
    /// session's cost be attributed to the work versus the overhead.
    pub kind: K,
    /// The sub-agent that made this call, or `None` for the parent's own. A
    /// child runs as an owned `'static` future and cannot borrow the parent's
    /// sink, so its records travel back over the progress channel carrying
    /// this; without it a reviewer's spend has nowhere to land.
    pub agent_id: Option<String>,
    /// Estimated cost in micro-USD, priced where the model has pricing
    /// configured. `None` means unpriced, never free.
    pub cost_usd_micros: Option<u64>,
    /// The reasoning effort this call asked the provider for (`high`, …), as
    /// sent on the wire. `None`: the request named none, so the provider's
    /// default applied. Recorded so an agent's declared effort can be checked
    /// against what actually ran, not against configuration.
    pub reasoning_effort: Option<String>,
}

impl<K> ModelRequestRecord<K> {
    /// Fill in the estimated cost from the model's pricing, if any.
    ///
    /// Cost is priced once, here, against the usage the provider actually
    /// reported — including how much of the prompt it served from cache. A row
    /// that carries its own cost can be summed later without re-deriving it
    /// from a price table that may since have changed.
    ///
    /// Reasoning tokens are deliberately absent from the pricing inputs: the
    /// provider's `output_tokens` already contains them, so charging them again
    /// would bill the same thinking twice.
    pub fn priced(mut self, pricing: Option<&leveler_model::ModelPricing>) -> Self {
        if self.cost_usd_micros.is_none() {
            self.cost_usd_micros = pricing
                .filter(|_| self.usage.total() > 0)
                .and_then(|p| p.cost_for_usage(&self.usage));
        }
        self
    }
}

impl<K> ModelRequestRecord<K> {
    /// Use the same normalized facts reported to the observing harness after
    /// each physical attempt. ModelAttempt's request ID is local, so it cannot
    /// supply an upstream provider request ID.
    pub fn from_attempt(
        attempt: &ModelAttempt,
        model: &ModelRef,
        kind: K,
        reasoning_effort: Option<ReasoningEffort>,
    ) -> Self {
        Self {
            budget_scope: None,
            estimated_tokens: attempt.estimated_tokens,
            provider_request_id: None,
            provider: model.provider.clone(),
            model: model.model.clone(),
            usage: attempt.usage.unwrap_or_default(),
            finish_reason: attempt.finish_reason,
            error_kind: attempt
                .error
                .as_ref()
                .and_then(|error| serde_json::to_value(error.kind).ok())
                .and_then(|value| value.as_str().map(str::to_owned)),
            error_detail: attempt
                .error
                .as_ref()
                .and_then(|error| error.transport_observation_json()),
            latency_ms: attempt.latency_ms,
            attempt_ms: Some(attempt.latency_ms),
            connect_ms: attempt.connect_ms,
            ttft_ms: attempt.ttft_ms,
            max_event_gap_ms: attempt.max_event_gap_ms,
            retry_count: u32::from(attempt.attempt > 1),
            kind,
            agent_id: None,
            projected_input_tokens: Some(attempt.projected_input_tokens),
            projected_reasoning_tokens: None,
            cost_usd_micros: attempt.cost_usd_micros,
            reasoning_effort: reasoning_effort.map(|effort| effort.as_wire().to_string()),
        }
    }
}

/// The durable row for one model call, whoever made it: the root turn, a
/// delegated child, or the harness-launched closure reviewer. The record
/// already carries the caller's `agent_id`; the engine owns the row's
/// identity and the session it belongs to.
pub fn storage_model_request<K: Copy + Into<ModelCallKind>>(
    record: &ModelRequestRecord<K>,
    session_id: &SessionId,
) -> leveler_storage::ModelRequestRecord {
    let finish_reason = serde_json::to_value(record.finish_reason)
        .ok()
        .and_then(|value| value.as_str().map(ToOwned::to_owned));
    leveler_storage::ModelRequestRecord {
        budget_scope: record.budget_scope.clone(),
        estimated_tokens: record.estimated_tokens,
        // The engine owns the row's identity; the provider's id rides
        // along as a diagnostic. Two calls that report the same id are
        // two rows, not a persistence failure that ends the turn.
        id: leveler_core::EventId::generate().into_inner(),
        provider_request_id: record.provider_request_id.clone(),
        session_id: session_id.clone(),
        provider: record.provider.clone(),
        model: record.model.clone(),
        input_tokens: record.usage.input_tokens,
        output_tokens: record.usage.output_tokens,
        // An attempt with no usage measurement does not establish zero cache use.
        cached_input_tokens: (record.usage.total() > 0
            && record.usage.cached_input_tokens_reported)
            .then_some(record.usage.cached_input_tokens),
        // Likewise recorded, never inferred: `None` here means the provider
        // reported no reasoning breakdown on this call.
        reasoning_tokens: record.usage.reasoning_tokens,
        cost_usd_micros: record.cost_usd_micros,
        projected_input_tokens: record.projected_input_tokens,
        projected_reasoning_tokens: record.projected_reasoning_tokens,
        agent_id: record.agent_id.clone(),
        finish_reason,
        error_kind: record.error_kind.clone(),
        error_detail: record.error_detail.clone(),
        turn_id: None,
        latency_ms: Some(record.latency_ms),
        attempt_ms: record.attempt_ms,
        connect_ms: record.connect_ms,
        ttft_ms: record.ttft_ms,
        max_event_gap_ms: record.max_event_gap_ms,
        retry_count: record.retry_count,
        kind: record.kind.into(),
        created_at: leveler_core::now(),
        reasoning_effort: record.reasoning_effort.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempt_mapping_does_not_convert_estimated_usage_or_local_id_into_provider_evidence() {
        let mut attempt = ModelAttempt {
            request_id: "local-request".into(),
            attempt: 2,
            usage: None,
            finish_reason: None,
            error: None,
            partial_text: None,
            latency_ms: 91,
            connect_ms: Some(11),
            ttft_ms: Some(72),
            max_event_gap_ms: None,
            cost_usd_micros: None,
            estimated_tokens: Some(300),
            projected_input_tokens: 200,
        };
        let model = ModelRef::new("provider", "wire-model");
        let session = SessionId::new("session");
        let row = |attempt: &ModelAttempt| {
            storage_model_request(
                &ModelRequestRecord::from_attempt(attempt, &model, ModelCallKind::Round, None),
                &session,
            )
        };
        let estimated = row(&attempt);
        assert_eq!(estimated.estimated_tokens, Some(300));
        assert_eq!((estimated.input_tokens, estimated.output_tokens), (0, 0));
        assert_eq!(estimated.cached_input_tokens, None);
        assert_eq!(estimated.cost_usd_micros, None);
        assert_eq!(estimated.provider_request_id, None);
        assert_eq!(estimated.retry_count, 1);
        assert_eq!(estimated.projected_input_tokens, Some(200));
        assert_eq!(estimated.ttft_ms, Some(72));

        attempt.estimated_tokens = None;
        attempt.usage = Some(TokenUsage {
            input_tokens: 211,
            output_tokens: 110,
            cached_input_tokens: 100,
            cached_input_tokens_reported: true,
            reasoning_tokens: Some(90),
            ..TokenUsage::default()
        });
        attempt.finish_reason = Some(FinishReason::Stop);
        let observed = row(&attempt);
        assert_eq!((observed.input_tokens, observed.output_tokens), (211, 110));
        assert_eq!(observed.cached_input_tokens, Some(100));
        assert_eq!(observed.reasoning_tokens, Some(90));
        assert_eq!(observed.estimated_tokens, None);
        assert_eq!(observed.finish_reason.as_deref(), Some("stop"));

        // A provider that omits cache counters entirely leaves the product
        // cache field unknown (None), never a measured zero.
        attempt.usage = Some(TokenUsage {
            input_tokens: 211,
            output_tokens: 110,
            cached_input_tokens: 0,
            cached_input_tokens_reported: false,
            reasoning_tokens: None,
            ..TokenUsage::default()
        });
        let unreported = row(&attempt);
        assert_eq!(unreported.cached_input_tokens, None);

        // A reported zero is a real measurement and stays Some(0).
        attempt.usage = Some(TokenUsage {
            input_tokens: 211,
            output_tokens: 110,
            cached_input_tokens: 0,
            cached_input_tokens_reported: true,
            reasoning_tokens: None,
            ..TokenUsage::default()
        });
        assert_eq!(row(&attempt).cached_input_tokens, Some(0));
    }
}
