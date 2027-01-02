//! Model profile — *what a model can do* (spec §16). Loaded from config; never
//! hard-coded in business logic.

use serde::{Deserialize, Serialize};

/// The wire protocol a model speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ProtocolKind {
    #[serde(rename = "openai_chat")]
    OpenAiChat,
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
    #[serde(rename = "gemini_generate_content")]
    GeminiGenerateContent,
}

/// Capability flags describing what the model supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub streaming: bool,
    pub tool_calling: bool,
    pub parallel_tool_calls: bool,
    pub structured_output: bool,
    pub reasoning: bool,
    pub vision: bool,
}

/// Where a model's numeric context limits came from.
///
/// `Declared` means the profile/config stated both numbers. The default
/// variants record that the harness filled a missing value from its own
/// conservative assumption — a fact the model registry and the compaction
/// ledger must be able to report without pretending it was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ContextLimitSource {
    /// Both `context_window` and `reliable_context` were declared.
    #[default]
    Declared,
    /// `context_window` was omitted and filled with the loader default;
    /// `reliable_context` was declared.
    DefaultWindow,
    /// `reliable_context` was omitted and filled with half the window;
    /// `context_window` was declared.
    DefaultReliable,
    /// Both values were omitted and filled with loader defaults.
    DefaultBoth,
    /// The profile explicitly declares no window (`0`): folding is disabled.
    Unknown,
}

impl ContextLimitSource {
    pub fn is_declared(&self) -> bool {
        matches!(self, Self::Declared)
    }

    /// Short model-visible/operator label for `models show` and audit logs.
    pub fn label(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::DefaultWindow => "loader default (window)",
            Self::DefaultReliable => "loader default (reliable)",
            Self::DefaultBoth => "loader default (window + reliable)",
            Self::Unknown => "unknown",
        }
    }
}

/// Hard numeric limits for the model. These describe FACTS about the model —
/// what the provider accepts and what the model can do — never runtime policy.
/// How the runtime USES these facts (fold thresholds, budgets) is
/// `ContextPolicy` in the engine's policy resolver (C5-S1 separation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelLimits {
    pub context_window: u32,
    /// A QUALITY declaration, not a runtime cap (C5-S1 migration note): the
    /// point past which long-context recall is expected to degrade. Policy
    /// may knowingly exceed it; nothing may treat it as a hard limit and
    /// refuse a request. Until a model carries a measured `context_quality`,
    /// this is the configured best estimate.
    pub reliable_context: u32,
    /// Provider-published maximum input tokens, when official documentation
    /// states it separately from the total context window (for example OpenAI
    /// GPT-6 models: 922,000 input inside a 1,050,000 window). This is a
    /// provider fact, not CodeLeveler's quality budget: `reliable_context`
    /// stays a separate conservative harness value. `None` means the provider
    /// does not publish a separate input limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<u32>,
    pub max_output_tokens: u32,
    pub max_tool_schema_bytes: usize,
    pub max_parallel_tool_calls: usize,
    /// Per-model byte budget for a single tool result (the executor's central
    /// cap). Omitted → the global default (48 KiB). Configure lower for
    /// models with small reliable contexts.
    #[serde(default)]
    pub max_tool_output_bytes: Option<usize>,
    /// Provenance of `context_window` / `reliable_context`. Older profiles
    /// omit it; those were declared literals, so `Declared` is the compatible
    /// default and serializes nothing.
    #[serde(default, skip_serializing_if = "ContextLimitSource::is_declared")]
    pub limits_source: ContextLimitSource,
}

/// Reject a limits declaration that cannot describe a usable request.
///
/// This is a FACT check, not a policy one: it asks whether the declared
/// numbers can describe a request at all. How much of the resulting room the
/// harness decides to use — the completion reservation, any headroom, the
/// fold threshold, the retention budget — is `ResolvedContextPolicy` in the
/// harness, which is the owner of that decision.
///
/// Called where a model profile is loaded, so a bad declaration fails at
/// configuration time with the file named — not later, as a provider 400 on a
/// request nobody can explain.
pub fn validate_model_limits(limits: &ModelLimits) -> Result<(), String> {
    if limits.context_window == 0 {
        return Ok(());
    }
    if limits.max_output_tokens >= limits.context_window {
        return Err(format!(
            "max_output_tokens ({}) must be below context_window ({}): a request for the \
             full window would leave no room for its own completion",
            limits.max_output_tokens, limits.context_window
        ));
    }
    // `max_input_tokens` is a provider fact recorded alongside the context
    // window, not a runtime cap: a user override that shrinks context_window
    // must not make the merged profile fail validation. Presets are checked
    // against the pinned official facts by the catalog integrity gate.
    if limits.max_input_tokens == Some(0) {
        return Err("max_input_tokens must be greater than zero".to_string());
    }
    Ok(())
}

/// Measured long-context quality for a model. Only ever filled from a real
/// measurement — `measured_at` names when and forces the question "how do you
/// know?" at review time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextQuality {
    /// Estimated tokens at which recall degradation was first observed.
    pub degradation_onset: u32,
    /// ISO date of the measurement (plus a short method note if useful).
    pub measured_at: String,
}

/// How the provider expects a reasoning request to be spelled on the wire.
/// Capability (`ModelCapabilities::reasoning`) says the model *can* reason;
/// this says how to *ask* it to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningStyle {
    /// Send nothing. The model either has no knob or reasons unconditionally.
    #[default]
    None,
    /// OpenAI-style: a top-level `reasoning_effort` string.
    ///
    /// Serde's snake_case of this variant is `open_ai_effort`. `openai_effort`
    /// is accepted as an alias because that is the spelling people write.
    #[serde(alias = "openai_effort")]
    OpenAiEffort,
    /// DeepSeek/GLM-style: `thinking: {"type": "enabled"}`, plus
    /// `reasoning_effort` when an effort is configured.
    ThinkingFlag,
    /// Adaptive thinking + output_config.effort on a Messages-style route.
    AdaptiveThinking,
    /// Explicit fixed thinking budget; never inferred from a model name.
    BudgetedThinking { budget_tokens: u32 },
}

/// How a route expresses “thinking off” on the wire.
///
/// A model can accept an explicit off request in several distinct shapes; they
/// are not interchangeable. In particular `between_tools` is not `disabled`:
/// it turns off only up-front thinking while still emitting progress updates
/// between tool calls (Anthropic Claude Sonnet 5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ThinkingOffMode {
    /// OpenAI-style `reasoning_effort: "none"` (GPT-6.1 Terra / GPT-6 Luna /
    /// GPT-5.5 / GPT-5.4).
    EffortNone,
    /// Messages/thinking-flag `thinking: {"type": "disabled"}` (Claude Haiku
    /// 5.5 at `high` effort or below, Claude Sonnet 4.6, GLM/DeepSeek).
    Disabled,
    /// Messages `thinking: {"type": "between_tools"}` (Claude Sonnet 5.5 only):
    /// no up-front thinking, progress updates between tool calls preserved.
    BetweenTools,
}

impl ThinkingOffMode {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::EffortNone => "effort_none",
            Self::Disabled => "disabled",
            Self::BetweenTools => "between_tools",
        }
    }
}

/// The effort the provider API applies when a request omits its effort field.
///
/// This is a vendor fact, distinct from [`ReasoningConfig::default_effort`],
/// which stays CodeLeveler's product preference for calls the harness makes
/// itself. `None` is a real provider default (GPT-5.4 defaults to
/// `reasoning_effort: none`), not “unspecified”.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDefaultEffort {
    /// The provider defaults to no reasoning (`reasoning_effort: "none"`).
    None,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ProviderDefaultEffort {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn effort(self) -> Option<ReasoningEffort> {
        match self {
            Self::None => None,
            Self::Minimal => Some(ReasoningEffort::Minimal),
            Self::Low => Some(ReasoningEffort::Low),
            Self::Medium => Some(ReasoningEffort::Medium),
            Self::High => Some(ReasoningEffort::High),
            Self::XHigh => Some(ReasoningEffort::XHigh),
            Self::Max => Some(ReasoningEffort::Max),
        }
    }
}

/// How hard the model should think. Serialized verbatim as `reasoning_effort`.
///
/// `None` is **not** a level: `Option<ReasoningEffort>::None` means “no
/// explicit request / not applicable”, never “turn thinking off”.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    /// Serde's snake_case spelling is `x_high`; the provider wire spelling
    /// `xhigh` is accepted on input so model presets can use the wire word.
    #[serde(alias = "xhigh")]
    XHigh,
    Max,
}

impl ReasoningEffort {
    /// Canonical order, weakest → strongest.
    pub const ALL: [Self; 6] = [
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    /// The wire value. Kept explicit so a rename of the variant cannot silently
    /// change what we send upstream.
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::XHigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Minimal => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::XHigh => 4,
            Self::Max => 5,
        }
    }
}

/// Why `effective` was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffortSource {
    UserOverride,
    ModelDefault,
}

/// Output of the single reasoning-effort resolver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedReasoning {
    pub requested: Option<ReasoningEffort>,
    pub default: Option<ReasoningEffort>,
    pub effective: Option<ReasoningEffort>,
    pub source: Option<ReasoningEffortSource>,
}

/// Reasoning request configuration for a model.
///
/// `supported_efforts` is capability. `default_effort` is CodeLeveler policy.
/// The serde alias `effort` keeps existing yaml/toml working.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningConfig {
    #[serde(default)]
    pub style: ReasoningStyle,
    #[serde(default)]
    pub supported_efforts: Vec<ReasoningEffort>,
    /// CodeLeveler's product preference for harness-initiated calls. Absent
    /// inherits nothing; validation still requires it for adjustable routes.
    #[serde(default, alias = "effort")]
    pub default_effort: Option<ReasoningEffort>,
    /// The vendor API default effort, when official documentation states it.
    /// Kept separate from `default_effort` so a product preference can never
    /// masquerade as a vendor fact. `None` means the vendor default was not
    /// documented for this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_default_effort: Option<ProviderDefaultEffort>,
    /// How this route expresses thinking off; `None` means off is not
    /// accepted (unless `style: thinking_flag`, whose implicit off capability
    /// is preserved for backward compatibility).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_off: Option<ThinkingOffMode>,
    /// Whether the route keeps its prior turns' thinking available to the model
    /// instead of discarding it between requests.
    ///
    /// This is a route fact about the provider's own preserved-thinking mode,
    /// not a harness preference. GLM is the family that spells it on the wire
    /// (`thinking: {type: "enabled", clear_thinking: false}`); omitting the
    /// field leaves the endpoint's default, which depends on the plan (Coding
    /// Plan preserves, the standard API clears). A route that does not declare
    /// it sends no such field, so a provider that never asked for it is
    /// unaffected.
    ///
    /// Kimi K2.7 Code and later and K3/K3.1 preserve thinking unconditionally
    /// and take no `thinking` parameter at all, so a declaration there
    /// describes a fact with no wire effect and is refused at load time; their
    /// profiles therefore leave it absent.
    ///
    /// Declaring it is not free: a route that asks the endpoint to preserve
    /// prior thinking must return it, so the declaration also binds the route's
    /// reasoning-replay contract (`ReasoningReplayContract::for_route`) to every
    /// request that spans the history, not only tool-bearing ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserved_thinking: Option<bool>,
    /// Whether the route cannot be told to stop thinking.
    ///
    /// GLM-5.3 and GLM-5.3-FLASH always think: the thinking parameter cannot
    /// disable it. The canonical Thinking layer must not offer `off` for such a
    /// route, because asking would either be ignored or rejected while the user
    /// believes they turned it off.
    #[serde(default)]
    pub forced: bool,
}

impl ReasoningConfig {
    /// Older call sites that still say `effort`.
    pub fn effort(&self) -> Option<ReasoningEffort> {
        self.default_effort
    }
}

/// Map `requested` onto `supported` (nearest supported ≥ requested, else max).
pub fn normalize_reasoning_effort(
    requested: ReasoningEffort,
    supported: &[ReasoningEffort],
) -> Option<ReasoningEffort> {
    if supported.is_empty() {
        return None;
    }
    let mut ordered: Vec<ReasoningEffort> = supported.to_vec();
    ordered.sort_by_key(|e| e.rank());
    ordered.dedup();
    ordered
        .iter()
        .copied()
        .find(|e| e.rank() >= requested.rank())
        .or_else(|| ordered.last().copied())
}

/// Resolve requested vs CodeLeveler default vs supported set.
///
/// Does not invent an effort when the model has no controllable knob
/// (`supported` empty and no default).
pub fn resolve_reasoning_effort(
    requested: Option<ReasoningEffort>,
    config: &ReasoningConfig,
) -> ResolvedReasoning {
    let supported = if config.supported_efforts.is_empty() {
        config.default_effort.map(|e| vec![e]).unwrap_or_default()
    } else {
        config.supported_efforts.clone()
    };
    let default = config.default_effort;
    if supported.is_empty() {
        // No capability set: do not invent a remap, but do not drop an
        // explicit request either (eval overrides / incomplete custom TOML).
        let (effective, source) = match requested {
            Some(req) => (Some(req), Some(ReasoningEffortSource::UserOverride)),
            None => (
                default,
                default.map(|_| ReasoningEffortSource::ModelDefault),
            ),
        };
        return ResolvedReasoning {
            requested,
            default,
            effective,
            source,
        };
    }
    let (pick, source) = match requested {
        Some(req) => (req, ReasoningEffortSource::UserOverride),
        None => match default {
            Some(def) => (def, ReasoningEffortSource::ModelDefault),
            None => {
                return ResolvedReasoning {
                    requested,
                    default,
                    effective: None,
                    source: None,
                };
            }
        },
    };
    ResolvedReasoning {
        requested,
        default,
        effective: normalize_reasoning_effort(pick, &supported),
        source: Some(source),
    }
}

/// Load-time checks. `reasoning_capable` is `ModelCapabilities.reasoning`.
pub fn validate_reasoning_config(
    reasoning_capable: bool,
    config: &ReasoningConfig,
) -> Result<(), String> {
    if !reasoning_capable {
        if !config.supported_efforts.is_empty() || config.default_effort.is_some() {
            return Err("reasoning is disabled but supported_efforts/default_effort is set".into());
        }
        if config.preserved_thinking.is_some() {
            return Err("reasoning is disabled but preserved_thinking is declared".into());
        }
        if config.forced {
            return Err("reasoning is disabled but the route is declared forced-thinking".into());
        }
        if config.thinking_off.is_some() {
            return Err("reasoning is disabled but a thinking-off mode is declared".into());
        }
        if config.provider_default_effort.is_some() {
            return Err("reasoning is disabled but a provider_default_effort is declared".into());
        }
        return Ok(());
    }
    if config.forced && matches!(config.style, ReasoningStyle::None) {
        return Err(
            "style=none cannot be forced-thinking: there is no thinking request at all".into(),
        );
    }
    if config.forced && config.thinking_off.is_some() {
        return Err(
            "a forced-thinking route cannot declare thinking_off: thinking can never be turned off"
                .into(),
        );
    }
    match config.thinking_off {
        Some(ThinkingOffMode::EffortNone)
            if !matches!(config.style, ReasoningStyle::OpenAiEffort) =>
        {
            return Err("thinking_off=effort_none requires style=open_ai_effort".into());
        }
        Some(ThinkingOffMode::BetweenTools)
            if !matches!(config.style, ReasoningStyle::AdaptiveThinking) =>
        {
            return Err("thinking_off=between_tools requires style=adaptive_thinking".into());
        }
        Some(ThinkingOffMode::Disabled)
            if !matches!(
                config.style,
                ReasoningStyle::ThinkingFlag | ReasoningStyle::AdaptiveThinking
            ) =>
        {
            return Err(
                "thinking_off=disabled requires style=thinking_flag or adaptive_thinking".into(),
            );
        }
        _ => {}
    }
    match config.style {
        ReasoningStyle::None => {
            if !config.supported_efforts.is_empty()
                || config.default_effort.is_some()
                || config.provider_default_effort.is_some()
                || config.thinking_off.is_some()
            {
                return Err(
                    "style=none (no effort knob) cannot declare supported_efforts, default_effort, provider_default_effort, or thinking_off"
                        .into(),
                );
            }
            Ok(())
        }
        ReasoningStyle::BudgetedThinking { budget_tokens }
            if config.supported_efforts.is_empty() && config.default_effort.is_none() =>
        {
            if budget_tokens < 1024 {
                return Err("budgeted thinking requires at least 1024 tokens".into());
            }
            Ok(())
        }
        ReasoningStyle::OpenAiEffort
        | ReasoningStyle::ThinkingFlag
        | ReasoningStyle::AdaptiveThinking
        | ReasoningStyle::BudgetedThinking { .. } => {
            let supported = if config.supported_efforts.is_empty() {
                match config.default_effort {
                    Some(def) => vec![def],
                    None => {
                        return Err(
                            "reasoning model must declare supported_efforts or default_effort"
                                .into(),
                        );
                    }
                }
            } else {
                config.supported_efforts.clone()
            };
            let Some(default) = config.default_effort else {
                return Err("reasoning model must declare default_effort".into());
            };
            if !supported.contains(&default) {
                return Err(format!(
                    "default_effort `{}` is not in supported_efforts",
                    default.as_wire()
                ));
            }
            if let Some(provider_default) = config.provider_default_effort {
                match provider_default {
                    ProviderDefaultEffort::None => {
                        let off_supported = config.thinking_off.is_some()
                            || matches!(config.style, ReasoningStyle::ThinkingFlag);
                        if !off_supported {
                            return Err(
                                "provider_default_effort=none requires a route that accepts thinking off"
                                    .into(),
                            );
                        }
                    }
                    other => {
                        let effort = other
                            .effort()
                            .expect("non-None provider default carries an effort");
                        if !supported.contains(&effort) {
                            return Err(format!(
                                "provider_default_effort `{}` is not in supported_efforts",
                                other.as_wire()
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

/// Provider-quirk configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityConfig {
    /// Whether the provider accepts a caller-chosen `temperature`. Kimi For
    /// Coding rejects every value but its own default, so a caller asking for a
    /// deterministic `0.0` would get a hard 400. Set false to omit the field.
    #[serde(default = "default_true")]
    pub supports_temperature: bool,
    /// Whether the provider accepts a *forced* `tool_choice` (`required` or a
    /// named function) while thinking mode is active. DeepSeek's endpoint
    /// rejects that combination with a hard 400 ("Thinking mode does not
    /// support this tool_choice") — and thinking is its server-side *default*,
    /// so omitting the `thinking` field does not avoid the rejection. Set
    /// false to have the thinking-flag protocol adapter send an explicit
    /// `thinking: {"type": "disabled"}` on exactly those requests, preserving
    /// the forced ToolChoice contract instead of downgrading it.
    #[serde(default = "default_true")]
    pub thinking_supports_forced_tool_choice: bool,
    /// Whether the provider accepts a forced `tool_choice` (`required` /
    /// `any` or a named tool) at all on this route. Anthropic Claude Opus 5.5,
    /// Sonnet 5.5, and Fable 5.2 return a 400 for `any`/`tool` on every
    /// request; ordinary tool calling with `auto` remains supported. Unlike
    /// `thinking_supports_forced_tool_choice`, this is not a thinking-mode
    /// quirk: no forced choice may be sent to the route.
    #[serde(default = "default_true")]
    pub supports_forced_tool_choice: bool,
    /// Whether, and in which request shapes, captured historical assistant
    /// reasoning is carried back to this provider.
    ///
    /// This is the REPLAY SCOPE — a route fact resolved into a
    /// [`crate::ReasoningReplayContract`], never a harness preference and
    /// never a scattered model-name branch. `None` means the configuration
    /// makes no claim: [`crate::ReasoningReplayContract::for_route`] then
    /// consults the wire model family's protocol requirement and falls back
    /// to the conservative default (`never`). `Some(Never)` means the route
    /// has no historical-reasoning channel; `Some(WhenToolsPresent)` replays
    /// only on requests that expose tools; `Some(Always)` replays on every
    /// request that spans the history. An explicit value may strengthen a
    /// documented default; it may not weaken a hard provider requirement.
    ///
    /// Backward compatibility: configuration written before the scope became
    /// explicit spells this as the boolean `passback_reasoning_content`
    /// (`true` = `when_tools_present`, `false` = `never`). That spelling is
    /// accepted for this field, so an existing user configuration keeps the
    /// exact wire it had.
    #[serde(
        default,
        alias = "passback_reasoning_content",
        deserialize_with = "deserialize_reasoning_replay_scope",
        skip_serializing_if = "Option::is_none"
    )]
    pub reasoning_replay_scope: Option<crate::ReasoningReplayScope>,
    /// Whether an assistant turn being replayed must carry the
    /// `reasoning_content` key even when it captured no reasoning (the empty
    /// string agrees with this provider's validator).
    ///
    /// This is the *structural* half: some OpenAI-compatible endpoints
    /// validate the key's presence on replayed assistant turns independently
    /// of whether the turn produced reasoning (for example a turn that ran
    /// with thinking explicitly disabled, or a session persisted before
    /// reasoning was captured). Other endpoints treat a fabricated field as
    /// content and ask clients not to send it.
    ///
    /// Only meaningful together with a replaying replay scope. `None` leaves
    /// the decision to the wire model family; `Some(false)` is an explicit
    /// declaration that a turn without captured reasoning sends no field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content_key_required: Option<bool>,
    /// Protocol-scoped restrictions on what this model's declared capabilities
    /// can exercise through a given wire protocol. Empty means the model
    /// capabilities apply unchanged. Currently used for tool calling on OpenAI
    /// Chat Completions where the vendor requires the Responses API or only
    /// allows tools with `reasoning_effort: "none"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route_constraints: Vec<crate::route_capabilities::RouteCapabilityConstraint>,
    /// Whether the route accepts explicit prompt-cache breakpoints
    /// (`cache_control` on content blocks). Absent means the route does not
    /// opt in: protocols with automatic prefix caching need no marker, and an
    /// undeclared Anthropic-compatible endpoint keeps the legacy wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_control: Option<bool>,
    /// Whether the route accepts a `role: "system"` message inside `messages`
    /// after a user/tool-result turn (mid-conversation system message). A
    /// route that declares it can keep per-request control after the
    /// transcript without giving the text user authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid_conversation_system: Option<bool>,
}

/// Accept either the explicit replay-scope spelling or the legacy boolean
/// (`passback_reasoning_content`), so widening the fact from two states to
/// three does not change the meaning of any configuration already written.
pub fn deserialize_reasoning_replay_scope<'de, D>(
    deserializer: D,
) -> Result<Option<crate::ReasoningReplayScope>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ScopeOrLegacy {
        Scope(crate::ReasoningReplayScope),
        Legacy(bool),
    }
    Ok(Some(match ScopeOrLegacy::deserialize(deserializer)? {
        ScopeOrLegacy::Scope(scope) => scope,
        ScopeOrLegacy::Legacy(true) => crate::ReasoningReplayScope::WhenToolsPresent,
        ScopeOrLegacy::Legacy(false) => crate::ReasoningReplayScope::Never,
    }))
}

fn default_true() -> bool {
    true
}

// Hand-written (not derived) so `supports_temperature` defaults to true: a
// derived Default would make it false and silently drop temperature for every
// provider that does accept it.
impl Default for CompatibilityConfig {
    fn default() -> Self {
        Self {
            supports_temperature: true,
            thinking_supports_forced_tool_choice: true,
            supports_forced_tool_choice: true,
            reasoning_replay_scope: None,
            reasoning_content_key_required: None,
            route_constraints: Vec::new(),
            prompt_cache_control: None,
            mid_conversation_system: None,
        }
    }
}

/// The full description of a model, loaded from catalog preset YAML.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    pub provider: String,
    pub model_id: String,
    pub protocol: ProtocolKind,
    pub capabilities: ModelCapabilities,
    pub limits: ModelLimits,
    /// Measured long-context quality, when someone has actually measured it
    /// (C5 spec §Model Capability Layer). Absent means "not measured" — the
    /// field must never be filled from guesswork, which is why it carries its
    /// measurement date. Consumers fall back to `limits.reliable_context`.
    #[serde(default)]
    pub context_quality: Option<ContextQuality>,
    /// The user's configured Thinking Level for this model, if any.
    ///
    /// `None` means the user expressed no level — `auto` — so the provider's own
    /// reasoning behaviour applies. This is deliberately NOT
    /// `reasoning.default_effort`: that is the level CodeLeveler sends when it
    /// makes a call by itself (compaction, recaps), and letting it
    /// answer for `auto` would override the user's provider-default request with
    /// CodeLeveler's tuning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<crate::ThinkingLevel>,
    #[serde(default)]
    pub reasoning: ReasoningConfig,
    #[serde(default)]
    pub compatibility: CompatibilityConfig,
    /// Optional provider pricing for cost accounting. Absent means cost is
    /// never computed — the harness must not invent a price.
    #[serde(default)]
    pub pricing: Option<ModelPricing>,
}

/// Provider pricing in USD per million tokens, as billed by the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelPricing {
    pub input_usd_per_mtok: f64,
    pub output_usd_per_mtok: f64,
    /// Rate for input tokens the provider served from its prefix cache, when
    /// the provider bills them differently. `None` means the discount is
    /// unknown, and cached tokens are then charged at the full input rate —
    /// a harness that invented a discount would understate every bill.
    #[serde(default)]
    pub cached_input_usd_per_mtok: Option<f64>,
}

impl ModelPricing {
    /// Price only what the declared tariff can represent. Cache writes have
    /// provider/TTL-dependent rates absent from this tariff; their cost stays
    /// unknown rather than being silently billed as ordinary input.
    pub fn cost_for_usage(&self, usage: &crate::TokenUsage) -> Option<u64> {
        if usage.total() == 0 || usage.cache_creation_input_tokens > 0 {
            return None;
        }
        Some(self.cost_usd_micros_cached(
            usage.input_tokens,
            usage.cached_input_tokens,
            usage.output_tokens,
        ))
    }

    /// Total cost in micro-USD, ignoring any cache discount.
    ///
    /// Kept for callers that have no cached-token figure. Where one exists,
    /// use [`Self::cost_usd_micros_cached`].
    pub fn cost_usd_micros(&self, input_tokens: u64, output_tokens: u64) -> u64 {
        self.cost_usd_micros_cached(input_tokens, 0, output_tokens)
    }

    /// Total cost in micro-USD with the provider's cache discount applied.
    ///
    /// `cached_input_tokens` is a SUBSET of `input_tokens` — that is how every
    /// provider this harness speaks to reports it — so the uncached remainder
    /// is the difference and the two are never both charged for the same
    /// token. When no cached rate is configured the whole prompt is billed at
    /// the input rate, which is the conservative reading rather than a guess.
    pub fn cost_usd_micros_cached(
        &self,
        input_tokens: u64,
        cached_input_tokens: u64,
        output_tokens: u64,
    ) -> u64 {
        let cached = cached_input_tokens.min(input_tokens);
        let uncached = input_tokens - cached;
        let cached_rate = self
            .cached_input_usd_per_mtok
            .unwrap_or(self.input_usd_per_mtok);
        let micros = uncached as f64 * self.input_usd_per_mtok
            + cached as f64 * cached_rate
            + output_tokens as f64 * self.output_usd_per_mtok;
        micros.round().max(0.0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReasoningReplayContract;

    /// USD/Mtok is micro-USD/token: deepseek-style $0.27/$1.10 per Mtok over
    /// 1M in + 100k out = 270_000 + 110_000 micro-USD.
    #[test]
    fn absent_usage_and_unpriced_cache_writes_are_not_free_calls() {
        let pricing = ModelPricing {
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 2.0,
            cached_input_usd_per_mtok: Some(0.1),
        };
        assert_eq!(pricing.cost_for_usage(&crate::TokenUsage::default()), None);
        assert_eq!(
            pricing.cost_for_usage(&crate::TokenUsage {
                input_tokens: 50,
                cache_creation_input_tokens: 30,
                ..Default::default()
            }),
            None
        );
        assert_eq!(
            pricing.cost_for_usage(&crate::TokenUsage {
                input_tokens: 50,
                cached_input_tokens: 30,
                cached_input_tokens_reported: true,
                output_tokens: 5,
                ..Default::default()
            }),
            Some(33)
        );
    }
    #[test]
    fn pricing_cost_is_a_weighted_sum_in_micro_usd() {
        let pricing = ModelPricing {
            input_usd_per_mtok: 0.27,
            output_usd_per_mtok: 1.10,
            cached_input_usd_per_mtok: None,
        };
        assert_eq!(pricing.cost_usd_micros(1_000_000, 100_000), 380_000);
        assert_eq!(pricing.cost_usd_micros(0, 0), 0);
        // Sub-micro amounts round to nearest, not truncate to zero.
        assert_eq!(pricing.cost_usd_micros(3, 0), 1);
    }

    /// A cached prompt token is a discount on a token already counted in
    /// `input_tokens`, not an extra one: 1M in of which 900k cached, at
    /// $0.27 uncached and $0.027 cached, is 100k×0.27 + 900k×0.027.
    #[test]
    fn cached_input_is_billed_at_the_cached_rate_and_not_double_counted() {
        let pricing = ModelPricing {
            input_usd_per_mtok: 0.27,
            output_usd_per_mtok: 1.10,
            cached_input_usd_per_mtok: Some(0.027),
        };
        assert_eq!(
            pricing.cost_usd_micros_cached(1_000_000, 900_000, 100_000),
            27_000 + 24_300 + 110_000
        );
    }

    /// No configured cached rate is not a licence to invent a discount: the
    /// whole prompt bills at the input rate, exactly as before the column
    /// existed.
    #[test]
    fn an_unknown_cached_rate_bills_at_the_full_input_rate() {
        let pricing = ModelPricing {
            input_usd_per_mtok: 0.27,
            output_usd_per_mtok: 1.10,
            cached_input_usd_per_mtok: None,
        };
        assert_eq!(
            pricing.cost_usd_micros_cached(1_000_000, 900_000, 100_000),
            pricing.cost_usd_micros(1_000_000, 100_000)
        );
    }

    /// A provider that reports more cached tokens than prompt tokens is
    /// nonsense, and must not produce a negative uncached remainder.
    #[test]
    fn cached_above_input_is_clamped_rather_than_underflowing() {
        let pricing = ModelPricing {
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 1.0,
            cached_input_usd_per_mtok: Some(0.0),
        };
        assert_eq!(pricing.cost_usd_micros_cached(100, 500, 0), 0);
    }

    /// `pricing` is optional in profile files and defaults to absent — old
    /// profiles keep loading, and no price is ever invented.
    #[test]
    fn profile_pricing_defaults_absent() {
        let json = serde_json::json!({
            "id": "m",
            "provider": "p",
            "model_id": "x",
            "protocol": "openai_chat",
            "capabilities": {
                "streaming": true, "tool_calling": true, "parallel_tool_calls": false,
                "structured_output": false, "reasoning": false, "vision": false
            },
            "limits": {
                "context_window": 1000, "max_output_tokens": 100,
                "max_tool_schema_bytes": 1000, "max_parallel_tool_calls": 1,
                "reliable_context": 800
            }
        });
        let profile: ModelProfile = serde_json::from_value(json).unwrap();
        assert_eq!(profile.pricing, None);
    }

    #[test]
    fn protocol_kind_snake_case() {
        assert_eq!(
            serde_json::to_value(ProtocolKind::OpenAiChat).unwrap(),
            "openai_chat"
        );
    }

    #[test]
    fn all_protocol_kinds_roundtrip() {
        for kind in [
            ProtocolKind::OpenAiChat,
            ProtocolKind::OpenAiResponses,
            ProtocolKind::AnthropicMessages,
            ProtocolKind::GeminiGenerateContent,
        ] {
            let value = serde_json::to_value(kind).unwrap();
            let back: ProtocolKind = serde_json::from_value(value).unwrap();
            assert_eq!(back, kind);
        }
    }

    fn limits(context_window: u32, reliable: u32, max_output: u32) -> ModelLimits {
        ModelLimits {
            context_window,
            max_input_tokens: None,
            reliable_context: reliable,
            max_output_tokens: max_output,
            max_tool_schema_bytes: 32_768,
            max_parallel_tool_calls: 16,
            max_tool_output_bytes: None,
            limits_source: ContextLimitSource::Declared,
        }
    }

    /// The fold threshold used to be derived here from `reliable_context`
    /// alone; that is a HARNESS policy decision (how much of a model's capacity
    /// to spend, and what to reserve), so it now lives in
    /// `ResolvedContextPolicy` and this struct describes facts only.
    #[test]
    fn a_completion_at_or_above_the_window_is_refused() {
        assert!(validate_model_limits(&limits(8_192, 4_096, 8_192)).is_err());
        assert!(validate_model_limits(&limits(8_192, 4_096, 8_191)).is_ok());
        // An undeclared window is not validated: there is no fact to check.
        assert!(validate_model_limits(&limits(0, 0, 0)).is_ok());
    }

    #[test]
    fn model_capabilities_defaults_to_false() {
        let caps = ModelCapabilities {
            streaming: false,
            tool_calling: false,
            parallel_tool_calls: false,
            structured_output: false,
            reasoning: false,
            vision: false,
        };
        assert!(!caps.streaming);
        assert!(!caps.vision);
    }

    #[test]
    fn model_profile_roundtrips_through_serde() {
        let profile = ModelProfile {
            id: "openai/gpt-4o".to_string(),
            provider: "openai".to_string(),
            model_id: "gpt-4o".to_string(),
            protocol: ProtocolKind::OpenAiChat,
            capabilities: ModelCapabilities {
                streaming: true,
                tool_calling: true,
                parallel_tool_calls: true,
                structured_output: true,
                reasoning: false,
                vision: true,
            },
            limits: ModelLimits {
                context_window: 128_000,
                max_input_tokens: None,
                reliable_context: 64_000,
                max_output_tokens: 4096,
                max_tool_schema_bytes: 32_768,
                max_parallel_tool_calls: 16,
                max_tool_output_bytes: None,
                limits_source: ContextLimitSource::Declared,
            },
            context_quality: None,
            reasoning: ReasoningConfig {
                style: ReasoningStyle::ThinkingFlag,
                supported_efforts: vec![ReasoningEffort::High, ReasoningEffort::Max],
                default_effort: Some(ReasoningEffort::High),
                provider_default_effort: None,
                thinking_off: None,
                preserved_thinking: None,
                forced: false,
            },
            compatibility: CompatibilityConfig {
                // Non-default on purpose: a roundtrip that only ever sees the
                // default value can't catch a field dropped from (de)serialization.
                supports_temperature: false,
                thinking_supports_forced_tool_choice: false,
                supports_forced_tool_choice: false,
                reasoning_replay_scope: Some(crate::ReasoningReplayScope::Always),
                reasoning_content_key_required: Some(true),
                route_constraints: vec![crate::route_capabilities::RouteCapabilityConstraint {
                    protocol: ProtocolKind::OpenAiChat,
                    tool_calling: Some(false),
                    tool_calling_requires_reasoning_off: false,
                }],
                prompt_cache_control: Some(true),
                mid_conversation_system: Some(false),
            },
            pricing: None,
            thinking: None,
        };
        let json = serde_json::to_string(&profile).unwrap();
        let back: ModelProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(back, profile);
    }

    /// Every profile written before the flag existed must keep its exact
    /// behavior: forced tool_choice stays compatible with thinking by default.
    #[test]
    fn legacy_compatibility_block_defaults_to_forced_choice_compatible() {
        let compat: CompatibilityConfig = serde_json::from_value(serde_json::json!({
            "synthesize_tool_call_ids": true
        }))
        .unwrap();
        assert!(compat.thinking_supports_forced_tool_choice);
        assert!(compat.supports_temperature);
        assert!(compat.supports_forced_tool_choice);
    }

    /// Every model profile loads the same behavioral contract: a profile that
    /// still carries the retired `instructions` key must not resurrect a
    /// per-model system prompt. Model differences belong in `capabilities`,
    /// `limits`, `reasoning` and `compatibility`.
    #[test]
    fn a_retired_instructions_key_is_ignored_not_honored() {
        let profile: ModelProfile = serde_json::from_value(serde_json::json!({
            "id": "m", "provider": "mock", "model_id": "m", "protocol": "openai_chat",
            "instructions": "You are a special snowflake.",
            "capabilities": {
                "streaming": true, "tool_calling": true, "parallel_tool_calls": false,
                "structured_output": true, "reasoning": false, "vision": false
            },
            "limits": {
                "context_window": 8192, "reliable_context": 4096, "max_output_tokens": 1024,
                "max_tool_schema_bytes": 8192, "max_parallel_tool_calls": 1
            }
        }))
        .unwrap();

        assert_eq!(profile.model_id, "m");
        // serde ignores the unknown key: it must not survive as a field, and
        // nothing downstream can read it back.
        let json = serde_json::to_string(&profile).unwrap();
        assert!(!json.contains("snowflake"), "{json}");
        assert!(!json.contains("instructions"), "{json}");
    }

    #[test]
    fn compatibility_config_defaults_are_undeclared() {
        let config: CompatibilityConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        // Nothing is declared. The route's model family may still impose a
        // requirement; `ReasoningReplayContract::for_route` resolves that.
        // `resolve` here only answers "what did the configuration say?", and
        // the answer is nothing.
        assert_eq!(config.reasoning_replay_scope, None);
        assert_eq!(config.reasoning_content_key_required, None);
        assert_eq!(
            ReasoningReplayContract::resolve(ProtocolKind::OpenAiChat, &config),
            ReasoningReplayContract::NONE
        );
        assert!(
            !serde_json::to_string(&config)
                .unwrap()
                .contains("reasoning")
        );
    }

    /// The three replay scopes are expressible as declared route facts, so a
    /// generic OpenAI-compatible route configures `never` / `when_tools_present`
    /// / `always` without any model name entering the harness.
    #[test]
    fn replay_scope_accepts_the_explicit_three_state_spelling() {
        for (spelling, expected) in [
            ("never", crate::ReasoningReplayScope::Never),
            (
                "when_tools_present",
                crate::ReasoningReplayScope::WhenToolsPresent,
            ),
            ("always", crate::ReasoningReplayScope::Always),
        ] {
            let compat: CompatibilityConfig = serde_json::from_value(serde_json::json!({
                "reasoning_replay_scope": spelling
            }))
            .unwrap();
            assert_eq!(compat.reasoning_replay_scope, Some(expected), "{spelling}");
        }
    }

    /// Configuration written before the scope was explicit spells the same
    /// fact as a boolean. It must keep its exact meaning — `true` is the
    /// tool-scoped replay DeepSeek's shipped profile declared, `false` is no
    /// replay at all — or an existing user config would silently stop
    /// replaying and start getting provider 400s.
    #[test]
    fn legacy_passback_boolean_keeps_its_meaning() {
        let enabled: CompatibilityConfig =
            serde_json::from_value(serde_json::json!({"passback_reasoning_content": true}))
                .unwrap();
        assert_eq!(
            enabled.reasoning_replay_scope,
            Some(crate::ReasoningReplayScope::WhenToolsPresent)
        );
        let disabled: CompatibilityConfig =
            serde_json::from_value(serde_json::json!({"passback_reasoning_content": false}))
                .unwrap();
        assert_eq!(
            disabled.reasoning_replay_scope,
            Some(crate::ReasoningReplayScope::Never)
        );
    }

    #[test]
    fn replay_scope_writes_back_as_the_explicit_spelling() {
        let compat = CompatibilityConfig {
            reasoning_replay_scope: Some(crate::ReasoningReplayScope::Always),
            ..CompatibilityConfig::default()
        };
        let json = serde_json::to_string(&compat).unwrap();
        assert!(
            json.contains("\"reasoning_replay_scope\":\"always\""),
            "{json}"
        );
        assert!(!json.contains("passback_reasoning_content"), "{json}");
    }

    #[test]
    fn effort_alias_still_loads_as_default_effort() {
        let cfg: ReasoningConfig = serde_json::from_value(serde_json::json!({
            "style": "thinking_flag",
            "effort": "max"
        }))
        .unwrap();
        assert_eq!(cfg.default_effort, Some(ReasoningEffort::Max));
        assert_eq!(cfg.effort(), Some(ReasoningEffort::Max));
    }

    #[test]
    fn reasoning_effort_order_is_canonical() {
        let ranks: Vec<u8> = ReasoningEffort::ALL.iter().map(|e| e.rank()).collect();
        let mut sorted = ranks.clone();
        sorted.sort();
        assert_eq!(ranks, sorted);
        assert!(ReasoningEffort::Minimal.rank() < ReasoningEffort::Low.rank());
        assert!(ReasoningEffort::High.rank() < ReasoningEffort::XHigh.rank());
        assert!(ReasoningEffort::XHigh.rank() < ReasoningEffort::Max.rank());
    }

    #[test]
    fn reasoning_off_modes_and_provider_defaults_are_validated() {
        let base = ReasoningConfig {
            style: ReasoningStyle::OpenAiEffort,
            supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
            default_effort: Some(ReasoningEffort::Medium),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        assert!(validate_reasoning_config(true, &base).is_err());

        let mut ok = base.clone();
        ok.default_effort = Some(ReasoningEffort::High);
        ok.provider_default_effort = Some(ProviderDefaultEffort::None);
        ok.thinking_off = Some(ThinkingOffMode::EffortNone);
        validate_reasoning_config(true, &ok).unwrap();

        let mut bad_default_off = ok.clone();
        bad_default_off.thinking_off = None;
        let err = validate_reasoning_config(true, &bad_default_off).unwrap_err();
        assert!(
            err.contains("requires a route that accepts thinking off"),
            "{err}"
        );

        let mut bad_provider_effort = ok.clone();
        bad_provider_effort.provider_default_effort = Some(ProviderDefaultEffort::Max);
        let err = validate_reasoning_config(true, &bad_provider_effort).unwrap_err();
        assert!(err.contains("provider_default_effort `max`"), "{err}");

        let mut wrong_style = ok.clone();
        wrong_style.style = ReasoningStyle::AdaptiveThinking;
        let err = validate_reasoning_config(true, &wrong_style).unwrap_err();
        assert!(err.contains("style=open_ai_effort"), "{err}");

        let mut forced_with_off = ok.clone();
        forced_with_off.forced = true;
        let err = validate_reasoning_config(true, &forced_with_off).unwrap_err();
        assert!(
            err.contains("forced-thinking route cannot declare thinking_off"),
            "{err}"
        );

        let between_tools = ReasoningConfig {
            style: ReasoningStyle::AdaptiveThinking,
            supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: Some(ProviderDefaultEffort::High),
            thinking_off: Some(ThinkingOffMode::BetweenTools),
            preserved_thinking: None,
            forced: false,
        };
        validate_reasoning_config(true, &between_tools).unwrap();
    }

    #[test]
    fn provider_default_and_thinking_off_roundtrip_through_serde() {
        let config = ReasoningConfig {
            style: ReasoningStyle::AdaptiveThinking,
            supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: Some(ProviderDefaultEffort::Medium),
            thinking_off: Some(ThinkingOffMode::BetweenTools),
            preserved_thinking: None,
            forced: false,
        };
        let json = serde_json::to_string(&config).unwrap();
        assert!(
            json.contains("\"provider_default_effort\":\"medium\""),
            "{json}"
        );
        assert!(
            json.contains("\"thinking_off\":\"between_tools\""),
            "{json}"
        );
        let back: ReasoningConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, config);
        // Omitted fields keep the old default shape.
        let legacy: ReasoningConfig = serde_json::from_value(serde_json::json!({
            "style": "open_ai_effort",
            "supported_efforts": ["low", "high"],
            "default_effort": "high"
        }))
        .unwrap();
        assert_eq!(legacy.provider_default_effort, None);
        assert_eq!(legacy.thinking_off, None);
    }

    #[test]
    fn max_input_tokens_is_an_optional_backward_compatible_limit_field() {
        // Old profiles without max_input_tokens still parse.
        let profile: ModelProfile = serde_json::from_value(serde_json::json!({
            "id": "m", "provider": "p", "model_id": "x", "protocol": "openai_chat",
            "capabilities": {
                "streaming": true, "tool_calling": true, "parallel_tool_calls": false,
                "structured_output": false, "reasoning": false, "vision": false
            },
            "limits": {
                "context_window": 1000, "max_output_tokens": 100,
                "max_tool_schema_bytes": 1000, "max_parallel_tool_calls": 1,
                "reliable_context": 800
            }
        }))
        .unwrap();
        assert_eq!(profile.limits.max_input_tokens, None);
        assert!(
            !serde_json::to_string(&profile)
                .unwrap()
                .contains("max_input_tokens")
        );

        let mut limits = limits(1_050_000, 750_000, 128_000);
        limits.max_input_tokens = Some(922_000);
        validate_model_limits(&limits).unwrap();
        // Zero is refused; exceeding the window is a preset-level catalog
        // check, not a merged-profile error (a user may shrink the window).
        limits.max_input_tokens = Some(0);
        assert!(validate_model_limits(&limits).is_err());
        limits.max_input_tokens = Some(2_000_000);
        validate_model_limits(&limits).unwrap();
    }

    #[test]
    fn resolve_exact_match() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::OpenAiEffort,
            supported_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            default_effort: Some(ReasoningEffort::Medium),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let r = resolve_reasoning_effort(Some(ReasoningEffort::Medium), &cfg);
        assert_eq!(r.effective, Some(ReasoningEffort::Medium));
        assert_eq!(r.source, Some(ReasoningEffortSource::UserOverride));
    }

    #[test]
    fn resolve_upgrades_to_nearest_supported() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::ThinkingFlag,
            supported_efforts: vec![ReasoningEffort::High, ReasoningEffort::Max],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let r = resolve_reasoning_effort(Some(ReasoningEffort::Medium), &cfg);
        assert_eq!(r.effective, Some(ReasoningEffort::High));
    }

    #[test]
    fn resolve_clamps_above_supported_max() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::OpenAiEffort,
            supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let r = resolve_reasoning_effort(Some(ReasoningEffort::Max), &cfg);
        assert_eq!(r.effective, Some(ReasoningEffort::High));
    }

    #[test]
    fn resolve_none_uses_model_default() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::ThinkingFlag,
            supported_efforts: vec![ReasoningEffort::High, ReasoningEffort::Max],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let r = resolve_reasoning_effort(None, &cfg);
        assert_eq!(r.effective, Some(ReasoningEffort::High));
        assert_eq!(r.source, Some(ReasoningEffortSource::ModelDefault));
    }

    #[test]
    fn validate_rejects_default_outside_supported() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::ThinkingFlag,
            supported_efforts: vec![ReasoningEffort::High, ReasoningEffort::Max],
            default_effort: Some(ReasoningEffort::Medium),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let err = validate_reasoning_config(true, &cfg).unwrap_err();
        assert!(err.contains("not in supported_efforts"), "{err}");
    }

    #[test]
    fn validate_allows_always_on_style_none() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::None,
            supported_efforts: vec![],
            default_effort: None,
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        validate_reasoning_config(true, &cfg).unwrap();
    }

    #[test]
    fn openai_effort_alias_parses() {
        let a: ReasoningStyle = serde_json::from_value(serde_json::json!("openai_effort")).unwrap();
        let b: ReasoningStyle =
            serde_json::from_value(serde_json::json!("open_ai_effort")).unwrap();
        assert_eq!(a, ReasoningStyle::OpenAiEffort);
        assert_eq!(b, ReasoningStyle::OpenAiEffort);
    }

    #[test]
    fn resolve_upgrades_xhigh_to_max_when_xhigh_is_absent() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::ThinkingFlag,
            supported_efforts: vec![ReasoningEffort::High, ReasoningEffort::Max],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let r = resolve_reasoning_effort(Some(ReasoningEffort::XHigh), &cfg);
        assert_eq!(r.effective, Some(ReasoningEffort::Max));
    }

    #[test]
    fn validate_rejects_efforts_when_reasoning_disabled() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::None,
            supported_efforts: vec![ReasoningEffort::High],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let err = validate_reasoning_config(false, &cfg).unwrap_err();
        assert!(err.contains("reasoning is disabled"), "{err}");
    }

    #[test]
    fn validate_rejects_style_none_with_default() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::None,
            supported_efforts: vec![],
            default_effort: Some(ReasoningEffort::High),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let err = validate_reasoning_config(true, &cfg).unwrap_err();
        assert!(err.contains("style=none"), "{err}");
    }

    #[test]
    fn resolve_without_supported_passes_through_request() {
        let cfg = ReasoningConfig {
            style: ReasoningStyle::None,
            supported_efforts: vec![],
            default_effort: None,
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        let r = resolve_reasoning_effort(Some(ReasoningEffort::Max), &cfg);
        assert_eq!(r.effective, Some(ReasoningEffort::Max));
        assert_eq!(r.source, Some(ReasoningEffortSource::UserOverride));
        let none = resolve_reasoning_effort(None, &cfg);
        assert_eq!(none.effective, None);
    }
}
