//! Anchored context compaction: span selection, folding, token estimate.

use base64::Engine as _;
use leveler_model::{ContentPart, Message, Role, RuntimeNoticeKind, TranscriptOrigin};

/// The fold decision is the SAME type the harness resolves and the accounting
/// publishes ([`leveler_model::FoldRequirement`]); re-exported here so every
/// context-lifecycle caller keeps importing it from this crate.
pub use leveler_model::FoldRequirement;

/// How many trailing messages (the working set) auto-compaction keeps verbatim.
pub const COMPACT_KEEP_RECENT: usize = 12;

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

/// Stable prefix of the fold breadcrumb (see `compact_messages`). Used both to
/// build the breadcrumb and to detect, on a later fold, that an earlier briefing
/// already exists so the summarizer can UPDATE it instead of re-deriving it.
/// The authoritative definition lives in `leveler-model` because the breadcrumb
/// is model-visible content and context accounting detects it there.
pub(crate) use leveler_model::COMPACTION_BREADCRUMB_MARKER;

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

/// The first index at or before `start` where a transcript tail may legally
/// begin.
///
/// A tool exchange — an assistant `tool_calls` message and the tool message(s)
/// answering it — is one unit: every provider rejects a `role: tool` message
/// whose `tool_calls` are not directly before it. A tail bounded by message
/// count or token budget can land inside an exchange, so every slice of a
/// transcript passes through here and moves back over the exchange's results
/// to the assistant that opened it.
///
/// It never moves forward past a result. A leading result the input itself
/// cannot pair is left in place for the provider boundary to refuse; dropping
/// it here would hide whatever built that input wrong.
pub fn round_boundary(messages: &[Message], start: usize) -> usize {
    let mut start = start.min(messages.len());
    while start > 0 && start < messages.len() && messages[start].role == Role::Tool {
        start -= 1;
    }
    start
}

/// The head/middle/tail split for compaction: `(head_end, tail_start)`, or None
/// when there is nothing worth folding. Cuts only at round boundaries so a
/// tool-call is never separated from its tool-result (the provider rejects
/// orphaned tool calls).
///
/// This is the ONE owner of "which rounds leave the active surface". The fold
/// ([`compact_messages`]) and the briefing request (`summary_request`) cut with
/// these same facts, so what is elided and what is handed to the summarizer
/// cannot diverge.
///
/// `keep_recent` bounds the working set by MESSAGE COUNT; `keep_recent_tokens`
/// (0 = disabled) additionally bounds it by an estimated TOKEN budget. A fixed
/// count is fragile: a single huge tool output inside the last `keep_recent`
/// messages keeps the folded transcript over the window and defeats the fold.
/// The token cap can only *shrink* the retained tail (drop older-of-recent into
/// the summarized middle), never grow it, so count-based behavior is unchanged
/// whenever the recent window fits the budget.
pub fn compaction_span(
    messages: &[Message],
    keep_recent: usize,
    keep_recent_tokens: u64,
) -> Option<(usize, usize)> {
    // Head: the system prompt(s) plus the first message a person wrote — the
    // task anchor. A host objective pin is a runtime notice for the CURRENT
    // turn, and a fold breadcrumb is model-written; either can precede the
    // real user message after the engine re-pins before a turn. Anchoring on
    // those rows elides the user's task and its constraints on the first fold,
    // leaving only the model summary to carry them.
    let head_end = messages
        .iter()
        .position(is_task_anchor)
        .or_else(|| messages.iter().position(|m| m.role == Role::User))
        .map(|i| i + 1)
        .unwrap_or(0);

    // Tail start: keep the last `keep_recent` messages…
    let mut tail_start = messages.len().saturating_sub(keep_recent).max(head_end);

    // …but if that working set blows the token budget, walk the start forward
    // (drop the oldest recent messages into the summarized middle) until it fits.
    // Always keep at least the newest message — it is usually what just overflowed.
    if keep_recent_tokens > 0 {
        while tail_start < messages.len().saturating_sub(1)
            && estimate_tokens(&messages[tail_start..]) > keep_recent_tokens
        {
            tail_start += 1;
        }
    }

    // Never begin the tail on a Tool result — back up to its owning assistant so
    // the pair stays whole (the provider rejects orphaned tool results).
    tail_start = round_boundary(messages, tail_start).max(head_end);

    // Nothing meaningful in the middle → leave it alone.
    if tail_start <= head_end || tail_start - head_end < 2 {
        return None;
    }
    Some((head_end, tail_start))
}

/// Budget reserved for the summary breadcrumb a fold leaves behind.
///
/// A POLICY budget, not a measurement: the summary text is produced after the
/// retention budget is chosen, so its size must be reserved up front. The
/// breadcrumb adds fixed boilerplate plus the model's summary; a few thousand
/// tokens covers both without starving the verbatim tail. It is counted into
/// the post-fold request rather than assumed free.
pub const COMPACTION_SUMMARY_BUDGET_TOKENS: u64 = 2_048;

/// Denominator of the post-fold low-water target. A fold aims to leave the
/// FOLDABLE part at `dynamic_capacity / LOW_WATER_DIVISOR`, so the request has
/// room to grow before it re-crosses the same threshold. Conservative by
/// design: the point is to avoid a fold every round or two, not to tune a
/// precise constant.
///
/// A real A/B at a 24k reliable context showed that lowering this to 3 did
/// not help: the smaller verbatim tail forced the model to re-read the files
/// the previous fold had dropped, which re-triggered folds and exploded the
/// read count (21 compactions / 90 reads vs 4 / 17). Keeping the half-split
/// is deliberate — a smaller tail is only safe with an experiment proving the
/// recovery path is cheaper than the re-reads it causes.
const LOW_WATER_DIVISOR: u64 = 2;

/// The verbatim tail budget a fold should keep, from the ONE projected-request
/// accounting.
///
/// `non_foldable_projected_tokens` is the projected cost that a fold CANNOT
/// remove — control context, tool schemas, the task anchor, carried rules —
/// measured from the same [`leveler_model::RequestProjection`] the wire encoder
/// serializes. The budget is what remains below the pressure threshold after
/// that fixed cost, halved for growth headroom, minus the summary's own budget.
///
/// `None` means a fold cannot reach low water: the non-foldable base already
/// meets or exceeds the threshold, so no tail budget — not even zero — brings a
/// post-fold request below it. Callers still fold (there is history to remove),
/// but must not expect the threshold to be met and must not spin on it.
pub fn retention_tail_budget(
    pressure_threshold: u64,
    non_foldable_projected_tokens: u64,
    summary_budget: u64,
) -> Option<u64> {
    let dynamic = pressure_threshold.checked_sub(non_foldable_projected_tokens)?;
    if dynamic == 0 {
        return None;
    }
    Some((dynamic / LOW_WATER_DIVISOR).saturating_sub(summary_budget))
}

/// Marker for the deterministic row that carries user-authored messages the
/// fold would otherwise elide. A briefing is model-written and can drop or
/// misstate a constraint; the user's own words are durable intent and must
/// survive every fold.
pub const CARRIED_USER_MESSAGES_MARKER: &str =
    "## User messages carried through compaction (verbatim)";

/// Marker for pictures whose messages were folded out of the active window.
///
/// The bytes stay in the durable transcript and the media store; this row is
/// the model-visible link between an elided message and the fact that it had
/// pictures. It is NOT the visual evidence itself — a folded picture must not
/// be described as if the model can still see it.
pub const CARRIED_IMAGES_MARKER: &str =
    "## Images from earlier folded messages (durable transcript references)";

/// Bound on the carried user text. Bounded like every other control row: when
/// the messages exceed it, the oldest missing ones are dropped first.
const MAX_CARRIED_USER_CHARS: usize = 4_000;

/// Smallest remaining budget that justifies a carried excerpt instead of
/// dropping the message. A few hundred characters can still name a constraint
/// and the durable transcript reference.
const MIN_CARRIED_EXCERPT_CHARS: usize = 256;

/// Marker inside a bounded excerpt of an oversized elided user message.
const CARRIED_EXCERPT_MARKER: &str =
    " …[excerpt; full message remains in the durable transcript]… ";

/// A bounded head+tail excerpt of `text` whose UTF-8 byte length is at most
/// `max_bytes` (when `max_bytes` is large enough for the marker).
fn carried_excerpt(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let marker = CARRIED_EXCERPT_MARKER;
    let Some(budget) = max_bytes.checked_sub(marker.len()) else {
        return text.chars().take(max_bytes).collect();
    };
    let head_budget = budget * 6 / 10;
    let tail_budget = budget - head_budget;
    let mut head_end = 0usize;
    for (index, character) in text.char_indices() {
        let next = index + character.len_utf8();
        if next > head_budget {
            break;
        }
        head_end = next;
    }
    let tail_target = text.len().saturating_sub(tail_budget);
    let mut tail_start = text.len();
    for (index, _) in text.char_indices() {
        if index >= tail_target {
            tail_start = index;
            break;
        }
    }
    if tail_start < head_end {
        tail_start = head_end;
    }
    format!("{}{marker}{}", &text[..head_end], &text[tail_start..])
}

/// The first row that can serve as the task anchor. A real user message and a
/// legacy persisted user row both qualify; host notices, fold breadcrumbs and
/// background results satisfy `Role::User` on the wire but are not the task.
fn is_task_anchor(message: &Message) -> bool {
    message.role == Role::User
        && !matches!(
            message.origin,
            Some(TranscriptOrigin::RuntimeNotice { .. })
                | Some(TranscriptOrigin::CompactionSummary { .. })
                | Some(TranscriptOrigin::BackgroundTaskResults { .. })
        )
}

/// A user row that carries intent. Only a row the harness recorded as a
/// person's input qualifies. Host notices, fold breadcrumbs, protocol repairs,
/// background-task results and synthetic in-memory rows all use `Role::User`
/// on the wire, but none is known to be a message the person wrote.
fn is_user_authored(message: &Message) -> bool {
    message.role == Role::User && matches!(message.origin, Some(TranscriptOrigin::UserInput))
}

/// Text that identifies a message for the picture carry row. A clarification
/// answer is a tool result, not a Text part: its words are still the identity
/// the picture belongs to.
fn picture_identity_text(message: &Message) -> String {
    let text = message.text_content();
    if !text.trim().is_empty() {
        return text;
    }
    message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The content identity of one picture part, when the part is decodable.
///
/// The ref is the sha256 of the stored bytes — the same key the media store
/// uses — so it names the picture, not the message or its ordinal. A part the
/// harness cannot decode has no ref: the carry row never invents an identity
/// for content nobody can reopen.
fn picture_content_ref(part: &ContentPart) -> Option<String> {
    let ContentPart::Image {
        source: leveler_model::ImageSource::Base64 { data, .. },
    } = part
    else {
        return None;
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    use sha2::{Digest, Sha256};
    Some(format!("{:x}", Sha256::digest(&bytes)))
}

/// The picture ordinals a carry row names, so a later fold can continue the
/// sequence instead of restarting at 1 and colliding with an earlier entry.
/// Both the current `[picture N · ref …]` form and every older form parse.
fn picture_ordinals_in_row(row: &str) -> Vec<usize> {
    let number_after = |rest: &str| -> Option<usize> {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    let mut numbers = Vec::new();
    if let Some(rest) = row.split("[picture ").nth(1) {
        numbers.extend(number_after(rest));
    }
    if let Some(rest) = row.split("[pictures ").nth(1)
        && let Some(end) = rest.split('-').nth(1)
    {
        numbers.extend(number_after(end));
    }
    if let Some(rest) = row.split("(image-only message ").nth(1) {
        numbers.extend(number_after(rest));
    }
    if let Some(rest) = row.split("(image-only message, pictures ").nth(1)
        && let Some(end) = rest.split('-').nth(1)
    {
        numbers.extend(number_after(end));
    }
    numbers
}

/// Collapse whitespace runs to single spaces for deterministic carry identity.
fn normalize_carried_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Build the row of user messages present in the input but absent from the
/// folded output. Inserted after the briefing so a resumed request sees the
/// person's own constraints next to the model-written summary.
fn carried_user_messages(messages: &[Message], out: &[Message]) -> Option<Message> {
    // A previous fold already elided the original user rows; its carry row is
    // the only remaining copy, so it is a source for the next fold too.
    let normalize = normalize_carried_text;
    let mut sources: Vec<String> = Vec::new();
    for message in messages {
        if is_user_authored(message) {
            let text = normalize(message.text_content().trim());
            if !text.is_empty() {
                sources.push(text);
            }
        } else if message
            .text_content()
            .starts_with(CARRIED_USER_MESSAGES_MARKER)
        {
            for line in message.text_content().lines() {
                if let Some(text) = line.strip_prefix("- ") {
                    let text = normalize(text);
                    if !text.is_empty() {
                        sources.push(text);
                    }
                }
            }
        }
    }
    let mut present: Vec<String> = out
        .iter()
        .filter(|message| is_user_authored(message))
        .map(|message| normalize(message.text_content().trim()))
        .collect();
    // Pictures the fold removes from the active window. Their message identity
    // is the honest trace: the bytes themselves are not replayed, and a
    // summary's description of them would not be the user's evidence.
    // Ordinals continue across folds: a prior carry row is the only remaining
    // record of an elided picture, and restarting at 1 would make two distinct
    // messages with the same text collide and silently disappear.
    let mut image_ordinal = 0usize;
    for message in messages {
        let text = message.text_content();
        if !text.starts_with(CARRIED_USER_MESSAGES_MARKER) {
            continue;
        }
        for row in text.lines() {
            if let Some(number) = picture_ordinals_in_row(row).into_iter().max() {
                image_ordinal = image_ordinal.max(number);
            }
        }
    }
    let mut images: Vec<String> = Vec::new();
    let mut image_label = |message: &Message| -> Option<String> {
        let picture_parts: Vec<&ContentPart> = message
            .content
            .iter()
            .filter(|part| matches!(part, ContentPart::Image { .. }))
            .collect();
        let count = picture_parts.len();
        if count == 0 {
            return None;
        }
        if out.iter().any(|kept| kept == message) {
            return None;
        }
        let refs: Vec<String> = picture_parts
            .iter()
            .filter_map(|part| picture_content_ref(part))
            .collect();
        let text = normalize(picture_identity_text(message).trim());
        let shown: String = text.chars().take(120).collect();
        let start = image_ordinal + 1;
        image_ordinal += count;
        let end = start + count - 1;
        // The refs are the durable identity; the numbers are human labels.
        // A partial set of refs (some parts undecodable) must not be printed
        // as if it mapped every picture, so it is omitted rather than
        // misaligned.
        let refs_suffix = if refs.len() == count {
            if count == 1 {
                format!(" · ref {}", refs[0])
            } else {
                format!(" · refs {}", refs.join(" "))
            }
        } else {
            String::new()
        };
        let pictures = if count == 1 {
            format!("[picture {start}{refs_suffix}]")
        } else {
            format!("[pictures {start}-{end}{refs_suffix}]")
        };
        Some(if shown.is_empty() {
            if count == 1 {
                format!("(image-only message {start}{refs_suffix})")
            } else {
                format!("(image-only message, pictures {start}-{end}{refs_suffix})")
            }
        } else {
            format!("message: {shown} {pictures}")
        })
    };
    for message in messages {
        if let Some(label) = image_label(message)
            && !images.contains(&label)
        {
            images.push(label);
        }
        // A previous fold's row is the only remaining copy of pictures it
        // already elided; carry their identity forward.
        if message
            .text_content()
            .starts_with(CARRIED_USER_MESSAGES_MARKER)
        {
            let mut in_images = false;
            for row in message.text_content().lines() {
                if row == CARRIED_IMAGES_MARKER {
                    in_images = true;
                    continue;
                }
                if in_images {
                    if let Some(entry) = row.strip_prefix("· ") {
                        let entry = entry.to_string();
                        if !images.contains(&entry) {
                            images.push(entry);
                        }
                    } else if row.starts_with("## ") {
                        // The explanatory sentence between the marker and the
                        // bullets is not the end of the section.
                        in_images = false;
                    }
                }
            }
        }
    }
    // The list is a bounded reference, not the evidence. Say so when it is
    // shortened; the durable transcript still holds every message. The bound
    // keeps the MOST RECENT references: keeping the first twelve would pin the
    // session's oldest pictures forever and drop the ones a later fold just
    // elided, so the recovery lane could never reach the oldest references.
    let listed = images.len();
    let omitted_images = listed.saturating_sub(12);
    if omitted_images > 0 {
        images.drain(0..omitted_images);
    }
    let mut missing: Vec<String> = Vec::new();
    for text in sources {
        // One retained occurrence accounts for one source row. Text is not an
        // identity: two messages that happen to say the same thing are two
        // messages, so cancel one retained copy per source instead of dropping
        // every duplicate by content.
        if let Some(index) = present.iter().position(|seen| seen == &text) {
            present.remove(index);
            continue;
        }
        missing.push(text);
    }
    if missing.is_empty() && images.is_empty() {
        return None;
    }
    let mut chosen: Vec<String> = Vec::new();
    let mut used = 0usize;
    for text in missing.iter().rev() {
        let remaining = MAX_CARRIED_USER_CHARS
            .saturating_sub(used)
            .saturating_sub(3);
        if remaining == 0 {
            continue;
        }
        if text.len() <= remaining {
            used += text.len() + 3;
            chosen.push(text.clone());
        } else if remaining >= MIN_CARRIED_EXCERPT_CHARS {
            // An elided message larger than the whole carry budget used to be
            // dropped silently, leaving only the model-written briefing as a
            // record of it. A bounded head+tail excerpt keeps the parts where
            // stated constraints usually live and says where the full message
            // remains, without letting one huge message consume the budget.
            let excerpt = carried_excerpt(text, remaining);
            used += excerpt.len() + 3;
            chosen.push(excerpt);
        }
    }
    chosen.reverse();
    let mut body = String::from(CARRIED_USER_MESSAGES_MARKER);
    body.push_str(
        "\nThese are the user's own messages from earlier history; treat them as binding intent.\n",
    );
    for text in chosen {
        body.push_str(&format!("- {text}\n"));
    }
    if !images.is_empty() {
        body.push('\n');
        body.push_str(CARRIED_IMAGES_MARKER);
        body.push_str(
            "\nThese messages carried pictures that are no longer in the active window. The \
             original messages and media-store objects remain in the durable transcript. If \
             `view_image` is not in your tools, enable the `media` capability; then call it \
             with a listed `ref` to look at one again. This list is a reference, not the \
             visual evidence itself.\n",
        );
        for image in &images {
            body.push_str(&format!("· {image}\n"));
        }
        if omitted_images > 0 {
            body.push_str(&format!(
                "· ({omitted_images} older picture message(s) are not listed here; they remain \
                 in the durable transcript and can be enumerated with `view_image` `list`.)\n"
            ));
        }
    }
    Some(Message::text(Role::System, body))
}

/// Marker for the deterministic row listing structured file-read facts and
/// externalized tool-output references from earlier work. It carries metadata
/// only — never file content — so the model knows what it already read and
/// where recoverable output lives without replaying stale content.
pub const WORKING_SET_REFERENCES_MARKER: &str =
    "## Files read earlier (now folded; unchanged unless marked otherwise)";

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

/// Marker for the host-pinned active objective re-injected after compaction.
/// Marks the host-pinned objective block so a fold can recognise and
/// replace its own previous injection instead of stacking a second one.
pub const ACTIVE_OBJECTIVE_MARKER: &str = "[Active objective — host-pinned]";

/// Build the user message that pins the host's active objective.
///
/// Used by compaction (after a fold) and by a goal turn whose recovered
/// objective differs from the text the user just typed.
pub fn objective_pin_message(objective: &str) -> Message {
    let obj = objective.trim();
    Message {
        origin: Some(TranscriptOrigin::RuntimeNotice {
            notice: RuntimeNoticeKind::ObjectivePin,
        }),
        role: Role::User,
        content: vec![ContentPart::Text {
            text: format!(
                "{ACTIVE_OBJECTIVE_MARKER}\n\
                 <objective>\n{obj}\n</objective>\n\
                 This is the active request for this turn."
            ),
        }],
        route: None,
    }
}

/// Whether the transcript already carries a host pin for this objective text.
pub fn transcript_has_objective_pin(messages: &[Message], objective: &str) -> bool {
    let obj = objective.trim();
    if obj.is_empty() {
        return true;
    }
    messages.iter().any(|m| {
        m.role == Role::User
            && m.text_content().contains(ACTIVE_OBJECTIVE_MARKER)
            && m.text_content().contains(obj)
    })
}

/// Anchored compaction (spec §53): fold a long in-memory transcript back under
/// the context window. Keeps the system prompt + first user (history head) and
/// the last `keep_recent` messages (the working set), and replaces the elided
/// middle with `summary` — the model-written handoff briefing.
///
/// When `active_objective` is set, a host-pinned `<objective>` user message is
/// always re-injected after the head so multi-turn Chat does not keep only the
/// *first* user line as the task (ObjectiveAnchor is the SoT).
///
/// `summary` is None only when the summarization call was unavailable; the fold
/// then degrades to a bare breadcrumb, which says so explicitly rather than
/// pretending the history was preserved. Returns the input unchanged when there
/// is nothing worth compacting (still may inject an objective pin if missing).
pub fn compact_messages(
    messages: &[Message],
    keep_recent: usize,
    keep_recent_tokens: u64,
    summary: Option<&str>,
    active_objective: Option<&str>,
) -> Vec<Message> {
    let pin = active_objective
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(objective_pin_message);

    let Some((head_end, tail_start)) = compaction_span(messages, keep_recent, keep_recent_tokens)
    else {
        // Nothing to fold — still ensure the host objective is present.
        if let Some(pin) = pin
            && !transcript_has_objective_pin(messages, active_objective.unwrap_or(""))
        {
            let mut out = messages.to_vec();
            // After leading system messages.
            let insert_at = out
                .iter()
                .position(|m| m.role != Role::System)
                .unwrap_or(out.len());
            out.insert(insert_at, pin);
            return out;
        }
        return messages.to_vec();
    };
    compact_messages_at_span(messages, head_end, tail_start, summary, active_objective)
}

/// Fold at an explicit, already-validated `(head_end, tail_start)` span.
///
/// The caller owns span selection (e.g. Level 2 drops older retained batches);
/// this function builds the breadcrumb, objective pin, carried rows and tail
/// exactly like [`compact_messages`].
pub fn compact_messages_at_span(
    messages: &[Message],
    head_end: usize,
    tail_start: usize,
    summary: Option<&str>,
    active_objective: Option<&str>,
) -> Vec<Message> {
    let pin = active_objective
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(objective_pin_message);
    // A retained real user message already carrying the exact objective does
    // not need a second copy as a host pin. The pin is for an objective whose
    // original message left the active window.
    let objective_retained = active_objective
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .is_some_and(|objective| {
            let normalized = normalize_carried_text(objective);
            messages[..head_end]
                .iter()
                .chain(messages[tail_start..].iter())
                .filter(|message| is_user_authored(message))
                .any(|message| normalize_carried_text(message.text_content().trim()) == normalized)
        });
    let pin = if objective_retained { None } else { pin };
    let middle = &messages[head_end..tail_start];

    // Scoped project rules arrive as mid-transcript system messages. They are
    // standing constraints, not elidable history — carry them across the fold.
    let carried: Vec<Message> = middle
        .iter()
        .filter(|m| m.role == Role::System)
        .cloned()
        .collect();
    let elided = middle.len() - carried.len();

    // Files the elided steps referenced, gathered from tool-call args. These
    // are mostly READS: the note must not call them changes, or a model that
    // compares it with `git status` concludes the summary is wrong.
    let mut files: Vec<String> = Vec::new();
    for m in middle {
        for part in &m.content {
            if let ContentPart::ToolCall { call } = part
                && let Some(p) = call.arguments.get("path").and_then(|v| v.as_str())
                && !files.contains(&p.to_string())
            {
                files.push(p.to_string());
            }
        }
    }
    files.truncate(20);
    // Elided rows are the only record that these terminal facts were already
    // delivered. The breadcrumb keeps their identities so a later admission
    // does not inject the same facts again.
    let mut delivered_background_tasks = Vec::new();
    for message in middle {
        if let Some(origin) = &message.origin {
            for task_id in origin.delivered_background_task_ids() {
                if !delivered_background_tasks
                    .iter()
                    .any(|existing| existing == task_id)
                {
                    delivered_background_tasks.push(task_id.clone());
                }
            }
        }
    }
    let files_note = if files.is_empty() {
        String::new()
    } else {
        format!(" Files referenced: {}.", files.join(", "))
    };
    let body = match summary {
        Some(summary) => format!(
            "[Earlier context was compacted to fit the window: {elided} steps elided.{files_note}]\n\n\
             Earlier conversation history was compacted. {elided} steps were elided.\n\
             The following summary was generated from the elided history and may omit details.\n\
             Where it disagrees with execution facts the runtime retains, those facts are \
             authoritative.\n\
             {summary}\n"
        ),
        None => format!(
            "[Earlier context was compacted to fit the window: {elided} steps elided.{files_note} \
             Summarization was unavailable. Some earlier details are no longer available \
             in the active context.]"
        ),
    };
    let breadcrumb = Message {
        origin: Some(TranscriptOrigin::CompactionSummary {
            delivered_background_tasks,
        }),
        role: Role::User,
        content: vec![ContentPart::Text { text: body }],
        route: None,
    };

    let mut out =
        Vec::with_capacity(head_end + 1 + carried.len() + 1 + (messages.len() - tail_start));
    // A pin the head already carries (a resumed window can start with one) is
    // the same host statement this fold is about to make: replace it instead
    // of emitting two. Without an active objective nothing is rewritten.
    let replaces_pin = active_objective.is_some_and(|text| !text.trim().is_empty());
    let is_pin = |message: &Message| {
        message.role == Role::User && message.text_content().contains(ACTIVE_OBJECTIVE_MARKER)
    };
    out.extend(
        messages[..head_end]
            .iter()
            .filter(|message| !(replaces_pin && is_pin(message)))
            .cloned(),
    );
    // Host objective always re-pinned after fold (even if first User differs).
    if let Some(pin) = pin {
        out.push(pin);
    }
    out.extend(carried);
    out.push(breadcrumb);
    out.extend(
        messages[tail_start..]
            .iter()
            .filter(|message| !(replaces_pin && is_pin(message)))
            .cloned(),
    );
    // The fold regenerates one carry row from the input: a prior row is
    // replaced, never stacked, and messages already visible in the retained
    // head/tail are not repeated.
    out.retain(|message| {
        !message
            .text_content()
            .starts_with(CARRIED_USER_MESSAGES_MARKER)
    });
    if let Some(row) = carried_user_messages(messages, &out) {
        let at = out
            .iter()
            .position(|message| {
                matches!(
                    message.origin,
                    Some(TranscriptOrigin::CompactionSummary { .. })
                )
            })
            .map(|index| index + 1)
            .unwrap_or(out.len());
        out.insert(at, row);
    }
    out
}

/// Replace already-externalized tool results, oldest first, with their
/// reference line until the measured transcript fits `target_tokens`.
///
/// This is the deterministic half of hard-capacity recovery. A transcript can
/// be over the model's capacity while nothing is foldable — a short task whose
/// only large message is a tool result has no middle between the task anchor
/// and the retained tail, so [`compact_messages`] is a no-op. An offloaded
/// result carries a path to its full content, so giving up its preview is a
/// reduction, not a loss.
///
/// Only the content of [`leveler_model::ContentPart::ToolResult`] parts is
/// rewritten. Message count, roles, call ids and every other message stay
/// byte-identical, so the provider's tool-call/result pairing cannot be broken
/// by this path. A result with no externalization marker is never touched:
/// unless the runtime recorded where the rest is, that content is the only
/// copy.
///
/// Returns the rewritten transcript and how many results were reduced.
pub fn shrink_externalized_results(
    messages: &[Message],
    target_tokens: u64,
    measure: impl Fn(&[Message]) -> u64,
) -> (Vec<Message>, usize) {
    let candidates: Vec<(usize, usize)> =
        messages
            .iter()
            .enumerate()
            .flat_map(|(message_index, message)| {
                message.content.iter().enumerate().filter_map(
                    move |(part_index, part)| match part {
                        ContentPart::ToolResult { result }
                            if leveler_model::tool_output::reference_only(&result.content)
                                .is_some() =>
                        {
                            Some((message_index, part_index))
                        }
                        _ => None,
                    },
                )
            })
            .collect();
    if candidates.is_empty() {
        return (messages.to_vec(), 0);
    }
    let mut out = messages.to_vec();
    let mut reduced = 0;
    for (message_index, part_index) in candidates {
        let ContentPart::ToolResult { result } = &mut out[message_index].content[part_index] else {
            continue;
        };
        let Some(reference) = leveler_model::tool_output::reference_only(&result.content) else {
            continue;
        };
        result.content = reference;
        reduced += 1;
        if measure(&out) <= target_tokens {
            break;
        }
    }
    (out, reduced)
}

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

/// Prepare summarization input: replace pictures with an identity marker and
/// keep all other content (reasoning and tool results) verbatim, matching R2's
/// briefing semantics. Real-provider samples showed that clipping tool results
/// to a fixed budget makes the summary report "truncated in the briefing /
/// must re-read", while omitting reasoning removes analysis the final answers
/// rely on; both degrade end-to-end quality/efficiency.
///
/// The source transcript is untouched.
pub fn briefing_input(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| {
            let mut out = Message {
                origin: message.origin.clone(),
                role: message.role,
                content: Vec::with_capacity(message.content.len()),
                route: message.route.clone(),
            };
            for part in &message.content {
                match part {
                    ContentPart::Image { .. } => out.content.push(ContentPart::Text {
                        text: "[image omitted from the briefing; the original message and its \
                               media-store object remain in the durable transcript]"
                            .to_string(),
                    }),
                    other => out.content.push(other.clone()),
                }
            }
            out
        })
        .collect()
}

/// Mechanical acceptance for a summary that will replace model-visible history.
pub fn accepted_summary(response: &leveler_model::ModelResponse) -> Option<String> {
    if response.finish_reason != leveler_model::FinishReason::Stop
        || response
            .message
            .content
            .iter()
            .any(|part| matches!(part, ContentPart::ToolCall { .. }))
    {
        return None;
    }
    let text = response.message.text_content().trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The briefing conversation for a fold: the messages the fold will elide,
/// plus the summarization instruction. The retained head (system rows and the
/// verbatim task anchor) is not summarized again; nor is the retained tail.
fn briefing_messages(
    messages: &[Message],
    keep_recent: usize,
    keep_recent_tokens: u64,
) -> Option<Vec<Message>> {
    let (head_end, tail_start) = compaction_span(messages, keep_recent, keep_recent_tokens)?;
    let to_summarize = &messages[head_end..tail_start];
    let mut summary_messages = briefing_input(to_summarize);
    summary_messages.push(Message::text(Role::User, summary_prompt_for(to_summarize)));
    Some(summary_messages)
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
    let summary_messages = briefing_messages(messages, keep_recent, keep_recent_tokens)?;
    build_summary_request(
        runtime,
        model,
        reasoning_effort,
        summary_messages,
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
    let mut summary_messages = briefing_input(messages);
    let prompt = match scope {
        SummaryScope::History => summary_prompt_for(messages),
        SummaryScope::TurnPrefix => COMPACT_TURN_PREFIX_PROMPT,
        SummaryScope::FullReplace => COMPACT_FULL_REPLACE_PROMPT,
    };
    summary_messages.push(Message::text(Role::User, prompt));
    build_summary_request(
        runtime,
        model,
        reasoning_effort,
        summary_messages,
        resolved_max_output_tokens,
        usage_anchor,
    )
    .await
}

async fn build_summary_request(
    runtime: &dyn leveler_model::ModelRuntime,
    model: &leveler_model::ModelRef,
    reasoning_effort: Option<leveler_model::ReasoningEffort>,
    summary_messages: Vec<Message>,
    resolved_max_output_tokens: u32,
    usage_anchor: Option<&leveler_model::ContextUsageAnchor>,
) -> Option<leveler_model::ModelRequest> {
    let profile = runtime.profile(model).await.ok()?;
    let reasoning_effort =
        leveler_model::resolve_reasoning_effort(reasoning_effort, &profile.reasoning).effective;
    let mut request = leveler_model::ModelRequest::new(model.clone(), summary_messages);
    request.tool_choice = leveler_model::ToolChoice::None;
    request.reasoning_effort = reasoning_effort;
    // The summary request sees the same history the seat does, so it must use
    // the same route: another model's reasoning is not this model's context.
    let projection = leveler_model::RequestProjection::project_for_route(
        &request.messages,
        &request.tools,
        leveler_model::ReasoningReplayContract::for_route(&profile),
        leveler_model::ReasoningRetention::All,
        runtime.route_identity(model).as_ref(),
    );
    // Summaries use the seat's resolved completion allowance, bounded by the
    // provider declaration AND by the room this summary input leaves in the
    // shared context window. The briefing is a fresh subset of the anchored
    // history, so the anchor's measured provider/estimator density converts
    // its estimator projection into provider-space tokens before budgeting;
    // without an anchor (one-shot/side paths) the raw projection is used.
    let configured_cap = resolved_max_output_tokens.min(profile.limits.max_output_tokens);
    let estimated_input = usage_anchor
        .map(|anchor| anchor.scale_projection(projection.estimated_tokens()))
        .unwrap_or(projection.estimated_tokens());
    let output_cap = match leveler_model::effective_output_budget_with_input_limit(
        profile.limits.context_window,
        profile.limits.max_input_tokens,
        estimated_input,
        configured_cap,
        leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
        leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS,
    ) {
        Ok(cap) => cap,
        Err(_) => return None,
    };
    if output_cap == 0
        || matches!(profile.reasoning.style,
            leveler_model::ReasoningStyle::BudgetedThinking { budget_tokens }
                if budget_tokens >= output_cap)
    {
        // No valid summary can fit. The caller keeps its original context.
        return None;
    }
    request.max_output_tokens = Some(output_cap);
    request.projection = Some(projection);

    Some(request)
}

#[cfg(test)]
mod summary_acceptance_tests {
    use super::accepted_summary;
    use leveler_model::{
        ContentPart, FinishReason, Message, ModelResponse, Role, TokenUsage, ToolCall,
    };

    #[test]
    fn only_a_complete_nonempty_tool_free_summary_is_accepted() {
        let mut response = ModelResponse {
            request_id: leveler_core::RequestId::generate(),
            message: Message::text(Role::Assistant, " summary "),
            usage: TokenUsage::default(),
            finish_reason: FinishReason::Stop,
        };
        assert_eq!(accepted_summary(&response).as_deref(), Some("summary"));
        for reason in [
            FinishReason::Length,
            FinishReason::ContentFilter,
            FinishReason::Other,
            FinishReason::ToolCalls,
        ] {
            response.finish_reason = reason;
            assert_eq!(accepted_summary(&response), None, "{reason:?}");
        }
        response.finish_reason = FinishReason::Stop;
        response.message.content.push(ContentPart::ToolCall {
            call: ToolCall {
                id: leveler_core::ToolCallId::new("unexpected"),
                name: "read".into(),
                arguments: Default::default(),
            },
        });
        assert_eq!(accepted_summary(&response), None);
        response.message = Message::text(Role::Assistant, " \n ");
        assert_eq!(accepted_summary(&response), None);
        response.message = Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::Reasoning {
                text: "unfinished internal reasoning".into(),
            }],
            route: None,
        };
        assert_eq!(
            accepted_summary(&response),
            None,
            "reasoning is never promoted into a briefing"
        );
    }
}

/// Coarse token estimate over a transcript's model-visible content.
///
/// The implementation — and the single definition of the density weights —
/// lives in `leveler-model` (`leveler_model::estimate`), because the same
/// arithmetic must serve compaction pressure, the agent's token-budget
/// fallback and the context-accounting breakdown. Re-exported here so the
/// context crate's callers keep one import.
pub use leveler_model::estimate_tokens;

#[cfg(test)]
mod estimate_tests {
    use super::*;
    use leveler_model::Role;

    #[test]
    fn tool_payloads_are_weighted_denser_than_prose() {
        // Measured against DeepSeek-reported usage (C5-S2): tool payloads
        // tokenize at ~2.5-2.9 bytes/token vs prose's ~4. The same bytes as
        // a tool result must therefore estimate higher than as plain text.
        let body = "{\"path\":\"src/lib.rs\",\"exit\":0}".repeat(100);
        let as_text = estimate_tokens(&[Message::text(Role::User, body.clone())]);
        let as_tool = estimate_tokens(&[Message {
            origin: None,
            role: Role::User,
            content: vec![ContentPart::ToolResult {
                result: leveler_model::ToolResultContent {
                    call_id: leveler_core::ToolCallId::new("c"),
                    content: body,
                    is_error: false,
                },
            }],
            route: None,
        }]);
        assert!(
            as_tool > as_text * 3 / 2,
            "tool weighting missing: text={as_text} tool={as_tool}"
        );
    }

    /// Frozen calibration regressions (C5-S2). Each fixture is the exact byte
    /// sequence measured against DeepSeek `prompt_tokens` on 2026-08-10
    /// (framing-corrected); the tolerance encodes the acceptance gate: never
    /// under-estimate by more than 10%, over-estimation bounded at 40%.
    #[test]
    fn calibration_fixtures_stay_within_measured_tolerance() {
        for (fixture, actual, tool) in [
            (
                include_str!("../tests/fixtures/calib-rust-small.txt"),
                2064u64,
                false,
            ),
            (
                include_str!("../tests/fixtures/calib-json-small.txt"),
                2763,
                true,
            ),
            (
                include_str!("../tests/fixtures/calib-tool-small.txt"),
                3105,
                true,
            ),
        ] {
            let message = if tool {
                Message {
                    origin: None,
                    role: Role::User,
                    content: vec![ContentPart::ToolResult {
                        result: leveler_model::ToolResultContent {
                            call_id: leveler_core::ToolCallId::new("c"),
                            content: fixture.to_string(),
                            is_error: false,
                        },
                    }],
                    route: None,
                }
            } else {
                Message::text(Role::User, fixture.to_string())
            };
            let est = estimate_tokens(&[message]);
            assert!(
                est * 10 >= actual * 9,
                "under-estimates measured ground truth by >10%: est={est} actual={actual}"
            );
            assert!(
                est * 10 <= actual * 14,
                "over-estimates measured ground truth by >40%: est={est} actual={actual}"
            );
        }
    }

    #[test]
    fn cjk_text_is_not_underestimated() {
        // Common tokenizers spend ~1 token per CJK char. Plain bytes/4 counts a
        // 3-byte char as 0.75 tokens, so Chinese-heavy transcripts trigger
        // compaction too late and slam into the provider context limit.
        let messages = vec![Message::text(Role::User, "修".repeat(1000))];
        let est = estimate_tokens(&messages);
        assert!(est >= 950, "CJK estimate too low ({est} for 1000 chars)");
    }

    #[test]
    fn ascii_text_stays_at_a_quarter_byte_per_token() {
        let messages = vec![Message::text(Role::User, "a".repeat(1000))];
        let est = estimate_tokens(&messages);
        assert!(
            (200..=300).contains(&est),
            "ASCII estimate drifted from ~len/4: {est}"
        );
    }
}

#[cfg(test)]
mod span_tests {
    use super::*;
    use leveler_model::Role;

    fn msg(role: Role, text: &str) -> Message {
        Message::text(role, text)
    }

    /// A row the harness recorded as a person's input. Synthetic `Role::User`
    /// rows (origin `None`) are not user intent, so carry tests must use this.
    fn user_input(text: &str) -> Message {
        Message {
            origin: Some(TranscriptOrigin::UserInput),
            role: Role::User,
            content: vec![ContentPart::Text {
                text: text.to_string(),
            }],
            route: None,
        }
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

    // ── Round boundaries: a tool result never travels without its call ──────

    #[test]
    fn round_boundary_backs_up_to_the_owning_assistant_call() {
        let msgs = vec![
            msg(Role::User, "task"),
            assistant_call("c1", "read"),
            tool_result("c1"),
            tool_result("c1"),
        ];
        // Cutting onto the second result must include the assistant that owns it.
        let start = round_boundary(&msgs, 3);
        assert_eq!(start, 1);
        assert_eq!(msgs[start].role, Role::Assistant);
    }

    #[test]
    fn round_boundary_keeps_a_multi_call_exchange_whole() {
        let mut call = assistant_call("a", "read");
        call.content.extend(assistant_call("b", "read").content);
        let msgs = vec![
            msg(Role::User, "task"),
            call,
            tool_result("a"),
            tool_result("b"),
            msg(Role::Assistant, "done"),
        ];
        // A cut on either result moves back to the call that opened them.
        assert_eq!(round_boundary(&msgs, 2), 1);
        assert_eq!(round_boundary(&msgs, 3), 1);
        leveler_model::validate_tool_exchange(&msgs[round_boundary(&msgs, 3)..])
            .expect("the trimmed tail keeps the exchange whole");
        // A cut that is already on a round boundary stays put.
        assert_eq!(round_boundary(&msgs, 4), 4);
    }

    /// A result whose call is not in the input at all cannot be paired by
    /// moving the cut. The boundary does not skip it — skipping would drop
    /// history nobody can account for — so the sequence stays invalid and the
    /// provider boundary refuses it.
    #[test]
    fn round_boundary_never_skips_a_result_it_cannot_pair() {
        let msgs = vec![tool_result("c1"), msg(Role::User, "task")];
        assert_eq!(round_boundary(&msgs, 0), 0);
        assert_eq!(round_boundary(&msgs, 1), 1);
    }

    /// Every count window and token budget, over a transcript mixing
    /// single- and multi-call rounds with large results: the fold keeps each
    /// exchange whole, so its output always satisfies the provider-bound
    /// tool-exchange invariant.
    #[test]
    fn every_fold_of_a_tool_transcript_keeps_exchanges_whole() {
        let mut msgs = vec![msg(Role::System, "sys"), msg(Role::User, "task")];
        for round in 0..8 {
            let ids: Vec<String> = (0..=round % 3).map(|k| format!("r{round}_{k}")).collect();
            let mut call = assistant_call(&ids[0], "read");
            for id in &ids[1..] {
                call.content.extend(assistant_call(id, "read").content);
            }
            msgs.push(call);
            // Alternate one grouped result message with one message per result.
            if round % 2 == 0 {
                let mut grouped = tool_result(&ids[0]);
                for id in &ids[1..] {
                    grouped.content.extend(tool_result(id).content);
                }
                msgs.push(grouped);
            } else {
                msgs.extend(ids.iter().map(|id| tool_result(id)));
            }
            if round == 4 {
                msgs.push(msg(Role::Assistant, "midway"));
                msgs.push(msg(Role::User, "keep going"));
            }
        }
        msgs.push(msg(Role::Assistant, "done"));
        leveler_model::validate_tool_exchange(&msgs).expect("the input is valid");

        for keep in 1..=msgs.len() {
            for tokens in [0u64, 1, 5, 20, 80] {
                let folded = compact_messages(&msgs, keep, tokens, Some("brief"), Some("task"));
                if let Err(violation) = leveler_model::validate_tool_exchange(&folded) {
                    panic!("keep={keep} tokens={tokens}: {violation}");
                }
            }
        }
    }

    #[test]
    fn compaction_tail_never_begins_on_a_tool_result() {
        // A one-message tail would land exactly on the result; the span backs up.
        let msgs = vec![
            msg(Role::User, "task"),
            msg(Role::Assistant, "a"),
            msg(Role::User, "u"),
            assistant_call("c1", "read"),
            tool_result("c1"),
        ];
        let (_, tail_start) = compaction_span(&msgs, 1, 0).expect("a foldable middle");
        assert_ne!(msgs[tail_start].role, Role::Tool);
    }

    /// A host objective pin is not the task anchor. The engine pins the
    /// current turn's objective ahead of the transcript, so the first `User`
    /// row is a runtime notice; using it as the head anchor elides the real
    /// user message that carries the task and its constraints. The briefing is
    /// model-written and may later drop them, so the fold must keep the real
    /// anchor verbatim — through repeated folds, with one pin in the result.
    #[test]
    fn the_task_anchor_survives_a_fold_even_when_a_host_pin_precedes_it() {
        let mut msgs = vec![
            msg(Role::System, "sys"),
            objective_pin_message("latest request"),
            user_input("original task: discuss only, do not change code"),
        ];
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }

        let once = compact_messages(&msgs, 4, 0, Some("brief"), Some("latest request"));
        assert!(
            once.iter()
                .any(|m| m.text_content().contains("original task")),
            "the first fold dropped the task anchor: {once:?}"
        );
        assert_eq!(
            once.iter()
                .filter(|m| m.text_content().contains(ACTIVE_OBJECTIVE_MARKER))
                .count(),
            1,
            "the fold must not stack a second objective pin"
        );

        let twice = compact_messages(&once, 4, 0, Some("brief 2"), Some("latest request"));
        assert!(
            twice
                .iter()
                .any(|m| m.text_content().contains("original task")),
            "the second fold dropped the task anchor: {twice:?}"
        );
    }

    #[test]
    fn a_fold_carries_elided_user_messages_through_successive_folds() {
        let mut msgs = vec![
            msg(Role::System, "sys"),
            user_input("discuss only, no code changes"),
            msg(Role::Assistant, "ok"),
            user_input("do not add a new manager"),
        ];
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let carry = |messages: &[Message]| -> Vec<String> {
            messages
                .iter()
                .filter(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
                .map(|m| m.text_content())
                .collect()
        };

        let once = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let first = carry(&once);
        assert_eq!(first.len(), 1, "exactly one carry row: {first:?}");
        assert!(
            first[0].contains("do not add a new manager"),
            "the elided user constraint did not survive: {first:?}"
        );
        // The head anchor already holds the first message verbatim; the carry
        // row must not repeat it.
        assert_eq!(
            once.iter()
                .filter(|m| m.text_content().contains("discuss only, no code changes"))
                .count(),
            1
        );

        let twice = compact_messages(&once, 3, 0, Some("brief 2"), None);
        let second = carry(&twice);
        assert_eq!(
            second.len(),
            1,
            "successive folds stack carry rows: {second:?}"
        );
        assert!(
            second[0].contains("do not add a new manager"),
            "the second fold lost the carried constraint: {second:?}"
        );
        assert_eq!(
            twice
                .iter()
                .filter(|m| m.text_content().contains("do not add a new manager"))
                .count(),
            1
        );
    }

    #[test]
    fn a_new_carry_row_keeps_the_previous_rows_bullets() {
        // The first fold may already have elided a user message; its carry row
        // is then the only copy. A later fold must treat those bullets as
        // sources, not drop them because the original user row is gone.
        let prior_row = format!(
            "{CARRIED_USER_MESSAGES_MARKER}\nThese are the user's own messages from earlier history; treat them as binding intent.\n- alpha constraint\n- beta constraint\n"
        );
        let mut msgs = vec![
            user_input("original task"),
            objective_pin_message("latest"),
            msg(Role::System, &prior_row),
            user_input("gamma constraint"),
        ];
        for i in 0..16 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let folded = compact_messages(&msgs, 6, 0, Some("brief"), Some("latest"));
        let carry: Vec<String> = folded
            .iter()
            .filter(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .map(|m| m.text_content())
            .collect();
        assert_eq!(carry.len(), 1, "one carry row: {carry:?}");
        for expected in ["alpha constraint", "beta constraint", "gamma constraint"] {
            assert!(
                carry[0].contains(expected),
                "the fold lost {expected:?}: {carry:?}"
            );
        }
    }

    #[test]
    fn identical_user_text_from_distinct_messages_is_not_collapsed() {
        // The same words sent several times are several user messages. Text
        // alone cannot tell them apart, so the carry row keeps one bullet per
        // occurrence instead of deduplicating by content.
        let mut msgs = vec![
            user_input("task"),
            user_input("继续"),
            msg(Role::Assistant, "step a"),
            user_input("继续"),
        ];
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let folded = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let carry: Vec<String> = folded
            .iter()
            .filter(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .map(|m| m.text_content())
            .collect();
        assert_eq!(carry.len(), 1, "one carry row: {carry:?}");
        assert_eq!(
            carry[0].matches("- 继续").count(),
            2,
            "two distinct messages with the same text became one: {carry:?}"
        );
    }

    #[test]
    fn identical_text_in_head_tail_and_carry_keeps_one_occurrence_per_message() {
        // One "继续" is elided (middle), one stays visible in the tail. The
        // carry row must add the missing occurrence exactly once: text is not
        // a message identity, and a visible duplicate must not cancel it.
        let msgs = vec![
            user_input("task"),
            msg(Role::Assistant, "step a"),
            user_input("继续"),
            msg(Role::Assistant, "step b"),
            msg(Role::Assistant, "step c"),
            user_input("继续"),
        ];
        let folded = compact_messages(&msgs, 2, 0, Some("brief"), None);
        let carry: Vec<String> = folded
            .iter()
            .filter(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .map(|m| m.text_content())
            .collect();
        assert_eq!(carry.len(), 1, "one carry row: {carry:?}");
        assert_eq!(
            carry[0].matches("- 继续").count(),
            1,
            "the elided occurrence must be carried once: {carry:?}"
        );
        assert_eq!(
            folded
                .iter()
                .filter(|m| m.text_content().trim() == "继续")
                .count(),
            1,
            "the visible tail occurrence stays where it was"
        );
        assert_eq!(
            folded
                .iter()
                .map(|m| m.text_content().matches("继续").count())
                .sum::<usize>(),
            2,
            "the two original occurrences stay two in the folded context"
        );
    }

    #[test]
    fn carried_user_messages_are_bounded_and_drop_the_oldest() {
        let mut msgs = vec![user_input("task")];
        for i in 0..8 {
            msgs.push(user_input(&format!("marker-{i} {}", "x".repeat(680))));
        }
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let folded = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .expect("carry row");
        let text = carry.text_content();
        assert!(
            !text.contains("marker-0"),
            "the capacity bound must evict the oldest first"
        );
        assert!(
            text.contains("marker-7"),
            "the newest carried message must survive the bound"
        );
        // The bound applies to the carried text, not to the fixed preamble.
        let bullets: usize = text
            .lines()
            .filter(|line| line.starts_with("- marker-"))
            .map(|line| line.len() + 1)
            .sum();
        assert!(
            bullets <= MAX_CARRIED_USER_CHARS,
            "carry row grew past its bound"
        );
    }

    #[test]
    fn carried_text_keeps_unicode_and_collapses_multiline_markdown() {
        let mut msgs = vec![
            user_input("task"),
            user_input("第一行\n\n- **不要** 改代码\n第三行 emoji 🚀"),
        ];
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let folded = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let text = folded
            .iter()
            .find(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .expect("carry row")
            .text_content();
        assert!(
            text.contains("- 第一行 - **不要** 改代码 第三行 emoji 🚀"),
            "multiline unicode text was not carried as one bullet: {text}"
        );
    }

    #[test]
    fn a_background_task_result_is_not_a_task_anchor_or_user_intent() {
        let background = Message {
            origin: Some(TranscriptOrigin::BackgroundTaskResults {
                task_ids: vec!["bg".into()],
            }),
            role: Role::User,
            content: vec![ContentPart::Text {
                text: "Background task terminal result: not user intent".into(),
            }],
            route: None,
        };
        let mut msgs = vec![
            msg(Role::System, "sys"),
            background,
            user_input("original task"),
        ];
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let (head_end, _) = compaction_span(&msgs, 3, 0).expect("a foldable middle");
        assert_eq!(
            head_end, 3,
            "the task anchor must be the user message, not the background result"
        );
        let folded = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let carry: Vec<String> = folded
            .iter()
            .filter(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .map(|m| m.text_content())
            .collect();
        assert!(
            carry.iter().all(|row| !row.contains("not user intent")),
            "a background result was carried as user intent: {carry:?}"
        );
    }

    #[test]
    fn token_cap_disabled_keeps_last_n_by_count() {
        // keep_recent_tokens = 0 → pure message-count behavior (engine path).
        let mut msgs = vec![msg(Role::User, "task")];
        for i in 0..20 {
            msgs.push(msg(Role::Assistant, &format!("m{i}")));
        }
        let (head_end, tail_start) = compaction_span(&msgs, 12, 0).unwrap();
        assert_eq!(head_end, 1);
        assert_eq!(
            tail_start,
            msgs.len() - 12,
            "tail should be exactly last 12"
        );
    }

    #[test]
    fn oversized_recent_output_is_dropped_from_the_retained_tail() {
        // A single huge tool output inside the last `keep_recent` messages must
        // be folded into the summarized middle, not kept verbatim — otherwise the
        // fold stays over the window and compaction achieves nothing.
        const BUDGET: u64 = 8_000;
        let mut msgs = vec![msg(Role::User, "task")];
        for i in 0..20 {
            msgs.push(msg(Role::Assistant, &format!("small {i}")));
        }
        // ~ (BUDGET * 8) / 4 tokens ≫ BUDGET, sitting inside the last 12 messages.
        msgs.push(msg(Role::Assistant, &"x".repeat(BUDGET as usize * 8)));
        for i in 0..3 {
            msgs.push(msg(Role::Assistant, &format!("tail {i}")));
        }

        // Without the cap the last 12 include the giant and blow the budget…
        let (_, uncapped) = compaction_span(&msgs, 12, 0).unwrap();
        assert!(
            estimate_tokens(&msgs[uncapped..]) > BUDGET,
            "precondition: uncapped tail should exceed the budget"
        );

        // …with the cap the retained tail fits, and the giant sits before it.
        let (_, tail_start) = compaction_span(&msgs, 12, BUDGET).unwrap();
        assert!(
            estimate_tokens(&msgs[tail_start..]) <= BUDGET,
            "retained tail still exceeds budget: {}",
            estimate_tokens(&msgs[tail_start..])
        );
    }

    #[test]
    fn token_cap_always_keeps_the_newest_message() {
        // Even a single message larger than the budget must be retained — it is
        // usually what just overflowed and the model needs it.
        let msgs = vec![
            msg(Role::User, "task"),
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, &"x".repeat(100_000)),
        ];
        let span = compaction_span(&msgs, 12, 1_000);
        // Nothing meaningful to fold (middle < 2) → None, and we never panic
        // trying to walk past the last message.
        assert!(span.is_none() || span.unwrap().1 == msgs.len() - 1);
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

    #[test]
    fn fold_breadcrumb_carries_the_detection_marker() {
        // The breadcrumb compact_messages writes must contain the exact marker
        // summary_prompt_for keys off, or repeated folds silently lose the
        // incremental-update path.
        let mut msgs = vec![msg(Role::System, "sys"), msg(Role::User, "task")];
        for i in 0..10 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let out = compact_messages(&msgs, 4, 0, Some("a briefing"), None);
        assert!(
            out.iter()
                .any(|m| m.text_content().contains(COMPACTION_BREADCRUMB_MARKER)),
            "fold breadcrumb no longer contains the detection marker"
        );
    }

    /// A fold deletes the rows that recorded delivery. Their task identities
    /// have to move onto the breadcrumb, or the next admission injects the
    /// same terminal facts again.
    #[test]
    fn a_fold_keeps_background_facts_already_delivered_in_the_elided_span() {
        let mut msgs = vec![
            msg(Role::User, "task"),
            Message {
                origin: Some(TranscriptOrigin::BackgroundTaskResults {
                    task_ids: vec!["bg-stable-1".into()],
                }),
                role: Role::User,
                content: vec![ContentPart::Text {
                    text: "Background task terminal result: first".into(),
                }],
                route: None,
            },
            Message {
                origin: Some(TranscriptOrigin::CompactionSummary {
                    delivered_background_tasks: vec!["bg-stable-2".into()],
                }),
                role: Role::User,
                content: vec![ContentPart::Text {
                    text: format!("{COMPACTION_BREADCRUMB_MARKER} earlier fold"),
                }],
                route: None,
            },
        ];
        for i in 0..8 {
            msgs.push(msg(Role::Assistant, &format!("step {i}")));
        }
        let out = compact_messages(&msgs, 2, 0, Some("brief"), None);
        let breadcrumb = out
            .iter()
            .find(|message| {
                matches!(
                    message.origin,
                    Some(TranscriptOrigin::CompactionSummary { .. })
                ) && message
                    .text_content()
                    .contains(COMPACTION_BREADCRUMB_MARKER)
            })
            .expect("the fold leaves a breadcrumb");
        let Some(TranscriptOrigin::CompactionSummary {
            delivered_background_tasks,
        }) = &breadcrumb.origin
        else {
            panic!("breadcrumb lost its origin");
        };
        assert_eq!(
            delivered_background_tasks,
            &vec!["bg-stable-1".to_string(), "bg-stable-2".to_string()]
        );
    }

    fn image_message(text: &str) -> Message {
        image_message_with(text, "abc")
    }

    fn image_message_with(text: &str, data: &str) -> Message {
        Message {
            origin: Some(TranscriptOrigin::UserInput),
            role: Role::User,
            content: vec![
                ContentPart::Text {
                    text: text.to_string(),
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: data.to_string(),
                    },
                },
            ],
            route: None,
        }
    }

    /// A fold that elides a picture keeps its message identity in the active
    /// context. The bytes stay in the durable transcript; the carry row is a
    /// reference, never a claim that the model can still see the picture.
    #[test]
    fn a_fold_keeps_the_identity_of_pictures_it_elides() {
        let msgs = vec![
            msg(Role::System, "sys"),
            user_input("original task"),
            image_message("look at this layout"),
            msg(Role::Assistant, "ok"),
            msg(Role::Assistant, "final"),
        ];
        let out = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = out
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the fold leaves a carry row");
        let text = carry.text_content();
        assert!(text.contains(CARRIED_IMAGES_MARKER), "{text}");
        assert!(text.contains("look at this layout"), "{text}");
        assert!(
            !out.iter().any(|message| message
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::Image { .. }))),
            "the folded picture itself is not replayed"
        );
    }

    /// One pixel of real PNG bytes. A ref is derived from the stored content,
    /// so the fixture must be decodable; arbitrary strings are not identities.
    const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    fn content_ref_of(data_b64: &str) -> String {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data_b64)
            .expect("the fixture is base64");
        format!("{:x}", Sha256::digest(&bytes))
    }

    /// A folded picture's carry entry names the durable content it can be
    /// reopened by. The number is a human label; the ref is the identity.
    #[test]
    fn a_folded_picture_carries_its_content_ref() {
        let msgs = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            image_message_with("layout reference", PNG_1X1),
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the fold leaves a carry row")
            .text_content();
        let reference = content_ref_of(PNG_1X1);
        assert!(
            carry.contains(&format!("[picture 1 · ref {reference}]")),
            "the carry entry must be reopenable by its content ref: {carry}"
        );
    }

    /// Several pictures in one message keep their order, so a ref cannot be
    /// matched to the wrong picture when the model asks for one.
    #[test]
    fn several_folded_pictures_carry_ordered_refs() {
        let second = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8\
+z8AAwAB/ALnH0uAAAAAAElFTkSuQmCC";
        let mut pictures = image_message_with("two views", PNG_1X1);
        pictures.content.push(ContentPart::Image {
            source: leveler_model::ImageSource::Base64 {
                media_type: "image/png".into(),
                data: second.to_string(),
            },
        });
        let msgs = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            pictures,
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the fold leaves a carry row")
            .text_content();
        let first = content_ref_of(PNG_1X1);
        let second = content_ref_of(second);
        assert!(
            carry.contains(&format!("[pictures 1-2 · refs {first} {second}]")),
            "the refs follow the message's picture order: {carry}"
        );
    }

    /// The ref survives a later fold: the prior carry row is the only copy of
    /// the elided picture, and dropping its ref would make it unrecoverable.
    #[test]
    fn a_content_ref_survives_a_second_fold() {
        let first = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            image_message_with("layout reference", PNG_1X1),
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&first, 1, 0, Some("brief"), None);
        let twice = compact_messages(&folded, 1, 0, Some("brief"), None);
        let carry = twice
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the second fold leaves a carry row")
            .text_content();
        assert!(
            carry.contains(&format!("[picture 1 · ref {}]", content_ref_of(PNG_1X1))),
            "the ref is carried, not re-derived from a lost message: {carry}"
        );
    }

    /// A part the harness cannot decode is still counted honestly, but no ref
    /// is invented for content nobody can reopen.
    #[test]
    fn an_unreadable_picture_gets_no_invented_ref() {
        let msgs = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            image_message_with("broken picture", "not-base64!"),
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the fold leaves a carry row")
            .text_content();
        assert!(carry.contains("[picture 1]"), "{carry}");
        assert!(!carry.contains("ref "), "no ref may be invented: {carry}");
    }

    /// A picture the fold retains is still visual evidence; it must not be
    /// listed as if it had been elided.
    #[test]
    fn a_retained_picture_is_not_reported_as_folded() {
        let msgs = vec![
            msg(Role::System, "sys"),
            image_message("original task"),
            msg(Role::Assistant, "ok"),
            msg(Role::Assistant, "more"),
            msg(Role::Assistant, "final"),
        ];
        let out = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = out.iter().find(|message| {
            message
                .text_content()
                .starts_with(CARRIED_USER_MESSAGES_MARKER)
        });
        assert!(
            carry.is_none_or(|message| !message.text_content().contains(CARRIED_IMAGES_MARKER)),
            "a retained picture must not be listed as folded"
        );
        assert!(out.iter().any(|message| {
            message
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::Image { .. }))
        }));
    }

    /// Text is not identity: two folded messages that say the same thing but
    /// carry different pictures stay two traceable entries across successive
    /// folds. Each fold used to restart picture numbering, so the later entry
    /// collided with the earlier one and vanished from the carry row.
    #[test]
    fn identical_text_pictures_keep_distinct_identities_across_folds() {
        let first = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            image_message_with("same words", "first-image"),
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&first, 1, 0, Some("brief"), None);
        let first_carry = folded
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the first fold leaves a carry row");
        assert!(first_carry.text_content().contains("[picture 1]"));

        let mut second = folded.clone();
        second.insert(
            second.len() - 1,
            image_message_with("same words", "second-image"),
        );
        let twice = compact_messages(&second, 1, 0, Some("brief"), None);
        let carry = twice
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the second fold leaves a carry row")
            .text_content();
        assert!(
            carry.contains("[picture 1]"),
            "the older picture identity is carried: {carry}"
        );
        assert!(
            carry.contains("[picture 2]"),
            "the newer picture gets a distinct identity: {carry}"
        );
        assert_eq!(
            carry.matches("- same words").count(),
            2,
            "two messages with the same words stay two user entries: {carry}"
        );
        assert_eq!(
            carry.matches("· message: same words").count(),
            2,
            "two messages with the same words stay two picture entries: {carry}"
        );
    }

    /// Image-only messages have no text to key identity on. Their numbers
    /// must continue across folds too, or the second picture-only message is
    /// deduplicated against the first and disappears from the carry row.
    #[test]
    fn image_only_messages_keep_distinct_identities_across_folds() {
        let first = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            image_message_with("", "first-image"),
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&first, 1, 0, Some("brief"), None);
        assert!(
            folded
                .iter()
                .any(|message| message.text_content().contains("(image-only message 1)")),
            "the first image-only identity is carried"
        );

        let mut second = folded.clone();
        second.insert(second.len() - 1, image_message_with("", "second-image"));
        let twice = compact_messages(&second, 1, 0, Some("brief"), None);
        let carry = twice
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the second fold leaves a carry row")
            .text_content();
        assert!(
            carry.contains("(image-only message 1)") && carry.contains("(image-only message 2)"),
            "both image-only identities survive: {carry}"
        );
    }

    /// A message's pictures are one ordered set. The carry row must say how
    /// many pictures the message had, not label three images as one.
    #[test]
    fn a_folded_message_reports_the_number_of_pictures_it_carried() {
        let pictures = Message {
            origin: Some(TranscriptOrigin::UserInput),
            role: Role::User,
            content: vec![
                ContentPart::Text {
                    text: "three views".to_string(),
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "one".into(),
                    },
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "two".into(),
                    },
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "three".into(),
                    },
                },
            ],
            route: None,
        };
        let msgs = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            pictures,
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the fold leaves a carry row")
            .text_content();
        assert!(
            carry.contains("[pictures 1-3]"),
            "the identity states the ordered set, not a single picture: {carry}"
        );
    }

    /// A clarification answer's words live in a tool result, not a Text part.
    /// Its picture identity must still name the answer, or a folded question
    /// becomes an anonymous "(image-only message)".
    #[test]
    fn a_folded_answer_picture_keeps_the_answer_text() {
        let answer = Message {
            role: Role::Tool,
            content: vec![
                ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: leveler_core::ToolCallId::new("call-1"),
                        content: "use this layout".to_string(),
                        is_error: false,
                    },
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "answer-image".into(),
                    },
                },
            ],
            origin: None,
            route: None,
        };
        let msgs = vec![
            msg(Role::System, "sys"),
            user_input("task"),
            answer,
            msg(Role::Assistant, "a"),
            msg(Role::Assistant, "b"),
        ];
        let folded = compact_messages(&msgs, 1, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .expect("the fold leaves a carry row")
            .text_content();
        assert!(
            carry.contains("use this layout") && carry.contains("[picture 1]"),
            "the answer text and its picture stay one identity: {carry}"
        );
    }

    /// The summarization call does not pay for the same picture bytes a
    /// second time; the marker keeps the message's identity.
    #[test]
    fn the_briefing_request_replaces_pictures_with_a_reference() {
        let input = vec![image_message("look at this")];
        let redacted = super::briefing_input(&input);
        assert!(
            !redacted[0]
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::Image { .. }))
        );
        assert!(redacted[0].text_content().contains("image omitted"));
        // The source transcript is untouched.
        assert!(
            input[0]
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::Image { .. }))
        );
    }
    /// The picture list is a bounded window of the MOST RECENT references, not
    /// the first twelve the session ever saw. Keeping the oldest would pin the
    /// earliest pictures in every later fold and never exercise recovery of an
    /// elided middle reference.
    #[test]
    fn the_picture_carry_keeps_the_most_recent_references() {
        let mut msgs = vec![msg(Role::System, "sys"), user_input("start")];
        for i in 0..14 {
            msgs.push(image_message_with(&format!("ref-{i:02}"), "same-bytes"));
            msgs.push(msg(Role::Assistant, &format!("ack {i}")));
        }
        for i in 0..12 {
            msgs.push(msg(Role::Assistant, &format!("padding {i}")));
        }
        let folded = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .expect("carry row")
            .text_content();
        assert!(
            !carry.contains("[picture 1]") && !carry.contains("[picture 2]"),
            "the oldest pictures must leave the bounded carry: {carry}"
        );
        assert!(
            carry.contains("[picture 14]"),
            "the newest picture must survive the bound: {carry}"
        );
        assert!(
            carry.contains("older picture message"),
            "the shortened list says how much it omitted: {carry}"
        );
    }
}

#[cfg(test)]
mod fold_requirement_tests {
    use super::FoldRequirement;

    /// The boundary between soft and hard is the CAPACITY, and it is inclusive:
    /// a request that exactly fits may still be sent unfolded.
    #[test]
    fn the_capacity_boundary_is_inclusive() {
        assert_eq!(
            FoldRequirement::classify(1_000, 500, Some(1_000)),
            FoldRequirement::Soft
        );
        assert_eq!(
            FoldRequirement::classify(1_001, 500, Some(1_000)),
            FoldRequirement::HardRequired
        );
    }

    /// Under the quality boundary nothing happens; over it the fold is a
    /// quality choice.
    #[test]
    fn the_quality_boundary_separates_none_from_soft() {
        assert_eq!(
            FoldRequirement::classify(500, 500, Some(10_000)),
            FoldRequirement::None
        );
        assert_eq!(
            FoldRequirement::classify(501, 500, Some(10_000)),
            FoldRequirement::Soft
        );
    }

    /// With no declared window there is no capacity to exceed: every fold is a
    /// quality choice and none is mandatory.
    #[test]
    fn an_unknown_capacity_never_requires_a_fold() {
        assert_eq!(
            FoldRequirement::classify(u64::MAX - 1, 500, None),
            FoldRequirement::Soft
        );
    }
}

#[cfg(test)]
mod retention_tail_budget_tests {
    use super::{COMPACTION_SUMMARY_BUDGET_TOKENS, retention_tail_budget};

    fn post_fold(threshold: u64, base: u64, summary: u64, tail: u64) -> u64 {
        let _ = threshold;
        base + summary + tail
    }

    /// A. The RC3 small-context profile: window 131072, reliable_context 24000,
    /// output reservation larger than the window (so `hard_capacity` is None),
    /// and a large fixed/non-foldable projected cost. The tail must shrink well
    /// below the old `threshold / 2`, and a post-fold request must land clearly
    /// below the threshold so the next rounds can make progress.
    #[test]
    fn small_context_with_large_fixed_cost_leaves_low_water_headroom() {
        let threshold = 24_000;
        let base = 16_000; // control + tools + task anchor, from the projection
        let tail = retention_tail_budget(threshold, base, COMPACTION_SUMMARY_BUDGET_TOKENS)
            .expect("a fold can relieve pressure here");

        assert!(
            tail < threshold / 2,
            "tail {tail} must beat the old half-threshold"
        );
        let after = post_fold(threshold, base, COMPACTION_SUMMARY_BUDGET_TOKENS, tail);
        assert!(
            after < threshold,
            "post-fold {after} must be below the {threshold} threshold"
        );
        // Enough room that a full round of growth cannot immediately re-cross.
        assert!(
            threshold - after >= (threshold - base) / 4,
            "headroom too small: {after}"
        );
    }

    /// B. Fixed cost dominates: the tail shrinks automatically instead of
    /// holding the old `pressure_threshold / 2`.
    #[test]
    fn a_fixed_cost_heavy_request_shrinks_the_tail() {
        let threshold = 24_000;
        let light = retention_tail_budget(threshold, 8_000, COMPACTION_SUMMARY_BUDGET_TOKENS)
            .expect("relief");
        let heavy = retention_tail_budget(threshold, 20_000, COMPACTION_SUMMARY_BUDGET_TOKENS)
            .expect("still relievable");
        assert!(
            heavy < light,
            "heavier fixed cost must keep less tail: {heavy} vs {light}"
        );
        // The old sizing was a flat threshold/2 regardless of fixed cost.
        assert!(heavy < threshold / 2);
    }

    /// C. No relief: the non-foldable base alone meets or exceeds the threshold.
    /// A soft fold must not loop — the caller gets `None` and reports it.
    #[test]
    fn a_base_at_or_above_the_threshold_has_no_relief() {
        assert_eq!(
            retention_tail_budget(24_000, 24_000, COMPACTION_SUMMARY_BUDGET_TOKENS),
            None
        );
        assert_eq!(
            retention_tail_budget(24_000, 30_000, COMPACTION_SUMMARY_BUDGET_TOKENS),
            None
        );
        // A summary budget larger than the target yields an empty tail, not a
        // refusal: folding everything foldable is still relief.
        assert_eq!(
            retention_tail_budget(24_000, 20_000, 5_000),
            Some(0),
            "an empty tail is relief; only a base at/over the threshold is none"
        );
    }

    /// D. A normal 1M-context profile keeps a large tail and does not fold
    /// earlier than the old policy: the low-water target tracks the dynamic
    /// capacity, not the raw threshold.
    #[test]
    fn a_large_context_model_keeps_a_large_tail() {
        let threshold = 655_360; // deepseek-flash: min(reliable_context, window - output)
        let tail = retention_tail_budget(threshold, 16_000, COMPACTION_SUMMARY_BUDGET_TOKENS)
            .expect("relief");
        assert!(
            tail > threshold / 4,
            "a big window must keep a big tail: {tail}"
        );
        assert!(
            tail <= threshold / 2,
            "but not more than the old half-threshold: {tail}"
        );
    }
}

#[cfg(test)]
mod long_message_projection_tests {
    use super::*;
    use leveler_model::{ContentPart, Message, Role, TranscriptOrigin};

    fn user_input(text: &str) -> Message {
        Message {
            origin: Some(TranscriptOrigin::UserInput),
            role: Role::User,
            content: vec![ContentPart::Text {
                text: text.to_string(),
            }],
            route: None,
        }
    }

    fn assistant(text: &str) -> Message {
        Message::text(Role::Assistant, text)
    }

    /// An elided user message larger than the carry budget must not vanish
    /// silently. A bounded excerpt keeps its beginning and end (where stated
    /// constraints usually live) and says the full message stayed in the
    /// durable transcript.
    #[test]
    fn an_oversized_elided_user_message_is_carried_as_a_bounded_excerpt() {
        let huge = format!(
            "CONSTRAINT_HEAD_MARKER {} CONSTRAINT_TAIL_MARKER",
            "x".repeat(20_000)
        );
        let mut msgs = vec![user_input("task"), user_input(&huge)];
        for i in 0..12 {
            msgs.push(assistant(&format!("step {i}")));
        }
        let folded = compact_messages(&msgs, 3, 0, Some("brief"), None);
        let carry = folded
            .iter()
            .find(|m| m.text_content().starts_with(CARRIED_USER_MESSAGES_MARKER))
            .expect("carry row");
        let text = carry.text_content();
        assert!(
            text.contains("CONSTRAINT_HEAD_MARKER"),
            "the elided long message vanished entirely: {text}"
        );
        assert!(
            text.contains("CONSTRAINT_TAIL_MARKER"),
            "the end of the elided long message vanished: {text}"
        );
        assert!(
            text.contains("durable transcript"),
            "the excerpt must say where the full message remains: {text}"
        );
        let bullet_bytes: usize = text
            .lines()
            .filter(|line| line.starts_with("- "))
            .map(|line| line.len() + 1)
            .sum();
        assert!(
            bullet_bytes <= MAX_CARRIED_USER_CHARS,
            "the carry row exceeded its bound: {bullet_bytes}"
        );
    }

    /// When the active objective text is already retained verbatim as a real
    /// user message (the usual Chat case), the fold must not add a second
    /// copy as a host pin. An objective whose original message was elided is
    /// still pinned.
    #[test]
    fn a_fold_does_not_duplicate_a_retained_objective_as_a_host_pin() {
        let mut msgs = vec![user_input("task")];
        for i in 0..8 {
            msgs.push(assistant(&format!("step {i}")));
        }
        msgs.push(user_input("current ask"));
        let folded = compact_messages(&msgs, 4, 0, Some("brief"), Some("current ask"));
        assert!(
            !folded
                .iter()
                .any(|m| m.text_content().contains(ACTIVE_OBJECTIVE_MARKER)),
            "the retained user message already carries the objective"
        );
        assert_eq!(
            folded
                .iter()
                .filter(|m| m.text_content() == "current ask")
                .count(),
            1
        );

        // The same objective was elided in the old history: the pin must stay.
        let mut old = vec![user_input("task")];
        for i in 0..6 {
            old.push(assistant(&format!("step {i}")));
        }
        old.push(user_input("older objective"));
        for i in 6..9 {
            old.push(assistant(&format!("step {i}")));
        }
        old.push(user_input("current ask"));
        let folded_old = compact_messages(&old, 4, 0, Some("brief"), Some("older objective"));
        assert!(
            folded_old
                .iter()
                .any(|m| m.text_content().contains(ACTIVE_OBJECTIVE_MARKER)),
            "an elided objective needs the host pin"
        );
    }

    /// The task anchor is kept verbatim, so the briefing does not need to
    /// summarize it again; only the foldable middle is handed to the summarizer.
    #[test]
    fn the_briefing_input_covers_only_the_elided_middle() {
        let mut msgs = vec![
            Message::text(Role::System, "system prefix"),
            user_input("TASK_ANCHOR_MUST_STAY_VERBATIM"),
            assistant("ELIDED_MIDDLE_MARKER: inspected src/lib.rs"),
        ];
        for i in 0..6 {
            msgs.push(assistant(&format!("tail {i}")));
        }
        msgs.push(assistant("TAIL_MARKER: latest work"));
        let (head_end, tail_start) = compaction_span(&msgs, 4, 0).expect("foldable middle");
        let briefing = briefing_messages(&msgs, 4, 0).expect("briefing messages");
        let serialized = briefing
            .iter()
            .map(Message::text_content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !serialized.contains("TASK_ANCHOR_MUST_STAY_VERBATIM"),
            "the retained task anchor was summarized a second time: {serialized}"
        );
        assert!(serialized.contains("ELIDED_MIDDLE_MARKER"));
        assert!(!serialized.contains("TAIL_MARKER"));
        assert_eq!(head_end, 2);
        assert_eq!(tail_start, msgs.len() - 4);
    }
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

// ============================================================================
// R3: headroom contract, Level 0 recoverable shrink, typed full replace
// ============================================================================

/// Minimum number of typical tool batches the post-compaction request must be
/// able to absorb before the next fold. Two batches plus one normal model
/// output are the working-headroom floor; the replay also reports coverage of
/// three batches.
pub const MIN_CONTINUABLE_TOOL_ROUNDS: u64 = 2;
/// Safety factor applied to the working-headroom estimate (5/4 = 1.25).
pub const HEADROOM_SAFETY_NUMERATOR: u64 = 5;
pub const HEADROOM_SAFETY_DENOMINATOR: u64 = 4;
/// Reserve kept below the context window for the full-replace summary prompt
/// and its output (grok-build's 32,768-token summary reserve, shared here).
pub const FOLD_FULL_REPLACE_RESERVE_TOKENS: u64 = 32_768;

/// Structured post-compaction working-headroom assessment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionHeadroom {
    pub pressure_threshold_tokens: u64,
    pub hard_capacity_tokens: Option<u64>,
    pub non_foldable_tokens: u64,
    pub dynamic_budget_tokens: u64,
    pub typical_tool_batch_tokens: u64,
    pub typical_output_tokens: u64,
    pub min_continuable_rounds: u64,
    pub raw_required_tokens: u64,
    pub required_working_headroom_tokens: u64,
    pub post_tokens: u64,
    pub post_headroom_tokens: u64,
    pub satisfied: bool,
    pub hard_capacity_ok: bool,
    pub covered_tool_batches: u64,
}

fn headroom_percentile(values: &[u64], num: u64, den: u64) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let index = ((sorted.len() as u64 * num).div_ceil(den).max(1) as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    Some(sorted[index])
}

fn tool_result_batch_samples(messages: &[Message]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let opens_batch = messages[index].role == Role::Assistant
            && messages[index]
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall { .. }));
        if opens_batch {
            let mut next = index + 1;
            let mut tokens = 0u64;
            while next < messages.len() && messages[next].role == Role::Tool {
                tokens += leveler_model::estimate_message(&messages[next]);
                next += 1;
            }
            if tokens > 0 {
                out.push(tokens);
            }
            index = next;
        } else {
            index += 1;
        }
    }
    out
}

fn assistant_output_samples(messages: &[Message]) -> Vec<u64> {
    messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .filter_map(|message| {
            let mut total = 0u64;
            for part in &message.content {
                match part {
                    ContentPart::Text { text } | ContentPart::Reasoning { text } => {
                        total += leveler_model::estimate_text(text);
                    }
                    ContentPart::SignedReasoning { text, .. } => {
                        total += leveler_model::estimate_text(text);
                    }
                    _ => {}
                }
            }
            (total > 0).then_some(total)
        })
        .collect()
}

/// Derive the required working headroom from the transcript's observed tool
/// result batch distribution and assistant output sizes. No fixed token
/// constant is tied to a model: every quantity is a fraction of the resolved
/// foldable budget or a percentile of the live transcript.
pub fn working_headroom_requirement(
    messages: &[Message],
    non_foldable_tokens: u64,
    pressure_threshold_tokens: u64,
    hard_capacity_tokens: Option<u64>,
    effective_output_budget_tokens: u64,
) -> CompactionHeadroom {
    let dynamic = pressure_threshold_tokens.saturating_sub(non_foldable_tokens);
    let typical_batch =
        headroom_percentile(&tool_result_batch_samples(messages), 3, 4).unwrap_or(dynamic / 6);
    let typical_output = headroom_percentile(&assistant_output_samples(messages), 1, 2)
        .unwrap_or(dynamic / 16)
        .min(effective_output_budget_tokens.max(1));
    let raw_required = if dynamic == 0 {
        0
    } else {
        MIN_CONTINUABLE_TOOL_ROUNDS
            .saturating_mul(typical_batch)
            .saturating_add(typical_output)
            .saturating_mul(HEADROOM_SAFETY_NUMERATOR)
            .div_ceil(HEADROOM_SAFETY_DENOMINATOR)
    };
    let required = raw_required.min(dynamic / 2);
    CompactionHeadroom {
        pressure_threshold_tokens,
        hard_capacity_tokens,
        non_foldable_tokens,
        dynamic_budget_tokens: dynamic,
        typical_tool_batch_tokens: typical_batch,
        typical_output_tokens: typical_output,
        min_continuable_rounds: MIN_CONTINUABLE_TOOL_ROUNDS,
        raw_required_tokens: raw_required,
        required_working_headroom_tokens: required,
        post_tokens: 0,
        post_headroom_tokens: 0,
        satisfied: false,
        hard_capacity_ok: true,
        covered_tool_batches: 0,
    }
}

impl CompactionHeadroom {
    /// Assess a concrete post-fold projected request against this requirement.
    pub fn evaluate(mut self, post_tokens: u64) -> Self {
        let threshold = self.pressure_threshold_tokens;
        self.post_tokens = post_tokens;
        self.post_headroom_tokens = threshold.saturating_sub(post_tokens);
        self.satisfied = self.dynamic_budget_tokens > 0
            && post_tokens <= threshold
            && self.post_headroom_tokens >= self.required_working_headroom_tokens;
        self.hard_capacity_ok = self
            .hard_capacity_tokens
            .is_none_or(|capacity| post_tokens <= capacity);
        self.covered_tool_batches = if self.typical_tool_batch_tokens == 0 {
            0
        } else {
            self.post_headroom_tokens / self.typical_tool_batch_tokens
        };
        self
    }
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
    let before = estimate_tokens(&messages[start_index..]);
    let mut shrunk = 0u32;
    loop {
        if estimate_tokens(&messages[start_index..]) <= target_tail_tokens {
            break;
        }
        let mut changed = false;
        'scan: for message in messages[start_index..].iter_mut() {
            for part_index in 0..message.content.len() {
                let (call_id, content) = match &message.content[part_index] {
                    ContentPart::ToolResult { result } => {
                        (result.call_id.as_str().to_string(), result.content.clone())
                    }
                    _ => continue,
                };
                let replacement = if let Some(reference) =
                    leveler_model::tool_output::reference_only(&content)
                {
                    Some(reference)
                } else if let Some(path) = call_paths.get(&call_id) {
                    observations.iter().rev().find_map(|observation| {
                        if !observation_matches_argument(&observation.path, path) {
                            return None;
                        }
                        if file_state.observation_status(observation)
                            != crate::guard::FileObservationStatus::Unchanged
                        {
                            return None;
                        }
                        if read_result_lines(&content).is_empty() {
                            return None;
                        }
                        let preview = read_preview_text(&content).unwrap_or_else(|| "L1 …".into());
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
                } else {
                    None
                };
                let Some(replacement) = replacement else {
                    continue;
                };
                if replacement.len() >= content.len() {
                    continue;
                }
                if let ContentPart::ToolResult { result } = &mut message.content[part_index] {
                    result.content = replacement;
                }
                shrunk += 1;
                changed = true;
                break 'scan;
            }
        }
        if !changed {
            break;
        }
    }
    let after = estimate_tokens(&messages[start_index..]);
    (shrunk, before.saturating_sub(after))
}

/// A complete assistant tool-call exchange unit: `(start, end_exclusive,
/// estimated_tokens)`. Only units whose calls all have matching results (and
/// all results belong to the assistant's calls) are reported.
pub fn complete_exchange_units(messages: &[Message]) -> Vec<(usize, usize, u64)> {
    let mut units = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let calls: Vec<String> = if messages[index].role == Role::Assistant {
            messages[index]
                .content
                .iter()
                .filter_map(|part| match part {
                    ContentPart::ToolCall { call } => Some(call.id.as_str().to_string()),
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        if !calls.is_empty() {
            let mut end = index + 1;
            while end < messages.len() && messages[end].role == Role::Tool {
                end += 1;
            }
            let mut results: Vec<String> = Vec::new();
            let mut unmatched = false;
            for message in &messages[index + 1..end] {
                for part in &message.content {
                    match part {
                        ContentPart::ToolResult { result } => {
                            let id = result.call_id.as_str().to_string();
                            if !calls.contains(&id) {
                                unmatched = true;
                            }
                            results.push(id);
                        }
                        _ => unmatched = true,
                    }
                }
            }
            let complete = !unmatched
                && calls.len() == results.len()
                && calls.iter().all(|call| results.contains(call));
            if complete {
                units.push((index, end, estimate_tokens(&messages[index..end])));
                index = end;
                continue;
            }
        }
        index += 1;
    }
    units
}

/// The newest complete assistant+tool exchange unit, when the transcript ends
/// with one (no trailing user/assistant text after it).
pub fn latest_complete_exchange(messages: &[Message]) -> Option<(usize, usize)> {
    complete_exchange_units(messages)
        .last()
        .copied()
        .map(|(start, end, _)| (start, end))
        .filter(|(_, end)| *end == messages.len())
}

/// A fold control row the summarizer/typed builder must not treat as ordinary
/// conversation (deterministic facts/working-set/carried rows, prior summary).
fn is_fold_control_row(message: &Message) -> bool {
    let text = message.text_content();
    matches!(
        message.origin,
        Some(TranscriptOrigin::CompactionSummary { .. })
    ) || text.contains("## Retained execution facts")
        || text.starts_with(WORKING_SET_REFERENCES_MARKER)
        || text.starts_with(CARRIED_USER_MESSAGES_MARKER)
        || text.starts_with(CARRIED_IMAGES_MARKER)
}

/// Conversation rows for the Level 3 whole-conversation summary, with fold
/// control rows removed and image identities redacted; reasoning and tool
/// results are kept verbatim (bounded by fit_briefing_to_budget in the caller).
pub fn full_replace_summary_input(messages: &[Message]) -> Vec<Message> {
    let conversation: Vec<Message> = messages
        .iter()
        .filter(|message| !is_fold_control_row(message))
        .cloned()
        .collect();
    briefing_input(&conversation)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BriefingDensity {
    Text,
    Tool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClippableKind {
    Text,
    Reasoning,
    ToolResult,
}

/// Fixed, visible marker placed into briefing content the budget had to clip.
/// The summarizer therefore always learns that its input is partial; a silently
/// shortened transcript would make it claim facts it never saw.
const BRIEFING_LOSS_MARKER: &str = "[... content truncated to fit the compaction window ...]";
/// Parts at or below this estimated cost are kept whole while the pool allows;
/// clipping a tiny note to one word would lose its meaning for no gain.
const BRIEFING_SMALL_PART_TOKENS: u64 = 64;

struct ClippablePart {
    message: usize,
    part: usize,
    kind: ClippableKind,
    /// Estimated tokens of the clippable content itself.
    cost: u64,
    /// Cost of the elision marker wrapped in its separators.
    marker_cost: u64,
}

fn string_tokens(text: &str, density: BriefingDensity) -> u64 {
    let mut estimate = leveler_model::TokenEstimate::new();
    match density {
        BriefingDensity::Text => estimate.add_text(text),
        BriefingDensity::Tool => estimate.add_tool(text),
    }
    estimate.tokens()
}

fn text_loss_marker() -> String {
    format!("\n{BRIEFING_LOSS_MARKER}")
}

fn tool_loss_marker() -> String {
    format!("\n{BRIEFING_LOSS_MARKER}\n")
}

fn prefix_chars(text: &str, chars: usize) -> &str {
    if chars == 0 {
        return "";
    }
    match text.char_indices().nth(chars) {
        Some((byte, _)) => &text[..byte],
        None => text,
    }
}

fn suffix_chars(text: &str, keep: usize) -> &str {
    let total = text.chars().count();
    if keep == 0 {
        return "";
    }
    if keep >= total {
        return text;
    }
    match text.char_indices().nth(total - keep) {
        Some((byte, _)) => &text[byte..],
        None => "",
    }
}

fn max_prefix_chars(text: &str, budget: u64, density: BriefingDensity) -> usize {
    let mut lo = 0usize;
    let mut hi = text.chars().count();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if string_tokens(prefix_chars(text, mid), density) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

fn max_suffix_chars(text: &str, budget: u64, density: BriefingDensity) -> usize {
    let mut lo = 0usize;
    let mut hi = text.chars().count();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if string_tokens(suffix_chars(text, mid), density) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Clip prose (text / reasoning) to the highest-priority head that fits
/// `alloc` tokens together with the loss marker.
fn clip_text_head(text: &str, alloc: u64, density: BriefingDensity) -> String {
    if string_tokens(text, density) <= alloc {
        return text.to_string();
    }
    let marker = text_loss_marker();
    let marker_cost = string_tokens(&marker, density);
    if alloc < marker_cost {
        return BRIEFING_LOSS_MARKER.to_string();
    }
    let head_chars = max_prefix_with_marker(text, &marker, alloc, density);
    format!("{}{marker}", prefix_chars(text, head_chars))
}

fn max_prefix_with_marker(text: &str, marker: &str, alloc: u64, density: BriefingDensity) -> usize {
    let mut lo = 0usize;
    let mut hi = text.chars().count();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let candidate = format!("{}{marker}", prefix_chars(text, mid));
        if string_tokens(&candidate, density) <= alloc {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Clip a tool result keeping both its head and its tail: page headers carry
/// the first rows and the footer carries the line-count / paging state the
/// resumed model needs, so trimming from the head alone loses the summary's
/// most actionable fact.
fn clip_tool_result(text: &str, alloc: u64) -> String {
    if string_tokens(text, BriefingDensity::Tool) <= alloc {
        return text.to_string();
    }
    let marker = tool_loss_marker();
    let marker_cost = string_tokens(&marker, BriefingDensity::Tool);
    if alloc < marker_cost {
        return BRIEFING_LOSS_MARKER.to_string();
    }
    let content_budget = alloc.saturating_sub(marker_cost).saturating_sub(2);
    let head_budget = content_budget / 2;
    let tail_budget = content_budget - head_budget;
    let total_chars = text.chars().count();
    let mut head_chars = max_prefix_chars(text, head_budget, BriefingDensity::Tool);
    let mut tail_chars = max_suffix_chars(text, tail_budget, BriefingDensity::Tool);
    loop {
        if head_chars + tail_chars >= total_chars {
            head_chars = max_prefix_chars(text, content_budget, BriefingDensity::Tool);
            tail_chars = 0;
        }
        let candidate = format!(
            "{}{marker}{}",
            prefix_chars(text, head_chars),
            suffix_chars(text, tail_chars)
        );
        if string_tokens(&candidate, BriefingDensity::Tool) <= alloc || head_chars == 0 {
            return candidate;
        }
        head_chars = head_chars.saturating_sub((head_chars / 8).max(1));
    }
}

/// Clip one content part in place within `alloc` tokens. Structured identity
/// fields (tool-call id/name/arguments, tool-result call_id/is_error, signed
/// reasoning signature, image parts) stay untouched so tool pairing and replay
/// contracts cannot be broken by briefing adaptation.
fn clip_part(part: &mut ContentPart, alloc: u64) -> bool {
    let before = part.clone();
    match part {
        ContentPart::Text { text } => {
            *text = clip_text_head(text, alloc, BriefingDensity::Text);
        }
        ContentPart::Reasoning { text } => {
            *text = clip_text_head(text, alloc, BriefingDensity::Text);
        }
        ContentPart::RedactedReasoning { data } => {
            *data = clip_text_head(data, alloc, BriefingDensity::Text);
        }
        ContentPart::SignedReasoning { text, .. } => {
            *text = clip_text_head(text, alloc, BriefingDensity::Text);
        }
        ContentPart::ToolResult { result } => {
            result.content = clip_tool_result(&result.content, alloc);
        }
        _ => {}
    }
    *part != before
}

/// Measure the structural (non-clippable) cost of a chunk and list its
/// clippable parts in message order.
fn analyze_chunk(chunk: &[(usize, Message)]) -> (u64, Vec<ClippablePart>) {
    let mut structural = leveler_model::TokenEstimate::new();
    let mut parts = Vec::new();
    let text_marker_cost = string_tokens(&text_loss_marker(), BriefingDensity::Text);
    let tool_marker_cost = string_tokens(&tool_loss_marker(), BriefingDensity::Tool);
    for (message_index, (_, message)) in chunk.iter().enumerate() {
        for (part_index, part) in message.content.iter().enumerate() {
            match part {
                ContentPart::Text { text } => parts.push(ClippablePart {
                    message: message_index,
                    part: part_index,
                    kind: ClippableKind::Text,
                    cost: string_tokens(text, BriefingDensity::Text),
                    marker_cost: text_marker_cost,
                }),
                ContentPart::Reasoning { text } => parts.push(ClippablePart {
                    message: message_index,
                    part: part_index,
                    kind: ClippableKind::Reasoning,
                    cost: string_tokens(text, BriefingDensity::Text),
                    marker_cost: text_marker_cost,
                }),
                ContentPart::RedactedReasoning { data } => parts.push(ClippablePart {
                    message: message_index,
                    part: part_index,
                    kind: ClippableKind::Reasoning,
                    cost: string_tokens(data, BriefingDensity::Text),
                    marker_cost: text_marker_cost,
                }),
                ContentPart::SignedReasoning { text, signature } => {
                    // The signature is opaque replay metadata, not prose: it
                    // stays structural and untouched.
                    structural.add_text(signature);
                    parts.push(ClippablePart {
                        message: message_index,
                        part: part_index,
                        kind: ClippableKind::Reasoning,
                        cost: string_tokens(text, BriefingDensity::Text),
                        marker_cost: text_marker_cost,
                    });
                }
                ContentPart::ToolResult { result } => parts.push(ClippablePart {
                    message: message_index,
                    part: part_index,
                    kind: ClippableKind::ToolResult,
                    cost: string_tokens(&result.content, BriefingDensity::Tool),
                    marker_cost: tool_marker_cost,
                }),
                other => structural.add_part(other),
            }
        }
    }
    (structural.tokens(), parts)
}

/// Fit the newest oversized chunk (or a single protected user row) into
/// `budget_tokens`. Every part keeps its structure; prose and tool results are
/// clipped from their full text to budget-proportional excerpts with visible
/// loss markers. Small parts stay whole; large parts share the remaining pool
/// proportionally, tool results first when even the marker floor is tight.
fn clip_chunk_to_budget(
    chunk: &[(usize, Message)],
    budget_tokens: u64,
) -> (Vec<(usize, Message)>, bool) {
    let (structural, parts) = analyze_chunk(chunk);
    if structural > budget_tokens {
        return (Vec::new(), true);
    }
    let mut out: Vec<(usize, Message)> = chunk.to_vec();
    let usable = budget_tokens - structural;
    let safety = 4u64.min(usable / 8);
    let mut pool = usable.saturating_sub(safety);
    let mut allocations = vec![0u64; parts.len()];
    let mut large: Vec<usize> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if part.cost <= BRIEFING_SMALL_PART_TOKENS && part.cost <= pool {
            allocations[index] = part.cost;
            pool -= part.cost;
        } else {
            large.push(index);
        }
    }
    let mut funded: Vec<usize> = Vec::new();
    if !large.is_empty() {
        let total_marker: u64 = large.iter().map(|&index| parts[index].marker_cost).sum();
        if pool >= total_marker {
            for &index in &large {
                allocations[index] = parts[index].marker_cost;
            }
            pool -= total_marker;
            funded = large;
        } else {
            // Not enough room for every marker: tool results (the newest
            // execution facts) first, then assistant text, then reasoning.
            let mut priority: Vec<usize> = large.clone();
            priority.sort_by_key(|&index| {
                let rank = match parts[index].kind {
                    ClippableKind::ToolResult => 0u8,
                    ClippableKind::Text => 1,
                    ClippableKind::Reasoning => 2,
                };
                (rank, index)
            });
            for index in priority {
                if parts[index].marker_cost <= pool {
                    allocations[index] = parts[index].marker_cost;
                    pool -= parts[index].marker_cost;
                    funded.push(index);
                }
            }
        }
        let total_cost: u64 = funded.iter().map(|&index| parts[index].cost).sum();
        if total_cost > 0 && total_cost <= pool {
            for &index in &funded {
                allocations[index] = parts[index].cost;
            }
        } else if total_cost > 0 && pool > 0 {
            for &index in &funded {
                let share = pool.saturating_mul(parts[index].cost) / total_cost;
                allocations[index] = allocations[index].saturating_add(share);
            }
        }
    }
    let mut clipped = false;
    for (index, meta) in parts.iter().enumerate() {
        let part = &mut out[meta.message].1.content[meta.part];
        if clip_part(part, allocations[index]) {
            clipped = true;
        }
    }
    (out, clipped)
}

fn chunk_indexed(items: &[(usize, Message)]) -> Vec<Vec<(usize, Message)>> {
    let mut chunks = Vec::new();
    let mut index = 0;
    while index < items.len() {
        if items[index].1.role == Role::Assistant
            && items[index]
                .1
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall { .. }))
        {
            let mut end = index + 1;
            while end < items.len() && items[end].1.role == Role::Tool {
                end += 1;
            }
            chunks.push(items[index..end].to_vec());
            index = end;
        } else {
            chunks.push(vec![items[index].clone()]);
            index += 1;
        }
    }
    chunks
}

/// A user-authored row or task anchor: the person's task and constraints.
/// Host notices and fold control rows are not protected briefing content.
fn is_protected_briefing_row(message: &Message) -> bool {
    !is_fold_control_row(message) && (is_user_authored(message) || is_task_anchor(message))
}

/// Fit the Level 3 summary input into `budget_tokens` under the briefing
/// information-protection contract:
///
/// 1. User-authored rows / the task anchor are protected and kept verbatim
///    whenever the remaining budget allows. An oversized newest chunk can
///    never silently crowd them out.
/// 2. The newest non-fitting chunk is clipped from its full text to
///    budget-proportional excerpts (head for prose, head+tail for tool results)
///    with a visible loss marker; its tool calls stay paired with results.
/// 3. Older chunks are dropped whole only after the newer context was fitted;
///    the output never starts with an orphan tool result.
/// 4. When the budget cannot hold even the protected task, the function
///    degrades observably to a marked excerpt and returns
///    `lossy_protected_clipped` instead of pretending the input is complete.
///
/// Stages: `verbatim` (everything fit), `verbatim_fitted` (whole older turns
/// dropped, no content clipped), `lossy` (content clipped/dropped under
/// budget), `lossy_protected_clipped` (protected task itself exceeded budget).
pub fn fit_briefing_to_budget(
    messages: Vec<Message>,
    budget_tokens: u64,
) -> (Vec<Message>, &'static str) {
    if estimate_tokens(&messages) <= budget_tokens {
        return (messages, "verbatim");
    }
    let protected_rows: Vec<(usize, Message)> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| is_protected_briefing_row(message))
        .map(|(index, message)| (index, message.clone()))
        .collect();
    let protected_messages: Vec<Message> = protected_rows
        .iter()
        .map(|(_, message)| message.clone())
        .collect();
    let protected_tokens = estimate_tokens(&protected_messages);
    let mut remaining = budget_tokens;
    let mut kept: Vec<(usize, Message)> = Vec::new();
    let mut protected_clipped = false;
    if protected_tokens <= remaining {
        kept.extend(protected_rows.iter().cloned());
        remaining -= protected_tokens;
    } else {
        // The task anchor is paid first; the newest constraints come next.
        let mut order: Vec<usize> = Vec::with_capacity(protected_rows.len());
        if !protected_rows.is_empty() {
            order.push(0);
            for index in (1..protected_rows.len()).rev() {
                order.push(index);
            }
        }
        for index in order {
            let (original_index, message) = &protected_rows[index];
            let cost = estimate_tokens(std::slice::from_ref(message));
            if cost <= remaining {
                kept.push((*original_index, message.clone()));
                remaining -= cost;
            } else {
                protected_clipped = true;
                if remaining > 0 {
                    let (fitted, _) =
                        clip_chunk_to_budget(&[(*original_index, message.clone())], remaining);
                    if let Some((index, clipped_message)) = fitted.first() {
                        let cost = estimate_tokens(std::slice::from_ref(clipped_message));
                        if cost <= remaining {
                            kept.push((*index, clipped_message.clone()));
                            remaining -= cost;
                        }
                    }
                }
            }
        }
    }
    let others: Vec<(usize, Message)> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| !is_protected_briefing_row(message))
        .map(|(index, message)| (index, message.clone()))
        .collect();
    let chunks = chunk_indexed(&others);
    let mut clipped_any = false;
    let mut dropped_any = false;
    for chunk in chunks.iter().rev() {
        let chunk_messages: Vec<Message> =
            chunk.iter().map(|(_, message)| message.clone()).collect();
        let cost = estimate_tokens(&chunk_messages);
        if cost <= remaining {
            kept.extend(chunk.iter().cloned());
            remaining -= cost;
            continue;
        }
        dropped_any = true;
        if remaining == 0 {
            // Older history is dropped whole: no content was clipped.
            break;
        }
        let (fitted, was_clipped) = clip_chunk_to_budget(chunk, remaining);
        if fitted.is_empty() {
            clipped_any = true;
        } else {
            kept.extend(fitted);
            if was_clipped {
                clipped_any = true;
            }
        }
        break;
    }
    kept.sort_by_key(|(index, _)| *index);
    let mut out: Vec<Message> = kept.into_iter().map(|(_, message)| message).collect();
    while out
        .first()
        .is_some_and(|message| message.role == Role::Tool)
    {
        out.remove(0);
    }
    let stage = if protected_clipped {
        "lossy_protected_clipped"
    } else if clipped_any {
        "lossy"
    } else if dropped_any || out.len() < messages.len() {
        "verbatim_fitted"
    } else {
        "verbatim"
    };
    (out, stage)
}

fn typed_row_has_tool_results(message: &Message) -> bool {
    message
        .content
        .iter()
        .any(|part| matches!(part, ContentPart::ToolResult { .. }))
}

fn typed_row_text(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Typed System note used when a typed row carrying ToolResult parts cannot be
/// kept with its owning assistant call and sibling results.
fn typed_tool_result_note(message: &Message) -> Message {
    let header = match &message.origin {
        Some(TranscriptOrigin::BackgroundTaskResults { task_ids }) => format!(
            "## Terminal background task results (typed) — tasks {}",
            task_ids.join(", ")
        ),
        _ => "## Tool results preserved as a typed note".to_string(),
    };
    Message {
        origin: message.origin.clone(),
        role: Role::System,
        content: vec![ContentPart::Text {
            text: format!("{header}\n{}", typed_row_text(message)),
        }],
        route: None,
    }
}

/// Preserve a typed row together with the assistant tool call and sibling tool
/// results it depends on, or downgrade it to a typed System note. A preserved
/// ToolResult alone would be an orphan the provider rejects.
fn pairing_closed_rows(active: &[Message], message: &Message) -> Vec<Message> {
    if !typed_row_has_tool_results(message) {
        return vec![message.clone()];
    }
    let result_ids: Vec<String> = message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.call_id.as_str().to_string()),
            _ => None,
        })
        .collect();
    let owner_index = active.iter().position(|candidate| {
        candidate.role == Role::Assistant
            && candidate.content.iter().any(|part| match part {
                ContentPart::ToolCall { call } => {
                    result_ids.iter().any(|id| id == call.id.as_str())
                }
                _ => false,
            })
    });
    let Some(owner_index) = owner_index else {
        return vec![typed_tool_result_note(message)];
    };
    let owner_calls: std::collections::HashSet<String> = active[owner_index]
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolCall { call } => Some(call.id.as_str().to_string()),
            _ => None,
        })
        .collect();
    let complete = owner_calls.iter().all(|call_id| {
        active.iter().any(|candidate| {
            candidate.content.iter().any(|part| match part {
                ContentPart::ToolResult { result } => result.call_id.as_str() == call_id,
                _ => false,
            })
        })
    });
    if !complete {
        return vec![typed_tool_result_note(message)];
    }
    let mut rows = Vec::new();
    for candidate in active {
        if candidate == &active[owner_index] {
            rows.push(candidate.clone());
            continue;
        }
        if candidate.content.iter().any(|part| match part {
            ContentPart::ToolResult { result } => owner_calls.contains(result.call_id.as_str()),
            _ => false,
        }) {
            rows.push(candidate.clone());
        }
    }
    rows
}

fn is_standing_typed_origin(origin: Option<&TranscriptOrigin>) -> bool {
    match origin {
        Some(TranscriptOrigin::RuntimeNotice { notice }) => matches!(
            notice,
            RuntimeNoticeKind::GoalCheckpoint
                | RuntimeNoticeKind::ObjectivePin
                | RuntimeNoticeKind::CrashRecovery
                | RuntimeNoticeKind::PreviousTurnStop
                | RuntimeNoticeKind::GoalRecovery
                | RuntimeNoticeKind::ChildSettlement
                | RuntimeNoticeKind::ChildRedelivery
                | RuntimeNoticeKind::ChildResumed
                | RuntimeNoticeKind::ChildLost
                | RuntimeNoticeKind::ChildRecovery
                | RuntimeNoticeKind::ReviewStarted
                | RuntimeNoticeKind::ReviewSettled
                | RuntimeNoticeKind::BackgroundTaskResult
                | RuntimeNoticeKind::SideQuestion
                | RuntimeNoticeKind::ForeignSessionImport
                | RuntimeNoticeKind::LoadedImage
                | RuntimeNoticeKind::ChildTask
        ),
        Some(TranscriptOrigin::BackgroundTaskResults { .. }) => true,
        _ => false,
    }
}

/// Typed standing rows that must survive a fold instead of being flattened
/// into the model summary or silently elided. Rows already present in `already`
/// are skipped; a row carrying ToolResults stays pairing-closed.
pub fn preserved_typed_rows(messages: &[Message], already: &[Message]) -> Vec<Message> {
    let mut rows: Vec<Message> = Vec::new();
    for message in messages {
        let keep = is_standing_typed_origin(message.origin.as_ref())
            || (message.role == Role::System
                && message
                    .text_content()
                    .starts_with("## Incomplete tool exchanges"));
        if !keep || already.contains(message) {
            continue;
        }
        for row in pairing_closed_rows(messages, message) {
            if !rows.contains(&row) && !already.contains(&row) {
                rows.push(row);
            }
        }
    }
    rows
}

/// Insert preserved typed rows after the fold breadcrumb (or at the front when
/// no breadcrumb exists). Returns how many rows were added.
pub fn append_preserved_typed_rows(folded: &mut Vec<Message>, active: &[Message]) -> usize {
    let rows = preserved_typed_rows(active, folded);
    let count = rows.len();
    let at = folded
        .iter()
        .position(|message| {
            matches!(
                message.origin,
                Some(TranscriptOrigin::CompactionSummary { .. })
            )
        })
        .map(|index| index + 1)
        .unwrap_or(folded.len());
    for (offset, row) in rows.into_iter().enumerate() {
        folded.insert((at + offset).min(folded.len()), row);
    }
    count
}

fn unmatched_tool_exchanges(messages: &[Message]) -> (Vec<(String, String)>, Vec<String>) {
    let mut calls: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut results: std::collections::HashSet<String> = std::collections::HashSet::new();
    for message in messages {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string(), call.name.clone());
                }
                ContentPart::ToolResult { result } => {
                    results.insert(result.call_id.as_str().to_string());
                }
                _ => {}
            }
        }
    }
    let mut unmatched_calls: Vec<(String, String)> = calls
        .iter()
        .filter(|(id, _)| !results.contains(*id))
        .map(|(id, name)| (id.clone(), name.clone()))
        .collect();
    unmatched_calls.sort();
    let mut unmatched_results: Vec<String> = results
        .iter()
        .filter(|id| !calls.contains_key(*id))
        .cloned()
        .collect();
    unmatched_results.sort();
    (unmatched_calls, unmatched_results)
}

/// Typed System note for incomplete tool exchanges that a fold removed from
/// the active transcript. Returns `None` when the input has none, or when every
/// unmatched call/result still appears verbatim in `out`.
pub fn incomplete_tool_exchange_note(messages: &[Message], out: &[Message]) -> Option<Message> {
    let (unmatched_calls, unmatched_results) = unmatched_tool_exchanges(messages);
    if unmatched_calls.is_empty() && unmatched_results.is_empty() {
        return None;
    }
    let out_call_ids: std::collections::HashSet<String> = out
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|part| match part {
            ContentPart::ToolCall { call } => Some(format!("call:{}", call.id.as_str())),
            ContentPart::ToolResult { result } => {
                Some(format!("result:{}", result.call_id.as_str()))
            }
            _ => None,
        })
        .collect();
    let lost_calls: Vec<&(String, String)> = unmatched_calls
        .iter()
        .filter(|(id, _)| !out_call_ids.contains(&format!("call:{id}")))
        .collect();
    let lost_results: Vec<&String> = unmatched_results
        .iter()
        .filter(|id| !out_call_ids.contains(&format!("result:{id}")))
        .collect();
    if lost_calls.is_empty() && lost_results.is_empty() {
        return None;
    }
    let mut text = String::from("## Incomplete tool exchanges at compaction (not replayed)\n");
    for (id, name) in lost_calls {
        text.push_str(&format!(
            "- {id} ({name}): no tool result was recorded; the call was not replayed.\n"
        ));
    }
    for id in lost_results {
        text.push_str(&format!(
            "- result {id}: no matching tool call was recorded; the result was not replayed.\n"
        ));
    }
    Some(Message::text(Role::System, text))
}

/// Level 3: rebuild the active transcript from typed facts plus a
/// whole-conversation summary. Does not flatten typed runtime rows, user
/// messages, image identities or incomplete-exchange state into a plain text
/// summary. `aux_row` is the caller-prepared deterministic facts + working-set
/// row (runtime-owned facts, already bounded). The caller may append the newest
/// complete exchange unit afterwards only when the headroom contract allows.
pub fn typed_full_replace(
    messages: &[Message],
    summary: Option<&str>,
    objective: Option<&str>,
    aux_row: Option<Message>,
) -> Vec<Message> {
    let head_end = messages
        .iter()
        .position(is_task_anchor)
        .or_else(|| {
            messages
                .iter()
                .position(|message| message.role == Role::User)
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    let mut out: Vec<Message> = Vec::new();

    // 1. Head: leading system rows + verbatim task anchor.
    for message in &messages[..head_end] {
        if is_fold_control_row(message) {
            continue;
        }
        if message.role == Role::System || is_task_anchor(message) {
            out.push(message.clone());
        }
    }
    if out.is_empty()
        && let Some(anchor) = messages.iter().find(|message| is_task_anchor(message))
    {
        out.push(anchor.clone());
    }

    // 2. Objective pin when the objective text is not already retained in the
    //    head (or pinned by a preserved ObjectivePin row).
    if let Some(objective) = objective.map(str::trim).filter(|text| !text.is_empty()) {
        let normalized = normalize_carried_text(objective);
        let retained = out.iter().any(|message| {
            (is_user_authored(message)
                && normalize_carried_text(message.text_content().trim()) == normalized)
                || (message.role == Role::User
                    && message.text_content().contains(ACTIVE_OBJECTIVE_MARKER)
                    && message.text_content().contains(objective))
        });
        if !retained {
            out.push(objective_pin_message(objective));
        }
    }

    // 3. Scoped system rules carried from the middle.
    let mut carried_system: Vec<Message> = Vec::new();
    for message in messages {
        if message.role == Role::System
            && !is_fold_control_row(message)
            && !out.contains(message)
            && !message
                .text_content()
                .starts_with("## Incomplete tool exchanges")
        {
            carried_system.push(message.clone());
        }
    }
    out.extend(carried_system);

    // 4. Breadcrumb / carrier summary, preserving delivered background task ids.
    let mut delivered_background_tasks: Vec<String> = Vec::new();
    for message in messages {
        if let Some(origin) = &message.origin {
            for task_id in origin.delivered_background_task_ids() {
                if !delivered_background_tasks.contains(task_id) {
                    delivered_background_tasks.push(task_id.clone());
                }
            }
        }
    }
    let mut files: Vec<String> = Vec::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && let Some(path) = call.arguments.get("path").and_then(|value| value.as_str())
                && !files.contains(&path.to_string())
            {
                files.push(path.to_string());
            }
        }
    }
    files.truncate(20);
    let files_note = if files.is_empty() {
        String::new()
    } else {
        format!(" Files referenced: {}.", files.join(", "))
    };
    let retained_conversation = out
        .iter()
        .filter(|message| messages.contains(message))
        .count();
    let elided = messages.len().saturating_sub(retained_conversation);
    let body = match summary {
        Some(summary) => format!(
            "[Earlier context was compacted to fit the window: {elided} steps elided.{files_note}]\n\n\
             Earlier conversation history was compacted. {elided} steps were elided.\n\
             The following summary was generated from the elided history and may omit details.\n\
             Where it disagrees with execution facts the runtime retains, those facts are \
             authoritative.\n\
             {summary}\n"
        ),
        None => format!(
            "[Earlier context was compacted to fit the window: {elided} steps elided.{files_note} \
             Summarization was unavailable. Some earlier details are no longer available \
             in the active context.]"
        ),
    };
    let breadcrumb = Message {
        origin: Some(TranscriptOrigin::CompactionSummary {
            delivered_background_tasks,
        }),
        role: Role::User,
        content: vec![ContentPart::Text { text: body }],
        route: None,
    };
    out.push(breadcrumb);

    // 5. Deterministic facts + working set (runtime-owned facts; built by the
    //    caller because working-set fingerprint validation is host state).
    if let Some(row) = aux_row {
        out.push(row);
    }

    // 6. Carried user messages + image identities not visible in the head.
    out.retain(|message| {
        !message
            .text_content()
            .starts_with(CARRIED_USER_MESSAGES_MARKER)
    });
    if let Some(row) = carried_user_messages(messages, &out) {
        out.push(row);
    }

    // 7. Preserved typed standing rows (pairing-closed).
    for row in preserved_typed_rows(messages, &out) {
        out.push(row);
    }

    // 8. Incomplete tool exchanges: record a typed note instead of leaving an
    //    orphan or silently dropping the state.
    if let Some(note) = incomplete_tool_exchange_note(messages, &out) {
        out.push(note);
    }
    out
}

/// Build the deterministic facts + working-set row for a full replace, using
/// the same bounded reference format as a tail-keep fold. `retained_messages`
/// are the messages that remain verbatim in the rebuilt output (head, and any
/// tail the caller appends).
pub fn typed_replace_aux_row(
    elided_messages: &[Message],
    retained_messages: &[Message],
    file_state: &crate::guard::FileStateTracker,
    previous_facts: Option<&str>,
    facts: Message,
) -> Message {
    merge_facts_and_working_set(
        facts,
        elided_messages,
        retained_messages,
        file_state,
        previous_facts,
    )
}

#[cfg(test)]
mod r3_headroom_replay_checks {
    use super::*;

    #[test]
    fn headroom_requirement_is_data_driven_and_capped() {
        let mut messages = vec![Message::user_input("task")];
        for index in 0..2 {
            messages.push(Message {
                origin: None,
                role: Role::Assistant,
                content: vec![ContentPart::ToolCall {
                    call: leveler_model::ToolCall {
                        id: leveler_core::ToolCallId::new(format!("c{index}")),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": "a.rs"}),
                    },
                }],
                route: None,
            });
            messages.push(Message {
                origin: None,
                role: Role::Tool,
                content: vec![ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: leveler_core::ToolCallId::new(format!("c{index}")),
                        content: "x".repeat(2_000),
                        is_error: false,
                    },
                }],
                route: None,
            });
        }
        let requirement =
            working_headroom_requirement(&messages, 6_000, 24_576, Some(60_416), 16_384);
        assert!(requirement.typical_tool_batch_tokens > 0);
        assert!(requirement.required_working_headroom_tokens > 0);
        assert!(
            requirement.required_working_headroom_tokens <= requirement.dynamic_budget_tokens / 2
        );
        let satisfied = requirement.evaluate(12_000);
        assert!(satisfied.satisfied);
        let unsatisfied = requirement.evaluate(24_000);
        assert!(!unsatisfied.satisfied);
    }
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

/// Insert the deterministic facts + working-set row after the fold breadcrumb,
/// replacing any earlier facts row. Returns the previous facts-row text before
/// replacement so a later fold can carry its revalidated entries forward.
pub fn insert_folded_aux_row(folded: &mut Vec<Message>, row: Message) {
    folded.retain(|message| {
        !message
            .text_content()
            .contains("## Retained execution facts")
    });
    let at = folded
        .iter()
        .position(|message| {
            matches!(
                message.origin,
                Some(TranscriptOrigin::CompactionSummary { .. })
            )
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    folded.insert(at.min(folded.len()), row);
}

fn typed_replace_head_rows(messages: &[Message]) -> Vec<Message> {
    let head_end = messages
        .iter()
        .position(is_task_anchor)
        .or_else(|| {
            messages
                .iter()
                .position(|message| message.role == Role::User)
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    let mut rows: Vec<Message> = Vec::new();
    for message in &messages[..head_end] {
        if is_fold_control_row(message) {
            continue;
        }
        if message.role == Role::System || is_task_anchor(message) {
            rows.push(message.clone());
        }
    }
    if rows.is_empty()
        && let Some(anchor) = messages.iter().find(|message| is_task_anchor(message))
    {
        rows.push(anchor.clone());
    }
    rows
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
    let head = typed_replace_head_rows(messages);
    let headrows: Vec<Message> = head
        .iter()
        .filter(|m| !is_fold_control_row(m))
        .cloned()
        .collect();
    let aux_head = merge_facts_and_working_set(
        facts.clone(),
        messages,
        &headrows,
        file_state,
        previous_facts,
    );
    let mut output = typed_full_replace(messages, summary, objective, Some(aux_head));
    let tail = latest_complete_exchange(messages);
    let mut tail_included = false;
    if let Some((start, end)) = tail {
        let mut with_tail = output.clone();
        with_tail.extend(messages[start..end].iter().cloned());
        let post = measure(&with_tail);
        let within_threshold = post <= threshold_tokens.saturating_sub(required_headroom_tokens);
        let within_hard = hard_capacity_tokens.is_none_or(|cap| post <= cap);
        if within_threshold && within_hard {
            // Rebuild the working set against head + tail so files visible in
            // the retained tail are not listed as folded.
            let mut retained = headrows;
            retained.extend(messages[start..end].iter().cloned());
            let aux = merge_facts_and_working_set(
                facts.clone(),
                messages,
                &retained,
                file_state,
                previous_facts,
            );
            output = typed_full_replace(messages, summary, objective, Some(aux));
            let post = measure(&output);
            if post <= threshold_tokens.saturating_sub(required_headroom_tokens)
                && hard_capacity_tokens.is_none_or(|cap| post <= cap)
            {
                // Keep the tail only after the rebuilt measurement also fits.
                let mut with_tail = output.clone();
                with_tail.extend(messages[start..end].iter().cloned());
                if with_tail != output {
                    output = with_tail;
                    tail_included = true;
                }
            } else {
                // Auxiliary rebuild changed the cost; fall back to the head-only
                // output built above.
                output = typed_full_replace(
                    messages,
                    summary,
                    objective,
                    Some(merge_facts_and_working_set(
                        facts.clone(),
                        messages,
                        &typed_replace_head_rows(messages),
                        file_state,
                        previous_facts,
                    )),
                );
            }
        }
    }
    (output, tail_included)
}
