//! MKP V1 identifiers: `<prefix>_<26-char Crockford Base32 ULID>`.
//!
//! The 128-bit value is a 48-bit millisecond timestamp followed by 80 bits
//! from the OS CSPRNG. Identifiers are never derived from paths, file names,
//! content hashes or Git identities.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const ID_LENGTH: usize = 26;
pub const ID_PREFIXES: &[&str] = &[
    "sp", "nd", "rel", "src", "rev", "obs", "prop", "op", "pol", "att", "iss", "ast", "imp", "chk",
    "vsa", "vst",
];
const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("unknown identifier prefix: {0}")]
    UnknownPrefix(String),
    #[error(
        "identifier must start with `{prefix}_` followed by {ID_LENGTH} lowercase Crockford Base32 characters: {value}"
    )]
    Format { prefix: String, value: String },
    #[error("OS CSPRNG failed: {0}")]
    Random(String),
}

/// A validated MKP identifier string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MkpId(String);

impl MkpId {
    pub fn new(prefix: &str) -> Result<Self, IdError> {
        new_id(prefix).map(Self)
    }

    pub fn parse(prefix: &str, value: &str) -> Result<Self, IdError> {
        validate_id(prefix, value)?;
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for MkpId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn encode(value: u128) -> String {
    let mut out = String::with_capacity(ID_LENGTH);
    out.push(CROCKFORD[((value >> 125) & 0x1f) as usize] as char);
    for index in 0..25 {
        let shift = 120 - index * 5;
        out.push(CROCKFORD[((value >> shift) & 0x1f) as usize] as char);
    }
    out
}

/// Generate an identifier using the system clock and OS CSPRNG.
pub fn new_id(prefix: &str) -> Result<String, IdError> {
    if !ID_PREFIXES.contains(&prefix) {
        return Err(IdError::UnknownPrefix(prefix.to_owned()));
    }
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| IdError::Random(error.to_string()))?
        .as_millis();
    let mut random = [0u8; 10];
    getrandom::getrandom(&mut random).map_err(|error| IdError::Random(error.to_string()))?;
    Ok(format!(
        "{prefix}_{}",
        encode_id(timestamp_ms as u64, random)
    ))
}

/// Deterministic encoding entry point for tests (still consumes explicit
/// caller-supplied randomness; production callers use [`new_id`]).
pub fn encode_id(timestamp_ms: u64, random: [u8; 10]) -> String {
    let mut random_bits: u128 = 0;
    for byte in random {
        random_bits = (random_bits << 8) | u128::from(byte);
    }
    let value = (u128::from(timestamp_ms & 0xFFFF_FFFF_FFFF) << 80) | random_bits;
    encode(value)
}

pub fn validate_id(prefix: &str, value: &str) -> Result<(), IdError> {
    if !ID_PREFIXES.contains(&prefix) {
        return Err(IdError::UnknownPrefix(prefix.to_owned()));
    }
    let Some(rest) = value.strip_prefix(&format!("{prefix}_")) else {
        return Err(IdError::Format {
            prefix: prefix.to_owned(),
            value: value.to_owned(),
        });
    };
    if rest.len() != ID_LENGTH
        || !rest
            .bytes()
            .all(|byte| CROCKFORD.contains(&byte.to_ascii_lowercase()))
        || rest.bytes().any(|byte| byte.is_ascii_uppercase())
    {
        return Err(IdError::Format {
            prefix: prefix.to_owned(),
            value: value.to_owned(),
        });
    }
    Ok(())
}

/// Deterministic MKP-shaped identifier derived from a domain-separated input.
///
/// Used where a durable operation must produce the same identifier on retry
/// after a crash (for example capture staging sources or recoverable
/// Dream proposal operations). Random IDs remain the default for user/knowledge
/// objects.
pub fn deterministic_id(prefix: &str, namespace: &str, input: &[u8]) -> Result<String, IdError> {
    if !ID_PREFIXES.contains(&prefix) {
        return Err(IdError::UnknownPrefix(prefix.to_owned()));
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(namespace.as_bytes());
    hasher.update(&[0]);
    hasher.update(input);
    let digest = hasher.finalize();
    let bytes = digest.as_bytes();
    let mut value: u128 = 0;
    for byte in bytes.iter().take(16) {
        value = (value << 8) | u128::from(*byte);
    }
    Ok(format!("{prefix}_{}", encode(value)))
}

pub fn is_valid_id(prefix: &str, value: &str) -> bool {
    validate_id(prefix, value).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_have_prefix_and_crockford_shape() {
        let id = new_id("nd").unwrap();
        assert!(id.starts_with("nd_"));
        assert_eq!(id.len(), 3 + ID_LENGTH);
        validate_id("nd", &id).unwrap();
        assert!(validate_id("sp", &id).is_err());
    }

    #[test]
    fn rejects_uppercase_and_forbidden_letters() {
        let mut bad = String::from("nd_");
        bad.push_str(&"i".repeat(ID_LENGTH));
        assert!(validate_id("nd", &bad).is_err());
        let upper = format!("nd_{}", "A".repeat(ID_LENGTH));
        assert!(validate_id("nd", &upper).is_err());
        let short = "nd_abc";
        assert!(validate_id("nd", short).is_err());
    }

    #[test]
    fn generated_ids_are_unique() {
        let mut ids = std::collections::HashSet::new();
        for _ in 0..2000 {
            assert!(ids.insert(new_id("prop").unwrap()));
        }
    }

    #[test]
    fn deterministic_encoding_orders_by_timestamp() {
        let earlier = format!("sp_{}", encode_id(1_700_000_000_000, [1; 10]));
        let later = format!("sp_{}", encode_id(1_700_000_000_001, [1; 10]));
        assert!(earlier < later, "{earlier} {later}");
        assert_eq!(encode_id(0, [0; 10]).len(), ID_LENGTH);
    }

    #[test]
    fn unknown_prefix_is_rejected() {
        assert!(new_id("zz").is_err());
        assert!(validate_id("zz", "zz_0123456789abcdefghjkmnpqrs").is_err());
    }
}
