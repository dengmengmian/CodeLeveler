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

/// Replace pictures in the briefing input with a text marker.
///
/// The briefing is a cost-bounded summarization pass; re-sending image bytes
/// there is repeated injection of the same evidence, and a summary's prose is
/// not the picture itself. The message identity survives in the marker and in
/// the carry row the fold writes.
pub fn briefing_input(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| {
            if !message
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::Image { .. }))
            {
                return message.clone();
            }
            let mut redacted = message.clone();
            redacted.content = redacted
                .content
                .into_iter()
                .map(|part| match part {
                    ContentPart::Image { .. } => ContentPart::Text {
                        text: "[image omitted from the briefing; the original message and its \
                               media-store object remain in the durable transcript]"
                            .to_string(),
                    },
                    other => other,
                })
                .collect();
            redacted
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
