//! `edit` — replace an exact piece of a file's text.
//!
//! The model-facing edit protocol shared by the comparison products: give the
//! exact text to replace and the replacement, and require it to be unique
//! unless every occurrence is intended. The whole call is planned and written
//! through [`WorkspaceEditor`], so compare-and-swap, the write scope, the
//! checkpoint and rollback are the same guarantees the edit path always had; only the
//! grammar is smaller.

use std::path::PathBuf;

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
    /// Path to the file, relative to the workspace root (an approved absolute
    /// path is also accepted).
    path: String,
    /// The exact text to replace. Copy it from the file, including indentation.
    /// The call is refused when this text is absent or not unique.
    #[schemars(length(min = 1))]
    old_text: String,
    /// The replacement text. Use an empty string to delete the matched text.
    #[serde(default)]
    new_text: String,
    /// Replace every occurrence. Defaults to false: a call with more than one
    /// match is refused so the model must include enough context to identify
    /// the intended location. Set this only when every occurrence should
    /// change.
    #[serde(default)]
    replace_all: bool,
    /// Set only when the user explicitly asked for the literal text
    /// [REDACTED] in the replacement. Defaults to false.
    #[serde(default)]
    allow_redacted_literal: bool,
}

pub struct EditTool;

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &'static str {
        "edit"
    }

    fn description(&self) -> &'static str {
        "Edit part of an existing file by replacing exact text. `old_text` must \
         match the file byte for byte and, by default, exactly once. Include \
         enough surrounding lines to make it unique; a call with several \
         matches is refused with their line numbers. `new_text` may be empty to \
         delete. Nothing is written when any check fails. Overwriting a file \
         that changed since you read it is refused. Use write to create a \
         file or replace its whole contents. [REDACTED] in new_text is refused \
         because it is the runtime's hidden-secret placeholder; set \
         allow_redacted_literal only when the user explicitly asked for that \
         literal text."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::closed_schema_of::<Input>()
    }

    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        if input.get("old_string").is_some() || input.get("new_string").is_some() {
            return Some(
                "edit takes `old_text` and `new_text`, not `old_string`/`new_string` — \
                 nothing was written."
                    .to_string(),
            );
        }
        if input.get("file_path").is_some() || input.get("target_file").is_some() {
            return Some(
                "edit takes the file path in `path`, not `file_path`/`target_file` — \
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

    async fn grant_bindings(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Result<Option<Vec<leveler_coding_grants::GrantBinding>>, String> {
        use leveler_coding_grants::Capability::{FilesystemRead, FilesystemWrite};
        let Some(path) = input.get("path").and_then(serde_json::Value::as_str) else {
            return Ok(None);
        };
        let bindings = crate::workspace::filesystem_grant_bindings(
            context,
            path,
            &[FilesystemRead, FilesystemWrite],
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
        if input.old_text.is_empty() {
            return Ok(ToolOutput::error(
                "`old_text` must not be empty — nothing was written. Give the exact text to \
                 replace; use write to create a file or rewrite it end to end.",
            ));
        }

        // Memory files are persisted by the host policy, which owns their
        // containment, read-before-write snapshot, and manifest refresh. The
        // workspace editor never sees them.
        let memory_path = PathBuf::from(&input.path);
        let is_memory = match crate::memory_access::validate_read(&context, &memory_path) {
            Ok(is_memory) => is_memory,
            Err(reason) => return Ok(ToolOutput::error(reason)),
        };
        if is_memory {
            return edit_memory_file(&context, &input, &memory_path).await;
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

        let lexical = context.execution_workspace()?.lexical_identity(&input.path);
        if context.execution.file_state.retargeted(&lexical, &resolved) {
            return Ok(ToolOutput::error(format!(
                "{} now resolves to a different file than the one you read — nothing was \
                 written. Re-read {}, then build the edit against what is there now.",
                input.path, input.path
            )));
        }
        let existing = match tokio::fs::read_to_string(&resolved).await {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ToolOutput::error(format!(
                    "cannot edit missing file {} — nothing was written. Use write to create \
                     it.",
                    input.path
                )));
            }
            Err(error) => {
                return Ok(ToolOutput::error(format!(
                    "cannot read {} as UTF-8 text to edit it: {error} — nothing was written.",
                    input.path
                )));
            }
        };

        // A partial edit is anchored in text the model copied from a read. If
        // an observation exists and the file has moved on, the edit was built
        // against stale contents. A resumed window has no observation; the
        // exact-match requirement (and the editor's CAS) remains the guard.
        match context
            .execution
            .file_state
            .staleness(&resolved, existing.as_bytes())
        {
            Staleness::Changed => {
                return Ok(ToolOutput::error(format!(
                    "{} changed since you read it — nothing was written. Re-read it and build \
                     the edit against what is there now.",
                    input.path
                )));
            }
            Staleness::Unchanged | Staleness::Unobserved => {}
        }

        let edit = match plan_edit(&existing, &input, &input.path) {
            Ok(edit) => edit,
            Err(message) => return Ok(ToolOutput::error(message)),
        };
        if edit.replacements == 0 {
            return Ok(ToolOutput::ok(format!(
                "No change to {}: the old and new text are identical.",
                input.path
            )));
        }

        match WorkspaceEditor::replace(
            &context,
            &resolved,
            &existing,
            &edit.updated,
            input.allow_redacted_literal,
        )
        .await?
        {
            Commit::Written => {}
            Commit::Stale => {
                return Ok(ToolOutput::error(format!(
                    "{} changed on disk while this edit was being committed — nothing was \
                     written. Re-read it and try again.",
                    input.path
                )));
            }
            Commit::Rejected(message) => return Ok(ToolOutput::error(message)),
        }
        // Re-fingerprint so this write is not mistaken for an outside change.
        context
            .execution
            .file_state
            .record(&resolved, edit.updated.as_bytes());
        context
            .execution
            .file_state
            .record_identity(&lexical, &resolved);

        let mut meta = serde_json::json!({ "modified_files": [input.path.clone()] });
        if let Some(diff) = super::applied_diff::file_diff(&input.path, &existing, &edit.updated) {
            meta["applied_diff"] = serde_json::Value::String(diff);
        }
        let noun = if edit.replacements == 1 {
            "replacement"
        } else {
            "replacements"
        };
        Ok(ToolOutput::ok(format!(
            "Updated {} ({} {noun})",
            input.path, edit.replacements
        ))
        .with_metadata(meta))
    }
}

struct PlannedEdit {
    updated: String,
    replacements: usize,
}

/// Locate every non-overlapping occurrence of `old_text` and compute the new
/// contents. Refuses absent and ambiguous matches by name; never guesses a
/// location.
///
/// A file with one uniform line ending accepts the other spelling of the same
/// text: the model reads through a line-oriented view and may copy `\n` from a
/// CRLF file. Only when the exact bytes do not match is the line ending
/// adapted, and the replacement is written back in the file's ending. A file
/// with mixed endings is matched exactly only.
fn plan_edit(existing: &str, input: &Input, path: &str) -> Result<PlannedEdit, String> {
    let file_ending = uniform_line_ending(existing);
    let mut old_text = input.old_text.clone();
    let mut matches = find_matches(existing, &old_text);
    let mut adapted = false;
    if matches.is_empty()
        && let Some(ending) = file_ending
    {
        let converted = adapt_line_endings(&old_text, ending);
        if converted != old_text {
            let converted_matches = find_matches(existing, &converted);
            if !converted_matches.is_empty() {
                old_text = converted;
                matches = converted_matches;
                adapted = true;
            }
        }
    }
    if matches.is_empty() {
        return Err(format!(
            "`old_text` was not found in {path} — nothing was written. Read the file and copy \
             the exact text, including indentation."
        ));
    }
    if matches.len() > 1 && !input.replace_all {
        let lines: Vec<String> = matches
            .iter()
            .take(10)
            .map(|index| line_number(existing, *index).to_string())
            .collect();
        return Err(format!(
            "`old_text` appears {} times in {path} (lines {}) — nothing was written. Include \
             more surrounding text to make it unique, or set replace_all=true only when every \
             occurrence should change.",
            matches.len(),
            lines.join(", ")
        ));
    }
    let new_text = if adapted {
        adapt_line_endings(
            &input.new_text,
            file_ending.expect("adapted implies an ending"),
        )
    } else {
        input.new_text.clone()
    };
    let updated = if input.replace_all {
        existing.replace(&old_text, &new_text)
    } else {
        existing.replacen(&old_text, &new_text, 1)
    };
    let replacements = if updated == existing {
        0
    } else if input.replace_all {
        matches.len()
    } else {
        1
    };
    Ok(PlannedEdit {
        updated,
        replacements,
    })
}

fn find_matches(text: &str, needle: &str) -> Vec<usize> {
    text.match_indices(needle).map(|(index, _)| index).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineEnding {
    Lf,
    Crlf,
}

/// The file's line ending when it uses exactly one convention. A file with no
/// newline is LF-neutral; a mixed file is `None` and never rewritten by
/// adaptation.
fn uniform_line_ending(text: &str) -> Option<LineEnding> {
    let lf = text.bytes().filter(|byte| *byte == b'\n').count();
    let crlf = text.matches("\r\n").count();
    if lf == 0 {
        Some(LineEnding::Lf)
    } else if crlf == lf {
        Some(LineEnding::Crlf)
    } else if crlf == 0 {
        Some(LineEnding::Lf)
    } else {
        None
    }
}

fn adapt_line_endings(text: &str, ending: LineEnding) -> String {
    match ending {
        LineEnding::Lf => text.replace("\r\n", "\n"),
        LineEnding::Crlf => {
            let mut out = String::with_capacity(text.len() + text.matches('\n').count());
            let mut chars = text.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '\r' if chars.peek() == Some(&'\n') => {
                        out.push('\r');
                        out.push('\n');
                        chars.next();
                    }
                    '\r' => out.push('\r'),
                    '\n' => {
                        out.push('\r');
                        out.push('\n');
                    }
                    _ => out.push(c),
                }
            }
            out
        }
    }
}

fn line_number(text: &str, byte_index: usize) -> usize {
    text[..byte_index]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1
}

/// Edit one host-memory file through the memory policy. The policy owns the
/// read snapshot and the manifest refresh; the workspace editor is not
/// involved.
async fn edit_memory_file(
    context: &ToolContext,
    input: &Input,
    path: &std::path::Path,
) -> Result<ToolOutput, ToolError> {
    let existing = match tokio::fs::read_to_string(path).await {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ToolOutput::error(format!(
                "cannot edit missing memory file {} — nothing was written. Use write to \
                 create it.",
                input.path
            )));
        }
        Err(error) => {
            return Ok(ToolOutput::error(format!(
                "cannot read memory file {} as UTF-8 text: {error} — nothing was written.",
                input.path
            )));
        }
    };
    let edit = match plan_edit(&existing, input, &input.path) {
        Ok(edit) => edit,
        Err(message) => return Ok(ToolOutput::error(message)),
    };
    if edit.replacements == 0 {
        return Ok(ToolOutput::ok(format!(
            "No change to {}: the old and new text are identical.",
            input.path
        )));
    }
    match crate::memory_access::preflight_write(context, path, edit.updated.as_bytes()).await {
        Ok(true) => {}
        Ok(false) => {
            return Ok(ToolOutput::error(
                "the memory policy accepted this file for reading but not for writing; nothing \
                 was written",
            ));
        }
        Err(reason) => return Ok(ToolOutput::error(reason)),
    }
    match crate::memory_access::write(context, path, edit.updated.as_bytes()).await {
        Ok(leveler_memory::MemoryWrite::Written { .. }) => {
            let mut meta = serde_json::json!({ "modified_files": [input.path.clone()] });
            if let Some(diff) =
                super::applied_diff::file_diff(&input.path, &existing, &edit.updated)
            {
                meta["applied_diff"] = serde_json::Value::String(diff);
            }
            let noun = if edit.replacements == 1 {
                "replacement"
            } else {
                "replacements"
            };
            Ok(ToolOutput::ok(format!(
                "Updated {} ({} {noun})",
                input.path, edit.replacements
            ))
            .with_metadata(meta))
        }
        Ok(leveler_memory::MemoryWrite::Outside) => Ok(ToolOutput::error(
            "the memory policy accepted this path but did not persist it; nothing was written",
        )),
        Err(reason) => Ok(ToolOutput::error(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Tool;

    fn tool() -> EditTool {
        EditTool
    }

    async fn run_in(dir: &std::path::Path, input: serde_json::Value) -> ToolOutput {
        let workspace = leveler_execution::Workspace::new(dir).unwrap();
        let context = ToolContext::new(workspace, leveler_execution::PermissionProfile::Assisted);
        tool()
            .execute(input, context, CancellationToken::new())
            .await
            .unwrap()
    }

    fn workspace() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[tokio::test]
    async fn applied_diff_is_local_in_a_large_file() {
        let dir = workspace();
        let original: String = (1..=10_000)
            .map(|line| format!("record {line:05}\n"))
            .collect();
        std::fs::write(dir.path().join("large.txt"), original).unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path":"large.txt", "old_text":"record 05000", "new_text":"record CHANGED"
            }),
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        let diff = out.metadata["applied_diff"].as_str().unwrap();
        assert_eq!(diff.lines().count(), 11, "{} bytes", diff.len());
        assert!(diff.contains("@@ -4997,7 +4997,7 @@\n record 04997"));
        assert!(diff.contains("-record 05000\n+record CHANGED\n"));
        assert!(diff.ends_with(" record 05003\n"));
    }

    #[tokio::test]
    async fn applied_diff_merges_nearby_matches_without_replacing_context() {
        let dir = workspace();
        std::fs::write(dir.path().join("a.txt"), "甲甲\r\n保留\r\n甲\r\n").unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path":"a.txt", "old_text":"甲", "new_text":"乙", "replace_all":true
            }),
        )
        .await;
        assert!(out.content.contains("3 replacements"), "{}", out.content);
        let diff = out.metadata["applied_diff"].as_str().unwrap();
        assert_eq!(
            diff.lines().skip(2).collect::<Vec<_>>(),
            ["@@ -1,3 +1,3 @@", "-甲甲", "+乙乙", " 保留", "-甲", "+乙"]
        );
    }

    #[tokio::test]
    async fn one_unique_replacement_is_written() {
        let dir = workspace();
        std::fs::write(dir.path().join("config.rs"), "timeout = 10\n").unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "config.rs",
                "old_text": "timeout = 10",
                "new_text": "timeout = 30"
            }),
        )
        .await;
        assert!(!out.is_error, "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.rs")).unwrap(),
            "timeout = 30\n"
        );
        assert!(out.content.contains("1 replacement"), "{out:?}");
        assert!(out.metadata["applied_diff"].as_str().is_some());
    }

    #[tokio::test]
    async fn missing_text_is_refused_and_nothing_is_written() {
        let dir = workspace();
        let original = "alpha\nbeta\n";
        std::fs::write(dir.path().join("a.txt"), original).unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "a.txt",
                "old_text": "gamma",
                "new_text": "delta"
            }),
        )
        .await;
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("not found"), "{out:?}");
        assert!(out.metadata.get("applied_diff").is_none());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn a_non_unique_match_is_refused_with_line_numbers() {
        let dir = workspace();
        let original = "x = 1\ny = 2\nx = 1\n";
        std::fs::write(dir.path().join("a.txt"), original).unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "a.txt",
                "old_text": "x = 1",
                "new_text": "x = 9"
            }),
        )
        .await;
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("2 times"), "{out:?}");
        assert!(out.content.contains("lines 1, 3"), "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn replace_all_changes_every_occurrence() {
        let dir = workspace();
        std::fs::write(dir.path().join("a.txt"), "x = 1\ny = 2\nx = 1\n").unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "a.txt",
                "old_text": "x = 1",
                "new_text": "x = 9",
                "replace_all": true
            }),
        )
        .await;
        assert!(!out.is_error, "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "x = 9\ny = 2\nx = 9\n"
        );
    }

    #[tokio::test]
    async fn unicode_and_crlf_are_matched_as_bytes() {
        let dir = workspace();
        let original = "第一行\r\n第二行 timeout = 10\r\n第三行\r\n";
        std::fs::write(dir.path().join("中文.txt"), original).unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "中文.txt",
                "old_text": "第二行 timeout = 10",
                "new_text": "第二行 timeout = 30"
            }),
        )
        .await;
        assert!(!out.is_error, "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("中文.txt")).unwrap(),
            "第一行\r\n第二行 timeout = 30\r\n第三行\r\n"
        );
    }

    #[tokio::test]
    async fn a_redacted_placeholder_is_refused_without_explicit_consent() {
        let dir = workspace();
        std::fs::write(dir.path().join("a.txt"), "value = 1\n").unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "a.txt",
                "old_text": "value = 1",
                "new_text": "[REDACTED]"
            }),
        )
        .await;
        assert!(out.is_error, "{out:?}");
        assert!(out.content.to_lowercase().contains("redacted"), "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "value = 1\n"
        );
    }

    #[test]
    fn line_ending_adaptation_does_not_double_carriage_returns() {
        assert_eq!(
            adapt_line_endings("a\r\nb\n", LineEnding::Crlf),
            "a\r\nb\r\n"
        );
        assert_eq!(adapt_line_endings("a\r\nb", LineEnding::Lf), "a\nb");
        assert_eq!(uniform_line_ending("a\nb\n"), Some(LineEnding::Lf));
        assert_eq!(uniform_line_ending("a\r\nb\r\n"), Some(LineEnding::Crlf));
        assert_eq!(uniform_line_ending("a\r\nb\n"), None);
    }

    #[tokio::test]
    async fn a_crlf_file_accepts_an_lf_edit_and_keeps_crlf() {
        let dir = workspace();
        let original = "第一行\r\n第二行\r\n";
        std::fs::write(dir.path().join("crlf.txt"), original).unwrap();
        let out = run_in(
            dir.path(),
            serde_json::json!({
                "path": "crlf.txt",
                "old_text": "第二行\n",
                "new_text": "第二行改\n"
            }),
        )
        .await;
        assert!(!out.is_error, "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("crlf.txt")).unwrap(),
            "第一行\r\n第二行改\r\n"
        );
    }

    #[tokio::test]
    async fn a_file_changed_after_read_is_refused() {
        let dir = workspace();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "value = 1\n").unwrap();
        let workspace = leveler_execution::Workspace::new(dir.path()).unwrap();
        let context = ToolContext::new(workspace, leveler_execution::PermissionProfile::Assisted);
        // Observe the file, then let another writer change it. The tracker
        // keys on the resolved path, exactly as read records it.
        let observed = std::fs::canonicalize(&path).unwrap();
        context
            .execution
            .file_state
            .record(&observed, b"value = 1\n");
        std::fs::write(&path, "value = 2\n").unwrap();
        let out = tool()
            .execute(
                serde_json::json!({
                    "path": "a.txt",
                    "old_text": "value = 1",
                    "new_text": "value = 3"
                }),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("changed since you read it"), "{out:?}");
        assert!(out.metadata.get("applied_diff").is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "value = 2\n");
    }
}
