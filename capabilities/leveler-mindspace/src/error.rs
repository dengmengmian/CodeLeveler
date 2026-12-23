//! Error types shared by the MindSpace capability.

use std::path::PathBuf;

use leveler_memory::path_safety::PathSafetyError;

use crate::exchange::ExchangeError;

#[derive(Debug, thiserror::Error)]
pub enum MindSpaceError {
    #[error("invalid identifier: {0}")]
    InvalidId(String),
    #[error("invalid model value: {0}")]
    InvalidModel(String),
    #[error("markdown/frontmatter error: {0}")]
    Markdown(String),
    #[error("secret detected in content: {0}")]
    SecretDetected(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("state database error: {0}")]
    StateDb(rusqlite::Error),
    #[error("index error: {0}")]
    Index(String),
    #[error("index is not ready: {0}")]
    IndexNotReady(String),
    #[error("filesystem error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("path safety error: {0}")]
    Path(#[from] PathSafetyError),
    #[error("atomic exchange error: {0}")]
    Exchange(#[from] ExchangeError),
    #[error("revision blob error: {0}")]
    Blob(String),
    #[error("proposal error: {0}")]
    Proposal(String),
    #[error("forget error: {0}")]
    Forget(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("not initialized: {0}")]
    NotInitialized(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("lease busy: {0}")]
    Busy(String),
    #[error("stale lease: {0}")]
    StaleLease(String),
    #[error("hash mismatch: {0}")]
    HashMismatch(String),
    #[error("backup invalid: {0}")]
    BackupInvalid(String),
}

impl From<crate::ids::IdError> for MindSpaceError {
    fn from(error: crate::ids::IdError) -> Self {
        Self::InvalidId(error.to_string())
    }
}

impl From<rusqlite::Error> for MindSpaceError {
    fn from(error: rusqlite::Error) -> Self {
        Self::StateDb(error)
    }
}

impl From<serde_yaml::Error> for MindSpaceError {
    fn from(error: serde_yaml::Error) -> Self {
        Self::Markdown(format!("yaml: {error}"))
    }
}

pub type MindSpaceResult<T> = std::result::Result<T, MindSpaceError>;
