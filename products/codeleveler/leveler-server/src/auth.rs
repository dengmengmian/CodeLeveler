//! Bearer token file parsing, scope model and constant-time authentication.
//!
//! The token file lives under `<LEVELER_HOME>/secrets/` (a directory the
//! non-Full agent sandbox masks), is mode 0600, and belongs to the current
//! user. Values are never logged or returned in errors.

use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use leveler_core::LevelerHome;

/// An API scope. Ordering is the capability hierarchy: `Read < Write < Admin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    Read,
    Write,
    Admin,
}

impl Scope {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Admin => "admin",
        }
    }

    /// Whether holding `self` permits an operation requiring `required`.
    pub const fn allows(self, required: Scope) -> bool {
        self as u8 >= required as u8
    }
}

/// The principal authenticated by a request token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPrincipal {
    pub name: String,
    /// The highest scope granted to this token.
    pub scope: Scope,
}

#[derive(Debug, Clone)]
struct TokenEntry {
    name: String,
    scope: Scope,
    digest: [u8; 32],
    bot_workspace: Option<PathBuf>,
}

/// A validated set of API tokens.
#[derive(Debug, Clone)]
pub struct TokenStore {
    entries: Vec<TokenEntry>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuthError {
    #[error("token file is missing")]
    Missing,
    #[error("token file is not a regular file or is a symbolic link")]
    NotRegularFile,
    #[error("token file must be inside <LEVELER_HOME>/secrets/")]
    OutsideSecretsDirectory,
    #[error("token file permissions must be 0600")]
    BadPermissions,
    #[error("token file must be owned by the current user")]
    WrongOwner,
    #[error("token file is too large")]
    TooLarge,
    #[error("token file is not valid JSON: {0}")]
    InvalidJson(String),
    #[error("token file has no tokens")]
    NoTokens,
    #[error("token file has too many tokens")]
    TooManyTokens,
    #[error("token name is invalid: {0}")]
    InvalidName(String),
    #[error("token value is invalid: {0}")]
    InvalidToken(String),
    #[error("token scopes are invalid: {0}")]
    InvalidScopes(String),
}

impl TokenStore {
    /// Load and validate a token file rooted at this instance's home.
    pub fn load(path: &Path, home: &LevelerHome) -> Result<Self, AuthError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                AuthError::Missing
            } else {
                AuthError::NotRegularFile
            }
        })?;
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return Err(AuthError::NotRegularFile);
        }
        if metadata.len() > MAX_TOKEN_FILE_BYTES {
            return Err(AuthError::TooLarge);
        }

        let secrets = home.secrets_dir();
        let secrets_meta =
            std::fs::symlink_metadata(&secrets).map_err(|_| AuthError::OutsideSecretsDirectory)?;
        if secrets_meta.file_type().is_symlink() || !secrets_meta.file_type().is_dir() {
            return Err(AuthError::OutsideSecretsDirectory);
        }
        let canonical_secrets =
            std::fs::canonicalize(&secrets).map_err(|_| AuthError::OutsideSecretsDirectory)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or(AuthError::OutsideSecretsDirectory)?;
        let canonical_parent =
            std::fs::canonicalize(parent).map_err(|_| AuthError::OutsideSecretsDirectory)?;
        if canonical_parent != canonical_secrets {
            return Err(AuthError::OutsideSecretsDirectory);
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            use std::os::unix::fs::PermissionsExt as _;
            if metadata.permissions().mode() & 0o777 != 0o600 {
                return Err(AuthError::BadPermissions);
            }
            let owner = metadata.uid();
            let current = nix::unistd::geteuid().as_raw();
            if owner != current {
                return Err(AuthError::WrongOwner);
            }
        }

        let bytes = std::fs::read(path).map_err(|_| AuthError::NotRegularFile)?;
        let mut store = Self::from_json(&bytes)?;
        for token in &mut store.entries {
            if let Some(path) = &mut token.bot_workspace {
                *path = path
                    .canonicalize()
                    .ok()
                    .filter(|p| p.is_dir())
                    .ok_or_else(|| {
                        AuthError::InvalidScopes(
                            "bot_workspace must be an existing directory".into(),
                        )
                    })?;
            }
        }
        Ok(store)
    }

    /// Parse and validate the JSON document without touching the filesystem.
    pub fn from_json(bytes: &[u8]) -> Result<Self, AuthError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawTokenFile {
            tokens: Vec<RawToken>,
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawToken {
            name: String,
            scopes: Vec<String>,
            token: String,
            bot_workspace: Option<PathBuf>,
        }

        let raw: RawTokenFile = serde_json::from_slice(bytes).map_err(|error| {
            let message = error.to_string();
            if let Some(field) = message
                .split("unknown field `")
                .nth(1)
                .and_then(|tail| tail.split('`').next())
            {
                AuthError::InvalidJson(format!("unknown field `{field}`"))
            } else {
                AuthError::InvalidJson("invalid token file JSON".into())
            }
        })?;
        if raw.tokens.is_empty() {
            return Err(AuthError::NoTokens);
        }
        if raw.tokens.len() > MAX_TOKENS {
            return Err(AuthError::TooManyTokens);
        }

        let mut names = std::collections::HashSet::new();
        let mut token_values = std::collections::HashSet::new();
        let mut entries = Vec::with_capacity(raw.tokens.len());
        for entry in raw.tokens {
            validate_name(&entry.name)?;
            if !names.insert(entry.name.clone()) {
                return Err(AuthError::InvalidName(format!(
                    "duplicate token name `{}`",
                    entry.name
                )));
            }
            if entry.scopes.is_empty() {
                return Err(AuthError::InvalidScopes("scopes must be non-empty".into()));
            }
            let mut scope = Scope::Read;
            for raw_scope in &entry.scopes {
                let parsed = Scope::parse(raw_scope).ok_or_else(|| {
                    AuthError::InvalidScopes(format!("unknown scope `{raw_scope}`"))
                })?;
                if parsed > scope {
                    scope = parsed;
                }
            }
            validate_token_value(&entry.token)?;
            if entry
                .bot_workspace
                .as_ref()
                .is_some_and(|path| !path.is_absolute())
            {
                return Err(AuthError::InvalidScopes(
                    "bot_workspace must be absolute".into(),
                ));
            }
            if !token_values.insert(entry.token.clone()) {
                return Err(AuthError::InvalidToken("duplicate token value".into()));
            }
            let digest: [u8; 32] = Sha256::digest(entry.token.as_bytes()).into();
            entries.push(TokenEntry {
                name: entry.name,
                scope,
                digest,
                bot_workspace: entry.bot_workspace,
            });
        }
        Ok(Self { entries })
    }

    /// Authenticate a presented bearer token. The comparison runs over SHA-256
    /// digests without short-circuiting on the first mismatch.
    pub fn authenticate(&self, presented: &str) -> Option<TokenPrincipal> {
        if presented.is_empty() || presented.len() > MAX_TOKEN_BYTES {
            return None;
        }
        let presented_digest: [u8; 32] = Sha256::digest(presented.as_bytes()).into();
        let mut matched: Option<&TokenEntry> = None;
        for entry in &self.entries {
            let mut diff = 0u8;
            for (left, right) in presented_digest.iter().zip(entry.digest.iter()) {
                diff |= left ^ right;
            }
            let is_match = diff == 0;
            if is_match && matched.is_none() {
                matched = Some(entry);
            }
        }
        matched.map(|entry| TokenPrincipal {
            name: entry.name.clone(),
            scope: entry.scope,
        })
    }

    /// Names are unique within this immutable store and come only from authentication.
    pub(crate) fn permits_bot_reads(&self, principal: &str, workspace: &Path) -> bool {
        self.entries.iter().any(|entry| {
            entry.name == principal && entry.bot_workspace.as_deref() == Some(workspace)
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

const MAX_TOKEN_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOKENS: usize = 256;
const MAX_TOKEN_BYTES: usize = 4096;

fn validate_name(name: &str) -> Result<(), AuthError> {
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(AuthError::InvalidName(
            "name must be non-empty and at most 128 bytes".into(),
        ));
    }
    Ok(())
}

fn validate_token_value(token: &str) -> Result<(), AuthError> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(AuthError::InvalidToken("token is too long".into()));
    }
    if token.len() < 32 || !token.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err(AuthError::InvalidToken(
            "token must be at least 32 visible ASCII characters".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_json(tokens: &[(&str, &[&str], &str)]) -> Vec<u8> {
        let tokens: Vec<serde_json::Value> = tokens
            .iter()
            .map(|(name, scopes, token)| {
                serde_json::json!({"name": name, "scopes": scopes, "token": token})
            })
            .collect();
        serde_json::to_vec(&serde_json::json!({"tokens": tokens})).unwrap()
    }

    const TOKEN_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const TOKEN_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const TOKEN_C: &str = "cccccccccccccccccccccccccccccccccccc";

    #[test]
    fn bot_reads_require_an_explicit_absolute_workspace() {
        let root = tempfile::tempdir().unwrap();
        let tokens = |path: &Path| {
            serde_json::json!({"tokens": [
                {"name": "reader", "scopes": ["read"], "token": TOKEN_A, "bot_workspace": path},
                {"name": "admin", "scopes": ["admin"], "token": TOKEN_B}
            ]})
            .to_string()
        };
        let workspace = root.path().canonicalize().unwrap();
        let store = TokenStore::from_json(tokens(&workspace).as_bytes()).unwrap();
        assert!(store.permits_bot_reads("reader", &workspace));
        assert!(!store.permits_bot_reads("reader", &workspace.join("nested")));
        assert!(!store.permits_bot_reads("admin", &workspace));
        for invalid in ["", ".", "../project", "*"] {
            assert!(TokenStore::from_json(tokens(Path::new(invalid)).as_bytes()).is_err());
        }
    }

    #[test]
    fn parses_tokens_and_reports_the_highest_scope() {
        let store = TokenStore::from_json(&token_json(&[
            ("reader", &["read"], TOKEN_A),
            ("writer", &["read", "write"], TOKEN_B),
            ("root", &["admin"], TOKEN_C),
        ]))
        .unwrap();
        assert_eq!(store.len(), 3);
        assert_eq!(
            store.authenticate(TOKEN_A),
            Some(TokenPrincipal {
                name: "reader".into(),
                scope: Scope::Read
            })
        );
        assert_eq!(
            store.authenticate(TOKEN_B),
            Some(TokenPrincipal {
                name: "writer".into(),
                scope: Scope::Write
            })
        );
        assert_eq!(
            store.authenticate(TOKEN_C),
            Some(TokenPrincipal {
                name: "root".into(),
                scope: Scope::Admin
            })
        );
        assert!(store.authenticate("unknown-token").is_none());
        assert!(store.authenticate("").is_none());
    }

    #[test]
    fn scope_hierarchy_is_read_write_admin() {
        assert!(Scope::Admin.allows(Scope::Read));
        assert!(Scope::Admin.allows(Scope::Write));
        assert!(Scope::Admin.allows(Scope::Admin));
        assert!(Scope::Write.allows(Scope::Read));
        assert!(!Scope::Write.allows(Scope::Admin));
        assert!(!Scope::Read.allows(Scope::Write));
        assert_eq!(Scope::parse("read"), Some(Scope::Read));
        assert_eq!(Scope::parse("write"), Some(Scope::Write));
        assert_eq!(Scope::parse("admin"), Some(Scope::Admin));
        assert_eq!(Scope::parse("root"), None);
    }

    #[test]
    fn rejects_structurally_invalid_token_files() {
        let short = "a".repeat(31);
        let cases: Vec<(Vec<u8>, AuthError)> = vec![
            (
                b"{\"tokens\": []}".to_vec(),
                AuthError::NoTokens,
            ),
            (
                token_json(&[("a", &["read"], &short)]),
                AuthError::InvalidToken("token must be at least 32 visible ASCII characters".into()),
            ),
            (
                token_json(&[("a", &["read"], "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\u{7}")]),
                AuthError::InvalidToken("token must be at least 32 visible ASCII characters".into()),
            ),
            (
                token_json(&[("", &["read"], TOKEN_A)]),
                AuthError::InvalidName("name must be non-empty and at most 128 bytes".into()),
            ),
            (
                token_json(&[("a", &[], TOKEN_A)]),
                AuthError::InvalidScopes("scopes must be non-empty".into()),
            ),
            (
                token_json(&[("a", &["owner"], TOKEN_A)]),
                AuthError::InvalidScopes("unknown scope `owner`".into()),
            ),
            (
                token_json(&[("a", &["read"], TOKEN_A), ("b", &["read"], TOKEN_A)]),
                AuthError::InvalidToken("duplicate token value".into()),
            ),
            (
                token_json(&[("a", &["read"], TOKEN_A), ("a", &["write"], TOKEN_B)]),
                AuthError::InvalidName("duplicate token name `a`".into()),
            ),
            (
                b"{\"tokens\":[{\"name\":\"a\",\"scopes\":[\"read\"],\"token\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"extra\":1}]}".to_vec(),
                AuthError::InvalidJson("unknown field `extra`".into()),
            ),
            (
                b"not-json".to_vec(),
                AuthError::InvalidJson("invalid token file JSON".into()),
            ),
        ];
        for (bytes, expected) in cases {
            assert_eq!(TokenStore::from_json(&bytes).unwrap_err(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn load_enforces_location_permissions_owner_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let home_root = tmp.path().join("home");
        std::fs::create_dir_all(home_root.join("secrets")).unwrap();
        let home = LevelerHome::from_root(&home_root);

        let valid = home_root.join("secrets/tokens.json");
        std::fs::write(&valid, token_json(&[("a", &["read"], TOKEN_A)])).unwrap();
        std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o600)).unwrap();
        let store = TokenStore::load(&valid, &home).unwrap();
        assert_eq!(store.len(), 1);

        // A token file outside the secrets directory is refused even with 0600.
        let outside = tmp.path().join("tokens.json");
        std::fs::write(&outside, token_json(&[("a", &["read"], TOKEN_A)])).unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            TokenStore::load(&outside, &home).unwrap_err(),
            AuthError::OutsideSecretsDirectory
        );

        // Loose permissions are refused.
        std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            TokenStore::load(&valid, &home).unwrap_err(),
            AuthError::BadPermissions
        );
        std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o600)).unwrap();

        // A symlink inside secrets pointing at an outside file is refused.
        let link = home_root.join("secrets/link.json");
        symlink(&outside, &link).unwrap();
        assert_eq!(
            TokenStore::load(&link, &home).unwrap_err(),
            AuthError::NotRegularFile
        );

        // A missing file is a clear failure.
        assert_eq!(
            TokenStore::load(&home_root.join("secrets/missing.json"), &home).unwrap_err(),
            AuthError::Missing
        );
    }
}
