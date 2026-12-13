//! `delete_file` — remove one workspace file under the same write contract as
//! the other file tools.
//!
//! A shell `rm` is outside the write scope, the checkpoint and the staleness
//! check. This tool keeps deletion on the host path: the path is resolved and
//! authorized, the bytes the caller is deleting must still be the bytes on
//! disk, and the checkpoint keeps the content for rollback. Directories are
//! refused; deleting a tree is not a single-file operation.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_context::Staleness;
use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};
use crate::workspace::{Commit, WorkspaceEditor};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Path to the file, relative to the workspace root (an approved absolute
    /// path is also accepted).
    path: String,
}

pub struct DeleteFileTool;

#[async_trait]
impl Tool for DeleteFileTool {
    fn name(&self) -> &'static str {
        "delete_file"
    }

    fn description(&self) -> &'static str {
        "Delete one existing workspace file. The file is read first and deleted \
         only if it is still the file this call observed; the checkpoint keeps \
         its content for rollback. Directories are refused — delete their files \
         individually. Use move_file when the file should continue to exist."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::closed_schema_of::<Input>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    fn mutates_files(&self) -> bool {
        true
    }

    fn approval_reason(&self, input: &serde_json::Value, context: &ToolContext) -> Option<String> {
        let path = input.get("path")?.as_str()?;
        crate::workspace::path_approval_reason(context, path, true)
    }

    async fn grant_bindings(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Result<Option<Vec<leveler_core::GrantBinding>>, String> {
        use leveler_core::Capability::{FilesystemDelete, FilesystemRead};
        let Some(path) = input.get("path").and_then(serde_json::Value::as_str) else {
            return Ok(None);
        };
        let bindings = crate::workspace::filesystem_grant_bindings(
            context,
            path,
            &[FilesystemRead, FilesystemDelete],
        )?;
        Ok((!bindings.is_empty()).then_some(bindings))
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: Input = super::parse_input(self.name(), input)?;
        let path = std::path::PathBuf::from(&input.path);
        if let Err(reason) = crate::memory_access::validate_read(&context, &path) {
            return Ok(ToolOutput::error(reason));
        }
        if crate::memory_access::owns_path(&context, &input.path) {
            return Ok(ToolOutput::error(format!(
                "{} is a memory file; delete it through the memory capability, not the \
                 workspace file tools — nothing was deleted.",
                input.path
            )));
        }
        if let Some(denied) = context.write_path_denied(&input.path) {
            return Ok(ToolOutput::error(denied));
        }
        let resolved = match context
            .execution_workspace()?
            .resolve_for_write(&input.path, &context.write_scope())
        {
            Ok(resolved) => resolved,
            Err(error) => return Ok(ToolOutput::error(error.to_string())),
        };
        let existing = match tokio::fs::read(&resolved).await {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ToolOutput::error(format!(
                    "cannot delete missing file {} — nothing was deleted.",
                    input.path
                )));
            }
            Err(error) => {
                return Ok(ToolOutput::error(format!(
                    "cannot read {} before deleting it: {error} — nothing was deleted.",
                    input.path
                )));
            }
        };
        let text = match String::from_utf8(existing.clone()) {
            Ok(text) => text,
            Err(_) => {
                return Ok(ToolOutput::error(format!(
                    "{} is not a UTF-8 text file; this tool deletes text files only — nothing \
                     was deleted.",
                    input.path
                )));
            }
        };
        if std::fs::metadata(&resolved)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false)
        {
            return Ok(ToolOutput::error(format!(
                "{} is a directory; delete_file removes one file — nothing was deleted.",
                input.path
            )));
        }
        match context
            .execution
            .file_state
            .staleness(&resolved, text.as_bytes())
        {
            Staleness::Changed => {
                return Ok(ToolOutput::error(format!(
                    "{} changed since you read it — nothing was deleted. Re-read it and \
                     confirm the file you mean.",
                    input.path
                )));
            }
            Staleness::Unchanged | Staleness::Unobserved => {}
        }
        match WorkspaceEditor::remove(&context, &resolved, &text).await? {
            Commit::Written => {}
            Commit::Stale => {
                return Ok(ToolOutput::error(format!(
                    "{} changed on disk while it was being deleted — nothing was deleted. \
                     Re-read it and try again.",
                    input.path
                )));
            }
            Commit::Rejected(message) => return Ok(ToolOutput::error(message)),
        }
        context.execution.file_state.forget(&resolved);
        Ok(ToolOutput::ok(format!("Deleted {}", input.path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(dir: &std::path::Path) -> ToolContext {
        let ws = leveler_execution::Workspace::new(dir).unwrap();
        ToolContext::new(ws, leveler_execution::PermissionProfile::FullAccess)
    }

    #[tokio::test]
    async fn deletes_the_observed_file_and_refuses_a_missing_one() {
        let dir =
            std::env::temp_dir().join(format!("leveler-delete-{}", crate::tools::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gone.txt"), "content\n").unwrap();
        let ctx = context(&dir);
        let out = DeleteFileTool
            .execute(
                serde_json::json!({"path": "gone.txt"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert!(!dir.join("gone.txt").exists());
        let missing = DeleteFileTool
            .execute(
                serde_json::json!({"path": "gone.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(missing.is_error, "{missing:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_directory_is_refused_without_removing_anything() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-delete-dir-{}",
            crate::tools::test_ordinal()
        ));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let ctx = context(&dir);
        let out = DeleteFileTool
            .execute(
                serde_json::json!({"path": "sub"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(dir.join("sub").is_dir());
        std::fs::remove_dir_all(&dir).ok();
    }
}
