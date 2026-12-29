//! Model catalog loading.
//!
//! A model config file is a [`leveler_model::ModelProfile`] on disk. Model
//! policy tiers are retired; the `policy` key is kept only as a tombstone so a
//! leftover binding fails loudly instead of being silently ignored.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use leveler_model::{ModelProfile, ProtocolKind};

use leveler_provider::config::{ConfigError, ProviderConfig, Timeouts, expand_env_with};

/// Curated evidence behind a model preset. This records what is actually
/// known, by which source, and what remains unverified — it is never used as a
/// runtime capability claim on its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEvidence {
    /// Official documentation / API URLs used for this entry.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Last time the facts were checked (YYYY-MM-DD).
    #[serde(default)]
    pub verified_at: Option<String>,
    /// Provider-side model version, when published.
    #[serde(default)]
    pub model_version: Option<String>,
    /// `active`, `legacy`, `deprecated`, or `retired` (kept for existing configs).
    #[serde(default)]
    pub lifecycle: Option<String>,
    /// Exact RFC 3339 retirement instant announced by the provider, when one is
    /// published (for example Kimi K3's 2026-12-18T20:00:00+08:00 cutoff).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retires_at: Option<String>,
    /// Capability fields declared by an official source or a live model list.
    #[serde(default)]
    pub declared: Vec<String>,
    /// Capability behavior actually measured by CodeLeveler (with method/date).
    #[serde(default)]
    pub measured: Vec<String>,
    /// Capability fields that are NOT established and run on the conservative
    /// preset/default policy.
    #[serde(default)]
    pub unverified: Vec<String>,
    /// Key capability fields that are still provisional. The catalog integrity
    /// gate rejects a recommended model whose key fields are provisional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provisional_fields: Vec<String>,
}

impl ModelEvidence {
    /// Whether the provider has announced that this model is going away or is
    /// already gone. Such a model must never be recommended to a new user.
    pub fn is_unrecommendable(&self) -> bool {
        matches!(self.lifecycle.as_deref(), Some("deprecated" | "retired"))
    }

    /// Whether this evidence still marks key capability fields provisional.
    pub fn has_key_provisional_fields(&self) -> bool {
        !self.provisional_fields.is_empty()
            || self
                .unverified
                .iter()
                .any(|entry| entry.to_ascii_lowercase().contains("provisional"))
    }
}

/// On-disk model definition: the profile (plus a tombstone for the retired
/// `policy` binding — present only so old configs fail with a clear pointer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfigFile {
    #[serde(flatten)]
    pub profile: ModelProfile,
    /// Exact aliases a user or gateway may spell for this model. Empty for
    /// every profile that needs none; never used for fuzzy matching.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Maintainable evidence for the preset's facts: official sources, last
    /// verification date, declared/measured/unverified capabilities and
    /// lifecycle. Optional for hand-written configs; required for built-in
    /// presets by `catalog validate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<ModelEvidence>,
    /// RETIRED. Model→policy-tier bindings no longer exist; any value here is
    /// a hard config error (`load_model_config`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
}

fn load_yaml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
    let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    })?;
    serde_yaml::from_str(&raw).map_err(|source| ConfigError::Parse {
        path: path.display().to_string(),
        source,
    })
}

/// Load a model config file. A leftover `policy:` tier binding is a hard
/// error — the tiers are retired and silently ignoring the key would let a
/// user believe a binding is in effect.
pub fn load_model_config(path: &Path) -> Result<ModelConfigFile, ConfigError> {
    let cfg: ModelConfigFile = load_yaml(path)?;
    validate_model_config(cfg, &path.display().to_string())
}

fn validate_model_config(
    cfg: ModelConfigFile,
    source: &str,
) -> Result<ModelConfigFile, ConfigError> {
    if let Some(policy) = &cfg.policy {
        return Err(ConfigError::RetiredKey {
            path: source.to_string(),
            key: "policy".to_string(),
            reason: format!(
                "model policy tiers are retired, `policy: {policy}` has no effect — \
                 remove the key; execution configuration is resolved from model \
                 facts, role, task and safety constraints"
            ),
        });
    }
    if let Err(reason) = leveler_model::validate_reasoning_config(
        cfg.profile.capabilities.reasoning,
        &cfg.profile.reasoning,
    ) {
        return Err(ConfigError::InvalidReasoning {
            path: source.to_string(),
            reason,
        });
    }
    if let Err(reason) = leveler_model::validate_model_limits(&cfg.profile.limits) {
        return Err(ConfigError::InvalidLimits {
            path: source.to_string(),
            reason,
        });
    }
    Ok(cfg)
}

/// Embedded model preset sources. The shipped binary must resolve these with
/// no source checkout, no repository configs directory and no network; the packaging
/// test below fails if a file under `configs/models/` is not listed here.
const MODEL_SOURCES: &[(&str, &str)] = &[
    (
        "gpt-6.3-astra.yaml",
        include_str!("../assets/models/gpt-6.3-astra.yaml"),
    ),
    (
        "gpt-6.2-sol.yaml",
        include_str!("../assets/models/gpt-6.2-sol.yaml"),
    ),
    (
        "gpt-6.1-terra.yaml",
        include_str!("../assets/models/gpt-6.1-terra.yaml"),
    ),
    (
        "gpt-6-luna.yaml",
        include_str!("../assets/models/gpt-6-luna.yaml"),
    ),
    (
        "claude-fable-5-2.yaml",
        include_str!("../assets/models/claude-fable-5-2.yaml"),
    ),
    (
        "claude-opus-5-5.yaml",
        include_str!("../assets/models/claude-opus-5-5.yaml"),
    ),
    (
        "claude-sonnet-5-5.yaml",
        include_str!("../assets/models/claude-sonnet-5-5.yaml"),
    ),
    (
        "claude-haiku-5-5.yaml",
        include_str!("../assets/models/claude-haiku-5-5.yaml"),
    ),
    (
        "glm-5.4.yaml",
        include_str!("../assets/models/glm-5.4.yaml"),
    ),
    (
        "kimi-k3.1-pro.yaml",
        include_str!("../assets/models/kimi-k3.1-pro.yaml"),
    ),
    (
        "gpt-5.5.yaml",
        include_str!("../assets/models/gpt-5.5.yaml"),
    ),
    (
        "gpt-5.4.yaml",
        include_str!("../assets/models/gpt-5.4.yaml"),
    ),
    (
        "claude-sonnet-4-6.yaml",
        include_str!("../assets/models/claude-sonnet-4-6.yaml"),
    ),
    (
        "claude-sonnet-4-5.yaml",
        include_str!("../assets/models/claude-sonnet-4-5.yaml"),
    ),
    (
        "deepseek-flash.yaml",
        include_str!("../assets/models/deepseek-flash.yaml"),
    ),
    (
        "deepseek-v4-pro.yaml",
        include_str!("../assets/models/deepseek-v4-pro.yaml"),
    ),
    (
        "glm-5.3-flash.yaml",
        include_str!("../assets/models/glm-5.3-flash.yaml"),
    ),
    (
        "glm-5.3.yaml",
        include_str!("../assets/models/glm-5.3.yaml"),
    ),
    ("gpt-4o.yaml", include_str!("../assets/models/gpt-4o.yaml")),
    (
        "k3-256k.yaml",
        include_str!("../assets/models/k3-256k.yaml"),
    ),
    (
        "k3.1-pro-highspeed.yaml",
        include_str!("../assets/models/k3.1-pro-highspeed.yaml"),
    ),
    (
        "k3.1-pro.yaml",
        include_str!("../assets/models/k3.1-pro.yaml"),
    ),
    ("k3.yaml", include_str!("../assets/models/k3.yaml")),
    (
        "kimi-k2.7-code.yaml",
        include_str!("../assets/models/kimi-k2.7-code.yaml"),
    ),
    (
        "kimi-for-coding-highspeed.yaml",
        include_str!("../assets/models/kimi-for-coding-highspeed.yaml"),
    ),
    (
        "kimi-for-coding.yaml",
        include_str!("../assets/models/kimi-for-coding.yaml"),
    ),
];

/// Embedded provider preset sources. Same packaging rule as models.
const PROVIDER_SOURCES: &[(&str, &str)] = &[
    (
        "anthropic.yaml",
        include_str!("../assets/providers/anthropic.yaml"),
    ),
    (
        "bigmodel.yaml",
        include_str!("../assets/providers/bigmodel.yaml"),
    ),
    (
        "deepseek.yaml",
        include_str!("../assets/providers/deepseek.yaml"),
    ),
    ("kimi.yaml", include_str!("../assets/providers/kimi.yaml")),
    (
        "moonshot.yaml",
        include_str!("../assets/providers/moonshot.yaml"),
    ),
    (
        "openai.yaml",
        include_str!("../assets/providers/openai.yaml"),
    ),
];

/// Setup/label ordering for the first-party provider presets. Ids not listed
/// here still resolve; they simply sort after these.
pub const PROVIDER_PRESET_ORDER: &[&str] = &[
    "bigmodel",
    "deepseek",
    "moonshot",
    "kimi",
    "openai",
    "anthropic",
];

/// A built-in provider preset with its display/setup metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinProvider {
    pub config: ProviderConfig,
    pub label: String,
    pub console_url: String,
    pub suggested_model: String,
    pub suggested_context: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ProviderFile {
    id: String,
    protocol: ProtocolKind,
    base_url: String,
    #[serde(default)]
    api_key_env: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    timeouts: Timeouts,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    console_url: Option<String>,
    #[serde(default)]
    suggested_model: Option<String>,
    #[serde(default)]
    suggested_context: Option<u64>,
}

fn parse_provider_source(source: &str, raw: &str) -> Result<BuiltinProvider, ConfigError> {
    parse_provider_source_with_env(source, raw, |key| std::env::var(key).ok())
}

/// Parse one embedded provider preset with an injected environment lookup.
///
/// The repository/provider YAML contract explicitly supports `${VAR:-default}`
/// endpoint overrides (for example `DEEPSEEK_BASE_URL` for a corporate gateway
/// or proxy); embedded presets preserve that public configuration capability.
/// An explicit `base_url` in the user's config still outranks the environment.
fn parse_provider_source_with_env(
    source: &str,
    raw: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<BuiltinProvider, ConfigError> {
    let expanded = expand_env_with(raw, lookup)?;
    let file: ProviderFile =
        serde_yaml::from_str(&expanded).map_err(|source_error| ConfigError::Parse {
            path: source.to_string(),
            source: source_error,
        })?;
    let config = ProviderConfig {
        id: file.id.clone(),
        protocol: file.protocol,
        base_url: file.base_url,
        api_key_env: file.api_key_env,
        api_key: None,
        headers: file.headers,
        timeouts: file.timeouts,
    };
    Ok(BuiltinProvider {
        config,
        label: file.label.unwrap_or_else(|| file.id.clone()),
        console_url: file.console_url.unwrap_or_default(),
        suggested_model: file.suggested_model.unwrap_or_default(),
        suggested_context: file.suggested_context,
    })
}

fn builtin_provider_list() -> &'static [BuiltinProvider] {
    static CACHE: OnceLock<Vec<BuiltinProvider>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut providers: Vec<BuiltinProvider> = PROVIDER_SOURCES
            .iter()
            .map(|(source, raw)| {
                parse_provider_source(source, raw).unwrap_or_else(|error| {
                    panic!("embedded provider preset {source} is invalid: {error}")
                })
            })
            .collect();
        providers.sort_by_key(|provider| {
            PROVIDER_PRESET_ORDER
                .iter()
                .position(|id| *id == provider.config.id)
                .unwrap_or(usize::MAX)
        });
        providers
    })
}

/// Every provider preset compiled into the binary, in setup display order.
pub fn builtin_providers() -> &'static [BuiltinProvider] {
    builtin_provider_list()
}

/// The endpoint declared by an embedded provider preset before any
/// `${VAR:-default}` environment override is applied. Used to decide whether a
/// configured route really points at the vendor's official endpoint; an
/// ambient env override must not be mistaken for official evidence.
pub fn builtin_provider_official_endpoint(id: &str) -> Option<String> {
    let (source, raw) = PROVIDER_SOURCES
        .iter()
        .find(|(source, _)| source.strip_suffix(".yaml") == Some(id))?;
    parse_provider_source_with_env(source, raw, |_| None)
        .ok()
        .map(|provider| provider.config.base_url)
}

/// Look up an embedded provider preset by id.
pub fn builtin_provider(id: &str) -> Option<&'static BuiltinProvider> {
    builtin_provider_list()
        .iter()
        .find(|provider| provider.config.id == id)
}

fn builtin_model_list() -> &'static [ModelConfigFile] {
    static CACHE: OnceLock<Vec<ModelConfigFile>> = OnceLock::new();
    CACHE.get_or_init(|| {
        MODEL_SOURCES
            .iter()
            .map(|(source, raw)| {
                let cfg: ModelConfigFile = serde_yaml::from_str(raw)
                    .map_err(|source_error| ConfigError::Parse {
                        path: source.to_string(),
                        source: source_error,
                    })
                    .unwrap_or_else(|error| {
                        panic!("embedded model preset {source} is invalid: {error}")
                    });
                validate_model_config(cfg, source).unwrap_or_else(|error| {
                    panic!("embedded model preset {source} is invalid: {error}")
                })
            })
            .collect()
    })
}

/// Every model preset compiled into the binary.
pub fn builtin_models() -> &'static [ModelConfigFile] {
    builtin_model_list()
}

/// Return a model profile bundled into the binary for first-run configuration.
///
/// The embedded source is the same YAML loaded by repo-local configuration, so
/// `leveler login` cannot drift to a second copy of model facts.
pub fn builtin_model_profile(
    provider: &str,
    model_id: &str,
) -> Result<Option<ModelProfile>, ConfigError> {
    Ok(builtin_model_list()
        .iter()
        .find(|cfg| {
            cfg.profile.provider == provider
                && (cfg.profile.id == model_id
                    || cfg.profile.model_id == model_id
                    || cfg.aliases.iter().any(|alias| alias == model_id))
        })
        .map(|cfg| cfg.profile.clone()))
}

/// Find an embedded model profile by exact canonical id, wire id or declared
/// alias, regardless of provider.
///
/// Used when a user points a custom gateway at a known model id: the exact id
/// inherits the built-in facts unless the endpoint or the user overrides them.
/// Never does substring or family matching.
pub fn builtin_model_by_id(model_id: &str) -> Option<&'static ModelConfigFile> {
    let wanted = model_id.trim();
    if wanted.is_empty() {
        return None;
    }
    builtin_model_list().iter().find(|cfg| {
        cfg.profile.id == wanted
            || cfg.profile.model_id == wanted
            || cfg.aliases.iter().any(|alias| alias == wanted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_model::ProtocolKind;

    #[test]
    fn parses_model_file_without_policy_key() {
        let yaml = r#"
id: default
provider: deepseek
model_id: deepseek-chat
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 65536
  reliable_context: 32000
  max_output_tokens: 8192
  max_tool_schema_bytes: 32768
  max_parallel_tool_calls: 1
"#;
        let cfg: ModelConfigFile = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(cfg.profile.id, "default");
        assert_eq!(cfg.profile.provider, "deepseek");
        assert_eq!(cfg.profile.protocol, ProtocolKind::OpenAiChat);
        assert!(cfg.profile.capabilities.tool_calling);
        assert_eq!(cfg.policy, None);
    }

    /// A user can configure a native Claude model end-to-end just by naming the
    /// `anthropic_messages` protocol — the adapter is wired for it (registry
    /// `adapter_for`), so this parse must round-trip to the right ProtocolKind.
    #[test]
    fn parses_anthropic_messages_protocol() {
        let yaml = r#"
id: claude
provider: anthropic
model_id: claude-sonnet-5
protocol: anthropic_messages
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: true
  structured_output: true
  reasoning: true
  vision: true
limits:
  context_window: 200000
  reliable_context: 180000
  max_output_tokens: 8192
  max_tool_schema_bytes: 32768
  max_parallel_tool_calls: 4
"#;
        let cfg: ModelConfigFile = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(cfg.profile.provider, "anthropic");
        assert_eq!(cfg.profile.protocol, ProtocolKind::AnthropicMessages);
    }

    /// Model tiers are retired: a leftover `policy:` binding must fail loudly
    /// with a pointer to the migration doc, never be silently ignored.
    #[test]
    fn model_file_with_retired_policy_binding_errors_with_migration_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bound.yaml");
        std::fs::write(
            &path,
            r#"
id: bound
provider: deepseek
model_id: deepseek-chat
protocol: openai_chat
policy: weak
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 65536
  reliable_context: 32000
  max_output_tokens: 8192
  max_tool_schema_bytes: 32768
  max_parallel_tool_calls: 1
"#,
        )
        .unwrap();
        let err = load_model_config(&path).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("retired") || msg.contains("policy tiers"),
            "error must explain retirement: {msg}"
        );
        assert!(
            msg.contains("policy"),
            "error must name the retired key: {msg}"
        );
    }

    #[test]
    fn invalid_default_effort_is_a_load_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.yaml");
        std::fs::write(
            &path,
            r#"
id: bad
provider: deepseek
model_id: deepseek-v4-pro
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: true
  vision: false
reasoning:
  style: thinking_flag
  supported_efforts: [high, max]
  default_effort: medium
limits:
  context_window: 1000
  reliable_context: 800
  max_output_tokens: 100
  max_tool_schema_bytes: 1000
  max_parallel_tool_calls: 1
"#,
        )
        .unwrap();
        let err = load_model_config(&path).unwrap_err().to_string();
        assert!(err.contains("not in supported_efforts"), "{err}");
    }

    /// Built-in profiles are the product contract: a reasoning-capable model
    /// must declare a determinate CodeLeveler default (or explicitly have no
    /// effort knob). Forgetting either fails CI.
    #[test]
    fn builtin_reasoning_models_declare_supported_and_default() {
        use leveler_model::{ReasoningStyle, resolve_reasoning_effort};

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/models");
        let mut seen = 0usize;
        let mut reasoning = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("yaml") {
                continue;
            }
            let cfg =
                load_model_config(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            seen += 1;
            let profile = &cfg.profile;
            if !profile.capabilities.reasoning {
                continue;
            }
            reasoning += 1;
            match profile.reasoning.style {
                ReasoningStyle::None => {
                    assert!(
                        profile.reasoning.supported_efforts.is_empty()
                            && profile.reasoning.default_effort.is_none(),
                        "{}: style=none cannot invent an effort ({:?})",
                        profile.id,
                        profile.reasoning
                    );
                    let resolved = resolve_reasoning_effort(None, &profile.reasoning);
                    assert_eq!(
                        resolved.effective, None,
                        "{}: always-on models have no effective effort",
                        profile.id
                    );
                }
                ReasoningStyle::BudgetedThinking { budget_tokens }
                    if profile.reasoning.supported_efforts.is_empty()
                        && profile.reasoning.default_effort.is_none() =>
                {
                    // A fixed thinking budget has no effort knob (the model-level
                    // validator accepts this shape explicitly).
                    assert!(
                        budget_tokens >= 1024,
                        "{}: budgeted thinking needs at least 1024 tokens",
                        profile.id
                    );
                    let resolved = resolve_reasoning_effort(None, &profile.reasoning);
                    assert_eq!(resolved.effective, None, "{}", profile.id);
                }
                ReasoningStyle::OpenAiEffort
                | ReasoningStyle::ThinkingFlag
                | ReasoningStyle::AdaptiveThinking
                | ReasoningStyle::BudgetedThinking { .. } => {
                    assert!(
                        !profile.reasoning.supported_efforts.is_empty(),
                        "{}: reasoning model must declare supported_efforts",
                        profile.id
                    );
                    let default = profile.reasoning.default_effort.unwrap_or_else(|| {
                        panic!(
                            "{}: reasoning model must declare default_effort",
                            profile.id
                        )
                    });
                    assert!(
                        profile.reasoning.supported_efforts.contains(&default),
                        "{}: default {:?} not in {:?}",
                        profile.id,
                        default,
                        profile.reasoning.supported_efforts
                    );
                    let resolved = resolve_reasoning_effort(None, &profile.reasoning);
                    assert_eq!(
                        resolved.effective,
                        Some(default),
                        "{}: default must resolve to itself",
                        profile.id
                    );
                }
            }
        }
        assert!(seen > 0, "expected yaml files in {}", dir.display());
        assert!(
            reasoning > 0,
            "expected at least one reasoning-capable builtin"
        );
    }

    #[test]
    fn builtin_glm_profiles_match_the_published_contract() {
        use leveler_model::{ReasoningEffort, ReasoningStyle};

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/models");
        for (file, expects_vision) in [
            ("glm-5.3.yaml", false),
            ("glm-5.3-flash.yaml", true),
            ("glm-5.4.yaml", true),
        ] {
            let profile = load_model_config(&dir.join(file)).unwrap().profile;
            assert_eq!(profile.provider, "bigmodel");
            assert_eq!(profile.protocol, ProtocolKind::OpenAiChat);
            assert_eq!(profile.limits.context_window, 1_000_000);
            assert_eq!(profile.limits.max_output_tokens, 131_072);
            assert_eq!(profile.capabilities.vision, expects_vision);
            assert_eq!(profile.reasoning.style, ReasoningStyle::ThinkingFlag);
            assert_eq!(
                profile.reasoning.supported_efforts,
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::High,
                    ReasoningEffort::Max
                ]
            );
            assert_eq!(profile.reasoning.default_effort, Some(ReasoningEffort::Max));
            // GLM's interleaved thinking with tools requires the thinking
            // blocks to be preserved and returned with the tool results, and
            // the Coding Plan endpoint has preserved thinking on by default.
            // The contract is resolved from GLM's OWN facts — not inherited
            // from DeepSeek — and this is the GLM regression gate: the bundled
            // route declares preserved thinking, so every request owes the
            // retained chain back, not just a tool-bearing one, and GLM's empty
            // turn omits the key (no measured requirement, unlike DeepSeek).
            let replay = leveler_model::ReasoningReplayContract::for_route(&profile);
            assert_eq!(replay.arm_name(), "always", "{file}");
            assert!(replay.replays_captured(true), "{file}");
            assert!(
                replay.replays_captured(false),
                "{file}: preserved thinking is not a tool-loop detail"
            );
            assert_eq!(replay.missing, leveler_model::MissingReasoningReplay::Omit);
        }
    }

    /// The bundled YAML states model facts; the wire-family table states the
    /// protocol requirement. A shipped profile must resolve the family's
    /// contract WITHOUT repeating it in configuration (one fact, one source),
    /// and its declaration must never weaken a hard family rule.
    #[test]
    fn bundled_profiles_agree_with_the_wire_family_requirement() {
        for (provider, model) in [
            ("deepseek", "deepseek-flash"),
            ("deepseek", "deepseek-v4-pro"),
            ("bigmodel", "glm-5.3"),
            ("bigmodel", "glm-5.3-flash"),
            ("bigmodel", "glm-5.4"),
        ] {
            let profile = builtin_model_profile(provider, model)
                .unwrap()
                .unwrap_or_else(|| panic!("{provider}/{model} must be embedded"));
            leveler_model::ReasoningReplayContract::check_route(&profile)
                .unwrap_or_else(|conflict| panic!("{model}: {conflict}"));
            let declared = leveler_model::ReasoningReplayContract::resolve(
                profile.protocol,
                &profile.compatibility,
            );
            assert_eq!(
                declared,
                leveler_model::ReasoningReplayContract::NONE,
                "{model}: the bundled profile must not repeat the family requirement"
            );
            let family = leveler_model::required_reasoning_replay_for(&profile)
                .unwrap_or_else(|| panic!("{model}: a reasoning family requirement exists"));
            let resolved = leveler_model::ReasoningReplayContract::for_route(&profile);
            assert_eq!(resolved.scope, family.scope, "{model}");
            assert_eq!(resolved.missing, family.missing, "{model}");
            assert_eq!(
                resolved.integrity,
                leveler_model::ReasoningIntegrity::RetainedExact
            );
            assert!(
                resolved.replays_captured(true),
                "{model}: a tool-bearing request replays"
            );
            // Whether a tool-free request replays is the SCOPE's answer, not a
            // separate decision: `always` (GLM's declared preserved mode) does,
            // DeepSeek's tools-keyed rule does not.
            assert_eq!(
                resolved.replays_captured(false),
                family.scope == leveler_model::ReasoningReplayScope::Always,
                "{model}: a tool-free request follows the resolved scope"
            );
        }
    }

    /// The Kimi catalog is K2.7-and-later only. Every shipped Kimi route must
    /// resolve the unconditional-preservation rule, declare no
    /// preserved-thinking field (none exists for these models), and never
    /// declare a thinking-flag style that would send a `thinking` object its
    /// endpoint does not take.
    #[test]
    fn bundled_kimi_profiles_follow_the_k27_and_k3_protocol() {
        use leveler_model::{MissingReasoningReplay, ReasoningReplayScope, ReasoningStyle};

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/models");
        let mut seen = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("yaml") {
                continue;
            }
            let file = path.file_name().unwrap().to_string_lossy().to_string();
            let profile = load_model_config(&path).unwrap().profile;
            if profile.provider != "kimi" {
                continue;
            }
            seen += 1;
            leveler_model::ReasoningReplayContract::check_route(&profile)
                .unwrap_or_else(|conflict| panic!("{file}: {conflict}"));
            let replay = leveler_model::ReasoningReplayContract::for_route(&profile);
            assert_eq!(
                replay.scope,
                ReasoningReplayScope::Always,
                "{file}: thinking and preservation are unconditional"
            );
            assert_eq!(
                replay.missing,
                MissingReasoningReplay::EmptyString,
                "{file}"
            );
            assert!(replay.replays_captured(false), "{file}");
            assert_eq!(
                profile.reasoning.preserved_thinking, None,
                "{file}: this family has no request field for the mode"
            );
            assert_eq!(
                leveler_model::preserved_thinking_wire(profile.protocol, &profile.model_id),
                leveler_model::PreservedThinkingWire::None,
                "{file}"
            );
            assert_ne!(
                profile.reasoning.style,
                ReasoningStyle::ThinkingFlag,
                "{file}: a thinking flag would send a field this endpoint does not take"
            );
        }
        // k3, k3-256k, k3.1-pro, k3.1-pro-highspeed, kimi-for-coding,
        // kimi-for-coding-highspeed.
        assert!(
            seen >= 6,
            "the Kimi catalog must ship the K2.7+/K2.8/K3/K3.1 routes (saw {seen})"
        );
    }

    #[test]
    fn builtin_deepseek_profiles_match_the_published_contract() {
        use leveler_model::{ReasoningEffort, ReasoningStyle};

        let flash = builtin_model_profile("deepseek", "deepseek-flash")
            .unwrap()
            .expect("deepseek-flash must be embedded for login");
        assert_eq!(flash.model_id, "deepseek-flash");
        assert!(flash.capabilities.vision);
        assert!(flash.capabilities.parallel_tool_calls);
        assert_eq!(flash.limits.context_window, 1_048_576);
        assert_eq!(flash.limits.max_output_tokens, 393_216);
        assert_eq!(flash.reasoning.style, ReasoningStyle::ThinkingFlag);
        assert_eq!(
            flash.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        assert_eq!(flash.reasoning.default_effort, Some(ReasoningEffort::Max));
        assert!(flash.compatibility.supports_temperature);
        assert_eq!(flash.limits.max_parallel_tool_calls, 0);
        assert!(!flash.compatibility.thinking_supports_forced_tool_choice);
        // The shipped route's RESOLVED replay contract: the wire behaviour is a
        // fact about the route, not something the encoder decides per message,
        // and the bundled profile does not restate it.
        let replay = leveler_model::ReasoningReplayContract::for_route(&flash);
        assert_eq!(replay.arm_name(), "when_tools+empty");
        assert!(replay.replays_captured(true));
        assert!(!replay.replays_captured(false));
        assert!(replay.requires_empty_key(true));
        assert!(
            flash.pricing.is_none(),
            "dynamic peak/off-peak pricing must not be guessed"
        );

        let pro = builtin_model_profile("deepseek", "deepseek-v4-pro")
            .unwrap()
            .expect("deepseek-v4-pro must stay embedded for login compatibility");
        assert_eq!(pro.model_id, "deepseek-v4-pro");
        assert!(!pro.capabilities.vision);
        assert!(pro.capabilities.parallel_tool_calls);
        assert_eq!(pro.limits.context_window, 1_048_576);
        assert_eq!(pro.limits.max_output_tokens, 393_216);
        assert_eq!(pro.reasoning.style, ReasoningStyle::ThinkingFlag);
        assert_eq!(
            pro.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        assert_eq!(pro.reasoning.default_effort, Some(ReasoningEffort::Max));
        assert_eq!(
            pro.reasoning.provider_default_effort.map(|e| e.as_wire()),
            Some("high"),
            "official docs: thinking default enabled, effort high"
        );
        assert!(!pro.compatibility.thinking_supports_forced_tool_choice);
        let pro_replay = leveler_model::ReasoningReplayContract::for_route(&pro);
        assert_eq!(pro_replay.arm_name(), "when_tools+empty");
        assert!(pro_replay.replays_captured(true));
        assert!(!pro_replay.replays_captured(false));
        assert!(pro_replay.requires_empty_key(true));
        assert!(
            pro.pricing.is_none(),
            "dynamic peak/off-peak pricing must not be guessed"
        );
        assert!(pro.compatibility.supports_temperature);
        assert_eq!(pro.limits.max_parallel_tool_calls, 0);
    }

    #[test]
    fn embedded_preset_honors_documented_endpoint_env_override() {
        let (_, raw) = PROVIDER_SOURCES
            .iter()
            .find(|(name, _)| *name == "deepseek.yaml")
            .unwrap();
        let defaulted = parse_provider_source_with_env("deepseek.yaml", raw, |_| None).unwrap();
        assert_eq!(defaulted.config.base_url, "https://api.deepseek.com");
        let overridden = parse_provider_source_with_env("deepseek.yaml", raw, |key| {
            (key == "DEEPSEEK_BASE_URL").then(|| "https://gateway.corp.example/v1".to_string())
        })
        .unwrap();
        assert_eq!(
            overridden.config.base_url,
            "https://gateway.corp.example/v1"
        );
    }

    #[test]
    fn deepseek_snapshot_aliases_resolve_exactly_to_flash() {
        for alias in [
            "deepseek-v4.1-flash-1214",
            "deepseek-v4.1-flash-1017",
            "deepseek-v4-flash",
            "deepseek-v4-flash-vision-exp",
        ] {
            assert_eq!(
                builtin_model_profile("deepseek", alias)
                    .unwrap()
                    .expect("alias must resolve")
                    .id,
                "deepseek-flash",
                "{alias}"
            );
            assert_eq!(
                builtin_model_by_id(alias).unwrap().profile.id,
                "deepseek-flash"
            );
        }
        assert!(
            builtin_model_by_id("deepseek-flash-lite").is_none(),
            "no fuzzy matching"
        );
    }

    #[test]
    fn builtin_reliable_context_is_a_nominal_unmeasured_bound() {
        for cfg in builtin_models() {
            assert!(
                cfg.profile.context_quality.is_none(),
                "{}: no builtin preset has a measured context-quality claim",
                cfg.profile.id
            );
            assert!(
                cfg.profile.limits.reliable_context < cfg.profile.limits.context_window,
                "{}: reliable must stay below the declared window",
                cfg.profile.id
            );
        }
    }

    /// Packaging gate: every YAML under `configs/models/` must be compiled into
    /// the binary. A preset that only lives in the source tree would work in a
    /// dev checkout and silently disappear from an installed binary.
    #[test]
    fn every_repo_model_preset_is_embedded_in_the_binary() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/models");
        let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension().and_then(|e| e.to_str()) == Some("yaml"))
                    .then(|| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                    })
                    .flatten()
            })
            .collect();
        on_disk.sort();
        let mut embedded: Vec<String> = MODEL_SOURCES
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect();
        embedded.sort();
        assert_eq!(
            on_disk, embedded,
            "canonical catalog assets/models must be embedded exactly once: add new YAML files to MODEL_SOURCES"
        );
        // And the embedded set must parse and validate without the filesystem.
        for cfg in builtin_models() {
            leveler_model::validate_reasoning_config(
                cfg.profile.capabilities.reasoning,
                &cfg.profile.reasoning,
            )
            .unwrap_or_else(|error| panic!("{}: {error}", cfg.profile.id));
            leveler_model::validate_model_limits(&cfg.profile.limits)
                .unwrap_or_else(|error| panic!("{}: {error}", cfg.profile.id));
        }
    }

    /// Same packaging gate for provider presets.
    #[test]
    fn every_repo_provider_preset_is_embedded_in_the_binary() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/providers");
        let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension().and_then(|e| e.to_str()) == Some("yaml"))
                    .then(|| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                    })
                    .flatten()
            })
            .collect();
        on_disk.sort();
        let mut embedded: Vec<String> = PROVIDER_SOURCES
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect();
        embedded.sort();
        assert_eq!(
            on_disk, embedded,
            "canonical catalog assets/providers must be embedded exactly once: add new YAML files to PROVIDER_SOURCES"
        );
        for provider in builtin_providers() {
            assert!(
                provider.config.base_url.starts_with("https://"),
                "{}: endpoint must be https",
                provider.config.id
            );
            assert!(
                provider.config.api_key.is_none(),
                "{}: a built-in preset must never contain a key",
                provider.config.id
            );
            assert!(
                !provider.suggested_model.is_empty(),
                "{}: a preset must recommend a model",
                provider.config.id
            );
        }
    }
    #[test]
    fn bundled_openai_presets_match_official_limits_effort_and_off_modes() {
        use leveler_model::{
            ProviderDefaultEffort, ReasoningEffort, ReasoningStyle, ThinkingCapabilities,
            ThinkingLevel, ThinkingOffMode, ThinkingProjection,
        };

        let sol = builtin_model_profile("openai", "gpt-6.2-sol")
            .unwrap()
            .expect("gpt-6.2-sol must be embedded as the OpenAI recommendation");
        assert_eq!(sol.model_id, "gpt-6.2-sol");
        assert_eq!(sol.limits.context_window, 1_050_000);
        assert_eq!(sol.limits.max_input_tokens, Some(922_000));
        assert_eq!(sol.limits.max_output_tokens, 128_000);
        assert_eq!(sol.limits.reliable_context, 750_000);
        assert_ne!(
            Some(sol.limits.reliable_context),
            sol.limits.max_input_tokens,
            "reliable_context is a product budget, not the official max input"
        );
        assert!(sol.capabilities.reasoning);
        assert!(sol.capabilities.vision);
        assert!(
            sol.capabilities.tool_calling,
            "the model supports tool calling; the restriction is protocol-scoped"
        );
        assert_eq!(sol.protocol, ProtocolKind::OpenAiChat);
        assert_eq!(
            sol.effective_route_capabilities().tool_calling,
            leveler_model::ToolCallingCondition::Never,
            "6.2 migration guide: Chat Completions tool calling requires the Responses API, which is not implemented in this build"
        );
        assert_eq!(sol.reasoning.style, ReasoningStyle::OpenAiEffort);
        assert_eq!(
            sol.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max
            ]
        );
        assert_eq!(sol.reasoning.default_effort, Some(ReasoningEffort::Medium));
        assert_eq!(sol.reasoning.provider_default_effort, None);
        assert_eq!(sol.reasoning.thinking_off, None);
        assert!(!sol.reasoning.forced);
        assert!(!sol.compatibility.supports_temperature);
        assert!(sol.compatibility.supports_forced_tool_choice);
        let caps = ThinkingCapabilities::of(true, &sol.reasoning);
        assert!(
            !caps.accepts(ThinkingLevel::Off),
            "GPT-6.2 Sol rejects reasoning effort none"
        );
        assert!(!caps.levels().contains(&ThinkingLevel::Off));

        let astra = builtin_model_profile("openai", "gpt-6.3-astra")
            .unwrap()
            .expect("gpt-6.3-astra must be embedded");
        assert_eq!(astra.limits.context_window, 1_050_000);
        assert_eq!(astra.limits.max_input_tokens, Some(922_000));
        assert_eq!(astra.limits.max_output_tokens, 128_000);
        assert_eq!(astra.reasoning.thinking_off, None);
        assert_eq!(astra.reasoning.provider_default_effort, None);
        assert!(
            !ThinkingCapabilities::of(true, &astra.reasoning).accepts(ThinkingLevel::Off),
            "GPT-6.3 Astra lists only low..max, no none"
        );

        for id in ["gpt-6.1-terra", "gpt-6-luna"] {
            let profile = builtin_model_profile("openai", id)
                .unwrap()
                .unwrap_or_else(|| panic!("{id} must be embedded"));
            assert_eq!(profile.limits.context_window, 1_050_000, "{id}");
            assert_eq!(profile.limits.max_input_tokens, Some(922_000), "{id}");
            assert_eq!(profile.limits.max_output_tokens, 128_000, "{id}");
            assert_eq!(profile.reasoning.style, ReasoningStyle::OpenAiEffort);
            assert_eq!(
                profile.reasoning.provider_default_effort,
                Some(ProviderDefaultEffort::Medium),
                "{id}"
            );
            assert_eq!(
                profile.reasoning.default_effort,
                Some(ReasoningEffort::Medium),
                "{id}"
            );
            assert_eq!(
                profile.reasoning.thinking_off,
                Some(ThinkingOffMode::EffortNone),
                "{id}"
            );
            let caps = ThinkingCapabilities::of(true, &profile.reasoning);
            assert!(caps.accepts(ThinkingLevel::Off), "{id}: none is supported");
            assert!(caps.levels().contains(&ThinkingLevel::Off), "{id}");
            assert_eq!(
                caps.project(ThinkingLevel::Off),
                Some(ThinkingProjection::Disabled),
                "{id}"
            );
        }

        let gpt55 = builtin_model_profile("openai", "gpt-5.5").unwrap().unwrap();
        assert_eq!(gpt55.limits.context_window, 1_050_000);
        assert_eq!(gpt55.limits.max_input_tokens, None);
        assert_eq!(gpt55.limits.max_output_tokens, 128_000);
        assert_eq!(
            gpt55.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh
            ]
        );
        assert_eq!(
            gpt55.reasoning.provider_default_effort,
            Some(ProviderDefaultEffort::Medium)
        );
        assert_eq!(
            gpt55.reasoning.default_effort,
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            gpt55.reasoning.thinking_off,
            Some(ThinkingOffMode::EffortNone)
        );
        assert!(gpt55.capabilities.tool_calling);

        let gpt54 = builtin_model_profile("openai", "gpt-5.4").unwrap().unwrap();
        assert_eq!(gpt54.limits.context_window, 1_050_000);
        assert_eq!(gpt54.limits.max_output_tokens, 128_000);
        assert_eq!(
            gpt54.reasoning.provider_default_effort,
            Some(ProviderDefaultEffort::None),
            "official page: none (default)"
        );
        assert_eq!(gpt54.reasoning.default_effort, Some(ReasoningEffort::High));
        assert_eq!(
            gpt54.reasoning.thinking_off,
            Some(ThinkingOffMode::EffortNone)
        );
        assert!(ThinkingCapabilities::of(true, &gpt54.reasoning).accepts(ThinkingLevel::Off));
        assert!(gpt54.capabilities.tool_calling);

        let legacy = builtin_model_profile("openai", "gpt-4o").unwrap().unwrap();
        assert!(!legacy.capabilities.reasoning);
    }

    #[test]
    fn bundled_anthropic_presets_match_official_thinking_and_tool_choice_matrix() {
        use leveler_model::{
            ProviderDefaultEffort, ReasoningEffort, ReasoningStyle, ThinkingCapabilities,
            ThinkingLevel, ThinkingOffMode, ThinkingProjection,
        };

        let sonnet = builtin_model_profile("anthropic", "claude-sonnet-5-5")
            .unwrap()
            .expect("claude-sonnet-5-5 must be embedded as the Anthropic recommendation");
        assert_eq!(sonnet.model_id, "claude-sonnet-5-5");
        assert_eq!(sonnet.reasoning.style, ReasoningStyle::AdaptiveThinking);
        assert_eq!(sonnet.limits.context_window, 1_000_000);
        assert_eq!(sonnet.limits.max_output_tokens, 128_000);
        assert_eq!(sonnet.reasoning.default_effort, Some(ReasoningEffort::High));
        assert_eq!(
            sonnet.reasoning.provider_default_effort,
            Some(ProviderDefaultEffort::High)
        );
        assert_eq!(
            sonnet.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max
            ]
        );
        assert_eq!(
            sonnet.reasoning.thinking_off,
            Some(ThinkingOffMode::BetweenTools)
        );
        assert!(!sonnet.reasoning.forced);
        assert!(
            sonnet.capabilities.tool_calling && !sonnet.compatibility.supports_forced_tool_choice,
            "tool calling works while forced tool_choice returns 400"
        );
        assert!(!sonnet.compatibility.supports_temperature);
        let caps = ThinkingCapabilities::of(true, &sonnet.reasoning);
        assert!(caps.accepts(ThinkingLevel::Off));
        assert_eq!(
            caps.project(ThinkingLevel::Off),
            Some(ThinkingProjection::BetweenTools),
            "Sonnet 5.5 lowest thinking mode is between_tools, not disabled"
        );

        for (id, default) in [
            ("claude-fable-5-2", ReasoningEffort::High),
            ("claude-opus-5-5", ReasoningEffort::Medium),
        ] {
            let profile = builtin_model_profile("anthropic", id).unwrap().unwrap();
            assert_eq!(profile.limits.context_window, 1_000_000, "{id}");
            assert_eq!(profile.limits.max_output_tokens, 128_000, "{id}");
            assert_eq!(
                profile.reasoning.style,
                ReasoningStyle::AdaptiveThinking,
                "{id}"
            );
            assert_eq!(profile.reasoning.default_effort, Some(default), "{id}");
            assert_eq!(
                profile
                    .reasoning
                    .provider_default_effort
                    .map(|e| e.as_wire()),
                Some(default.as_wire()),
                "{id}"
            );
            assert!(
                profile.reasoning.forced,
                "{id}: adaptive thinking always on"
            );
            assert_eq!(profile.reasoning.thinking_off, None, "{id}");
            let caps = ThinkingCapabilities::of(true, &profile.reasoning);
            assert!(!caps.accepts(ThinkingLevel::Off), "{id}");
            assert!(!caps.levels().contains(&ThinkingLevel::Off), "{id}");
            assert!(
                profile.capabilities.tool_calling
                    && !profile.compatibility.supports_forced_tool_choice,
                "{id}: tool calling true and forced tool_choice false coexist"
            );
            assert!(!profile.compatibility.supports_temperature, "{id}");
        }

        let haiku = builtin_model_profile("anthropic", "claude-haiku-5-5")
            .unwrap()
            .unwrap();
        assert_eq!(haiku.limits.context_window, 1_000_000);
        assert_eq!(haiku.limits.max_output_tokens, 128_000);
        assert_eq!(
            haiku.reasoning.default_effort,
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            haiku.reasoning.provider_default_effort,
            Some(ProviderDefaultEffort::Medium)
        );
        assert_eq!(
            haiku.reasoning.thinking_off,
            Some(ThinkingOffMode::Disabled)
        );
        assert!(haiku.compatibility.supports_forced_tool_choice);
        let caps = ThinkingCapabilities::of(true, &haiku.reasoning);
        assert!(caps.accepts(ThinkingLevel::Off));
        assert_eq!(
            caps.project(ThinkingLevel::Off),
            Some(ThinkingProjection::Disabled)
        );

        let sonnet_4_6 = builtin_model_profile("anthropic", "claude-sonnet-4-6")
            .unwrap()
            .unwrap();
        assert!(
            sonnet_4_6.capabilities.reasoning,
            "official announcement states adaptive and extended thinking support"
        );
        assert_eq!(sonnet_4_6.reasoning.style, ReasoningStyle::AdaptiveThinking);
        assert_eq!(sonnet_4_6.limits.context_window, 1_000_000);
        assert_eq!(sonnet_4_6.limits.max_output_tokens, 128_000);
        assert_eq!(
            sonnet_4_6.reasoning.default_effort,
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            sonnet_4_6.reasoning.thinking_off,
            Some(ThinkingOffMode::Disabled)
        );
        assert_eq!(
            sonnet_4_6.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        assert!(sonnet_4_6.compatibility.supports_forced_tool_choice);
        assert_eq!(
            profile_evidence("anthropic", "claude-sonnet-4-6")
                .lifecycle
                .as_deref(),
            Some("legacy")
        );

        let sonnet_4_5 = builtin_model_profile("anthropic", "claude-sonnet-4-5")
            .unwrap()
            .unwrap();
        assert!(sonnet_4_5.capabilities.reasoning);
        assert!(matches!(
            sonnet_4_5.reasoning.style,
            ReasoningStyle::BudgetedThinking { .. }
        ));
        assert_eq!(
            profile_evidence("anthropic", "claude-sonnet-4-5")
                .lifecycle
                .as_deref(),
            Some("retired"),
            "official deprecations page lists claude-sonnet-4-5-20250929 as Retired"
        );
    }

    #[test]
    fn bundled_bigmodel_recommends_glm_5_4_with_the_documented_contract() {
        use leveler_model::{ReasoningEffort, ReasoningStyle};

        let profile = builtin_model_profile("bigmodel", "glm-5.4")
            .unwrap()
            .expect("glm-5.4 must be embedded");
        assert_eq!(profile.provider, "bigmodel");
        assert_eq!(profile.limits.context_window, 1_000_000);
        assert_eq!(profile.limits.max_output_tokens, 131_072);
        assert!(profile.capabilities.vision);
        assert!(profile.reasoning.forced);
        assert_eq!(profile.reasoning.style, ReasoningStyle::ThinkingFlag);
        assert_eq!(profile.reasoning.default_effort, Some(ReasoningEffort::Max));
        assert_eq!(profile.reasoning.preserved_thinking, Some(true));
        let replay = leveler_model::ReasoningReplayContract::for_route(&profile);
        assert_eq!(replay.scope, leveler_model::ReasoningReplayScope::Always);
        assert_eq!(replay.missing, leveler_model::MissingReasoningReplay::Omit);
        let evidence = profile_evidence("bigmodel", "glm-5.4");
        assert_eq!(evidence.lifecycle.as_deref(), Some("active"));
        assert!(!evidence.is_unrecommendable());
    }

    fn profile_evidence(provider: &str, id: &str) -> ModelEvidence {
        builtin_models()
            .iter()
            .find(|cfg| cfg.profile.provider == provider && cfg.profile.id == id)
            .and_then(|cfg| cfg.evidence.clone())
            .unwrap_or_else(|| panic!("{provider}/{id} evidence missing"))
    }

    #[test]
    fn bundled_kimi_catalog_marks_retired_models_and_forced_thinking() {
        for id in ["k3", "k3-256k"] {
            let evidence = profile_evidence("kimi", id);
            assert_eq!(evidence.lifecycle.as_deref(), Some("retired"), "{id}");
            assert_eq!(
                evidence.retires_at.as_deref(),
                Some("2026-12-18T20:00:00+08:00"),
                "{id} must carry the exact Kimi Code retirement instant"
            );
            assert!(evidence.is_unrecommendable(), "{id}");
        }
        for id in [
            "k3.1-pro",
            "k3.1-pro-highspeed",
            "k3",
            "k3-256k",
            "kimi-for-coding",
        ] {
            let profile = builtin_model_profile("kimi", id).unwrap().unwrap();
            assert!(
                profile.reasoning.forced,
                "{id}: thinking cannot be disabled"
            );
        }
        let recommended = builtin_model_profile("kimi", "k3.1-pro").unwrap().unwrap();
        assert_eq!(recommended.model_id, "k3.1-pro");
        let highspeed = builtin_model_profile("kimi", "kimi-for-coding-highspeed")
            .unwrap()
            .unwrap();
        assert_eq!(
            highspeed.reasoning.style,
            leveler_model::ReasoningStyle::None
        );
        assert!(highspeed.reasoning.supported_efforts.is_empty());
        assert!(highspeed.capabilities.reasoning);
    }

    #[test]
    fn bundled_moonshot_recommends_current_model_and_keeps_deprecated_k27() {
        let recommended = builtin_model_profile("moonshot", "kimi-k3.1-pro")
            .unwrap()
            .expect("kimi-k3.1-pro must be embedded for the Moonshot preset");
        assert_eq!(recommended.limits.context_window, 1_048_576);
        assert_eq!(recommended.limits.max_output_tokens, 131_072);
        assert!(recommended.reasoning.forced);
        assert_eq!(
            recommended.reasoning.default_effort,
            Some(leveler_model::ReasoningEffort::Max)
        );
        let old = profile_evidence("moonshot", "kimi-k2.7-code");
        assert_eq!(old.lifecycle.as_deref(), Some("deprecated"));
        assert!(old.is_unrecommendable());
    }
}
