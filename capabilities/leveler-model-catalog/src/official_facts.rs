//! Pinned official model facts used by the deterministic catalog integrity gate.
//!
//! Each entry records the values read from the vendor's official documentation
//! on the date noted in the report. The gate compares the shipped YAML presets
//! against this table offline: a drift between a preset and a pinned official
//! fact fails the integrity gate before any release candidate is built.
//!
//! Only models whose facts are needed for release integrity are listed here:
//! every recommended model and every preset revised by the R1 catalog audit.
//! `compat: None` means the entry pins only limits/lifecycle/effort facts.

/// Compatibility facts pinned from official model documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfficialCompatFacts {
    /// Wire spelling of the route's thinking-off capability, if any:
    /// `"effort_none"`, `"disabled"`, or `"between_tools"`.
    pub thinking_off: Option<&'static str>,
    /// Whether official docs say thinking is always on and cannot be disabled.
    pub forced_thinking: bool,
    /// Whether the route accepts a caller-chosen `temperature`.
    pub supports_temperature: bool,
    /// Whether the route accepts a forced `tool_choice` (`any` / named tool).
    pub supports_forced_tool_choice: bool,
    /// Whether the model supports tool calling on the shipped protocol.
    pub tool_calling: bool,
    /// Whether the model accepts image input.
    pub vision: bool,
}

/// Official facts for one built-in preset.
#[derive(Debug, Clone, Copy)]
pub struct OfficialFacts {
    pub model_id: &'static str,
    pub provider: &'static str,
    pub lifecycle: &'static str,
    pub context_window: u32,
    pub max_input_tokens: Option<u32>,
    pub max_output_tokens: u32,
    /// Native efforts in ascending order; thinking-off modes are represented by
    /// `compat.thinking_off` rather than in this list.
    pub supported_efforts: &'static [&'static str],
    /// Provider API default effort (`"none"` included when documented).
    /// `None` means the vendor does not document a default for this model.
    pub provider_default_effort: Option<&'static str>,
    pub compat: Option<OfficialCompatFacts>,
}

const FIVE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const FOUR_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
const THREE_EFFORTS: &[&str] = &["low", "high", "max"];

const OPENAI_GPT6_COMPAT: OfficialCompatFacts = OfficialCompatFacts {
    thinking_off: None,
    forced_thinking: false,
    supports_temperature: false,
    supports_forced_tool_choice: true,
    // Model-level fact: all GPT-6 models support tool calling on the shipped
    // Responses route. Chat Completions restrictions are protocol-scoped
    // route_constraints in the preset, not model capability facts.
    tool_calling: true,
    vision: true,
};

/// Official facts verified 2026-12-18 against:
/// - https://developers.openai.com/api/docs/models/{gpt-6.3-astra,gpt-6.2-sol,gpt-6.1-terra,gpt-6-luna,gpt-5.5,gpt-5.4}
/// - https://developers.openai.com/api/docs/guides/reasoning
/// - https://developers.openai.com/api/docs/guides/latest-model/gpt-6-astra
/// - https://developers.openai.com/api/docs/guides/latest-model/gpt-6.2-astra
/// - https://platform.claude.com/docs/en/models/overview
/// - https://platform.claude.com/docs/en/models/{sonnet-5-5,opus-5-5,fable-5-2,haiku-5-5,sonnet-4-6}/overview
/// - https://platform.claude.com/docs/en/build-with-claude/thinking
/// - https://platform.claude.com/docs/en/build-with-claude/effort
/// - https://platform.claude.com/docs/en/about-claude/model-deprecations
/// - https://api-docs.deepseek.com/api/list-models
/// - https://docs.bigmodel.cn/cn/guide/models/glm-5.4
/// - https://www.kimi.com/code/docs/en/kimi-code/models.html
/// - https://platform.kimi.com/docs/models
const OFFICIAL_FACTS: &[OfficialFacts] = &[
    // ── OpenAI ─────────────────────────────────────────────────────────────
    OfficialFacts {
        model_id: "gpt-6.3-astra",
        provider: "openai",
        lifecycle: "active",
        context_window: 1_050_000,
        max_input_tokens: Some(922_000),
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        // Official docs state no default for 6.3 Astra; product preference is
        // recorded separately in the preset.
        provider_default_effort: None,
        compat: Some(OPENAI_GPT6_COMPAT),
    },
    OfficialFacts {
        model_id: "gpt-6.2-sol",
        provider: "openai",
        lifecycle: "active",
        context_window: 1_050_000,
        max_input_tokens: Some(922_000),
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: None,
        compat: Some(OPENAI_GPT6_COMPAT),
    },
    OfficialFacts {
        model_id: "gpt-6.1-terra",
        provider: "openai",
        lifecycle: "active",
        context_window: 1_050_000,
        max_input_tokens: Some(922_000),
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: Some("medium"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("effort_none"),
            ..OPENAI_GPT6_COMPAT
        }),
    },
    OfficialFacts {
        model_id: "gpt-6-luna",
        provider: "openai",
        lifecycle: "active",
        context_window: 1_050_000,
        max_input_tokens: Some(922_000),
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: Some("medium"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("effort_none"),
            ..OPENAI_GPT6_COMPAT
        }),
    },
    OfficialFacts {
        model_id: "gpt-5.5",
        provider: "openai",
        lifecycle: "legacy",
        context_window: 1_050_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: FOUR_EFFORTS,
        provider_default_effort: Some("medium"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("effort_none"),
            forced_thinking: false,
            supports_temperature: true,
            supports_forced_tool_choice: true,
            tool_calling: true,
            vision: true,
        }),
    },
    OfficialFacts {
        model_id: "gpt-5.4",
        provider: "openai",
        lifecycle: "legacy",
        context_window: 1_050_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: FOUR_EFFORTS,
        provider_default_effort: Some("none"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("effort_none"),
            forced_thinking: false,
            supports_temperature: true,
            supports_forced_tool_choice: true,
            tool_calling: true,
            vision: true,
        }),
    },
    // ── Anthropic ──────────────────────────────────────────────────────────
    OfficialFacts {
        model_id: "claude-fable-5-2",
        provider: "anthropic",
        lifecycle: "active",
        context_window: 1_000_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: Some("high"),
        compat: Some(OfficialCompatFacts {
            thinking_off: None,
            forced_thinking: true,
            supports_temperature: false,
            supports_forced_tool_choice: false,
            tool_calling: true,
            vision: true,
        }),
    },
    OfficialFacts {
        model_id: "claude-opus-5-5",
        provider: "anthropic",
        lifecycle: "active",
        context_window: 1_000_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: Some("medium"),
        compat: Some(OfficialCompatFacts {
            thinking_off: None,
            forced_thinking: true,
            supports_temperature: false,
            supports_forced_tool_choice: false,
            tool_calling: true,
            vision: true,
        }),
    },
    OfficialFacts {
        model_id: "claude-sonnet-5-5",
        provider: "anthropic",
        lifecycle: "active",
        context_window: 1_000_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: Some("high"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("between_tools"),
            forced_thinking: false,
            supports_temperature: false,
            supports_forced_tool_choice: false,
            tool_calling: true,
            vision: true,
        }),
    },
    OfficialFacts {
        model_id: "claude-haiku-5-5",
        provider: "anthropic",
        lifecycle: "active",
        context_window: 1_000_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: FIVE_EFFORTS,
        provider_default_effort: Some("medium"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("disabled"),
            forced_thinking: false,
            supports_temperature: false,
            supports_forced_tool_choice: true,
            tool_calling: true,
            vision: true,
        }),
    },
    OfficialFacts {
        model_id: "claude-sonnet-4-6",
        provider: "anthropic",
        lifecycle: "legacy",
        context_window: 1_000_000,
        max_input_tokens: None,
        max_output_tokens: 128_000,
        supported_efforts: &["low", "medium", "high", "max"],
        provider_default_effort: Some("high"),
        compat: Some(OfficialCompatFacts {
            thinking_off: Some("disabled"),
            forced_thinking: false,
            supports_temperature: true,
            supports_forced_tool_choice: true,
            tool_calling: true,
            vision: true,
        }),
    },
    OfficialFacts {
        model_id: "claude-sonnet-4-5",
        provider: "anthropic",
        lifecycle: "retired",
        context_window: 200_000,
        max_input_tokens: None,
        max_output_tokens: 64_000,
        supported_efforts: &[],
        provider_default_effort: None,
        compat: None,
    },
    // ── Recommended providers (limits/lifecycle pinning) ───────────────────
    OfficialFacts {
        model_id: "deepseek-flash",
        provider: "deepseek",
        lifecycle: "active",
        context_window: 1_048_576,
        max_input_tokens: None,
        max_output_tokens: 393_216,
        supported_efforts: THREE_EFFORTS,
        provider_default_effort: Some("high"),
        compat: None,
    },
    // Compatibility preset kept for login/F0-F8 official acceptance; pinned so
    // its documented facts cannot drift while it is outside `recommended`.
    OfficialFacts {
        model_id: "deepseek-v4-pro",
        provider: "deepseek",
        lifecycle: "active",
        context_window: 1_048_576,
        max_input_tokens: None,
        max_output_tokens: 393_216,
        supported_efforts: THREE_EFFORTS,
        provider_default_effort: Some("high"),
        compat: None,
    },
    OfficialFacts {
        model_id: "glm-5.4",
        provider: "bigmodel",
        lifecycle: "active",
        context_window: 1_000_000,
        max_input_tokens: None,
        max_output_tokens: 131_072,
        supported_efforts: THREE_EFFORTS,
        provider_default_effort: Some("max"),
        compat: None,
    },
    OfficialFacts {
        model_id: "k3.1-pro",
        provider: "kimi",
        lifecycle: "active",
        context_window: 1_048_576,
        max_input_tokens: None,
        max_output_tokens: 131_072,
        supported_efforts: THREE_EFFORTS,
        provider_default_effort: Some("high"),
        compat: None,
    },
    OfficialFacts {
        model_id: "kimi-k3.1-pro",
        provider: "moonshot",
        lifecycle: "active",
        context_window: 1_048_576,
        max_input_tokens: None,
        max_output_tokens: 131_072,
        supported_efforts: THREE_EFFORTS,
        provider_default_effort: Some("max"),
        compat: None,
    },
];

/// Pinned facts for a built-in model id.
pub fn official_model_facts(model_id: &str) -> Option<OfficialFacts> {
    OFFICIAL_FACTS
        .iter()
        .find(|facts| facts.model_id == model_id)
        .copied()
}

/// All pinned model entries.
pub fn official_facts_table() -> &'static [OfficialFacts] {
    OFFICIAL_FACTS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_facts_entry_has_a_unique_model_id_and_provider() {
        let mut ids = std::collections::BTreeSet::new();
        for facts in OFFICIAL_FACTS {
            assert!(!facts.model_id.is_empty());
            assert!(!facts.provider.is_empty(), "{}", facts.model_id);
            assert!(ids.insert(facts.model_id), "duplicate {}", facts.model_id);
            assert_eq!(
                official_model_facts(facts.model_id).unwrap().model_id,
                facts.model_id
            );
        }
    }

    #[test]
    fn deepseek_official_facts_pin_flash_and_pro() {
        for model_id in ["deepseek-flash", "deepseek-v4-pro"] {
            let facts = official_model_facts(model_id)
                .unwrap_or_else(|| panic!("{model_id}: official facts must be pinned"));
            assert_eq!(facts.provider, "deepseek");
            assert_eq!(facts.lifecycle, "active");
            assert_eq!(facts.context_window, 1_048_576);
            assert_eq!(facts.max_input_tokens, None);
            assert_eq!(facts.max_output_tokens, 393_216);
            assert_eq!(facts.supported_efforts, &["low", "high", "max"]);
            assert_eq!(facts.provider_default_effort, Some("high"));
        }
    }
}
