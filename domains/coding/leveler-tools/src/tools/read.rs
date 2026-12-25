//! `read` — the `read` primitive: a bounded window of one text file.
//!
//! The tool owns the model-facing contract (schema, rendering, paging copy).
//! Everything filesystem-shaped belongs to
//! [`crate::workspace::WorkspaceReader`].

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};
use crate::workspace::{BoundedRead, Clip, ReadError, ReadWindow, WorkspaceReader};

/// The character between the right-aligned line number and the line's own
/// text. A visible non-whitespace anchor cannot be mistaken for indentation
/// when the model copies a line into a patch; `line_overhead` charges its
/// exact byte width.
const ANCHOR: &str = "\u{2502}";

/// Bytes `render_line` adds around a line's own text: the right-aligned line
/// number, the anchor, and the newline. The reader charges this against the
/// result budget so the rendered output really does fit.
fn line_overhead(number: usize) -> usize {
    number.to_string().len().max(6) + ANCHOR.len() + 1
}

fn render_line(number: usize, text: &str) -> String {
    format!("{number:>6}{ANCHOR}{text}\n")
}

/// Ceiling on the bytes of file content returned per call; windows page through
/// the rest. The effective budget is the turn's tool-result budget
/// ([`crate::tool::ToolPolicy::tool_output_budget`]) minus [`MARKER_RESERVE`],
/// so this tool's own paging marker is the only truncation the model sees: a
/// result the registry's central cap had to chop would carry a `start_line=N`
/// that points past an elided middle, and the model would page over lines it
/// never saw. This ceiling still applies when a budget is larger than it.
const MAX_BYTES: usize = 256 * 1024;
/// Bytes held back from the budget for the paging marker, so appending it
/// cannot push the result over the cap.
const MARKER_RESERVE: usize = 512;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Path to the file, relative to the workspace root (an absolute path is
    /// read as given).
    path: String,
    /// Optional 1-based first line to include.
    #[serde(default)]
    start_line: Option<usize>,
    /// Optional 1-based last line to include (inclusive).
    #[serde(default)]
    end_line: Option<usize>,
}

pub struct ReadTool;

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &'static str {
        "read"
    }

    fn description(&self) -> &'static str {
        "Read a UTF-8 text file and return it with 1-based line numbers. The \
         right-aligned line number and the single character after it form a display anchor, \
         not file content: when copying text into an edit, copy only \
         the text after it. A \
         relative path is resolved from the workspace root. An absolute path \
         is read as given; an ordinary agent's reads are not confined to the \
         workspace, while a review/investigation seat reads only its reviewed \
         object. A `~` \
         prefix is not home-expanded. Credential files such as `.env` and \
         private keys require approval outside full-access mode. A directory path is an error; this tool \
         does not list directories. `start_line`/`end_line` return that \
         inclusive range; omitting both returns the whole file. A result too \
         large for one call is cut at a line boundary and names the line to \
         continue from."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::closed_schema_of::<Input>()
    }

    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        if input.get("offset").is_some() || input.get("limit").is_some() {
            return Some(
                "read takes `start_line` (1-based first line) and `end_line` (inclusive \
                 last line), not `offset`/`limit` — nothing was read. Example: \
                 {\"path\": \"src/lib.rs\", \"start_line\": 120, \"end_line\": 180}."
                    .to_string(),
            );
        }
        if input.get("file_path").is_some() || input.get("target_file").is_some() {
            return Some(
                "read takes the file path in `path`, not `file_path`/`target_file` — \
                 nothing was read."
                    .to_string(),
            );
        }
        None
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    /// Pure in-process file read: no write, no subprocess, no language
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
        // The runtime control namespace holds the trusted-local credential.
        // Refuse it before opening anything, whatever path grant the call has.
        if let Some(reason) = context.security_control_read_denied(&input.path) {
            return Ok(ToolOutput::error(reason));
        }
        // Page at the budget the registry will enforce, less the room the
        // marker needs. `saturating_sub` keeps a pathologically small budget
        // from wrapping; the registry's own floor keeps it sane in practice.
        let max_bytes = context
            .policy
            .tool_output_budget
            .saturating_sub(MARKER_RESERVE)
            .clamp(1, MAX_BYTES);
        let window =
            ReadWindow::rendered(input.start_line, input.end_line, max_bytes, line_overhead);

        if let Some((grant, reference)) = context.skill_reference_for_path(&input.path) {
            // Package approval admits instruction bytes, not a broader workspace read scope.
            context
                .execution_workspace()?
                .resolve_for_read(&input.path)?;
            let trust = super::skills::current_skill_trust(&context)?;
            let checked =
                tokio::task::spawn_blocking(move || grant.read_reference(&reference, &trust));
            let bytes = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Ok(ToolOutput::error("read cancelled")),
                result = checked => match result {
                    Ok(Ok(bytes)) => bytes,
                    Ok(Err(error)) => return Ok(ToolOutput::error(error)),
                    Err(error) => return Err(ToolError::Io(error.to_string())),
                }
            };
            return match WorkspaceReader::read_window(
                bytes.as_slice(),
                bytes.len() as u64,
                window,
                &cancellation,
            )
            .await
            {
                Ok(read) => Ok(ToolOutput::ok(render_result(read, max_bytes))),
                Err(ReadError::Cancelled) => Ok(ToolOutput::error("read cancelled")),
                Err(ReadError::Binary) => Ok(ToolOutput::error(
                    "the verified skill reference contains NUL bytes",
                )),
                Err(error) => Err(ToolError::Io(format!(
                    "verified skill reference: {error:?}"
                ))),
            };
        }

        if let Some(reason) = context.skill_content_read_denied(&input.path) {
            return Ok(ToolOutput::error(reason));
        }
        if let Some(reason) = context.read_scope_denied(&input.path) {
            return Ok(ToolOutput::error(reason));
        }
        // The handle is opened under the workspace's confinement decision, so
        // a path swapped after resolution cannot redirect the read: a review
        // seat reads the object it was authorised to read, not a path.
        let (path, file) = match context.execution_workspace()?.open_read(&input.path) {
            Ok(opened) => opened,
            Err(leveler_execution::WorkspaceError::ReadOpen {
                kind: std::io::ErrorKind::NotFound,
                ..
            }) => {
                return Ok(ToolOutput::error(crate::recoverable::missing_file(
                    &input.path,
                )));
            }
            Err(leveler_execution::WorkspaceError::ReadOpen {
                kind: std::io::ErrorKind::IsADirectory,
                ..
            }) => {
                return Ok(ToolOutput::error(crate::recoverable::path_is_directory(
                    &input.path,
                )));
            }
            Err(error) => return Err(error.into()),
        };
        // A memory file is read through its own policy: excluded or escaping
        // paths fail here rather than revealing anything, and a successful
        // read records the snapshot a later edit is checked against.
        let is_memory = match crate::memory_access::validate_read(&context, &path) {
            Ok(is_memory) => is_memory,
            Err(reason) => return Ok(ToolOutput::error(reason)),
        };

        let read = match WorkspaceReader::read(file, window, &cancellation).await {
            Ok(read) => read,
            Err(ReadError::NotFound) => {
                return Ok(ToolOutput::error(crate::recoverable::missing_file(
                    &input.path,
                )));
            }
            Err(ReadError::IsDirectory) => {
                return Ok(ToolOutput::error(crate::recoverable::path_is_directory(
                    &input.path,
                )));
            }
            Err(ReadError::NotUtf8 { line }) => {
                return Ok(ToolOutput::error(format!(
                    "`{}` is not valid UTF-8: decoding fails at line {line}. The file \
                     was not read; its bytes are not text and no substitute text was \
                     invented for them.",
                    input.path
                )));
            }
            Err(ReadError::Binary) => {
                return Ok(ToolOutput::error(format!(
                    "`{}` contains NUL bytes, so it is not a text file.",
                    input.path
                )));
            }
            Err(ReadError::Cancelled) => return Ok(ToolOutput::error("read cancelled")),
            Err(ReadError::Io(message)) => {
                return Err(ToolError::Io(format!("read {}: {message}", input.path)));
            }
        };

        // The observation this read took is what a later `edit`/`write` checks
        // its precondition against. Bind both the canonical object and the
        // request path, so a symlink retarget cannot redirect a later write to
        // another object that also happens to be observed.
        let lexical = context.execution_workspace()?.lexical_identity(&input.path);
        context
            .execution
            .file_state
            .record_identity(&lexical, &path);
        let first_line = read
            .lines
            .first()
            .map(|(number, _)| *number)
            .unwrap_or(input.start_line.unwrap_or(1));
        let last_line = read
            .lines
            .last()
            .map(|(number, _)| *number)
            .unwrap_or(first_line);
        context.execution.file_state.record_read(
            &path,
            read.observation.fingerprint,
            read.observation.total_lines,
            read.observation.file_bytes,
            first_line,
            last_line,
        );

        if is_memory {
            // Memory files are small and capped by the policy; the snapshot
            // must be the exact bytes, not the rendered window.
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|error| ToolError::Io(format!("read {}: {error}", input.path)))?;
            if let Err(reason) = crate::memory_access::record_read(&context, &path, bytes).await {
                return Ok(ToolOutput::error(reason));
            }
        }

        Ok(ToolOutput::ok(render_result(read, max_bytes)))
    }
}

fn render_result(read: BoundedRead, max_bytes: usize) -> String {
    let total_lines = read.observation.total_lines;
    let mut out = String::new();
    for (number, text) in &read.lines {
        out.push_str(&render_line(*number, text));
    }
    match read.clip {
        Clip::None => {
            if read.lines.is_empty() {
                out.push_str(&format!(
                    "(no lines in the requested range; the file has {total_lines} lines)\n"
                ));
            }
        }
        Clip::AtLine { next_line } => {
            out.push_str(&format!(
                "… [truncated: lines {}–{} of {total_lines} lines shown ({} bytes \
                 / ~{} tokens total); continue with start_line={next_line}]\n",
                read.lines.first().map(|(n, _)| *n).unwrap_or(next_line),
                next_line.saturating_sub(1),
                read.observation.file_bytes,
                crate::registry::approx_tokens(read.observation.file_bytes as usize),
            ));
        }
        Clip::InsideLine { line, line_bytes } => {
            out.push_str(&format!(
                "… [truncated inside line {line} of {total_lines}: that single line is \
                 {line_bytes} bytes, more than this call's {max_bytes}-byte result \
                 budget]\n"
            ));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ctx_with(file: &str, content: &str) -> (ToolContext, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("leveler-read-{}", super::super::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file), content).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        (
            ToolContext::new(ws, leveler_execution::PermissionProfile::RequestApproval),
            dir,
        )
    }

    #[tokio::test]
    async fn reads_with_line_numbers() {
        let (ctx, dir) = ctx_with("a.txt", "one\ntwo\nthree\n").await;
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "a.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.content.contains(&format!("     1{ANCHOR}one")));
        assert!(out.content.contains(&format!("     3{ANCHOR}three")));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The anchor is a display prefix, never content: tabs, spaces, trailing
    /// spaces, Unicode and CR bytes after it are returned byte-for-byte. This
    /// is the invariant both A/B formats share.
    #[test]
    fn the_anchor_does_not_change_the_line_content() {
        for text in [
            "",
            "\tindented",
            "    spaces  ",
            "混合\t 内容",
            "fn main() {}",
            "carriage\r",
        ] {
            let rendered = render_line(7, text);
            let prefix = format!("{:>6}{ANCHOR}", 7);
            let expected = format!("{text}\n");
            assert_eq!(
                rendered.strip_prefix(&prefix),
                Some(expected.as_str()),
                "text after the anchor must be the original line: {text:?}"
            );
        }
    }

    #[tokio::test]
    async fn respects_line_range() {
        let (ctx, dir) = ctx_with("a.txt", "l1\nl2\nl3\nl4\n").await;
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "a.txt", "start_line": 2, "end_line": 3}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.content.contains("l2"));
        assert!(out.content.contains("l3"));
        assert!(!out.content.contains("l1"));
        assert!(!out.content.contains("l4"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn range_past_the_byte_cap_still_returns_lines() {
        // Lock the bug: a line range that starts past the output cap must
        // still return content — the byte cap limits the *output*, not which
        // part of the file is reachable.
        let per_line = 58;
        let n = crate::registry::MAX_TOOL_OUTPUT / per_line + 200;
        let mut content = String::new();
        for i in 0..n {
            content.push_str(&format!("l{i:06}-{}\n", "x".repeat(per_line - 9)));
        }
        let (ctx, dir) = ctx_with("big.txt", &content).await;
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "big.txt", "start_line": n - 5, "end_line": n}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert!(
            out.content.contains(&format!("l{:06}", n - 3)),
            "tail range must be readable: {}",
            &out.content[..out.content.len().min(300)]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn truncation_marker_reports_total_lines_and_paging() {
        // A truncated read must tell the model how big the file is and how to
        // page through it, not a bare "[truncated]".
        let per_line = 58;
        let n = crate::registry::MAX_TOOL_OUTPUT / per_line + 200;
        let mut content = String::new();
        for i in 0..n {
            content.push_str(&format!("l{i:06}-{}\n", "x".repeat(per_line - 9)));
        }
        let (ctx, dir) = ctx_with("big.txt", &content).await;
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "big.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error);
        assert!(
            out.content.contains(&format!("of {n} lines")),
            "marker must state the total line count: {}",
            &out.content[out.content.len().saturating_sub(300)..]
        );
        assert!(
            out.content.contains("start_line="),
            "marker must tell the model how to continue: {}",
            &out.content[out.content.len().saturating_sub(300)..]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The registry caps every result at the per-turn budget. `read`
    /// must page at that same budget so its own marker is the only
    /// truncation the model sees: a `start_line=N` that points past a
    /// middle the central cap elided would make the model skip lines it
    /// never saw.
    #[tokio::test]
    async fn paging_marker_points_at_the_first_unseen_line_under_the_central_cap() {
        let budget = 8 * 1024;
        let per_line = 58;
        let n = budget * 3 / per_line;
        let mut content = String::new();
        for i in 0..n {
            content.push_str(&format!("l{i:06}-{}\n", "x".repeat(per_line - 9)));
        }
        let (mut ctx, dir) = ctx_with("big.txt", &content).await;
        ctx.policy.tool_output_budget = budget;
        let out = crate::default_registry()
            .execute(
                "read",
                serde_json::json!({"path": "big.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{}", out.content);
        assert!(
            !out.content.contains("elided to fit the context"),
            "the tool must page under the budget itself, not be chopped by the central cap"
        );
        let marker = out
            .content
            .rfind("continue with start_line=")
            .expect("paging marker");
        let next: usize = out.content[marker + "continue with start_line=".len()..]
            .trim_end_matches(|c: char| !c.is_ascii_digit())
            .trim_end_matches(']')
            .trim_end()
            .parse()
            .expect("start_line number");
        // Every line before the pointer was shown, contiguously, so the model
        // resumes exactly where it stopped reading.
        for line in 1..next {
            assert!(
                out.content
                    .contains(&format!("{line:>6}{ANCHOR}l{:06}-", line - 1)),
                "line {line} must be present before start_line={next}"
            );
        }
        assert!(
            !out.content.contains(&format!("{next:>6}{ANCHOR}")),
            "start_line={next} must be the first line NOT shown"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn one_very_long_line_is_clipped_before_formatting() {
        let (ctx, dir) = ctx_with(
            "long.txt",
            &"x".repeat(crate::registry::MAX_TOOL_OUTPUT * 2),
        )
        .await;
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "long.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert!(
            out.content.len() <= crate::registry::MAX_TOOL_OUTPUT + MARKER_RESERVE,
            "a single line must not allocate/return the whole file: {} bytes",
            out.content.len()
        );
        assert!(out.content.contains("truncated inside line 1"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn missing_file_is_model_error() {
        let (ctx, dir) = ctx_with("a.txt", "x").await;
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "nope.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(
            out.content.contains("file not found") && !out.content.contains("ls"),
            "missing file should be recoverable: {}",
            out.content
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn directory_path_reports_its_type() {
        let dir =
            std::env::temp_dir().join(format!("leveler-read-dir-{}", super::super::test_ordinal()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let out = ReadTool
            .execute(
                serde_json::json!({"path": "sub"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "directory must be a model-facing error");
        assert!(
            out.content.contains("directory") && !out.content.contains("ls"),
            "error should state the observed file type: {}",
            out.content
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn repeated_reads_return_the_same_content_unannotated() {
        let (ctx, dir) = ctx_with("a.txt", "one\ntwo\n").await;
        let mut first = None;
        for attempt in 1..=4 {
            let out = ReadTool
                .execute(
                    serde_json::json!({"path": "a.txt"}),
                    ctx.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(!out.is_error, "attempt {attempt}: {}", out.content);
            let previous = first.get_or_insert_with(|| out.content.clone());
            assert_eq!(
                *previous, out.content,
                "how often the model reads is not the reader's business"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A review seat gets the workspace's sensitive-name check even when the
    /// session is Full: "read-only" is not a licence to read host credentials.
    /// The ordinary Full agent keeps its product contract.
    #[tokio::test]
    async fn a_review_seat_cannot_read_a_credential_file_even_in_full_access() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-read-review-confine-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".env"), "API_KEY=secret\n").unwrap();
        std::fs::write(dir.join("a.txt"), "public\n").unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();

        let ordinary =
            ToolContext::new(ws.clone(), leveler_execution::PermissionProfile::FullAccess);
        let out = ReadTool
            .execute(
                serde_json::json!({"path": ".env"}),
                ordinary,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.content.contains("secret"), "Full keeps its contract");

        let review = ToolContext::new(ws.clone(), leveler_execution::PermissionProfile::FullAccess)
            .with_confined_sensitive_reads();
        let denied = ReadTool
            .execute(
                serde_json::json!({"path": ".env"}),
                review,
                CancellationToken::new(),
            )
            .await;
        match denied {
            Err(error) => assert!(!error.to_string().contains("secret"), "{error}"),
            Ok(out) => assert!(
                out.is_error,
                "credential read must be refused: {}",
                out.content
            ),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A review seat reads the review object, not arbitrary host files. The
    /// ordinary Full agent keeps its documented absolute-read contract.
    #[tokio::test]
    async fn a_review_seat_cannot_read_outside_the_workspace() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-read-review-workspace-{}",
            super::super::test_ordinal()
        ));
        let outside = std::env::temp_dir().join(format!(
            "leveler-read-review-outside-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join("notes.txt");
        std::fs::write(&outside_file, "outside evidence\n").unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();

        let ordinary =
            ToolContext::new(ws.clone(), leveler_execution::PermissionProfile::FullAccess);
        let allowed = ReadTool
            .execute(
                serde_json::json!({"path": outside_file.display().to_string()}),
                ordinary,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(allowed.content.contains("outside evidence"));

        let review = ToolContext::new(ws, leveler_execution::PermissionProfile::FullAccess)
            .with_confined_sensitive_reads()
            .with_workspace_confined_reads();
        let denied = ReadTool
            .execute(
                serde_json::json!({"path": outside_file.display().to_string()}),
                review,
                CancellationToken::new(),
            )
            .await;
        match denied {
            Err(error) => {
                assert!(error.to_string().contains("reviewed workspace"), "{error}");
                assert!(!error.to_string().contains("outside evidence"));
            }
            Ok(out) => assert!(
                out.is_error && !out.content.contains("outside evidence"),
                "review must not read outside its workspace: {}",
                out.content
            ),
        }
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    /// Skill instruction content is admitted only through the verified package
    /// loader, not through a path read that skipped the digest check.
    #[tokio::test]
    async fn a_restricted_tool_reads_skill_content_only_through_load_skill() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-read-skill-workspace-{}",
            super::super::test_ordinal()
        ));
        let skill = dir.join(".leveler/skills/demo");
        std::fs::create_dir_all(skill.join("references")).unwrap();
        std::fs::create_dir_all(skill.join("scripts")).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: Demo.\n---\nBODY\n",
        )
        .unwrap();
        std::fs::write(skill.join("references/guide.md"), "APPROVED-GUIDE\n").unwrap();
        std::fs::write(skill.join("scripts/run.sh"), "echo hi\n").unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::RequestApproval);
        for path in [
            ".leveler/skills/demo/SKILL.md",
            ".leveler/skills/demo/references/guide.md",
        ] {
            let out = ReadTool
                .execute(
                    serde_json::json!({"path": path}),
                    ctx.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(out.is_error, "{path}: {out:?}");
            assert!(
                out.content.contains("approval-bound skill instruction"),
                "{path}: {}",
                out.content
            );
            assert!(!out.content.contains("APPROVED-GUIDE"));
        }
        // A script is an ordinary tool resource, not instruction content.
        let script = ReadTool
            .execute(
                serde_json::json!({"path": ".leveler/skills/demo/scripts/run.sh"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!script.is_error, "{script:?}");
        assert!(script.content.contains("echo hi"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The daemon credential is not ordinary host content: a restricted agent
    /// that read it could authenticate to the trusted-local runtime as the
    /// user. FullAccess keeps its documented authority.
    #[tokio::test]
    async fn a_restricted_tool_cannot_read_the_runtime_credential() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-read-control-workspace-{}",
            super::super::test_ordinal()
        ));
        let home = std::env::temp_dir().join(format!(
            "leveler-read-control-home-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(home.join("run/sockets")).unwrap();
        let token = home.join("run/sockets/repo.token");
        std::fs::write(&token, "TOKEN-CANARY").unwrap();
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        vars.retain(|(key, _)| key != "LEVELER_HOME");
        vars.push((
            std::ffi::OsString::from("LEVELER_HOME"),
            home.as_os_str().to_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vars,
            dir.clone(),
            std::env::temp_dir(),
        ));
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let restricted = ToolContext::with_environment(
            ws.clone(),
            leveler_execution::PermissionProfile::RequestApproval,
            environment,
        );
        let out = ReadTool
            .execute(
                serde_json::json!({"path": token.display().to_string()}),
                restricted,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("runtime control"), "{}", out.content);
        assert!(!out.content.contains("TOKEN-CANARY"), "{}", out.content);

        let full = ToolContext::new(ws, leveler_execution::PermissionProfile::FullAccess);
        let allowed = ReadTool
            .execute(
                serde_json::json!({"path": token.display().to_string()}),
                full,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!allowed.is_error, "{allowed:?}");
        assert!(allowed.content.contains("TOKEN-CANARY"));

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&home).ok();
    }

    /// Host-generated credentials are session-scoped: a value written for one
    /// session's dotenv is not readable by another session's Agent. The shell
    /// path is already fenced; this locks the file-tool path too.
    #[tokio::test]
    async fn a_restricted_tool_cannot_read_the_host_credential_store() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-read-secrets-workspace-{}",
            super::super::test_ordinal()
        ));
        let home = std::env::temp_dir().join(format!(
            "leveler-read-secrets-home-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(home.join("secrets/other-session")).unwrap();
        let secret = home.join("secrets/other-session/dotenv");
        std::fs::write(&secret, "SECRET-CANARY").unwrap();
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        vars.retain(|(key, _)| key != "LEVELER_HOME");
        vars.push((
            std::ffi::OsString::from("LEVELER_HOME"),
            home.as_os_str().to_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vars,
            dir.clone(),
            std::env::temp_dir(),
        ));
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let restricted = ToolContext::with_environment(
            ws.clone(),
            leveler_execution::PermissionProfile::RequestApproval,
            environment,
        );
        let out = ReadTool
            .execute(
                serde_json::json!({"path": secret.display().to_string()}),
                restricted,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("credential store"), "{}", out.content);
        assert!(!out.content.contains("SECRET-CANARY"), "{}", out.content);

        let full = ToolContext::new(ws, leveler_execution::PermissionProfile::FullAccess);
        let allowed = ReadTool
            .execute(
                serde_json::json!({"path": secret.display().to_string()}),
                full,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!allowed.is_error, "{allowed:?}");
        assert!(allowed.content.contains("SECRET-CANARY"));

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&home).ok();
    }

    /// PI-style `offset`/`limit` are a MODEL operation error, not a harness
    /// contract error: the schema and description name `start_line`/`end_line`,
    /// and the refusal tells the caller the right fields. The contract test
    /// keeps that recovery path stable.
    #[tokio::test]
    async fn pi_style_offset_and_limit_are_refused_with_the_right_field_names() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-read-offset-guidance-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "alpha\nbeta\n").unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let mut registry = crate::registry::ToolRegistry::new();
        registry.register(std::sync::Arc::new(ReadTool));
        let out = registry
            .execute(
                "read",
                serde_json::json!({"path": "a.txt", "offset": 0, "limit": 10}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .expect("schema refusal is a tool result, not an execution error");
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("start_line"), "{out:?}");
        assert!(out.content.contains("end_line"), "{out:?}");
        assert!(out.content.contains("nothing was read"), "{out:?}");
        assert!(!out.content.contains("alpha"), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
