//! Deterministic MindSpace knowledge quality gates.
//!
//! The model only proposes intent. Every gate below runs in host code and
//! returns an explicit, gate-tagged error. The model can never claim a gate
//! passed, set risk/revisions/hashes, or bypass Proposal/Commit Authority.

use unicode_normalization::UnicodeNormalization;

use crate::language::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QualityGate {
    Schema,
    Evidence,
    Identity,
    Dedup,
    Naming,
    Language,
    Governance,
    Evolution,
}

impl QualityGate {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Schema => "schema_gate",
            Self::Evidence => "evidence_gate",
            Self::Identity => "identity_gate",
            Self::Dedup => "dedup_gate",
            Self::Naming => "naming_gate",
            Self::Language => "language_gate",
            Self::Governance => "governance_gate",
            Self::Evolution => "evolution_gate",
        }
    }
}

pub(crate) fn gate_error(gate: QualityGate, message: impl AsRef<str>) -> String {
    format!("[{}] {}", gate.as_str(), message.as_ref())
}

pub(crate) fn is_han(character: char) -> bool {
    matches!(
        character,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2A6DF}'
    )
}

fn is_latin_letter(character: char) -> bool {
    character.is_ascii_alphabetic()
}

/// Extract prose from Markdown for language checks: fenced/inline code,
/// URLs, link destinations and wikilink targets are excluded so preserved
/// technical content never makes a correctly localized note fail.
pub(crate) fn prose_for_language(markdown: &str) -> String {
    let mut without_fences = String::new();
    let mut in_fence = false;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        without_fences.push_str(line);
        without_fences.push('\n');
    }
    let mut without_inline = String::new();
    let mut chars = without_fences.chars().peekable();
    let mut in_code = false;
    while let Some(character) = chars.next() {
        if character == '`' {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        // Strip markdown link destinations `](...)` and wikilink targets
        // `[[target|alias]]` (keeping alias text).
        if character == ']' && chars.peek() == Some(&'(') {
            let mut depth = 1usize;
            while depth > 0 {
                match chars.next() {
                    Some('(') => depth += 1,
                    Some(')') => depth -= 1,
                    None => break,
                    _ => {}
                }
            }
            continue;
        }
        if character == '[' && chars.peek() == Some(&'[') {
            let mut raw = String::new();
            raw.push('[');
            for next in chars.by_ref() {
                raw.push(next);
                if raw.ends_with("]]") {
                    break;
                }
            }
            if let Some(inner) = raw.strip_prefix("[[").and_then(|s| s.strip_suffix("]]"))
                && let Some((_target, alias)) = inner.split_once('|')
            {
                without_inline.push_str(alias);
            }
            continue;
        }
        without_inline.push(character);
    }
    // Drop URL tokens.
    without_inline
        .split_whitespace()
        .filter(|token| {
            let lower = token.to_ascii_lowercase();
            !(lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("www."))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn script_counts(text: &str) -> (usize, usize) {
    let mut han = 0usize;
    let mut latin = 0usize;
    for character in text.chars() {
        if is_han(character) {
            han += 1;
        } else if is_latin_letter(character) {
            latin += 1;
        }
    }
    (han, latin)
}

/// Language Gate: generated filename, title and Markdown body follow the
/// immutable task language snapshot. Existing notes are never renamed or
/// translated by this gate.
pub(crate) fn validate_language(
    language: Language,
    filename_stem: &str,
    title: &str,
    body: &str,
) -> Result<(), String> {
    let (stem_han, stem_latin) = script_counts(filename_stem);
    let (title_han, title_latin) = script_counts(title);
    let prose = prose_for_language(body);
    let (body_han, body_latin) = script_counts(&prose);
    match language {
        Language::Zh => {
            if stem_han == 0 {
                return Err(gate_error(
                    QualityGate::Language,
                    format!("zh filename stem `{filename_stem}` must contain Chinese characters"),
                ));
            }
            if title_han == 0 {
                return Err(gate_error(
                    QualityGate::Language,
                    format!("zh title `{title}` must contain Chinese characters"),
                ));
            }
            if body_han == 0 {
                return Err(gate_error(
                    QualityGate::Language,
                    "zh Markdown body prose must contain Chinese characters (code/quotes are excluded)",
                ));
            }
        }
        Language::En => {
            if stem_han > 0 || stem_latin == 0 {
                return Err(gate_error(
                    QualityGate::Language,
                    format!(
                        "en filename stem `{filename_stem}` must use English/Latin characters without Han"
                    ),
                ));
            }
            if title_han > 0 && title_han * 2 >= title_latin {
                return Err(gate_error(
                    QualityGate::Language,
                    format!(
                        "en title `{title}` must be written in English (Han allowed only as quoted terms)"
                    ),
                ));
            }
            if body_latin == 0 || body_han > body_latin {
                return Err(gate_error(
                    QualityGate::Language,
                    "en Markdown body prose must be English; Han is allowed only for preserved quoted/source text (bounded)",
                ));
            }
        }
    }
    Ok(())
}

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_vague_suffix(stem: &str) -> bool {
    let lower = stem.to_lowercase();
    let chinese_markers = ["最终版", "新总结", "副本"];
    let english_markers = ["final", "final version", "final copy", "new summary"];
    for marker in chinese_markers {
        if let Some(position) = lower.rfind(marker) {
            let after = &lower[position + marker.len()..];
            let after_ok = after
                .chars()
                .all(|c| c.is_whitespace() || c.is_ascii_digit() || matches!(c, ')' | '）'));
            if after_ok {
                return true;
            }
        }
    }
    for marker in english_markers {
        if let Some(position) = lower.rfind(marker) {
            let before_ok = position == 0
                || lower[..position]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '-' | '_' | '(' | '（'));
            let after = &lower[position + marker.len()..];
            let after_ok = after
                .chars()
                .all(|c| c.is_whitespace() || c.is_ascii_digit() || matches!(c, ')' | '）'));
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

/// Naming Gate for a generated filename stem (without `.md`).
pub(crate) fn validate_filename_stem(
    stem: &str,
    _layout: leveler_mindspace::VaultLayout,
) -> Result<(), String> {
    if stem.is_empty() || stem.trim() != stem || stem.len() > 200 {
        return Err(gate_error(
            QualityGate::Naming,
            "filename must be a non-empty, trimmed stem within 200 bytes",
        ));
    }
    if stem.chars().count() > 80 {
        return Err(gate_error(
            QualityGate::Naming,
            "filename stem exceeds 80 characters",
        ));
    }
    if stem.nfc().collect::<String>() != stem {
        return Err(gate_error(
            QualityGate::Naming,
            "filename stem must be Unicode NFC normalized",
        ));
    }
    if stem.starts_with('.') || stem.ends_with('.') || stem.contains("..") {
        return Err(gate_error(
            QualityGate::Naming,
            "filename stem must not start/end with a dot or contain `..`",
        ));
    }
    if stem.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
    }) {
        return Err(gate_error(
            QualityGate::Naming,
            "filename stem contains a path separator, control or platform-illegal character",
        ));
    }
    let base = stem
        .split('.')
        .next()
        .unwrap_or(stem)
        .trim()
        .to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&base.as_str()) {
        return Err(gate_error(
            QualityGate::Naming,
            format!("filename stem `{stem}` is a reserved platform name"),
        ));
    }
    if stem.eq_ignore_ascii_case("home") || stem == "首页" {
        return Err(gate_error(
            QualityGate::Naming,
            "filename stem collides with the Vault home file",
        ));
    }
    if is_vague_suffix(stem) {
        return Err(gate_error(
            QualityGate::Naming,
            format!("filename stem `{stem}` has a vague version/summary suffix"),
        ));
    }
    Ok(())
}

/// Naming Gate for an optional subject/proper-name directory component.
pub(crate) fn validate_subject(subject: &str) -> Result<(), String> {
    if subject.is_empty() || subject.trim() != subject || subject.chars().count() > 64 {
        return Err(gate_error(
            QualityGate::Naming,
            "subject must be a trimmed non-empty name within 64 characters",
        ));
    }
    if subject.nfc().collect::<String>() != subject {
        return Err(gate_error(
            QualityGate::Naming,
            "subject must be Unicode NFC normalized",
        ));
    }
    if subject.starts_with('.') || subject.ends_with('.') || subject.contains("..") {
        return Err(gate_error(
            QualityGate::Naming,
            "subject must not start/end with a dot or contain `..`",
        ));
    }
    if subject.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
    }) {
        return Err(gate_error(
            QualityGate::Naming,
            "subject contains a path separator, control or platform-illegal character",
        ));
    }
    let upper = subject.trim().to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&upper.as_str()) {
        return Err(gate_error(
            QualityGate::Naming,
            format!("subject `{subject}` is a reserved platform name"),
        ));
    }
    Ok(())
}

/// Path collision key: NFC-normalized and case-folded path. Matches the
/// migration and naming collision rule.
pub(crate) fn normalized_path_key(path: &str) -> String {
    path.nfc().collect::<String>().to_lowercase()
}

/// Strip a leading Markdown H1 heading for body-only duplicate comparison.
pub(crate) fn strip_leading_heading(body: &str) -> &str {
    let trimmed = body.trim_start();
    if let Some(rest) = trimmed.strip_prefix("# ")
        && let Some(newline) = rest.find('\n')
    {
        return rest[newline + 1..].trim_start();
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_mindspace::VaultLayout;

    #[test]
    fn language_gate_enforces_zh_and_en_generated_text_and_ignores_code() {
        assert!(
            validate_language(
                Language::Zh,
                "事务隔离级别",
                "SQLite 事务隔离",
                "使用 `BEGIN IMMEDIATE` 保证写入原子性。"
            )
            .is_ok()
        );
        assert!(
            validate_language(
                Language::En,
                "sqlite-isolation",
                "SQLite isolation",
                "Use `BEGIN IMMEDIATE` to keep writes atomic."
            )
            .is_ok()
        );
        // Preserved source quote in English is bounded and allowed.
        assert!(
            validate_language(
                Language::En,
                "quoted-rule",
                "Quoted rule",
                "The user wrote: \"禁止静默失败\" in the original note."
            )
            .is_ok()
        );
        assert!(
            validate_language(
                Language::Zh,
                "sqlite-isolation",
                "SQLite isolation",
                "Use SQLite."
            )
            .is_err()
        );
        assert!(
            validate_language(Language::En, "事务隔离", "事务隔离", "Use SQLite. 事务隔离")
                .is_err()
        );
        assert!(
            validate_language(
                Language::En,
                "sqlite-isolation",
                "SQLite isolation",
                "```text\nß中\n```\nOnly code above."
            )
            .is_ok()
        );
        assert!(
            validate_language(
                Language::Zh,
                "事务隔离",
                "事务隔离",
                "```rust\nfn main() {}\n```\n"
            )
            .is_err()
        );
        assert!(
            validate_language(
                Language::En,
                "sqlite-isolation",
                "SQLite isolation",
                "完全是中文正文，没有任何英文叙述。"
            )
            .is_err()
        );
    }

    #[test]
    fn naming_gate_rejects_illegal_reserved_vague_and_nf_conflicts() {
        assert!(validate_filename_stem("SQLite 事务隔离", VaultLayout::English).is_ok());
        assert!(
            validate_filename_stem("sqlite-transaction-isolation", VaultLayout::English).is_ok()
        );
        for bad in [
            "",
            "../escape",
            "a/b",
            "a\\b",
            "bad:name",
            "CON",
            "Home",
            "首页",
            "最终版2",
            "最终版",
            "final",
            "final2",
            "项目最终版2",
            ".hidden",
            "trailing.",
            "bad\u{0007}name",
        ] {
            assert!(
                validate_filename_stem(bad, VaultLayout::English).is_err(),
                "expected naming gate rejection for {bad:?}"
            );
        }
        assert!(validate_filename_stem("cafe\u{0065}\u{0301}", VaultLayout::English).is_err());
        assert!(validate_filename_stem("café", VaultLayout::English).is_ok());
    }

    #[test]
    fn subject_gate_accepts_proper_names_and_rejects_paths() {
        assert!(validate_subject("CodeLeveler").is_ok());
        assert!(validate_subject("订单系统").is_ok());
        assert!(validate_subject("../escape").is_err());
        assert!(validate_subject("a/b").is_err());
        assert!(validate_subject("CON").is_err());
    }

    #[test]
    fn path_key_casefolds_and_normalizes() {
        assert_eq!(
            normalized_path_key("03-Knowledge/Café.md"),
            "03-knowledge/café.md"
        );
        assert_eq!(
            normalized_path_key("03-Knowledge/Cafe\u{0301}.md"),
            "03-knowledge/café.md"
        );
    }
}
