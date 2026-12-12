//! `apply_patch` — apply a restricted `*** Begin Patch` document (spec §18.3).
//!
//! Planning is all-or-nothing: every change is resolved and computed in memory
//! first, so a hunk that fails to match aborts the whole patch without touching
//! the filesystem. Checkpoints are handled before the first write.

use std::path::PathBuf;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_context::Staleness;
use leveler_execution::RiskLevel;

use super::applied_diff::{self, AppliedHunk};
use super::patch::{FileChange, apply_update_located, parse_patch};
use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

/// The exact grammar, with an example. A structured edit format has to be
/// stated precisely or it is not a contract; unified diff is accepted as a
/// compatibility adapter.
const DESCRIPTION: &str = r#"Edit workspace files with this patch document:

*** Begin Patch
<one or more file sections>
*** End Patch

File section headers (the leading '*** ' is REQUIRED):
  *** Add File: <path>       -> then every new line prefixed with '+'
  *** Delete File: <path>    -> no body
  *** Update File: <path>    -> then hunks; may be followed by '*** Move to: <newpath>'

In an Update File hunk, prefix EVERY line:
  ' ' (space) = unchanged context line to keep
  '-'         = line to remove
  '+'         = line to add
Include 2-3 unchanged context lines around the edit so it can be located. The
context and '-' lines must match the file EXACTLY (copy them; do not retype).
When those lines are not unique in the file, add an anchor line '@@ <label>'
before the hunk naming an enclosing line (e.g. '@@ fn handle_request') so the
hunk is located inside that scope:
  @@ fn handle_request
       let body = ...
  -    parse(body)
  +    parse(body)?
To append new lines at the end of a file, use a hunk with only '+' lines and no
context (no '@@', no ' '/'-' lines).
Unified diff is also accepted for simple add/update/delete patches (`--- a/file`,
`+++ b/file`, `@@ -1,3 +1,3 @@`). Search/replace blocks and merge-conflict
markers ('=======', '<<<<<<<', '>>>>>>>') are not a patch. A markdown code
fence is not part of the patch. Paths are relative to the workspace root.

Example (add a function after an existing one):

*** Begin Patch
*** Update File: src/lib.rs
 pub fn add(a: i32, b: i32) -> i32 {
     a + b
 }
+
+pub fn subtract(a: i32, b: i32) -> i32 {
+    a - b
+}
*** End Patch

Every hunk is planned before the first write, so a hunk that fails to match
fails the whole call and nothing is written. Commits use compare-and-swap; if a
later commit conflicts, earlier commits are rolled back without overwriting the
conflicting writer, and a rollback conflict is surfaced loudly.

[REDACTED] in a new line or Add File is refused because it is the runtime's
placeholder for a hidden secret, not file bytes. Set
allow_redacted_literal: true only when the user explicitly asked for that
literal text."#;

#[derive(Debug, Deserialize, JsonSchema)]
struct Input {
    /// The full patch document, starting with `*** Begin Patch`. Required. This
    /// is the only field read as a patch document; a document placed under
    /// `input` or any other key is refused.
    patch: String,
    /// Set only when the user explicitly asked for the literal text
    /// [REDACTED] in a new line or new file. Defaults to false.
    #[serde(default)]
    allow_redacted_literal: bool,
}

/// Whether a string is the documented patch grammar rather than an ordinary
/// argument. Used only to name a misplaced document in a refusal.
fn looks_like_patch_document(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("*** Begin Patch") || text.starts_with("--- ")
}

/// Field names come from the caller. Keep the refusal one line and bounded.
fn display_key(key: &str) -> String {
    let mut shown: String = key
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(40)
        .collect();
    if key.chars().count() > 40 {
        shown.push('…');
    }
    shown
}

/// A resolved filesystem operation, computed before anything is written.
enum Op {
    /// Update an existing file in place: commit compares the on-disk bytes
    /// against `expected` (what the plan phase read) before swapping in
    /// `content`, so a concurrent writer can't be silently clobbered.
    Replace {
        path: PathBuf,
        expected: String,
        content: String,
    },
    /// Create a new file (`Add File`, or an `Update … Move to:` destination):
    /// no prior version to match against.
    Create { path: PathBuf, content: String },
    Remove {
        path: PathBuf,
        expected: String,
        permissions: std::fs::Permissions,
    },
}

/// A memory-file change resolved and preflighted before any write. The host
/// memory policy owns these paths, so they never enter the workspace plan or
/// commit engine.
struct MemoryPatch {
    path: String,
    resolved: PathBuf,
    content: String,
}

enum Applied {
    Replaced {
        path: PathBuf,
        before: String,
        after: String,
        receipt: Option<leveler_core::ResourceIdentity>,
    },
    Created {
        path: PathBuf,
        content: String,
        receipt: Option<leveler_core::ResourceIdentity>,
    },
    Removed {
        path: PathBuf,
        content: String,
        permissions: std::fs::Permissions,
        receipt: Option<leveler_core::ResourceIdentity>,
    },
}

enum CommitFailure {
    Model(String),
    Infrastructure(ToolError),
}

/// Read the committed bytes back and compare them with what the patch said it
/// wrote. The CAS already proves the pre-image; this proves the post-image.
/// Without it a reported success means "the call did not error", not "the
/// change is on disk" — the distinction the R011 transcript got wrong.
async fn verify_written(path: &PathBuf, expected: &str) -> Result<(), ToolError> {
    match tokio::fs::read_to_string(path).await {
        Ok(actual) if actual == expected => Ok(()),
        Ok(_) => Err(ToolError::Io(format!(
            "write verification failed for {}: the file does not match the content this patch \
             committed — a concurrent writer may have replaced it",
            path.display()
        ))),
        Err(error) => Err(ToolError::Io(format!(
            "write verification failed for {}: {error}",
            path.display()
        ))),
    }
}

async fn verify_removed(path: &PathBuf) -> Result<(), ToolError> {
    match tokio::fs::symlink_metadata(path).await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(ToolError::Io(format!(
            "delete verification failed for {}: the path still exists after the commit",
            path.display()
        ))),
        Err(error) => Err(ToolError::Io(format!(
            "delete verification failed for {}: {error}",
            path.display()
        ))),
    }
}

async fn commit_op(
    context: &ToolContext,
    op: Op,
    allow_redacted_literal: bool,
) -> Result<Applied, CommitFailure> {
    match op {
        Op::Replace {
            path,
            expected,
            content,
        } => match crate::workspace::WorkspaceEditor::replace(
            context,
            &path,
            &expected,
            &content,
            allow_redacted_literal,
        )
        .await
        {
            Ok(crate::workspace::Commit::Written(receipt)) => Ok(Applied::Replaced {
                path,
                before: expected,
                after: content,
                receipt,
            }),
            Ok(crate::workspace::Commit::Stale) => Err(CommitFailure::Model(format!(
                "{} changed on disk between planning and writing this patch — another process or \
                 command edited it. Re-read it and rebuild the patch against what is there now.",
                path.display()
            ))),
            Ok(crate::workspace::Commit::Rejected(message)) => Err(CommitFailure::Model(message)),
            Err(error) => Err(CommitFailure::Infrastructure(error)),
        },
        Op::Create { path, content } => {
            match crate::workspace::WorkspaceEditor::create(
                context,
                &path,
                &content,
                allow_redacted_literal,
            )
            .await
            {
                Ok(crate::workspace::Commit::Written(receipt)) => Ok(Applied::Created {
                    path,
                    content,
                    receipt,
                }),
                Ok(crate::workspace::Commit::Stale) => Err(CommitFailure::Model(format!(
                    "{} was created by another writer while this patch was being committed",
                    path.display()
                ))),
                Ok(crate::workspace::Commit::Rejected(message)) => {
                    Err(CommitFailure::Model(message))
                }
                Err(error) => Err(CommitFailure::Infrastructure(error)),
            }
        }
        Op::Remove {
            path,
            expected,
            permissions,
        } => match crate::workspace::WorkspaceEditor::remove(context, &path, &expected).await {
            Ok(crate::workspace::Commit::Written(receipt)) => Ok(Applied::Removed {
                path,
                content: expected,
                permissions,
                receipt,
            }),
            Ok(crate::workspace::Commit::Stale) => Err(CommitFailure::Model(format!(
                "{} changed on disk between planning and deleting it — another process or \
                     command edited it. Re-read it and rebuild the patch against what is there now.",
                path.display()
            ))),
            Ok(crate::workspace::Commit::Rejected(message)) => Err(CommitFailure::Model(message)),
            Err(error) => Err(CommitFailure::Infrastructure(error)),
        },
    }
}

async fn rollback_applied(context: &ToolContext, applied: &[Applied]) -> Result<(), ToolError> {
    for operation in applied.iter().rev() {
        let (target, receipt) = match operation {
            Applied::Replaced { path, receipt, .. }
            | Applied::Created { path, receipt, .. }
            | Applied::Removed { path, receipt, .. } => (path, receipt),
        };
        let rollback_context;
        let context = if let Some(request) = context.policy.resource_grant() {
            let receipt = receipt.as_ref().ok_or_else(|| {
                ToolError::Io("resource rollback has no descriptor mutation receipt".into())
            })?;
            let current =
                leveler_execution::resolve_filesystem_resource(target).map_err(ToolError::Io)?;
            if &current != receipt {
                return Err(ToolError::Io(
                    "rollback refused: target no longer matches this call's mutation receipt"
                        .into(),
                ));
            }
            use leveler_core::{Capability, GrantBinding, GrantRequest, GrantScope};
            let bindings = [
                Capability::FilesystemRead,
                Capability::FilesystemWrite,
                Capability::FilesystemDelete,
                Capability::CredentialRawRead,
                Capability::CredentialRawWrite,
            ]
            .into_iter()
            .map(|capability| GrantBinding {
                capability,
                resource: receipt.clone(),
            })
            .collect();
            rollback_context = context.clone().with_resolved_policy(
                leveler_execution::ResolvedExecutionPolicy::new(
                    context.write_scope(),
                    context.policy.network_scope(),
                    leveler_execution::AuthorizationEvidence::ResourceGrant {
                        request: GrantRequest {
                            project_identity: request.project_identity.clone(),
                            bindings,
                        },
                        scope: GrantScope::Once,
                    },
                ),
            );
            &rollback_context
        } else {
            context
        };
        let (path, outcome) = match operation {
            Applied::Replaced {
                path,
                before,
                after,
                ..
            } => (
                path,
                crate::workspace::WorkspaceEditor::replace(context, path, after, before, true)
                    .await?,
            ),
            Applied::Created { path, content, .. } => (
                path,
                crate::workspace::WorkspaceEditor::remove(context, path, content).await?,
            ),
            Applied::Removed {
                path,
                content,
                permissions,
                ..
            } => (
                path,
                crate::workspace::WorkspaceEditor::create_with_permissions(
                    context,
                    path,
                    content,
                    Some(permissions.clone()),
                    true,
                )
                .await?,
            ),
        };
        match outcome {
            crate::workspace::Commit::Written(_) => {}
            crate::workspace::Commit::Stale => {
                return Err(ToolError::Io(format!(
                    "rollback refused to overwrite a concurrent change at {}",
                    path.display()
                )));
            }
            crate::workspace::Commit::Rejected(message) => {
                return Err(ToolError::Io(format!(
                    "rollback rejected {}: {message}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

pub struct ApplyPatchTool;

#[async_trait]
impl Tool for ApplyPatchTool {
    fn name(&self) -> &'static str {
        "apply_patch"
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> serde_json::Value {
        super::schema_of::<Input>()
    }

    /// The model-visible edit interface is `edit_file`. The patch document
    /// stays dispatchable for historical sessions and explicit legacy agent
    /// definitions, which keep the grammar they were written against.
    fn model_visible(&self) -> bool {
        false
    }

    /// A real session sent the patch document under `input` twice. The bare
    /// schema error named the missing property but not the document sitting
    /// under the wrong key. Name both; never move the document and execute it.
    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        if input.get("patch").is_some() {
            // Present (string or not): the executor or the schema's type error
            // owns the next decision.
            return None;
        }
        let misnamed = input.as_object().and_then(|object| {
            object.iter().find_map(|(key, value)| {
                let text = value.as_str()?;
                looks_like_patch_document(text).then_some(key.as_str())
            })
        });
        Some(match misnamed {
            Some(key) => format!(
                "apply_patch requires the patch document in `patch`; this call put a patch \
                 document in `{}`. Nothing was executed. Re-issue the call with the same \
                 document as the value of `patch`: {{\"patch\": \"*** Begin Patch\\n...\"}}. \
                 The document is never read from any other field.",
                display_key(key)
            ),
            None => "apply_patch requires `patch`: the full patch document starting with \
                     `*** Begin Patch` and ending with `*** End Patch`. This call did not \
                     contain one, so nothing was executed."
                .to_string(),
        })
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    fn mutates_files(&self) -> bool {
        true
    }

    fn approval_reason(&self, input: &serde_json::Value, context: &ToolContext) -> Option<String> {
        if context.policy.unrestricted_execution() {
            return None;
        }
        let patch = input.get("patch")?.as_str()?;
        let changes = parse_patch(patch).ok()?;
        for change in changes {
            let (path, destination) = match change {
                FileChange::Add { path, .. } | FileChange::Delete { path } => (path, None),
                FileChange::Update { path, move_to, .. } => (path, move_to),
            };
            if let Some(reason) = crate::workspace::path_approval_reason(context, &path, true) {
                return Some(reason);
            }
            if let Some(destination) = destination
                && let Some(reason) =
                    crate::workspace::path_approval_reason(context, &destination, true)
            {
                return Some(reason);
            }
        }
        None
    }

    async fn grant_bindings(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Result<Option<Vec<leveler_core::GrantBinding>>, String> {
        use leveler_core::Capability::{FilesystemDelete, FilesystemRead, FilesystemWrite};
        let Some(patch) = input.get("patch").and_then(serde_json::Value::as_str) else {
            return Ok(None);
        };
        let Ok(changes) = parse_patch(patch) else {
            return Ok(None);
        };
        let mut bindings = Vec::new();
        for change in changes {
            let effects = match change {
                FileChange::Add { path, .. } => vec![(path, vec![FilesystemWrite])],
                FileChange::Delete { path } => vec![(path, vec![FilesystemRead, FilesystemDelete])],
                FileChange::Update {
                    path,
                    move_to: None,
                    ..
                } => vec![(path, vec![FilesystemRead, FilesystemWrite])],
                FileChange::Update {
                    path,
                    move_to: Some(destination),
                    ..
                } => vec![
                    (path, vec![FilesystemRead, FilesystemDelete]),
                    (destination, vec![FilesystemWrite]),
                ],
            };
            for (path, capabilities) in effects {
                for binding in
                    crate::workspace::filesystem_grant_bindings(context, &path, &capabilities)?
                {
                    if !bindings.contains(&binding) {
                        bindings.push(binding);
                    }
                }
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

        let parsed = match parse_patch(&input.patch) {
            Ok(c) => c,
            Err(e) => return Ok(ToolOutput::error(e.to_string())),
        };

        // Memory files are outside the workspace and owned by the host memory
        // policy. Separate them before workspace ownership and planning: the
        // policy enforces containment, read snapshots and atomic persistence,
        // and the workspace editor must never see them. Resolving every memory
        // change here keeps deterministic failures ahead of the first write.
        let mut workspace_changes = Vec::with_capacity(parsed.len());
        let mut memory_writes: Vec<MemoryPatch> = Vec::new();
        let mut memory_summary: Vec<String> = Vec::new();
        let mut memory_located: Vec<(String, String, Vec<AppliedHunk>)> = Vec::new();
        let mut memory_modified: Vec<String> = Vec::new();
        let mut memory_no_change: Vec<String> = Vec::new();
        for change in parsed {
            let path = match &change {
                FileChange::Add { path, .. }
                | FileChange::Delete { path }
                | FileChange::Update { path, .. } => path.clone(),
            };
            if let Some(reason) = context.security_control_read_denied(&path) {
                return Ok(ToolOutput::error(reason));
            }
            if let Some(reason) = context.skill_content_read_denied(&path) {
                return Ok(ToolOutput::error(reason));
            }
            match crate::memory_access::validate_read(&context, std::path::Path::new(&path)) {
                Ok(false) => {
                    workspace_changes.push(change);
                    continue;
                }
                Ok(true) => {}
                Err(reason) => return Ok(ToolOutput::error(reason)),
            }
            match change {
                FileChange::Add { path, content } => {
                    let resolved = PathBuf::from(&path);
                    match tokio::fs::symlink_metadata(&resolved).await {
                        Ok(_) => {
                            return Ok(ToolOutput::error(format!(
                                "cannot add existing file: {path}"
                            )));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(ToolError::Io(format!("stat {path}: {e}"))),
                    }
                    if let Err(reason) = crate::memory_access::preflight_write(
                        &context,
                        &resolved,
                        content.as_bytes(),
                    )
                    .await
                    {
                        return Ok(ToolOutput::error(reason));
                    }
                    if let Some(hunk) = applied_diff::whole_file_hunk(&content, true) {
                        memory_located.push((path.clone(), path.clone(), vec![hunk]));
                    }
                    memory_summary.push(format!("A {path}"));
                    memory_modified.push(path.clone());
                    memory_writes.push(MemoryPatch {
                        path,
                        resolved,
                        content,
                    });
                }
                FileChange::Delete { path } => {
                    return Ok(ToolOutput::error(format!(
                        "{path} is inside a memory directory; apply_patch cannot delete or move \
                         memory files. Edit a topic file in place, or manage memory through the \
                         memory workflow."
                    )));
                }
                FileChange::Update {
                    path,
                    move_to,
                    chunks,
                } => {
                    if move_to.is_some() {
                        return Ok(ToolOutput::error(format!(
                            "{path} is inside a memory directory; apply_patch cannot delete or move \
                             memory files. Edit a topic file in place, or manage memory through the \
                             memory workflow."
                        )));
                    }
                    let resolved = PathBuf::from(&path);
                    let existing = match tokio::fs::read_to_string(&resolved).await {
                        Ok(s) => s,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            return Ok(ToolOutput::error(format!(
                                "cannot update missing file: {path}"
                            )));
                        }
                        Err(e) => return Err(ToolError::Io(format!("read {path}: {e}"))),
                    };
                    let (updated, hunks) = match apply_update_located(&existing, &chunks) {
                        Ok(s) => s,
                        Err(reason) => {
                            return Ok(ToolOutput::error(format!(
                                "failed to apply hunk to {path}: {reason}\nNothing was written: \
                                 the whole patch is planned before any file is changed."
                            )));
                        }
                    };
                    if updated == existing {
                        memory_summary.push(format!("M {path} (no change)"));
                        memory_no_change.push(path);
                        continue;
                    }
                    if let Err(reason) = crate::memory_access::preflight_write(
                        &context,
                        &resolved,
                        updated.as_bytes(),
                    )
                    .await
                    {
                        return Ok(ToolOutput::error(reason));
                    }
                    memory_located.push((path.clone(), path.clone(), hunks));
                    memory_summary.push(format!("M {path}"));
                    memory_modified.push(path.clone());
                    memory_writes.push(MemoryPatch {
                        path,
                        resolved,
                        content: updated,
                    });
                }
            }
        }
        let changes = workspace_changes;

        // Write-site ownership: the drive-loop fence is the first line, but
        // PB_B_ORCH_1 showed a child apply_patch reaching this body with
        // zero claims. Empty allowlist = no path is permitted.
        for change in &changes {
            let path = match change {
                FileChange::Add { path, .. }
                | FileChange::Delete { path }
                | FileChange::Update { path, .. } => path.as_str(),
            };
            let capability = match change {
                FileChange::Delete { .. }
                | FileChange::Update {
                    move_to: Some(_), ..
                } => leveler_core::Capability::FilesystemDelete,
                _ => leveler_core::Capability::FilesystemWrite,
            };
            if let Some(denied) = context.mutation_path_denied(path, capability) {
                return Ok(ToolOutput::error(denied));
            }
            if let FileChange::Update {
                move_to: Some(dest),
                ..
            } = change
                && let Some(denied) = context.write_path_denied(dest)
            {
                return Ok(ToolOutput::error(denied));
            }
        }

        // Plan phase — resolve and compute all operations in memory.
        let mut ops = Vec::new();
        let mut summary = memory_summary;
        let mut modified = Vec::new();
        // Update hunks that matched but produced the same bytes. Reported in
        // the result, never counted as a modification.
        let mut no_change: Vec<String> = Vec::new();
        // Where each file's change actually landed. A hunk is located by
        // content, so only the applier knows its line numbers — the patch text
        // the model wrote carries none, and a presenter must never re-derive
        // a position from the request.
        let mut located = memory_located;
        let scope = context.write_scope();

        for change in changes {
            match change {
                FileChange::Add { path, content } => {
                    let resolved = match context
                        .execution_workspace()?
                        .resolve_for_write(&path, &scope)
                    {
                        Ok(p) => p,
                        Err(e) => return Ok(ToolOutput::error(e.to_string())),
                    };
                    match tokio::fs::symlink_metadata(&resolved).await {
                        Ok(_) => {
                            return Ok(ToolOutput::error(format!(
                                "cannot add existing file: {path}"
                            )));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(ToolError::Io(format!("stat {path}: {e}"))),
                    }
                    if let Some(hunk) = applied_diff::whole_file_hunk(&content, true) {
                        located.push((path.clone(), path.clone(), vec![hunk]));
                    }
                    ops.push(Op::Create {
                        path: resolved,
                        content,
                    });
                    summary.push(format!("A {path}"));
                    modified.push(path);
                }
                FileChange::Delete { path } => {
                    let resolved = match context
                        .execution_workspace()?
                        .resolve_for_delete(&path, &scope)
                    {
                        Ok(p) => p,
                        Err(e) => return Ok(ToolOutput::error(e.to_string())),
                    };
                    let expected = match tokio::fs::read_to_string(&resolved).await {
                        Ok(content) => content,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            return Ok(ToolOutput::error(format!(
                                "cannot delete missing file: {path}"
                            )));
                        }
                        Err(e) => return Err(ToolError::Io(format!("read {path}: {e}"))),
                    };
                    let permissions = tokio::fs::symlink_metadata(&resolved)
                        .await
                        .map_err(|e| ToolError::Io(format!("stat {path}: {e}")))?
                        .permissions();
                    if let Some(hunk) = applied_diff::whole_file_hunk(&expected, false) {
                        located.push((path.clone(), path.clone(), vec![hunk]));
                    }
                    ops.push(Op::Remove {
                        path: resolved,
                        expected,
                        permissions,
                    });
                    summary.push(format!("D {path}"));
                    modified.push(path);
                }
                FileChange::Update {
                    path,
                    move_to,
                    chunks,
                } => {
                    let workspace = context.execution_workspace()?;
                    let resolution = if move_to.is_some() {
                        workspace.resolve_for_delete(&path, &scope)
                    } else {
                        workspace.resolve_for_write(&path, &scope)
                    };
                    let resolved = match resolution {
                        Ok(p) => p,
                        Err(e) => return Ok(ToolOutput::error(e.to_string())),
                    };
                    let existing = match tokio::fs::read_to_string(&resolved).await {
                        Ok(s) => s,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            return Ok(ToolOutput::error(format!(
                                "cannot update missing file: {path}"
                            )));
                        }
                        Err(e) => return Err(ToolError::Io(format!("read {path}: {e}"))),
                    };
                    let existing_permissions = tokio::fs::symlink_metadata(&resolved)
                        .await
                        .map_err(|e| ToolError::Io(format!("stat {path}: {e}")))?
                        .permissions();

                    // The patch was written against contents the model read. If
                    // the file moved on since, applying it would discard whatever
                    // the other writer did — refuse and make the model re-read.
                    // A resumed window has no observation at all; that is an
                    // unknown version, not evidence that someone edited it.
                    match context
                        .execution
                        .file_state
                        .staleness(&resolved, existing.as_bytes())
                    {
                        Staleness::Unchanged => {}
                        Staleness::Changed => {
                            return Ok(ToolOutput::error(format!(
                                "{path} changed since you read it — another process, command, or \
                                 the user edited it. Your patch was written against stale contents \
                                 and applying it would discard their change. Re-read {path} and \
                                 rebuild the patch against what is there now."
                            )));
                        }
                        Staleness::Unobserved => {
                            return Ok(ToolOutput::error(format!(
                                "{path} has not been read in this session window — its current \
                                 contents are unknown. Nothing was written. Read {path}, then \
                                 rebuild the patch against what is there now."
                            )));
                        }
                    }

                    let (updated, hunks) = match apply_update_located(&existing, &chunks) {
                        Ok(s) => s,
                        Err(reason) => {
                            return Ok(ToolOutput::error(format!(
                                "failed to apply hunk to {path}: {reason}\nNothing was written: \
                                 the whole patch is planned before any file is changed."
                            )));
                        }
                    };

                    match move_to {
                        Some(dest) => {
                            located.push((path.clone(), dest.clone(), hunks));
                            let dest_resolved = match context
                                .execution_workspace()?
                                .resolve_for_write(&dest, &scope)
                            {
                                Ok(p) => p,
                                Err(e) => return Ok(ToolOutput::error(e.to_string())),
                            };
                            match tokio::fs::symlink_metadata(&dest_resolved).await {
                                Ok(_) => {
                                    return Ok(ToolOutput::error(format!(
                                        "cannot move to existing file: {dest}"
                                    )));
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                Err(e) => {
                                    return Err(ToolError::Io(format!("stat {dest}: {e}")));
                                }
                            }
                            // Create the destination first. If the source CAS
                            // later fails, rollback can safely remove only the
                            // exact destination bytes this patch created.
                            ops.push(Op::Create {
                                path: dest_resolved,
                                content: updated,
                            });
                            ops.push(Op::Remove {
                                path: resolved,
                                expected: existing,
                                permissions: existing_permissions,
                            });
                            summary.push(format!("M {path} -> {dest}"));
                            modified.push(path);
                            modified.push(dest);
                        }
                        None => {
                            // A hunk whose removed and added lines are
                            // identical matched the file and wrote the same
                            // bytes back. "Applied patch" was true but
                            // incomplete: the caller read it as "the file
                            // changed", then re-read an unchanged file and
                            // concluded the tool lied. Say what happened,
                            // and do not count the path as modified.
                            if updated == existing {
                                summary.push(format!("M {path} (no change)"));
                                no_change.push(path);
                            } else {
                                located.push((path.clone(), path.clone(), hunks));
                                ops.push(Op::Replace {
                                    path: resolved,
                                    expected: existing,
                                    content: updated,
                                });
                                summary.push(format!("M {path}"));
                                modified.push(path);
                            }
                        }
                    }
                }
            }
        }

        // Nothing to commit: every Update matched the file but its removed and
        // added lines were identical. Reporting a plain success here is the
        // "applied, but unchanged" trap — the model reads success, re-reads
        // the same bytes, and concludes the tool lied or the write raced.
        if ops.is_empty()
            && memory_writes.is_empty()
            && (!no_change.is_empty() || !memory_no_change.is_empty())
        {
            let mut unchanged = memory_no_change;
            unchanged.extend(no_change);
            return Ok(ToolOutput::ok(format!(
                "Patch matched but changed nothing:\n{}\n\
                 No file was modified. The hunk's removed and added lines are identical; \
                 if you expected a change, re-read the file and rebuild the patch against \
                 what is there now.",
                summary.join("\n")
            ))
            .with_metadata(serde_json::json!({
                "modified_files": [],
                "no_change": unchanged,
            })));
        }

        // Enforce the caller's per-step file cap (spec §17). Unlimited by
        // default; a caller that wants small, reviewable edits sets a budget.
        if !context.policy.unrestricted_execution() && context.policy.max_files_per_step > 0 {
            let distinct: std::collections::BTreeSet<&String> = modified.iter().collect();
            if distinct.len() > context.policy.max_files_per_step {
                return Ok(ToolOutput::error(format!(
                    "this patch changes {} files but the per-step limit is {}; \
                     make a smaller patch touching fewer files",
                    distinct.len(),
                    context.policy.max_files_per_step
                )));
            }
        }

        // Task-level residual file budget (epoch): a single multi-file patch
        // must not introduce more *new* paths than remain, even when under the
        // per-step model-policy cap.
        if let Some(remaining) = context.policy.command_modified_files_remaining {
            let previously: std::collections::BTreeSet<&str> = context
                .policy
                .command_previously_modified
                .iter()
                .map(String::as_str)
                .collect();
            let newly: std::collections::BTreeSet<&str> = modified
                .iter()
                .map(String::as_str)
                .filter(|p| !previously.contains(*p))
                .collect();
            if newly.len() > remaining {
                return Ok(ToolOutput::error(format!(
                    "this patch would modify {} new file(s) but only {remaining} remain in the \
                     task file budget; make a smaller patch",
                    newly.len()
                )));
            }
        }

        // Materialization preflight: reject every runtime placeholder before
        // the first file changes, so a multi-file patch cannot apply half of
        // its content and then discover the guard on a later file.
        if !input.allow_redacted_literal {
            for change in &memory_writes {
                if let Err(message) =
                    crate::workspace::ensure_materializable(&change.content, false)
                {
                    return Ok(ToolOutput::error(message));
                }
            }
            for op in &ops {
                let content = match op {
                    Op::Replace { content, .. } | Op::Create { content, .. } => Some(content),
                    Op::Remove { .. } => None,
                };
                if let Some(content) = content
                    && let Err(message) = crate::workspace::ensure_materializable(content, false)
                {
                    return Ok(ToolOutput::error(message));
                }
            }
        }

        // Commit phase — now that everything resolved, write to disk through the
        // shared lock + compare-and-swap engine (same as `replace`): an in-place
        // Update refuses if the file moved on disk since the plan phase read it,
        // so a concurrent writer is never silently clobbered. Each file is
        // checkpointed just before it is first modified (spec §28).
        let mut applied = Vec::new();
        for op in ops {
            match commit_op(&context, op, input.allow_redacted_literal).await {
                Ok(operation) => applied.push(operation),
                Err(failure) => {
                    if let Err(rollback_error) = rollback_applied(&context, &applied).await {
                        let original = match failure {
                            CommitFailure::Model(message) => message,
                            CommitFailure::Infrastructure(error) => error.to_string(),
                        };
                        return Err(ToolError::Io(format!(
                            "patch commit failed ({original}); rollback also failed: \
                             {rollback_error}"
                        )));
                    }
                    return match failure {
                        CommitFailure::Model(message) => Ok(ToolOutput::error(message)),
                        CommitFailure::Infrastructure(error) => Err(error),
                    };
                }
            }
        }

        // Post-write verification. Every commit reported success; read the
        // result back before saying so. A mismatch is NOT rolled back: a
        // concurrent writer owns the file now, and restoring our bytes over
        // theirs is exactly the clobber the CAS exists to prevent. It is
        // reported as an infrastructure failure, never as success.
        for operation in &applied {
            match operation {
                Applied::Replaced { path, after, .. }
                | Applied::Created {
                    path,
                    content: after,
                    ..
                } => verify_written(path, after).await?,
                Applied::Removed { path, .. } => verify_removed(path).await?,
            }
        }

        // Re-fingerprint what we just wrote, so the agent's own edit does not look
        // like an outside change to its next patch. A path we can no longer read
        // was deleted here; forget its canonical entry so a recreated file starts
        // clean. If the path cannot be resolved now, keep the previous
        // observation: a later write is then checked conservatively instead of
        // being treated as untracked.
        for rel in &modified {
            if let Ok(resolved) = context.execution_workspace()?.resolve_for_read(rel) {
                match tokio::fs::read(&resolved).await {
                    Ok(bytes) => context.execution.file_state.record(&resolved, &bytes),
                    Err(_) => context.execution.file_state.forget(&resolved),
                }
            }
        }

        // Commit memory changes through the policy. Their preflight ran before
        // the first workspace write, so deterministic refusals cannot leave a
        // half-applied patch; a runtime failure names what was already written.
        let mut memory_written: Vec<&str> = Vec::new();
        for change in &memory_writes {
            match crate::memory_access::write_file(
                &context,
                &change.resolved,
                change.content.as_bytes(),
            )
            .await
            {
                Ok(leveler_memory::MemoryWrite::Written { .. }) => {
                    memory_written.push(&change.path);
                }
                Ok(leveler_memory::MemoryWrite::Outside) => {
                    return Ok(ToolOutput::error(format!(
                        "the memory policy accepted {} but did not persist it",
                        change.path
                    )));
                }
                Err(reason) => {
                    let already_written = if memory_written.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "\nMemory files already written: {}",
                            memory_written.join(", ")
                        )
                    };
                    return Ok(ToolOutput::error(format!("{reason}{already_written}")));
                }
            }
        }

        let mut all_modified = memory_modified;
        all_modified.extend(modified);
        let body = format!("Applied patch:\n{}\n", summary.join("\n"));
        // The applied diff is presentation truth, not model context: it rides
        // in metadata, never in the tool output the model reads back.
        let applied: String = located
            .iter()
            .filter_map(|(before, after, hunks)| {
                applied_diff::unified_diff_with_paths(before, after, hunks)
            })
            .collect();
        let mut meta = serde_json::json!({ "modified_files": all_modified });
        if !applied.is_empty() {
            meta["applied_diff"] = serde_json::Value::String(applied);
        }
        Ok(ToolOutput::ok(body).with_metadata(meta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The description states the contract the matcher enforces and stops
    /// there. What the caller does with its own context budget afterwards is
    /// not the tool's to prescribe.
    #[test]
    fn description_states_the_contract_without_coaching() {
        assert!(
            DESCRIPTION.contains("must match the file EXACTLY"),
            "the matching contract must be stated: {DESCRIPTION}"
        );
        assert!(
            DESCRIPTION.contains("nothing is written"),
            "all-or-nothing is part of the contract: {DESCRIPTION}"
        );
        for coaching in ["burns context", "do NOT re-read"] {
            assert!(
                !DESCRIPTION.contains(coaching),
                "tool descriptions state capability, not strategy ({coaching:?})"
            );
        }
    }

    /// Two audit calls put the document under `input`. The property itself
    /// must say that `patch` is the only accepted field, so a model reading
    /// only the schema does not have to learn it from a refusal.
    #[test]
    fn the_patch_property_names_the_only_accepted_field() {
        let schema = ApplyPatchTool.input_schema();
        let description = schema["properties"]["patch"]["description"]
            .as_str()
            .unwrap_or("");
        assert!(description.contains("only field"), "{description}");
        assert!(description.contains("`input`"), "{description}");
    }

    /// A real session put the patch document under `input` instead of `patch`
    /// twice. The bare schema error named neither the field the caller sent nor
    /// the correct shape, so the model had to infer both. Guidance may name the
    /// mistake; it must never move the document into `patch` and execute it.
    #[test]
    fn a_patch_document_under_another_key_is_named_not_repaired() {
        let document = "*** Begin Patch\n*** Add File: a.txt\n+x\n*** End Patch";
        let guidance = ApplyPatchTool
            .invalid_input_guidance(&serde_json::json!({ "input": document }))
            .expect("a misnamed patch document gets guidance");
        assert!(guidance.contains("`patch`"), "{guidance}");
        assert!(guidance.contains("`input`"), "{guidance}");
        assert!(guidance.contains("Nothing was executed"), "{guidance}");
        assert!(
            guide_is_not_a_write(&guidance),
            "guidance must not claim the patch ran: {guidance}"
        );
    }

    /// No recognizable document: name the required field and the document
    /// shape. A present but non-string `patch` keeps the raw type error.
    #[test]
    fn a_missing_patch_names_what_the_tool_needs() {
        let guidance = ApplyPatchTool
            .invalid_input_guidance(&serde_json::json!({}))
            .expect("a missing patch gets guidance");
        assert!(guidance.contains("`patch`"), "{guidance}");
        assert!(guidance.contains("*** Begin Patch"), "{guidance}");
        assert!(
            ApplyPatchTool
                .invalid_input_guidance(&serde_json::json!({ "patch": 7 }))
                .is_none(),
            "a wrong-typed patch keeps the schema's type error"
        );
        assert!(
            ApplyPatchTool
                .invalid_input_guidance(&serde_json::json!({ "patch": "*** Begin Patch" }))
                .is_none(),
            "a present string patch is the executor's decision, not the gate's"
        );
    }

    fn guide_is_not_a_write(guidance: &str) -> bool {
        !guidance.contains("Applied patch") && !guidance.contains("was written")
    }

    /// PB_B_ORCH_1: a child with zero claimed paths reached apply_patch and
    /// created files. The tool itself must refuse, not only the drive loop.
    /// An external update must expose a reusable binding on Windows; this is
    /// the request the approval surface offers as Session/Project consent.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_external_update_patch_produces_reusable_bindings() {
        use leveler_execution::PermissionProfile;
        let (context, _workspace) = super::super::test_ctx(PermissionProfile::Assisted, &[]);
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("approved.txt");
        std::fs::write(&path, "original\n").unwrap();
        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n@@\n-original\n+first\n*** End Patch",
            path.display()
        );
        let bindings = ApplyPatchTool
            .grant_bindings(&serde_json::json!({ "patch": patch }), &context)
            .await
            .unwrap();
        let bindings = bindings.unwrap_or_else(|| panic!("a reusable binding is required"));
        assert!(
            bindings
                .iter()
                .any(|binding| binding.capability == leveler_core::Capability::FilesystemWrite),
            "{bindings:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resource_patch_failure_restores_own_commit_but_preserves_third_party_replacement() {
        use leveler_core::{Capability, GrantBinding, GrantRequest, GrantScope};
        use leveler_execution::{
            AuthorizationEvidence, NetworkScope, PermissionProfile, ResolvedExecutionPolicy,
            WriteScope,
        };
        let (context, _root) = super::super::test_ctx(PermissionProfile::Assisted, &[]);
        let external = tempfile::tempdir().unwrap();
        let first = external.path().join("first");
        let second = external.path().join("second");
        std::fs::write(&first, "before").unwrap();
        std::fs::write(&second, "second-before").unwrap();
        let first = first.canonicalize().unwrap();
        let second = second.canonicalize().unwrap();
        let freeze = || {
            context
                .clone()
                .with_resolved_policy(ResolvedExecutionPolicy::new(
                    WriteScope::None,
                    NetworkScope::None,
                    AuthorizationEvidence::ResourceGrant {
                        request: GrantRequest {
                            project_identity: "p".into(),
                            bindings: [&first, &second]
                                .into_iter()
                                .map(|path| GrantBinding {
                                    capability: Capability::FilesystemWrite,
                                    resource: leveler_execution::resolve_filesystem_resource(path)
                                        .unwrap(),
                                })
                                .collect(),
                        },
                        scope: GrantScope::Session,
                    },
                ))
        };
        // Create and remove receipts bind the exact resulting file or absence.
        let created = first.parent().unwrap().join("created");
        let freeze_one = |path: &std::path::Path, capability| {
            context
                .clone()
                .with_resolved_policy(ResolvedExecutionPolicy::new(
                    WriteScope::None,
                    NetworkScope::None,
                    AuthorizationEvidence::ResourceGrant {
                        request: GrantRequest {
                            project_identity: "p".into(),
                            bindings: vec![GrantBinding {
                                capability,
                                resource: leveler_execution::resolve_filesystem_resource(path)
                                    .unwrap(),
                            }],
                        },
                        scope: GrantScope::Session,
                    },
                ))
        };
        let create_context = freeze_one(&created, Capability::FilesystemWrite);
        let result = commit_op(
            &create_context,
            Op::Create {
                path: created.clone(),
                content: "own-create".into(),
            },
            true,
        )
        .await
        .ok()
        .unwrap();
        rollback_applied(&create_context, &[result]).await.unwrap();
        assert!(!created.exists());
        let remove_context = freeze_one(&first, Capability::FilesystemDelete);
        let permissions = std::fs::metadata(&first).unwrap().permissions();
        let result = commit_op(
            &remove_context,
            Op::Remove {
                path: first.clone(),
                expected: "before".into(),
                permissions,
            },
            true,
        )
        .await
        .ok()
        .unwrap();
        rollback_applied(&remove_context, &[result]).await.unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "before");
        let approved = freeze();
        let applied = commit_op(
            &approved,
            Op::Replace {
                path: first.clone(),
                expected: "before".into(),
                content: "after".into(),
            },
            true,
        )
        .await
        .ok()
        .unwrap();
        std::fs::write(&second, "competing-content").unwrap();
        assert!(
            commit_op(
                &approved,
                Op::Replace {
                    path: second.clone(),
                    expected: "second-before".into(),
                    content: "changed".into()
                },
                true,
            )
            .await
            .is_err()
        );
        rollback_applied(&approved, &[applied]).await.unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "before");
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "competing-content"
        );
        let approved = freeze();
        let applied = commit_op(
            &approved,
            Op::Replace {
                path: first.clone(),
                expected: "before".into(),
                content: "after".into(),
            },
            true,
        )
        .await
        .ok()
        .unwrap();
        std::fs::rename(&first, external.path().join("owned-result")).unwrap();
        // Identical contents do not prove that this is still our object.
        std::fs::write(&first, "after").unwrap();
        assert!(rollback_applied(&approved, &[applied]).await.is_err());
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "after");
        assert_eq!(
            std::fs::read_to_string(external.path().join("owned-result")).unwrap(),
            "after"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resource_patch_delete_does_not_reuse_write_only_consent() {
        use leveler_core::{Capability, GrantRequest, GrantScope};
        use leveler_execution::{
            AuthorizationEvidence, NetworkScope, PermissionProfile, ResolvedExecutionPolicy,
            WriteScope,
        };
        let (context, _root) = super::super::test_ctx(PermissionProfile::Assisted, &[]);
        let external = tempfile::tempdir().unwrap();
        let target = external.path().join("delete.txt");
        let neighbor = external.path().join("neighbor.txt");
        std::fs::write(&target, "original").unwrap();
        std::fs::write(&neighbor, "keep").unwrap();
        let input = serde_json::json!({"patch":format!("*** Begin Patch\n*** Delete File: {}\n*** End Patch", target.display())});
        let bindings = ApplyPatchTool
            .grant_bindings(&input, &context)
            .await
            .unwrap()
            .unwrap();
        assert!(
            bindings
                .iter()
                .any(|binding| binding.capability == Capability::FilesystemDelete)
        );
        assert!(
            !bindings
                .iter()
                .any(|binding| binding.capability == Capability::FilesystemWrite)
        );
        let mut write_only = bindings.clone();
        for binding in &mut write_only {
            if binding.capability == Capability::FilesystemDelete {
                binding.capability = Capability::FilesystemWrite;
            }
        }
        let freeze = |bindings| {
            context
                .clone()
                .with_resolved_policy(ResolvedExecutionPolicy::new(
                    WriteScope::None,
                    NetworkScope::None,
                    AuthorizationEvidence::ResourceGrant {
                        request: GrantRequest {
                            project_identity: "p".into(),
                            bindings,
                        },
                        scope: GrantScope::Session,
                    },
                ))
        };
        let denied = ApplyPatchTool
            .execute(input.clone(), freeze(write_only), CancellationToken::new())
            .await
            .unwrap();
        assert!(denied.is_error);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
        let deleted = ApplyPatchTool
            .execute(input, freeze(bindings), CancellationToken::new())
            .await
            .unwrap();
        assert!(!deleted.is_error, "{}", deleted.content);
        assert!(!target.exists());
        assert_eq!(std::fs::read_to_string(neighbor).unwrap(), "keep");
    }

    #[tokio::test]
    async fn empty_write_allowlist_refuses_the_patch_before_any_write() {
        let (context, dir) = ctx();
        let context = context.with_command_write_constraints(Some(Vec::new()), None, Vec::new());
        let patch = "*** Begin Patch\n*** Add File: src/new.rs\n+fn n() {}\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.is_error,
            "zero-scope add must be refused: {}",
            out.content
        );
        assert!(
            !dir.join("src/new.rs").exists(),
            "the file must not have been created"
        );
        assert!(
            out.content.contains("no write scope") || out.content.contains("claim_write_scope"),
            "refusal must name the claim protocol: {}",
            out.content
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    fn ctx() -> (ToolContext, PathBuf) {
        super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("src/lib.rs", "fn a() {}\nfn b() {}\n")],
        )
    }

    /// A `*** Update File:` hunk carries no line numbers — it is located by
    /// content — so the applier is the only layer that can say where it went.
    /// Without this, the inline diff had no gutter at all.
    #[tokio::test]
    async fn a_patch_reports_the_lines_each_hunk_landed_on() {
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("src/lib.rs", "one\ntwo\nthree\nfour\nfive\n")],
        );
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-three\n+THREE\n+THREE_B\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        let diff = out.metadata["applied_diff"].as_str().expect("applied diff");
        assert!(diff.contains("@@ -3,1 +3,2 @@"), "{diff}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A new file's diff numbers from line 1 instead of losing its gutter
    /// because there is no old side.
    #[tokio::test]
    async fn an_added_file_reports_a_diff_numbered_from_one() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Add File: src/new.rs\n+pub fn a() {}\n+pub fn b() {}\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        let diff = out.metadata["applied_diff"].as_str().expect("applied diff");
        assert!(diff.contains("@@ -0,0 +1,2 @@"), "{diff}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Read a file, let something else rewrite it, then patch it. The patch must
    /// be refused: the model's context describes a file that no longer exists on
    /// disk, so applying it would silently discard the other writer's change.
    #[tokio::test]
    async fn rejects_a_patch_to_a_file_changed_since_it_was_read() {
        let (context, dir) = ctx();

        crate::tools::read_file::ReadFileTool
            .execute(
                serde_json::json!({ "path": "src/lib.rs" }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        // Someone else (a run_command, or the user) rewrites the file.
        std::fs::write(dir.join("src/lib.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();

        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n fn a() {}\n-fn b() {}\n+fn b() { todo!() }\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert!(out.is_error, "stale patch must be refused: {}", out.content);
        assert!(
            out.content.contains("changed since"),
            "error must explain why: {}",
            out.content
        );
        // The other writer's content survives untouched.
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "fn a() {}\nfn b() {}\nfn c() {}\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The guard must not fire on an unmodified file, or every read→edit is broken.
    #[tokio::test]
    async fn allows_a_patch_to_a_file_untouched_since_it_was_read() {
        let (context, dir) = ctx();
        crate::tools::read_file::ReadFileTool
            .execute(
                serde_json::json!({ "path": "src/lib.rs" }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n fn a() {}\n-fn b() {}\n+fn b() { todo!() }\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Two edits in a row: the first write must refresh the tracked fingerprint,
    /// otherwise apply_patch would flag its own edit as an outside change.
    #[tokio::test]
    async fn consecutive_patches_do_not_trip_the_guard() {
        let (context, dir) = ctx();
        crate::tools::read_file::ReadFileTool
            .execute(
                serde_json::json!({ "path": "src/lib.rs" }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        for patch in [
            "*** Begin Patch\n*** Update File: src/lib.rs\n fn a() {}\n-fn b() {}\n+fn b() { todo!() }\n*** End Patch",
            "*** Begin Patch\n*** Update File: src/lib.rs\n-fn a() {}\n+fn a() { todo!() }\n fn b() { todo!() }\n*** End Patch",
        ] {
            let out = ApplyPatchTool
                .execute(
                    serde_json::json!({ "patch": patch }),
                    context.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(!out.is_error, "{}", out.content);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Two independent contexts patch the same file, from the same read
    /// version, at the same time. Without a cross-process lock + compare-and-swap
    /// at commit, both writes "succeed" and the second silently clobbers the
    /// first. Mirrors `replace`'s concurrency guarantee: exactly one must be
    /// rejected as stale.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_patches_cannot_both_commit_from_the_same_version() {
        let (first, dir) = ctx();
        let second =
            super::super::test_ctx_in(&dir, leveler_execution::PermissionProfile::Assisted);
        // Both contexts read the file, so neither trips the in-process staleness
        // guard — the only thing that can reject a writer is the commit-time CAS.
        for c in [&first, &second] {
            crate::tools::read_file::ReadFileTool
                .execute(
                    serde_json::json!({ "path": "src/lib.rs" }),
                    c.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
        }

        let gate = std::sync::Arc::new(tokio::sync::Barrier::new(3));
        let launch = |context: ToolContext,
                      body: &'static str,
                      gate: std::sync::Arc<tokio::sync::Barrier>| async move {
            let patch = format!(
                "*** Begin Patch\n*** Update File: src/lib.rs\n fn a() {{}}\n-fn b() {{}}\n+fn b() {{ {body} }}\n*** End Patch"
            );
            gate.wait().await;
            ApplyPatchTool
                .execute(
                    serde_json::json!({ "patch": patch }),
                    context,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        };
        let a = tokio::spawn(launch(first, "A()", gate.clone()));
        let b = tokio::spawn(launch(second, "B()", gate.clone()));
        gate.wait().await;
        let (a, b) = (a.await.unwrap(), b.await.unwrap());

        assert_ne!(
            a.is_error, b.is_error,
            "exactly one stale writer must be rejected; got a.err={} b.err={}\n{}\n{}",
            a.is_error, b.is_error, a.content, b.content
        );
        let final_text = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(
            matches!(
                final_text.as_str(),
                "fn a() {}\nfn b() { A() }\n" | "fn a() {}\nfn b() { B() }\n"
            ),
            "one writer's content must survive intact, not a torn mix: {final_text:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn adds_a_file() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Add File: src/new.rs\n+pub fn c() {}\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/new.rs")).unwrap(),
            "pub fn c() {}\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn add_refuses_to_overwrite_an_existing_file() {
        let (context, dir) = ctx();
        let existing = dir.join("src/existing.rs");
        std::fs::write(&existing, "keep me\n").unwrap();
        let patch = "*** Begin Patch\n*** Add File: src/existing.rs\n+replacement\n*** End Patch";

        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert!(out.is_error, "Add File must reject an existing target");
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "keep me\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn move_reports_both_source_and_destination_as_modified() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n*** Move to: src/moved.rs\n fn a() {}\n fn b() {}\n*** End Patch";

        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert!(!out.is_error, "{}", out.content);
        let modified = out
            .metadata
            .get("modified_files")
            .and_then(serde_json::Value::as_array)
            .expect("modified_files metadata");
        assert!(
            modified.iter().any(|path| path == "src/lib.rs"),
            "move source must be reported: {modified:?}"
        );
        assert!(
            modified.iter().any(|path| path == "src/moved.rs"),
            "move destination must be reported: {modified:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn an_applied_move_diff_names_the_actual_source_and_destination() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n*** Move to: src/moved.rs\n@@\n-fn b() {}\n+fn renamed() {}\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert!(!dir.join("src/lib.rs").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("src/moved.rs")).unwrap(),
            "fn a() {}\nfn renamed() {}\n"
        );
        let diff = out.metadata["applied_diff"]
            .as_str()
            .expect("confirmed diff");
        assert!(
            diff.starts_with("--- a/src/lib.rs\n+++ b/src/moved.rs\n"),
            "confirmed diff must name where the committed edit landed: {diff}"
        );
        assert!(diff.contains("-fn b() {}") && diff.contains("+fn renamed() {}"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn move_refuses_an_existing_destination_without_deleting_the_source() {
        let (context, dir) = ctx();
        let destination = dir.join("src/moved.rs");
        std::fs::write(&destination, "destination\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n*** Move to: src/moved.rs\n fn a() {}\n fn b() {}\n*** End Patch";

        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert!(out.is_error, "move must reject an existing destination");
        assert!(
            dir.join("src/lib.rs").exists(),
            "a rejected move must keep its source"
        );
        assert_eq!(
            std::fs::read_to_string(destination).unwrap(),
            "destination\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn updates_a_file() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n fn a() {}\n-fn b() {}\n+fn b() { todo!() }\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "fn a() {}\nfn b() { todo!() }\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The R011 transcript: a patch whose `-` and `+` lines were identical
    /// reported "Applied patch", the file was unchanged, and the model
    /// concluded the tool had lied. A no-op is a fact about the patch and has
    /// to be stated as one.
    #[tokio::test]
    async fn an_identical_replace_reports_no_change_instead_of_applied() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n fn a() {}\n-fn b() {}\n+fn b() {}\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert!(
            out.content.contains("changed nothing"),
            "the result must say no file changed: {}",
            out.content
        );
        assert!(
            !out.content.starts_with("Applied patch"),
            "a no-op must not claim a change: {}",
            out.content
        );
        assert_eq!(
            out.metadata["modified_files"],
            serde_json::json!([]),
            "an unchanged path is not a modified file"
        );
        assert_eq!(out.metadata["no_change"], serde_json::json!(["src/lib.rs"]));
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "fn a() {}\nfn b() {}\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn accepts_unified_diff_update() {
        let (context, dir) = ctx();
        let patch = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,2 @@
 fn a() {}
-fn b() {}
+fn b() { todo!() }
";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "fn a() {}\nfn b() { todo!() }\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn failed_hunk_writes_nothing() {
        let (context, dir) = ctx();
        let before = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        let patch =
            "*** Begin Patch\n*** Update File: src/lib.rs\n-nonexistent line\n+x\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            before
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_delete_rolls_back_earlier_commits_without_clobbering_external_changes() {
        use fs2::FileExt;

        let (context, dir) = ctx();
        let second = dir.join("src/second.rs");
        std::fs::write(&second, "second-original\n").unwrap();

        // Hold the second target's cooperative lock so the patch commits its
        // first delete and then pauses before comparing/removing the second.
        // The commit path resolves against the canonical workspace root. Use
        // that exact path here as well so macOS `/var` -> `/private/var`
        // canonicalization cannot make this test lock a different file.
        let second_resolved = context
            .require_workspace()
            .unwrap()
            .root()
            .join("src/second.rs");
        let lock_path = leveler_project::layout::target_lock_path(
            &context.execution.environment,
            &second_resolved,
        );
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        lock.lock_exclusive().unwrap();

        let patch = "*** Begin Patch\n*** Delete File: src/lib.rs\n*** Delete File: src/second.rs\n*** End Patch";
        let task = tokio::spawn({
            let context = context.clone();
            async move {
                ApplyPatchTool
                    .execute(
                        serde_json::json!({ "patch": patch }),
                        context,
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap()
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while dir.join("src/lib.rs").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the first operation should commit before the second lock");

        std::fs::write(&second, "external-change\n").unwrap();
        FileExt::unlock(&lock).unwrap();
        drop(lock);

        let out = task.await.unwrap();
        assert!(
            out.is_error,
            "the stale second delete must reject the patch"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "fn a() {}\nfn b() {}\n",
            "an earlier committed operation must be rolled back"
        );
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "external-change\n",
            "rollback must not overwrite the concurrent writer"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_later_failing_file_leaves_the_earlier_matching_file_untouched() {
        // Every operation is planned before the first byte is written, so a
        // patch whose second file cannot apply must leave the first — which
        // matched perfectly — exactly as it was.
        let (context, dir) = ctx();
        let second = dir.join("src/second.rs");
        std::fs::write(&second, "second-original\n").unwrap();
        let before = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();

        let patch = "*** Begin Patch\n\
                     *** Update File: src/lib.rs\n-fn a() {}\n+fn a() { edited(); }\n\
                     *** Update File: src/second.rs\n-no such line\n+x\n\
                     *** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            before,
            "the matching file must not be written when a later file fails"
        );
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "second-original\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rollback_that_would_clobber_a_concurrent_write_fails_loudly() {
        use fs2::FileExt;

        // File A commits, file B turns out stale — and between the two an
        // external writer also rewrote A. Rolling A back would now discard
        // that write, so rollback must refuse loudly and leave the external
        // content in place rather than quietly "restoring" over it.
        let (context, dir) = ctx();
        let second = dir.join("src/second.rs");
        std::fs::write(&second, "second-original\n").unwrap();

        // The lock must be taken on the SAME path the commit path derives:
        // the workspace root is canonicalized (`/var/…` → `/private/var/…` on
        // macOS), and `target_lock_path` hashes the raw string. Hashing the
        // uncanonicalized `dir`-based path produced a different lock file, the
        // tool never blocked, and this test raced its own external writes
        // (~40% failures under load).
        let second_resolved = context
            .require_workspace()
            .unwrap()
            .root()
            .join("src/second.rs");
        let lock_path = leveler_project::layout::target_lock_path(
            &context.execution.environment,
            &second_resolved,
        );
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        lock.lock_exclusive().unwrap();

        let patch = "*** Begin Patch\n\
                     *** Update File: src/lib.rs\n-fn a() {}\n+fn a() { edited(); }\n\
                     *** Delete File: src/second.rs\n\
                     *** End Patch";
        // A failed rollback is surfaced as a ToolError, not a ToolOutput —
        // capture the Result instead of unwrapping it.
        let task = tokio::spawn({
            let context = context.clone();
            async move {
                ApplyPatchTool
                    .execute(
                        serde_json::json!({ "patch": patch }),
                        context,
                        CancellationToken::new(),
                    )
                    .await
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let now = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
                if now.contains("edited()") {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the first operation should commit before the second lock");

        std::fs::write(dir.join("src/lib.rs"), "external-lib-change\n").unwrap();
        std::fs::write(&second, "external-change\n").unwrap();
        FileExt::unlock(&lock).unwrap();
        drop(lock);

        let message = match task.await.unwrap() {
            Ok(out) => {
                assert!(out.is_error, "the stale delete must reject the patch");
                out.content
            }
            Err(error) => error.to_string(),
        };
        assert!(
            message.contains("rollback"),
            "the failure must say rollback could not complete: {message}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "external-lib-change\n",
            "rollback must not overwrite the concurrent writer"
        );
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "external-change\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_later_op_rolls_back_a_committed_move_completely() {
        use fs2::FileExt;

        // A move is Create(dest) + Remove(source). When a later operation
        // fails, rollback must restore the source and remove the destination:
        // no half-moved pair, no lost file.
        let (context, dir) = ctx();
        let second = dir.join("src/second.rs");
        std::fs::write(&second, "second-original\n").unwrap();
        let before = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();

        // Same canonical-root derivation as the clobber test above: the lock
        // is only a lock if it hashes the path the commit path hashes.
        let second_resolved = context
            .require_workspace()
            .unwrap()
            .root()
            .join("src/second.rs");
        let lock_path = leveler_project::layout::target_lock_path(
            &context.execution.environment,
            &second_resolved,
        );
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        lock.lock_exclusive().unwrap();

        let patch = "*** Begin Patch\n\
                     *** Update File: src/lib.rs\n*** Move to: src/moved.rs\n fn a() {}\n fn b() {}\n\
                     *** Delete File: src/second.rs\n\
                     *** End Patch";
        let task = tokio::spawn({
            let context = context.clone();
            async move {
                ApplyPatchTool
                    .execute(
                        serde_json::json!({ "patch": patch }),
                        context,
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap()
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !dir.join("src/moved.rs").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the move should commit before the second lock");

        std::fs::write(&second, "external-change\n").unwrap();
        FileExt::unlock(&lock).unwrap();
        drop(lock);

        let out = task.await.unwrap();
        assert!(out.is_error, "the stale delete must reject the patch");
        assert_eq!(
            std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            before,
            "the moved-away source must be restored"
        );
        assert!(
            !dir.join("src/moved.rs").exists(),
            "the move destination must be removed on rollback"
        );
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "external-change\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_patch_is_committed_verbatim_the_runtime_never_reformats_it() {
        // The runtime used to run the language formatter over every edited file
        // and re-fingerprint the result. It no longer touches the bytes: a model
        // that wants its code formatted runs the formatter itself, as a command
        // it can see the result of. A hidden mutation would mean the tree on
        // disk is not the tree the model was told it wrote.
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("main.go", "package main\n\nfunc main() {\n}\n")],
        );

        // Deliberately misformatted Go: gofmt would rewrite `x   :=   1`.
        let first = "*** Begin Patch\n*** Update File: main.go\n func main() {\n+\tx   :=   1\n+\t_ = x\n }\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": first }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        let on_disk = std::fs::read_to_string(dir.join("main.go")).unwrap();
        assert!(
            on_disk.contains("x   :=   1"),
            "the patch's own bytes must survive the commit unedited: {on_disk}"
        );

        // And a follow-up edit reads against exactly those bytes.
        let second = "*** Begin Patch\n*** Update File: main.go\n-\tx   :=   1\n+\tx   :=   2\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": second }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            !out.is_error,
            "an edit against the tree the patch actually left behind must not \
             be stale: {}",
            out.content
        );
        assert!(
            std::fs::read_to_string(dir.join("main.go"))
                .unwrap()
                .contains("x   :=   2")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn enforces_max_files_per_step() {
        let (context, dir) = ctx();
        let context = context.with_policy_limits(2); // cap at 2 files
        let patch = "*** Begin Patch\n*** Add File: a.rs\n+a\n*** Add File: b.rs\n+b\n*** Add File: c.rs\n+c\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(out.content.contains("per-step limit"));
        // Nothing should have been written (atomic).
        assert!(!dir.join("a.rs").exists());
        assert!(!dir.join("c.rs").exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn enforces_task_file_budget_on_new_paths() {
        let (context, dir) = ctx();
        // Residual 1 new file; patch tries two new files → refuse before write.
        let context = context.with_command_write_constraints(None, Some(1), vec![]);
        let patch =
            "*** Begin Patch\n*** Add File: a.rs\n+a\n*** Add File: b.rs\n+b\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{}", out.content);
        assert!(
            out.content.contains("task file budget") || out.content.contains("new file"),
            "{}",
            out.content
        );
        assert!(!dir.join("a.rs").exists());
        assert!(!dir.join("b.rs").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn end_to_end_tolerates_indented_header_and_appends_at_eof() {
        // Exercises the real filesystem write path with several
        // tolerances at once: an indented `*** Update File:` header and a
        // context-less pure addition (append at EOF) on a file that has NO
        // trailing newline. The result must be written correctly and normalized.
        // "alpha" carries no trailing newline on purpose.
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("notes.txt", "alpha")],
        );

        let patch =
            "*** Begin Patch\n  *** Update File: notes.txt\n@@\n+beta\n+gamma\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
            "alpha\nbeta\ngamma\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// F-02: Add File and pure-new lines with the runtime placeholder are
    /// refused before any file is created; the explicit literal escape works.
    #[tokio::test]
    async fn placeholder_add_and_new_line_are_refused_unless_literal() {
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("config.txt", "KEEP=1\n")],
        );
        let add = "*** Begin Patch\n*** Add File: new.env\n+API_TOKEN=[REDACTED]\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": add }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{}", out.content);
        assert!(!dir.join("new.env").exists());

        let update = "*** Begin Patch\n*** Update File: config.txt\n@@\n KEEP=1\n+API_TOKEN=[REDACTED]\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": update }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("config.txt")).unwrap(),
            "KEEP=1\n"
        );

        let literal = "*** Begin Patch\n*** Add File: literal.txt\n+[REDACTED]\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": literal, "allow_redacted_literal": true }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("literal.txt")).unwrap(),
            "[REDACTED]\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn rejects_out_of_workspace() {
        let (context, dir) = ctx();
        let patch = "*** Begin Patch\n*** Add File: ../escape.rs\n+x\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// INV-03: the placeholder guard is a preflight for the whole patch, not a
    /// per-file check. One bad file must leave every other file untouched —
    /// otherwise a multi-file patch could damage a secret and still report the
    /// caller a partial result.
    #[tokio::test]
    async fn a_multi_file_patch_with_a_placeholder_writes_nothing() {
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("keep.txt", "keep\n")],
        );
        let patch = "*** Begin Patch\n\
                     *** Add File: clean.txt\n+clean\n\
                     *** Add File: leak.env\n+API_TOKEN=[REDACTED]\n\
                     *** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{}", out.content);
        assert!(!dir.join("clean.txt").exists());
        assert!(!dir.join("leak.env").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("keep.txt")).unwrap(),
            "keep\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// INV-03: rollback restores bytes captured before the patch, and those
    /// bytes may legitimately contain the placeholder. The materialization
    /// guard belongs to new content the model asked for; it must never block
    /// the undo path, or a failed patch could leave a changed workspace.
    #[tokio::test]
    async fn rollback_restores_placeholder_bytes_without_the_materialization_guard() {
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("secret.env", "TOKEN=real-value\n")],
        );
        let path = dir.join("secret.env").canonicalize().unwrap();
        let applied = Applied::Replaced {
            path: path.clone(),
            before: "TOKEN=[REDACTED]\n".into(),
            after: "TOKEN=real-value\n".into(),
            receipt: None,
        };
        rollback_applied(&context, &[applied]).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "TOKEN=[REDACTED]\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Test double for the host memory policy. Tool behavior under test is
    /// routing, preflight ordering and destructive-path refusal; containment,
    /// snapshots and atomic persistence belong to the memory crate's own suite.
    #[derive(Debug)]
    struct FakeMemory {
        root: PathBuf,
        writes: std::sync::Mutex<Vec<(PathBuf, String)>>,
    }

    impl leveler_memory::MemoryAccess for FakeMemory {
        fn validate_read(&self, path: &std::path::Path) -> Result<bool, String> {
            Ok(path.starts_with(&self.root))
        }

        fn record_read(&self, _path: &std::path::Path, _contents: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn preflight_write(
            &self,
            path: &std::path::Path,
            _contents: &[u8],
        ) -> Result<bool, String> {
            if !path.starts_with(&self.root) {
                return Ok(false);
            }
            if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
                return Err(format!(
                    "{} is a protected memory file and cannot be edited directly",
                    path.display()
                ));
            }
            Ok(true)
        }

        fn write_file(
            &self,
            path: &std::path::Path,
            contents: &[u8],
        ) -> Result<leveler_memory::MemoryWrite, String> {
            if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
                return Err(format!(
                    "{} is a protected memory file and cannot be edited directly",
                    path.display()
                ));
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(path, contents).map_err(|error| error.to_string())?;
            self.writes.lock().unwrap().push((
                path.to_path_buf(),
                String::from_utf8_lossy(contents).into_owned(),
            ));
            Ok(leveler_memory::MemoryWrite::Written {
                previous_content: None,
            })
        }

        fn scope_roots(&self) -> [PathBuf; 2] {
            [self.root.clone(), self.root.clone()]
        }
    }

    fn memory_context(
        memory_root: &std::path::Path,
    ) -> (ToolContext, PathBuf, std::sync::Arc<FakeMemory>) {
        let (mut context, dir) = ctx();
        let memory = std::sync::Arc::new(FakeMemory {
            root: memory_root.to_path_buf(),
            writes: std::sync::Mutex::new(Vec::new()),
        });
        context.execution.memory = Some(leveler_memory::MemoryAccessResource(memory.clone()));
        (context, dir, memory)
    }

    #[tokio::test]
    async fn a_memory_topic_add_is_written_through_the_policy() {
        let memory_root = tempfile::tempdir().unwrap();
        let topic = memory_root.path().join("topics/build.md");
        let (context, dir, memory) = memory_context(memory_root.path());
        let patch = format!(
            "*** Begin Patch\n*** Add File: {}\n+# Build\n+Use cargo.\n*** End Patch",
            topic.display()
        );
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(&topic).unwrap(),
            "# Build\nUse cargo.\n"
        );
        let writes = memory.writes.lock().unwrap();
        assert_eq!(writes.len(), 1, "the workspace editor must not write it");
        assert_eq!(writes[0].0, topic);
        assert!(out.content.contains(&format!("A {}", topic.display())));
        assert_eq!(
            out.metadata["modified_files"],
            serde_json::json!([topic.display().to_string()])
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_memory_update_applies_its_hunks_through_the_policy() {
        let memory_root = tempfile::tempdir().unwrap();
        let topic = memory_root.path().join("topics/build.md");
        std::fs::create_dir_all(topic.parent().unwrap()).unwrap();
        std::fs::write(&topic, "# Build\nUse make.\n").unwrap();
        let (context, dir, memory) = memory_context(memory_root.path());
        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n # Build\n-Use make.\n+Use cargo.\n*** End Patch",
            topic.display()
        );
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(&topic).unwrap(),
            "# Build\nUse cargo.\n"
        );
        assert_eq!(memory.writes.lock().unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Destructive memory operations are refused during planning, so an
    /// earlier ordinary change in the same patch is never written.
    #[tokio::test]
    async fn a_memory_delete_or_move_is_rejected_before_any_write() {
        let memory_root = tempfile::tempdir().unwrap();
        let topic = memory_root.path().join("topics/build.md");
        std::fs::create_dir_all(topic.parent().unwrap()).unwrap();
        std::fs::write(&topic, "# Build\n").unwrap();
        let (context, dir, memory) = memory_context(memory_root.path());
        let patch = format!(
            "*** Begin Patch\n*** Add File: src/new.rs\n+fn new() {{}}\n*** Delete File: {}\n*** End Patch",
            topic.display()
        );
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            out.content.contains("cannot delete or move memory files"),
            "{}",
            out.content
        );
        assert!(!dir.join("src/new.rs").exists(), "nothing may be written");
        assert_eq!(std::fs::read_to_string(&topic).unwrap(), "# Build\n");

        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n*** Move to: {}\n-# Build\n+# Build\n*** End Patch",
            topic.display(),
            memory_root.path().join("topics/other.md").display()
        );
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            out.content.contains("cannot delete or move memory files"),
            "{}",
            out.content
        );
        assert!(memory.writes.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&topic).unwrap(), "# Build\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A protected memory file (state database, manifest) is refused by the
    /// policy during preflight, before the ordinary workspace change lands.
    #[tokio::test]
    async fn a_protected_memory_write_is_rejected_before_any_write() {
        let memory_root = tempfile::tempdir().unwrap();
        let protected = memory_root.path().join("memory_state.sqlite");
        let (context, dir, _memory) = memory_context(memory_root.path());
        let patch = format!(
            "*** Begin Patch\n*** Add File: src/new.rs\n+fn new() {{}}\n*** Add File: {}\n+x\n*** End Patch",
            protected.display()
        );
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            out.content.contains("protected memory file"),
            "{}",
            out.content
        );
        assert!(!dir.join("src/new.rs").exists(), "nothing may be written");
        assert!(!protected.exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod alias_identity_tests {
    use super::*;

    /// F-18: the stale-write key is the resolved resource identity, not the
    /// model's spelling. `a.txt` read and `./a.txt` patch target the same
    /// object; an outside edit must still be refused.
    #[tokio::test]
    async fn dot_slash_alias_cannot_bypass_the_stale_write_check() {
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "one\n")],
        );
        crate::tools::read_file::ReadFileTool
            .execute(
                serde_json::json!({"path": "a.txt"}),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        // An outside writer changes the file after the read.
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: ./a.txt\n@@\n-two\n+patched\n*** End Patch";
        let out = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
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
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "two\n",
            "the outside edit must survive"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod resume_observation_tests {
    use super::*;

    #[tokio::test]
    async fn a_resumed_window_must_read_before_patching_an_existing_file() {
        let (context, dir) = super::super::test_ctx(
            leveler_execution::PermissionProfile::Assisted,
            &[("a.txt", "old\n")],
        );
        context.execution.file_state.set_require_observation(true);
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch";
        let refused = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context.clone(),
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

        crate::tools::read_file::ReadFileTool
            .execute(
                serde_json::json!({"path": "a.txt"}),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let allowed = ApplyPatchTool
            .execute(
                serde_json::json!({ "patch": patch }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!allowed.is_error, "{}", allowed.content);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}
