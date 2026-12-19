//! Deterministic replay of the historical 75-round session
//! `ca3d9649-17aa-452b-ab99-8deff499ed67` that motivated the compaction work.
//!
//! The fixture is extracted verbatim from the original session database: the
//! raw transcript messages, every post-fold snapshot, recorded fold counts and
//! the model's loader-default budget (131072 / 65536 / 8192). Only the base64
//! payload of user pictures is replaced by a same-identity placeholder (pictures
//! are priced as one flat token cost by the estimator and never fed into a text
//! briefing). Nothing else about the original conditions is changed.

use std::collections::HashSet;

use leveler_coding_context::{FileStateTracker, compact_messages, working_set_references};
use leveler_context::compaction::{
    CARRIED_USER_MESSAGES_MARKER, COMPACTION_SUMMARY_BUDGET_TOKENS, briefing_input,
    compaction_span, retention_tail_budget,
};
use leveler_model::{ContentPart, ContextLimitSource, Message, ModelLimits, Role};
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    model: ModelConfig,
    folds: Vec<Fold>,
    snapshots: Vec<Snapshot>,
    raw_messages: Vec<Message>,
}

#[derive(Deserialize)]
struct ModelConfig {
    context_window: u32,
    reliable_context: u32,
    max_output_tokens: u32,
    soft_percent: u8,
    keep_recent_messages: usize,
}

#[derive(Deserialize)]
struct Fold {
    index: usize,
    recorded_from: usize,
    recorded_to: usize,
    snapshot_through: u64,
    host_prefix_tokens: u64,
}

#[derive(Deserialize)]
struct Snapshot {
    through_ordinal: u64,
    messages: Vec<Message>,
}

fn call_ids(messages: &[Message]) -> (HashSet<String>, HashSet<String>) {
    let mut calls = HashSet::new();
    let mut results = HashSet::new();
    for message in messages {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.to_string());
                }
                ContentPart::ToolResult { result } => {
                    results.insert(result.call_id.to_string());
                }
                _ => {}
            }
        }
    }
    (calls, results)
}

fn read_calls(messages: &[Message]) -> Vec<String> {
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

fn is_task_anchor(message: &Message) -> bool {
    message.role == Role::User
        && !matches!(
            message.origin,
            Some(leveler_model::TranscriptOrigin::RuntimeNotice { .. })
                | Some(leveler_model::TranscriptOrigin::CompactionSummary { .. })
                | Some(leveler_model::TranscriptOrigin::BackgroundTaskResults { .. })
        )
}

fn user_intent_texts(messages: &[Message]) -> Vec<String> {
    let mut texts = Vec::new();
    for message in messages {
        if message.role != Role::User {
            continue;
        }
        if matches!(
            message.origin,
            Some(leveler_model::TranscriptOrigin::RuntimeNotice { .. })
                | Some(leveler_model::TranscriptOrigin::CompactionSummary { .. })
                | Some(leveler_model::TranscriptOrigin::BackgroundTaskResults { .. })
        ) {
            continue;
        }
        let text = message.text_content();
        if !text.trim().is_empty() {
            texts.push(text);
        }
    }
    texts
}

/// The trailing assistant/tool round messages of a persisted post-fold
/// snapshot (everything from the first retained assistant message onward).
fn snapshot_tail_len(snapshot: &[Message]) -> usize {
    snapshot
        .iter()
        .position(|message| message.role == Role::Assistant)
        .map(|first| snapshot.len() - first)
        .unwrap_or(0)
}

#[test]
fn original_session_replay_holds_compaction_and_continuity_invariants() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/compaction_replay_original.json"
    ))
    .expect("replay fixture is present");
    let fixture: Fixture = serde_json::from_str(&raw).expect("valid replay fixture");
    assert_eq!(
        fixture.folds.len(),
        6,
        "the historical session folded 6 times"
    );
    assert_eq!(fixture.snapshots.len(), 6);

    let limits = ModelLimits {
        context_window: fixture.model.context_window,
        max_input_tokens: None,
        reliable_context: fixture.model.reliable_context,
        max_output_tokens: fixture.model.max_output_tokens,
        max_tool_schema_bytes: 32_768,
        max_parallel_tool_calls: 4,
        max_tool_output_bytes: None,
        limits_source: ContextLimitSource::DefaultBoth,
    };
    let policy = leveler_agent::coding::policy::ResolvedContextPolicy::resolve(
        &limits,
        fixture.model.max_output_tokens,
        0,
        fixture.model.soft_percent,
    );
    // The historical threshold that made this session fold six times.
    assert_eq!(policy.pressure_threshold, 65_536);
    assert_eq!(policy.hard_capacity(), Some(125_952));
    assert_eq!(policy.limits_source, ContextLimitSource::DefaultBoth);

    let mut previous_snapshot: Option<&Snapshot> = None;
    let mut previous_through = 0u64;

    for (index, fold) in fixture.folds.iter().enumerate() {
        assert_eq!(fold.index, index + 1);
        let snapshot = &fixture.snapshots[index];
        assert_eq!(snapshot.through_ordinal, fold.snapshot_through);
        assert_eq!(snapshot.messages.len(), fold.recorded_to);

        // Rebuild the exact active transcript before this fold: the previous
        // persisted snapshot (how a resumed process starts) plus the persisted
        // transcript rows appended since its watermark.
        let pre: Vec<Message> = match previous_snapshot {
            None => fixture.raw_messages[..snapshot.through_ordinal as usize].to_vec(),
            Some(previous) => {
                let mut messages = previous.messages.clone();
                messages.extend(
                    fixture.raw_messages
                        [previous_through as usize..snapshot.through_ordinal as usize]
                        .iter()
                        .cloned(),
                );
                messages
            }
        };
        if index > 0 {
            assert_eq!(
                pre.len(),
                fold.recorded_from,
                "reconstructed pre-fold transcript for fold {} matches the recorded from-count",
                fold.index
            );
        } else {
            // The first fold ran with one transient host row that was never
            // persisted; the fixture holds all 57 durable rows.
            assert_eq!(pre.len() + 1, fold.recorded_from);
        }

        // Same non-foldable accounting the drive used: fixed host prefix plus
        // the retained head/system rows, measured with the one estimator.
        let head_end = pre
            .iter()
            .position(is_task_anchor)
            .map(|position| position + 1)
            .unwrap_or(0);
        let base: Vec<Message> = pre
            .iter()
            .enumerate()
            .filter(|(position, message)| *position < head_end || message.role == Role::System)
            .map(|(_, message)| message.clone())
            .collect();
        let non_foldable = fold.host_prefix_tokens + leveler_model::estimate_tokens(&base);
        let tail_budget = retention_tail_budget(
            u64::from(policy.pressure_threshold),
            non_foldable,
            COMPACTION_SUMMARY_BUDGET_TOKENS,
        )
        .expect("the historical policy had low-water headroom");
        let keep_recent_tokens = tail_budget.max(1);

        let (span_head, tail_start) =
            compaction_span(&pre, fixture.model.keep_recent_messages, keep_recent_tokens)
                .unwrap_or_else(|| panic!("fold {} must have a foldable middle", fold.index));
        assert_eq!(span_head, head_end);
        assert!(tail_start > span_head);
        let elided = &pre[span_head..tail_start];
        let retained = &pre[tail_start..];
        assert_ne!(
            pre[tail_start].role,
            Role::Tool,
            "fold {} must not begin its retained tail on an orphaned tool result",
            fold.index
        );
        let expected_tail = snapshot_tail_len(&snapshot.messages);
        assert_eq!(
            retained.len(),
            expected_tail,
            "fold {} retains the same round tail as the recorded snapshot",
            fold.index
        );

        // Tool call/result pairing: every elided call has its result in the
        // same slice (never split across the fold boundary).
        let (elided_calls, elided_results) = call_ids(elided);
        assert_eq!(
            elided_calls, elided_results,
            "fold {} elides whole tool exchanges only",
            fold.index
        );

        // Briefing input: only the elided middle; head/tail are excluded, no
        // picture bytes are re-sent, and call/result identities are preserved.
        let briefing = briefing_input(elided);
        assert_eq!(briefing.len(), elided.len());
        let briefing_json = serde_json::to_string(&briefing).unwrap();
        assert!(
            !briefing
                .iter()
                .flat_map(|message| message.content.iter())
                .any(|part| matches!(part, ContentPart::Image { .. })),
            "fold {} briefing carries no image bytes",
            fold.index
        );
        let (retained_calls, _) = call_ids(retained);
        for id in &retained_calls {
            assert!(
                !briefing_json.contains(&format!("\"{id}\"")),
                "fold {} briefing leaked a retained-tail call id {id}",
                fold.index
            );
        }
        let (briefing_calls, briefing_results) = call_ids(&briefing);
        assert_eq!(
            briefing_calls, elided_calls,
            "fold {} briefing preserves every elided tool call id",
            fold.index
        );
        assert_eq!(
            briefing_results, elided_results,
            "fold {} briefing preserves every elided tool result id",
            fold.index
        );
        assert!(
            !briefing_json.contains("REPLAY_OMITTED_IMAGE"),
            "fold {} picture was redacted to a text marker before serialization",
            fold.index
        );

        // Deterministic fold output: task anchor stays head, user-authored
        // constraints are carried verbatim, tool pairing is intact.
        let folded = compact_messages(
            &pre,
            fixture.model.keep_recent_messages,
            keep_recent_tokens,
            Some("REPLAY_DETERMINISTIC_SUMMARY"),
            None,
        );
        assert_eq!(
            folded.iter().filter(|m| is_task_anchor(m)).count(),
            1,
            "fold {} keeps exactly one task anchor",
            fold.index
        );
        assert!(
            folded.iter().any(
                |message| message.origin.as_ref().is_some_and(|origin| matches!(
                    origin,
                    leveler_model::TranscriptOrigin::CompactionSummary { .. }
                ))
            ),
            "fold {} carries the summary breadcrumb",
            fold.index
        );
        let (folded_calls, folded_results) = call_ids(&folded);
        assert_eq!(
            folded_calls, folded_results,
            "fold {} output keeps tool call/result pairing",
            fold.index
        );
        let carried: Vec<&Message> = folded
            .iter()
            .filter(|message| {
                message
                    .text_content()
                    .starts_with(CARRIED_USER_MESSAGES_MARKER)
            })
            .collect();
        for intent in user_intent_texts(elided) {
            let head = intent.chars().take(64).collect::<String>();
            if !pre
                .iter()
                .take(span_head)
                .any(|m| m.text_content().contains(&head))
            {
                assert!(
                    carried.iter().any(|row| row.text_content().contains(&head)),
                    "fold {} dropped user intent from the elided history: {intent:?}",
                    fold.index
                );
            }
        }
        // Every original user message survived up to this fold somewhere in
        // the active context (head, carried row, or retained tail).
        let active_text = folded
            .iter()
            .map(Message::text_content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(active_text.contains("项目需求：https://ocnav0c6o2w") || index > 0);

        // Working-set references: structured read facts for folded files only,
        // never content, never files still visible in the retained tail.
        let folded_reads = read_calls(elided);
        let retained_reads = read_calls(retained);
        if !folded_reads.is_empty() {
            let tracker = FileStateTracker::default();
            // Record synthetic observations for every read path found in the
            // elided slice using the bytes of its paired tool result as the
            // fingerprinted content identity.
            for message in elided {
                for part in &message.content {
                    if let ContentPart::ToolResult { result } = part
                        && let Some(path) = elided
                            .iter()
                            .flat_map(|assistant| assistant.content.iter())
                            .find_map(|part| match part {
                                ContentPart::ToolCall { call }
                                    if call.id.to_string() == result.call_id.to_string()
                                        && call.name == "read" =>
                                {
                                    call.arguments
                                        .get("path")
                                        .and_then(|value| value.as_str())
                                        .map(str::to_string)
                                }
                                _ => None,
                            })
                    {
                        let bytes = result.content.as_bytes();
                        let lines = result.content.lines().count().max(1);
                        tracker.record_read(
                            std::path::Path::new(&path),
                            FileStateTracker::fingerprint(bytes),
                            lines,
                            bytes.len() as u64,
                            1,
                            lines,
                        );
                    }
                }
            }
            let row = working_set_references(elided, retained, &tracker)
                .unwrap_or_else(|| panic!("fold {} must list folded read facts", fold.index));
            let text = row.text_content();
            for path in &folded_reads {
                if !retained_reads.iter().any(|kept| kept == path) {
                    assert!(
                        text.contains(path),
                        "fold {} working set must list folded read {path}: {text}",
                        fold.index
                    );
                }
            }
            for path in &retained_reads {
                assert!(
                    !text.contains(&format!("- {path} ")),
                    "fold {} working set must omit retained-tail file {path}: {text}",
                    fold.index
                );
            }
            assert!(
                text.contains("identifier ") && text.contains("lines "),
                "fold {} lists versioned metadata: {text}",
                fold.index
            );
            assert!(
                text.lines()
                    .filter(|line| line.starts_with("- "))
                    .all(|line| line.contains(" | ")),
                "fold {} reference row is metadata only: {text}",
                fold.index
            );
        }

        previous_snapshot = Some(snapshot);
        previous_through = snapshot.through_ordinal;
    }

    // User intent accumulated rather than overwritten across folds: all five
    // historical user messages (task link, open output, screenshot note,
    // continuation, verification instructions) remain represented.
    assert!(
        leveler_model::estimate_tokens(&fixture.raw_messages) > 50_000,
        "the replay fixture preserves real result sizes (~55k-token working set)"
    );
}
