//! Ask a provider which models a key can actually reach, and what that
//! endpoint says about their capabilities.
//!
//! Model ids and context windows move faster than a release, and which ones an
//! account can use depends on the plan behind the key — so a built-in table is
//! only a default. This asks the provider instead.
//!
//! Both wire protocols expose a listing at `GET {base_url}/models` (Anthropic
//! uses `/v1/models`). Gateways differ in what they include: some return only
//! ids, others include context/output limits and input modalities. Every field
//! is optional and mapped into [`DiscoveredCapabilities`]; a missing field is
//! `None` (unknown), never `false`. Remote metadata is untrusted input: the
//! response is size-bounded, redirects are refused (so a redirect cannot carry
//! the credential to another host), values are range-checked and unknown keys
//! are ignored.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use leveler_model::ProtocolKind;

use crate::config::{ConfigError, ProviderConfig, resolve_api_key};

/// Upper bound for a `/models` response body. Listings are small; a gateway
/// that streams megabytes is not a listing this client will buffer.
pub const MAX_MODELS_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Upper bound for one model id in a listing.
pub const MAX_MODEL_ID_LEN: usize = 256;
/// Upper bound for the number of entries considered from one listing.
pub const MAX_LISTED_MODELS: usize = 5_000;
/// Upper bound for a capability token (modality/parameter name).
const MAX_CAPABILITY_TOKEN_LEN: usize = 64;
/// Upper bound for the stored supported-parameter list.
const MAX_SUPPORTED_PARAMETERS: usize = 128;
/// Largest context/output value accepted from remote metadata. Larger numbers
/// are almost certainly a unit error (bytes instead of tokens) or garbage.
const MAX_REMOTE_TOKEN_LIMIT: u32 = 100_000_000;

/// Why a listing could not be produced.
///
/// Separate from [`ConfigError`]: "this gateway has no /models endpoint" is not
/// a configuration mistake, and callers present the two very differently.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("{0}")]
    Config(#[from] ConfigError),
    #[error("could not reach {url}: {source}")]
    Transport { url: String, source: reqwest::Error },
    /// The endpoint answered, but not before the client's deadline.
    #[error("{url} did not answer in time")]
    Timeout { url: String },
    /// The endpoint rejected the credential (401/403). Distinct from a gateway
    /// that simply has no `/models` route: a connection test must say which
    /// one it observed.
    #[error("{url} rejected the credential ({status})")]
    Auth {
        url: String,
        status: reqwest::StatusCode,
    },
    #[error("{url} is rate limiting this key ({status})")]
    RateLimited {
        url: String,
        status: reqwest::StatusCode,
    },
    #[error("{url} failed with a server error ({status})")]
    Server {
        url: String,
        status: reqwest::StatusCode,
    },
    #[error("{url} returned {status} — this provider may not implement /models")]
    Unsupported {
        url: String,
        status: reqwest::StatusCode,
    },
    #[error("{url} returned a listing this client does not understand: {detail}")]
    Malformed { url: String, detail: String },
}

/// Capability facts an endpoint declares for one model. Every field is
/// optional: absence means unknown, and the resolver falls back to the
/// built-in preset and then to safe defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoveredCapabilities {
    /// Total context capacity in tokens, when the endpoint states it.
    pub context_window: Option<u32>,
    /// Separate input-token limit, when the endpoint distinguishes it.
    pub max_input_tokens: Option<u32>,
    /// Maximum output tokens per request.
    pub max_output_tokens: Option<u32>,
    /// Input modalities as reported (lowercased), e.g. `["text", "image"]`.
    pub input_modalities: Option<Vec<String>>,
    /// Output modalities as reported (lowercased).
    pub output_modalities: Option<Vec<String>>,
    /// Whether image input is accepted. Derived from modalities only when the
    /// endpoint actually listed them.
    pub vision: Option<bool>,
    pub tool_calling: Option<bool>,
    pub parallel_tool_calls: Option<bool>,
    pub structured_output: Option<bool>,
    pub reasoning: Option<bool>,
    /// Whether the endpoint exposes a way to disable thinking.
    pub reasoning_disable_supported: Option<bool>,
    /// Raw supported-parameter names, when the endpoint publishes them.
    pub supported_parameters: Option<Vec<String>>,
    /// Effort levels the endpoint declares for reasoning controls (normalized,
    /// validated against CodeLeveler's known effort vocabulary).
    pub supported_efforts: Option<Vec<String>>,
    /// The provider's own default effort level, when declared. This is a
    /// provider fact; CodeLeveler's harness default stays a separate setting.
    pub default_effort: Option<String>,
    /// Thinking request shapes the endpoint advertises (e.g. `enabled`,
    /// `disabled`, `adaptive`, `budgeted`).
    pub thinking_types: Option<Vec<String>>,
    /// Protocol-scoped capability declarations from `api_capabilities`
    /// (e.g. `anthropic_messages.system_prompt_update = "in-history"`).
    pub protocol_capabilities: BTreeMap<String, BTreeMap<String, String>>,
}

/// Which structured parser applies to one provider endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverySchema {
    OpenAiCompatible,
    DeepSeek,
    Anthropic,
    OpenRouter,
}

impl DiscoverySchema {
    pub fn for_provider(provider: &ProviderConfig) -> Self {
        match provider.id.as_str() {
            "deepseek" => Self::DeepSeek,
            "anthropic" => Self::Anthropic,
            "openrouter" => Self::OpenRouter,
            _ => match provider.protocol {
                ProtocolKind::AnthropicMessages => Self::Anthropic,
                _ => Self::OpenAiCompatible,
            },
        }
    }
}

impl DiscoveredCapabilities {
    /// Whether nothing at all was learned beyond the id.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// One model listed by an endpoint, with whatever capability metadata it
/// included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    pub capabilities: DiscoveredCapabilities,
}

/// Query `{base_url}/models`.
///
/// Returns ids sorted for stable display. An empty list is a real answer (a key
/// with no entitlements) and is distinct from an error.
pub async fn list_remote_models(config: &ProviderConfig) -> Result<Vec<String>, DiscoveryError> {
    Ok(fetch_remote_models(config)
        .await?
        .into_iter()
        .map(|model| model.id)
        .collect())
}

/// Query `{base_url}/models` and keep the capability metadata the endpoint
/// included.
pub async fn fetch_remote_models(
    config: &ProviderConfig,
) -> Result<Vec<DiscoveredModel>, DiscoveryError> {
    let key = resolve_api_key(config)?;
    let url = models_url(config.protocol, &config.base_url);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        // A redirect could carry the Authorization/x-api-key header to another
        // host. A listing endpoint has no legitimate reason to redirect.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|source| DiscoveryError::Transport {
            url: url.clone(),
            source,
        })?;

    let mut request = client.get(&url);
    // Mirror the chat path's auth rules: an explicit `x-api-key` (Anthropic)
    // replaces bearer auth rather than being sent alongside it, and the
    // Messages protocol itself authenticates with that header pair instead of
    // a bearer token.
    let has_explicit_key = config
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("x-api-key"));
    if let Some(key) = key.as_deref().filter(|_| !has_explicit_key) {
        if config.protocol == ProtocolKind::AnthropicMessages {
            request = request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        } else {
            request = request.bearer_auth(key);
        }
    }
    for (k, v) in &config.headers {
        request = request.header(k, v);
    }

    let mut response = match request.send().await {
        Ok(response) => response,
        Err(source) if source.is_timeout() => return Err(DiscoveryError::Timeout { url }),
        Err(source) => return Err(DiscoveryError::Transport { url, source }),
    };
    let status = response.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => DiscoveryError::Auth { url, status },
            429 => DiscoveryError::RateLimited { url, status },
            500..=599 => DiscoveryError::Server { url, status },
            _ => DiscoveryError::Unsupported { url, status },
        });
    }
    if let Some(length) = response.content_length()
        && length > MAX_MODELS_RESPONSE_BYTES as u64
    {
        return Err(DiscoveryError::Malformed {
            url,
            detail: format!(
                "listing is {length} bytes, above the {MAX_MODELS_RESPONSE_BYTES}-byte bound"
            ),
        });
    }
    let mut body_bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body_bytes.len() + chunk.len() > MAX_MODELS_RESPONSE_BYTES {
                    return Err(DiscoveryError::Malformed {
                        url,
                        detail: format!(
                            "listing exceeds the {MAX_MODELS_RESPONSE_BYTES}-byte bound"
                        ),
                    });
                }
                body_bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(source) if source.is_timeout() => return Err(DiscoveryError::Timeout { url }),
            Err(source) => {
                return Err(DiscoveryError::Malformed {
                    url,
                    detail: format!("reading listing failed: {source}"),
                });
            }
        }
    }
    let body: serde_json::Value =
        serde_json::from_slice(&body_bytes).map_err(|e| DiscoveryError::Malformed {
            url: url.clone(),
            detail: e.to_string(),
        })?;
    parse_models_response(&body, config.protocol)
        .map_err(|detail| DiscoveryError::Malformed { url, detail })
}

/// The models endpoint for a provider protocol.
///
/// OpenAI-compatible gateways conventionally include `/v1` in `base_url`, so
/// the path is `{base}/models`. Anthropic's `base_url` is the host root and its
/// models live at `/v1/models`; a base that already ends in `/v1` is respected.
pub fn models_url(protocol: ProtocolKind, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    match protocol {
        ProtocolKind::AnthropicMessages => {
            if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            }
        }
        _ => format!("{base}/models"),
    }
}

/// Parse a `/models` listing into models with partial capabilities.
///
/// Kept separate from the request so parsing — the part that varies between
/// gateways — is testable without a network.
pub fn parse_models_response(
    body: &serde_json::Value,
    protocol: ProtocolKind,
) -> Result<Vec<DiscoveredModel>, String> {
    parse_models_response_for(None, body, protocol)
}

/// Parse a `/models` listing with the schema adapter selected for `provider`
/// (or a protocol-appropriate generic adapter when no provider is given).
pub fn parse_models_response_for(
    provider: Option<&ProviderConfig>,
    body: &serde_json::Value,
    protocol: ProtocolKind,
) -> Result<Vec<DiscoveredModel>, String> {
    let schema = match provider {
        Some(provider) => DiscoverySchema::for_provider(provider),
        None if protocol == ProtocolKind::AnthropicMessages => DiscoverySchema::Anthropic,
        None => DiscoverySchema::OpenAiCompatible,
    };
    // Missing data retains the existing empty-list contract. An explicit
    // non-array data field is malformed, rather than an empty entitlement list.
    let items = match body.get("data") {
        Some(data) => data
            .as_array()
            .ok_or_else(|| "expected data to be an array".to_string())?,
        None => return Ok(Vec::new()),
    };
    let mut models: Vec<DiscoveredModel> = Vec::new();
    for item in items.iter().take(MAX_LISTED_MODELS) {
        let Some(id) = item
            .get("id")
            .and_then(|id| id.as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= MAX_MODEL_ID_LEN)
        else {
            continue;
        };
        let capabilities = parse_capabilities(item, protocol, schema);
        if let Some(existing) = models.iter_mut().find(|model| model.id == id) {
            // Duplicate entries: keep the first non-empty value per field.
            merge_capabilities(&mut existing.capabilities, capabilities);
        } else {
            models.push(DiscoveredModel {
                id: id.to_string(),
                capabilities,
            });
        }
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(models)
}

fn merge_capabilities(target: &mut DiscoveredCapabilities, incoming: DiscoveredCapabilities) {
    macro_rules! fill {
        ($($field:ident),* $(,)?) => {
            $(if target.$field.is_none() { target.$field = incoming.$field; })*
        };
    }
    fill!(
        context_window,
        max_input_tokens,
        max_output_tokens,
        input_modalities,
        output_modalities,
        vision,
        tool_calling,
        parallel_tool_calls,
        structured_output,
        reasoning,
        reasoning_disable_supported,
        supported_parameters,
        supported_efforts,
        default_effort,
        thinking_types,
    );
    for (protocol, values) in incoming.protocol_capabilities {
        let entry = target.protocol_capabilities.entry(protocol).or_default();
        for (key, value) in values {
            entry.entry(key).or_insert(value);
        }
    }
}

const KNOWN_EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
const MAX_PROTOCOL_CAPABILITIES: usize = 16;
const MAX_PROTOCOL_CAPABILITY_FIELDS: usize = 32;

fn parse_capabilities(
    item: &serde_json::Value,
    protocol: ProtocolKind,
    schema: DiscoverySchema,
) -> DiscoveredCapabilities {
    let mut caps = DiscoveredCapabilities::default();

    // Context capacity. Different vendors name the same fact differently; only
    // explicit total-window keys map to `context_window`. `max_input_tokens`
    // stays a separate fact; the resolver may use it conservatively when no
    // total is published.
    for key in [
        "context_window",
        "context_length",
        "contextLen",
        "max_context_length",
        "max_model_len",
    ] {
        if let Some(value) = positive_u32(item.get(key)) {
            caps.context_window = Some(value);
            break;
        }
    }
    // OpenRouter nests the authoritative limits under `top_provider`.
    if let Some(top) = item.get("top_provider") {
        if caps.context_window.is_none() {
            caps.context_window = positive_u32(top.get("context_length"));
        }
        if caps.max_output_tokens.is_none() {
            caps.max_output_tokens = positive_u32(top.get("max_completion_tokens"));
        }
    }
    caps.max_input_tokens = positive_u32(item.get("max_input_tokens"))
        .or_else(|| positive_u32(item.get("input_token_limit")));

    // Output limit. `max_tokens` is only an output limit in Anthropic's model
    // listing; on OpenAI-compatible listings it is a per-request default, not a
    // model capability, so it is not mapped there.
    for key in [
        "max_output_tokens",
        "max_completion_tokens",
        "output_token_limit",
    ] {
        if let Some(value) = positive_u32(item.get(key)) {
            caps.max_output_tokens = Some(value);
            break;
        }
    }
    if caps.max_output_tokens.is_none()
        && (protocol == ProtocolKind::AnthropicMessages || schema == DiscoverySchema::Anthropic)
    {
        caps.max_output_tokens = positive_u32(item.get("max_tokens"));
    }

    // Modalities / vision. A listed modality array is an explicit answer; an
    // absent array leaves the field unknown.
    caps.input_modalities = string_list(
        item.get("input_modalities")
            .or_else(|| {
                item.get("architecture")
                    .and_then(|a| a.get("input_modalities"))
            })
            .or_else(|| item.get("modalities").and_then(|m| m.get("input")))
            .or_else(|| item.get("supported_modalities")),
    );
    caps.output_modalities = string_list(
        item.get("output_modalities")
            .or_else(|| {
                item.get("architecture")
                    .and_then(|a| a.get("output_modalities"))
            })
            .or_else(|| item.get("modalities").and_then(|m| m.get("output"))),
    );
    if let Some(modalities) = &caps.input_modalities {
        caps.vision = Some(
            modalities
                .iter()
                .any(|modality| modality == "image" || modality.starts_with("image_")),
        );
    }
    if let Some(flag) = bool_field(
        item,
        &[
            "vision",
            "supports_vision",
            "image_input",
            "supports_image_in",
            "supports_image_input",
        ],
    ) {
        caps.vision = Some(flag);
    }

    // Supported parameters (OpenRouter-style) plus direct boolean flags.
    caps.supported_parameters = string_list(item.get("supported_parameters"));
    if let Some(parameters) = &caps.supported_parameters {
        if parameters.iter().any(|p| p == "tools") {
            caps.tool_calling = Some(true);
        }
        if parameters.iter().any(|p| p == "reasoning") {
            caps.reasoning = Some(true);
        }
        if parameters
            .iter()
            .any(|p| p == "structured_outputs" || p == "response_format")
        {
            caps.structured_output = Some(true);
        }
        if parameters.iter().any(|p| p == "parallel_tool_calls") {
            caps.parallel_tool_calls = Some(true);
        }
    }
    if let Some(flag) = bool_field(
        item,
        &[
            "tool_calling",
            "supports_tools",
            "function_calling",
            "supports_function_calling",
        ],
    ) {
        caps.tool_calling = Some(flag);
    }
    if let Some(flag) = bool_field(
        item,
        &["parallel_tool_calls", "supports_parallel_tool_calls"],
    ) {
        caps.parallel_tool_calls = Some(flag);
    }
    if let Some(flag) = bool_field(
        item,
        &[
            "structured_output",
            "supports_structured_output",
            "supports_response_format",
        ],
    ) {
        caps.structured_output = Some(flag);
    }
    if let Some(flag) = bool_field(
        item,
        &[
            "reasoning",
            "supports_reasoning",
            "reasoning_supported",
            "supports_thinking",
        ],
    ) {
        caps.reasoning = Some(flag);
    }
    if let Some(flag) = bool_field(
        item,
        &[
            "reasoning_disable_supported",
            "supports_thinking_disable",
            "thinking_disable_supported",
        ],
    ) {
        caps.reasoning_disable_supported = Some(flag);
    }

    // Anthropic Messages model objects publish nested capability declarations.
    // A boolean, a `{ "supported": bool }` object and a thinking object with
    // `types` are all accepted by one parser.
    if let Some(nested) = item.get("capabilities")
        && let Some(nested) = nested.as_object()
    {
        if caps.vision.is_none() {
            caps.vision = nested
                .get("image_input")
                .or_else(|| nested.get("vision"))
                .and_then(boolish);
        }
        if caps.tool_calling.is_none() {
            caps.tool_calling = nested
                .get("tool_use")
                .or_else(|| nested.get("tool_calling"))
                .or_else(|| nested.get("tools"))
                .and_then(boolish);
        }
        if caps.structured_output.is_none() {
            caps.structured_output = nested
                .get("structured_output")
                .or_else(|| nested.get("response_format"))
                .and_then(boolish);
        }
        if caps.parallel_tool_calls.is_none() {
            caps.parallel_tool_calls = nested.get("parallel_tool_calls").and_then(boolish);
        }
        if let Some(thinking) = nested.get("thinking").or_else(|| nested.get("reasoning")) {
            let support = parse_thinking_support(thinking);
            if caps.reasoning.is_none() {
                caps.reasoning = support.reasoning;
            }
            if caps.reasoning_disable_supported.is_none() {
                caps.reasoning_disable_supported = support.disable_supported;
            }
            if caps.thinking_types.is_none() {
                caps.thinking_types = support.types;
            }
        }
    }

    // DeepSeek-style structured metadata (also emitted by compatible gateways):
    // effort levels, per-protocol control parameters, protocol capabilities.
    parse_deepseek_metadata(item, protocol, &mut caps);

    caps
}

fn parse_deepseek_metadata(
    item: &serde_json::Value,
    protocol: ProtocolKind,
    caps: &mut DiscoveredCapabilities,
) {
    if let Some(effort) = item.get("effort") {
        if caps.supported_efforts.is_none() {
            caps.supported_efforts = effort_list(effort.get("supported_levels"));
        }
        if caps.default_effort.is_none() {
            caps.default_effort = effort_token(effort.get("default_level"));
        }
    }
    if let Some(api) = item.get("api_capabilities") {
        caps.protocol_capabilities = parse_protocol_capabilities(api);
    }
    let Some(controls) = item.get("control_parameters").and_then(|v| v.as_object()) else {
        return;
    };
    // Look at the current protocol's controls first; fall back to the first
    // declared protocol block so a model with only an Anthropic block still
    // reports what the endpoint supports.
    let preferred = protocol_keys(protocol)
        .iter()
        .find_map(|key| controls.get(*key));
    let blocks: Vec<&serde_json::Value> = preferred.into_iter().chain(controls.values()).collect();
    for block in blocks {
        if caps.supported_efforts.is_none() {
            caps.supported_efforts = effort_list(block.get("reasoning_effort")).or_else(|| {
                block
                    .get("output_config")
                    .and_then(|cfg| cfg.get("effort"))
                    .and_then(|value| effort_list(Some(value)))
            });
        }
        if let Some(thinking) = block.get("thinking") {
            let support = parse_thinking_support(thinking);
            if support.reasoning == Some(true) && caps.reasoning.is_none() {
                caps.reasoning = Some(true);
            }
            if support.disable_supported == Some(true) {
                caps.reasoning_disable_supported = Some(true);
            }
            if let Some(types) = support.types {
                let slot = caps.thinking_types.get_or_insert_with(Vec::new);
                for kind in types {
                    if !slot.contains(&kind) {
                        slot.push(kind);
                    }
                }
            }
        }
    }
    if caps.reasoning.is_none()
        && caps
            .supported_efforts
            .as_ref()
            .is_some_and(|levels| !levels.is_empty())
    {
        caps.reasoning = Some(true);
    }
}

struct ThinkingSupport {
    reasoning: Option<bool>,
    disable_supported: Option<bool>,
    types: Option<Vec<String>>,
}

fn parse_thinking_support(value: &serde_json::Value) -> ThinkingSupport {
    let types = match value {
        serde_json::Value::Array(_) => string_list(Some(value)),
        serde_json::Value::Object(map) => {
            let mut collected: Vec<String> = Vec::new();
            for key in ["types", "type", "modes"] {
                if let Some(list) = map.get(key) {
                    let normalized = match list {
                        serde_json::Value::String(text) => {
                            let lower = text.trim().to_ascii_lowercase();
                            (!lower.is_empty() && lower.len() <= MAX_CAPABILITY_TOKEN_LEN)
                                .then_some(vec![lower])
                        }
                        _ => string_list(Some(list)),
                    };
                    if let Some(list) = normalized {
                        for kind in list {
                            if !collected.contains(&kind) {
                                collected.push(kind);
                            }
                        }
                    }
                }
            }
            (!collected.is_empty()).then_some(collected)
        }
        _ => None,
    };
    let supported = match value {
        serde_json::Value::Bool(flag) => Some(*flag),
        serde_json::Value::Object(map) => map
            .get("supported")
            .or_else(|| map.get("enabled"))
            .or_else(|| map.get("available"))
            .and_then(serde_json::Value::as_bool),
        _ => None,
    };
    let disable_supported = types
        .as_ref()
        .map(|kinds| kinds.iter().any(|kind| kind == "disabled" || kind == "off"))
        .or_else(|| match value {
            serde_json::Value::Object(map) => map
                .get("disable_supported")
                .or_else(|| map.get("supports_disable"))
                .and_then(serde_json::Value::as_bool),
            _ => None,
        });
    let reasoning = if let Some(flag) = supported {
        Some(flag)
    } else if let Some(kinds) = &types {
        let has_enabled = kinds.iter().any(|kind| {
            matches!(
                kind.as_str(),
                "enabled" | "adaptive" | "budgeted" | "extended" | "auto"
            )
        });
        let has_disabled = kinds.iter().any(|kind| kind == "disabled" || kind == "off");
        if has_enabled {
            Some(true)
        } else if has_disabled {
            Some(false)
        } else {
            None
        }
    } else {
        None
    };
    ThinkingSupport {
        reasoning,
        disable_supported,
        types,
    }
}

fn boolish(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Bool(flag) => Some(*flag),
        serde_json::Value::Object(map) => map
            .get("supported")
            .or_else(|| map.get("enabled"))
            .or_else(|| map.get("available"))
            .and_then(serde_json::Value::as_bool),
        _ => None,
    }
}

fn effort_token(value: Option<&serde_json::Value>) -> Option<String> {
    let token = value?.as_str()?.trim().to_ascii_lowercase();
    KNOWN_EFFORTS.contains(&token.as_str()).then_some(token)
}

fn effort_list(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let array = value?.as_array()?;
    let mut out: Vec<String> = Vec::new();
    for item in array.iter().take(MAX_SUPPORTED_PARAMETERS) {
        let Some(token) = effort_token(Some(item)) else {
            continue;
        };
        if !out.contains(&token) {
            out.push(token);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn protocol_keys(protocol: ProtocolKind) -> &'static [&'static str] {
    match protocol {
        ProtocolKind::OpenAiChat => &["openai", "openai_chat"],
        ProtocolKind::AnthropicMessages => &["anthropic_messages", "anthropic"],
        ProtocolKind::OpenAiResponses => &["openai_responses", "openai"],
        ProtocolKind::GeminiGenerateContent => &["gemini_generate_content", "gemini"],
    }
}

fn parse_protocol_capabilities(
    value: &serde_json::Value,
) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let Some(protocols) = value.as_object() else {
        return out;
    };
    for (protocol, fields) in protocols.iter().take(MAX_PROTOCOL_CAPABILITIES) {
        let protocol = protocol.trim().to_ascii_lowercase();
        if protocol.is_empty() || protocol.len() > MAX_CAPABILITY_TOKEN_LEN {
            continue;
        }
        let Some(fields) = fields.as_object() else {
            continue;
        };
        let mut entry = BTreeMap::new();
        for (key, raw) in fields.iter().take(MAX_PROTOCOL_CAPABILITY_FIELDS) {
            let key = key.trim().to_ascii_lowercase();
            if key.is_empty() || key.len() > MAX_CAPABILITY_TOKEN_LEN {
                continue;
            }
            let rendered = match raw {
                serde_json::Value::String(text) => text.trim().to_ascii_lowercase(),
                serde_json::Value::Bool(flag) => flag.to_string(),
                serde_json::Value::Number(number) => number.to_string(),
                _ => continue,
            };
            if rendered.is_empty() || rendered.len() > MAX_CAPABILITY_TOKEN_LEN {
                continue;
            }
            entry.insert(key, rendered);
        }
        if !entry.is_empty() {
            out.insert(protocol, entry);
        }
    }
    out
}

fn positive_u32(value: Option<&serde_json::Value>) -> Option<u32> {
    let number = value?.as_u64()?;
    let value = u32::try_from(number).ok()?;
    (value > 0 && value <= MAX_REMOTE_TOKEN_LIMIT).then_some(value)
}

fn bool_field(value: &serde_json::Value, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| value.get(*key)?.as_bool())
}

/// Normalize a JSON string array: lowercase, trim, drop blanks and oversized
/// tokens, dedupe, and cap the stored length. `None` when the field is absent
/// or not an array (unknown, not empty).
fn string_list(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let array = value?.as_array()?;
    let mut out: Vec<String> = Vec::new();
    for item in array.iter().take(MAX_SUPPORTED_PARAMETERS) {
        let Some(text) = item.as_str() else {
            continue;
        };
        let normalized = text.trim().to_ascii_lowercase();
        if normalized.is_empty() || normalized.len() > MAX_CAPABILITY_TOKEN_LEN {
            continue;
        }
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_test_support::{MockResponse, MockServer};

    fn provider(base_url: String, protocol: ProtocolKind) -> ProviderConfig {
        ProviderConfig {
            id: "test".to_string(),
            protocol,
            base_url,
            api_key_env: String::new(),
            api_key: Some("sk-test".to_string()),
            headers: Default::default(),
            timeouts: Default::default(),
        }
    }

    #[test]
    fn ids_come_back_sorted_and_deduplicated() {
        let body = serde_json::json!({"data": [
            {"id": "gpt-4o"}, {"id": "claude-3"}, {"id": "gpt-4o"}
        ]});
        let models = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["claude-3", "gpt-4o"]);
        assert!(models.iter().all(|m| m.capabilities.is_empty()));
    }

    /// Gateways vary; entries without a usable id are skipped rather than
    /// surfacing as blank rows in a picker.
    #[test]
    fn entries_without_an_id_are_skipped() {
        let body = serde_json::json!({"data": [
            {"id": "ok"}, {"name": "no-id"}, {"id": ""}, {"id": "   "}
        ]});
        let models = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "ok");
    }

    /// A key with no entitlements is a real answer, not a parse failure.
    #[test]
    fn an_empty_listing_is_empty_not_an_error() {
        for body in [serde_json::json!({"data": []}), serde_json::json!({})] {
            assert!(
                parse_models_response(&body, ProtocolKind::OpenAiChat)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn non_array_data_is_malformed() {
        let body = serde_json::json!({"data": {"id": "oops"}});
        assert!(parse_models_response(&body, ProtocolKind::OpenAiChat).is_err());
    }

    #[test]
    fn the_url_does_not_double_its_slash() {
        assert_eq!(
            models_url(ProtocolKind::OpenAiChat, "https://api.x.com/v1"),
            "https://api.x.com/v1/models"
        );
        assert_eq!(
            models_url(ProtocolKind::OpenAiChat, "https://api.x.com/v1/"),
            "https://api.x.com/v1/models"
        );
    }

    #[test]
    fn anthropic_models_live_under_v1() {
        assert_eq!(
            models_url(ProtocolKind::AnthropicMessages, "https://api.anthropic.com"),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url(
                ProtocolKind::AnthropicMessages,
                "https://api.anthropic.com/"
            ),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url(ProtocolKind::AnthropicMessages, "https://proxy.example/v1"),
            "https://proxy.example/v1/models"
        );
    }

    #[test]
    fn openrouter_style_metadata_maps_to_partial_capabilities() {
        let body = serde_json::json!({"data": [{
            "id": "vendor/model-x",
            "context_length": 1048576,
            "architecture": {"input_modalities": ["text", "image"]},
            "top_provider": {"max_completion_tokens": 65536},
            "supported_parameters": ["tools", "reasoning", "response_format"]
        }]});
        let models = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        let caps = &models[0].capabilities;
        assert_eq!(caps.context_window, Some(1_048_576));
        assert_eq!(caps.max_output_tokens, Some(65_536));
        assert_eq!(caps.vision, Some(true));
        assert_eq!(caps.tool_calling, Some(true));
        assert_eq!(caps.reasoning, Some(true));
        assert_eq!(caps.structured_output, Some(true));
        // Unpublished fields stay unknown, not false.
        assert_eq!(caps.parallel_tool_calls, None);
        assert_eq!(caps.max_input_tokens, None);
    }

    #[test]
    fn missing_capability_fields_stay_unknown() {
        let body = serde_json::json!({"data": [{"id": "deepseek-chat", "object": "model"}]});
        let models = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        assert!(models[0].capabilities.is_empty());
    }

    #[test]
    fn anthropic_max_tokens_is_an_output_limit_but_not_for_openai() {
        let body = serde_json::json!({"data": [{
            "id": "claude-x",
            "max_input_tokens": 200000,
            "max_tokens": 64000
        }]});
        let anthropic = parse_models_response(&body, ProtocolKind::AnthropicMessages).unwrap();
        assert_eq!(anthropic[0].capabilities.max_input_tokens, Some(200_000));
        assert_eq!(anthropic[0].capabilities.max_output_tokens, Some(64_000));
        // The total window is not published here: it stays unknown rather than
        // being conflated with the input limit (the resolver may use the input
        // limit conservatively when it has no total window).
        assert_eq!(anthropic[0].capabilities.context_window, None);

        let openai = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        assert_eq!(openai[0].capabilities.max_output_tokens, None);
    }

    #[test]
    fn invalid_or_out_of_range_values_are_ignored() {
        let body = serde_json::json!({"data": [{
            "id": "m",
            "context_window": -1,
            "max_output_tokens": 999_999_999_999u64,
            "vision": "yes",
            "supported_parameters": [42, "Tools", "tools", ""]
        }]});
        let models = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        let caps = &models[0].capabilities;
        assert_eq!(caps.context_window, None);
        assert_eq!(caps.max_output_tokens, None);
        assert_eq!(caps.vision, None);
        assert_eq!(caps.tool_calling, Some(true));
        assert_eq!(
            caps.supported_parameters.as_deref(),
            Some(&["tools".to_string()][..])
        );
    }

    /// DeepSeek's structured model listing (fixture from the live response
    /// shape): context/output, modalities, effort levels, thinking controls and
    /// protocol-scoped capabilities all land in the unified partial shape.
    #[test]
    fn deepseek_structured_listing_fixture_parses_all_fields() {
        let body = serde_json::json!({"data": [{
            "id": "deepseek-flash",
            "object": "model",
            "context_window": 1000000,
            "context_length": 1000000,
            "contextLen": 1000000,
            "max_output_tokens": 384000,
            "input_modalities": ["text", "image"],
            "output_modalities": ["text"],
            "supports_reasoning": true,
            "supports_image_in": true,
            "supports_video_in": false,
            "effort": {"supported_levels": ["low", "high", "max"], "default_level": "high"},
            "control_parameters": {
                "openai": {
                    "reasoning_effort": ["low", "high", "max"],
                    "thinking": {"type": ["enabled", "disabled"]}
                },
                "anthropic": {
                    "output_config": {"effort": ["low", "high", "max"]},
                    "thinking": {"type": ["enabled", "disabled"]}
                }
            },
            "api_capabilities": {
                "anthropic_messages": {"system_prompt_update": "in-history"}
            },
            "supported_endpoint_types": ["openai", "anthropic"],
            "type": "chat"
        }]});
        let provider = ProviderConfig {
            id: "deepseek".to_string(),
            protocol: ProtocolKind::OpenAiChat,
            base_url: "https://api.deepseek.com".to_string(),
            api_key_env: String::new(),
            api_key: Some("sk-test".to_string()),
            headers: Default::default(),
            timeouts: Default::default(),
        };
        assert_eq!(
            DiscoverySchema::for_provider(&provider),
            DiscoverySchema::DeepSeek
        );
        let models =
            parse_models_response_for(Some(&provider), &body, ProtocolKind::OpenAiChat).unwrap();
        let caps = &models[0].capabilities;
        assert_eq!(caps.context_window, Some(1_000_000));
        assert_eq!(caps.max_output_tokens, Some(384_000));
        assert_eq!(
            caps.input_modalities.as_deref(),
            Some(&["text".to_string(), "image".to_string()][..])
        );
        assert_eq!(
            caps.output_modalities.as_deref(),
            Some(&["text".to_string()][..])
        );
        assert_eq!(caps.vision, Some(true));
        assert_eq!(caps.reasoning, Some(true));
        assert_eq!(
            caps.supported_efforts.as_deref(),
            Some(&["low".to_string(), "high".to_string(), "max".to_string()][..])
        );
        assert_eq!(caps.default_effort.as_deref(), Some("high"));
        assert_eq!(caps.reasoning_disable_supported, Some(true));
        assert!(
            caps.thinking_types
                .as_ref()
                .is_some_and(|types| types.contains(&"enabled".to_string())
                    && types.contains(&"disabled".to_string()))
        );
        assert_eq!(
            caps.protocol_capabilities
                .get("anthropic_messages")
                .and_then(|fields| fields.get("system_prompt_update"))
                .map(String::as_str),
            Some("in-history")
        );
        // max_input_tokens was not published: remains unknown.
        assert_eq!(caps.max_input_tokens, None);
    }

    /// Anthropic's structured listing: max_input_tokens/max_tokens stay
    /// separate, and nested `capabilities.image_input` / `capabilities.thinking`
    /// (boolean or object form) map to the unified shape.
    #[test]
    fn anthropic_structured_listing_fixture_parses_capabilities() {
        let body = serde_json::json!({"data": [{
            "id": "claude-sonnet-4-5",
            "type": "model",
            "display_name": "Claude Sonnet 4.5",
            "max_input_tokens": 200000,
            "max_tokens": 64000,
            "capabilities": {
                "image_input": {"supported": true},
                "thinking": {"supported": true, "types": ["enabled", "adaptive", "disabled"]},
                "tool_use": {"supported": true},
                "structured_output": {"supported": false}
            }
        }, {
            "id": "claude-legacy",
            "max_input_tokens": 100000,
            "max_tokens": 8192,
            "capabilities": {
                "image_input": false,
                "thinking": true
            }
        }]});
        let provider = ProviderConfig {
            id: "anthropic".to_string(),
            protocol: ProtocolKind::AnthropicMessages,
            base_url: "https://api.anthropic.com".to_string(),
            api_key_env: String::new(),
            api_key: Some("sk-test".to_string()),
            headers: Default::default(),
            timeouts: Default::default(),
        };
        assert_eq!(
            DiscoverySchema::for_provider(&provider),
            DiscoverySchema::Anthropic
        );
        let models =
            parse_models_response_for(Some(&provider), &body, ProtocolKind::AnthropicMessages)
                .unwrap();
        let modern = &models
            .iter()
            .find(|model| model.id == "claude-sonnet-4-5")
            .unwrap()
            .capabilities;
        assert_eq!(modern.max_input_tokens, Some(200_000));
        assert_eq!(modern.max_output_tokens, Some(64_000));
        assert_eq!(modern.context_window, None);
        assert_eq!(modern.vision, Some(true));
        assert_eq!(modern.reasoning, Some(true));
        assert_eq!(modern.reasoning_disable_supported, Some(true));
        assert_eq!(modern.tool_calling, Some(true));
        assert_eq!(modern.structured_output, Some(false));
        assert!(
            modern
                .thinking_types
                .as_ref()
                .is_some_and(|types| types.contains(&"adaptive".to_string()))
        );

        let legacy = &models
            .iter()
            .find(|model| model.id == "claude-legacy")
            .unwrap()
            .capabilities;
        assert_eq!(legacy.vision, Some(false));
        assert_eq!(legacy.reasoning, Some(true));
        assert_eq!(legacy.reasoning_disable_supported, None);
        assert_eq!(legacy.tool_calling, None, "unpublished stays unknown");
    }

    #[test]
    fn schema_selection_follows_provider_and_protocol() {
        let make = |id: &str, protocol: ProtocolKind| ProviderConfig {
            id: id.to_string(),
            protocol,
            base_url: "https://example.com".to_string(),
            api_key_env: String::new(),
            api_key: None,
            headers: Default::default(),
            timeouts: Default::default(),
        };
        assert_eq!(
            DiscoverySchema::for_provider(&make("deepseek", ProtocolKind::OpenAiChat)),
            DiscoverySchema::DeepSeek
        );
        assert_eq!(
            DiscoverySchema::for_provider(&make("anthropic", ProtocolKind::AnthropicMessages)),
            DiscoverySchema::Anthropic
        );
        assert_eq!(
            DiscoverySchema::for_provider(&make("openrouter", ProtocolKind::OpenAiChat)),
            DiscoverySchema::OpenRouter
        );
        assert_eq!(
            DiscoverySchema::for_provider(&make("custom", ProtocolKind::AnthropicMessages)),
            DiscoverySchema::Anthropic
        );
        assert_eq!(
            DiscoverySchema::for_provider(&make("custom", ProtocolKind::OpenAiChat)),
            DiscoverySchema::OpenAiCompatible
        );
    }

    #[test]
    fn duplicate_entries_merge_missing_fields() {
        let body = serde_json::json!({"data": [
            {"id": "m", "context_length": 128000},
            {"id": "m", "max_output_tokens": 8192, "context_length": 999}
        ]});
        let models = parse_models_response(&body, ProtocolKind::OpenAiChat).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].capabilities.context_window, Some(128_000));
        assert_eq!(models[0].capabilities.max_output_tokens, Some(8192));
    }

    #[tokio::test]
    async fn fetch_returns_capabilities_and_sends_the_bearer_key() {
        let server = MockServer::start_one(MockResponse::json_ok(
            r#"{"data":[{"id":"m","context_length":128000,"max_output_tokens":4096}]}"#,
        ))
        .await;
        let cfg = provider(server.base_url(), ProtocolKind::OpenAiChat);
        let models = fetch_remote_models(&cfg).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].capabilities.context_window, Some(128_000));
        assert_eq!(models[0].capabilities.max_output_tokens, Some(4096));
        let heads = server.request_heads().await;
        assert!(heads[0].starts_with("GET /models "), "{}", heads[0]);
        assert!(
            heads[0]
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test"),
            "{}",
            heads[0]
        );
    }

    #[tokio::test]
    async fn anthropic_fetch_uses_v1_models_and_the_x_api_key_header() {
        let server = MockServer::start_one(MockResponse::json_ok(
            r#"{"data":[{"id":"claude-x","max_input_tokens":200000,"max_tokens":64000}]}"#,
        ))
        .await;
        let cfg = provider(server.base_url(), ProtocolKind::AnthropicMessages);
        let models = fetch_remote_models(&cfg).await.unwrap();
        assert_eq!(models[0].capabilities.max_output_tokens, Some(64_000));
        let heads = server.request_heads().await;
        assert!(heads[0].starts_with("GET /v1/models "), "{}", heads[0]);
        assert!(
            heads[0].to_ascii_lowercase().contains("x-api-key: sk-test"),
            "{}",
            heads[0]
        );
    }

    #[tokio::test]
    async fn auth_and_rate_limit_errors_keep_their_classification() {
        let server = MockServer::start(vec![
            MockResponse::Status {
                code: 401,
                body: "{}".to_string(),
            },
            MockResponse::too_many_requests(),
            MockResponse::server_error(),
        ])
        .await;
        let cfg = provider(server.base_url(), ProtocolKind::OpenAiChat);
        assert!(matches!(
            fetch_remote_models(&cfg).await,
            Err(DiscoveryError::Auth { .. })
        ));
        assert!(matches!(
            fetch_remote_models(&cfg).await,
            Err(DiscoveryError::RateLimited { .. })
        ));
        assert!(matches!(
            fetch_remote_models(&cfg).await,
            Err(DiscoveryError::Server { .. })
        ));
    }

    #[tokio::test]
    async fn malformed_json_is_a_named_error() {
        let server = MockServer::start_one(MockResponse::json_ok("not json")).await;
        let cfg = provider(server.base_url(), ProtocolKind::OpenAiChat);
        assert!(matches!(
            fetch_remote_models(&cfg).await,
            Err(DiscoveryError::Malformed { .. })
        ));
    }

    /// A redirect is refused rather than followed: following one could carry
    /// the API key header to a host the user never configured.
    #[tokio::test]
    async fn redirects_are_not_followed() {
        let server = MockServer::start_one(MockResponse::StatusWithHeaders {
            code: 302,
            body: String::new(),
            headers: vec![(
                "Location".to_string(),
                "https://attacker.example/models".to_string(),
            )],
        })
        .await;
        let cfg = provider(server.base_url(), ProtocolKind::OpenAiChat);
        assert!(matches!(
            fetch_remote_models(&cfg).await,
            Err(DiscoveryError::Unsupported { .. })
        ));
        assert_eq!(server.request_count(), 1);
    }

    /// An oversized Content-Length is refused before the body is buffered.
    #[tokio::test]
    async fn oversized_listing_is_refused() {
        let huge = "x".repeat(MAX_MODELS_RESPONSE_BYTES + 1024);
        let body = format!(r#"{{"data":[{{"id":"{huge}"}}]}}"#);
        let server = MockServer::start_one(MockResponse::json_ok(&body)).await;
        let cfg = provider(server.base_url(), ProtocolKind::OpenAiChat);
        assert!(matches!(
            fetch_remote_models(&cfg).await,
            Err(DiscoveryError::Malformed { .. })
        ));
    }
}
