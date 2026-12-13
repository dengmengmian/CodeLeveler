//! `find_files` — the `find` primitive: locate paths by glob.
//!
//! One meaning for one invocation. The pattern is always a glob, the candidate
//! set always comes from the same in-process traversal, and neither depends on
//! whether Git is installed or whether this directory is a repository.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};
use crate::workspace::{SearchError, WorkspaceSearch};

const DEFAULT_LIMIT: usize = 100;
const HARD_LIMIT: usize = 1000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Glob over file paths, e.g. `**/*.rs` or `Cargo.toml`.
    pattern: String,
    /// Optional directory to search below, relative to the workspace root (or
    /// an absolute path). Defaults to the workspace root.
    #[serde(default)]
    path: Option<String>,
    /// Maximum results (default 100, hard cap 1000).
    #[serde(default)]
    limit: Option<usize>,
}

pub struct FindFilesTool;

#[async_trait]
impl Tool for FindFilesTool {
    fn name(&self) -> &'static str {
        "find_files"
    }

    fn description(&self) -> &'static str {
        "Find files by path. `pattern` is a glob: a pattern with no `/` matches \
         the file name at any depth (`Cargo.toml`, `*.rs`), and a pattern \
         containing `/` matches the path relative to the search root \
         (`src/**/*.rs`). It is never a substring match. Results are paths \
         relative to the workspace root. This tool does not search file \
         contents and does not list only the direct children of one directory."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::closed_schema_of::<Input>()
    }

    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        if input.get("max_results").is_some() {
            return Some(
                "find_files takes the result bound in `limit`, not `max_results` — nothing was \
                 searched."
                    .to_string(),
            );
        }
        None
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    /// Pure in-process traversal: no write, no subprocess, no language
    /// server, no network. Re-running it after a crash changes nothing.
    fn replay_is_side_effect_free(&self) -> bool {
        true
    }

    fn supports_parallel(&self) -> bool {
        true
    }

    fn approval_reason(&self, input: &serde_json::Value, context: &ToolContext) -> Option<String> {
        let path = input.get("path")?.as_str()?;
        crate::workspace::path_approval_reason(context, path, false)
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: Input = super::parse_input(self.name(), input)?;
        let base_label = input.path.as_deref().unwrap_or(".");
        let workspace = context.execution_workspace()?;
        let base = workspace.resolve_for_read(base_label)?;
        if let Some(reason) = context.security_control_read_denied(&base.to_string_lossy()) {
            return Ok(ToolOutput::error(reason));
        }
        let confine = workspace.reads_confined().then(|| workspace.clone());
        if let Err(reason) = crate::memory_access::validate_read(&context, &base) {
            return Ok(ToolOutput::error(reason));
        }
        let limit = input.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, HARD_LIMIT);

        let mut found = match WorkspaceSearch::find(
            &base,
            context.require_workspace()?.root(),
            &input.pattern,
            limit,
            confine,
            &cancellation,
        )
        .await
        {
            Ok(found) => found,
            Err(SearchError::NotDirectory) => {
                return Ok(ToolOutput::error(crate::recoverable::path_not_directory(
                    base_label,
                )));
            }
            Err(SearchError::InvalidGlob { pattern, message }) => {
                return Ok(ToolOutput::error(format!(
                    "`{pattern}` is not a valid glob: {message}"
                )));
            }
            Err(SearchError::Cancelled) => return Ok(ToolOutput::error("find_files cancelled")),
            Err(other) => return Err(ToolError::Io(format!("find {base_label}: {other:?}"))),
        };

        // Never surface an approval-bound skill file as if it were an ordinary
        // search hit; `load_skill` is the verified channel.
        found
            .paths
            .retain(|path| context.skill_content_read_denied(&path.0).is_none());

        let mut body = if found.paths.is_empty() {
            "(no matching files)\n".to_string()
        } else {
            let mut body = String::new();
            for path in &found.paths {
                body.push_str(&path.0);
                body.push('\n');
            }
            body
        };
        if found.omitted > 0 {
            body.push_str(&format!(
                "… [{} more matches not shown; raise limit or narrow pattern/path]\n",
                found.omitted
            ));
        }
        Ok(ToolOutput::ok(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, ToolContext) {
        let dir = tempfile::Builder::new()
            .prefix("leveler-find-")
            .tempdir()
            .unwrap();
        std::fs::create_dir_all(dir.path().join("src/inner")).unwrap();
        std::fs::write(dir.path().join("src/inner/parser.rs"), "").unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "").unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        let ws = leveler_execution::Workspace::new(dir.path()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::RequestApproval);
        (dir, ctx)
    }

    async fn find(ctx: &ToolContext, args: serde_json::Value) -> ToolOutput {
        FindFilesTool
            .execute(args, ctx.clone(), CancellationToken::new())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_bare_name_glob_matches_at_any_depth() {
        let (_dir, ctx) = workspace();
        let out = find(&ctx, serde_json::json!({"pattern": "parser.rs"})).await;
        assert_eq!(out.content, "src/inner/parser.rs\n");
    }

    #[tokio::test]
    async fn a_slashed_glob_matches_the_relative_path() {
        let (_dir, ctx) = workspace();
        let out = find(&ctx, serde_json::json!({"pattern": "src/*.rs"})).await;
        assert_eq!(out.content, "src/lib.rs\n");
    }

    /// Paths come back relative to the workspace root, so the model can hand
    /// one straight to `read_file` without reconstructing the prefix it
    /// searched under.
    #[tokio::test]
    async fn results_are_relative_to_the_workspace_root_not_the_search_root() {
        let (_dir, ctx) = workspace();
        let out = find(&ctx, serde_json::json!({"pattern": "*.rs", "path": "src"})).await;
        assert!(out.content.contains("src/lib.rs"), "{}", out.content);
        assert!(
            out.content.contains("src/inner/parser.rs"),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn an_invalid_glob_names_the_constraint() {
        let (_dir, ctx) = workspace();
        let out = find(&ctx, serde_json::json!({"pattern": "src/["})).await;
        assert!(out.is_error);
        assert!(out.content.contains("not a valid glob"), "{}", out.content);
    }

    /// The retired `max_results` spelling is not a second parameter. A call
    /// carrying it is refused by name instead of silently using the default.
    #[tokio::test]
    async fn the_retired_max_results_name_is_refused() {
        let (_dir, ctx) = workspace();
        let error = FindFilesTool
            .execute(
                serde_json::json!({"pattern": "**/*", "max_results": 1}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .expect_err("an undeclared field is a contract error");
        assert!(format!("{error}").contains("max_results"), "{error}");
    }

    /// `find_files` must not name an approval-bound skill file as an ordinary
    /// hit; the verified package loader is the only channel.
    #[tokio::test]
    async fn a_skill_reference_path_is_not_listed() {
        let dir = tempfile::Builder::new()
            .prefix("leveler-find-skill-")
            .tempdir()
            .unwrap();
        let reference = dir.path().join(".codex/skills/demo/references/guide.md");
        std::fs::create_dir_all(reference.parent().unwrap()).unwrap();
        std::fs::write(&reference, "guide\n").unwrap();
        std::fs::write(dir.path().join("ordinary.md"), "ordinary\n").unwrap();
        let ws = leveler_execution::Workspace::new(dir.path()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::RequestApproval);
        let out = find(&ctx, serde_json::json!({"pattern": "**/*.md"})).await;
        assert!(out.content.contains("ordinary.md"), "{}", out.content);
        assert!(!out.content.contains("guide.md"), "{}", out.content);
    }
}
