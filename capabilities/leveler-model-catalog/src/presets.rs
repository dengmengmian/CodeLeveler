//! Built-in provider presets, derived from the embedded provider registry.
//!
//! There is ONE source for a first-party provider: `capabilities/leveler-model-catalog/assets/providers/<id>.yaml`
//! compiled into the binary. The login picker, the desktop provider form and
//! the runtime loader all read the same embedded entry, so the endpoint,
//! protocol, key variable and recommended model cannot drift between surfaces.
//!
//! **What a preset promises.** The API endpoint, the wire protocol, the
//! conventional key variable and the recommended model. Model facts (context
//! window, reasoning, vision, limits) live in the embedded model catalog and
//! are inherited by the resolver unless the user explicitly overrides them.

use std::sync::OnceLock;

use leveler_model::ProtocolKind;

use crate::catalog::{builtin_model_profile, builtin_providers};

/// A known provider, pre-filled so setup can ask for a key instead of six
/// answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderPreset {
    /// Config key and `provider/model` prefix.
    pub id: String,
    /// Human name for the picker.
    pub label: String,
    pub base_url: String,
    pub protocol: ProtocolKind,
    /// Conventional environment variable, kept as a fallback alongside a
    /// stored key so existing shell setups keep working.
    pub key_env: String,
    /// Where to get a key. Shown when the user has none.
    pub console_url: String,
    /// Recommended model id from the embedded catalog.
    pub suggested_model: String,
    /// Conservative display default; the real window is model-specific and
    /// comes from the resolved profile.
    pub suggested_context: u64,
}

fn build_presets() -> Vec<ProviderPreset> {
    builtin_providers()
        .iter()
        .map(|provider| {
            let suggested_model = provider.suggested_model.clone();
            let suggested_context = provider.suggested_context.unwrap_or_else(|| {
                builtin_model_profile(&provider.config.id, &suggested_model)
                    .ok()
                    .flatten()
                    .map(|profile| u64::from(profile.limits.context_window))
                    .unwrap_or(131_072)
            });
            ProviderPreset {
                id: provider.config.id.clone(),
                label: provider.label.clone(),
                base_url: provider.config.base_url.clone(),
                protocol: provider.config.protocol,
                key_env: provider.config.api_key_env.clone(),
                console_url: provider.console_url.clone(),
                suggested_model,
                suggested_context,
            }
        })
        .collect()
}

/// Presets offered during setup, in the registry's display order.
pub fn presets() -> &'static [ProviderPreset] {
    static CACHE: OnceLock<Vec<ProviderPreset>> = OnceLock::new();
    CACHE.get_or_init(build_presets)
}

/// Look up a preset by id.
pub fn preset(id: &str) -> Option<&'static ProviderPreset> {
    presets().iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<&str> = presets().iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len(), "duplicate preset id");
    }

    /// A typo in an endpoint sends someone's API key to the wrong host, so the
    /// shape is checked rather than assumed.
    #[test]
    fn every_endpoint_is_https_and_has_no_trailing_slash() {
        for p in presets() {
            assert!(
                p.base_url.starts_with("https://"),
                "{}: keys must never travel over plaintext http",
                p.id
            );
            assert!(
                !p.base_url.ends_with('/'),
                "{}: trailing slash produces `//` when joined",
                p.id
            );
            assert!(
                p.console_url.starts_with("https://"),
                "{}: console link",
                p.id
            );
        }
    }

    #[test]
    fn key_variables_follow_the_conventional_shape() {
        for p in presets() {
            assert!(p.key_env.ends_with("_API_KEY"), "{}: {}", p.id, p.key_env);
            assert!(
                p.key_env
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()),
                "{}: {}",
                p.id,
                p.key_env
            );
        }
    }

    #[test]
    fn presets_are_complete_enough_to_write_a_config() {
        for p in presets() {
            assert!(!p.label.is_empty(), "{}", p.id);
            assert!(!p.suggested_model.is_empty(), "{}", p.id);
            assert!(p.suggested_context > 0, "{}", p.id);
        }
    }

    #[test]
    fn lookup_finds_presets_by_id() {
        assert_eq!(
            preset("deepseek").map(|p| p.label.as_str()),
            Some("DeepSeek")
        );
        assert!(preset("nope").is_none());
    }

    #[test]
    fn bigmodel_coding_plan_preset_matches_the_official_openai_endpoint() {
        let p = preset("bigmodel").expect("BigModel must be a first-class login preset");
        assert_eq!(p.base_url, "https://open.bigmodel.cn/api/coding/paas/v4");
        assert_eq!(p.protocol, ProtocolKind::OpenAiChat);
        assert_eq!(p.key_env, "BIGMODEL_API_KEY");
        assert_eq!(p.suggested_model, "glm-5.4");
        assert_eq!(p.suggested_context, 1_000_000);
    }

    #[test]
    fn deepseek_preset_uses_the_current_flash_model_contract() {
        let p = preset("deepseek").expect("DeepSeek must be a first-class login preset");
        assert_eq!(p.suggested_model, "deepseek-flash");
        assert_eq!(p.suggested_context, 1_048_576);
    }

    #[test]
    fn moonshot_preset_suggests_a_supported_kimi_generation() {
        // The product supports Kimi K2.7 and later. The preset is only a
        // starting point, but it must not point a first run at a model the
        // reasoning lifecycle no longer covers.
        let p = preset("moonshot").expect("Moonshot / Kimi must stay selectable");
        assert_eq!(p.suggested_model, "kimi-k3.1-pro");
        assert_eq!(p.suggested_context, 1_048_576);
    }

    #[test]
    fn every_preset_recommends_a_model_that_exists_in_the_catalog() {
        for p in presets() {
            assert!(
                builtin_model_profile(&p.id, &p.suggested_model)
                    .unwrap()
                    .is_some(),
                "{}: recommended model `{}` has no embedded preset",
                p.id,
                p.suggested_model
            );
        }
    }

    #[test]
    fn kimi_code_preset_recommends_an_embedded_model() {
        let p = preset("kimi").expect("Kimi Code must be a first-class login preset");
        assert_eq!(p.base_url, "https://api.kimi.com/coding/v1");
        assert_eq!(p.key_env, "KIMI_API_KEY");
        assert!(
            builtin_model_profile("kimi", &p.suggested_model)
                .unwrap()
                .is_some(),
            "the recommended Kimi model must have an embedded profile"
        );
    }

    #[test]
    fn openai_and_anthropic_presets_are_embedded_with_their_recommended_models() {
        for id in ["openai", "anthropic"] {
            let p = preset(id).unwrap_or_else(|| panic!("{id} preset missing"));
            assert!(
                builtin_model_profile(id, &p.suggested_model)
                    .unwrap()
                    .is_some(),
                "{id}: recommended model {} has no embedded profile",
                p.suggested_model
            );
        }
    }
}
