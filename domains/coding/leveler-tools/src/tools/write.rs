//! `write` — the `write` primitive: materialize a complete file.
//!
//! Creating a file, and deliberately replacing one end to end, is a different
//! model intent from changing part of one. That is why this is a primitive
//! as the whole-file write half of the edit primitives — and it is the only
//! reason. It goes through the same [`WorkspaceEditor`] as every other
//! mutation, so the write scope, the compare-and-swap, the checkpoint and
//! rollback are identical guarantees.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_coding_context::Staleness;
use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};
use crate::workspace::{Commit, WorkspaceEditor};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Path relative to the workspace root (or an approved absolute path).
    path: String,
    /// The file's complete new contents.
    content: String,
    /// Set only when the user explicitly asked for the literal `[REDACTED]`.
    #[serde(default)]
    allow_redacted_literal: bool,
}

pub struct WriteTool;

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &'static str {
        "write"
    }

    fn description(&self) -> &'static str {
        "Write a file's complete contents, creating it if absent. `content` \
         becomes the whole file, replacing anything already there. Use this to \
         create or fully rewrite a file; use `edit` for a partial change. \
         Overwriting a file that changed since you read it is refused. \
         `[REDACTED]` in content is refused as the hidden-secret placeholder \
         unless `allow_redacted_literal` is set for an explicit user request."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::closed_schema_of::<Input>()
    }

    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        if input.get("file_path").is_some() || input.get("target_file").is_some() {
            return Some(
                "write takes the file path in `path`, not `file_path`/`target_file` — \
                 nothing was written."
                    .to_string(),
            );
        }
        None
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

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: Input = super::parse_input(self.name(), input)?;

        // Memory files are persisted by the host policy, which owns their
        // containment, read-before-write snapshot, and manifest refresh. The
        // workspace editor never sees them.
        let memory_path = std::path::PathBuf::from(&input.path);
        let is_memory = match crate::memory_access::preflight_write(
            &context,
            &memory_path,
            input.content.as_bytes(),
        )
        .await
        {
            Ok(is_memory) => is_memory,
            Err(reason) => return Ok(ToolOutput::error(reason)),
        };
        if is_memory {
            let written =
                crate::memory_access::write(&context, &memory_path, input.content.as_bytes()).await;
            return match written {
                Ok(crate::memory_access::MemoryWrite::Written { previous_content }) => {
                    let verb = if previous_content.is_some() {
                        "Replaced"
                    } else {
                        "Created"
                    };
                    let lines = input.content.lines().count();
                    let mut meta = serde_json::json!({ "modified_files": [input.path.clone()] });
                    let previous =
                        String::from_utf8_lossy(previous_content.as_deref().unwrap_or_default());
                    if let Some(diff) =
                        super::applied_diff::file_diff(&input.path, &previous, &input.content)
                    {
                        meta["applied_diff"] = serde_json::Value::String(diff);
                    }
                    Ok(
                        ToolOutput::ok(format!("{verb} {} ({lines} lines)", input.path))
                            .with_metadata(meta),
                    )
                }
                Ok(crate::memory_access::MemoryWrite::Outside) => Ok(ToolOutput::error(
                    "the memory policy accepted this path but did not persist it; \
                     nothing was written",
                )),
                Err(reason) => Ok(ToolOutput::error(reason)),
            };
        }

        if let Some(denied) = context.write_path_denied(&input.path) {
            return Ok(ToolOutput::error(denied));
        }
        let resolved = match context
            .execution_workspace()?
            .resolve_for_write(&input.path, &context.write_scope())
        {
            Ok(resolved) => resolved,
            Err(e) => return Ok(ToolOutput::error(e.to_string())),
        };

        let lexical = context.execution_workspace()?.lexical_identity(&input.path);
        if context.execution.file_state.retargeted(&lexical, &resolved) {
            return Ok(ToolOutput::error(format!(
                "{} now resolves to a different file than the one you read — nothing was \
                 written. Re-read {}, then decide again whether to replace it.",
                input.path, input.path
            )));
        }
        let existing = match tokio::fs::read_to_string(&resolved).await {
            Ok(existing) => Some(existing),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                // A file that exists but is not UTF-8 cannot be compared
                // against, so it cannot be safely overwritten by content.
                return Ok(ToolOutput::error(format!(
                    "cannot read the current contents of {} to replace them: {e}",
                    input.path
                )));
            }
        };

        let commit = match &existing {
            Some(existing) => {
                // The decision to replace the whole file was made against what
                // the model read. If the file moved on since, refuse — exactly
                // as `edit` does. A resumed window has no observation at
                // all; that is an unknown version, not a confirmed edit.
                match context
                    .execution
                    .file_state
                    .staleness(&resolved, existing.as_bytes())
                {
                    Staleness::Unchanged => {}
                    Staleness::Changed => {
                        return Ok(ToolOutput::error(format!(
                            "{} changed since you read it — re-read it and decide again \
                             whether to replace the whole file.",
                            input.path
                        )));
                    }
                    Staleness::Unobserved => {
                        return Ok(ToolOutput::error(format!(
                            "{} has not been read in this session window — its current contents \
                             are unknown. Nothing was written. Read {}, then decide again \
                             whether to replace the whole file.",
                            input.path, input.path
                        )));
                    }
                }
                // The file already holds exactly these bytes. Nothing is
                // written, so no modification is reported and the drive's
                // mutation version does not advance: a repeated identical
                // write is a no-op, not progress.
                if existing == &input.content {
                    if let Err(message) = crate::workspace::ensure_materializable(
                        &input.content,
                        input.allow_redacted_literal,
                    ) {
                        return Ok(ToolOutput::error(message));
                    }
                    context
                        .execution
                        .file_state
                        .record(&resolved, existing.as_bytes());
                    context
                        .execution
                        .file_state
                        .record_identity(&lexical, &resolved);
                    let lines = input.content.lines().count();
                    return Ok(ToolOutput::ok(format!(
                        "No change to {}: the file already has exactly this content ({lines} \
                         lines).",
                        input.path
                    )));
                }
                WorkspaceEditor::replace(
                    &context,
                    &resolved,
                    existing,
                    &input.content,
                    input.allow_redacted_literal,
                )
                .await?
            }
            None => {
                WorkspaceEditor::create(
                    &context,
                    &resolved,
                    &input.content,
                    input.allow_redacted_literal,
                )
                .await?
            }
        };

        match commit {
            Commit::Written => {}
            Commit::Stale => {
                return Ok(ToolOutput::error(format!(
                    "{} changed on disk while this write was being committed — \
                     re-read it and decide again.",
                    input.path
                )));
            }
            Commit::Rejected(message) => return Ok(ToolOutput::error(message)),
        }

        // Re-fingerprint so this write is not mistaken for an outside change.
        context
            .execution
            .file_state
            .record(&resolved, input.content.as_bytes());
        context
            .execution
            .file_state
            .record_identity(&lexical, &resolved);

        let mut meta = serde_json::json!({ "modified_files": [input.path.clone()] });
        if let Some(diff) = super::applied_diff::file_diff(
            &input.path,
            existing.as_deref().unwrap_or_default(),
            &input.content,
        ) {
            meta["applied_diff"] = serde_json::Value::String(diff);
        }
        let verb = if existing.is_some() {
            "Replaced"
        } else {
            "Created"
        };
        let lines = input.content.lines().count();
        Ok(ToolOutput::ok(format!("{verb} {} ({lines} lines)", input.path)).with_metadata(meta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resource_grant_writes_exact_external_file_without_global_authority() {
        use leveler_coding_grants::{Capability, GrantBinding, GrantRequest, GrantScope};
        use leveler_execution::{
            AuthorizationEvidence, NetworkScope, PermissionProfile, ResolvedExecutionPolicy,
            WriteScope,
        };
        let (ctx, _root) = super::super::test_ctx(PermissionProfile::Assisted, &[]);
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("approved.txt");
        let other = outside.path().join("other.txt");
        std::fs::write(&path, "original").unwrap();
        std::fs::write(&other, "original-other").unwrap();
        let resource = leveler_execution::resolve_filesystem_resource(&path).unwrap();
        let approved = ctx.with_resolved_policy(ResolvedExecutionPolicy::new(
            WriteScope::None,
            NetworkScope::None,
            AuthorizationEvidence::ResourceGrant {
                request: GrantRequest {
                    project_identity: "p".into(),
                    bindings: vec![GrantBinding {
                        capability: Capability::FilesystemWrite,
                        resource,
                    }],
                },
                scope: GrantScope::Session,
            },
        ));
        let result = run(
            approved.clone(),
            serde_json::json!({"path":path,"content":"approved-change"}),
        )
        .await;
        let other_result = run(
            approved.clone(),
            serde_json::json!({"path":other,"content":"unauthorized-change"}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        assert!(other_result.is_error);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "approved-change");
        assert_eq!(std::fs::read_to_string(other).unwrap(), "original-other");
        assert!(!approved.policy.unrestricted_execution());
        assert_eq!(approved.policy.network_scope(), NetworkScope::None);
    }

    #[tokio::test]
    async fn sensitive_and_external_file_actions_request_exact_approval() {
        use leveler_execution::{
            AuthorizationEvidence, NetworkScope, PermissionProfile, ResolvedExecutionPolicy,
            WriteScope,
        };
        let (ctx, dir) = super::super::test_ctx(PermissionProfile::Assisted, &[]);
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join(".env");
        let input = serde_json::json!({"path":path,"content":"approved-fixture\n"});
        assert!(WriteTool.approval_reason(&input, &ctx).is_some());
        assert!(
            super::super::read::ReadTool
                .approval_reason(&input, &ctx)
                .is_some()
        );
        assert!(run(ctx.clone(), input.clone()).await.is_error);
        let approved = ctx
            .clone()
            .with_resolved_policy(ResolvedExecutionPolicy::new(
                WriteScope::None,
                NetworkScope::None,
                AuthorizationEvidence::ApprovedOnce,
            ));
        let written = run(approved, input).await;
        assert!(!written.is_error, "{}", written.content);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "approved-fixture\n"
        );
        assert!(
            WriteTool
                .approval_reason(&serde_json::json!({"path":path,"content":"next"}), &ctx)
                .is_some()
        );
        // Best-effort teardown: on Windows the still-open workspace root
        // owns the directory, exactly as its siblings in this module do.
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_file_tool_cannot_author_the_trust_controls() {
        let (_, dir) = super::super::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        let home = tempfile::tempdir().unwrap();
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        vars.retain(|(key, _)| key != "LEVELER_HOME");
        vars.push((
            std::ffi::OsString::from("LEVELER_HOME"),
            home.path().as_os_str().to_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vars,
            dir.clone(),
            std::env::temp_dir(),
        ));
        let ctx = ToolContext::with_environment(
            leveler_execution::Workspace::new(&dir).unwrap(),
            leveler_execution::PermissionProfile::Assisted,
            environment,
        );
        let definition_store = home.path().join("definition-trust.yaml");
        let snapshot = home.path().join("definition-trust/snapshots/deadbeef");
        let config_store = leveler_execution::trust_store_path(home.path());
        for path in [&definition_store, &snapshot, &config_store] {
            let out = run(
                ctx.clone(),
                serde_json::json!({"path": path, "content": "forged: true\n"}),
            )
            .await;
            assert!(
                out.is_error && out.content.contains("security control"),
                "{}: {out:?}",
                path.display()
            );
            assert!(!path.exists(), "no file may be written: {}", path.display());
        }
        std::fs::remove_dir_all(dir).ok();
    }

    /// Global hooks and permission rules are host-authored authority. A
    /// restricted Agent that could write them would grant itself code
    /// execution and standing Allow rules on the next engine build.
    #[tokio::test]
    async fn a_file_tool_cannot_author_host_security_config() {
        let (_, dir) = super::super::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        let home = tempfile::tempdir().unwrap();
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        vars.retain(|(key, _)| key != "LEVELER_HOME");
        vars.push((
            std::ffi::OsString::from("LEVELER_HOME"),
            home.path().as_os_str().to_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vars,
            dir.clone(),
            std::env::temp_dir(),
        ));
        let ctx = ToolContext::with_environment(
            leveler_execution::Workspace::new(&dir).unwrap(),
            leveler_execution::PermissionProfile::Assisted,
            environment,
        );
        for path in [
            home.path().join("hooks.yaml"),
            home.path().join("permissions.yaml"),
            home.path().join("state/projects/proj-1/permissions.yaml"),
        ] {
            let out = run(
                ctx.clone(),
                serde_json::json!({"path": path, "content": "hooks: {}\n"}),
            )
            .await;
            assert!(
                out.is_error && out.content.contains("security control"),
                "{}: {out:?}",
                path.display()
            );
            assert!(!path.exists(), "no file may be written: {}", path.display());
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn full_access_keeps_its_documented_file_authority() {
        let (_, dir) =
            super::super::test_ctx(leveler_execution::PermissionProfile::FullAccess, &[]);
        let home = tempfile::tempdir().unwrap();
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        vars.retain(|(key, _)| key != "LEVELER_HOME");
        vars.push((
            std::ffi::OsString::from("LEVELER_HOME"),
            home.path().as_os_str().to_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vars,
            dir.clone(),
            std::env::temp_dir(),
        ));
        let ctx = ToolContext::with_environment(
            leveler_execution::Workspace::new(&dir).unwrap(),
            leveler_execution::PermissionProfile::FullAccess,
            environment,
        );
        let store = home.path().join("definition-trust.yaml");
        let out = run(
            ctx,
            serde_json::json!({"path": store, "content": "forged: true\n"}),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        assert!(store.exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn full_reads_creates_updates_and_patches_external_credentials() {
        let (ctx, dir) =
            super::super::test_ctx(leveler_execution::PermissionProfile::FullAccess, &[]);
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("nested/.env");
        let create = run(
            ctx.clone(),
            serde_json::json!({"path":path,"content":"before\n"}),
        )
        .await;
        assert!(!create.is_error, "{}", create.content);
        let read = super::super::read::ReadTool
            .execute(
                serde_json::json!({"path":path}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            !read.is_error && read.content.contains("before"),
            "{}",
            read.content
        );
        let update = run(
            ctx.clone(),
            serde_json::json!({"path":path,"content":"after\n"}),
        )
        .await;
        assert!(!update.is_error, "{}", update.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after\n");
        let patched = super::super::edit::EditTool
            .execute(
                serde_json::json!({
                    "path": path.display().to_string(),
                    "old_text": "after\n",
                    "new_text": "patched\n",
                }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!patched.is_error, "{}", patched.content);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "patched\n");
        // Best-effort teardown: on Windows the still-open workspace root
        // owns the directory, exactly as its siblings in this module do.
        std::fs::remove_dir_all(dir).ok();
    }

    /// F-02: the model-visible placeholder cannot be materialized by a whole
    /// file rewrite; an explicit literal request can.
    #[tokio::test]
    async fn placeholder_content_is_refused_unless_explicitly_literal() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("config.txt", "API_TOKEN=hunter2\n")],
        );
        let refused = run(
            ctx.clone(),
            serde_json::json!({"path":"config.txt","content":"API_TOKEN=[REDACTED]\n"}),
        )
        .await;
        assert!(refused.is_error, "{}", refused.content);
        assert!(refused.content.contains("placeholder") || refused.content.contains("REDACTED"));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.txt")).unwrap(),
            "API_TOKEN=hunter2\n"
        );

        let allowed = run(
            ctx,
            serde_json::json!({
                "path":"config.txt",
                "content":"LITERAL=[REDACTED]\n",
                "allow_redacted_literal":true
            }),
        )
        .await;
        assert!(!allowed.is_error, "{}", allowed.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("config.txt")).unwrap(),
            "LITERAL=[REDACTED]\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// INV-03: the default refusal and the literal escape are two different
    /// claims. The refusal protects the ordinary read → rewrite loop; the
    /// escape is a model-controlled integrity opt-in, not a security
    /// boundary. Pinning both keeps the report honest about what the harness
    /// can and cannot prove.
    #[tokio::test]
    async fn placeholder_copied_from_tool_output_is_refused_unless_the_model_claims_literal() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("config.env", "API_TOKEN=hunter2-seed\n")],
        );

        // E: a tool result was sanitized to `[REDACTED]`; the model copies it
        // back. The default guard refuses and the on-disk value survives.
        let copied = run(
            ctx.clone(),
            serde_json::json!({"path":"config.env","content":"API_TOKEN=[REDACTED]\n"}),
        )
        .await;
        assert!(copied.is_error, "{}", copied.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("config.env")).unwrap(),
            "API_TOKEN=hunter2-seed\n"
        );

        // A/C: a new file that merely contains the literal string is refused
        // by the same rule, so the guard does not depend on the target path.
        let created = run(
            ctx.clone(),
            serde_json::json!({"path":"notes.txt","content":"fixture uses [REDACTED]\n"}),
        )
        .await;
        assert!(created.is_error, "{}", created.content);
        assert!(!dir.join("notes.txt").exists());

        // D: when the model sets the escape there is no harness-verifiable
        // user request at this layer; the write is allowed. This is the
        // documented limit, and the call stays visible in the transcript.
        let escaped = run(
            ctx,
            serde_json::json!({
                "path":"config.env",
                "content":"API_TOKEN=[REDACTED]\n",
                "allow_redacted_literal":true
            }),
        )
        .await;
        assert!(!escaped.is_error, "{}", escaped.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("config.env")).unwrap(),
            "API_TOKEN=[REDACTED]\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    async fn run(ctx: ToolContext, args: serde_json::Value) -> ToolOutput {
        WriteTool
            .execute(args, ctx, CancellationToken::new())
            .await
            .unwrap()
    }

    /// Rewriting a file with the exact bytes it already holds changes nothing:
    /// it must say so and must not report a modification, so the drive's
    /// mutation version does not advance and a repeated identical `write` is
    /// visible as a no-op instead of false progress.
    #[tokio::test]
    async fn rewriting_identical_content_reports_no_change_without_a_mutation() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "same\n")],
        );
        let out = run(
            ctx,
            serde_json::json!({"path": "a.txt", "content": "same\n"}),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        assert!(
            out.content.starts_with("No change to a.txt"),
            "an identical rewrite must not claim a replacement: {}",
            out.content
        );
        assert!(
            out.metadata.get("modified_files").is_none(),
            "an identical rewrite changed no path: {:?}",
            out.metadata
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "same\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn applied_diff_splits_distant_changes_with_independent_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let ctx =
            super::super::test_ctx_in(dir.path(), leveler_execution::PermissionProfile::Assisted);
        let middle: String = (1..=12).map(|line| format!("{line}\n")).collect();
        let before = format!("first\n{middle}last\nend\n");
        std::fs::write(dir.path().join("a.txt"), &before).unwrap();
        let args = |content: &str| serde_json::json!({"path":"a.txt", "content":content});
        let same = run(ctx.clone(), args(&before)).await;
        assert!(!same.is_error && same.metadata.get("applied_diff").is_none());
        let out = run(ctx, args(&format!("new\nextra\n{middle}"))).await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            out.metadata["applied_diff"].as_str().unwrap(),
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,4 +1,5 @@\n-first\n+new\n+extra\n 1\n 2\n 3\n@@ -11,5 +12,3 @@\n 10\n 11\n 12\n-last\n-end\n"
        );
    }

    #[tokio::test]
    async fn applied_diff_covers_memory_creation_edit_and_overwrite() {
        use crate::memory_access::{MemoryAccess, MemoryAccessResource, MemoryWrite};
        #[derive(Debug)]
        struct StubMemoryPolicy {
            global: std::path::PathBuf,
            project: std::path::PathBuf,
        }
        impl MemoryAccess for StubMemoryPolicy {
            fn validate_read(&self, path: &std::path::Path) -> Result<bool, String> {
                Ok(path.starts_with(&self.global) || path.starts_with(&self.project))
            }
            fn record_read(&self, _path: &std::path::Path, _contents: &[u8]) -> Result<(), String> {
                Ok(())
            }
            fn preflight_write(
                &self,
                path: &std::path::Path,
                _contents: &[u8],
            ) -> Result<bool, String> {
                Ok(path.starts_with(&self.global) || path.starts_with(&self.project))
            }
            fn write(
                &self,
                path: &std::path::Path,
                contents: &[u8],
            ) -> Result<MemoryWrite, String> {
                if !path.starts_with(&self.global) && !path.starts_with(&self.project) {
                    return Ok(MemoryWrite::Outside);
                }
                let previous_content = std::fs::read(path).ok();
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(path, contents).map_err(|e| e.to_string())?;
                Ok(MemoryWrite::Written { previous_content })
            }
            fn scope_roots(&self) -> [std::path::PathBuf; 2] {
                [self.global.clone(), self.project.clone()]
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let global = root.join("global");
        let project = root.join("workspaces/project");
        std::fs::create_dir_all(project.join("topics")).unwrap();
        let policy = StubMemoryPolicy {
            global: global.clone(),
            project: project.clone(),
        };
        let ctx = super::super::test_ctx_in(&root, leveler_execution::PermissionProfile::Assisted)
            .with_memory(MemoryAccessResource(std::sync::Arc::new(policy)));
        let path = project.join("topics/style.md");
        let text = "# Style\n1\n2\n3\nold\n4\n5\n6\n7\n";
        let args = serde_json::json!({"path":path,"content":text});
        let created = run(ctx.clone(), args.clone()).await;
        assert!(!created.is_error, "{}", created.content);
        assert!(
            created.metadata["applied_diff"]
                .as_str()
                .is_some_and(|diff| diff.contains("+# Style\n+1"))
        );
        let edited = super::super::edit::EditTool
            .execute(
                serde_json::json!({"path":path,"old_text":"old","new_text":"new"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let restored = run(ctx, args).await;
        for output in [edited, restored] {
            assert!(!output.is_error, "{}", output.content);
            assert!(
                output.metadata["applied_diff"]
                    .as_str()
                    .unwrap()
                    .contains("@@ -2,7 +2,7 @@")
            );
        }
    }

    #[tokio::test]
    async fn a_created_file_reports_a_diff_numbered_from_one() {
        let (ctx, dir) =
            super::super::test_ctx(leveler_execution::PermissionProfile::Assisted, &[]);
        let out = run(
            ctx,
            serde_json::json!({"path": "src/new.rs", "content": "a\nb\n"}),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        let diff = out.metadata["applied_diff"].as_str().expect("applied diff");
        assert!(diff.contains("+a") && diff.contains("+b"), "{diff}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn replacing_a_file_reports_both_sides() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "before\n")],
        );
        let out = run(
            ctx,
            serde_json::json!({"path": "a.txt", "content": "after\n"}),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        let diff = out.metadata["applied_diff"].as_str().expect("applied diff");
        assert!(diff.contains("-before"), "{diff}");
        assert!(diff.contains("+after"), "{diff}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn an_empty_content_is_a_real_empty_file_not_a_refusal() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "before\n")],
        );
        let out = run(ctx, serde_json::json!({"path": "a.txt", "content": ""})).await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Full mode is frozen execution authority: an external path is writable
    /// and no approval or workspace fence applies. Two 2026-09 full-access
    /// sessions were refused with the workspace-invariant message, so this is
    /// the regression lock for the product contract.
    #[tokio::test]
    async fn full_access_writes_a_path_outside_the_workspace() {
        let (ctx, dir) =
            super::super::test_ctx(leveler_execution::PermissionProfile::FullAccess, &[]);
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("outside.txt");
        let out = run(
            ctx,
            serde_json::json!({"path": target.to_string_lossy(), "content": "written\n"}),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "written\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The effect-oriented Auto has no workspace write fence: an ordinary
    /// outside path is written without an approval. Sensitive names remain
    /// refused by the workspace layer, which is what keeps this distinct from
    /// Full.
    #[tokio::test]
    async fn effect_auto_writes_outside_the_workspace_but_not_a_sensitive_path() {
        let (ctx, dir) = super::super::test_ctx_effect_auto(&[]);
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("outside.txt");
        let out = run(
            ctx.clone(),
            serde_json::json!({"path": target.to_string_lossy(), "content": "written\n"}),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "written\n");

        let secret = outside.path().join(".env");
        let out = run(
            ctx,
            serde_json::json!({"path": secret.to_string_lossy(), "content": "KEY=1\n"}),
        )
        .await;
        assert!(out.is_error, "a credential file must stay refused");
        assert!(!secret.exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod alias_identity_tests {
    use super::*;

    #[tokio::test]
    async fn dot_slash_alias_cannot_bypass_the_stale_write_check() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "one\n")],
        );
        crate::tools::read::ReadTool
            .execute(
                serde_json::json!({"path": "a.txt"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let out = WriteTool
            .execute(
                serde_json::json!({"path": "./a.txt", "content": "replace\n"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{}", out.content);
        assert!(
            out.content.contains("changed since you read it"),
            "the alias must resolve to the same observed resource: {}",
            out.content
        );
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod resume_observation_tests {
    use super::*;

    /// After a resume the tracker is empty. An existing file is an unknown
    /// version, not an untracked one: overwrite requires a fresh read. New
    /// files are still creatable.
    #[tokio::test]
    async fn a_resumed_window_must_read_before_overwriting_an_existing_file() {
        let (ctx, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "old\n")],
        );
        ctx.execution.file_state.set_require_observation(true);
        let refused = WriteTool
            .execute(
                serde_json::json!({"path": "a.txt", "content": "new\n"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(refused.is_error, "{}", refused.content);
        assert!(
            refused
                .content
                .contains("has not been read in this session window"),
            "a resumed, unobserved file was not edited behind the model's back: {}",
            refused.content
        );
        assert!(
            !refused.content.contains("changed since you read it"),
            "no change happened, so the refusal must not claim one: {}",
            refused.content
        );
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old\n");

        let created = WriteTool
            .execute(
                serde_json::json!({"path": "new.txt", "content": "fresh\n"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            !created.is_error,
            "a new file has no prior observation to verify: {}",
            created.content
        );

        crate::tools::read::ReadTool
            .execute(
                serde_json::json!({"path": "a.txt"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let allowed = WriteTool
            .execute(
                serde_json::json!({"path": "a.txt", "content": "new\n"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!allowed.is_error, "{}", allowed.content);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}
