//! `move_file` — rename one workspace file under the same write contract as
//! the other file tools.
//!
//! A shell `mv` is outside the write scope, the checkpoint and the staleness
//! check. This tool resolves and authorizes both paths, refuses to overwrite an
//! existing destination, and keeps the source bytes for rollback. It is a
//! file operation, not a directory tree move.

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
    /// Current path, relative to the workspace root (an approved absolute path
    /// is also accepted).
    from: String,
    /// New path, relative to the workspace root (an approved absolute path is
    /// also accepted). It must not exist.
    to: String,
}

pub struct MoveFileTool;

#[async_trait]
impl Tool for MoveFileTool {
    fn name(&self) -> &'static str {
        "move_file"
    }

    fn description(&self) -> &'static str {
        "Move or rename one existing UTF-8 text file inside the workspace. The \
         destination must not already exist. The source is read first and moved \
         only if it is still the file this call observed; the checkpoint keeps \
         its content for rollback. Directories are refused — move their files \
         individually."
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
        let from = input.get("from")?.as_str()?;
        let to = input.get("to")?.as_str()?;
        crate::workspace::path_approval_reason(context, from, true)
            .or_else(|| crate::workspace::path_approval_reason(context, to, true))
    }

    async fn grant_bindings(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Result<Option<Vec<leveler_core::GrantBinding>>, String> {
        use leveler_core::Capability::{FilesystemDelete, FilesystemRead, FilesystemWrite};
        let (Some(from), Some(to)) = (
            input.get("from").and_then(serde_json::Value::as_str),
            input.get("to").and_then(serde_json::Value::as_str),
        ) else {
            return Ok(None);
        };
        let mut bindings = crate::workspace::filesystem_grant_bindings(
            context,
            from,
            &[FilesystemRead, FilesystemDelete],
        )?;
        for binding in crate::workspace::filesystem_grant_bindings(context, to, &[FilesystemWrite])?
        {
            if !bindings.contains(&binding) {
                bindings.push(binding);
            }
        }
        Ok((!bindings.is_empty()).then_some(bindings))
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: Input = super::parse_input(self.name(), input)?;
        if input.from == input.to {
            return Ok(ToolOutput::error(
                "`from` and `to` are the same path — nothing was moved.",
            ));
        }
        let from_path = std::path::PathBuf::from(&input.from);
        let to_path = std::path::PathBuf::from(&input.to);
        for path in [&from_path, &to_path] {
            if let Err(reason) = crate::memory_access::validate_read(&context, path) {
                return Ok(ToolOutput::error(reason));
            }
        }
        if crate::memory_access::owns_path(&context, &input.from)
            || crate::memory_access::owns_path(&context, &input.to)
        {
            return Ok(ToolOutput::error(format!(
                "{} -> {} touches a memory file; memory paths are managed by the memory \
                 capability — nothing was moved.",
                input.from, input.to
            )));
        }
        for path in [&input.from, &input.to] {
            if let Some(denied) = context.write_path_denied(path) {
                return Ok(ToolOutput::error(denied));
            }
        }
        let source = match context
            .execution_workspace()?
            .resolve_for_write(&input.from, &context.write_scope())
        {
            Ok(resolved) => resolved,
            Err(error) => return Ok(ToolOutput::error(error.to_string())),
        };
        let destination = match context
            .execution_workspace()?
            .resolve_for_write(&input.to, &context.write_scope())
        {
            Ok(resolved) => resolved,
            Err(error) => return Ok(ToolOutput::error(error.to_string())),
        };
        let metadata = match std::fs::metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ToolOutput::error(format!(
                    "cannot move missing file {} — nothing was moved.",
                    input.from
                )));
            }
            Err(error) => {
                return Ok(ToolOutput::error(format!(
                    "cannot inspect {} before moving it: {error} — nothing was moved.",
                    input.from
                )));
            }
        };
        if metadata.is_dir() {
            return Ok(ToolOutput::error(format!(
                "{} is a directory; move_file moves one file — nothing was moved.",
                input.from
            )));
        }
        let bytes = match tokio::fs::read(&source).await {
            Ok(bytes) => bytes,
            Err(error) => {
                return Ok(ToolOutput::error(format!(
                    "cannot read {} before moving it: {error} — nothing was moved.",
                    input.from
                )));
            }
        };
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Ok(ToolOutput::error(format!(
                    "{} is not a UTF-8 text file; this tool moves text files only — nothing \
                     was moved.",
                    input.from
                )));
            }
        };
        match context
            .execution
            .file_state
            .staleness(&source, text.as_bytes())
        {
            Staleness::Changed => {
                return Ok(ToolOutput::error(format!(
                    "{} changed since you read it — nothing was moved. Re-read it and \
                     confirm the file you mean.",
                    input.from
                )));
            }
            Staleness::Unchanged | Staleness::Unobserved => {}
        }
        if destination.exists() {
            return Ok(ToolOutput::error(format!(
                "{} already exists — nothing was moved. Choose a new destination or delete \
                 the existing file first.",
                input.to
            )));
        }
        // Create the destination first: a failed create leaves the source in
        // place, and the checkpoint records the destination as absent. Only a
        // successful create makes removal of the source the next step.
        match WorkspaceEditor::create_with_permissions(
            &context,
            &destination,
            &text,
            Some(metadata.permissions()),
            false,
        )
        .await?
        {
            Commit::Written => {}
            Commit::Stale => {
                return Ok(ToolOutput::error(format!(
                    "{} appeared while this move was being committed — nothing was moved.",
                    input.to
                )));
            }
            Commit::Rejected(message) => return Ok(ToolOutput::error(message)),
        }
        match WorkspaceEditor::remove(&context, &source, &text).await? {
            Commit::Written => {}
            Commit::Stale => {
                return Ok(ToolOutput::error(format!(
                    "created {} but {} changed before it could be removed; the source is \
                     still there and no content was lost.",
                    input.to, input.from
                )));
            }
            Commit::Rejected(message) => {
                return Ok(ToolOutput::error(format!(
                    "created {} but could not remove {}: {message}. The source is still \
                     there and no content was lost.",
                    input.to, input.from
                )));
            }
        }
        context.execution.file_state.forget(&source);
        context
            .execution
            .file_state
            .record(&destination, text.as_bytes());
        Ok(ToolOutput::ok(format!(
            "Moved {} to {}",
            input.from, input.to
        )))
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
    async fn moves_the_file_and_refuses_an_existing_destination() {
        let dir =
            std::env::temp_dir().join(format!("leveler-move-{}", crate::tools::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("from.txt"), "content\n").unwrap();
        let ctx = context(&dir);
        let out = MoveFileTool
            .execute(
                serde_json::json!({"from": "from.txt", "to": "to.txt"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert!(!dir.join("from.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("to.txt")).unwrap(),
            "content\n"
        );

        std::fs::write(dir.join("again.txt"), "other\n").unwrap();
        let refused = MoveFileTool
            .execute(
                serde_json::json!({"from": "again.txt", "to": "to.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(refused.is_error, "{refused:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join("to.txt")).unwrap(),
            "content\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("again.txt")).unwrap(),
            "other\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_directory_is_refused_without_moving_anything() {
        let dir =
            std::env::temp_dir().join(format!("leveler-move-dir-{}", crate::tools::test_ordinal()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let ctx = context(&dir);
        let out = MoveFileTool
            .execute(
                serde_json::json!({"from": "sub", "to": "other"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(dir.join("sub").is_dir());
        assert!(!dir.join("other").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
