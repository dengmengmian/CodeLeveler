//! Product language resolution shared by runtime-side generated content.
//!
//! Resolution order is the same as CodeLeveler's existing UI language rule:
//! 1. `LEVELER_LANG=en|zh` (process environment override)
//! 2. optional global `config.toml` `lang`
//! 3. system `LC_ALL` / `LC_MESSAGES` / `LANG`
//! 4. default Chinese (`zh`)
//!
//! Only an English primary locale selects English; every other or unknown
//! value falls back to Chinese. Callers resolve this once at task start and
//! pass the resulting immutable value through the orchestration boundary.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Zh,
    En,
}

impl Default for Language {
    fn default() -> Self {
        Self::Zh
    }
}

impl Language {
    /// Resolve from the process environment and optional configured language.
    pub fn resolve(config_lang: Option<&str>) -> Self {
        Self::resolve_with(config_lang, |key| leveler_core::environment().var(key))
    }

    /// Pure resolution helper for deterministic tests and callers with an
    /// injected environment view.
    pub fn resolve_with<F>(config_lang: Option<&str>, env: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(raw) = env("LEVELER_LANG") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Self::parse_override(trimmed);
            }
        }
        if let Some(raw) = config_lang.map(str::trim).filter(|value| !value.is_empty()) {
            return Self::parse_override(raw);
        }
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(raw) = env(key)
                && let Some(language) = Self::from_locale_tag(&raw)
            {
                return language;
            }
        }
        Self::Zh
    }

    /// `en`, `en_US`, `zh`, `zh-CN`, … Non-English overrides map to Chinese.
    pub fn parse_override(raw: &str) -> Self {
        let normalized = raw.trim().to_ascii_lowercase();
        if primary_lang(&normalized).as_deref() == Some("en") {
            Self::En
        } else {
            Self::Zh
        }
    }

    /// Parse a POSIX/BCP47 locale tag. `C`/`POSIX`/empty/unknown yield `None`.
    pub fn from_locale_tag(raw: &str) -> Option<Self> {
        let tag = raw.trim();
        if tag.is_empty() || tag.eq_ignore_ascii_case("C") || tag.eq_ignore_ascii_case("POSIX") {
            return None;
        }
        match primary_lang(tag)?.as_str() {
            "en" => Some(Self::En),
            "zh" => Some(Self::Zh),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh_cn" | "chinese" | "中文" => Some(Self::Zh),
            "en" | "en-us" | "en_us" | "english" => Some(Self::En),
            other => Self::from_locale_tag(other),
        }
    }
}

fn primary_lang(tag: &str) -> Option<String> {
    let base = tag.split(['.', '@']).next()?.trim();
    if base.is_empty() {
        return None;
    }
    Some(base.split(['_', '-']).next()?.trim().to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn env_override_beats_config_and_system() {
        assert_eq!(
            Language::resolve_with(
                Some("en"),
                env(&[("LEVELER_LANG", "zh"), ("LANG", "en_US.UTF-8")])
            ),
            Language::Zh
        );
        assert_eq!(
            Language::resolve_with(
                Some("zh"),
                env(&[("LEVELER_LANG", "en_US"), ("LANG", "zh_CN.UTF-8")])
            ),
            Language::En
        );
    }

    #[test]
    fn config_beats_system_locale_and_defaults_to_zh() {
        assert_eq!(
            Language::resolve_with(Some("en"), env(&[("LANG", "zh_CN.UTF-8")])),
            Language::En
        );
        assert_eq!(
            Language::resolve_with(Some("zh"), env(&[("LANG", "en_US.UTF-8")])),
            Language::Zh
        );
        assert_eq!(
            Language::resolve_with(None, env(&[("LC_ALL", "en_GB.UTF-8")])),
            Language::En
        );
        assert_eq!(
            Language::resolve_with(None, env(&[("LANG", "fr_FR.UTF-8")])),
            Language::Zh
        );
        assert_eq!(
            Language::resolve_with(None, env(&[("LANG", "C")])),
            Language::Zh
        );
        assert_eq!(Language::resolve_with(None, env(&[])), Language::Zh);
    }
}
