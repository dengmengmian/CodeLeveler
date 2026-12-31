//! Unified, normalized model errors (spec §6.6, §31 model-error slice).
//!
//! Every provider failure must be mapped onto one of these kinds so recovery
//! logic never has to string-match vendor messages.
//!
//! Beyond the *kind* (what went wrong), an error carries the **delivery
//! truth** (what the transport could prove about whether the request reached
//! the provider). Retry policy is derived from both, never from the message:
//! a request that provably never left may be re-sent automatically, while one
//! that may already have been processed must not be blind-replayed.

use serde::{Deserialize, Serialize};

/// A coarse classification of what went wrong talking to a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelErrorKind {
    /// Authentication/authorization failure (bad or missing API key).
    Auth,
    /// The request was malformed or rejected as invalid.
    InvalidRequest,
    /// Provider rate limit (HTTP 429).
    RateLimit,
    /// Provider is unavailable (5xx, connection refused).
    ProviderUnavailable,
    /// A network/transport failure (DNS, TLS, connection reset).
    Transport,
    /// The stream was interrupted before completion.
    StreamInterrupted,
    /// The provider sent a body we could not decode.
    Decode,
    /// The model hit its output-token cap, truncating the response (e.g. a
    /// tool-call payload cut off mid-JSON).
    Truncated,
    /// The provider stopped generation because its content policy filtered the
    /// response. This is terminal, but it is not a successful model answer.
    ContentFiltered,
    /// A timeout elapsed.
    Timeout,
    /// The request was cancelled by the caller.
    Cancelled,
    /// The host replaced this attempt to deliver newly accepted user input.
    SupersededBySteer,
    /// CodeLeveler built a message sequence that breaks the tool-exchange
    /// invariant, and refused to send it. An internal defect, not a provider
    /// rejection: the request never left this process.
    ConversationProtocol,
    /// The provider refused the request because it exceeds the model's context
    /// window. Classified only from a provider's structured error code, never
    /// from free-text message matching.
    ContextLengthExceeded,
    /// The provider's structured error code reports a parameter, tool or
    /// capability the route does not support. A request-level refusal; the
    /// runtime never rewrites the user's persistent model configuration from it.
    UnsupportedCapability,
    /// Anything not covered above.
    Other,
}

/// A specific transport fault the stack could name structurally.
///
/// Kept apart from [`ModelErrorKind`] because several faults share one kind and
/// one delivery truth: a refused socket and a DNS miss are both
/// `ProviderUnavailable` / `NotSent`, but only the refused socket is a
/// machine-local "nothing is listening" answer that will not change on a
/// 30-second retry cadence. Never inferred from a message — a fault is only set
/// when the underlying error carries a structured [`std::io::ErrorKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TransportFault {
    /// The TCP connection was refused (`ECONNREFUSED`): the host was reachable
    /// but nothing accepted the connection.
    ConnectionRefused,
    /// The TCP connection was reset (`ECONNRESET`) after it was established.
    ConnectionReset,
}

/// How much output a stream produced before it was cut.
///
/// Only meaningful for [`DeliveryState::StreamInterrupted`]. The flags preserve
/// generated output for accounting and presentation. The bounded lifecycle may
/// recover reasoning-only interruptions; answer text or a started tool call
/// prevents automatic replay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamProgress {
    /// Assistant text was received before the cut.
    pub text: bool,
    /// Reasoning was received before the cut, even if no answer text arrived.
    #[serde(default)]
    pub reasoning: bool,
    /// Tool-call arguments began streaming before the cut. Such a call did not
    /// complete and must never be executed.
    pub tool_args: bool,
}

impl StreamProgress {
    /// Whether any output at all was produced. A stream cut before any output
    /// carries nothing to duplicate, so re-requesting is still safe.
    pub fn any(self) -> bool {
        self.text || self.reasoning || self.tool_args
    }
}

/// What the transport could establish about whether a request reached the
/// provider. Produced where the fact is actually known — the HTTP transport
/// and the stream assembler — and consumed by retry policy and presentation.
///
/// This is deliberately coarse: it records only what can be *proven*. When the
/// stack cannot tell whether the request was processed, the honest answer is
/// [`DeliveryState::Unknown`], never a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    /// The request provably never left this process: connect/DNS/TLS failed
    /// before any request byte was written.
    NotSent,
    /// The request was written; no response was observed. Whether the provider
    /// processed it is not knowable here — but nothing came back either: no
    /// headers, text, reasoning, tool call or tool result exists to duplicate.
    SentNoResponse,
    /// The provider returned a complete HTTP status (the request reached the
    /// gateway). Whether the model itself ran is a function of the status.
    Responded,
    /// The response stream began and ended before a terminal event.
    StreamInterrupted {
        /// How far the stream got before the cut.
        progress: StreamProgress,
    },
    /// Nothing about delivery could be established.
    Unknown,
}

impl Default for DeliveryState {
    /// Legacy rows and errors built without delivery evidence read as
    /// [`DeliveryState::Unknown`] — the conservative answer, never a claim.
    fn default() -> Self {
        DeliveryState::Unknown
    }
}

/// Whether a failed attempt may be retried, derived from what the transport
/// proved about delivery and the kind of failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retryability {
    /// The request provably did no provider-side work, or the provider
    /// explicitly asked to be retried. A bounded automatic retry cannot
    /// duplicate anything.
    ///
    /// This is the *blind-replay* class, and the transport's cheap fast path
    /// admits nothing else into it. A failure the logical lifecycle may still
    /// recover — one that received no response content, but which the provider
    /// may nevertheless have processed — reads as
    /// [`Retryability::Unknown`] here and is decided by
    /// [`ModelError::is_retryable_by_lifecycle`].
    Safe,
    /// The request may have reached the provider. A blind replay could
    /// duplicate generation or cost, so this class never enters the transport's
    /// fast path. The bounded logical lifecycle may still re-request it when
    /// no answer text was delivered (see
    /// [`ModelError::is_retryable_by_lifecycle`]).
    Caution,
    /// Delivery could not be established at all. Never blindly replayable;
    /// reported as "unknown" rather than "interrupted". The bounded lifecycle
    /// may still spend one attempt when no answer text was received.
    Unknown,
    /// Retrying the identical request cannot help (auth, invalid request,
    /// decode, truncation).
    Never,
}

/// A normalized model error carrying its kind, a human message, an optional
/// upstream HTTP status, and the delivery truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("model error [{kind:?}]: {message}")]
pub struct ModelError {
    pub kind: ModelErrorKind,
    pub message: String,
    pub status: Option<u16>,
    /// Provider-specific diagnostic facts (vendor code, correlation id, model).
    /// Boxed because `ModelError` is the `Err` of many `Result`s and every
    /// extra inline field is paid on the happy path too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Box<ProviderDiagnostics>>,
    /// Provider-advertised wait (`Retry-After`) in milliseconds. Retry layers
    /// must prefer this over their own backoff schedule when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// The provider transport already spent its own fast retry budget on this
    /// request-start failure. Diagnostic: the logical retry lifecycle above
    /// keeps its own, independent budget, so a `Safe` failure is still
    /// retryable regardless of this flag (R006 R6-P3: this used to be encoded
    /// by destroying retryability, which silently made every request-start
    /// timeout terminal for the whole goal).
    #[serde(default)]
    pub provider_retries_exhausted: bool,
    /// How many automatic retries the logical retry lifecycle spent on this
    /// request before giving up. `None` when the failure never reached a
    /// retry loop. Presentation reads it to state the count on a terminal
    /// failure; retry policy never does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_attempts: Option<u32>,
    /// What the transport could prove about delivery. Defaults to
    /// [`DeliveryState::Unknown`] so a construction site that never decided
    /// cannot accidentally claim a safer state than it has evidence for.
    #[serde(default)]
    pub delivery_state: DeliveryState,
    /// The specific structured transport fault, when the stack could name one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_fault: Option<TransportFault>,
    /// The provider this request was addressed to, when the failure came from a
    /// provider call. Diagnostic and presentational (so a client can say
    /// "Moonshot"); never an authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

impl ModelError {
    /// Build an error with unknown delivery. Call sites that know more should
    /// set [`Self::delivery_state`] (or use [`Self::with_delivery_state`]).
    pub fn new(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status: None,
            diagnostics: None,
            retry_after_ms: None,
            provider_retries_exhausted: false,
            retry_attempts: None,
            delivery_state: DeliveryState::Unknown,
            transport_fault: None,
            provider: None,
        }
    }

    /// The provider's own error code/type, when its response carried one.
    pub fn with_provider_code(mut self, code: impl Into<String>) -> Self {
        let code = code.into();
        if !code.trim().is_empty() {
            self.diagnostics_mut().code = Some(sanitize_provider_text(&code));
        }
        self
    }

    /// The provider's correlation id for this request, when one was exposed.
    pub fn with_request_id(mut self, id: impl Into<String>) -> Self {
        let id = id.into();
        if !id.trim().is_empty() {
            self.diagnostics_mut().request_id = Some(sanitize_provider_text(&id));
        }
        self
    }

    /// The model id this request was addressed to.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let model = model.into();
        if !model.trim().is_empty() {
            self.diagnostics_mut().model = Some(model);
        }
        self
    }

    /// Preserve provider-reported counters even when decoding the answer failed.
    pub fn with_reported_usage(mut self, usage: crate::TokenUsage) -> Self {
        self.diagnostics_mut().reported_usage = Some(usage);
        self
    }

    /// Measured usage for this attempt, never a projection or estimate.
    pub fn reported_usage(&self) -> Option<crate::TokenUsage> {
        self.diagnostics.as_deref()?.reported_usage
    }

    /// The provider's own error code/type, when it reported one.
    pub fn provider_code(&self) -> Option<&str> {
        self.diagnostics.as_deref()?.code.as_deref()
    }

    /// The provider's correlation id for the failing request, when known.
    pub fn request_id(&self) -> Option<&str> {
        self.diagnostics.as_deref()?.request_id.as_deref()
    }

    /// The specific structured transport fault, when the stack could name one.
    pub fn with_transport_fault(mut self, fault: TransportFault) -> Self {
        self.transport_fault = Some(fault);
        self
    }

    /// The structured transport fault, when the stack could name one.
    pub fn transport_fault(&self) -> Option<TransportFault> {
        self.transport_fault
    }

    /// The model id this request was addressed to, when known.
    pub fn model(&self) -> Option<&str> {
        self.diagnostics.as_deref()?.model.as_deref()
    }

    fn diagnostics_mut(&mut self) -> &mut ProviderDiagnostics {
        self.diagnostics
            .get_or_insert_with(|| Box::new(ProviderDiagnostics::default()))
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_retry_after_ms(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }

    /// Record how many automatic retries were spent before this failure became
    /// terminal. Set by the logical retry lifecycle when it exhausts its
    /// budget; the count is diagnostic and never feeds retry policy.
    pub fn with_retry_attempts(mut self, retries: u32) -> Self {
        self.retry_attempts = Some(retries);
        self
    }

    pub fn with_delivery_state(mut self, delivery_state: DeliveryState) -> Self {
        self.delivery_state = delivery_state;
        self
    }

    /// Stamp the provider this request was addressed to. Set where the
    /// provider is actually known (the registry), so downstream presentation
    /// can name it without re-deriving it from the raw message.
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    /// Attach what the transport saw of the response whose body failed.
    /// Diagnostic only: it never changes delivery state, retryability or
    /// settlement, all of which were already decided from what the transport
    /// could prove. It rides in the diagnostics box so an error type that is the
    /// `Err` of most of this crate's results does not grow.
    pub fn with_transport_observation(mut self, observation: TransportObservation) -> Self {
        self.diagnostics_mut().observation = Some(observation);
        self
    }

    /// What the transport had already seen of the response whose body failed.
    pub fn transport_observation(&self) -> Option<&TransportObservation> {
        self.diagnostics.as_deref()?.observation.as_ref()
    }

    /// The transport observation as JSON for durable diagnostics.
    ///
    /// `None` when the failure observed nothing, so a record is only given a
    /// detail column when there is a fact to keep.
    pub fn transport_observation_json(&self) -> Option<String> {
        let observation = self.transport_observation()?;
        serde_json::to_string(observation).ok()
    }

    pub fn cancelled() -> Self {
        Self::new(ModelErrorKind::Cancelled, "request cancelled")
    }

    /// Whether a failed attempt may be *blindly replayed*, from the kind and
    /// the delivery truth: the strict question, and the only one the
    /// transport's cheap pre-delivery fast path may ask. `Safe` is reserved for
    /// a failure that provably did no provider-side work, so re-sending costs
    /// nothing and duplicates nothing.
    ///
    /// The bounded logical retry lifecycle owns a whole model request and asks
    /// the weaker question — may an attempt be re-sent when nothing observable
    /// would be duplicated. That is
    /// [`Self::is_retryable_by_lifecycle`]. Recovery layers must consult one of
    /// those two and never `message`.
    pub fn retryability(&self) -> Retryability {
        use ModelErrorKind as K;
        // Re-sending the identical request cannot help, whatever the delivery
        // truth says: the provider will reject it the same way.
        match self.kind {
            K::Auth
            | K::InvalidRequest
            | K::ContextLengthExceeded
            | K::UnsupportedCapability
            | K::Decode
            | K::Truncated
            | K::ContentFiltered
            | K::Cancelled
            | K::SupersededBySteer
            | K::ConversationProtocol
            | K::Other => return Retryability::Never,
            K::RateLimit
            | K::ProviderUnavailable
            | K::Transport
            | K::StreamInterrupted
            | K::Timeout => {}
        }
        match self.delivery_state {
            // The request never left: nothing to duplicate.
            DeliveryState::NotSent => Retryability::Safe,
            DeliveryState::Responded => match self.status {
                // An explicit "come back later".
                Some(429) => Retryability::Safe,
                // The upstream may have started before the gateway gave up.
                Some(504) => Retryability::Caution,
                // Gateway/upstream refused before the model ran.
                Some(500..=599) => Retryability::Safe,
                // Any other status is not a transient delivery problem.
                _ => Retryability::Never,
            },
            // The stream began but produced nothing: safe to re-request.
            DeliveryState::StreamInterrupted { progress } if !progress.any() => Retryability::Safe,
            // The model already produced output; a re-send would duplicate it.
            DeliveryState::StreamInterrupted { .. } => Retryability::Caution,
            // Written, but no response: whether the provider processed it is
            // unknown, so this is never automatic.
            DeliveryState::SentNoResponse => Retryability::Unknown,
            DeliveryState::Unknown => Retryability::Unknown,
        }
    }

    /// Whether this failure may be blind-replayed. Convenience over
    /// [`Self::retryability`]; the single definition stays there.
    pub fn is_safe_to_retry(&self) -> bool {
        self.retryability() == Retryability::Safe
    }

    /// Whether the bounded logical retry lifecycle may spend another attempt on
    /// this failure.
    ///
    /// Deliberately weaker than [`Self::retryability`], which the transport's
    /// cheap pre-delivery fast path also reads. The lifecycle owns recovery for
    /// a whole model request, and the one thing a re-send must never do is
    /// duplicate answer text the caller already received. It may recover a
    /// reasoning-only interruption, a request that received nothing at all, or
    /// a stream cut while the model was still assembling a tool call, even when
    /// the provider may have generated (and billed) output that never arrived.
    /// That cost is the accepted price of a *bounded* recovery, and it is
    /// exactly why such a failure is not `Safe` and must not be taken by the
    /// fast path.
    ///
    /// A partial tool call is safe to discard here because the round never
    /// returned a [`crate::ModelResponse`]: tool calls are assembled inside the
    /// stream and dispatched only after the whole round succeeds, so nothing
    /// from a failed attempt was executed or exposed to the caller.
    ///
    /// This closes the asymmetry that used to end a whole run: a stream cut
    /// after the headers were read was retried, while the same transient
    /// condition one phase earlier — request fully sent, no response headers
    /// ever returned — was terminal; and a cut while the model was writing
    /// tool arguments ended the task although no tool had run.
    ///
    /// Everything else stays terminal: a failure that delivered answer text, a
    /// status that is not safely retryable, and every non-transient kind
    /// whatever the delivery truth says — cancellation included.
    pub fn is_retryable_by_lifecycle(&self) -> bool {
        match self.retryability() {
            Retryability::Safe => true,
            // Non-transient: the provider would reject the identical request
            // the same way, whatever delivery proved.
            Retryability::Never => false,
            // The provider may have done work. Recoverable only when no answer
            // text reached the caller. A reasoning-only or tool-argument
            // interruption is still billed generation, so it stays `Caution`
            // rather than becoming blindly safe.
            Retryability::Caution | Retryability::Unknown => self.received_no_answer_text(),
        }
    }

    /// Whether the failed attempt delivered no answer text to the caller.
    /// Reasoning and uncommitted tool-call fragments may be discarded by the
    /// bounded lifecycle; a complete HTTP status remains the provider's answer.
    ///
    /// A failure seen *inside* a stream is rewritten by the round to
    /// [`DeliveryState::StreamInterrupted`] with the progress it actually made,
    /// so a `SentNoResponse` reaching here can only mean the response never
    /// started.
    fn received_no_answer_text(&self) -> bool {
        match self.delivery_state {
            DeliveryState::NotSent | DeliveryState::SentNoResponse => true,
            // Tool-call arguments only matter once a round succeeds: the
            // executor never receives a call from a failed attempt. Answer text
            // is different — it may already be on screen, and a replay would
            // duplicate it.
            DeliveryState::StreamInterrupted { progress } => !progress.text,
            // A send-boundary transport fault: no response stream exists. A
            // mid-stream fault is never left as `Unknown`.
            DeliveryState::Unknown => self.kind == ModelErrorKind::Transport,
            // A complete status was received, so the provider answered.
            DeliveryState::Responded => false,
        }
    }

    /// Map an HTTP status code to a normalized error kind. A complete status
    /// means the request was delivered to the provider's gateway.
    pub fn from_status(status: u16, message: impl Into<String>) -> Self {
        Self::from_status_and_code(status, message, None)
    }

    /// Like [`Self::from_status`], but a provider-supplied STRUCTURED error code
    /// (`error.code` / `error.type`) can refine an otherwise coarser result.
    ///
    /// Gateways that answer HTTP 400 with `code = invalid_api_key` are reporting
    /// an authentication failure, not a malformed request. The structured code
    /// is the provider's own statement about what happened, so it wins over the
    /// generic status bucket — but only over `InvalidRequest`/`Other`: a
    /// definitive status (429, 5xx) is stronger evidence and is kept. Unknown
    /// codes change nothing, and the free-text message is never consulted.
    pub fn from_status_and_code(
        status: u16,
        message: impl Into<String>,
        code: Option<&str>,
    ) -> Self {
        let kind = match status {
            401 | 403 => ModelErrorKind::Auth,
            400 | 404 | 422 => ModelErrorKind::InvalidRequest,
            429 => ModelErrorKind::RateLimit,
            500..=599 => ModelErrorKind::ProviderUnavailable,
            _ => ModelErrorKind::Other,
        };
        let kind = match kind {
            ModelErrorKind::InvalidRequest | ModelErrorKind::Other if code.is_some() => {
                match structured_code_kind(code.unwrap()) {
                    Some(refined) => refined,
                    None => kind,
                }
            }
            other => other,
        };
        // A provider HTTP body is untrusted external content: sanitize it at
        // this one boundary so every downstream store/render is safe.
        Self::new(kind, sanitize_provider_text(&message.into()))
            .with_status(status)
            .with_delivery_state(DeliveryState::Responded)
    }
}

/// Whether a provider's structured error code names an authentication or
/// authorization failure. This is a vocabulary of shapes providers actually
/// send (`invalid_api_key`, `authentication_error`, `permission_denied`, …),
/// not a check on any particular provider: any response carrying one of these
/// codes is classified the same way. The comparison is case-insensitive and
/// never touches the free-text message.
fn structured_code_is_auth(code: &str) -> bool {
    matches!(
        code.trim().to_ascii_lowercase().as_str(),
        "invalid_api_key"
            | "invalid_apikey"
            | "authentication_error"
            | "authentication_failed"
            | "invalid_authentication"
            | "invalid_credentials"
            | "unauthorized"
            | "forbidden"
            | "permission_denied"
            | "insufficient_permissions"
            | "account_deactivated"
    )
}

/// Refine an `InvalidRequest`/`Other` status bucket from a provider's
/// STRUCTURED error code (`error.code` / `error.type`). Auth codes keep their
/// existing classification; context-window and unsupported-capability codes get
/// their own kinds. Unknown codes and free-text messages change nothing.
fn structured_code_kind(code: &str) -> Option<ModelErrorKind> {
    let code = code.trim().to_ascii_lowercase();
    if structured_code_is_auth(&code) {
        return Some(ModelErrorKind::Auth);
    }
    if matches!(
        code.as_str(),
        "context_length_exceeded"
            | "model_context_window_exceeded"
            | "context_window_exceeded"
            | "max_context_length_exceeded"
            | "request_too_large"
    ) {
        return Some(ModelErrorKind::ContextLengthExceeded);
    }
    if matches!(
        code.as_str(),
        "unsupported_parameter"
            | "unsupported_value"
            | "unsupported_capability"
            | "unsupported_tool"
            | "tool_not_supported"
            | "parallel_tool_calls_not_supported"
            | "structured_output_not_supported"
            | "response_format_not_supported"
            | "thinking_not_supported"
    ) {
        return Some(ModelErrorKind::UnsupportedCapability);
    }
    None
}

/// Provider-specific diagnostic facts attached to a [`ModelError`]. Never read
/// by retry policy; the single source a client projects into a failure report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDiagnostics {
    /// The provider's structured error code or type (OpenAI-compatible
    /// `error.code` / `error.type`, Anthropic `error.type`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The provider's correlation id for the failing request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The model id the request was addressed to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What the transport had already seen of a response whose body failed:
    /// status, declared encodings, bytes received and a redacted tail. It lives
    /// here rather than on [`ModelError`] itself because an error that is the
    /// `Err` of most results in this crate must not grow for a diagnostic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<TransportObservation>,
    /// Local accounting only. Serialized error diagnostics cannot supply usage.
    #[serde(skip)]
    pub reported_usage: Option<crate::TokenUsage>,
}

/// What the transport had observed of a response before a body-level failure.
///
/// A response head is received long before its body is read, so a body that
/// cannot be read still leaves real facts behind: the status the gateway chose,
/// the encodings it declared, how much arrived, and what the tail looked like.
/// Reading them costs nothing at the failure and is the only way to tell a
/// damaged `200` apart from an empty answer. Purely diagnostic: nothing in
/// delivery, retry or settlement may consult it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportObservation {
    /// HTTP status of the response whose body failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// `Content-Type` the response declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// `Content-Encoding` the response declared, which a body failure may
    /// contradict (declared gzip over uncompressed bytes, or the reverse).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_encoding: Option<String>,
    /// Body bytes received before the failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_bytes: Option<u64>,
    /// Printable tail of those bytes, length-capped and secret-redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_tail: Option<String>,
}

/// Secret-shaped prefixes that must never leave the provider boundary inside a
/// diagnostic string. Mirrors the MCP env-name check's vocabulary so one set of
/// shapes is redacted everywhere.
const SECRET_PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "xoxe-",
    "aiza",
    "bearer",
];

/// The one boundary provider-originated diagnostic text crosses before it can
/// be stored or shown: secret-shaped tokens are redacted and the result is
/// bounded. A provider error body is untrusted external content, so nothing
/// downstream may assume it is safe to echo verbatim.
pub fn sanitize_provider_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_PROVIDER_TEXT_BYTES + 8));
    for (i, token) in text.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let lower = token.to_ascii_lowercase();
        let trimmed = lower
            .trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ':' | '{' | '}' | '[' | ']'));
        if SECRET_PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
            out.push_str("[redacted]");
        } else {
            out.push_str(token);
        }
    }
    leveler_core::truncate_head_bytes(&out, MAX_PROVIDER_TEXT_BYTES, "…")
}

/// Cap on the diagnostic text carried from a provider error. Long enough for a
/// real provider explanation, short enough that a hostile body cannot bloat a
/// transcript row.
const MAX_PROVIDER_TEXT_BYTES: usize = 600;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_maps_to_kind() {
        assert_eq!(
            ModelError::from_status(429, "slow down").kind,
            ModelErrorKind::RateLimit
        );
        assert_eq!(
            ModelError::from_status(401, "nope").kind,
            ModelErrorKind::Auth
        );
        assert_eq!(
            ModelError::from_status(503, "down").kind,
            ModelErrorKind::ProviderUnavailable
        );
    }

    /// A structured provider code refines the coarse status bucket — but only
    /// the coarse ones, and never by reading the free-text message.
    #[test]
    fn structured_auth_codes_refine_the_status_bucket() {
        // 401/403 were always auth.
        assert_eq!(ModelError::from_status(401, "x").kind, ModelErrorKind::Auth);
        assert_eq!(ModelError::from_status(403, "x").kind, ModelErrorKind::Auth);

        // The real gateway case: HTTP 400 with an explicit auth code.
        assert_eq!(
            ModelError::from_status_and_code(400, "Incorrect API key", Some("invalid_api_key"))
                .kind,
            ModelErrorKind::Auth
        );
        assert_eq!(
            ModelError::from_status_and_code(400, "bad", Some("Authentication_Error")).kind,
            ModelErrorKind::Auth,
            "the comparison is case-insensitive"
        );
        assert_eq!(
            ModelError::from_status_and_code(400, "bad", Some("permission_denied")).kind,
            ModelErrorKind::Auth
        );

        // A genuine invalid request stays invalid — structured code included.
        assert_eq!(
            ModelError::from_status_and_code(400, "bad", Some("invalid_request")).kind,
            ModelErrorKind::InvalidRequest
        );
        assert_eq!(
            ModelError::from_status_and_code(400, "bad", Some("unknown_error_code")).kind,
            ModelErrorKind::InvalidRequest
        );
        assert_eq!(
            ModelError::from_status(400, "bad").kind,
            ModelErrorKind::InvalidRequest
        );

        // A definitive status is stronger evidence than a contradictory code.
        assert_eq!(
            ModelError::from_status_and_code(429, "slow", Some("invalid_api_key")).kind,
            ModelErrorKind::RateLimit
        );
        assert_eq!(
            ModelError::from_status_and_code(503, "down", Some("invalid_api_key")).kind,
            ModelErrorKind::ProviderUnavailable
        );
    }

    /// The code is read from the STRUCTURED field only. A message that mentions
    /// an API key must not be classified as auth by string matching.
    #[test]
    fn auth_classification_never_reads_the_message() {
        let err = ModelError::from_status(400, "Incorrect API key provided: sk-secret");
        assert_eq!(err.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn structured_context_and_unsupported_codes_get_their_own_kinds() {
        let context = ModelError::from_status_and_code(
            400,
            "prompt exceeds window",
            Some("context_length_exceeded"),
        );
        assert_eq!(context.kind, ModelErrorKind::ContextLengthExceeded);
        assert_eq!(context.retryability(), Retryability::Never);

        let unsupported = ModelError::from_status_and_code(
            400,
            "parallel tool calls not supported",
            Some("unsupported_parameter"),
        );
        assert_eq!(unsupported.kind, ModelErrorKind::UnsupportedCapability);
        assert_eq!(unsupported.retryability(), Retryability::Never);

        // Free-text messages alone never classify; unknown codes stay generic.
        let text = ModelError::from_status(400, "context_length_exceeded unsupported_parameter");
        assert_eq!(text.kind, ModelErrorKind::InvalidRequest);
        let unknown = ModelError::from_status_and_code(400, "bad", Some("some_vendor_code"));
        assert_eq!(unknown.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn a_status_response_is_evidence_of_delivery() {
        let err = ModelError::from_status(503, "down");
        assert_eq!(err.delivery_state, DeliveryState::Responded);
    }

    /// The diagnostic fields ride along with the error but never change the
    /// machine semantics: a 400 is still never retryable whatever code the
    /// provider named.
    #[test]
    fn provider_code_request_id_and_model_are_carried_without_touching_policy() {
        let err = ModelError::from_status(400, "bad request")
            .with_provider_code("invalid_request_error")
            .with_request_id("req_abc")
            .with_model("k3")
            .with_provider("kimi");
        assert_eq!(err.status, Some(400));
        assert_eq!(err.provider_code(), Some("invalid_request_error"));
        assert_eq!(err.request_id(), Some("req_abc"));
        assert_eq!(err.model(), Some("k3"));
        assert_eq!(err.retryability(), Retryability::Never);
        // Empty values are absent, not stored as empty strings.
        let blank = ModelError::new(ModelErrorKind::Other, "x")
            .with_provider_code("  ")
            .with_request_id("")
            .with_model("");
        assert!(blank.provider_code().is_none());
        assert!(blank.request_id().is_none());
        assert!(blank.model().is_none());
        assert!(blank.diagnostics.is_none(), "no box without a fact");
    }

    /// A provider body is untrusted external text: secret-shaped tokens are
    /// redacted and the result is bounded before it can reach a store or a UI.
    #[test]
    fn provider_text_is_sanitized_and_bounded() {
        let err = ModelError::from_status(401, "bad key: sk-supersecret-value Bearer abc123");
        assert!(
            !err.message.contains("sk-supersecret-value"),
            "{}",
            err.message
        );
        assert!(err.message.contains("[redacted]"), "{}", err.message);
        let huge = "x".repeat(5_000);
        let err = ModelError::from_status(500, &huge);
        assert!(
            err.message.len() <= 600 + "…".len(),
            "bounded: {}",
            err.message.len()
        );
    }

    /// The core of the delivery-truth contract: only a request that provably
    /// did no provider-side work (or one the provider asked to retry) is
    /// auto-retryable. Everything ambiguous is not.
    #[test]
    fn retryability_follows_delivery_truth_not_kind_alone() {
        // Never sent: safe.
        assert_eq!(
            ModelError::new(ModelErrorKind::Transport, "connect refused")
                .with_delivery_state(DeliveryState::NotSent)
                .retryability(),
            Retryability::Safe
        );
        // Written, no response: the provider may have run, so this is never a
        // *blind* replay — but the logical lifecycle may still recover it, as
        // the tests below pin down.
        assert_eq!(
            ModelError::new(ModelErrorKind::Timeout, "read timed out")
                .with_delivery_state(DeliveryState::SentNoResponse)
                .retryability(),
            Retryability::Unknown
        );
        // Stream cut before any output: safe to re-request.
        assert_eq!(
            ModelError::new(ModelErrorKind::StreamInterrupted, "cut")
                .with_delivery_state(DeliveryState::StreamInterrupted {
                    progress: StreamProgress::default(),
                })
                .retryability(),
            Retryability::Safe
        );
        // Stream cut after output: the model already generated; never automatic.
        assert_eq!(
            ModelError::new(ModelErrorKind::StreamInterrupted, "cut")
                .with_delivery_state(DeliveryState::StreamInterrupted {
                    progress: StreamProgress {
                        reasoning: false,
                        text: true,
                        tool_args: false,
                    },
                })
                .retryability(),
            Retryability::Caution
        );
        // An unfinished tool call is equally not safely replayable.
        assert_eq!(
            ModelError::new(ModelErrorKind::StreamInterrupted, "cut")
                .with_delivery_state(DeliveryState::StreamInterrupted {
                    progress: StreamProgress {
                        reasoning: false,
                        text: false,
                        tool_args: true,
                    },
                })
                .retryability(),
            Retryability::Caution
        );
    }

    /// The two retry questions must not be confused. A request that was written
    /// and never answered is not *blindly* replayable, but nothing was received
    /// either, so the bounded logical lifecycle may still spend an attempt on
    /// it instead of ending the run.
    #[test]
    fn a_failure_that_received_no_response_content_is_recoverable_by_the_lifecycle() {
        // Written, unanswered: no headers were ever read, so no text, reasoning,
        // tool call or tool result exists to duplicate.
        let timeout = ModelError::new(ModelErrorKind::Timeout, "read timed out")
            .with_delivery_state(DeliveryState::SentNoResponse);
        assert!(timeout.is_retryable_by_lifecycle());
        // The same phase classified as a generic transport fault: the delivery
        // truth decides, not the kind.
        let transport = ModelError::new(ModelErrorKind::Transport, "connection reset")
            .with_delivery_state(DeliveryState::SentNoResponse);
        assert!(transport.is_retryable_by_lifecycle());
        // A stream that began and produced nothing is the same situation.
        let empty_cut = ModelError::new(ModelErrorKind::StreamInterrupted, "cut")
            .with_delivery_state(DeliveryState::StreamInterrupted {
                progress: StreamProgress::default(),
            });
        assert!(empty_cut.is_retryable_by_lifecycle());
        // The request never left at all.
        let never_sent = ModelError::new(ModelErrorKind::Transport, "refused")
            .with_delivery_state(DeliveryState::NotSent);
        assert!(never_sent.is_retryable_by_lifecycle());
    }

    #[test]
    fn reasoning_only_interruptions_are_recoverable_but_not_blindly_safe() {
        let progress = StreamProgress {
            reasoning: true,
            text: false,
            tool_args: false,
        };
        assert!(progress.any(), "reasoning remains generated output");
        for kind in [
            ModelErrorKind::StreamInterrupted,
            ModelErrorKind::Transport,
            ModelErrorKind::Timeout,
        ] {
            let error = ModelError::new(kind, "response body interrupted")
                .with_delivery_state(DeliveryState::StreamInterrupted { progress });
            assert_eq!(error.retryability(), Retryability::Caution);
            assert!(!error.is_safe_to_retry());
            assert!(error.is_retryable_by_lifecycle(), "{kind:?}");
        }
        for kind in [ModelErrorKind::Decode, ModelErrorKind::Cancelled] {
            let error = ModelError::new(kind, "terminal")
                .with_delivery_state(DeliveryState::StreamInterrupted { progress });
            assert!(!error.is_retryable_by_lifecycle(), "{kind:?}");
        }
    }

    /// A stream cut while the model was still writing tool arguments carries
    /// generated output, so it is not *blindly* replayable — but no tool from a
    /// failed round ever reaches the executor, so the bounded lifecycle may
    /// discard the uncommitted attempt and re-request. This is the original
    /// long-task failure: ~95 rounds of work ended because a partial
    /// `tool_args` fragment made the whole request terminal.
    #[test]
    fn an_uncommitted_tool_call_interruption_is_recoverable_by_the_lifecycle() {
        let progress = StreamProgress {
            reasoning: true,
            text: false,
            tool_args: true,
        };
        assert!(progress.any(), "tool arguments remain generated output");
        let error = ModelError::new(ModelErrorKind::StreamInterrupted, "cut")
            .with_delivery_state(DeliveryState::StreamInterrupted { progress });
        assert_eq!(error.retryability(), Retryability::Caution);
        assert!(!error.is_safe_to_retry());
        assert!(
            error.is_retryable_by_lifecycle(),
            "no tool executed, so the bounded lifecycle may re-request"
        );
    }

    /// The other half of the same contract: once answer text was delivered, no
    /// retry rule may replay it — there is no protocol-level stream resume, so
    /// a replay would duplicate what the user already saw.
    #[test]
    fn a_failure_that_delivered_answer_text_is_never_recoverable_by_the_lifecycle() {
        let progress = StreamProgress {
            reasoning: true,
            text: true,
            tool_args: false,
        };
        let err = ModelError::new(ModelErrorKind::StreamInterrupted, "cut")
            .with_delivery_state(DeliveryState::StreamInterrupted { progress });
        assert!(
            !err.is_retryable_by_lifecycle(),
            "{progress:?} must never be replayed"
        );
        // A complete status is the provider's own answer to the request.
        assert!(!ModelError::from_status(504, "gateway timeout").is_retryable_by_lifecycle());
    }

    /// A non-transient kind stays terminal however delivery was classified —
    /// including cancellation, which must never retry itself.
    #[test]
    fn non_transient_kinds_are_terminal_whatever_delivery_proved() {
        for error in [
            ModelError::new(ModelErrorKind::Auth, "bad key"),
            ModelError::new(ModelErrorKind::InvalidRequest, "bad request"),
            ModelError::new(ModelErrorKind::Decode, "undecodable body"),
            ModelError::cancelled(),
        ] {
            let error = error.with_delivery_state(DeliveryState::SentNoResponse);
            assert_eq!(error.retryability(), Retryability::Never, "{error:?}");
            assert!(!error.is_retryable_by_lifecycle(), "{error:?}");
        }
    }

    #[test]
    fn gateway_statuses_are_not_all_equally_safe() {
        // A rate limit is an explicit instruction to come back.
        assert_eq!(
            ModelError::from_status(429, "slow").retryability(),
            Retryability::Safe
        );
        // 502/503: the gateway refused before the model ran.
        assert_eq!(
            ModelError::from_status(503, "down").retryability(),
            Retryability::Safe
        );
        // 504: the upstream may have started; not a safe replay.
        assert_eq!(
            ModelError::from_status(504, "gateway timeout").retryability(),
            Retryability::Caution
        );
    }

    #[test]
    fn terminal_kinds_are_never_retried() {
        for kind in [
            ModelErrorKind::Auth,
            ModelErrorKind::InvalidRequest,
            ModelErrorKind::Decode,
            ModelErrorKind::Truncated,
            ModelErrorKind::ContentFiltered,
            ModelErrorKind::Cancelled,
        ] {
            assert_eq!(
                ModelError::new(kind, "x")
                    .with_delivery_state(DeliveryState::NotSent)
                    .retryability(),
                Retryability::Never,
                "{kind:?} must never be retried"
            );
        }
    }

    /// Legacy errors (deserialized without the field) must not be treated as
    /// safer than they are.
    #[test]
    fn missing_delivery_state_deserializes_to_unknown() {
        let legacy = r#"{"kind":"transport","message":"boom","status":null,"retryable":true,
            "provider_retries_exhausted":false}"#;
        let err: ModelError = serde_json::from_str(legacy).unwrap();
        assert_eq!(err.delivery_state, DeliveryState::Unknown);
        assert_eq!(err.retryability(), Retryability::Unknown);
    }
}
