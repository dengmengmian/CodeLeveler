//! Coding handoff instructions, file references and validated read recovery.
use leveler_context::{WORKING_SET_REFERENCES_MARKER, compaction_span};
use leveler_model::{COMPACTION_BREADCRUMB_MARKER, ContentPart, Message, Role};

/// The instruction that asks the model to write a handoff briefing for the
/// rounds compaction is about to elide. A bare "N steps dropped" breadcrumb
/// throws away every decision, dead end, and finding from those rounds, so the
/// resumed model redoes work it already did; this keeps the reasoning, not just
/// the file names.
pub(crate) const COMPACT_PROMPT: &str = "You are performing a CONTEXT CHECKPOINT COMPACTION. \
     The earlier messages above are about to be dropped from your working context. \
     Write a handoff briefing for the model that resumes this task.\n\
     Include:\n\
     - Progress so far and the key decisions made, with the reasoning behind them\n\
     - Verification already run: each exact command and its observed outcome, so the \
     resumed model neither repeats it nor claims a result nobody observed\n\
     - What you learned about the codebase: the real paths, symbols, and their roles\n\
     - Approaches already tried that FAILED, so they are not attempted again\n\
     - Constraints, requirements, and user preferences stated so far. A constraint stays \
     in force until a LATER USER message explicitly changes it; work done by the \
     assistant never lifts it. Do not claim the user authorized anything they did not say.\n\
     - What remains to be done, as concrete next steps\n\
     Keep it under 600 words. If an earlier briefing above already carries the task or \
     goal, do not restate it. Be specific and cite real paths. Reply with ONLY the briefing.";

/// The instruction used when the range being summarized already contains a prior
/// fold briefing. Re-summarizing a summary from scratch loses fidelity a little
/// more each fold; this tells the model to carry the earlier briefing's still-
/// relevant facts forward verbatim and only fold in what happened since.
pub(crate) const COMPACT_UPDATE_PROMPT: &str = "You are performing a CONTEXT CHECKPOINT COMPACTION. \
     An EARLIER handoff briefing already appears in the messages above (it starts with \
     \"[Earlier context was compacted\"). Produce an UPDATED briefing that MERGES that earlier \
     briefing with the newer work about to be dropped.\n\
     Rules:\n\
     - Carry forward every fact still needed for the remaining work: decisions, real paths, \
     constraints, failed approaches, and verification commands with their outcomes.\n\
     - A constraint or preference stays in force until a LATER USER message explicitly \
     changes it. Work done by the assistant never lifts a user constraint. Do not claim \
     the user authorized anything they did not say.\n\
     - Fold in what happened since: new progress, decisions, findings, and failed approaches.\n\
     - Drop what later work has made obsolete or superseded, and say what replaced it. \
     An update may be SHORTER than the earlier briefing.\n\
     - Do not restate the task or goal when an earlier briefing or [GOAL CHECKPOINT] already \
     carries it.\n\
     Keep the same sections (progress, learnings, failed approaches, constraints, next steps). \
     Keep it under 600 words. Be specific and cite real paths. \
     Reply with ONLY the updated briefing.";

/// Which briefing instruction applies to the range about to be summarized: if it
/// already contains an earlier fold breadcrumb, UPDATE that briefing rather than
/// re-summarizing a summary from scratch (repeated from-scratch folds lose the
/// oldest facts a little more each time).
pub(crate) fn summary_prompt_for(to_summarize: &[Message]) -> &'static str {
    let has_prior_briefing = to_summarize
        .iter()
        .any(|m| m.text_content().contains(COMPACTION_BREADCRUMB_MARKER));
    if has_prior_briefing {
        COMPACT_UPDATE_PROMPT
    } else {
        COMPACT_PROMPT
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn summary_request(
    runtime: &dyn leveler_model::ModelRuntime,
    model: &leveler_model::ModelRef,
    reasoning_effort: Option<leveler_model::ReasoningEffort>,
    messages: &[Message],
    keep_recent: usize,
    keep_recent_tokens: u64,
    resolved_max_output_tokens: u32,
    usage_anchor: Option<&leveler_model::ContextUsageAnchor>,
) -> Option<leveler_model::ModelRequest> {
    let (head, tail) = compaction_span(messages, keep_recent, keep_recent_tokens)?;
    summary_request_for_scope(
        runtime,
        model,
        reasoning_effort,
        &messages[head..tail],
        SummaryScope::History,
        resolved_max_output_tokens,
        usage_anchor,
    )
    .await
}

/// Which handoff instruction a summarization request carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryScope {
    /// A fold of the elided middle (fresh or an update of a prior briefing).
    History,
    /// The earlier batches of a split turn, summarized separately (Level 2).
    TurnPrefix,
    /// Whole-conversation fallback for typed full replace (Level 3).
    FullReplace,
}

/// Stable instruction for the split-turn / turn-prefix summary (Pi-inspired).
pub const COMPACT_TURN_PREFIX_PROMPT: &str = "The messages above are earlier context from an ongoing conversation. \
     Later messages are stored separately and do not need to be reconstructed.\n\
     Create a concise checkpoint of the user's request and the progress shown above.\n\
     ## Original Request\n[What did the user ask for?]\n\
     ## Progress So Far\n- [Key decisions and work completed in these messages]\n\
     ## Context Needed to Continue\n- [Information from these messages needed to understand the later work]\n\
     Only summarize information explicitly present above. Do not infer or recreate later messages.\n\
     Reply with ONLY the checkpoint.";

/// Instruction for the whole-conversation summary used by the typed
/// full-replace fallback.
pub const COMPACT_FULL_REPLACE_PROMPT: &str = "The messages above are a conversation to summarize. \
     Create a structured context checkpoint summary that another LLM will use to continue the work. \
     Preserve the user's goal and constraints, progress, key decisions and rationale, verification \
     evidence, failed approaches, real file paths and symbols, and concrete next steps. \
     Runtime-owned facts (goal, plan, permissions, background tasks, attachments) are preserved \
     separately by the harness and must not be invented. Reply with ONLY the summary.";

/// Build a summarization request over an explicit message slice (already
/// selected by the caller) with the given scope instruction.
#[allow(clippy::too_many_arguments)]
pub async fn summary_request_for_scope(
    runtime: &dyn leveler_model::ModelRuntime,
    model: &leveler_model::ModelRef,
    reasoning_effort: Option<leveler_model::ReasoningEffort>,
    messages: &[Message],
    scope: SummaryScope,
    resolved_max_output_tokens: u32,
    usage_anchor: Option<&leveler_model::ContextUsageAnchor>,
) -> Option<leveler_model::ModelRequest> {
    let prompt = match scope {
        SummaryScope::History => summary_prompt_for(messages),
        SummaryScope::TurnPrefix => COMPACT_TURN_PREFIX_PROMPT,
        SummaryScope::FullReplace => COMPACT_FULL_REPLACE_PROMPT,
    };

    leveler_context::summary_request_for_scope(
        runtime,
        model,
        reasoning_effort,
        messages,
        prompt,
        resolved_max_output_tokens,
        usage_anchor,
    )
    .await
}

pub fn file_references(messages: &[Message]) -> String {
    let mut files = Vec::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && let Some(path) = call.arguments.get("path").and_then(|value| value.as_str())
                && !files.contains(&path)
            {
                files.push(path);
            }
        }
    }
    files.truncate(20);
    if files.is_empty() {
        String::new()
    } else {
        format!(" Files referenced: {}.", files.join(", "))
    }
}

pub fn compact_messages(
    messages: &[Message],
    keep_recent: usize,
    keep_recent_tokens: u64,
    summary: Option<&str>,
    active_objective: Option<&str>,
) -> Vec<Message> {
    leveler_context::compaction::compact_with_references(
        messages,
        keep_recent,
        keep_recent_tokens,
        summary,
        active_objective,
        file_references,
    )
}

pub fn compact_messages_at_span(
    messages: &[Message],
    head_end: usize,
    tail_start: usize,
    summary: Option<&str>,
    active_objective: Option<&str>,
) -> Vec<Message> {
    leveler_context::compact_messages_at_span(
        messages,
        head_end,
        tail_start,
        summary,
        active_objective,
        &file_references(&messages[head_end..tail_start]),
    )
}
const MAX_WORKING_SET_FILE_ENTRIES: usize = 24;
const MAX_WORKING_SET_SAVED_REFS: usize = 3;
const MAX_WORKING_SET_CHARS: usize = 3_800;

/// Collect the `read` tool's path arguments from a transcript slice. The
/// argument is a structured tool fact (`read { path }`), never inferred from
/// shell text.
fn read_paths_in(messages: &[Message]) -> Vec<String> {
    let mut paths = Vec::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && call.name == "read"
                && let Some(path) = call.arguments.get("path").and_then(|value| value.as_str())
                && !paths.iter().any(|existing| existing == path)
            {
                paths.push(path.to_string());
            }
        }
    }
    paths
}

/// Whether a recorded absolute observation path is the file named by a tool
/// `path` argument. Relative arguments are resolved by component suffix (the
/// observation path is rooted in the session workspace); an absolute argument
/// must match exactly or after resolving the platform's `/tmp` symlink form.
fn observation_matches_argument(observed: &std::path::Path, argument: &str) -> bool {
    let argument = std::path::Path::new(argument);
    if argument.is_absolute() {
        if observed == argument {
            return true;
        }
        // The observation path is canonical; compare canonical forms rather
        // than string suffixes, which would falsely match a different root
        // ending in the same components (e.g. `/x/a/b` vs `/a/b`).
        return std::fs::canonicalize(argument)
            .map(|canonical| canonical == observed)
            .unwrap_or(false);
    }
    observed.ends_with(argument)
}

/// Build the deterministic working-set reference row from structured tool
/// facts: `read` observations (path, line window, version fingerprint, current
/// staleness) for files whose contents the fold removes, plus externalized
/// tool-result references from the elided messages. Files still present
/// verbatim in the retained tail are omitted — listing them beside a "folded"
/// row made the model re-read content it could still see. Shell output with no
/// structured source is not guessed at; only a saved reference the tool itself
/// emitted is listed.
pub fn working_set_references(
    elided_messages: &[Message],
    retained_messages: &[Message],
    file_state: &crate::guard::FileStateTracker,
) -> Option<Message> {
    working_set_references_with_previous(elided_messages, retained_messages, file_state, None)
}

/// Re-validate one persisted working-set file entry against the file's current
/// bytes. Returns the refreshed line when the entry has the structured shape
/// this module writes; malformed or older free-text lines are ignored rather
/// than guessed at.
fn refreshed_carried_entry(line: &str) -> Option<String> {
    let body = line.strip_prefix("- ")?;
    // Five fields for a pre-preview entry; six when a bounded preview follows
    // the status. `splitn(6, ...)` keeps any ` | ` inside the preview text.
    let parts: Vec<&str> = body.splitn(6, " | ").collect();
    if !(5..=6).contains(&parts.len()) {
        return None;
    }
    let identifier = parts[3].strip_prefix("identifier ")?;
    let fingerprint = u64::from_str_radix(identifier, 16).ok()?;
    let status = match std::fs::read(parts[0]) {
        Ok(bytes) if crate::guard::FileStateTracker::fingerprint(&bytes) == fingerprint => {
            crate::guard::FileObservationStatus::Unchanged
        }
        Ok(_) => crate::guard::FileObservationStatus::Changed,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            crate::guard::FileObservationStatus::Removed
        }
        Err(_) => crate::guard::FileObservationStatus::Unavailable,
    };
    let mut refreshed = format!(
        "- {} | {} | {} | identifier {} | {}",
        parts[0],
        parts[1],
        parts[2],
        identifier,
        status.label()
    );
    if let Some(preview) = parts.get(5) {
        refreshed.push_str(" | ");
        if status != crate::guard::FileObservationStatus::Unchanged
            && let Some(text) = preview.strip_prefix("preview: ")
        {
            refreshed.push_str("previous read preview (stale): ");
            refreshed.push_str(text);
        } else {
            refreshed.push_str(preview);
        }
    }
    Some(refreshed)
}

/// Persisted working-set entries from an earlier deterministic facts row
/// (notably the only surviving read facts after a process resume, where the
/// in-memory `FileStateTracker` starts empty). Each entry is re-validated
/// against current disk bytes before it is re-emitted; stale versions are
/// never presented as current file facts.
fn previous_working_set_entries(previous_facts: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut entries = Vec::new();
    for line in previous_facts.lines() {
        if line.starts_with(WORKING_SET_REFERENCES_MARKER) {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        if line.starts_with("Saved tool outputs (") || line.starts_with("## ") {
            break;
        }
        if !line.starts_with("- ") {
            continue;
        }
        if let Some(refreshed) = refreshed_carried_entry(line) {
            let path = refreshed
                .strip_prefix("- ")
                .and_then(|body| body.split(" | ").next())
                .unwrap_or_default()
                .to_string();
            entries.push((path, refreshed));
        }
    }
    entries
}

/// Bound on the preview text one folded read may contribute to the facts row.
const MAX_WORKING_SET_PREVIEW_CHARS: usize = 120;
/// At most this many heading-like lines form a preview outline.
const MAX_WORKING_SET_PREVIEW_LINES: usize = 3;

/// Parse a `read` tool result's line-numbered rendering into `(line, text)`
/// pairs. Only rows in the tool's own `N│text` shape qualify; a saved-output
/// reference line or paging footer carries no anchor and is ignored.
fn read_result_lines(content: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for raw in content.lines() {
        let Some((number, text)) = raw.split_once('\u{2502}') else {
            continue;
        };
        let Ok(number) = number.trim().parse::<usize>() else {
            continue;
        };
        out.push((number, text.to_string()));
    }
    out
}

/// Bounded preview of the exact content an elided read showed: the heading
/// lines with their source line numbers when the text has any, else its first
/// non-empty line. The preview is real text, not a summary, and is bounded so
/// repeating the facts row every round stays cheap.
fn read_preview_text(content: &str) -> Option<String> {
    let lines = read_result_lines(content);
    if lines.is_empty() {
        return None;
    }
    let headings: Vec<&(usize, String)> = lines
        .iter()
        .filter(|(_, text)| {
            let trimmed = text.trim_start();
            trimmed.starts_with('#') && !trimmed.trim_start_matches('#').trim().is_empty()
        })
        .take(MAX_WORKING_SET_PREVIEW_LINES)
        .collect();
    let chosen: Vec<&(usize, String)> = if headings.is_empty() {
        lines
            .iter()
            .find(|(_, text)| !text.trim().is_empty())
            .into_iter()
            .collect()
    } else {
        headings
    };
    if chosen.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (index, (number, text)) in chosen.iter().enumerate() {
        if index > 0 {
            out.push_str("; ");
        }
        let clean: String = text
            .trim()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        out.push_str(&format!("L{number} {clean}"));
    }
    if out.chars().count() > MAX_WORKING_SET_PREVIEW_CHARS {
        out = out
            .chars()
            .take(MAX_WORKING_SET_PREVIEW_CHARS - 1)
            .collect::<String>();
        out.push('…');
    }
    Some(out)
}

/// Pair each elided `read` path with a bounded preview of the result the model
/// was shown for it. Only structured `read` tool calls/results qualify.
fn read_previews_in(messages: &[Message]) -> Vec<(String, String)> {
    use std::collections::HashMap;
    let mut call_paths: HashMap<String, String> = HashMap::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && call.name == "read"
                && let Some(path) = call.arguments.get("path").and_then(|value| value.as_str())
            {
                call_paths.insert(call.id.as_str().to_string(), path.to_string());
            }
        }
    }
    let mut previews = Vec::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolResult { result } = part
                && let Some(path) = call_paths.get(result.call_id.as_str())
                && let Some(preview) = read_preview_text(&result.content)
            {
                previews.push((path.clone(), preview));
            }
        }
    }
    previews
}

/// Like [`working_set_references`], but also carries forward persisted
/// structured file entries from an earlier facts row when this process has no
/// in-memory observation for that path (resume). Carried entries are
/// re-validated against the file on disk before being listed.
pub fn working_set_references_with_previous(
    elided_messages: &[Message],
    retained_messages: &[Message],
    file_state: &crate::guard::FileStateTracker,
    previous_facts: Option<&str>,
) -> Option<Message> {
    let retained_reads = read_paths_in(retained_messages);
    let observations = file_state.observations();
    let previews = read_previews_in(elided_messages);
    let mut seen_paths: Vec<String> = Vec::new();
    let mut file_lines: Vec<String> = observations
        .iter()
        .rev()
        .filter(|observation| {
            !retained_reads
                .iter()
                .any(|argument| observation_matches_argument(&observation.path, argument))
        })
        .take(MAX_WORKING_SET_FILE_ENTRIES)
        .map(|observation| {
            let status = file_state.observation_status(observation);
            seen_paths.push(observation.path.display().to_string());
            let mut line = format!(
                "- {} | lines {}-{} of {} | {} bytes | identifier {:016x} | {}",
                observation.path.display(),
                observation.start_line,
                observation.end_line,
                observation.total_lines,
                observation.file_bytes,
                observation.fingerprint,
                status.label()
            );
            if let Some((_, preview)) = previews
                .iter()
                .rev()
                .find(|(argument, _)| observation_matches_argument(&observation.path, argument))
            {
                if status == crate::guard::FileObservationStatus::Unchanged {
                    line.push_str(" | preview: ");
                } else {
                    line.push_str(" | previous read preview (stale): ");
                }
                line.push_str(preview);
            }
            line
        })
        .collect();
    file_lines.reverse();
    if let Some(previous) = previous_facts {
        for (path, line) in previous_working_set_entries(previous) {
            if file_lines.len() >= MAX_WORKING_SET_FILE_ENTRIES {
                break;
            }
            if seen_paths.iter().any(|existing| existing == &path) {
                continue;
            }
            if retained_reads
                .iter()
                .any(|argument| observation_matches_argument(std::path::Path::new(&path), argument))
            {
                continue;
            }
            seen_paths.push(path);
            file_lines.push(line);
        }
    }

    let mut saved: Vec<String> = Vec::new();
    for message in elided_messages {
        for part in &message.content {
            if let ContentPart::ToolResult { result } = part
                && result
                    .content
                    .starts_with(leveler_model::tool_output::TOOL_OUTPUT_SAVED_PREFIX)
                && let Some(line) = result.content.lines().next()
                && !saved.iter().any(|existing| existing == line)
            {
                saved.push(line.to_string());
            }
        }
    }
    if saved.len() > MAX_WORKING_SET_SAVED_REFS {
        let skip = saved.len() - MAX_WORKING_SET_SAVED_REFS;
        saved.drain(0..skip);
    }
    if file_lines.is_empty() && saved.is_empty() {
        return None;
    }
    let build = |files: &[String], saved: &[String]| -> String {
        let mut body = String::from(WORKING_SET_REFERENCES_MARKER);
        body.push_str(
            "\nThe handoff summary above (when present) records the key findings from these \
             files; files marked unchanged are still on disk at the listed paths. Do not \
             re-read a whole file just because it appears here; open only a specific line \
             range when exact wording is needed. A changed or removed file's earlier content \
             is stale.\n",
        );
        for line in files {
            body.push_str(line);
            body.push('\n');
        }
        if !saved.is_empty() {
            body.push_str(
                "Saved tool outputs (full content at the recorded path; page with read):\n",
            );
            for line in saved {
                body.push_str("- ");
                body.push_str(line);
                body.push('\n');
            }
        }
        body
    };
    let mut body = build(&file_lines, &saved);
    while body.len() > MAX_WORKING_SET_CHARS && !file_lines.is_empty() {
        file_lines.remove(0);
        body = build(&file_lines, &saved);
    }
    while body.len() > MAX_WORKING_SET_CHARS && !saved.is_empty() {
        saved.remove(0);
        body = build(&file_lines, &saved);
    }
    if file_lines.is_empty() && saved.is_empty() {
        return None;
    }
    Some(Message::text(Role::System, body))
}

fn fold_tool_call_paths(messages: &[Message]) -> std::collections::HashMap<String, String> {
    let mut paths = std::collections::HashMap::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && call.name == "read"
                && let Some(path) = call.arguments.get("path").and_then(|value| value.as_str())
            {
                paths.insert(call.id.as_str().to_string(), path.to_string());
            }
        }
    }
    paths
}

/// Level 0: replace recoverable large tool results inside the retained tail
/// (`messages[start_index..]`) with compact, recoverable references until the
/// retained tail estimate fits `target_tail_tokens`.
///
/// Only two result shapes are eligible:
/// - an already-externalized result (`[tool output saved: ...]` or elision
///   marker) reduced to its reference line;
/// - a `read` result whose recorded file observation still matches the bytes
///   on disk (`unchanged since read`) reduced to path / line range / byte count
///   / fingerprint / bounded preview / exact `read(...)` recovery arguments.
///
/// Stale, changed, removed, unavailable or unrecoverable results are left
/// verbatim: their content is the only copy the model can see. Message count,
/// roles and call ids never change, so tool call/result pairing is preserved.
pub fn shrink_recoverable_results(
    messages: &mut [Message],
    start_index: usize,
    target_tail_tokens: u64,
    file_state: &crate::guard::FileStateTracker,
) -> (u32, u64) {
    if start_index >= messages.len() {
        return (0, 0);
    }
    let call_paths = fold_tool_call_paths(messages);
    let observations = file_state.observations();

    leveler_context::shrink_recoverable_results(
        messages,
        start_index,
        target_tail_tokens,
        |call_id, content| {
            let path = call_paths.get(call_id)?;
            observations.iter().rev().find_map(|observation| {
                if !observation_matches_argument(&observation.path, path) {
                    return None;
                }
                if file_state.observation_status(observation)
                    != crate::guard::FileObservationStatus::Unchanged
                {
                    return None;
                }
                if read_result_lines(content).is_empty() {
                    return None;
                }
                let preview = read_preview_text(content).unwrap_or_else(|| "L1 …".into());
                Some(format!(
                    "[read result folded: {} | lines {}-{} of {} | {} bytes | identifier {:016x} | unchanged since read | preview: {} | recover: read(path=\"{}\", start_line={}, end_line={})]",
                    observation.path.display(),
                    observation.start_line,
                    observation.end_line,
                    observation.total_lines,
                    observation.file_bytes,
                    observation.fingerprint,
                    preview,
                    observation.path.display(),
                    observation.start_line,
                    observation.end_line
                ))
            })
        },
    )
}

/// Merge the runtime-owned facts row with the deterministic working-set
/// section (files read, stale validation, saved output references).
pub fn merge_facts_and_working_set(
    facts: Message,
    elided: &[Message],
    retained: &[Message],
    file_state: &crate::guard::FileStateTracker,
    previous_facts: Option<&str>,
) -> Message {
    let mut facts = facts;
    if let Some(section) =
        working_set_references_with_previous(elided, retained, file_state, previous_facts)
        && let Some(ContentPart::Text { text }) = facts.content.first_mut()
    {
        text.push_str("\n\n");
        text.push_str(&section.text_content());
    }
    facts
}

/// Level 3 with deterministic aux row and optional minimal working tail.
///
/// Builds the typed replacement using `facts` and a working-set filtered
/// against the retained head; appends the newest complete exchange unit only
/// when `measure` shows the result still leaves `required_headroom_tokens`
/// below `threshold_tokens` and fits `hard_capacity_tokens`. `previous_facts`
/// comes from an existing facts row so resumed working-set entries can be
/// revalidated and carried.
#[allow(clippy::too_many_arguments)]
pub fn typed_full_replace_with_facts(
    messages: &[Message],
    summary: Option<&str>,
    objective: Option<&str>,
    facts: Message,
    previous_facts: Option<&str>,
    file_state: &crate::guard::FileStateTracker,
    threshold_tokens: u64,
    required_headroom_tokens: u64,
    hard_capacity_tokens: Option<u64>,
    measure: &dyn Fn(&[Message]) -> u64,
) -> (Vec<Message>, bool) {
    leveler_context::typed_full_replace_with_facts(
        messages,
        summary,
        objective,
        &file_references(messages),
        |retained| {
            merge_facts_and_working_set(
                facts.clone(),
                messages,
                retained,
                file_state,
                previous_facts,
            )
        },
        threshold_tokens,
        required_headroom_tokens,
        hard_capacity_tokens,
        measure,
    )
}
#[cfg(test)]
mod working_set_reference_tests {
    use super::*;
    use crate::guard::FileStateTracker;

    #[test]
    fn working_set_references_list_structured_read_facts_and_saved_outputs() {
        let dir = std::env::temp_dir().join(format!("leveler-working-set-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("script.py");
        let content = b"line one\nline two\nline three\n";
        std::fs::write(&path, content).unwrap();
        let tracker = FileStateTracker::default();
        tracker.record_read(
            &path,
            FileStateTracker::fingerprint(content),
            3,
            content.len() as u64,
            1,
            2,
        );
        let saved = leveler_model::tool_output::saved_reference(
            "/state/artifacts/abc.txt",
            "deadbeef",
            200_000,
        );
        let messages = vec![Message {
            origin: None,
            role: Role::Tool,
            content: vec![ContentPart::ToolResult {
                result: leveler_model::ToolResultContent {
                    call_id: leveler_core::ToolCallId::new("c1"),
                    content: format!("{saved}\npreview only"),
                    is_error: false,
                },
            }],
            route: None,
        }];
        let row = working_set_references(&messages, &[], &tracker).expect("reference row");
        let text = row.text_content();
        assert!(text.starts_with(WORKING_SET_REFERENCES_MARKER));
        assert!(text.contains("script.py"));
        assert!(text.contains("lines 1-2 of 3"));
        assert!(text.contains("unchanged since read"));
        assert!(text.contains("/state/artifacts/abc.txt"));
        assert!(text.contains("sha256:deadbeef"));
        assert!(
            !text.contains("line one"),
            "the reference row must not replay file content: {text}"
        );

        std::fs::write(&path, b"line one\nCHANGED\nline three\n").unwrap();
        let changed = working_set_references(&messages, &[], &tracker).unwrap();
        assert!(changed.text_content().contains("changed since read"));
        std::fs::remove_file(&path).unwrap();
        let removed = working_set_references(&messages, &[], &tracker).unwrap();
        assert!(removed.text_content().contains("removed or unavailable"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_structured_facts_means_no_working_set_row() {
        let tracker = FileStateTracker::default();
        assert!(working_set_references(&[], &[], &tracker).is_none());
    }

    #[test]
    fn working_set_references_omit_files_still_visible_in_the_retained_tail() {
        let dir =
            std::env::temp_dir().join(format!("leveler-working-set-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let folded = dir.join("folded.txt");
        let tail = dir.join("tail.txt");
        std::fs::write(&folded, b"old content\n").unwrap();
        std::fs::write(&tail, b"visible content\n").unwrap();
        let tracker = FileStateTracker::default();
        tracker.record_read(
            &folded,
            FileStateTracker::fingerprint(b"old content\n"),
            1,
            12,
            1,
            1,
        );
        tracker.record_read(
            &tail,
            FileStateTracker::fingerprint(b"visible content\n"),
            1,
            16,
            1,
            1,
        );

        let read_call = |path: &str| Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: leveler_model::ToolCall {
                    id: leveler_core::ToolCallId::new("c"),
                    name: "read".into(),
                    arguments: serde_json::json!({ "path": path }),
                },
            }],
            route: None,
        };
        let elided = vec![read_call(&folded.to_string_lossy())];
        let retained = vec![read_call(&tail.to_string_lossy())];
        let row = working_set_references(&elided, &retained, &tracker).expect("row");
        let text = row.text_content();
        assert!(text.contains("folded.txt"), "folded file missing: {text}");
        assert!(
            !text.contains("tail.txt"),
            "file still in the retained tail must not be listed as folded: {text}"
        );
        assert!(
            !text.contains("NOT replayed"),
            "row must not tell the model its visible content is gone: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absolute_tail_paths_do_not_suffix_match_a_different_root() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-working-set-absolute-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let observed = dir.join("__leveler_abs_guard_test__/a/b/target.txt");
        std::fs::create_dir_all(observed.parent().unwrap()).unwrap();
        let content = b"content\n";
        std::fs::write(&observed, content).unwrap();
        let tracker = FileStateTracker::default();
        tracker.record_read(
            &observed,
            FileStateTracker::fingerprint(content),
            1,
            content.len() as u64,
            1,
            1,
        );
        let retained = vec![Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: leveler_model::ToolCall {
                    id: leveler_core::ToolCallId::new("c"),
                    name: "read".into(),
                    arguments: serde_json::json!({
                        "path": "/__leveler_abs_guard_test__/a/b/target.txt"
                    }),
                },
            }],
            route: None,
        }];
        let row = working_set_references(&[], &retained, &tracker)
            .expect("observed file is folded, not hidden by a same-suffix absolute arg");
        assert!(row.text_content().contains("target.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn read_exchange(path: &str, result_content: &str, call_id: &str) -> Vec<Message> {
        vec![
            Message {
                origin: None,
                role: Role::Assistant,
                content: vec![ContentPart::ToolCall {
                    call: leveler_model::ToolCall {
                        id: leveler_core::ToolCallId::new(call_id),
                        name: "read".into(),
                        arguments: serde_json::json!({ "path": path }),
                    },
                }],
                route: None,
            },
            Message {
                origin: None,
                role: Role::Tool,
                content: vec![ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: leveler_core::ToolCallId::new(call_id),
                        content: result_content.to_string(),
                        is_error: false,
                    },
                }],
                route: None,
            },
        ]
    }

    #[test]
    fn working_set_references_carry_a_bounded_preview_from_the_folded_read() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-working-set-preview-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("guide.md");
        let content = b"Intro line\n# Section A\nbody\n# Section B\nmore\n";
        std::fs::write(&path, content).unwrap();
        let tracker = FileStateTracker::default();
        tracker.record_read(
            &path,
            FileStateTracker::fingerprint(content),
            5,
            content.len() as u64,
            1,
            5,
        );
        let rendered = "     1\u{2502}Intro line\n     2\u{2502}# Section A\n     3\u{2502}body\n     4\u{2502}# Section B\n     5\u{2502}more\n";
        let elided = read_exchange(&path.to_string_lossy(), rendered, "c1");
        let row = working_set_references(&elided, &[], &tracker).expect("row");
        let text = row.text_content();
        assert!(
            text.contains("preview:"),
            "the folded read carries no bounded preview: {text}"
        );
        assert!(
            text.contains("L2 # Section A") && text.contains("L4 # Section B"),
            "the preview does not carry the outline anchors: {text}"
        );
        assert!(
            !text.contains("body"),
            "non-heading body lines must not be previewed: {text}"
        );
        assert!(row.text_content().len() <= MAX_WORKING_SET_CHARS + 64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn working_set_preview_is_marked_stale_after_the_file_changes() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-working-set-preview-stale-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("guide.txt");
        let content = b"# Old heading\nold body\n";
        std::fs::write(&path, content).unwrap();
        let tracker = FileStateTracker::default();
        tracker.record_read(
            &path,
            FileStateTracker::fingerprint(content),
            2,
            content.len() as u64,
            1,
            2,
        );
        let rendered = "     1\u{2502}# Old heading\n     2\u{2502}old body\n";
        let elided = read_exchange(&path.to_string_lossy(), rendered, "c1");
        std::fs::write(&path, b"# New heading\nnew body\n").unwrap();
        let row = working_set_references(&elided, &[], &tracker).expect("row");
        let text = row.text_content();
        assert!(text.contains("changed since read"), "{text}");
        assert!(
            text.contains("previous read preview (stale): L1 # Old heading"),
            "the old preview must be labelled stale, not presented as current: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_persisted_preview_survives_resume_and_is_revalidated() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-working-set-preview-resume-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("resumed.txt");
        let content = b"# Heading\nbody\n";
        std::fs::write(&path, content).unwrap();
        let fingerprint = FileStateTracker::fingerprint(content);
        let previous = format!(
            "{WORKING_SET_REFERENCES_MARKER}\n- {} | lines 1-2 of 2 | {} bytes | identifier {fingerprint:016x} | unchanged since read | preview: L1 # Heading\n",
            path.display(),
            content.len()
        );
        let tracker = FileStateTracker::default();
        let row = working_set_references_with_previous(&[], &[], &tracker, Some(&previous))
            .expect("persisted entry carried after resume");
        let text = row.text_content();
        assert!(text.contains("preview: L1 # Heading"), "{text}");
        std::fs::write(&path, b"# Changed\nbody\n").unwrap();
        let changed =
            working_set_references_with_previous(&[], &[], &tracker, Some(&previous)).unwrap();
        let text = changed.text_content();
        assert!(text.contains("changed since read"), "{text}");
        assert!(text.contains("stale"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persisted_working_set_entries_are_revalidated_after_resume() {
        let dir =
            std::env::temp_dir().join(format!("leveler-working-set-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("resumed.txt");
        let content = b"one\ntwo\n";
        std::fs::write(&path, content).unwrap();
        let fingerprint = FileStateTracker::fingerprint(content);
        let previous = format!(
            "## Retained execution facts (deterministic, not the model summary)\nTask objective: x\n\n{WORKING_SET_REFERENCES_MARKER}\nThe handoff summary above (when present) records the key findings from these files.\n- {} | lines 1-2 of 2 | {} bytes | identifier {fingerprint:016x} | unchanged since read\n",
            path.display(),
            content.len()
        );
        // A fresh process has no in-memory read observation.
        let tracker = FileStateTracker::default();
        let row = working_set_references_with_previous(&[], &[], &tracker, Some(&previous))
            .expect("persisted entry carried after resume");
        let text = row.text_content();
        assert!(text.contains("resumed.txt"), "{text}");
        assert!(text.contains("unchanged since read"), "{text}");

        std::fs::write(&path, b"one\nCHANGED\n").unwrap();
        let changed =
            working_set_references_with_previous(&[], &[], &tracker, Some(&previous)).unwrap();
        assert!(
            changed.text_content().contains("changed since read"),
            "{}",
            changed.text_content()
        );
        std::fs::remove_file(&path).unwrap();
        let removed =
            working_set_references_with_previous(&[], &[], &tracker, Some(&previous)).unwrap();
        assert!(removed.text_content().contains("removed or unavailable"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: Role, text: &str) -> Message {
        Message::text(role, text)
    }

    fn assistant_call(id: &str, name: &str) -> Message {
        Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: leveler_model::ToolCall {
                    id: leveler_core::ToolCallId::new(id),
                    name: name.into(),
                    arguments: Default::default(),
                },
            }],
            route: None,
        }
    }

    fn tool_result(id: &str) -> Message {
        Message {
            origin: None,
            role: Role::Tool,
            content: vec![ContentPart::ToolResult {
                result: leveler_model::ToolResultContent {
                    call_id: leveler_core::ToolCallId::new(id),
                    content: "ok".into(),
                    is_error: false,
                },
            }],
            route: None,
        }
    }
    /// A briefing REPLACES the history it summarizes, so it is a fixed cost on
    /// every later request. A live 32K-window run showed the update prompt
    /// driving monotonically growing dossiers (2,679 then 2,740 output tokens
    /// against a 2,048-token reservation) and restating the goal the checkpoint
    /// already carried. Both prompts must bound the briefing, allow an update
    /// to shrink, and keep the one fact a resumed model cannot re-derive:
    /// which verification already ran and what it returned.
    #[test]
    fn fold_prompts_bound_the_briefing_and_keep_verification() {
        for prompt in [COMPACT_PROMPT, COMPACT_UPDATE_PROMPT] {
            let lower = prompt.to_lowercase();
            assert!(lower.contains("600 words"), "no length bound: {prompt}");
            assert!(
                lower.contains("verification"),
                "verification evidence is not required: {prompt}"
            );
            assert!(
                lower.contains("do not restate"),
                "the carried goal may be restated: {prompt}"
            );
            assert!(
                lower.contains("later user message") && lower.contains("never lifts"),
                "a user constraint may be dropped without a user superseding it: {prompt}"
            );
        }
        assert!(
            COMPACT_UPDATE_PROMPT.contains("SHORTER")
                && COMPACT_UPDATE_PROMPT.contains("superseded"),
            "an update must be allowed to drop superseded detail: {COMPACT_UPDATE_PROMPT}"
        );
    }

    #[test]
    fn update_prompt_selected_only_when_a_prior_briefing_is_present() {
        let fresh = vec![
            msg(Role::User, "task"),
            msg(Role::Assistant, "did some work"),
        ];
        assert_eq!(summary_prompt_for(&fresh), COMPACT_PROMPT);

        // A range that already carries a fold breadcrumb takes the UPDATE path.
        let with_prior = vec![
            msg(Role::User, "task"),
            msg(
                Role::User,
                &format!("{COMPACTION_BREADCRUMB_MARKER} to fit the window: 9 steps elided.]"),
            ),
            msg(Role::Assistant, "more work"),
        ];
        assert_eq!(summary_prompt_for(&with_prior), COMPACT_UPDATE_PROMPT);
    }

    #[test]
    fn the_breadcrumb_does_not_claim_read_only_files_were_touched() {
        // The note is built from tool-call `path` arguments, which include
        // reads. Calling that list "touched" made a live T8 run doubt its own
        // summary ("files touched ... but git status shows no changes") and
        // re-verify the repository instead of acting on what it had learned.
        let mut call = assistant_call("c1", "read");
        if let ContentPart::ToolCall {
            call: ref mut inner,
        } = call.content[0]
        {
            inner.arguments = serde_json::json!({"path": "internal/window/window.go"});
        }
        let mut msgs = vec![msg(Role::User, "task"), call, tool_result("c1")];
        for i in 0..8 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let out = compact_messages(&msgs, 2, 0, Some("brief"), None);
        let breadcrumb = out
            .iter()
            .find(|m| m.text_content().contains(COMPACTION_BREADCRUMB_MARKER))
            .expect("the fold leaves a breadcrumb")
            .text_content();
        assert!(breadcrumb.contains("internal/window/window.go"));
        assert!(
            !breadcrumb.contains("Files touched:"),
            "a read is not a modification: {breadcrumb}"
        );
        assert!(breadcrumb.contains("Files referenced:"));
    }
}
