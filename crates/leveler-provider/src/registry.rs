//! The provider registry and the concrete [`ModelRuntime`] built on top of it.
//!
//! The registry owns one `reqwest::Client` and one [`ProtocolAdapter`] per
//! provider, plus the resolved profile for every configured model. The
//! agent only ever sees the model-agnostic [`ModelRuntime`] surface.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use leveler_core::RequestId;
use leveler_model::{
    ModelError, ModelErrorKind, ModelEvent, ModelEventStream, ModelProfile, ModelRef, ModelRequest,
    ModelResponse, ModelRuntime, ProtocolAdapter, ProtocolContext, ProtocolKind, RetryBudget,
};
use leveler_protocol::{AnthropicMessagesAdapter, OpenAiChatAdapter};

use crate::catalog::ModelConfigFile;
use crate::config::ProviderConfig;
use crate::transport::{RequestBudget, response_to_byte_stream, send_once};

/// A fully-wired provider: config, resolved API key, HTTP client, adapter.
struct Provider {
    config: ProviderConfig,
    api_key: Option<String>,
    client: reqwest::Client,
    /// Same provider, same everything, except the read-idle watchdog: a
    /// non-streaming request whose model is still reasoning sends no bytes for
    /// as long as it thinks, and killing it for that is a false positive. Its
    /// caller's deadline is what bounds it. Built once and reused; a client
    /// per request would throw away the connection pool.
    patient_client: reqwest::Client,
    adapter: Arc<dyn ProtocolAdapter>,
}

impl Provider {
    /// The client this request's transport policy asks for.
    fn client_for(&self, policy: leveler_model::TransportPolicy) -> &reqwest::Client {
        match policy {
            leveler_model::TransportPolicy::Default => &self.client,
            leveler_model::TransportPolicy::LongThinkingNonStreaming => &self.patient_client,
        }
    }
}

/// A resolved model: its capability profile and the reasoning-replay contract
/// resolved once from that profile.
#[derive(Clone)]
struct ModelEntry {
    profile: ModelProfile,
    reasoning_replay: leveler_model::ReasoningReplayContract,
}

/// Errors building the registry.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("provider `{0}` uses protocol {1:?} which is not supported in this build")]
    UnsupportedProtocol(String, ProtocolKind),
    #[error("failed to build HTTP client for provider `{provider}`: {source}")]
    Client {
        provider: String,
        source: reqwest::Error,
    },
    #[error("invalid header `{0}` in provider config")]
    InvalidHeader(String),
    #[error(
        "model `{model}` has reliable_context ({reliable}) >= context_window ({window}); \
         the compaction threshold must leave headroom below the hard window or requests \
         can exceed it and fail"
    )]
    InvalidLimits {
        model: String,
        reliable: u32,
        window: u32,
    },
    #[error(
        "model `{model}` declares a reasoning-replay contract its provider protocol does not accept: {reason}"
    )]
    InvalidReasoningReplay { model: String, reason: String },
    #[error("model `{model}` cannot describe a usable request: {reason}")]
    InvalidModelLimits { model: String, reason: String },
}

/// Inputs to assemble a registry. API keys are resolved by the caller (the app
/// composition root) so this crate stays free of stray env reads.
pub struct RegistryInputs {
    pub providers: Vec<(ProviderConfig, Option<String>)>,
    pub models: Vec<ModelConfigFile>,
}

/// The model-agnostic runtime the rest of the system depends on.
pub struct ProviderRegistry {
    providers: HashMap<String, Provider>,
    models: HashMap<(String, String), ModelEntry>,
    /// The configured recovery budget for one logical model request. It
    /// belongs to the route collection, not to a single request: every model
    /// this registry serves recovers under the same configured policy.
    retry_budget: RetryBudget,
    /// The configuration generation whose resolved model profiles this
    /// registry carries (0 = unknown). Diagnostic provenance for the compaction
    /// ledger; it changes only with an assembled configuration generation.
    generation: Arc<std::sync::atomic::AtomicU64>,
}

impl ProviderRegistry {
    /// Build a registry from configuration.
    pub fn build(inputs: RegistryInputs) -> Result<Self, RegistryError> {
        let mut providers = HashMap::new();
        for (config, api_key) in inputs.providers {
            let adapter = adapter_for(&config)?;
            let client = build_client(&config, IdleWatchdog::Configured)?;
            let patient_client = build_client(&config, IdleWatchdog::Off)?;
            providers.insert(
                config.id.clone(),
                Provider {
                    config,
                    api_key,
                    client,
                    patient_client,
                    adapter,
                },
            );
        }

        let mut models = HashMap::new();
        for model in inputs.models {
            let profile = model.profile;
            // The no-overflow guarantee relies on the compaction threshold sitting
            // below the hard window (auto-compaction fires at reliable_context, but
            // only after a request is sent). Make that invariant explicit so a
            // misconfigured profile fails at startup instead of 400-ing mid-run.
            validate_limits(&profile.id, &profile.limits)?;
            // One resolution for every entry point (login, hand-written config,
            // lab, dogfood, clients). A declaration that would weaken a wire
            // protocol's requirement is diagnosed here instead of becoming a
            // provider 400 on the first tool-bearing request.
            leveler_model::ReasoningReplayContract::check_route(&profile).map_err(|conflict| {
                RegistryError::InvalidReasoningReplay {
                    model: profile.id.clone(),
                    reason: conflict.detail,
                }
            })?;
            let reasoning_replay = leveler_model::ReasoningReplayContract::for_route(&profile);
            models.insert(
                (profile.provider.clone(), profile.id.clone()),
                ModelEntry {
                    profile,
                    reasoning_replay,
                },
            );
        }

        Ok(Self {
            providers,
            models,
            retry_budget: RetryBudget::default(),
            generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    /// Record the configuration generation whose resolved profiles this
    /// registry carries.
    pub fn with_generation(self, generation: u64) -> Self {
        self.set_generation(generation);
        self
    }

    /// Update the recorded generation when a new configuration snapshot
    /// reuses this registry's unchanged provider/model resolution.
    pub fn set_generation(&self, generation: u64) {
        self.generation
            .store(generation, std::sync::atomic::Ordering::Release);
    }

    /// The generation recorded for this registry (0 = unknown).
    pub fn generation(&self) -> Option<u64> {
        match self.generation.load(std::sync::atomic::Ordering::Acquire) {
            0 => None,
            generation => Some(generation),
        }
    }

    /// Adopt the configured recovery budget.
    ///
    /// Called by the composition root when it builds a registry generation, so
    /// every request served by this generation recovers under one policy. The
    /// budget is not a provider or model fact, which is why it is not part of
    /// [`RegistryInputs`].
    pub fn with_retry_budget(mut self, budget: RetryBudget) -> Self {
        self.retry_budget = budget;
        self
    }

    /// Whether the configured route accepts a forced `tool_choice`. A route
    /// that cannot call tools at all, or whose model returns 400 for forced
    /// choices (Opus 5.5 / Sonnet 5.5 / Fable 5.2), reports false. Unknown
    /// models keep the compatible default (`true`).
    pub fn supports_forced_tool_choice(&self, model: &ModelRef) -> bool {
        self.models
            .get(&(model.provider.clone(), model.model.clone()))
            .map(|entry| {
                let caps = entry.profile.effective_route_capabilities();
                caps.forced_tool_choice
                    && caps.tool_calling != leveler_model::ToolCallingCondition::Never
            })
            .unwrap_or(true)
    }

    /// Whether this route accepts an explicit thinking-off request through its
    /// canonical Thinking Level. Always-on routes (Claude Opus 5.5 / Fable
    /// 5.2, GLM-5.4, Kimi K3.1) return false so auxiliary callers never send a
    /// disable that the provider would reject.
    pub fn supports_thinking_off(&self, model: &ModelRef) -> bool {
        self.thinking_off_mode(model).is_some()
    }

    /// How this route expresses thinking off, when it can be asked at all.
    ///
    /// `Disabled` is a true off; `BetweenTools` is a limited mode (no up-front
    /// thinking, progress updates between tool calls still allowed). Auxiliary
    /// callers must keep the two apart instead of treating every accepted
    /// `off` as the same wire behaviour.
    pub fn thinking_off_mode(&self, model: &ModelRef) -> Option<leveler_model::ThinkingOffMode> {
        self.models
            .get(&(model.provider.clone(), model.model.clone()))
            .and_then(|entry| entry.profile.effective_route_capabilities().thinking_off)
    }

    /// List all configured model references.
    pub fn model_refs(&self) -> Vec<ModelRef> {
        self.models
            .keys()
            .map(|(provider, id)| ModelRef::new(provider.clone(), id.clone()))
            .collect()
    }

    fn provider(&self, id: &str) -> Result<&Provider, ModelError> {
        self.providers.get(id).ok_or_else(|| {
            // Resolution failed before anything was encoded or sent: this is the
            // one place that can prove the request never left the process.
            ModelError::new(
                ModelErrorKind::InvalidRequest,
                format!("unknown provider `{id}`"),
            )
            .with_delivery_state(leveler_model::DeliveryState::NotSent)
        })
    }

    fn entry(&self, model: &ModelRef) -> Result<&ModelEntry, ModelError> {
        self.models
            .get(&(model.provider.clone(), model.model.clone()))
            .ok_or_else(|| {
                // Local model resolution never reaches the provider either.
                ModelError::new(
                    ModelErrorKind::InvalidRequest,
                    format!("unknown model `{model}`"),
                )
                .with_delivery_state(leveler_model::DeliveryState::NotSent)
            })
    }

    fn context(&self, provider: &Provider, entry: &ModelEntry) -> ProtocolContext {
        let profile = &entry.profile;
        let effective = profile.effective_route_capabilities();
        ProtocolContext {
            base_url: provider.config.base_url.clone(),
            model_id: profile.model_id.clone(),
            api_key: provider.api_key.clone(),
            extra_headers: Vec::new(),
            reasoning: profile.reasoning.clone(),
            parallel_tool_calls: effective.parallel_tool_calls,
            supports_temperature: effective.sampling,
            thinking_supports_forced_tool_choice: profile
                .compatibility
                .thinking_supports_forced_tool_choice,
            supports_forced_tool_choice: effective.forced_tool_choice,
            // Resolved once when the registry was built; nothing downstream
            // re-decides it.
            reasoning_replay: entry.reasoning_replay,
        }
    }

    fn endpoint(base_url: &str, path: &str) -> String {
        format!("{}{}", base_url.trim_end_matches('/'), path)
    }
}

/// Whether a request's declared tool surface can be exercised on the resolved
/// route under this request's own reasoning mode.
///
/// The model capability, the protocol capability and any protocol-scoped
/// route constraint resolve once in [`EffectiveRouteCapabilities`]. A route
/// whose protocol cannot call tools for this model must not be sent a tool
/// table on the hope the provider ignores it, and a conditional route must
/// actually turn reasoning off (the canonical `off` level that this route
/// encodes as `reasoning_effort: "none"`) before tools are legal.
fn refuse_unsupported_tool_request(
    request: &ModelRequest,
    profile: &ModelProfile,
) -> Result<(), ModelError> {
    if request.tools.is_empty() {
        return Ok(());
    }
    let effective = profile.effective_route_capabilities();
    let reasoning_off = request.thinking_disabled
        && effective.thinking_off == Some(leveler_model::ThinkingOffMode::EffortNone);
    if effective.tool_calling_available(reasoning_off) {
        return Ok(());
    }
    let message = match effective.tool_calling {
        leveler_model::ToolCallingCondition::RequiresReasoningOff => format!(
            "model `{}` tool calling on protocol {:?} requires reasoning to be off; this request \
             carries tools without turning thinking off",
            request.model, profile.protocol
        ),
        _ => format!(
            "model `{}` cannot call tools on protocol {:?}: the model or route declares no \
             tool-calling capability there",
            request.model, profile.protocol
        ),
    };
    Err(ModelError::new(ModelErrorKind::InvalidRequest, message)
        .with_delivery_state(leveler_model::DeliveryState::NotSent))
}

/// The provider-bound tool-exchange invariant, checked once for every
/// protocol before anything is encoded. A sequence that breaks it was built
/// wrong inside CodeLeveler; sending it would only turn that defect into a
/// provider 400 that reads like the provider's fault. It is refused as a
/// typed internal error and never repaired here.
fn refuse_broken_tool_exchange(request: &ModelRequest) -> Result<(), ModelError> {
    leveler_model::validate_tool_exchange(&request.messages).map_err(|violation| {
        ModelError::new(
            ModelErrorKind::ConversationProtocol,
            format!("internal conversation protocol error: {violation}"),
        )
        .with_delivery_state(leveler_model::DeliveryState::NotSent)
    })
}

#[async_trait]
impl ModelRuntime for ProviderRegistry {
    fn config_generation(&self, _model: &ModelRef) -> Option<u64> {
        self.generation()
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        // Stamp the provider and model onto any failure from this call. The
        // registry is the one place that knows which provider/model the
        // request was addressed to, and downstream presentation must not
        // re-derive them from the raw message.
        let provider_id = request.model.provider.clone();
        let model_id = request.model.model.clone();
        let out = async move {
            let provider = self.provider(&request.model.provider)?;
            let entry = self.entry(&request.model)?;
            refuse_unsupported_tool_request(&request, &entry.profile)?;
            let mut context = self.context(provider, entry);

            refuse_broken_tool_exchange(&request)?;
            let encoded = provider
                .adapter
                .encode_request(&request, &context, true)
                .map_err(|e| {
                    ModelError::new(ModelErrorKind::InvalidRequest, e.to_string())
                        .with_delivery_state(leveler_model::DeliveryState::NotSent)
                })?;
            // Apply protocol-supplied headers (e.g. Anthropic's `x-api-key` /
            // `anthropic-version`); the transport only reads `context.extra_headers`.
            context
                .extra_headers
                .extend(encoded.headers.iter().cloned());
            let url = Self::endpoint(&context.base_url, &encoded.path);

            let response = send_once(
                provider.client_for(request.transport),
                &url,
                &encoded.body,
                &context,
                // Streaming relies on the client's idle read timeout, but a caller
                // that set a deadline still owns the clock for its own request.
                request
                    .deadline
                    .map(RequestBudget::Deadline)
                    .unwrap_or(RequestBudget::PerRequest(None)),
                &cancellation,
            )
            .await?;

            let byte_stream = response_to_byte_stream(response);
            let decoded = provider
                .adapter
                .decode_stream(byte_stream, &context)
                .map_err(|e| ModelError::new(ModelErrorKind::Decode, e.to_string()))?;

            // Prepend the MessageStarted event (the protocol layer has no request id).
            let request_id = request.request_id.clone();
            let started =
                futures::stream::once(async move { Ok(ModelEvent::MessageStarted { request_id }) });
            let stream: ModelEventStream = Box::pin(started.chain(decoded));
            Ok(cancellable_stream(stream, cancellation, request.deadline))
        }
        .await;
        out.map_err(|error: ModelError| error.with_provider(provider_id).with_model(model_id))
    }

    async fn generate(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        let provider_id = request.model.provider.clone();
        let model_id = request.model.model.clone();
        let out = async move {
            let provider = self.provider(&request.model.provider)?;
            let entry = self.entry(&request.model)?;
            refuse_unsupported_tool_request(&request, &entry.profile)?;
            let mut context = self.context(provider, entry);

            refuse_broken_tool_exchange(&request)?;
            let encoded = provider
                .adapter
                .encode_request(&request, &context, false)
                .map_err(|e| {
                    ModelError::new(ModelErrorKind::InvalidRequest, e.to_string())
                        .with_delivery_state(leveler_model::DeliveryState::NotSent)
                })?;
            // Apply protocol-supplied headers (see `stream`); the transport only
            // reads `context.extra_headers`.
            context
                .extra_headers
                .extend(encoded.headers.iter().cloned());
            let url = Self::endpoint(&context.base_url, &encoded.path);

            let response = send_once(
                provider.client_for(request.transport),
                &url,
                &encoded.body,
                &context,
                // The caller's deadline wins over the generic default when it has
                // one — including when it is LONGER. A completion gate that budgets
                // 180s was previously cut at the 120s default and restarted from
                // zero, so its own budget bought it nothing (F2).
                request
                    .deadline
                    .map(RequestBudget::Deadline)
                    .unwrap_or_else(|| {
                        RequestBudget::PerRequest(Some(Duration::from_secs(
                            provider.config.timeouts.request_seconds,
                        )))
                    }),
                &cancellation,
            )
            .await?;

            // Read the head's facts before `bytes()` consumes the response: a
            // body that cannot be read still leaves the status and the declared
            // encodings behind. Diagnostic only; `None` bytes read because the
            // non-streaming read exposes no progress.
            let head = crate::transport::response_head(&response);
            let body = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(ModelError::cancelled()),
                result = response.bytes() => result.map_err(|e| {
                    crate::transport::map_reqwest_error(&e).with_transport_observation(head)
                })?,
            };

            let mut decoded = provider
                .adapter
                .decode_response(&body, &context)
                .map_err(|e| ModelError::new(ModelErrorKind::Decode, e.to_string()))?;
            decoded.request_id = RequestId::new(request.request_id.into_inner());
            // The runtime that addressed this route records it on the turn it
            // produced. This is not a guess: the request just went to this
            // route. Callers that assemble a conversation from `generate`
            // (side questions, auxiliary calls) therefore get the same
            // provenance the agent loop stamps, instead of a turn nobody can
            // attribute — which is never replayed as native reasoning.
            if let Some(route) = self.route_identity(&request.model) {
                decoded.message.route = Some(route);
            }
            Ok(decoded)
        }
        .await;
        out.map_err(|error: ModelError| error.with_provider(provider_id).with_model(model_id))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(self.entry(model)?.profile.clone())
    }

    fn retry_budget(&self, _model: &ModelRef) -> RetryBudget {
        self.retry_budget
    }

    /// The provider entry is this configuration's identity for one deployment:
    /// it owns exactly one `base_url`. Recording both makes two gateways that
    /// serve the same wire model id two distinct routes.
    fn route_identity(&self, model: &ModelRef) -> Option<leveler_model::RouteIdentity> {
        let entry = self
            .models
            .get(&(model.provider.clone(), model.model.clone()))?;
        // The deployment is recorded as its normalized identity: one endpoint
        // has one identity, and a `base_url` that carries credentials in a
        // query or userinfo must not write them into the session record.
        let deployment = self
            .providers
            .get(&entry.profile.provider)
            .map(|provider| leveler_model::deployment_identity(&provider.config.base_url));
        Some(leveler_model::RouteIdentity {
            provider: entry.profile.provider.clone(),
            model: entry.profile.model_id.clone(),
            api: Some(entry.profile.protocol),
            deployment,
        })
    }
}

/// Select the protocol adapter for a provider.
fn adapter_for(config: &ProviderConfig) -> Result<Arc<dyn ProtocolAdapter>, RegistryError> {
    match config.protocol {
        ProtocolKind::OpenAiChat => Ok(Arc::new(OpenAiChatAdapter::new())),
        ProtocolKind::AnthropicMessages => Ok(Arc::new(AnthropicMessagesAdapter::new())),
        other => Err(RegistryError::UnsupportedProtocol(config.id.clone(), other)),
    }
}

/// Build the HTTP client for a provider with its configured timeouts/headers.
///
/// Two declarations must leave room to send anything at all:
///
/// * the compaction threshold must sit below the hard window, or a request can
///   be sent (compaction only fires afterward) that exceeds the window and
///   fails. A `reliable_context` of 0 means "disabled" and is allowed.
/// * the declared limits must describe a usable request at all
///   ([`leveler_model::validate_model_limits`]). Without input capacity the
///   completion reservation consumes the whole window and `hard_capacity()` has
///   no bound to report — a misdeclaration that silently removes the
///   mandatory-fold guarantee instead of failing where it is made. The YAML
///   catalog validates each file on load; this is the common gate for profiles
///   that arrive from the resident `config.toml`.
fn validate_limits(model: &str, limits: &leveler_model::ModelLimits) -> Result<(), RegistryError> {
    if limits.reliable_context > 0 && limits.reliable_context >= limits.context_window {
        return Err(RegistryError::InvalidLimits {
            model: model.to_string(),
            reliable: limits.reliable_context,
            window: limits.context_window,
        });
    }
    if let Err(reason) = leveler_model::validate_model_limits(limits) {
        return Err(RegistryError::InvalidModelLimits {
            model: model.to_string(),
            reason,
        });
    }
    Ok(())
}

/// Whether `base_url`'s host is loopback (127.0.0.0/8, ::1, or "localhost").
///
/// A loopback endpoint must never be routed through an ambient HTTP proxy:
/// bypassing loopback is standard client behavior (curl and browsers do it) and
/// it keeps the local `MockServer` that the integration tests spin up
/// deterministic regardless of the shell's `http_proxy`/`all_proxy`. Remote
/// endpoints are unaffected and keep honoring the environment's proxy.
///
/// Unparseable URLs return `false` — leave proxy behavior unchanged rather than
/// guess.
fn base_url_is_loopback(base_url: &str) -> bool {
    let Some(host) = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
    else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    // `host_str()` wraps an IPv6 literal in brackets (`[::1]`); strip them
    // before parsing so `IpAddr::is_loopback` (127.0.0.0/8 and ::1) can decide.
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(&host);
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Whether a client enforces the configured read-idle timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleWatchdog {
    /// `timeouts.idle_stream_seconds`, as configured.
    Configured,
    /// None. For requests that legitimately produce no bytes while working;
    /// the caller's deadline is the bound.
    Off,
}

fn build_client(
    config: &ProviderConfig,
    idle: IdleWatchdog,
) -> Result<reqwest::Client, RegistryError> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    let mut headers = HeaderMap::new();
    for (name, value) in &config.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| RegistryError::InvalidHeader(name.clone()))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| RegistryError::InvalidHeader(name.to_string()))?;
        headers.insert(name, value);
    }

    // Connection establishment stays bounded either way: a socket that never
    // opens is dead regardless of how long the model would have thought.
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(config.timeouts.connect_seconds))
        .default_headers(headers);
    if idle == IdleWatchdog::Configured {
        builder = builder.read_timeout(Duration::from_secs(config.timeouts.idle_stream_seconds));
    }
    // Never proxy a loopback provider endpoint (see `base_url_is_loopback`).
    if base_url_is_loopback(&config.base_url) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|source| RegistryError::Client {
        provider: config.id.clone(),
        source,
    })
}

#[cfg(test)]
mod adapter_tests {
    use super::*;

    fn config_for(protocol: ProtocolKind) -> ProviderConfig {
        ProviderConfig {
            id: "p".into(),
            protocol,
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key_env: String::new(),
            api_key: None,
            headers: Default::default(),
            timeouts: Default::default(),
        }
    }

    /// A configured-but-unimplemented wire protocol is a NAMED, immediate
    /// error — never a silent fallback to a different adapter (phase 6:
    /// unimplemented protocols are not advertised and cannot degrade).
    #[test]
    fn unimplemented_protocols_fail_loudly_by_name() {
        for protocol in [
            ProtocolKind::OpenAiResponses,
            ProtocolKind::GeminiGenerateContent,
        ] {
            match adapter_for(&config_for(protocol)) {
                Err(RegistryError::UnsupportedProtocol(id, kind)) => {
                    assert_eq!(id, "p");
                    assert_eq!(kind, protocol);
                }
                Err(other) => panic!("expected UnsupportedProtocol, got {other:?}"),
                Ok(_) => panic!("{protocol:?} must not resolve to an adapter"),
            }
        }
    }

    #[test]
    fn implemented_protocols_resolve() {
        for protocol in [ProtocolKind::OpenAiChat, ProtocolKind::AnthropicMessages] {
            assert!(
                adapter_for(&config_for(protocol)).is_ok(),
                "{protocol:?} must resolve"
            );
        }
    }
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    use crate::catalog::builtin_model_profile;

    fn registry_for(provider: &str, model: &str) -> ProviderRegistry {
        let profile = builtin_model_profile(provider, model)
            .unwrap()
            .unwrap_or_else(|| panic!("{provider}/{model} must be embedded"));
        let config = ProviderConfig {
            id: provider.to_string(),
            protocol: profile.protocol,
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key_env: String::new(),
            api_key: None,
            headers: Default::default(),
            timeouts: Default::default(),
        };
        ProviderRegistry::build(RegistryInputs {
            providers: vec![(config, None)],
            models: vec![ModelConfigFile {
                profile,
                aliases: Vec::new(),
                evidence: None,
                policy: None,
            }],
        })
        .unwrap()
    }

    #[test]
    fn auxiliary_callers_see_route_forced_choice_and_thinking_off_capabilities() {
        // (provider, model, forced tool choice usable, thinking off accepted)
        for (provider, model, forced, off) in [
            ("openai", "gpt-6.2-sol", false, false),
            ("openai", "gpt-6.1-terra", false, true),
            ("openai", "gpt-5.5", true, true),
            ("anthropic", "claude-opus-5-5", false, false),
            ("anthropic", "claude-fable-5-2", false, false),
            ("anthropic", "claude-sonnet-5-5", false, true),
            ("anthropic", "claude-haiku-5-5", true, true),
            ("anthropic", "claude-sonnet-4-6", true, true),
            ("deepseek", "deepseek-flash", true, true),
            ("bigmodel", "glm-5.4", true, false),
        ] {
            let registry = registry_for(provider, model);
            let route = ModelRef::new(provider, model);
            assert_eq!(
                registry.supports_forced_tool_choice(&route),
                forced,
                "{provider}/{model} forced tool choice"
            );
            assert_eq!(
                registry.supports_thinking_off(&route),
                off,
                "{provider}/{model} thinking off"
            );
        }
        // An explicit Chat Completions override for GPT-6.2 Sol: the route
        // constraint makes tool calling impossible, so no caller may force it.
        let mut chat_sol = builtin_model_profile("openai", "gpt-6.2-sol")
            .unwrap()
            .unwrap();
        chat_sol.protocol = ProtocolKind::OpenAiChat;
        let chat_registry = ProviderRegistry::build(RegistryInputs {
            providers: vec![(
                ProviderConfig {
                    id: "openai".into(),
                    protocol: ProtocolKind::OpenAiChat,
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key_env: String::new(),
                    api_key: None,
                    headers: Default::default(),
                    timeouts: Default::default(),
                },
                None,
            )],
            models: vec![ModelConfigFile {
                profile: chat_sol,
                aliases: Vec::new(),
                evidence: None,
                policy: None,
            }],
        })
        .unwrap();
        assert!(
            !chat_registry.supports_forced_tool_choice(&ModelRef::new("openai", "gpt-6.2-sol"))
        );

        let unknown = ModelRef::new("custom", "mystery");
        let empty = ProviderRegistry::build(RegistryInputs {
            providers: Vec::new(),
            models: Vec::new(),
        })
        .unwrap();
        assert!(empty.supports_forced_tool_choice(&unknown));
        assert!(!empty.supports_thinking_off(&unknown));
    }
}

#[test]
fn a_tool_request_is_refused_when_the_effective_route_cannot_call_tools() {
    use crate::catalog::builtin_model_profile;
    use leveler_model::{Message, ModelRequest, Role, ToolChoice, ToolDefinition};
    let sol = builtin_model_profile("openai", "gpt-6.2-sol")
        .unwrap()
        .unwrap();
    let mut request = ModelRequest::new(
        ModelRef::new("openai", "gpt-6.2-sol"),
        vec![Message::text(Role::User, "hi")],
    );
    request.tools = vec![ToolDefinition {
        name: "read".into(),
        description: "r".into(),
        input_schema: serde_json::json!({"type": "object"}),
    }];
    request.tool_choice = ToolChoice::Auto;
    let error = refuse_unsupported_tool_request(&request, &sol).unwrap_err();
    assert_eq!(error.kind, leveler_model::ModelErrorKind::InvalidRequest);
    assert_eq!(error.delivery_state, leveler_model::DeliveryState::NotSent);
    assert!(error.message.contains("cannot call tools"), "{error}");

    // GPT-6 Luna on Chat Completions is conditional: tools are refused
    // with reasoning on, and accepted when the request turns it off.
    let mut luna = builtin_model_profile("openai", "gpt-6-luna")
        .unwrap()
        .unwrap();
    luna.protocol = leveler_model::ProtocolKind::OpenAiChat;
    let mut luna_request = request.clone();
    luna_request.model = ModelRef::new("openai", "gpt-6-luna");
    let error = refuse_unsupported_tool_request(&luna_request, &luna).unwrap_err();
    assert!(
        error.message.contains("requires reasoning to be off"),
        "{error}"
    );
    luna_request.thinking_disabled = true;
    assert!(refuse_unsupported_tool_request(&luna_request, &luna).is_ok());
}

#[cfg(test)]
mod proxy_tests {
    use super::base_url_is_loopback;

    #[test]
    fn loopback_hosts_bypass_proxy() {
        assert!(base_url_is_loopback("http://127.0.0.1:8080/v1"));
        assert!(base_url_is_loopback("http://127.0.0.53:9")); // whole 127/8
        assert!(base_url_is_loopback("http://localhost:1234"));
        assert!(base_url_is_loopback("http://LocalHost")); // case-insensitive
        assert!(base_url_is_loopback("http://[::1]:1234/v1"));
    }

    #[test]
    fn remote_hosts_keep_proxy() {
        assert!(!base_url_is_loopback("https://api.deepseek.com"));
        assert!(!base_url_is_loopback("https://192.168.1.10:8080")); // LAN, not loopback
        assert!(!base_url_is_loopback("https://10.0.0.1"));
    }

    #[test]
    fn unparseable_leaves_proxy_unchanged() {
        assert!(!base_url_is_loopback(""));
        assert!(!base_url_is_loopback("not a url"));
    }
}

#[cfg(test)]
mod limits_tests {
    use super::*;
    use leveler_model::ModelLimits;

    fn limits(window: u32, reliable: u32) -> ModelLimits {
        ModelLimits {
            context_window: window,
            max_input_tokens: None,
            reliable_context: reliable,
            max_output_tokens: 8192,
            max_tool_schema_bytes: 32768,
            max_parallel_tool_calls: 1,
            max_tool_output_bytes: None,
            limits_source: Default::default(),
        }
    }

    #[test]
    fn reliable_below_window_is_ok() {
        assert!(validate_limits("m", &limits(128_000, 64_000)).is_ok());
    }

    #[test]
    fn disabled_reliable_context_is_ok() {
        assert!(validate_limits("m", &limits(128_000, 0)).is_ok());
    }

    #[test]
    fn reliable_at_or_above_window_is_rejected() {
        assert!(matches!(
            validate_limits("m", &limits(128_000, 128_000)),
            Err(RegistryError::InvalidLimits { .. })
        ));
        assert!(matches!(
            validate_limits("m", &limits(64_000, 65_000)),
            Err(RegistryError::InvalidLimits { .. })
        ));
    }

    #[test]
    fn a_completion_reservation_that_eats_the_window_is_rejected() {
        let mut limits = limits(131_072, 24_000);
        limits.max_output_tokens = 393_216;
        assert!(matches!(
            validate_limits("m", &limits),
            Err(RegistryError::InvalidModelLimits { .. })
        ));
        // Equal is still no input room.
        limits.max_output_tokens = 131_072;
        assert!(matches!(
            validate_limits("m", &limits),
            Err(RegistryError::InvalidModelLimits { .. })
        ));
        // One token of room is a tight but consistent declaration.
        limits.max_output_tokens = 131_071;
        assert!(validate_limits("m", &limits).is_ok());
        // `0` means "undeclared", not "reserve everything".
        limits.max_output_tokens = 0;
        assert!(validate_limits("m", &limits).is_ok());
    }

    /// The rule has ONE implementation: the provider gate delegates to the
    /// model-level fact check rather than repeating its condition.
    #[test]
    fn the_provider_gate_reports_the_model_level_reason() {
        let mut limits = limits(131_072, 24_000);
        limits.max_output_tokens = 200_000;
        let Err(RegistryError::InvalidModelLimits { model, reason }) =
            validate_limits("m", &limits)
        else {
            panic!("the declaration must be refused");
        };
        assert_eq!(model, "m");
        assert!(reason.contains("200000"), "{reason}");
        assert!(reason.contains("131072"), "{reason}");
    }
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    fn empty_registry() -> ProviderRegistry {
        ProviderRegistry {
            providers: HashMap::new(),
            models: HashMap::new(),
            retry_budget: RetryBudget::default(),
            generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    /// A provider that is not configured is resolved entirely in-process, so
    /// the failure must carry the one fact the downstream presentation needs:
    /// the request never left. Without it the UI can only guess, and guessed
    /// "provider rejected the request" the last time.
    #[test]
    fn an_unresolved_provider_records_that_the_request_never_left() {
        let Err(error) = empty_registry().provider("deepseek") else {
            panic!("an unconfigured provider must not resolve");
        };
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
        assert_eq!(error.delivery_state, leveler_model::DeliveryState::NotSent);
    }

    #[test]
    fn an_unresolved_model_records_that_the_request_never_left() {
        let model = ModelRef::new("deepseek", "deepseek-flash");
        let Err(error) = empty_registry().entry(&model) else {
            panic!("an unconfigured model must not resolve");
        };
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
        assert_eq!(error.delivery_state, leveler_model::DeliveryState::NotSent);
    }

    /// The route collection is the budget's owner: a registry built without a
    /// configured policy advertises the product budget, and a configured one
    /// advertises exactly what the composition root adopted.
    #[test]
    fn the_registry_advertises_its_configured_recovery_budget() {
        let model = ModelRef::new("deepseek", "deepseek-flash");
        assert_eq!(
            empty_registry().retry_budget(&model),
            RetryBudget::default()
        );
        let configured = RetryBudget {
            max_retries: 20,
            recovery_seconds: Some(900),
        };
        assert_eq!(
            empty_registry()
                .with_retry_budget(configured)
                .retry_budget(&model),
            configured
        );
    }
}

/// The returned stream owns cancellation after the HTTP headers have arrived.
fn cancellable_stream(
    stream: ModelEventStream,
    cancellation: CancellationToken,
    deadline: Option<std::time::Instant>,
) -> ModelEventStream {
    Box::pin(futures::stream::unfold(
        Some((stream, cancellation)),
        move |state| async move {
            let (mut stream, cancellation) = state?;
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Some((Err(ModelError::cancelled()), None)),
                _ = async { match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                    None => std::future::pending().await,
                }} => Some((Err(ModelError::new(ModelErrorKind::Timeout, "model request deadline elapsed")), None)),
                event = stream.next() => event.map(|event| (event, Some((stream, cancellation)))),
            }
        },
    ))
}
