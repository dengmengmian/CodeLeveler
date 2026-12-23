//! Single authoritative model configuration resolver.
//!
//! Every surface (CLI, TUI, Desktop, Runtime, login, model switching, resume)
//! consumes the [`ModelProfile`] produced here. The resolver merges, field by
//! field, in this order:
//!
//! 1. the user's explicit fields from `~/.leveler/config.toml`;
//! 2. capabilities discovered from the configured endpoint (cached, keyed by
//!    provider + endpoint + protocol + model id + account scope);
//! 3. the embedded product preset for the exact canonical model id;
//! 4. safe defaults.
//!
//! Each field records which layer supplied it ([`ModelProvenance`]) so
//! `leveler models show` can explain the result without re-reading the config.
//!
//! Rules the merge enforces:
//! * explicit `false`, an empty effort list, or a numeric value is never
//!   treated as "missing";
//! * remote metadata can never change harness compatibility / replay contract
//!   fields (those come only from the preset or the user);
//! * an unknown model is still accepted: conservative limits, no thinking
//!   parameter, no image input, tools advertised under the documented safe
//!   default, and the user may fill any field;
//! * a custom gateway inherits a built-in preset only on an exact id/alias
//!   match — never by substring or family guessing.

use std::collections::{BTreeMap, BTreeSet};

use leveler_model::{
    CompatibilityConfig, ContextLimitSource, ModelCapabilities, ModelLimits, ModelProfile,
    ModelRef, ProtocolKind, ReasoningConfig, ReasoningEffort, ReasoningStyle, ThinkingLevel,
};
use leveler_model_catalog::{
    ModelConfigFile, builtin_model_by_id, builtin_models, builtin_provider,
};
use leveler_provider::{CacheIdentity, CapabilityCache, ProviderConfig};

use crate::global_config::parse_protocol;

/// Which layer supplied a resolved field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FieldSource {
    UserOverride,
    ProviderDiscovery,
    BuiltinPreset,
    SafeDefault,
}

impl FieldSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::UserOverride => "USER_OVERRIDE",
            Self::ProviderDiscovery => "PROVIDER_DISCOVERY",
            Self::BuiltinPreset => "BUILTIN_PRESET",
            Self::SafeDefault => "SAFE_DEFAULT",
        }
    }
}

/// Per-field provenance for one resolved model.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelProvenance {
    /// Config field name → source layer.
    pub fields: BTreeMap<String, FieldSource>,
    /// The canonical built-in preset this model inherited from, when any.
    pub preset: Option<String>,
    /// Unix seconds of the discovery entry that contributed, when any.
    pub discovered_at: Option<u64>,
    /// The endpoint URL the discovery entry came from (no credentials).
    pub discovery_source: Option<String>,
    /// Capability fields that remain unknown and run on the safe default.
    pub unknown: Vec<String>,
    /// Discovery-declared thinking control shapes (`enabled`, `disabled`,
    /// `adaptive`, ...), cached for diagnostics and future consumers.
    #[serde(default)]
    pub thinking_types: Option<Vec<String>>,
    /// Discovery-declared support for disabling thinking.
    #[serde(default)]
    pub reasoning_disable_supported: Option<bool>,
    /// Discovery-declared protocol capabilities (e.g. `anthropic_messages` →
    /// `system_prompt_update = "in-history"`). Cached/diagnostic only where the
    /// runtime has no consumer yet.
    #[serde(default)]
    pub protocol_capabilities: BTreeMap<String, BTreeMap<String, String>>,
    /// Discovery-declared separate input limit, when published.
    #[serde(default)]
    pub max_input_tokens: Option<u32>,
    /// Explicit user fields that differ from a discovered or preset claim.
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// Whether a model capability is established, explicitly false, or unknown.
///
/// This is a view over the effective field value plus its provenance: a value
/// running on the safe default is Unknown even though the runtime policy
/// enables or disables something for that field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Supported,
    Unsupported,
    Unknown,
}

impl CapabilityState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Supported => "SUPPORTED",
            Self::Unsupported => "UNSUPPORTED",
            Self::Unknown => "UNKNOWN",
        }
    }
}

impl ModelProvenance {
    pub fn source(&self, field: &str) -> FieldSource {
        self.fields
            .get(field)
            .copied()
            .unwrap_or(FieldSource::SafeDefault)
    }

    fn set(&mut self, field: &str, source: FieldSource) {
        self.fields.insert(field.to_string(), source);
    }

    /// Declared capability state for a boolean capability field.
    pub fn capability_state(&self, field: &str, effective: bool) -> CapabilityState {
        if self.source(field) == FieldSource::SafeDefault {
            CapabilityState::Unknown
        } else if effective {
            CapabilityState::Supported
        } else {
            CapabilityState::Unsupported
        }
    }

    /// Whether a field is currently running on an unknown safe-default policy.
    pub fn is_safe_default(&self, field: &str) -> bool {
        self.source(field) == FieldSource::SafeDefault
    }
}

/// Partial provider entry from the user's global config. `None` means the
/// field was not written and inherits the embedded preset.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProviderOverlay {
    pub protocol: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub timeouts: Option<leveler_provider::Timeouts>,
}

/// Partial model entry from the user's global config. Every field is `Option`
/// so an explicit `false`, empty list or number is distinguishable from "not
/// written".
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelOverlay {
    pub provider: String,
    pub model_id: Option<String>,
    pub canonical_model: Option<String>,
    pub protocol: Option<String>,
    pub streaming: Option<bool>,
    pub tool_calling: Option<bool>,
    pub parallel_tool_calls: Option<bool>,
    pub structured_output: Option<bool>,
    pub vision: Option<bool>,
    pub reasoning: Option<bool>,
    pub reasoning_style: Option<ReasoningStyle>,
    pub supported_efforts: Option<Vec<ReasoningEffort>>,
    pub preserved_thinking: Option<bool>,
    pub forced: Option<bool>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub thinking: Option<ThinkingLevel>,
    pub context_window: Option<u32>,
    pub reliable_context: Option<u32>,
    pub pricing: Option<leveler_model::ModelPricing>,
    pub max_output_tokens: Option<u32>,
    pub max_input_tokens: Option<u32>,
    pub max_tool_schema_bytes: Option<usize>,
    pub max_parallel_tool_calls: Option<usize>,
    pub max_tool_output_bytes: Option<usize>,
    pub supports_temperature: Option<bool>,
    pub thinking_supports_forced_tool_choice: Option<bool>,
    pub supports_forced_tool_choice: Option<bool>,
    pub reasoning_replay_scope: Option<leveler_model::ReasoningReplayScope>,
    pub reasoning_content_key_required: Option<bool>,
    pub prompt_cache_control: Option<bool>,
    pub mid_conversation_system: Option<bool>,
}

/// Result of one resolution pass.
pub(crate) struct ResolvedBundle {
    pub providers: Vec<ProviderConfig>,
    pub models: Vec<ModelConfigFile>,
    pub provenance: BTreeMap<String, ModelProvenance>,
}

/// Safe defaults for an unknown model (no preset, no discovery, no user facts).
///
/// Documented policy:
/// * context 128K, reliable 64K (half), max output 8K — conservative, not a
///   claim about the model;
/// * `streaming`, `tool_calling`, `parallel_tool_calls`, `structured_output`
///   are advertised under the safe default (CodeLeveler's core loop is
///   tool-based; an endpoint that rejects them fails loudly and the user can
///   override);
/// * `reasoning = false` and style `none`: no unverified thinking parameter is
///   ever sent;
/// * `vision = false`: no image input is sent without a declaration;
/// * compatibility defaults accept a caller-chosen temperature and a forced
///   tool choice, with no replay claim (the wire family decides).
fn safe_default_profile(
    id: &str,
    provider: &str,
    model_id: &str,
    protocol: ProtocolKind,
) -> ModelProfile {
    ModelProfile {
        id: id.to_string(),
        provider: provider.to_string(),
        model_id: model_id.to_string(),
        protocol,
        capabilities: ModelCapabilities {
            streaming: true,
            tool_calling: true,
            parallel_tool_calls: true,
            structured_output: true,
            reasoning: false,
            vision: false,
        },
        limits: ModelLimits {
            context_window: 131_072,
            max_input_tokens: None,
            reliable_context: 65_536,
            max_output_tokens: 8_192,
            max_tool_schema_bytes: 32_768,
            max_parallel_tool_calls: 0,
            max_tool_output_bytes: None,
            limits_source: ContextLimitSource::DefaultBoth,
        },
        context_quality: None,
        thinking: None,
        reasoning: ReasoningConfig::default(),
        compatibility: CompatibilityConfig::default(),
        pricing: None,
    }
}

fn all_safe_defaults(provenance: &mut ModelProvenance) {
    for field in [
        "streaming",
        "tool_calling",
        "parallel_tool_calls",
        "structured_output",
        "vision",
        "reasoning",
        "reasoning_style",
        "supported_efforts",
        "reasoning_effort",
        "preserved_thinking",
        "forced",
        "context_window",
        "reliable_context",
        "max_output_tokens",
        "max_input_tokens",
        "max_tool_schema_bytes",
        "max_parallel_tool_calls",
        "max_tool_output_bytes",
        "supports_temperature",
        "thinking_supports_forced_tool_choice",
        "supports_forced_tool_choice",
        "reasoning_replay_scope",
        "reasoning_content_key_required",
        "prompt_cache_control",
        "mid_conversation_system",
        "protocol",
        "model_id",
    ] {
        provenance.set(field, FieldSource::SafeDefault);
    }
}

fn all_builtin_preset(provenance: &mut ModelProvenance, preset_id: &str) {
    for field in [
        "streaming",
        "tool_calling",
        "parallel_tool_calls",
        "structured_output",
        "vision",
        "reasoning",
        "reasoning_style",
        "supported_efforts",
        "reasoning_effort",
        "preserved_thinking",
        "forced",
        "context_window",
        "reliable_context",
        "max_output_tokens",
        "max_input_tokens",
        "max_tool_schema_bytes",
        "max_parallel_tool_calls",
        "max_tool_output_bytes",
        "supports_temperature",
        "thinking_supports_forced_tool_choice",
        "supports_forced_tool_choice",
        "reasoning_replay_scope",
        "reasoning_content_key_required",
        "prompt_cache_control",
        "mid_conversation_system",
        "protocol",
        "model_id",
    ] {
        provenance.set(field, FieldSource::BuiltinPreset);
    }
    provenance.preset = Some(preset_id.to_string());
}

/// Resolve providers and models from the global overlays plus the repository
/// bundle and capability cache.
///
/// Repo providers win on an id collision (existing dev precedence); global
/// credentials fill gaps on the repo provider, as before. Global models win
/// over embedded presets for the same `(provider, id)`; repo models win over
/// both.
pub(crate) fn resolve_bundle(
    provider_overlays: &BTreeMap<String, ProviderOverlay>,
    model_overlays: &BTreeMap<String, ModelOverlay>,
    default_model: Option<&str>,
    thinking_default: Option<ThinkingLevel>,
    repo_providers: Vec<ProviderConfig>,
    repo_models: Vec<ModelConfigFile>,
    cache: &CapabilityCache,
) -> Result<ResolvedBundle, String> {
    // ── Providers ──────────────────────────────────────────────────────────
    let mut providers: BTreeMap<String, ProviderConfig> = BTreeMap::new();
    for provider in repo_providers {
        providers.insert(provider.id.clone(), provider);
    }
    for (id, overlay) in provider_overlays {
        if let Some(existing) = providers.get_mut(id) {
            // Repo wins; fill missing credentials from the global entry, the
            // same gap-filling the previous merge performed.
            if existing.api_key_env.trim().is_empty()
                && let Some(env) = overlay.api_key_env.as_deref()
            {
                existing.api_key_env = env.trim().to_string();
            }
            let repo_has_key = existing
                .api_key
                .as_ref()
                .is_some_and(|key| !key.trim().is_empty());
            if !repo_has_key
                && let Some(key) = overlay.api_key.as_deref()
                && !key.trim().is_empty()
            {
                existing.api_key = Some(key.trim().to_string());
            }
            continue;
        }
        let preset = builtin_provider(id);
        let base_url = overlay
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_string)
            .or_else(|| preset.map(|p| p.config.base_url.clone()))
            .ok_or_else(|| {
                format!(
                    "provider `{id}` has no base_url and is not a built-in provider; \
                     set base_url in [providers.{id}]"
                )
            })?;
        if !(base_url.starts_with("https://") || base_url.starts_with("http://"))
            || base_url.contains(char::is_whitespace)
        {
            return Err(format!(
                "provider `{id}` base_url must be an absolute http(s) URL without whitespace"
            ));
        }
        let protocol = overlay
            .protocol
            .as_deref()
            .map(parse_protocol)
            .unwrap_or_else(|| {
                preset
                    .map(|p| p.config.protocol)
                    .unwrap_or(ProtocolKind::OpenAiChat)
            });
        let mut headers = preset.map(|p| p.config.headers.clone()).unwrap_or_default();
        for (key, value) in &overlay.headers {
            headers.insert(key.clone(), value.clone());
        }
        let api_key_env = match overlay.api_key_env.as_deref() {
            Some(env) => env.trim().to_string(),
            None => preset
                .map(|p| p.config.api_key_env.clone())
                .unwrap_or_default(),
        };
        let timeouts = overlay
            .timeouts
            .unwrap_or_else(|| preset.map(|p| p.config.timeouts).unwrap_or_default());
        providers.insert(
            id.clone(),
            ProviderConfig {
                id: id.clone(),
                protocol,
                base_url,
                api_key_env,
                api_key: overlay
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_string),
                headers,
                timeouts,
            },
        );
    }
    // A model or default_model naming an official provider works without an
    // explicit `[providers.*]` table: materialize the embedded preset so the
    // conventional key variable still applies.
    let mut referenced: BTreeSet<String> = model_overlays
        .values()
        .map(|overlay| overlay.provider.clone())
        .collect();
    if let Some(default_ref) = default_model.and_then(ModelRef::parse) {
        referenced.insert(default_ref.provider);
    }
    for id in referenced {
        if providers.contains_key(&id) {
            continue;
        }
        if let Some(preset) = builtin_provider(&id) {
            providers.insert(id.clone(), preset.config.clone());
        }
    }

    // Resolved credentials are needed only to scope the capability cache to the
    // account that fetched it; never stored or printed.
    let mut provider_keys: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (id, provider) in &providers {
        let key = leveler_provider::resolve_api_key(provider).ok().flatten();
        provider_keys.insert(id.clone(), key);
    }

    // ── Models ─────────────────────────────────────────────────────────────
    let mut resolved: BTreeMap<(String, String), (ModelConfigFile, ModelProvenance)> =
        BTreeMap::new();

    // 1. Embedded presets for configured providers. They go through the same
    // resolution path (discovery + user overrides) as any explicit entry, so a
    // preset can never bypass discovered endpoint facts.
    for builtin in builtin_models() {
        let profile = &builtin.profile;
        let Some(provider) = providers.get(&profile.provider) else {
            continue;
        };
        let overlay = ModelOverlay {
            provider: profile.provider.clone(),
            ..Default::default()
        };
        let (mut profile, provenance) = resolve_one(
            &profile.id,
            &overlay,
            Some(provider),
            &provider_keys,
            cache,
            thinking_default,
        )?;
        profile.protocol = provider.protocol;
        resolved.insert(
            (profile.provider.clone(), profile.id.clone()),
            (
                ModelConfigFile {
                    profile,
                    evidence: builtin.evidence.clone(),
                    aliases: builtin.aliases.clone(),
                    policy: None,
                },
                provenance,
            ),
        );
    }

    // 2. User global model entries (partial overlays over embedded presets).
    for (table_id, overlay) in model_overlays {
        let provider = providers.get(&overlay.provider);
        let (mut profile, provenance) = resolve_one(
            table_id,
            overlay,
            provider,
            &provider_keys,
            cache,
            thinking_default,
        )?;
        // Fill protocol from the resolved provider when the model entry did
        // not declare one.
        if overlay.protocol.is_none()
            && let Some(provider) = provider
        {
            profile.protocol = provider.protocol;
        }
        resolved.insert(
            (profile.provider.clone(), profile.id.clone()),
            (
                ModelConfigFile {
                    profile,
                    evidence: None,
                    aliases: Vec::new(),
                    policy: None,
                },
                provenance,
            ),
        );
    }

    // 3. Repository bundle models win over both.
    for model in repo_models {
        let mut profile = model.profile.clone();
        let mut provenance = ModelProvenance::default();
        all_builtin_preset(&mut provenance, &profile.id);
        let configured = profile
            .thinking
            .or_else(|| {
                model_overlays
                    .get(&profile.id)
                    .and_then(|overlay| overlay.thinking)
            })
            .or(thinking_default);
        apply_thinking(&mut profile, &mut provenance, configured);
        resolved.insert(
            (profile.provider.clone(), profile.id.clone()),
            (
                ModelConfigFile {
                    profile,
                    evidence: model.evidence,
                    aliases: model.aliases,
                    policy: None,
                },
                provenance,
            ),
        );
    }

    // 4. A `default_model` naming a route that has no explicit `[models.*]`
    // entry still resolves: the exact id inherits a built-in preset when it
    // matches, otherwise the documented safe defaults apply. This is what makes
    // `default_model = "custom/deepseek-flash"` + a provider block sufficient.
    if let Some(reference) = default_model.and_then(ModelRef::parse)
        && providers.contains_key(&reference.provider)
        && (provider_overlays.contains_key(&reference.provider)
            || builtin_provider(&reference.provider).is_some())
    {
        let key = (reference.provider.clone(), reference.model.clone());
        if let std::collections::btree_map::Entry::Vacant(entry) = resolved.entry(key) {
            let overlay = ModelOverlay {
                provider: reference.provider.clone(),
                model_id: Some(reference.model.clone()),
                ..Default::default()
            };
            let provider = providers.get(&overlay.provider);
            let (mut profile, provenance) = resolve_one(
                &reference.model,
                &overlay,
                provider,
                &provider_keys,
                cache,
                thinking_default,
            )?;
            if overlay.protocol.is_none()
                && let Some(provider) = provider
            {
                profile.protocol = provider.protocol;
            }
            entry.insert((
                ModelConfigFile {
                    profile,
                    evidence: None,
                    aliases: Vec::new(),
                    policy: None,
                },
                provenance,
            ));
        }
    }

    let mut models = Vec::with_capacity(resolved.len());
    let mut provenance = BTreeMap::new();
    for ((_, _), (model, prov)) in resolved {
        let key = format!("{}/{}", model.profile.provider, model.profile.id);
        provenance.insert(key, prov);
        models.push(model);
    }
    Ok(ResolvedBundle {
        providers: providers.into_values().collect(),
        models,
        provenance,
    })
}

fn apply_thinking(
    profile: &mut ModelProfile,
    provenance: &mut ModelProvenance,
    configured: Option<ThinkingLevel>,
) {
    profile.thinking = Some(configured.unwrap_or(ThinkingLevel::High));
    provenance.set(
        "thinking",
        if configured.is_some() {
            FieldSource::UserOverride
        } else {
            FieldSource::SafeDefault
        },
    );
}

fn resolve_one(
    table_id: &str,
    overlay: &ModelOverlay,
    provider: Option<&ProviderConfig>,
    provider_keys: &BTreeMap<String, Option<String>>,
    cache: &CapabilityCache,
    thinking_default: Option<ThinkingLevel>,
) -> Result<(ModelProfile, ModelProvenance), String> {
    let wire_model_id = overlay
        .model_id
        .clone()
        .unwrap_or_else(|| table_id.to_string());
    let builtin = match overlay.canonical_model.as_deref() {
        Some(name) => Some(builtin_model_by_id(name).ok_or_else(|| {
            format!(
                "model `{table_id}` declares canonical_model `{name}`, which is not a built-in preset"
            )
        })?),
        None => builtin_model_by_id(table_id).or_else(|| builtin_model_by_id(&wire_model_id)),
    };
    resolve_one_with_builtin(
        table_id,
        overlay,
        provider,
        provider_keys,
        cache,
        thinking_default,
        builtin,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_one_with_builtin(
    table_id: &str,
    overlay: &ModelOverlay,
    provider: Option<&ProviderConfig>,
    provider_keys: &BTreeMap<String, Option<String>>,
    cache: &CapabilityCache,
    thinking_default: Option<ThinkingLevel>,
    builtin: Option<&leveler_model_catalog::ModelConfigFile>,
) -> Result<(ModelProfile, ModelProvenance), String> {
    let wire_model_id = overlay
        .model_id
        .clone()
        .unwrap_or_else(|| table_id.to_string());
    let fallback_protocol = overlay
        .protocol
        .as_deref()
        .map(parse_protocol)
        .or_else(|| provider.map(|p| p.protocol))
        .or_else(|| builtin.map(|cfg| cfg.profile.protocol))
        .unwrap_or(ProtocolKind::OpenAiChat);

    let (mut profile, mut provenance) = match builtin {
        Some(cfg) => {
            let mut profile = cfg.profile.clone();
            let preset_id = profile.id.clone();
            profile.id = table_id.to_string();
            profile.provider = overlay.provider.clone();
            profile.model_id = wire_model_id.clone();
            profile.protocol = fallback_protocol;
            let mut provenance = ModelProvenance::default();
            all_builtin_preset(&mut provenance, &preset_id);
            (profile, provenance)
        }
        None => {
            let profile = safe_default_profile(
                table_id,
                &overlay.provider,
                &wire_model_id,
                fallback_protocol,
            );
            let mut provenance = ModelProvenance::default();
            all_safe_defaults(&mut provenance);
            (profile, provenance)
        }
    };
    provenance.max_input_tokens = profile.limits.max_input_tokens;
    let builtin_context_window = builtin.map(|cfg| cfg.profile.limits.context_window);

    // ── Layer 2: provider discovery (cached) ───────────────────────────────
    if let Some(provider) = provider {
        let key = provider_keys
            .get(&provider.id)
            .and_then(|key| key.as_deref());
        let identity = CacheIdentity::for_provider(provider, &wire_model_id, key);
        if let Some(entry) = cache.lookup(&identity) {
            let caps = &entry.capabilities;
            provenance.discovered_at = Some(entry.fetched_at);
            provenance.discovery_source = Some(entry.source.clone());
            provenance.thinking_types = caps.thinking_types.clone();
            provenance.reasoning_disable_supported = caps.reasoning_disable_supported;
            provenance.protocol_capabilities = caps.protocol_capabilities.clone();
            if let Some(value) = caps.max_input_tokens
                && value > 0
            {
                profile.limits.max_input_tokens = Some(value);
                provenance.max_input_tokens = Some(value);
                provenance.set("max_input_tokens", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.context_window
                && value > 0
            {
                profile.limits.context_window = value;
                provenance.set("context_window", FieldSource::ProviderDiscovery);
            } else if let Some(value) = caps.max_input_tokens
                && value > 0
            {
                // No total window published: the endpoint's input limit is the
                // most the request can carry, so use it as the conservative
                // window instead of inventing a sum with the output limit.
                profile.limits.context_window = value;
                provenance.set("context_window", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.max_output_tokens
                && value > 0
            {
                profile.limits.max_output_tokens = value;
                provenance.set("max_output_tokens", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.vision {
                profile.capabilities.vision = value;
                provenance.set("vision", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.tool_calling {
                profile.capabilities.tool_calling = value;
                provenance.set("tool_calling", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.parallel_tool_calls {
                profile.capabilities.parallel_tool_calls = value;
                provenance.set("parallel_tool_calls", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.structured_output {
                profile.capabilities.structured_output = value;
                provenance.set("structured_output", FieldSource::ProviderDiscovery);
            }
            if let Some(value) = caps.reasoning {
                profile.capabilities.reasoning = value;
                provenance.set("reasoning", FieldSource::ProviderDiscovery);
            }
            // Discovery effort levels refine a route that already has a
            // thinking wire style; they never invent a thinking parameter for a
            // model without one.
            if profile.capabilities.reasoning && profile.reasoning.style != ReasoningStyle::None {
                let discovered_default = caps.default_effort.as_deref().and_then(effort_from_wire);
                if let Some(levels) = &caps.supported_efforts {
                    let parsed: Vec<ReasoningEffort> = levels
                        .iter()
                        .filter_map(|level| effort_from_wire(level))
                        .collect();
                    if !parsed.is_empty() {
                        let current_default = profile.reasoning.default_effort;
                        let chosen = current_default
                            .filter(|effort| parsed.contains(effort))
                            .or_else(|| discovered_default.filter(|effort| parsed.contains(effort)))
                            .or_else(|| {
                                parsed
                                    .iter()
                                    .copied()
                                    .max_by_key(|effort| effort_rank(*effort))
                            });
                        profile.reasoning.supported_efforts = parsed.clone();
                        if let Some(default) = profile.reasoning.provider_default_effort
                            && let Some(effort) = default.effort()
                            && !parsed.contains(&effort)
                        {
                            profile.reasoning.provider_default_effort = None;
                        }
                        provenance.set("supported_efforts", FieldSource::ProviderDiscovery);
                        if let Some(chosen) = chosen
                            && Some(chosen) != current_default
                        {
                            profile.reasoning.default_effort = Some(chosen);
                            provenance.set("reasoning_effort", FieldSource::ProviderDiscovery);
                        }
                    }
                } else if let Some(effort) = discovered_default
                    && profile.reasoning.default_effort.is_none()
                {
                    profile.reasoning.default_effort = Some(effort);
                    if profile.reasoning.supported_efforts.is_empty() {
                        profile.reasoning.supported_efforts = vec![effort];
                        provenance.set("supported_efforts", FieldSource::ProviderDiscovery);
                    }
                    provenance.set("reasoning_effort", FieldSource::ProviderDiscovery);
                }
            }
        }
    }

    // ── Layer 3: explicit user overrides ───────────────────────────────────
    let user = FieldSource::UserOverride;
    let mut conflicts: Vec<String> = Vec::new();
    if overlay.model_id.is_some() {
        provenance.set("model_id", user);
    }
    if overlay.protocol.is_some() {
        profile.protocol = overlay
            .protocol
            .as_deref()
            .map(parse_protocol)
            .unwrap_or(profile.protocol);
        provenance.set("protocol", user);
    }
    if let Some(value) = overlay.streaming {
        note_conflict(
            &provenance,
            &mut conflicts,
            "streaming",
            &profile.capabilities.streaming.to_string(),
            &value.to_string(),
        );
        profile.capabilities.streaming = value;
        provenance.set("streaming", user);
    }
    if let Some(value) = overlay.tool_calling {
        note_conflict(
            &provenance,
            &mut conflicts,
            "tool_calling",
            &profile.capabilities.tool_calling.to_string(),
            &value.to_string(),
        );
        profile.capabilities.tool_calling = value;
        provenance.set("tool_calling", user);
    }
    if let Some(value) = overlay.parallel_tool_calls {
        note_conflict(
            &provenance,
            &mut conflicts,
            "parallel_tool_calls",
            &profile.capabilities.parallel_tool_calls.to_string(),
            &value.to_string(),
        );
        profile.capabilities.parallel_tool_calls = value;
        provenance.set("parallel_tool_calls", user);
    }
    if let Some(value) = overlay.structured_output {
        note_conflict(
            &provenance,
            &mut conflicts,
            "structured_output",
            &profile.capabilities.structured_output.to_string(),
            &value.to_string(),
        );
        profile.capabilities.structured_output = value;
        provenance.set("structured_output", user);
    }
    if let Some(value) = overlay.vision {
        note_conflict(
            &provenance,
            &mut conflicts,
            "vision",
            &profile.capabilities.vision.to_string(),
            &value.to_string(),
        );
        profile.capabilities.vision = value;
        provenance.set("vision", user);
    }
    if let Some(value) = overlay.reasoning {
        note_conflict(
            &provenance,
            &mut conflicts,
            "reasoning",
            &profile.capabilities.reasoning.to_string(),
            &value.to_string(),
        );
        profile.capabilities.reasoning = value;
        provenance.set("reasoning", user);
    }
    let user_declared_reasoning_fields = overlay.reasoning_style.is_some()
        || overlay.supported_efforts.is_some()
        || overlay.reasoning_effort.is_some()
        || overlay.preserved_thinking.is_some()
        || overlay.forced.is_some();
    if !profile.capabilities.reasoning && !user_declared_reasoning_fields {
        // A preset's reasoning configuration does not apply once reasoning is
        // off (by discovery or by the user); clear it instead of tripping the
        // consistency check.
        if profile.reasoning != ReasoningConfig::default() {
            profile.reasoning = ReasoningConfig::default();
            for field in [
                "reasoning_style",
                "supported_efforts",
                "reasoning_effort",
                "preserved_thinking",
                "forced",
            ] {
                provenance.set(field, FieldSource::SafeDefault);
            }
        }
    }
    if let Some(style) = overlay.reasoning_style {
        profile.reasoning.style = style;
        provenance.set("reasoning_style", user);
    }
    if let Some(efforts) = &overlay.supported_efforts {
        note_conflict(
            &provenance,
            &mut conflicts,
            "supported_efforts",
            &format!("{:?}", profile.reasoning.supported_efforts),
            &format!("{efforts:?}"),
        );
        profile.reasoning.supported_efforts = efforts.clone();
        provenance.set("supported_efforts", user);
        // The vendor default (a route fact) belongs to the old effort set; if
        // the user declares a different set it stops being applicable.
        if let Some(default) = profile.reasoning.provider_default_effort
            && let Some(effort) = default.effort()
            && !efforts.contains(&effort)
        {
            profile.reasoning.provider_default_effort = None;
        }
    }
    if let Some(effort) = overlay.reasoning_effort {
        profile.reasoning.default_effort = Some(effort);
        provenance.set("reasoning_effort", user);
        if overlay.supported_efforts.is_none() && profile.reasoning.supported_efforts.is_empty() {
            profile.reasoning.supported_efforts = vec![effort];
            provenance.set("supported_efforts", user);
        }
    }
    if let Some(value) = overlay.preserved_thinking {
        profile.reasoning.preserved_thinking = Some(value);
        provenance.set("preserved_thinking", user);
    }
    if let Some(value) = overlay.forced {
        profile.reasoning.forced = value;
        provenance.set("forced", user);
    }
    if let Some(value) = overlay.context_window {
        note_conflict(
            &provenance,
            &mut conflicts,
            "context_window",
            &profile.limits.context_window.to_string(),
            &value.to_string(),
        );
        profile.limits.context_window = value;
        provenance.set("context_window", user);
    }
    if let Some(value) = overlay.reliable_context {
        profile.limits.reliable_context = value;
        provenance.set("reliable_context", user);
    }
    if let Some(value) = overlay.max_output_tokens {
        note_conflict(
            &provenance,
            &mut conflicts,
            "max_output_tokens",
            &profile.limits.max_output_tokens.to_string(),
            &value.to_string(),
        );
        profile.limits.max_output_tokens = value;
        provenance.set("max_output_tokens", user);
    }
    if let Some(value) = overlay.max_input_tokens {
        note_conflict(
            &provenance,
            &mut conflicts,
            "max_input_tokens",
            &profile
                .limits
                .max_input_tokens
                .map(|v| v.to_string())
                .unwrap_or_else(|| "none".to_string()),
            &value.to_string(),
        );
        profile.limits.max_input_tokens = Some(value);
        provenance.max_input_tokens = Some(value);
        provenance.set("max_input_tokens", user);
    }
    if let Some(value) = overlay.max_tool_schema_bytes {
        profile.limits.max_tool_schema_bytes = value;
        provenance.set("max_tool_schema_bytes", user);
    }
    if let Some(value) = overlay.max_parallel_tool_calls {
        profile.limits.max_parallel_tool_calls = value;
        provenance.set("max_parallel_tool_calls", user);
    }
    if let Some(value) = overlay.max_tool_output_bytes {
        profile.limits.max_tool_output_bytes = Some(value);
        provenance.set("max_tool_output_bytes", user);
    }
    if let Some(pricing) = overlay.pricing {
        profile.pricing = Some(pricing);
        provenance.set("pricing", user);
    }
    if let Some(value) = overlay.supports_temperature {
        profile.compatibility.supports_temperature = value;
        provenance.set("supports_temperature", user);
    }
    if let Some(value) = overlay.thinking_supports_forced_tool_choice {
        profile.compatibility.thinking_supports_forced_tool_choice = value;
        provenance.set("thinking_supports_forced_tool_choice", user);
    }
    if let Some(value) = overlay.supports_forced_tool_choice {
        profile.compatibility.supports_forced_tool_choice = value;
        provenance.set("supports_forced_tool_choice", user);
    }
    if let Some(value) = overlay.reasoning_replay_scope {
        profile.compatibility.reasoning_replay_scope = Some(value);
        provenance.set("reasoning_replay_scope", user);
    }
    if let Some(value) = overlay.reasoning_content_key_required {
        profile.compatibility.reasoning_content_key_required = Some(value);
        provenance.set("reasoning_content_key_required", user);
    }
    if let Some(value) = overlay.prompt_cache_control {
        profile.compatibility.prompt_cache_control = Some(value);
        provenance.set("prompt_cache_control", user);
    }
    if let Some(value) = overlay.mid_conversation_system {
        profile.compatibility.mid_conversation_system = Some(value);
        provenance.set("mid_conversation_system", user);
    }

    // ── Derived / safe-default fields ──────────────────────────────────────
    // Reliable context: keep the preset's quality bound while the window it was
    // declared for still applies; otherwise fall back to half the effective
    // window (the documented loader default), unless the user declared one.
    if provenance.source("reliable_context") != FieldSource::UserOverride {
        let context = profile.limits.context_window;
        let keep_builtin = builtin_context_window == Some(context)
            || (provenance.source("reliable_context") == FieldSource::BuiltinPreset
                && profile.limits.reliable_context < context);
        if !keep_builtin {
            profile.limits.reliable_context = context / 2;
            provenance.set("reliable_context", FieldSource::SafeDefault);
        }
    }
    if provenance.source("max_parallel_tool_calls") != FieldSource::UserOverride
        && (overlay.parallel_tool_calls.is_some()
            || provenance.preset.is_none()
            || provenance.source("parallel_tool_calls") == FieldSource::ProviderDiscovery)
    {
        // The user changed whether calls may run in parallel without naming a
        // cap (or there is no preset cap at all): derive the conservative cap.
        profile.limits.max_parallel_tool_calls = if profile.capabilities.parallel_tool_calls {
            0
        } else {
            1
        };
        provenance.set("max_parallel_tool_calls", FieldSource::SafeDefault);
    }
    if profile.limits.context_window == 0 {
        profile.limits.reliable_context = 0;
        provenance.set("reliable_context", FieldSource::SafeDefault);
    }
    // Provenance of the numeric limit origin, consumed by the compaction ledger.
    profile.limits.limits_source = if profile.limits.context_window == 0 {
        ContextLimitSource::Unknown
    } else {
        match (
            provenance.source("context_window") != FieldSource::SafeDefault,
            provenance.source("reliable_context") != FieldSource::SafeDefault,
        ) {
            (true, true) => ContextLimitSource::Declared,
            (false, true) => ContextLimitSource::DefaultWindow,
            (true, false) => ContextLimitSource::DefaultReliable,
            (false, false) => ContextLimitSource::DefaultBoth,
        }
    };

    apply_thinking(
        &mut profile,
        &mut provenance,
        overlay.thinking.or(thinking_default),
    );
    if let Some(level) = overlay.thinking {
        validate_thinking_level(table_id, &profile, level)?;
    }

    // An inherited (preset or safe-default) output limit that does not fit the
    // effective window is not a user misdeclaration: clamp it to the documented
    // conservative output budget instead of rejecting the route. An explicit
    // user max_output_tokens above the window is still an error below.
    if profile.limits.context_window > 0
        && profile.limits.max_output_tokens >= profile.limits.context_window
        && provenance.source("max_output_tokens") != FieldSource::UserOverride
    {
        profile.limits.max_output_tokens = 8_192.min((profile.limits.context_window / 2).max(1));
        provenance.set("max_output_tokens", FieldSource::SafeDefault);
    }

    // Capability fields that still run on the safe default are surfaced as
    // unknown so a diagnostic can distinguish "declared false" from "not known".
    let mut unknown = Vec::new();
    for field in [
        "streaming",
        "tool_calling",
        "parallel_tool_calls",
        "structured_output",
        "vision",
        "reasoning",
        "context_window",
        "max_output_tokens",
    ] {
        if provenance.is_safe_default(field) {
            unknown.push(field.to_string());
        }
    }
    // Protocol-scoped route constraints decide what the route can actually
    // exercise. A user override cannot make a protocol send a shape it does
    // not accept: an explicit `tool_calling = true` on a route whose protocol
    // cannot call tools is a configuration error, and a conditional route is
    // recorded as a diagnostic instead of silently claiming unconditional
    // support.
    let effective_route = profile.effective_route_capabilities();
    if overlay.tool_calling == Some(true)
        && effective_route.tool_calling == leveler_model::ToolCallingCondition::Never
    {
        return Err(format!(
            "model `{table_id}` cannot call tools on protocol {:?}: tool_calling = true was              explicitly declared, but this model's tool calling is not available on that protocol",
            profile.protocol
        ));
    }
    if effective_route.tool_calling == leveler_model::ToolCallingCondition::Never
        && profile.capabilities.tool_calling
        && (overlay.protocol.is_some() || overlay.tool_calling.is_some())
    {
        conflicts.push(format!(
            "tool_calling: declared true in config but the {:?} route cannot call tools for this model",
            profile.protocol
        ));
    } else if effective_route.tool_calling
        == leveler_model::ToolCallingCondition::RequiresReasoningOff
    {
        conflicts.push(format!(
            "tool_calling: available on {:?} only when reasoning is off",
            profile.protocol
        ));
    }
    provenance.unknown = unknown;
    provenance.conflicts = conflicts;

    // ── Validation ─────────────────────────────────────────────────────────
    leveler_model::validate_reasoning_config(profile.capabilities.reasoning, &profile.reasoning)
        .map_err(|reason| format!("model `{table_id}` has invalid reasoning config: {reason}"))?;
    leveler_model::validate_model_limits(&profile.limits)
        .map_err(|reason| format!("model `{table_id}` has invalid limits: {reason}"))?;
    if profile.limits.reliable_context > 0
        && profile.limits.reliable_context >= profile.limits.context_window
    {
        return Err(format!(
            "model `{table_id}` has reliable_context ({}) >= context_window ({}); \
             the compaction threshold must leave headroom below the hard window",
            profile.limits.reliable_context, profile.limits.context_window
        ));
    }
    Ok((profile, provenance))
}

fn effort_from_wire(token: &str) -> Option<ReasoningEffort> {
    match token.trim().to_ascii_lowercase().as_str() {
        "minimal" => Some(ReasoningEffort::Minimal),
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" => Some(ReasoningEffort::XHigh),
        "max" => Some(ReasoningEffort::Max),
        _ => None,
    }
}

fn effort_rank(effort: ReasoningEffort) -> usize {
    ReasoningEffort::ALL
        .iter()
        .position(|candidate| *candidate == effort)
        .unwrap_or(0)
}

fn note_conflict(
    provenance: &ModelProvenance,
    conflicts: &mut Vec<String>,
    field: &str,
    previous: &str,
    user_value: &str,
) {
    let source = provenance.source(field);
    if matches!(
        source,
        FieldSource::ProviderDiscovery | FieldSource::BuiltinPreset
    ) && previous != user_value
    {
        conflicts.push(format!(
            "{field}: user {user_value} overrides {} {previous}",
            source.label()
        ));
    }
}

/// Validate a model's explicit Thinking Level against its resolved capabilities.
///
/// Returns the same user-facing message the previous parse-time validation
/// produced, so an impossible level is still a configuration error naming the
/// levels the model actually has.
pub(crate) fn validate_thinking_level(
    model_id: &str,
    profile: &ModelProfile,
    level: ThinkingLevel,
) -> Result<(), String> {
    let caps =
        leveler_model::ThinkingCapabilities::of(profile.capabilities.reasoning, &profile.reasoning);
    if level == ThinkingLevel::Auto || caps.accepts(level) {
        return Ok(());
    }
    let available = match caps.access() {
        leveler_model::ThinkingAccess::Unsupported => "this model does not reason".to_string(),
        leveler_model::ThinkingAccess::Fixed => {
            "this model's thinking cannot be adjusted".to_string()
        }
        leveler_model::ThinkingAccess::Adjustable => format!(
            "available levels: {}",
            caps.levels()
                .iter()
                .map(|level| level.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Err(format!(
        "model `{model_id}` cannot use thinking = \"{level}\" — {available}; \
         the provider's own spelling belongs in `reasoning_effort`"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_config::{GlobalBundle, GlobalConfig};
    use leveler_provider::{CapabilityCache, DiscoveredCapabilities};

    fn resolve(toml: &str, cache: &CapabilityCache) -> Result<GlobalBundle, String> {
        let cfg = GlobalConfig::from_toml_str(toml).map_err(|error| error.to_string())?;
        cfg.into_bundle_with(Vec::new(), Vec::new(), cache)
    }

    fn model<'a>(
        bundle: &'a GlobalBundle,
        provider: &str,
        id: &str,
    ) -> &'a leveler_model::ModelProfile {
        &bundle
            .models
            .iter()
            .find(|m| m.profile.provider == provider && m.profile.id == id)
            .unwrap_or_else(|| panic!("{provider}/{id} must resolve"))
            .profile
    }

    fn prov<'a>(bundle: &'a GlobalBundle, provider: &str, id: &str) -> &'a ModelProvenance {
        bundle
            .model_provenance
            .get(&format!("{provider}/{id}"))
            .unwrap_or_else(|| panic!("provenance for {provider}/{id} missing"))
    }

    #[test]
    fn every_official_route_preserves_its_preset_budget_and_reasoning() {
        let config = leveler_model_catalog::builtin_providers()
            .iter()
            .map(|p| format!("[providers.{}]", p.config.id))
            .collect::<Vec<_>>()
            .join("\n");
        let bundle = resolve(&config, &CapabilityCache::default()).unwrap();
        for preset in builtin_models() {
            let expected = &preset.profile;
            let actual = model(&bundle, &expected.provider, &expected.id);
            let provenance = prov(&bundle, &expected.provider, &expected.id);
            assert_eq!(actual.limits, expected.limits, "{}", expected.id);
            assert_eq!(actual.reasoning, expected.reasoning, "{}", expected.id);
            assert_eq!(
                actual.capabilities.reasoning,
                expected.capabilities.reasoning
            );
            assert_eq!(actual.protocol, expected.protocol);
            assert_eq!(actual.model_id, expected.model_id);
            for field in [
                "context_window",
                "max_input_tokens",
                "max_output_tokens",
                "reasoning",
                "reasoning_style",
                "supported_efforts",
                "reasoning_effort",
            ] {
                assert_eq!(
                    provenance.source(field),
                    FieldSource::BuiltinPreset,
                    "{} {field}",
                    expected.id
                );
            }
        }
    }

    #[test]
    fn explicit_global_thinking_and_clamped_output_are_traceable() {
        let bundle = resolve(
            r#"
            thinking = "high"
            [providers.gateway]
            base_url = "https://example.com/v1"
            [models.alias]
            provider = "gateway"
            canonical_model = "deepseek-flash"
            context_window = 65536
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let profile = model(&bundle, "gateway", "alias");
        let provenance = prov(&bundle, "gateway", "alias");
        assert_eq!(profile.thinking, Some(ThinkingLevel::High));
        assert_eq!(provenance.source("thinking"), FieldSource::UserOverride);
        assert_eq!(profile.limits.max_output_tokens, 8192);
        assert_eq!(
            provenance.source("max_output_tokens"),
            FieldSource::SafeDefault
        );
        assert!(
            provenance
                .unknown
                .iter()
                .any(|field| field == "max_output_tokens")
        );
    }

    #[test]
    fn api_key_only_inherits_the_official_preset_and_model_facts() {
        let bundle = resolve(
            r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();

        let provider = bundle
            .providers
            .iter()
            .find(|p| p.id == "deepseek")
            .expect("provider");
        assert_eq!(provider.base_url, "https://api.deepseek.com");
        assert_eq!(provider.protocol, ProtocolKind::OpenAiChat);
        assert_eq!(provider.api_key_env, "DEEPSEEK_API_KEY");
        assert_eq!(provider.api_key.as_deref(), Some("sk-test"));

        let flash = model(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(flash.limits.context_window, 1_048_576);
        assert_eq!(flash.limits.reliable_context, 786_432);
        assert_eq!(flash.limits.max_output_tokens, 393_216);
        assert_eq!(flash.limits.max_parallel_tool_calls, 0);
        assert!(flash.capabilities.vision);
        assert!(flash.capabilities.reasoning);
        assert_eq!(flash.reasoning.style, ReasoningStyle::ThinkingFlag);
        assert_eq!(flash.reasoning.default_effort, Some(ReasoningEffort::Max));
        assert!(!flash.compatibility.thinking_supports_forced_tool_choice);
        assert_eq!(flash.thinking, Some(ThinkingLevel::High));

        let provenance = prov(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::BuiltinPreset
        );
        assert_eq!(provenance.source("vision"), FieldSource::BuiltinPreset);
        assert_eq!(provenance.source("reasoning"), FieldSource::BuiltinPreset);
        assert_eq!(provenance.preset.as_deref(), Some("deepseek-flash"));
        assert!(provenance.unknown.is_empty());
    }

    #[test]
    fn a_custom_base_url_overrides_the_preset_endpoint() {
        let bundle = resolve(
            r#"
            [providers.deepseek]
            base_url = "https://gateway.example/v1"
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let provider = &bundle.providers[0];
        assert_eq!(provider.base_url, "https://gateway.example/v1");
        assert_eq!(provider.protocol, ProtocolKind::OpenAiChat);
        assert_eq!(provider.api_key_env, "DEEPSEEK_API_KEY");
    }

    #[test]
    fn a_single_field_override_keeps_every_other_inherited_fact() {
        let bundle = resolve(
            r#"
            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            vision = false
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let flash = model(&bundle, "deepseek", "deepseek-flash");
        assert!(!flash.capabilities.vision);
        assert_eq!(flash.limits.context_window, 1_048_576);
        assert_eq!(flash.limits.max_output_tokens, 393_216);
        assert!(flash.capabilities.reasoning);
        let provenance = prov(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(provenance.source("vision"), FieldSource::UserOverride);
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::BuiltinPreset
        );
    }

    #[test]
    fn explicit_false_and_an_explicit_empty_list_are_not_missing() {
        let bundle = resolve(
            r#"
            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            supported_efforts = []
            preserved_thinking = false
            parallel_tool_calls = false
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let flash = model(&bundle, "deepseek", "deepseek-flash");
        assert!(flash.reasoning.supported_efforts.is_empty());
        assert_eq!(flash.reasoning.preserved_thinking, Some(false));
        assert!(!flash.capabilities.parallel_tool_calls);
        // Non-parallel derives the one-at-a-time cap when the user did not set it.
        assert_eq!(flash.limits.max_parallel_tool_calls, 1);
        let provenance = prov(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(
            provenance.source("supported_efforts"),
            FieldSource::UserOverride
        );
        assert_eq!(
            provenance.source("preserved_thinking"),
            FieldSource::UserOverride
        );
    }

    #[test]
    fn explicit_zero_context_window_is_a_valid_declared_value_not_missing() {
        let bundle = resolve(
            r#"
            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            context_window = 0
            max_output_tokens = 0
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let flash = model(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(flash.limits.context_window, 0);
        assert_eq!(flash.limits.reliable_context, 0);
        assert_eq!(flash.limits.max_output_tokens, 0);
        let provenance = prov(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::UserOverride
        );
        assert_eq!(
            provenance.source("max_output_tokens"),
            FieldSource::UserOverride
        );
    }

    #[test]
    fn nested_reasoning_fields_override_individually() {
        let bundle = resolve(
            r#"
            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            reasoning_style = "open_ai_effort"
            supported_efforts = ["low", "high"]
            reasoning_effort = "low"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let reasoning = &model(&bundle, "deepseek", "deepseek-flash").reasoning;
        assert_eq!(reasoning.style, ReasoningStyle::OpenAiEffort);
        assert_eq!(
            reasoning.supported_efforts,
            vec![ReasoningEffort::Low, ReasoningEffort::High]
        );
        assert_eq!(reasoning.default_effort, Some(ReasoningEffort::Low));
    }

    #[test]
    fn an_unknown_model_is_accepted_with_documented_safe_defaults() {
        let bundle = resolve(
            r#"
            default_model = "custom/mystery-1"

            [providers.custom]
            base_url = "https://example.com/v1"
            protocol = "openai"
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let provider = bundle
            .providers
            .iter()
            .find(|p| p.id == "custom")
            .expect("custom provider");
        assert_eq!(provider.protocol, ProtocolKind::OpenAiChat);

        let profile = model(&bundle, "custom", "mystery-1");
        assert_eq!(profile.limits.context_window, 131_072);
        assert_eq!(profile.limits.reliable_context, 65_536);
        assert_eq!(profile.limits.max_output_tokens, 8_192);
        assert_eq!(
            profile.limits.limits_source,
            ContextLimitSource::DefaultBoth
        );
        assert!(!profile.capabilities.vision);
        assert!(!profile.capabilities.reasoning);
        assert_eq!(profile.reasoning.style, ReasoningStyle::None);
        assert!(profile.reasoning.supported_efforts.is_empty());

        let provenance = prov(&bundle, "custom", "mystery-1");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::SafeDefault
        );
        assert_eq!(provenance.source("vision"), FieldSource::SafeDefault);
        assert!(provenance.preset.is_none());
        for field in [
            "context_window",
            "max_output_tokens",
            "vision",
            "reasoning",
            "tool_calling",
        ] {
            assert!(
                provenance.unknown.iter().any(|name| name == field),
                "{field} must be reported unknown: {:?}",
                provenance.unknown
            );
        }
    }

    #[test]
    fn a_gateway_model_id_inherits_a_preset_only_on_exact_match() {
        let exact = resolve(
            r#"
            default_model = "custom/deepseek-flash"

            [providers.custom]
            base_url = "https://example.com/v1"
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let inherited = model(&exact, "custom", "deepseek-flash");
        assert_eq!(inherited.limits.context_window, 1_048_576);
        assert!(inherited.capabilities.vision);
        assert_eq!(
            prov(&exact, "custom", "deepseek-flash").source("context_window"),
            FieldSource::BuiltinPreset
        );

        let fuzzy = resolve(
            r#"
            default_model = "custom/deepseek-flash-lite"

            [providers.custom]
            base_url = "https://example.com/v1"
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let plain = model(&fuzzy, "custom", "deepseek-flash-lite");
        assert_eq!(plain.limits.context_window, 131_072);
        assert!(!plain.capabilities.vision);
        assert!(!plain.capabilities.reasoning);
    }

    #[test]
    fn a_user_canonical_mapping_inherits_a_preset_for_a_different_wire_id() {
        let bundle = resolve(
            r#"
            default_model = "custom/ds-flash-2026"

            [providers.custom]
            base_url = "https://example.com/v1"
            api_key = "sk-test"

            [models."ds-flash-2026"]
            provider = "custom"
            model_id = "ds-flash-2026"
            canonical_model = "deepseek-flash"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let profile = model(&bundle, "custom", "ds-flash-2026");
        assert_eq!(profile.model_id, "ds-flash-2026");
        let preset = &builtin_model_by_id("deepseek-flash").unwrap().profile;
        assert_eq!(
            profile.limits.max_output_tokens,
            preset.limits.max_output_tokens
        );
        assert_eq!(profile.reasoning, preset.reasoning);
        assert_eq!(
            prov(&bundle, "custom", "ds-flash-2026").source("max_output_tokens"),
            FieldSource::BuiltinPreset
        );
        assert_eq!(profile.limits.context_window, 1_048_576);
        assert!(profile.capabilities.vision);
    }

    #[test]
    fn discovery_overrides_the_preset_and_user_overrides_discovery() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "deepseek",
            "https://api.deepseek.com",
            ProtocolKind::OpenAiChat,
            "deepseek-flash",
            Some("sk-test"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(131_072),
                max_output_tokens: Some(8_192),
                vision: Some(false),
                reasoning: Some(false),
                tool_calling: Some(true),
                ..Default::default()
            },
            1_700_000_000,
            86_400,
            "https://api.deepseek.com/models".into(),
        );

        let discovered = resolve(
            r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"
            "#,
            &cache,
        )
        .unwrap();
        let profile = model(&discovered, "deepseek", "deepseek-flash");
        assert_eq!(profile.limits.context_window, 131_072);
        assert_eq!(profile.limits.reliable_context, 65_536);
        assert_eq!(profile.limits.max_output_tokens, 8_192);
        assert!(!profile.capabilities.vision);
        assert!(!profile.capabilities.reasoning);
        assert_eq!(profile.reasoning.style, ReasoningStyle::None);
        // Harness compatibility stays the preset's: remote metadata never
        // rewrites the replay / forced-tool-choice contract.
        assert!(!profile.compatibility.thinking_supports_forced_tool_choice);
        let provenance = prov(&discovered, "deepseek", "deepseek-flash");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::ProviderDiscovery
        );
        assert_eq!(provenance.source("vision"), FieldSource::ProviderDiscovery);
        assert_eq!(provenance.discovered_at, Some(1_700_000_000));
        assert_eq!(
            provenance.source("thinking_supports_forced_tool_choice"),
            FieldSource::BuiltinPreset
        );

        let overridden = resolve(
            r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            context_window = 200_000
            max_output_tokens = 16384
            vision = true
            "#,
            &cache,
        )
        .unwrap();
        let profile = model(&overridden, "deepseek", "deepseek-flash");
        assert_eq!(profile.limits.context_window, 200_000);
        assert_eq!(profile.limits.max_output_tokens, 16384);
        assert_eq!(
            prov(&overridden, "deepseek", "deepseek-flash").source("max_output_tokens"),
            FieldSource::UserOverride
        );
        assert!(profile.capabilities.vision);
        let provenance = prov(&overridden, "deepseek", "deepseek-flash");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::UserOverride
        );
        assert_eq!(provenance.source("vision"), FieldSource::UserOverride);
    }

    #[test]
    fn discovery_is_scoped_to_the_account_that_fetched_it() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "deepseek",
            "https://api.deepseek.com",
            ProtocolKind::OpenAiChat,
            "deepseek-flash",
            Some("sk-account-a"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(131_072),
                ..Default::default()
            },
            10,
            100,
            "u".into(),
        );
        let bundle = resolve(
            r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-account-b"
            "#,
            &cache,
        )
        .unwrap();
        assert_eq!(
            model(&bundle, "deepseek", "deepseek-flash")
                .limits
                .context_window,
            1_048_576,
            "another account's discovery must not leak in"
        );
    }

    #[test]
    fn discovery_supplies_capabilities_for_an_unknown_model() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "custom",
            "https://example.com/v1",
            ProtocolKind::OpenAiChat,
            "mystery-1",
            Some("sk-test"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(262_144),
                max_output_tokens: Some(16_384),
                vision: Some(true),
                reasoning: Some(true),
                tool_calling: Some(true),
                ..Default::default()
            },
            1_700_000_000,
            86_400,
            "https://example.com/v1/models".into(),
        );
        let bundle = resolve(
            r#"
            default_model = "custom/mystery-1"

            [providers.custom]
            base_url = "https://example.com/v1"
            api_key = "sk-test"
            "#,
            &cache,
        )
        .unwrap();
        let profile = model(&bundle, "custom", "mystery-1");
        assert_eq!(profile.limits.context_window, 262_144);
        assert_eq!(profile.limits.reliable_context, 131_072);
        assert_eq!(profile.limits.max_output_tokens, 16_384);
        assert!(profile.capabilities.vision);
        assert!(profile.capabilities.reasoning);
        let provenance = prov(&bundle, "custom", "mystery-1");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::ProviderDiscovery
        );
        assert_eq!(provenance.source("vision"), FieldSource::ProviderDiscovery);
        assert_eq!(
            provenance.source("reasoning"),
            FieldSource::ProviderDiscovery
        );
        assert!(provenance.preset.is_none());
    }

    #[test]
    fn contradictory_or_invalid_user_values_are_rejected() {
        for (toml, needle) in [
            (
                "[providers.deepseek]\napi_key = \"k\"\n\n[models.\"deepseek-flash\"]\nprovider = \"deepseek\"\ncontext_window = 8192\nmax_output_tokens = 16384\n",
                "max_output_tokens",
            ),
            (
                "[providers.deepseek]\napi_key = \"k\"\n\n[models.\"deepseek-flash\"]\nprovider = \"deepseek\"\ncontext_window = 100000\nreliable_context = 100000\n",
                "reliable_context",
            ),
            (
                "[providers.deepseek]\napi_key = \"k\"\n\n[models.\"deepseek-flash\"]\nprovider = \"deepseek\"\nreasoning = false\nsupported_efforts = [\"low\"]\n",
                "reasoning is disabled",
            ),
            (
                "[providers.custom]\nbase_url = \"https://example.com/v1\"\n\n[models.m]\nprovider = \"custom\"\ncanonical_model = \"no-such-model\"\n",
                "canonical_model",
            ),
            ("[providers.custom]\napi_key = \"k\"\n", "base_url"),
        ] {
            let error = resolve(toml, &CapabilityCache::default())
                .expect_err("configuration must be refused");
            assert!(error.contains(needle), "{toml}\n=> {error}");
        }
    }

    #[test]
    fn an_impossible_thinking_level_is_rejected_against_inherited_caps() {
        let error = resolve(
            r#"
            [providers.deepseek]
            api_key = "k"

            [models."deepseek-flash"]
            provider = "deepseek"
            thinking = "minimal"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap_err();
        assert!(
            error.contains("cannot use thinking = \"minimal\""),
            "{error}"
        );
        assert!(error.contains("auto, off, low, high, max"), "{error}");
    }

    #[test]
    fn discovered_effort_levels_and_diagnostics_reach_the_profile_and_show() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "deepseek",
            "https://api.deepseek.com",
            ProtocolKind::OpenAiChat,
            "deepseek-flash",
            Some("sk-test"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(1_000_000),
                max_output_tokens: Some(384_000),
                vision: Some(true),
                reasoning: Some(true),
                supported_efforts: Some(vec!["hidden".into(), "low".into(), "high".into()]),
                default_effort: Some("high".into()),
                thinking_types: Some(vec!["enabled".into(), "disabled".into()]),
                reasoning_disable_supported: Some(true),
                protocol_capabilities: BTreeMap::from([(
                    "anthropic_messages".to_string(),
                    BTreeMap::from([(
                        "system_prompt_update".to_string(),
                        "in-history".to_string(),
                    )]),
                )]),
                ..Default::default()
            },
            1_700_000_000,
            86_400,
            "https://api.deepseek.com/models".into(),
        );
        let bundle = resolve(
            r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"
            "#,
            &cache,
        )
        .unwrap();
        let profile = model(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(
            profile.reasoning.supported_efforts,
            vec![ReasoningEffort::Low, ReasoningEffort::High]
        );
        // Preset default max is not in the discovered list: the provider's
        // declared default fills in only because the preset default is invalid.
        assert_eq!(
            profile.reasoning.default_effort,
            Some(ReasoningEffort::High)
        );
        let provenance = prov(&bundle, "deepseek", "deepseek-flash");
        assert_eq!(
            provenance.source("supported_efforts"),
            FieldSource::ProviderDiscovery
        );
        assert_eq!(
            provenance.source("reasoning_effort"),
            FieldSource::ProviderDiscovery
        );
        assert_eq!(
            provenance.thinking_types.as_deref(),
            Some(&["enabled".to_string(), "disabled".to_string()][..])
        );
        assert_eq!(provenance.reasoning_disable_supported, Some(true));
        assert_eq!(
            provenance
                .protocol_capabilities
                .get("anthropic_messages")
                .and_then(|fields| fields.get("system_prompt_update"))
                .map(String::as_str),
            Some("in-history")
        );
    }

    #[test]
    fn official_openai_presets_expose_max_input_tokens_without_conflating_reliable_context() {
        let bundle = resolve(
            r#"
            default_model = "openai/gpt-6.2-sol"

            [providers.openai]
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let profile = model(&bundle, "openai", "gpt-6.2-sol");
        assert_eq!(profile.limits.context_window, 1_050_000);
        assert_eq!(profile.limits.max_input_tokens, Some(922_000));
        assert_eq!(profile.limits.max_output_tokens, 128_000);
        assert_eq!(
            profile.limits.reliable_context, 750_000,
            "reliable_context stays CodeLeveler's nominal budget, not 922000 max input"
        );
        assert_eq!(
            profile.reasoning.default_effort,
            Some(leveler_model::ReasoningEffort::Medium)
        );
        assert_eq!(profile.reasoning.provider_default_effort, None);
        assert_eq!(
            profile.reasoning.thinking_off, None,
            "Sol rejects reasoning_effort none"
        );
        let provenance = prov(&bundle, "openai", "gpt-6.2-sol");
        assert_eq!(provenance.max_input_tokens, Some(922_000));
        assert_eq!(
            provenance.source("max_input_tokens"),
            FieldSource::BuiltinPreset
        );
        assert_eq!(
            provenance.source("reliable_context"),
            FieldSource::BuiltinPreset
        );
    }

    #[test]
    fn explicit_user_thinking_effort_and_max_input_overrides_win() {
        let bundle = resolve(
            r#"
            default_model = "openai/gpt-6.1-terra"

            [providers.openai]
            api_key = "k"

            [models."gpt-6.1-terra"]
            provider = "openai"
            thinking = "off"

            [models."gpt-5.5"]
            provider = "openai"
            reasoning_effort = "low"
            max_input_tokens = 800000
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let terra = model(&bundle, "openai", "gpt-6.1-terra");
        assert_eq!(terra.thinking, Some(ThinkingLevel::Off));
        assert_eq!(
            terra.reasoning.thinking_off,
            Some(leveler_model::ThinkingOffMode::EffortNone)
        );
        let caps =
            leveler_model::ThinkingCapabilities::of(terra.capabilities.reasoning, &terra.reasoning);
        assert_eq!(
            caps.request(ThinkingLevel::Off),
            leveler_model::ThinkingProjection::Disabled
        );
        let five_five = model(&bundle, "openai", "gpt-5.5");
        assert_eq!(
            five_five.reasoning.default_effort,
            Some(leveler_model::ReasoningEffort::Low),
            "explicit user effort overrides the preset product preference"
        );
        assert_eq!(five_five.limits.max_input_tokens, Some(800_000));
        let provenance = prov(&bundle, "openai", "gpt-5.5");
        assert_eq!(
            provenance.source("reasoning_effort"),
            FieldSource::UserOverride
        );
        assert_eq!(
            provenance.source("max_input_tokens"),
            FieldSource::UserOverride
        );

        // Sol / Fable / Opus do not accept off: reject the configuration with
        // the real available levels instead of silently substituting an effort.
        for (provider, model_id, needle) in [
            ("openai", "gpt-6.2-sol", "cannot use thinking = \"off\""),
            (
                "anthropic",
                "claude-opus-5-5",
                "cannot use thinking = \"off\"",
            ),
            (
                "anthropic",
                "claude-fable-5-2",
                "cannot use thinking = \"off\"",
            ),
        ] {
            let toml = format!(
                "[providers.{provider}]\napi_key = \"k\"\n\n[models.\"{model_id}\"]\nprovider = \"{provider}\"\nthinking = \"off\"\n"
            );
            let error = resolve(&toml, &CapabilityCache::default())
                .expect_err("forced/unsupported off must be rejected");
            assert!(error.contains(needle), "{model_id}: {error}");
        }

        // Sonnet 5.5 accepts off via its between_tools mode and Haiku 5.5 via
        // disabled; their capability layer projects those distinct modes.
        let bundle = resolve(
            r#"
            [providers.anthropic]
            api_key = "k"

            [models."claude-sonnet-5-5"]
            provider = "anthropic"
            thinking = "off"

            [models."claude-haiku-5-5"]
            provider = "anthropic"
            thinking = "off"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let sonnet = model(&bundle, "anthropic", "claude-sonnet-5-5");
        assert_eq!(
            leveler_model::ThinkingCapabilities::of(true, &sonnet.reasoning)
                .request(ThinkingLevel::Off),
            leveler_model::ThinkingProjection::BetweenTools
        );
        let haiku = model(&bundle, "anthropic", "claude-haiku-5-5");
        assert_eq!(
            leveler_model::ThinkingCapabilities::of(true, &haiku.reasoning)
                .request(ThinkingLevel::Off),
            leveler_model::ThinkingProjection::Disabled
        );
    }

    #[test]
    fn anthropic_max_input_tokens_is_a_conservative_window_without_a_total() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "anthropic",
            "https://api.anthropic.com",
            ProtocolKind::AnthropicMessages,
            "claude-sonnet-4-5",
            Some("sk-test"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                max_input_tokens: Some(200_000),
                max_output_tokens: Some(64_000),
                vision: Some(true),
                reasoning: Some(true),
                thinking_types: Some(vec!["enabled".into(), "adaptive".into()]),
                ..Default::default()
            },
            10,
            100,
            "https://api.anthropic.com/v1/models".into(),
        );
        let bundle = resolve(
            r#"
            default_model = "anthropic/claude-sonnet-4-5"

            [providers.anthropic]
            base_url = "https://api.anthropic.com"
            api_key = "sk-test"
            "#,
            &cache,
        )
        .unwrap();
        let profile = model(&bundle, "anthropic", "claude-sonnet-4-5");
        assert_eq!(profile.limits.context_window, 200_000);
        assert_eq!(profile.limits.reliable_context, 150_000);
        assert_eq!(profile.limits.max_output_tokens, 64_000);
        let provenance = prov(&bundle, "anthropic", "claude-sonnet-4-5");
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::ProviderDiscovery
        );
        assert_eq!(provenance.max_input_tokens, Some(200_000));
        assert_eq!(
            provenance.source("max_input_tokens"),
            FieldSource::ProviderDiscovery
        );
    }

    #[test]
    fn context_window_and_max_input_tokens_do_not_double_deduct_the_output_limit() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "anthropic",
            "https://api.anthropic.com",
            ProtocolKind::AnthropicMessages,
            "claude-sonnet-4-5",
            Some("sk-test"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(1_000_000),
                max_input_tokens: Some(900_000),
                max_output_tokens: Some(64_000),
                ..Default::default()
            },
            10,
            100,
            "https://api.anthropic.com/v1/models".into(),
        );
        let bundle = resolve(
            r#"
            default_model = "anthropic/claude-sonnet-4-5"

            [providers.anthropic]
            base_url = "https://api.anthropic.com"
            api_key = "sk-test"
            "#,
            &cache,
        )
        .unwrap();
        let profile = model(&bundle, "anthropic", "claude-sonnet-4-5");
        // The total window stays the total; the separate input limit is
        // diagnostic metadata, never subtracted a second time.
        assert_eq!(profile.limits.context_window, 1_000_000);
        assert_eq!(profile.limits.max_output_tokens, 64_000);
        let provenance = prov(&bundle, "anthropic", "claude-sonnet-4-5");
        assert_eq!(provenance.max_input_tokens, Some(900_000));
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::ProviderDiscovery
        );
        // Per-request output budget is capped once by the estimated input and
        // safety margin, never by both max_input_tokens and max_output_tokens.
        let budget = leveler_model::effective_output_budget(
            1_000_000,
            500_000,
            64_000,
            leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
            leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS,
        )
        .unwrap();
        assert_eq!(budget, 64_000);
        let near_window = leveler_model::effective_output_budget(
            1_000_000,
            994_000,
            64_000,
            leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
            leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS,
        )
        .unwrap();
        assert_eq!(
            near_window, 1_904,
            "only input + safety margin leave room for output"
        );
    }

    #[test]
    fn a_retired_builtin_model_still_resolves_for_an_existing_configuration() {
        // Kimi Code docs retire k3/k3-256k on 2026-12-18; an existing config
        // naming k3 must keep resolving instead of silently switching models.
        let bundle = resolve(
            r#"
            default_model = "kimi/k3"

            [providers.kimi]
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let profile = model(&bundle, "kimi", "k3");
        assert_eq!(profile.id, "k3");
        assert_eq!(profile.model_id, "k3");
        assert!(profile.capabilities.reasoning);
        assert_eq!(profile.reasoning.style, ReasoningStyle::OpenAiEffort);
        assert!(profile.reasoning.forced);
        assert_eq!(profile.limits.context_window, 1_048_576);
    }

    #[test]
    fn capability_state_distinguishes_declared_false_from_unknown_policy() {
        let unknown_bundle = resolve(
            r#"
            default_model = "custom/mystery-1"

            [providers.custom]
            base_url = "https://example.com/v1"
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let profile = model(&unknown_bundle, "custom", "mystery-1");
        let provenance = prov(&unknown_bundle, "custom", "mystery-1");
        // Runtime policy enables tools, but the model capability is unknown.
        assert!(profile.capabilities.tool_calling);
        assert_eq!(
            provenance.capability_state("tool_calling", true),
            CapabilityState::Unknown
        );
        assert_eq!(
            provenance.capability_state("vision", profile.capabilities.vision),
            CapabilityState::Unknown
        );

        let declared_bundle = resolve(
            r#"
            [providers.custom]
            base_url = "https://example.com/v1"
            api_key = "sk-test"

            [models."mystery-1"]
            provider = "custom"
            tool_calling = false
            vision = true
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let profile = model(&declared_bundle, "custom", "mystery-1");
        let provenance = prov(&declared_bundle, "custom", "mystery-1");
        assert_eq!(
            provenance.capability_state("tool_calling", profile.capabilities.tool_calling),
            CapabilityState::Unsupported
        );
        assert_eq!(
            provenance.capability_state("vision", profile.capabilities.vision),
            CapabilityState::Supported
        );
    }

    #[test]
    fn user_override_conflicting_with_discovery_is_recorded_as_a_diagnostic() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new(
            "deepseek",
            "https://api.deepseek.com",
            ProtocolKind::OpenAiChat,
            "deepseek-flash",
            Some("sk-test"),
        );
        cache.record(
            &identity,
            DiscoveredCapabilities {
                vision: Some(false),
                context_window: Some(1_000_000),
                ..Default::default()
            },
            10,
            100,
            "https://api.deepseek.com/models".into(),
        );
        let bundle = resolve(
            r#"
            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            vision = true
            context_window = 1_000_000
            "#,
            &cache,
        )
        .unwrap();
        let provenance = prov(&bundle, "deepseek", "deepseek-flash");
        assert!(
            provenance
                .conflicts
                .iter()
                .any(|note| note.contains("vision") && note.contains("PROVIDER_DISCOVERY")),
            "{:?}",
            provenance.conflicts
        );
        assert!(
            !provenance
                .conflicts
                .iter()
                .any(|note| note.contains("context_window")),
            "an equal value is not a conflict: {:?}",
            provenance.conflicts
        );
        let profile = model(&bundle, "deepseek", "deepseek-flash");
        assert!(profile.capabilities.vision);
    }

    #[test]
    fn a_preset_upgrade_updates_unoverridden_fields_and_keeps_user_overrides() {
        let mut old_cfg = builtin_model_by_id("deepseek-flash").unwrap().clone();
        old_cfg.profile.limits.context_window = 524_288;
        old_cfg.profile.limits.reliable_context = 262_144;
        old_cfg.profile.capabilities.vision = false;
        let mut new_cfg = old_cfg.clone();
        new_cfg.profile.limits.context_window = 1_048_576;
        new_cfg.profile.limits.reliable_context = 786_432;
        new_cfg.profile.capabilities.vision = true;

        let providers = BTreeMap::new();
        let cache = CapabilityCache::default();
        let inherited_overlay = ModelOverlay {
            provider: "deepseek".into(),
            ..Default::default()
        };
        let (_, _) = resolve_one_with_builtin(
            "deepseek-flash",
            &inherited_overlay,
            None,
            &providers,
            &cache,
            None,
            Some(&old_cfg),
        )
        .unwrap();
        let (from_old, _) = resolve_one_with_builtin(
            "deepseek-flash",
            &inherited_overlay,
            None,
            &providers,
            &cache,
            None,
            Some(&old_cfg),
        )
        .unwrap();
        let (from_new, _) = resolve_one_with_builtin(
            "deepseek-flash",
            &inherited_overlay,
            None,
            &providers,
            &cache,
            None,
            Some(&new_cfg),
        )
        .unwrap();
        assert_eq!(from_old.limits.context_window, 524_288);
        assert!(!from_old.capabilities.vision);
        assert_eq!(from_new.limits.context_window, 1_048_576);
        assert!(from_new.capabilities.vision);
        assert_eq!(from_new.limits.reliable_context, 786_432);

        // A user override on context_window survives the preset upgrade; the
        // unoverridden vision field follows the new preset.
        let overridden_overlay = ModelOverlay {
            provider: "deepseek".into(),
            context_window: Some(600_000),
            ..Default::default()
        };
        let (after_upgrade, provenance) = resolve_one_with_builtin(
            "deepseek-flash",
            &overridden_overlay,
            None,
            &providers,
            &cache,
            None,
            Some(&new_cfg),
        )
        .unwrap();
        assert_eq!(after_upgrade.limits.context_window, 600_000);
        assert!(after_upgrade.capabilities.vision);
        assert_eq!(
            provenance.source("context_window"),
            FieldSource::UserOverride
        );
        assert_eq!(provenance.source("vision"), FieldSource::BuiltinPreset);
    }

    /// OpenAI's recommended route is the Responses protocol and its tool
    /// calling is unconditionally available there; an explicit Chat
    /// Completions override is evaluated by the protocol-scoped constraint,
    /// not by hoping the user did not notice.
    #[test]
    fn openai_routes_resolve_effective_tool_calling_conditions() {
        let bundle = resolve(
            r#"
            default_model = "openai/gpt-6.2-sol"

            [providers.openai]
            api_key = "k"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let sol = model(&bundle, "openai", "gpt-6.2-sol");
        assert_eq!(sol.protocol, ProtocolKind::OpenAiChat);
        let caps = sol.effective_route_capabilities();
        assert_eq!(
            caps.tool_calling,
            leveler_model::ToolCallingCondition::Never,
            "Responses is not implemented; Chat Completions cannot call tools for GPT-6.2 Sol"
        );
        assert!(!caps.forced_tool_choice);
        assert!(
            !prov(&bundle, "openai", "gpt-6.2-sol")
                .conflicts
                .iter()
                .any(|note| note.contains("tool_calling")),
            "a by-design route constraint on the shipped preset is not a user override conflict"
        );

        // An explicit protocol override is recorded as a conflict diagnostic.
        let bundle = resolve(
            r#"
            [providers.openai]
            api_key = "k"

            [models."gpt-6.2-sol"]
            provider = "openai"
            protocol = "openai_chat"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let chat_sol = model(&bundle, "openai", "gpt-6.2-sol");
        assert_eq!(chat_sol.protocol, ProtocolKind::OpenAiChat);
        assert_eq!(
            chat_sol.effective_route_capabilities().tool_calling,
            leveler_model::ToolCallingCondition::Never
        );
        assert!(
            prov(&bundle, "openai", "gpt-6.2-sol")
                .conflicts
                .iter()
                .any(|note| note.contains("tool_calling") && note.contains("cannot call tools")),
            "explicit protocol override conflict note must point at the route constraint"
        );

        // Explicitly forcing tool_calling=true on that route is a
        // configuration error, not a silently ignored field.
        let error = resolve(
            r#"
            [providers.openai]
            api_key = "k"

            [models."gpt-6.2-sol"]
            provider = "openai"
            protocol = "openai_chat"
            tool_calling = true
            "#,
            &CapabilityCache::default(),
        )
        .expect_err("a protocol-forbidden capability override must fail");
        assert!(error.contains("cannot call tools on protocol"), "{error}");

        // GPT-6 Luna on Chat Completions is conditional: tool calling works
        // only when reasoning is off.
        let bundle = resolve(
            r#"
            [providers.openai]
            api_key = "k"

            [models."gpt-6-luna"]
            provider = "openai"
            protocol = "openai_chat"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let luna = model(&bundle, "openai", "gpt-6-luna");
        let caps = luna.effective_route_capabilities();
        assert_eq!(
            caps.tool_calling,
            leveler_model::ToolCallingCondition::RequiresReasoningOff
        );
        assert!(!caps.tool_calling_available(false));
        assert!(caps.tool_calling_available(true));
        assert!(
            prov(&bundle, "openai", "gpt-6-luna")
                .conflicts
                .iter()
                .any(
                    |note| note.contains("requires") || note.contains("only when reasoning is off")
                )
        );
    }

    #[test]
    fn official_anthropic_presets_inherit_the_declared_prompt_cache_capabilities() {
        let bundle = resolve(
            r#"
            default_model = "anthropic/claude-sonnet-5-5"

            [providers.anthropic]
            api_key = "sk-test"
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let sonnet = model(&bundle, "anthropic", "claude-sonnet-5-5");
        assert_eq!(sonnet.compatibility.prompt_cache_control, Some(true));
        assert_eq!(sonnet.compatibility.mid_conversation_system, Some(true));
        let provenance = prov(&bundle, "anthropic", "claude-sonnet-5-5");
        assert_eq!(
            provenance.source("prompt_cache_control"),
            FieldSource::BuiltinPreset
        );
        assert_eq!(
            provenance.source("mid_conversation_system"),
            FieldSource::BuiltinPreset
        );

        // A custom endpoint inheriting an unpublished model family can opt out
        // explicitly; the override is recorded with user provenance.
        let overridden = resolve(
            r#"
            default_model = "anthropic/claude-sonnet-5-5"

            [providers.anthropic]
            api_key = "sk-test"

            [models."claude-sonnet-5-5"]
            mid_conversation_system = false
            prompt_cache_control = false
            "#,
            &CapabilityCache::default(),
        )
        .unwrap();
        let sonnet = model(&overridden, "anthropic", "claude-sonnet-5-5");
        assert_eq!(sonnet.compatibility.prompt_cache_control, Some(false));
        assert_eq!(sonnet.compatibility.mid_conversation_system, Some(false));
        let provenance = prov(&overridden, "anthropic", "claude-sonnet-5-5");
        assert_eq!(
            provenance.source("prompt_cache_control"),
            FieldSource::UserOverride
        );
        assert_eq!(
            provenance.source("mid_conversation_system"),
            FieldSource::UserOverride
        );
    }
}
