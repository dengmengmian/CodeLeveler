//! Wire projection for memory clients over the unified MindSpace memory.
//!
//! The client never reads the Vault directly: it lists memory notes through
//! the runtime, reads exactly one bounded Vault note for the preview pane, and
//! routes forget through the same tombstone authority the model uses.

use leveler_client_protocol::{UiMemoryActionResult, UiMemoryFileContent, UiMemoryStatus};
use leveler_core::SessionId;

use super::MemoryRuntime;

/// Failure category for local clients. The existing preview wire shape stays intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryReadFailure {
    Disabled,
    NotInitialized,
    InvalidPath,
    Unavailable,
    PermissionDenied,
    NotFound,
    ReadFailed,
}

impl MemoryReadFailure {
    /// Stable machine-readable error code shared across CLI, TUI, Desktop, and Host (S01/D03).
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NotInitialized => "not_initialized",
            Self::InvalidPath => "invalid_path",
            Self::Unavailable => "unavailable",
            Self::PermissionDenied => "permission_denied",
            Self::NotFound => "not_found",
            Self::ReadFailed => "read_failed",
        }
    }
}

impl MemoryRuntime {
    pub async fn read_note(
        &self,
        relative: &str,
    ) -> Result<UiMemoryFileContent, (MemoryReadFailure, String)> {
        self.read_note_for_session(None, relative).await
    }

    /// Read one memory note bound to an explicit caller session (or current
    /// workspace scope when `session` is `None`) using the shared MindSpace
    /// authorization authority (S02 / D07).
    pub async fn read_note_for_session(
        &self,
        session: Option<&str>,
        relative: &str,
    ) -> Result<UiMemoryFileContent, (MemoryReadFailure, String)> {
        let (mut file, failure) = self
            .mindspace_runtime()
            .read_memory_file_for_session(session, relative, false)
            .await;
        if let Some(error) = file.error.take() {
            return Err((failure.unwrap_or(MemoryReadFailure::ReadFailed), error));
        }
        Ok(file)
    }

    /// Trusted owner-management read across all scopes in the user's Vault
    /// (explicit owner action only; never exposed to model tools or arbitrary CLI paths).
    pub async fn read_note_as_owner(
        &self,
        relative: &str,
    ) -> Result<UiMemoryFileContent, (MemoryReadFailure, String)> {
        let (mut file, failure) = self
            .mindspace_runtime()
            .read_memory_file_for_session(None, relative, true)
            .await;
        if let Some(error) = file.error.take() {
            return Err((failure.unwrap_or(MemoryReadFailure::ReadFailed), error));
        }
        Ok(file)
    }

    /// Project the unified memory state plus one session's capture cursors.
    pub async fn ui_status(&self, session: Option<&SessionId>) -> UiMemoryStatus {
        self.mindspace_runtime().ui_memory_status(session).await
    }

    /// Read one memory note for a preview pane. `relative` is the Vault path
    /// shown by the memory list (`06-Memory/...`). `scope` is kept for wire
    /// compatibility and ignored: scope is derived from the path.
    pub async fn read_ui_file(&self, scope: &str, relative: &str) -> UiMemoryFileContent {
        self.read_ui_file_for_session(None, scope, relative).await
    }

    pub async fn read_ui_file_for_session(
        &self,
        session: Option<&str>,
        scope: &str,
        relative: &str,
    ) -> UiMemoryFileContent {
        let _ = scope;
        let (mut content, _) = self
            .mindspace_runtime()
            .read_memory_file_for_session(session, relative, false)
            .await;
        if content.scope.is_empty() {
            content.scope = scope.to_owned();
        }
        content
    }

    /// Forget the previewed memory note, bound to the hash the user saw.
    pub async fn forget_ui_file(
        &self,
        scope: &str,
        relative: &str,
        expected_hash: &str,
    ) -> UiMemoryActionResult {
        let _ = scope;
        self.mindspace_runtime()
            .forget_memory_file(relative, expected_hash)
            .await
    }
}
