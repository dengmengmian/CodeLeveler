//! Basic model probing (spec §41, §53.17): exercise text and streaming paths so
//! `leveler model probe` can report whether a newly-configured model actually
//! works. The full 10-task probe with a recommended policy is a later phase.

use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelErrorKind, ModelEvent, ModelRef,
    ModelRequest, ModelRuntime, Role, TokenUsage, TransportFault,
};

use futures::StreamExt;

/// Which probe exchange an attempt row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeAttemptKind {
    Generate,
    Stream,
}

/// One provider exchange a probe performed, with the facts the usage ledger
/// needs. A health probe can produce billable requests, so each exchange is
/// reported separately instead of collapsing into the aggregate probe report.
#[derive(Debug, Clone)]
pub struct ProbedAttempt {
    pub kind: ProbeAttemptKind,
    pub usage: TokenUsage,
    pub finish_reason: Option<FinishReason>,
    pub provider_request_id: Option<String>,
    /// The failure that ended this exchange, when it failed (including a
    /// per-attempt timeout). `None` means the exchange completed.
    pub error: Option<ModelError>,
    pub latency_ms: u64,
    /// Conservative pre-send input estimate for this exchange (used by the
    /// ledger only when no provider usage was reported).
    pub estimated_input_tokens: u64,
}

/// The outcome of a basic probe.
#[derive(Debug, Clone, Default)]
pub struct BasicProbeReport {
    /// Non-streaming generate returned assistant text.
    pub text_ok: bool,
    /// Streaming produced a clean completion (no error event).
    pub stream_ok: bool,
    /// The text assembled from the streaming run.
    pub streamed_text: String,
    /// Reasoning text assembled from the streaming run (for reasoning models).
    pub streamed_reasoning: String,
    /// Token usage from the streaming run, if reported.
    pub usage: TokenUsage,
    /// The streaming finish reason, if the stream completed.
    pub finish_reason: Option<FinishReason>,
    /// First error encountered, if any.
    pub error: Option<String>,
    /// The error's structured classification. A caller that presents the
    /// failure (a connection test) must not parse the message text to decide
    /// whether a key was rejected or the host was unreachable.
    pub error_kind: Option<ModelErrorKind>,
    /// Upstream HTTP status, when the provider answered with one.
    pub error_status: Option<u16>,
    /// The transport fault the stack could name structurally.
    pub transport_fault: Option<TransportFault>,
    /// Conservative pre-send input estimate for one probe request (used only
    /// when an attempt produced no provider usage).
    pub estimated_input_tokens: u64,
    /// Every provider exchange the probe performed, in order.
    pub attempts: Vec<ProbedAttempt>,
}

impl BasicProbeReport {
    /// Whether both probe paths succeeded.
    pub fn healthy(&self) -> bool {
        self.text_ok && self.stream_ok && self.error.is_none()
    }
}

/// Whether a message carries any non-empty assistant output — text *or*
/// reasoning. Reasoning models legitimately answer with only reasoning content.
fn has_output(message: &Message) -> bool {
    message.content.iter().any(|part| match part {
        ContentPart::Text { text } | ContentPart::Reasoning { text } => !text.trim().is_empty(),
        _ => false,
    })
}

fn probe_request(model: &ModelRef) -> ModelRequest {
    let mut req = ModelRequest::new(
        model.clone(),
        vec![
            Message::text(Role::System, "You are a health probe. Answer concisely."),
            Message::text(Role::User, "Reply with the single word: OK"),
        ],
    );
    // Generous enough for a reasoning model to emit visible content after its
    // internal reasoning, rather than exhausting the budget mid-thought.
    req.max_output_tokens = Some(256);
    req.temperature = Some(0.0);
    // A health probe is the smallest useful call the product makes. It asks
    // for the lowest effort instead of letting a configured coding default
    // (`default_effort = max`) apply; the adapter remaps this onto whatever
    // the model actually supports.
    req.reasoning_effort = Some(leveler_model::ReasoningEffort::Low);
    req
}

/// Run the basic text + streaming probe against a runtime.
pub async fn probe_basic(
    runtime: &dyn ModelRuntime,
    model: &ModelRef,
    cancellation: CancellationToken,
) -> BasicProbeReport {
    probe_basic_with_timeout(runtime, model, cancellation, None).await
}

/// The same probe with an optional per-exchange timeout. A timeout ends that
/// exchange with a typed timeout attempt (recorded with unknown usage) instead
/// of dropping the in-flight future and losing the exchange.
pub async fn probe_basic_with_timeout(
    runtime: &dyn ModelRuntime,
    model: &ModelRef,
    cancellation: CancellationToken,
    attempt_timeout: Option<Duration>,
) -> BasicProbeReport {
    let text_request = probe_request(model);
    let text_id = text_request.request_id.to_string();
    let mut report = BasicProbeReport {
        estimated_input_tokens: leveler_model::estimate_tokens(&text_request.messages),
        ..Default::default()
    };

    // 1. Non-streaming text.
    let started = Instant::now();
    let generated = match attempt_timeout {
        Some(limit) => {
            match tokio::time::timeout(limit, runtime.generate(text_request, cancellation.clone()))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(probe_timeout_error("generate", limit)),
            }
        }
        None => runtime.generate(text_request, cancellation.clone()).await,
    };
    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    match generated {
        Ok(resp) => {
            report.text_ok = has_output(&resp.message);
            report.attempts.push(ProbedAttempt {
                kind: ProbeAttemptKind::Generate,
                usage: resp.usage,
                finish_reason: Some(resp.finish_reason),
                provider_request_id: Some(text_id),
                error: None,
                latency_ms,
                estimated_input_tokens: report.estimated_input_tokens,
            });
        }
        Err(error) => {
            record_error(&mut report, &error);
            report.attempts.push(ProbedAttempt {
                kind: ProbeAttemptKind::Generate,
                usage: error.reported_usage().unwrap_or_default(),
                finish_reason: None,
                provider_request_id: Some(text_id),
                error: Some(error),
                latency_ms,
                estimated_input_tokens: report.estimated_input_tokens,
            });
        }
    }

    // 2. Streaming text.
    let stream_request = probe_request(model);
    let stream_id = stream_request.request_id.to_string();
    let started = Instant::now();
    let opened = match attempt_timeout {
        Some(limit) => {
            match tokio::time::timeout(limit, runtime.stream(stream_request, cancellation.clone()))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(probe_timeout_error("stream", limit)),
            }
        }
        None => runtime.stream(stream_request, cancellation.clone()).await,
    };
    let mut stream_error: Option<ModelError> = None;
    match opened {
        Ok(mut stream) => {
            let mut completed = false;
            loop {
                let event = match attempt_timeout {
                    Some(limit) => match tokio::time::timeout(limit, stream.next()).await {
                        Ok(event) => event,
                        Err(_) => {
                            let error = probe_timeout_error("stream", limit);
                            record_error(&mut report, &error);
                            stream_error = Some(error);
                            break;
                        }
                    },
                    None => stream.next().await,
                };
                let Some(event) = event else {
                    break;
                };
                match event {
                    Ok(ModelEvent::TextDelta { delta }) => report.streamed_text.push_str(&delta),
                    Ok(ModelEvent::ReasoningDelta { delta }) => {
                        report.streamed_reasoning.push_str(&delta)
                    }
                    Ok(ModelEvent::UsageUpdated { usage }) => report.usage = usage,
                    Ok(ModelEvent::MessageCompleted { finish_reason }) => {
                        report.finish_reason = Some(finish_reason);
                        completed = true;
                    }
                    Ok(ModelEvent::Error { error }) | Err(error) => {
                        record_error(&mut report, &error);
                        stream_error.get_or_insert(error);
                    }
                    _ => {}
                }
            }
            report.stream_ok = completed && report.error.is_none();
            report.attempts.push(ProbedAttempt {
                kind: ProbeAttemptKind::Stream,
                usage: report.usage,
                finish_reason: report.finish_reason,
                provider_request_id: Some(stream_id),
                error: stream_error,
                latency_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                estimated_input_tokens: report.estimated_input_tokens,
            });
        }
        Err(error) => {
            record_error(&mut report, &error);
            report.attempts.push(ProbedAttempt {
                kind: ProbeAttemptKind::Stream,
                usage: TokenUsage::default(),
                finish_reason: None,
                provider_request_id: Some(stream_id),
                error: Some(error),
                latency_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                estimated_input_tokens: report.estimated_input_tokens,
            });
        }
    }

    report
}

fn probe_timeout_error(phase: &str, limit: Duration) -> ModelError {
    ModelError::new(
        ModelErrorKind::Timeout,
        format!("{phase} probe timed out after {}s", limit.as_secs()),
    )
}

/// Keep the first failure's message AND its structured facts. The message is
/// for a human; the kind/status/fault are what a caller branches on.
fn record_error(report: &mut BasicProbeReport, error: &ModelError) {
    if report.error.is_none() {
        report.error = Some(error.to_string());
        report.error_kind = Some(error.kind);
        report.error_status = error.status;
        report.transport_fault = error.transport_fault;
    }
}
