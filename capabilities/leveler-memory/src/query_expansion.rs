//! Query expansion for FTS-only search mode.
//!
//! FTS5 matches every word of a conversational query like *"that thing we discussed about the API"* equally.
//! Articles, pronouns, and vague references dilute precision, so this module strips them as stop words to leave the meaningful keywords.
//!
//! The pipeline:
//! ```text
//! query → lowercase → split on non-alphanumeric → remove stop words → dedup → keywords
//! ```

use std::collections::HashSet;
use std::sync::LazyLock;

static STOP_WORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        // Articles & determiners
        "a",
        "an",
        "the",
        "this",
        "that",
        "these",
        "those",
        // Pronouns
        "i",
        "me",
        "my",
        "we",
        "our",
        "you",
        "your",
        "he",
        "she",
        "it",
        "they",
        "him",
        "her",
        "its",
        "them",
        "us",
        // Common verbs
        "is",
        "are",
        "was",
        "were",
        "be",
        "been",
        "being",
        "have",
        "has",
        "had",
        "do",
        "does",
        "did",
        "will",
        "would",
        "could",
        "should",
        "can",
        "may",
        "might",
        // Prepositions
        "in",
        "on",
        "at",
        "to",
        "for",
        "of",
        "with",
        "by",
        "from",
        "about",
        "into",
        "through",
        "during",
        "before",
        "after",
        "above",
        "below",
        // Conjunctions
        "and",
        "or",
        "but",
        "if",
        "then",
        "because",
        "as",
        "while",
        "when",
        "where",
        "what",
        "which",
        "who",
        "how",
        "why",
        // Vague references
        "thing",
        "things",
        "stuff",
        "something",
        "anything",
        "everything",
        "one",
        "some",
        "any",
        "all",
        "each",
        "every",
        "both",
        "few",
        "more",
        // Time references
        "yesterday",
        "today",
        "tomorrow",
        "earlier",
        "later",
        "recently",
        "now",
        "just",
        "already",
        "still",
        "yet",
        // Request words
        "please",
        "help",
        "find",
        "show",
        "get",
        "tell",
        "give",
        "make",
        // Common filler
        "not",
        "no",
        "yes",
        "also",
        "too",
        "very",
        "really",
        "here",
        "there",
        "so",
        "up",
        "out",
        "like",
        "than",
        "other",
        "only",
    ]
    .into_iter()
    .collect()
});

/// Extract meaningful keywords from a conversational query by removing stop words.
/// When every word is filtered out, the result is empty and the caller (hybrid search) falls back to the vector path.
pub fn extract_keywords(query: &str) -> Vec<String> {
    let lowered = query.to_lowercase();
    let mut seen = HashSet::new();
    lowered
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() >= 2)
        .filter(|w| !STOP_WORDS.contains(w))
        .filter(|w| !w.chars().all(|c| c.is_numeric()))
        .filter(|w| seen.insert(*w))
        .map(|w| w.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_removes_stop_words() {
        let kw = extract_keywords("that thing we discussed about the API");
        assert_eq!(kw, vec!["discussed", "api"]);
    }

    #[test]
    fn test_all_stop_words_returns_empty() {
        let kw = extract_keywords("what is that?");
        assert!(kw.is_empty());
    }

    #[test]
    fn test_preserves_meaningful_words() {
        let kw = extract_keywords("rust programming async patterns");
        assert_eq!(kw, vec!["rust", "programming", "async", "patterns"]);
    }

    #[test]
    fn test_filters_single_char_words() {
        let kw = extract_keywords("I a x language");
        // "i", "a", and "x" are each one char, so the length filter removes them all
        assert_eq!(kw, vec!["language"]);
    }

    #[test]
    fn test_preserves_short_meaningful_terms() {
        // 2-char terms that are meaningful in programming should survive
        let kw = extract_keywords("Go and JS patterns");
        assert_eq!(kw, vec!["go", "js", "patterns"]);
    }

    #[test]
    fn test_short_stop_words_filtered() {
        // 2-char stop words ("is", "it", "do", "we") should still be removed
        let kw = extract_keywords("is it ok to do that");
        assert_eq!(kw, vec!["ok"]);
    }

    #[test]
    fn test_filters_pure_numbers() {
        let kw = extract_keywords("port 8080 and 443 config");
        assert_eq!(kw, vec!["port", "config"]);
    }

    #[test]
    fn test_deduplicates() {
        let kw = extract_keywords("rust rust rust programming");
        assert_eq!(kw, vec!["rust", "programming"]);
    }

    #[test]
    fn test_handles_punctuation() {
        let kw = extract_keywords("what's the solution for the bug?");
        assert_eq!(kw, vec!["solution", "bug"]);
    }

    #[test]
    fn test_preserves_underscored_identifiers() {
        let kw = extract_keywords("the my_function variable");
        assert_eq!(kw, vec!["my_function", "variable"]);
    }

    #[test]
    fn test_empty_query() {
        assert!(extract_keywords("").is_empty());
    }

    #[test]
    fn test_only_punctuation() {
        assert!(extract_keywords("??? !!! ...").is_empty());
    }

    #[test]
    fn test_mixed_case() {
        let kw = extract_keywords("Rust Programming ASYNC");
        assert_eq!(kw, vec!["rust", "programming", "async"]);
    }

    #[test]
    fn test_real_conversational_queries() {
        assert_eq!(
            extract_keywords("what was the solution for the authentication bug"),
            vec!["solution", "authentication", "bug"]
        );
        assert_eq!(
            extract_keywords("how do I configure the memory system"),
            vec!["configure", "memory", "system"]
        );
        assert_eq!(
            extract_keywords("show me that database migration we talked about"),
            vec!["database", "migration", "talked"]
        );
    }
}

/// Whether a character belongs to a CJK script whose words are not separated
/// by spaces and therefore need n-gram indexing for substring recall.
pub fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
    )
}

fn push_unique(tokens: &mut Vec<String>, token: String) {
    if !token.is_empty() && !tokens.contains(&token) {
        tokens.push(token);
    }
}

fn collect_runs(text: &str) -> Vec<(bool, Vec<char>)> {
    let mut runs: Vec<(bool, Vec<char>)> = Vec::new();
    let mut current: Option<(bool, Vec<char>)> = None;
    for ch in text.chars() {
        let cjk = is_cjk(ch);
        let word = !cjk && ch.is_alphanumeric();
        if !cjk && !word {
            if let Some(run) = current.take() {
                runs.push(run);
            }
            continue;
        }
        match current.as_mut() {
            Some((kind, chars)) if *kind == cjk => chars.push(ch),
            _ => {
                if let Some(run) = current.take() {
                    runs.push(run);
                }
                current = Some((cjk, vec![ch]));
            }
        }
    }
    if let Some(run) = current {
        runs.push(run);
    }
    runs
}

fn lowercase(chars: &[char]) -> String {
    chars
        .iter()
        .flat_map(|ch| ch.to_lowercase())
        .collect::<String>()
}

/// Tokens written into the FTS document at index time.
///
/// ASCII/Unicode words are lowercased. CJK runs contribute both unigrams and
/// adjacent bigrams so single-character and multi-character queries can both
/// match using the same default FTS5 `unicode61` tokenizer.
pub fn tokenize_search_text(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for (cjk, chars) in collect_runs(text) {
        if cjk {
            for ch in &chars {
                push_unique(&mut tokens, ch.to_string());
            }
            for pair in chars.windows(2) {
                push_unique(&mut tokens, pair.iter().collect());
            }
        } else {
            push_unique(&mut tokens, lowercase(&chars));
        }
    }
    tokens
}

/// Tokens built from a user query.
///
/// Words collapse to the same lowercase form as the index. A single CJK
/// character queries its unigram; a longer CJK run queries every adjacent
/// bigram with `AND`, which matches contiguous phrases while using the same
/// bigram vocabulary the index wrote.
pub fn tokenize_query(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for (cjk, chars) in collect_runs(query) {
        if cjk {
            if let [single] = chars.as_slice() {
                push_unique(&mut tokens, single.to_string());
            } else {
                for pair in chars.windows(2) {
                    push_unique(&mut tokens, pair.iter().collect());
                }
            }
        } else {
            push_unique(&mut tokens, lowercase(&chars));
        }
    }
    tokens
}

/// Build a safe FTS5 MATCH expression from a query.
///
/// Every token is quoted and joined with `AND`; punctuation from the raw
/// query never reaches the FTS query parser.
pub fn build_fts_match_query(query: &str) -> Option<String> {
    let tokens = tokenize_query(query);
    if tokens.is_empty() {
        return None;
    }
    let terms: Vec<String> = tokens
        .into_iter()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect();
    Some(terms.join(" AND "))
}

#[cfg(test)]
mod cjk_tests {
    use super::*;

    #[test]
    fn cjk_run_emits_unigrams_and_bigrams_for_index() {
        let tokens = tokenize_search_text("订单结算规则");
        assert!(tokens.contains(&"订".to_string()));
        assert!(tokens.contains(&"订单".to_string()));
        assert!(tokens.contains(&"单结".to_string()));
        assert!(tokens.contains(&"结算".to_string()));
        assert!(tokens.contains(&"规则".to_string()));
        assert!(tokens.contains(&"则".to_string()));
    }

    #[test]
    fn query_uses_matching_bigrams_and_unigram_only_for_single_char() {
        assert_eq!(
            tokenize_query("订单结算规则"),
            vec!["订单", "单结", "结算", "算规", "规则"]
        );
        assert_eq!(tokenize_query("账"), vec!["账"]);
        // Every query token must exist in the indexed vocabulary.
        let index = tokenize_search_text("账本记录了订单结算规则");
        for term in tokenize_query("订单结算规则") {
            assert!(index.contains(&term), "missing indexed token {term}");
        }
        assert!(index.contains(&"账".to_string()));
    }

    #[test]
    fn mixed_cjk_and_ascii() {
        assert_eq!(
            tokenize_query("Rust 异步运行时 async_trait"),
            vec!["rust", "异步", "步运", "运行", "行时", "async", "trait"]
        );
        let index = tokenize_search_text("Rust 异步运行时 via tokio");
        assert!(index.contains(&"rust".to_string()));
        assert!(index.contains(&"运行".to_string()));
    }

    #[test]
    fn query_escapes_punctuation_and_quotes() {
        let query = build_fts_match_query("订单 \"结算\" OR NEAR/2").unwrap();
        assert_eq!(
            query,
            "\"订单\" AND \"结算\" AND \"or\" AND \"near\" AND \"2\""
        );
        assert!(build_fts_match_query("  ,.;!?  ").is_none());
    }

    #[test]
    fn legacy_extract_keywords_is_unchanged_for_chinese() {
        // Legacy callers keep their old behavior; CJK recall is opt-in via the
        // new tokenizer.
        assert_eq!(extract_keywords("订单结算规则"), vec!["订单结算规则"]);
    }
}
