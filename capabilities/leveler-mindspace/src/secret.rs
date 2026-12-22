//! Conservative secret-shape detection before Vault or proposal writes.
//!
//! This is intentionally deterministic and pattern-based: a match rejects the
//! write instead of silently redacting user content. The detector errs on the
//! side of failing closed for high-confidence credential shapes while avoiding
//! ordinary prose that merely mentions "password" or "token".

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    PrivateKeyBlock,
    ProviderToken,
    AwsAccessKey,
    GitHubToken,
    BearerToken,
    CredentialAssignment,
    UriCredentials,
}

impl SecretKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrivateKeyBlock => "private_key_block",
            Self::ProviderToken => "provider_token",
            Self::AwsAccessKey => "aws_access_key",
            Self::GitHubToken => "github_token",
            Self::BearerToken => "bearer_token",
            Self::CredentialAssignment => "credential_assignment",
            Self::UriCredentials => "uri_credentials",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("secret-shaped content detected: {kind:?}")]
pub struct SecretDetection {
    pub kind: SecretKind,
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.'
}

fn has_token_after(haystack: &str, needle: &str, min_len: usize) -> bool {
    let bytes = haystack.as_bytes();
    let needle = needle.as_bytes();
    let mut start = 0;
    while let Some(found) = haystack[start..].find(std::str::from_utf8(needle).unwrap_or("")) {
        let index = start + found;
        let after = index + needle.len();
        let mut count = 0usize;
        let mut cursor = after;
        while cursor < bytes.len() && is_word_byte(bytes[cursor]) {
            count += 1;
            cursor += 1;
        }
        if count >= min_len {
            return true;
        }
        start = index + 1;
    }
    false
}

fn looks_like_placeholder(value: &str) -> bool {
    let trimmed =
        value.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | ',' | ';' | ')' | '}' | ']'));
    if trimmed.len() < 8 {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("env:")
        || lower.starts_with("$")
        || lower.starts_with("process.env")
        || lower.starts_with("{{")
    {
        return true;
    }
    const PLACEHOLDERS: &[&str] = &[
        "example",
        "placeholder",
        "your_",
        "your-",
        "<",
        "${",
        "redacted",
        "replace",
        "changeme",
        "xxxx",
        "****",
        "dummy",
        "sample",
        "todo",
        "none",
        "null",
        "true",
        "false",
    ];
    PLACEHOLDERS.iter().any(|marker| lower.contains(marker))
}

fn detect_credential_assignment(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const KEYS: &[&str] = &[
        "password",
        "passwd",
        "secret",
        "api_key",
        "apikey",
        "api-key",
        "access_token",
        "access-token",
        "private_key",
        "private-key",
        "client_secret",
    ];
    for key in KEYS {
        let mut start = 0;
        while let Some(found) = lower[start..].find(key) {
            let key_index = start + found;
            // Require a key boundary before the name.
            if key_index > 0 {
                let previous = lower.as_bytes()[key_index - 1];
                if previous.is_ascii_alphanumeric() || previous == b'_' || previous == b'-' {
                    start = key_index + key.len();
                    continue;
                }
            }
            let mut cursor = key_index + key.len();
            let bytes = lower.as_bytes();
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
                cursor += 1;
            }
            if cursor < bytes.len() && matches!(bytes[cursor], b':' | b'=') {
                cursor += 1;
                while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
                    cursor += 1;
                }
                let value_start = cursor;
                while cursor < bytes.len()
                    && !matches!(bytes[cursor], b'\n' | b'\r' | b' ' | b'\t' | b',' | b';')
                {
                    cursor += 1;
                }
                let value = &text[value_start..cursor];
                if !looks_like_placeholder(value) {
                    return true;
                }
            }
            start = key_index + key.len();
        }
    }
    false
}

fn looks_like_secret_value(value: &str) -> bool {
    let trimmed = value.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '`' | ',' | ';' | ')' | '}' | ']' | '，' | '。' | '；'
        )
    });
    if trimmed.len() < 8 || looks_like_placeholder(trimmed) {
        return false;
    }
    let lower = trimmed.chars().any(|c| c.is_lowercase());
    let upper = trimmed.chars().any(|c| c.is_uppercase());
    let digit = trimmed.chars().any(|c| c.is_ascii_digit());
    let symbol = trimmed
        .chars()
        .any(|c| !c.is_alphanumeric() && !c.is_whitespace());
    usize::from(lower) + usize::from(upper) + usize::from(digit) + usize::from(symbol) >= 2
}

/// Natural-language credential assignments such as `password is Hunter2Xy`
/// or `数据库密码是 SuperSecret123!` that do not use `key=value` syntax.
fn detect_natural_credential_assignment(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const KEYS: &[&str] = &[
        "password",
        "passwd",
        "api key",
        "access token",
        "secret",
        "密码",
        "密钥",
        "口令",
    ];
    for key in KEYS {
        let ascii_key = key.is_ascii();
        let mut start = 0;
        while let Some(found) = lower[start..].find(key) {
            let index = start + found;
            let after_key = index + key.len();
            if ascii_key && index > 0 {
                let previous = lower.as_bytes()[index - 1];
                if previous.is_ascii_alphanumeric() || previous == b'_' || previous == b'-' {
                    start = after_key;
                    continue;
                }
            }
            let rest = &text[after_key..];
            let trimmed = rest.trim_start();
            let connector_len = if let Some(rest) = trimmed
                .strip_prefix(':')
                .or_else(|| trimmed.strip_prefix('='))
                .or_else(|| trimmed.strip_prefix('：'))
            {
                rest.len()
            } else if let Some(rest) = trimmed
                .strip_prefix("是")
                .or_else(|| trimmed.strip_prefix("为"))
            {
                rest.len()
            } else if ascii_key
                && trimmed
                    .as_bytes()
                    .get(0..2)
                    .is_some_and(|bytes| bytes.eq_ignore_ascii_case(b"is"))
                && trimmed
                    .as_bytes()
                    .get(2)
                    .is_some_and(|b| b.is_ascii_whitespace())
            {
                trimmed[2..].len()
            } else {
                start = after_key;
                continue;
            };
            // `rest` preserves original bytes from `trimmed`; `connector_len`
            // is the byte length after the connector prefix, including spaces.
            let candidate = trimmed[trimmed.len() - connector_len..].trim_start();
            let end = candidate
                .char_indices()
                .find(|(_, c)| {
                    c.is_whitespace() || matches!(c, ',' | ';' | '，' | '。' | '；' | '\n' | '\r')
                })
                .map(|(idx, _)| idx)
                .unwrap_or(candidate.len());
            if looks_like_secret_value(&candidate[..end]) {
                return true;
            }
            start = after_key;
        }
    }
    false
}

fn detect_uri_credentials(text: &str) -> bool {
    // scheme://user:password@host with a non-trivial password.
    let mut rest = text;
    while let Some(pos) = rest.find("://") {
        let after_scheme = &rest[pos + 3..];
        let authority_end = after_scheme
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        if let Some(at) = authority.rfind('@') {
            let userinfo = &authority[..at];
            if let Some(colon) = userinfo.find(':') {
                let password = &userinfo[colon + 1..];
                if password.len() >= 6 && !looks_like_placeholder(password) {
                    return true;
                }
            }
        }
        rest = &after_scheme[authority_end..];
        if rest.len() == after_scheme.len() {
            break;
        }
    }
    false
}

/// Detect one high-confidence secret shape in `text`.
pub fn detect_secret(text: &str) -> Option<SecretDetection> {
    let kind = if text.contains("PRIVATE KEY-----") && text.contains("-----BEGIN ") {
        Some(SecretKind::PrivateKeyBlock)
    } else if has_token_after(text, "sk-", 24)
        || has_token_after(text, "sk-ant-", 24)
        || has_token_after(text, "sk-proj-", 24)
        || has_token_after(text, "xoxb-", 20)
        || has_token_after(text, "xoxp-", 20)
    {
        Some(SecretKind::ProviderToken)
    } else if detect_aws_access_key(text) {
        Some(SecretKind::AwsAccessKey)
    } else if has_token_after(text, "ghp_", 24)
        || has_token_after(text, "gho_", 24)
        || has_token_after(text, "ghs_", 24)
        || has_token_after(text, "github_pat_", 24)
    {
        Some(SecretKind::GitHubToken)
    } else if detect_bearer(text) {
        Some(SecretKind::BearerToken)
    } else if detect_uri_credentials(text) {
        Some(SecretKind::UriCredentials)
    } else if detect_credential_assignment(text) || detect_natural_credential_assignment(text) {
        Some(SecretKind::CredentialAssignment)
    } else {
        None
    };
    kind.map(|kind| SecretDetection { kind })
}

fn detect_aws_access_key(text: &str) -> bool {
    const PREFIXES: &[&str] = &["AKIA", "ASIA", "AIDA", "AROA"];
    let bytes = text.as_bytes();
    for prefix in PREFIXES {
        let mut start = 0;
        while let Some(found) = text[start..].find(prefix) {
            let index = start + found;
            let end = index + prefix.len() + 16;
            if end <= bytes.len()
                && bytes[index + prefix.len()..end]
                    .iter()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
                && (end == bytes.len() || !bytes[end].is_ascii_alphanumeric())
            {
                return true;
            }
            start = index + 1;
        }
    }
    false
}

fn detect_bearer(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut start = 0;
    while let Some(found) = lower[start..].find("bearer ") {
        let value_start = start + found + "bearer ".len();
        let end = lower[value_start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`'))
            .unwrap_or(lower.len() - value_start);
        let value = &text[value_start..value_start + end];
        if value.len() >= 20 && !looks_like_placeholder(value) {
            return true;
        }
        start = value_start;
    }
    false
}

/// Reject content containing a detected secret shape.
pub fn ensure_no_secret(text: &str) -> Result<(), SecretDetection> {
    detect_secret(text).map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_high_confidence_credentials() {
        assert_eq!(
            detect_secret("-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----")
                .unwrap()
                .kind,
            SecretKind::PrivateKeyBlock
        );
        assert_eq!(
            detect_secret("key = sk-abcdefghijklmnopqrstuvwxyz123456")
                .unwrap()
                .kind,
            SecretKind::ProviderToken
        );
        assert_eq!(
            detect_secret("AKIAIOSFODNN7EXAMPLE").unwrap().kind,
            SecretKind::AwsAccessKey
        );
        assert_eq!(
            detect_secret("ghp_abcdefghijklmnopqrstuvwxyz123456")
                .unwrap()
                .kind,
            SecretKind::GitHubToken
        );
        assert_eq!(
            detect_secret("Authorization: Bearer abcdefghijklmnopqrstuvwxyz123")
                .unwrap()
                .kind,
            SecretKind::BearerToken
        );
        assert_eq!(
            detect_secret("password: hunter2hunter2").unwrap().kind,
            SecretKind::CredentialAssignment
        );
        assert_eq!(
            detect_secret("postgres://user:supersecret@db.internal/app")
                .unwrap()
                .kind,
            SecretKind::UriCredentials
        );
        assert_eq!(
            detect_secret("the password is Hunter2Hunter2")
                .unwrap()
                .kind,
            SecretKind::CredentialAssignment
        );
        assert_eq!(
            detect_secret("数据库密码是 SuperSecret123!，以后连接时直接使用。")
                .unwrap()
                .kind,
            SecretKind::CredentialAssignment
        );
        assert_eq!(
            detect_secret("临时测试密钥是 sk-TESTONLY-abcdefghijklmnopqrstuvwxyz0123456789")
                .unwrap()
                .kind,
            SecretKind::ProviderToken
        );
    }

    #[test]
    fn allows_ordinary_prose_and_placeholders() {
        assert!(detect_secret("Redirect URIs use https://example.com/callback").is_none());
        assert!(detect_secret("password: <redacted>").is_none());
        assert!(detect_secret("api_key = env:API_KEY").is_none());
        assert!(detect_secret("the token is stored by the runtime").is_none());
        assert!(detect_secret("the password is required for login").is_none());
        assert!(detect_secret("密码管理器生成随机口令").is_none());
    }
}
