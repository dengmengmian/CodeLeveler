//! Error types shared by the MindSpace capability.

use std::path::PathBuf;

use crate::memory_engine::path_safety::PathSafetyError;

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
    #[error("suppressed by a forget or rejected-change record: {0}")]
    Suppressed(String),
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

impl MindSpaceError {
    /// Stable machine-readable classification for host/UI feedback. Never
    /// derived from diagnostic message text.
    pub fn code(&self) -> &'static str {
        fn io_code(kind: std::io::ErrorKind) -> &'static str {
            match kind {
                std::io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
                std::io::ErrorKind::NotFound => "FILE_NOT_FOUND",
                std::io::ErrorKind::AlreadyExists => "ALREADY_EXISTS",
                _ => "IO_ERROR",
            }
        }
        fn path_code(error: &PathSafetyError) -> &'static str {
            match error {
                PathSafetyError::Symlink(_) => "PERMISSION_DENIED",
                PathSafetyError::Io { source, .. } | PathSafetyError::Inspect { source, .. } => {
                    io_code(source.kind())
                }
                PathSafetyError::RelativePath(_)
                | PathSafetyError::Traversal(_)
                | PathSafetyError::EscapesScope(_)
                | PathSafetyError::NotRegularFile(_)
                | PathSafetyError::TooLarge { .. } => "INVALID_INPUT",
            }
        }
        fn exchange_code(error: &ExchangeError) -> &'static str {
            match error {
                ExchangeError::Path(inner) => path_code(inner),
                ExchangeError::HashMismatch { .. } => "CONFLICT",
                ExchangeError::UnsupportedPlatform => "UNSUPPORTED",
                ExchangeError::Io { source, .. } => io_code(source.kind()),
                ExchangeError::RollbackFailed { .. } => "IO_ERROR",
            }
        }
        match self {
            Self::InvalidId(_) | Self::InvalidModel(_) | Self::Markdown(_) | Self::Blob(_) => {
                "INVALID_INPUT"
            }
            Self::SecretDetected(_) => "SECRET_DETECTED",
            Self::Config(_) | Self::NotInitialized(_) => "CONFIGURATION",
            Self::StateDb(_) | Self::Json(_) => "INTERNAL_ERROR",
            Self::Index(_) | Self::IndexNotReady(_) => "INDEX_UNAVAILABLE",
            Self::Io { source, .. } => io_code(source.kind()),
            Self::Path(inner) => path_code(inner),
            Self::Exchange(inner) => exchange_code(inner),
            Self::Proposal(_) | Self::Forget(_) => "INTERNAL_ERROR",
            Self::NotFound(_) => "NOT_FOUND",
            Self::Conflict(_) | Self::StaleLease(_) | Self::HashMismatch(_) => "CONFLICT",
            Self::Forbidden(_) => "PERMISSION_DENIED",
            Self::Suppressed(_) => "SUPPRESSED",
            Self::Unsupported(_) => "UNSUPPORTED",
            Self::Busy(_) => "BUSY",
            Self::BackupInvalid(_) => "BACKUP_INVALID",
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_follow_structured_variants_not_message_text() {
        assert_eq!(
            MindSpaceError::Forbidden("Permission denied in diagnostic text".to_owned()).code(),
            "PERMISSION_DENIED"
        );
        assert_eq!(
            MindSpaceError::Conflict("CAS_MISMATCH".to_owned()).code(),
            "CONFLICT"
        );
        assert_eq!(
            MindSpaceError::NotFound("missing".to_owned()).code(),
            "NOT_FOUND"
        );
        assert_eq!(
            MindSpaceError::Io {
                path: PathBuf::from("/private/vault/note.md"),
                source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            }
            .code(),
            "PERMISSION_DENIED"
        );
        assert_eq!(
            MindSpaceError::Io {
                path: PathBuf::from("/private/vault/note.md"),
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            }
            .code(),
            "FILE_NOT_FOUND"
        );
        assert_eq!(
            MindSpaceError::Exchange(ExchangeError::HashMismatch {
                expected: "a".to_owned(),
                actual: "b".to_owned(),
            })
            .code(),
            "CONFLICT"
        );
        assert_eq!(
            MindSpaceError::Path(PathSafetyError::Symlink(PathBuf::from("/x"))).code(),
            "PERMISSION_DENIED"
        );
    }
}
