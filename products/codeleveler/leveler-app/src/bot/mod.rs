//! Persistent Bot domain for CodeLeveler.
//!
//! A Bot is a durable identity and configuration above the single Agent
//! Runtime. This module owns Bot facts (record, SOUL file, lifecycle, audit
//! and pending-interaction projection). Runtime execution, session history,
//! approvals and MindSpace knowledge keep their own authoritative stores; the
//! Bot domain only stores references and projections.

pub(crate) mod access;
mod attention;
pub(crate) mod automation_store;
pub(crate) mod groups;
pub(crate) mod policy;
pub mod read;
pub(crate) mod service;
pub(crate) mod store;
pub(crate) mod tools;
pub(crate) mod work_store;

pub(crate) use store::BotStore;

use leveler_client_protocol::bot::{BotCandidate, BotResponse};

/// Domain failure mapped onto the protocol's typed error response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{message}")]
    Conflict {
        message: String,
        current_version: Option<u64>,
    },
    #[error("{message}")]
    Ambiguous {
        message: String,
        candidates: Vec<BotCandidate>,
    },
    #[error("{0}")]
    Blocked(String),
    #[error("{0}")]
    WrongWorkspace(String),
    #[error("{0}")]
    Internal(String),
}

impl BotError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn conflict(message: impl Into<String>, current_version: Option<u64>) -> Self {
        Self::Conflict {
            message: message.into(),
            current_version,
        }
    }

    pub fn blocked(message: impl Into<String>) -> Self {
        Self::Blocked(message.into())
    }

    pub fn wrong_workspace(message: impl Into<String>) -> Self {
        Self::WrongWorkspace(message.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid",
            Self::NotFound(_) => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::Ambiguous { .. } => "ambiguous",
            Self::Blocked(_) => "blocked",
            Self::WrongWorkspace(_) => "wrong_workspace",
            Self::Internal(_) => "internal",
        }
    }

    pub fn into_response(self) -> BotResponse {
        match self {
            Self::Ambiguous {
                message,
                candidates,
            } => BotResponse::Error {
                code: "ambiguous".into(),
                message,
                current_version: None,
                candidates,
            },
            Self::Conflict {
                message,
                current_version,
            } => BotResponse::Error {
                code: "conflict".into(),
                message,
                current_version,
                candidates: Vec::new(),
            },
            other => BotResponse::Error {
                code: other.code().into(),
                message: other.to_string(),
                current_version: None,
                candidates: Vec::new(),
            },
        }
    }
}

impl From<rusqlite::Error> for BotError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal(format!("bot store error: {error}"))
    }
}

impl From<std::io::Error> for BotError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(format!("bot file error: {error}"))
    }
}
