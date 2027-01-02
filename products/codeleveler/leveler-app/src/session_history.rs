//! A session's past turns, replayed for a client that reopens it.
//!
//! The snapshot carries the conversation's text only. What a live client also
//! saw — tool rows and how they ended, children, verification, the turn's
//! terminal — lives in the durable event log. This projects that log through
//! the same [`EventBridge`] a live client received, so a reopened session reads
//! the way it did while it ran instead of a second, drifting dialect.

use std::collections::{HashMap, HashSet};

use leveler_client_protocol::{
    MessageId, RuntimeEvent, UiHistoryEntry, UiMessage, UiReviewReport, UiReviewSummary, UiRole,
};
use leveler_core::{SessionId, Timestamp, TurnId};
use leveler_engine::{EngineEvent, EventLog, TurnUsage};
use leveler_model::{ContentPart, Message, RuntimeNoticeKind, StoredImageRef, TranscriptOrigin};
use leveler_storage::{
    Database, EventRepository, MessageRepository, ModelRequestRepository, ReviewRepository,
    SessionRecapRepository, TurnRecord, TurnRepository,
};
use tokio::sync::broadcast;

use crate::AppError;
use crate::event_bridge::EventBridge;

/// The most recent turns a history carries; older turns are counted, not sent.
pub const HISTORY_TURNS_MAX: usize = 100;

/// One durable fact in time order: an engine event or a message the user sent.
enum Fact {
    Event(Box<EngineEvent>),
    /// A user message: its text, how many images it carried, the stored image
    /// refs a client can reopen, and the accepted input identity the runtime
    /// admitted it under (an append), if any.
    User(
        String,
        usize,
        Vec<leveler_model::StoredImageRef>,
        Option<MessageId>,
    ),
    /// Model context retained in history without opening a user-input boundary.
    Notice(String),
    /// A host-marked incomplete raw response; identity is its transcript row.
    PartialAssistant(MessageId, String),
    /// The durable review of the turn this fact sits in (`※ 回顾`).
    Recap(String),
    /// A `/review` notice row names a durable review, and says whether it
    /// announced the start or the settlement. The record time is the place the
    /// card occupied in this conversation; the review row is the authority for
    /// what the card says.
    ReviewNotice(String, RuntimeNoticeKind),
    /// The review row a notice named, projected by the same function a live
    /// client's summary uses. It places the execution card where the review
    /// was requested.
    Review(Box<UiReviewSummary>),
    /// The settlement's durable result: the same summary, plus the formal
    /// report when the row carries one. It places the report where the review
    /// finished.
    ReviewResult(Box<UiReviewSummary>, Option<Box<UiReviewReport>>),
}

/// The latest [`HISTORY_TURNS_MAX`] turns of a session, and how many older
/// turns were left out. Empty when the session has no durable turn and no
/// review notice — a client then keeps the snapshot's view. A session that
/// only ran a review is a conversation too: its command and result rows are
/// durable even though no turn was opened.
pub async fn load_session_history(
    db: &Database,
    session_id: &SessionId,
) -> Result<(Vec<UiHistoryEntry>, u32), AppError> {
    let repository = EventRepository::new(db);
    let mut headers = repository.headers(session_id).await?;
    let log = EventLog::new(db, session_id.clone());
    let cuts = log
        .conversation_cuts()
        .await
        .map_err(|error| AppError::Engine(error.to_string()))?;
    let restored = !cuts.is_empty();
    let discarded = log
        .discarded_conversation_turns(&cuts)
        .await
        .map_err(|error| AppError::Engine(error.to_string()))?;
    if restored {
        // Bound the replay only after cutting the abandoned ranges, so their
        // turns do not count against the retained conversation's history.
        headers.retain(|header| !cuts.discards(header.sequence));
    }
    let has_turns = headers
        .iter()
        .any(|header| header.event_type == "turn_started");
    // A review is not a turn, so its position lives in the message rows the
    // runtime wrote when it started and settled. Replaying those rows needs
    // the durable review the notice names; a notice whose row is gone draws
    // nothing. A session that ran only a review has no turn at all — its whole
    // conversation is those message rows, so this data is loaded before the
    // "no turns" answer can be given.
    let review_records = ReviewRepository::new(db)
        .list_for_session(session_id)
        .await
        .map_err(AppError::from)?;
    if !has_turns && review_records.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut review_rows: HashMap<String, UiReviewSummary> = HashMap::new();
    let mut review_reports: HashMap<String, UiReviewReport> = HashMap::new();
    for record in &review_records {
        let summary = match crate::interactive::review::summary_from_record(record) {
            Ok(summary) => summary,
            Err(error) => {
                tracing::warn!(
                    %error,
                    review_id = %record.id,
                    "could not project a review row for conversation replay"
                );
                continue;
            }
        };
        if summary.status.settled()
            && summary.report_source != leveler_client_protocol::UiReviewReportSource::None
        {
            match crate::interactive::review::report_from_record(record) {
                Ok(report) => {
                    review_reports.insert(summary.id.clone(), report);
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        review_id = %record.id,
                        "could not project a review report for conversation replay"
                    );
                }
            }
        }
        review_rows.insert(summary.id.clone(), summary);
    }
    // Group using ordering metadata first; old snapshots and tool payloads are
    // never materialized merely to discard their turns afterward.
    let mut groups = Vec::new();
    let mut settled = false;
    for header in &headers {
        if groups.is_empty()
            || header.event_type == "turn_started"
            || (settled && header.event_type == "compacted")
        {
            groups.push(header);
            settled = false;
        }
        if header.event_type == "task_finished" {
            settled = true;
        }
    }
    let omitted_before_load = groups.len().saturating_sub(HISTORY_TURNS_MAX);
    // A review-only session has no event group. Its conversation is the
    // message rows alone, and no event window needs loading.
    let (records, since) = match groups.get(omitted_before_load) {
        Some(first) => {
            let since = (omitted_before_load > 0 && parse_time(&first.created_at).is_some())
                .then_some(first.created_at.as_str());
            let records = if restored {
                let start = headers.partition_point(|header| header.sequence < first.sequence);
                let mut records = Vec::new();
                for range in
                    headers[start..].chunk_by(|left, right| left.sequence + 1 == right.sequence)
                {
                    records.extend(
                        repository
                            .load_window(
                                session_id,
                                range[0].sequence,
                                range[range.len() - 1].sequence,
                            )
                            .await?,
                    );
                }
                records
            } else {
                repository
                    .load_after(session_id, first.sequence - 1)
                    .await?
            };
            (records, since)
        }
        None => (Vec::new(), None),
    };
    let mut events = Vec::with_capacity(records.len());
    // A `turn_finished` row written before the usage projection existed has no
    // `usage` field. The model-request ledger is still the accounting
    // authority, so rebuild the projection from its rows instead of replaying
    // the turn as an unmeasured zero. New rows carry their own projection and
    // are left untouched.
    let mut request_rows: HashMap<String, Vec<leveler_storage::ModelRequestRecord>> =
        HashMap::new();
    for record in ModelRequestRepository::new(db)
        .load_for_session(session_id)
        .await
        .map_err(AppError::from)?
    {
        if let Some(turn_id) = &record.turn_id {
            request_rows
                .entry(turn_id.clone())
                .or_default()
                .push(record);
        }
    }
    for record in &records {
        if record
            .turn_id
            .as_ref()
            .is_some_and(|id| discarded.contains(id))
        {
            continue;
        }
        let mut event = EngineEvent::from_payload(&record.payload).map_err(|e| {
            AppError::Engine(format!(
                "corrupt authoritative event: session {} sequence {} type '{}': {e}",
                record.session_id, record.sequence, record.event_type
            ))
        })?;
        if let EngineEvent::TurnFinished { turn_id, usage, .. } = &mut event
            && usage.is_none()
            && let Some(rows) = request_rows.get(turn_id.as_str())
            && !rows.is_empty()
        {
            *usage = Some(TurnUsage::from_records(rows));
        }
        events.push((parse_time(&record.created_at), event));
    }
    // The message store is the ACTIVE MODEL CONTEXT, and `/compact` replaced
    // the turns before its cut with a single summary row. The conversation is
    // not the context: the user asked for a smaller next request, not for
    // their own words to leave a session they reopen. The accepted input of
    // every turn is still durable in its write-ahead turn row, which no epoch
    // cut touches, so re-project it here.
    let raw_messages: Vec<(Option<Timestamp>, u64, Fact)> = MessageRepository::new(db)
        .load_timed_since(session_id, since)
        .await
        .map_err(AppError::from)?
        .into_iter()
        .filter_map(|m| {
            let fact = transcript_fact(
                &m.payload,
                MessageId::new(format!("{session_id}-partial-{}", m.ordinal)),
                m.input_id.as_deref(),
            )?;
            Some((parse_time(&m.created_at), m.ordinal, fact))
        })
        .collect();
    // A compaction fold or epoch cut re-bases the reader's projection on its
    // snapshot. A turn-start snapshot refresh is not a re-base: it keeps the
    // inherited summary while the transcript still owns every row above its
    // watermark.
    let window = EpochWindow::of(events.iter().map(|(_, event)| event));
    let raw_inputs: Vec<(u64, InputIdentity)> = raw_messages
        .iter()
        .filter_map(|(_, ordinal, fact)| match fact {
            Fact::User(text, images, refs, _) => {
                Some((*ordinal, input_identity(text, *images, refs)))
            }
            _ => None,
        })
        .collect();
    let rebuild = rebuildable_turn_inputs(&events, db, session_id, &window, &raw_inputs).await?;
    // A fold keeps the task anchor verbatim in the model context. That row is
    // the same turn the write-ahead row rebuilds, so it must not be painted a
    // second time; only rows the fold installed (below its watermark) can be
    // the anchor's model-context copy.
    let mut rebuilt_inputs = rebuilt_input_counts(&events, &rebuild);
    let fold_watermark = window.rebased_watermark.unwrap_or(0);
    let retained_turns: HashSet<String> = if restored {
        events
            .iter()
            .filter_map(|(_, event)| match event {
                EngineEvent::TurnStarted { turn_id, .. } => Some(turn_id.to_string()),
                _ => None,
            })
            .collect()
    } else {
        HashSet::new()
    };
    // A session with no turn at all (a review-only conversation) is still a
    // replayable conversation. Anything else without a turn keeps the
    // snapshot's view.
    if !events
        .iter()
        .any(|(_, e)| matches!(e, EngineEvent::TurnStarted { .. }))
        && !raw_messages
            .iter()
            .any(|(_, _, fact)| matches!(fact, Fact::ReviewNotice(..)))
    {
        return Ok((Vec::new(), 0));
    }
    let messages: Vec<(Option<Timestamp>, Fact)> = raw_messages
        .into_iter()
        .filter_map(|(at, ordinal, fact)| {
            let fact = match fact {
                // The started notice is the execution record's place: the
                // review card stays where the person asked for it, and shows
                // the terminal it reached.
                Fact::ReviewNotice(id, RuntimeNoticeKind::AssessmentStarted) => {
                    Fact::Review(Box::new(review_rows.get(&id)?.clone()))
                }
                // The settled notice is the result's place: a new conversation
                // entry where the review finished, carrying the durable formal
                // report. Without its durable row there is nothing to draw.
                Fact::ReviewNotice(id, RuntimeNoticeKind::AssessmentReport) => {
                    let summary = review_rows.get(&id)?.clone();
                    Fact::ReviewResult(
                        Box::new(summary),
                        review_reports.get(&id).cloned().map(Box::new),
                    )
                }
                // Without its durable row there is no review to draw. The
                // notice is harness context, never a user message.
                Fact::ReviewNotice(id, _) => Fact::Review(Box::new(review_rows.get(&id)?.clone())),
                // The rebuilt turn row is the conversation's copy of this
                // input; the store's row is the same message kept as model
                // context by a fold. Paint it once, at the turn's own place.
                Fact::User(text, images, refs, _)
                    if ordinal < fold_watermark
                        && take_rebuilt_input(&mut rebuilt_inputs, &text, images, &refs) =>
                {
                    return None;
                }
                other => other,
            };
            Some((at, fact))
        })
        .collect();

    // Both logs are already ordered; merge them by record time without
    // reordering either one.
    let mut facts: Vec<(Option<Timestamp>, Fact)> =
        Vec::with_capacity(events.len() + messages.len());
    let mut messages = messages.into_iter().peekable();
    for (at, event) in events {
        while let Some((message_at, _)) = messages.peek() {
            if !matches!((message_at, at), (Some(m), Some(e)) if *m <= e) {
                break;
            }
            facts.push(messages.next().expect("peeked"));
        }
        // The input that opened a rebuilt turn takes the turn's own place in
        // the chronology: the durable `TurnStarted` names the turn, and the
        // turn row holds what the user accepted for it.
        let rebuilt = match &event {
            EngineEvent::TurnStarted { turn_id, .. } => rebuild.get(turn_id).cloned(),
            _ => None,
        };
        facts.push((at, Fact::Event(Box::new(event))));
        if let Some(message) = rebuilt {
            let (text, images, image_refs) = user_input(&message);
            facts.push((at, Fact::User(text, images, image_refs, None)));
        }
    }
    facts.extend(messages);
    // A settled turn's review is a replayable fact. It is NOT a transcript
    // row: it never enters a model request, and the message store (the next
    // request's context) must not carry it. Place it by its own record time so
    // it reads after the turn terminal it belongs to. A recap older than the
    // bounded history window is left out with the turn it belongs to.
    for recap in SessionRecapRepository::new(db)
        .load_for_session(session_id)
        .await
        .map_err(AppError::from)?
    {
        if restored && !retained_turns.contains(&recap.turn_id) {
            continue;
        }
        let at = parse_time(&recap.created_at);
        if let (Some(cutoff), Some(at)) = (since.and_then(parse_time), at)
            && at < cutoff
        {
            continue;
        }
        let position = facts
            .iter()
            .position(|(existing, _)| match (existing, at) {
                (Some(existing), Some(at)) => *existing > at,
                _ => false,
            })
            .unwrap_or(facts.len());
        facts.insert(position, (at, Fact::Recap(recap.text)));
    }

    // At-least-once notice delivery must not replay a second card or a second
    // report. Identity is the durable review id.
    let mut seen_reviews: HashSet<String> = HashSet::new();
    let mut seen_results: HashSet<String> = HashSet::new();
    facts.retain(|(_, fact)| match fact {
        Fact::Review(review) => seen_reviews.insert(review.id.clone()),
        Fact::ReviewResult(review, _) => seen_results.insert(review.id.clone()),
        _ => true,
    });

    project_resumed_deliveries(&mut facts);

    // A turn is everything from one TurnStarted to the next.
    //
    // A context epoch cut (`/compact`) is not part of the turn it follows: it
    // is written once that turn has already settled. Each group is replayed
    // through a bridge that publishes exactly one terminal and drops whatever
    // comes after it, so a compaction left in the settled group vanished from
    // every rebuilt conversation. It opens its own group instead — which is
    // what it is: the start of a new context epoch.
    let mut turns: Vec<Vec<(Option<Timestamp>, Fact)>> = vec![Vec::new()];
    let mut settled = false;
    for (at, fact) in facts {
        let opens_turn =
            matches!(&fact, Fact::Event(e) if matches!(**e, EngineEvent::TurnStarted { .. }));
        let after_a_settled_turn = settled
            && matches!(&fact, Fact::Event(e) if matches!(**e, EngineEvent::Compacted { .. }));
        if (opens_turn || after_a_settled_turn) && !turns.last().is_some_and(Vec::is_empty) {
            turns.push(Vec::new());
            settled = false;
        }
        if matches!(&fact, Fact::Event(e) if matches!(**e, EngineEvent::TaskFinished { .. })) {
            settled = true;
        }
        turns.last_mut().expect("one turn").push((at, fact));
    }
    let omitted = turns.len().saturating_sub(HISTORY_TURNS_MAX);

    let mut entries = Vec::new();
    for turn in turns.into_iter().skip(omitted) {
        replay_turn(turn, &mut entries);
    }
    Ok((entries, omitted_before_load.saturating_add(omitted) as u32))
}

/// A resumed delivery can span several turns, each with a fresh bridge.
/// Fold only a confirmed chain into its settling turn. This changes the
/// display copy, preserving all reasoning, terminals and durable messages.
fn project_resumed_deliveries(facts: &mut [(Option<Timestamp>, Fact)]) {
    use leveler_agent::executor::RuntimeInjectionKind;

    let mut parts: Vec<&mut String> = Vec::new();
    let mut continuing = false;
    let mut crossed_turn = false;
    for (_, fact) in facts {
        let event = match fact {
            Fact::Event(event) => event.as_mut(),
            Fact::User(..) | Fact::PartialAssistant(..) => {
                parts.clear();
                continuing = false;
                continue;
            }
            _ => continue,
        };
        match event {
            EngineEvent::TurnStarted { .. } => {
                crossed_turn = !parts.is_empty();
                continuing = false;
            }
            EngineEvent::RuntimeInjection { kind, .. }
                if kind == RuntimeInjectionKind::LengthContinuation.as_key() =>
            {
                continuing = true;
            }
            EngineEvent::AssistantMessage { text, .. } if !text.is_empty() => {
                if !continuing {
                    parts.clear();
                    crossed_turn = false;
                }
                parts.push(text);
                continuing = false;
            }
            EngineEvent::DeliveryCommitted { text, .. } => {
                if crossed_turn
                    && parts.len() > 1
                    && parts.iter().flat_map(|part| part.bytes()).eq(text.bytes())
                    && let Some(last) = parts.pop()
                {
                    for part in parts.drain(..) {
                        part.clear();
                    }
                    last.clone_from(text);
                }
                parts.clear();
                continuing = false;
            }
            EngineEvent::RuntimeInjection { kind, .. }
                if kind == RuntimeInjectionKind::LengthRecovery.as_key() =>
            {
                parts.clear();
                continuing = false;
            }
            EngineEvent::ToolCallStarted { .. } | EngineEvent::ToolCallFinished { .. } => {
                parts.clear();
                continuing = false;
            }
            _ => {}
        }
    }
}

/// The reason a model declared when it called `update_goal(status=blocked)`.
///
/// This is the same structured `summary` the forward path records as the
/// blocked stop detail. A call that is not a blocked declaration clears the
/// candidate, so an older summary cannot leak past a later goal update.
fn blocked_goal_summary(arguments: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    if value.get("status")?.as_str()? != "blocked" {
        return None;
    }
    let summary = value.get("summary")?.as_str()?.trim();
    (!summary.is_empty()).then(|| summary.to_string())
}

/// Project one turn through a fresh bridge — each turn has its own terminal,
/// and a bridge publishes exactly one.
fn replay_turn(turn: Vec<(Option<Timestamp>, Fact)>, entries: &mut Vec<UiHistoryEntry>) {
    let (sender, mut receiver) = broadcast::channel(256);
    let mut bridge = EventBridge::new(sender);
    let started = turn.iter().find_map(|(at, _)| *at);
    let mut tool_starts: HashMap<String, Timestamp> = HashMap::new();
    // A blocked terminal written before the forward path carried the reason
    // still has the model's structured `update_goal` call in this turn. Keep
    // the latest one; the terminal only uses it when it has no reason itself.
    let mut blocked_summary: Option<String> = None;
    let mut first = true;
    for (at, fact) in turn {
        let elapsed_ms = match (started, at) {
            (Some(start), Some(at)) => (at - start).num_milliseconds().max(0) as u64,
            _ => 0,
        };
        let produced = match fact {
            Fact::User(text, images, image_refs, input_id) => {
                bridge.user_input_boundary();
                vec![RuntimeEvent::UserMessageAdded {
                    message: UiMessage {
                        // An accepted append keeps the identity its admission
                        // answered with. A seed submit has no journal identity and
                        // keeps the historical fresh id.
                        id: input_id
                            .clone()
                            .unwrap_or_else(|| MessageId::new(leveler_core::new_uuid_string())),
                        role: UiRole::User,
                        text,
                        ordinal: None,
                        // The transcript row proves the input was consumed, which
                        // is the delivery state a reopened client must see.
                        kind: input_id
                            .map(|_| leveler_client_protocol::UiMessageKind::DeliveredInput),
                        images,
                        image_refs,
                    },
                }]
            }
            Fact::Notice(text) => vec![RuntimeEvent::UserMessageAdded {
                message: UiMessage {
                    id: MessageId::new(leveler_core::new_uuid_string()),
                    role: UiRole::User,
                    text,
                    ordinal: None,
                    kind: Some(leveler_client_protocol::UiMessageKind::RuntimeNotice),
                    images: 0,
                    image_refs: Vec::new(),
                },
            }],
            Fact::Recap(text) => vec![RuntimeEvent::AwaySummary { text }],
            // The card is the execution record at its request position; the
            // result is a separate entry at the settlement position.
            Fact::Review(summary) => vec![RuntimeEvent::ReviewStarted { review: *summary }],
            Fact::ReviewResult(summary, report) => {
                vec![RuntimeEvent::ReviewFinished {
                    review: *summary,
                    report,
                }]
            }
            // Resolved before replay; a bare id never reaches this point.
            Fact::ReviewNotice(..) => Vec::new(),
            Fact::PartialAssistant(id, text) => vec![
                RuntimeEvent::AssistantMessageStarted {
                    message_id: id.clone(),
                },
                RuntimeEvent::AssistantTextDelta {
                    message_id: id.clone(),
                    delta: text,
                },
                // Close only this persisted display block. This does not
                // complete the turn or convert incomplete output into an answer.
                RuntimeEvent::AssistantMessageCompleted { message_id: id },
            ],
            Fact::Event(mut event) => {
                if let EngineEvent::ToolCallStarted {
                    name, arguments, ..
                } = &*event
                    && name == "update_goal"
                {
                    blocked_summary = blocked_goal_summary(arguments);
                }
                if let EngineEvent::TaskFinished {
                    outcome, reason, ..
                } = &mut *event
                    && *outcome == leveler_lifecycle::TaskOutcome::Blocked
                    && reason.is_none()
                    && let Some(summary) = blocked_summary.take()
                {
                    *reason = Some(summary);
                }
                if let (
                    EngineEvent::ToolCallStarted {
                        call_id,
                        agent_id: None,
                        ..
                    },
                    Some(at),
                ) = (&*event, at)
                {
                    tool_starts.insert(call_id.clone(), at);
                }
                bridge.forward(*event);
                let mut out = Vec::new();
                while let Ok(event) = receiver.try_recv() {
                    out.push(event);
                }
                out
            }
        };
        for mut event in produced {
            if is_live_only(&event) {
                continue;
            }
            // The bridge times a call with a live clock; the durable record
            // times are the only clock a replay has.
            if let RuntimeEvent::ToolCallCompleted {
                id, duration_ms, ..
            } = &mut event
            {
                *duration_ms = match (tool_starts.get(id.as_str()), at) {
                    (Some(start), Some(end)) => (end - *start).num_milliseconds().max(0) as u64,
                    _ => 0,
                };
            }
            entries.push(UiHistoryEntry {
                at: at.map(|time| time.to_rfc3339()),
                turn_elapsed_ms: elapsed_ms,
                turn_start: std::mem::take(&mut first),
                event,
            });
        }
    }
}

/// Status-line chrome that described a moment, not a record of the turn.
fn is_live_only(event: &RuntimeEvent) -> bool {
    matches!(
        event,
        RuntimeEvent::TurnFinalizing { .. }
            | RuntimeEvent::TurnProgress { .. }
            | RuntimeEvent::AgentActivity { .. }
            | RuntimeEvent::CommandProgress { .. }
            | RuntimeEvent::TokenUsage { .. }
            | RuntimeEvent::Notification { .. }
    )
}

/// Completed assistant replies are already represented by canonical events.
/// Interrupted replies have only a raw row: replay that row as its own
/// display block, leaving the authoritative turn terminal unchanged. The host-owned JSON boolean,
/// never a phrase in the body, distinguishes this path from normal messages.
fn transcript_fact(payload: &str, id: MessageId, input_id: Option<&str>) -> Option<Fact> {
    if let Some((review_id, notice)) = review_notice(payload) {
        return Some(Fact::ReviewNotice(review_id, notice));
    }
    if let Some((text, images, image_refs)) = user_text(payload) {
        return Some(Fact::User(
            text,
            images,
            image_refs,
            input_id.map(MessageId::new),
        ));
    }
    if let Some(text) = context_notice_text(payload) {
        return Some(Fact::Notice(text));
    }
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    if value.get("incomplete").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let message: leveler_model::Message = serde_json::from_value(value).ok()?;
    if message.role != leveler_model::Role::Assistant {
        return None;
    }
    let text = message.text_content();
    (!text.is_empty()).then_some(Fact::PartialAssistant(id, text))
}

/// The review ids whose settlement was recorded as a durable conversation
/// notice.
///
/// That notice is what makes a settled report a delivered conversation
/// result. A review row written before the result-message mechanism has the
/// same terminal fields but no notice, so it keeps the legacy inline card.
pub(crate) async fn settled_review_ids(
    db: &Database,
    session_id: &SessionId,
) -> Result<HashSet<String>, AppError> {
    let payloads = MessageRepository::new(db)
        .review_settled_notice_payloads(session_id)
        .await
        .map_err(AppError::from)?;
    Ok(payloads
        .iter()
        .filter_map(|payload| match review_notice(payload) {
            Some((id, RuntimeNoticeKind::AssessmentReport)) => Some(id),
            _ => None,
        })
        .collect())
}

/// The review id and notice kind a runtime review notice names.
///
/// The body is written by this runtime for this purpose, and the id line is
/// its stable field. The header text alone is not enough: legacy runtime
/// notices are user-transport rows too, and only these two kinds name a
/// durable review.
fn review_notice(payload: &str) -> Option<(String, RuntimeNoticeKind)> {
    let message: Message = serde_json::from_str(payload).ok()?;
    let Some(TranscriptOrigin::RuntimeNotice { notice }) = message.origin.as_ref() else {
        return None;
    };
    if !matches!(
        notice,
        RuntimeNoticeKind::AssessmentStarted | RuntimeNoticeKind::AssessmentReport
    ) {
        return None;
    }
    let text = message.text_content();
    let id = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("- review_id:"))?
        .trim();
    (!id.is_empty() && id.len() <= 128 && id.starts_with("review-"))
        .then(|| (id.to_string(), *notice))
}

/// The text of a message the user sent. Runtime notices and compaction
/// summaries are user-role context the runtime wrote; the events already
/// show what they describe.
fn user_text(payload: &str) -> Option<(String, usize, Vec<leveler_model::StoredImageRef>)> {
    let message: leveler_model::Message = serde_json::from_str(payload).ok()?;
    if message.role != leveler_model::Role::User {
        return None;
    }
    // The user transport role is how the model receives a protocol repair.
    // Origin, not the role and not the sentence, says the person did not write it.
    if message.is_protocol_repair() {
        return None;
    }
    // Runtime and domain notices are context, never the person's input. Origin
    // says so for every row written with one; the header and prefix checks
    // below still cover legacy rows and compaction summaries.
    if matches!(
        message.origin.as_ref(),
        Some(
            TranscriptOrigin::RuntimeNotice { .. }
                | TranscriptOrigin::DomainNotice { .. }
                | TranscriptOrigin::BackgroundTaskResults { .. }
        )
    ) {
        return None;
    }
    // A compaction summary is user-role context the runtime wrote. The durable
    // origin is authoritative; the text check below still covers legacy rows
    // and summaries that were re-wrapped by a later fold (the engine
    // breadcrumb may precede the `/compact` prefix).
    if matches!(
        message.origin.as_ref(),
        Some(leveler_model::TranscriptOrigin::CompactionSummary { .. })
    ) {
        return None;
    }
    let (text, images, image_refs) = user_input(&message);
    let first = text.lines().next().unwrap_or("").trim_end();
    // A message that was only a picture has no text; replaying it as nothing
    // is how a reopened session lost the turn.
    if (text.trim().is_empty() && images == 0)
        || leveler_client_protocol::is_compaction_summary_text(&text)
        || leveler_agent::RUNTIME_NOTICE_HEADERS.contains(&first)
    {
        return None;
    }
    Some((text, images, image_refs))
}

/// A background result delivered to the model and an imported briefing are
/// context in the trace. Neither is a prompt or a new user-input boundary.
fn context_notice_text(payload: &str) -> Option<String> {
    let message: Message = serde_json::from_str(payload).ok()?;
    if message.role != leveler_model::Role::User {
        return None;
    }
    match message.origin.as_ref()? {
        TranscriptOrigin::BackgroundTaskResults { .. } => Some(message.text_content()),
        TranscriptOrigin::RuntimeNotice {
            notice: RuntimeNoticeKind::ImportedContext,
        } => {
            let text = message.text_content();
            text.starts_with(crate::foreign_import::BRIEFING_HEADER)
                .then_some(text)
        }
        _ => None,
    }
}

/// What a user-authored message carries: its text and how many images.
fn user_input(message: &Message) -> (String, usize, Vec<leveler_model::StoredImageRef>) {
    let images = message
        .content
        .iter()
        .filter(|part| matches!(part, ContentPart::Image { .. }))
        .count();
    (
        message.text_content(),
        images,
        crate::session_projection::stored_image_refs(message),
    )
}

/// Which positions in the durable log a reopen rebuilds from the write-ahead
/// turn rows instead of the message store.
///
/// Two epoch cuts replace the transcript, and they mean opposite things:
///
/// - `/compact` installs the compaction summary as the model-visible context.
///   The conversation is re-based on it, so the turns before the cut keep
///   their place in the conversation even though their transcript rows are
///   gone — this is the window a reopen rebuilds.
/// - `/clear` (and a restore all the way back to the start) installs an EMPTY
///   context at transcript watermark zero. The user told us to start over, so
///   the turns that cut removed never come back, however durable their turn
///   rows are.
///
/// A checkpoint restore to a real position installs an empty context at a
/// non-zero watermark: the transcript keeps the prefix it rolled back to and
/// stays the authority, so it is neither a re-base nor a drop.
///
/// A snapshot that carries an inherited compaction summary is not by itself a
/// re-base. The runtime refreshes the folded context's snapshot at the start
/// of later turns (when the folded context plus the tail fits), and that
/// refresh keeps the same summary while the transcript still owns every row
/// above its watermark. Only a snapshot written for a compaction commit or an
/// epoch cut re-bases the conversation.
#[derive(Default)]
struct EpochWindow {
    /// The last fold/cut snapshot that re-based the visible conversation.
    rebased_at: Option<usize>,
    /// Transcript watermark of that snapshot: rows below it belong to the
    /// folded context it replaced.
    rebased_watermark: Option<u64>,
    /// The turn still open when that snapshot landed. A pre-request fold
    /// writes its snapshot before the turn's own input row; that input is
    /// above the watermark and must stay its single transcript row.
    open_turn_at_rebase: Option<usize>,
    /// The last cut that emptied the conversation outright.
    dropped_at: Option<usize>,
}

impl EpochWindow {
    fn of<'a>(events: impl Iterator<Item = &'a EngineEvent>) -> Self {
        let mut window = Self::default();
        let mut compaction_record = false;
        let mut open_turn = None;
        for (index, event) in events.enumerate() {
            match event {
                EngineEvent::TurnStarted { .. } => {
                    compaction_record = false;
                    open_turn = Some(index);
                }
                EngineEvent::TaskFinished { .. } => {
                    compaction_record = false;
                    open_turn = None;
                }
                EngineEvent::Compacted { .. } | EngineEvent::ContextCompaction { .. } => {
                    compaction_record = true;
                }
                EngineEvent::ContextSnapshot {
                    messages,
                    through_ordinal: Some(watermark),
                } => {
                    let carries_summary = messages.iter().any(|message| {
                        matches!(
                            message.origin,
                            Some(TranscriptOrigin::CompactionSummary { .. })
                        )
                    });
                    if carries_summary && compaction_record {
                        window.rebased_at = Some(index);
                        window.rebased_watermark = Some(*watermark);
                        window.open_turn_at_rebase = open_turn;
                    } else if messages.is_empty() && *watermark == 0 {
                        window.dropped_at = Some(index);
                    }
                    compaction_record = false;
                }
                _ => {
                    compaction_record = false;
                }
            }
        }
        window
    }

    /// Is the turn at `at` inside the conversation the last re-base left
    /// behind? Turns before a re-base lost their rows to it; turns before a
    /// `/clear` are gone by the user's own instruction.
    fn rebuilds(&self, at: usize) -> bool {
        self.rebased_at.is_some_and(|rebased| at < rebased)
            && self.dropped_at.is_none_or(|dropped| at > dropped)
    }
}

/// The identity of one user input in the conversation projection.
type InputIdentity = (String, usize, String);

fn input_identity(text: &str, images: usize, refs: &[StoredImageRef]) -> InputIdentity {
    (
        text.to_string(),
        images,
        serde_json::to_string(refs).unwrap_or_default(),
    )
}

/// Accepted inputs the write-ahead turn rows re-project, counted by identity.
fn rebuilt_input_counts(
    events: &[(Option<Timestamp>, EngineEvent)],
    rebuild: &HashMap<TurnId, Message>,
) -> HashMap<InputIdentity, usize> {
    let mut counts = HashMap::new();
    for (_, event) in events {
        let EngineEvent::TurnStarted { turn_id, .. } = event else {
            continue;
        };
        let Some(message) = rebuild.get(turn_id) else {
            continue;
        };
        let (text, images, refs) = user_input(message);
        *counts
            .entry(input_identity(&text, images, &refs))
            .or_default() += 1;
    }
    counts
}

/// Consume one re-projected input if the store's copy is the same message.
fn take_rebuilt_input(
    counts: &mut HashMap<InputIdentity, usize>,
    text: &str,
    images: usize,
    refs: &[StoredImageRef],
) -> bool {
    let identity = input_identity(text, images, refs);
    match counts.get_mut(&identity) {
        Some(count) if *count > 0 => {
            *count -= 1;
            true
        }
        _ => false,
    }
}

/// The accepted input of every turn the message store no longer carries, keyed
/// by the turn that accepted it. Empty when the store still holds the visible
/// conversation — the common case, and the only one where nothing is rebuilt.
async fn rebuildable_turn_inputs(
    events: &[(Option<Timestamp>, EngineEvent)],
    db: &Database,
    session_id: &SessionId,
    window: &EpochWindow,
    raw_inputs: &[(u64, InputIdentity)],
) -> Result<HashMap<TurnId, Message>, AppError> {
    if window.rebased_at.is_none() {
        return Ok(HashMap::new());
    }
    let turn_ids: Vec<String> = events
        .iter()
        .filter_map(|(_, event)| match event {
            EngineEvent::TurnStarted { turn_id, .. } => Some(turn_id.to_string()),
            _ => None,
        })
        .collect();
    let turns = TurnRepository::new(db)
        .list_by_ids(session_id, &turn_ids)
        .await
        .map_err(AppError::from)?;
    let inputs: HashMap<&str, &TurnRecord> = turns
        .iter()
        .filter(|turn| matches!(turn.kind.as_str(), "user" | "chat"))
        .map(|turn| (turn.id.as_str(), turn))
        .collect();
    let mut rebuild = HashMap::new();
    for (index, (_, event)) in events.iter().enumerate() {
        let EngineEvent::TurnStarted { turn_id, .. } = event else {
            continue;
        };
        if !window.rebuilds(index) {
            continue;
        }
        let Some(payload) = inputs
            .get(turn_id.as_str())
            .and_then(|turn| turn.payload.as_deref())
        else {
            continue;
        };
        // A fresh turn always wrote a versioned write-ahead input, so a
        // payload this boundary cannot read is corruption of the accepted
        // request — never silently a turn without its question.
        let message = decode_input(payload, session_id, turn_id)?;
        if let Some(message) = message {
            // A pre-request fold runs before the new turn's input row is
            // appended, so that row sits at or above the rebase watermark and
            // is already the transcript's own copy. Rebuilding it as well
            // would paint the same accepted input twice.
            if window.open_turn_at_rebase == Some(index)
                && let Some(watermark) = window.rebased_watermark
            {
                let (text, images, refs) = user_input(&message);
                let identity = input_identity(&text, images, &refs);
                let still_in_transcript = raw_inputs
                    .iter()
                    .any(|(ordinal, row)| *ordinal >= watermark && row == &identity);
                if still_in_transcript {
                    continue;
                }
            }
            rebuild.insert(turn_id.clone(), message);
        }
    }
    Ok(rebuild)
}

/// The turn's accepted input, or `None` for a continuation that legitimately
/// carries no new message.
fn decode_input(
    payload: &str,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Option<Message>, AppError> {
    leveler_engine::decode_turn_initiating_message_opt(payload).map_err(|error| {
        AppError::Engine(format!(
            "corrupt turn input: session {} turn {}: {error}",
            session_id.as_str(),
            turn_id.as_str()
        ))
    })
}

/// A record time as written (RFC 3339); `None` when unreadable.
fn parse_time(text: &str) -> Option<Timestamp> {
    text.parse::<Timestamp>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use leveler_client_protocol::UiCommandStop;
    use leveler_core::{Timestamp, TurnId, now};
    use leveler_engine::{EngineEvent, TurnKind};
    use leveler_lifecycle::{StopReason, TaskOutcome};
    use leveler_model::{Message, ProtocolRepairKind, Role, RuntimeNoticeKind, TranscriptOrigin};
    use leveler_storage::{
        EventRepository, EventStore, MessageRepository, NewReview, ReviewFinish, ReviewRepository,
        SessionRecord, SessionRepository, TurnRepository,
    };
    use sha2::Digest;

    #[test]
    fn background_result_origin_replays_as_context_without_starting_a_user_turn() {
        for text in ["Background task terminal result: {}", "任务完成"] {
            let fact = |origin| {
                let payload =
                    serde_json::to_string(&Message::user(text.to_owned(), origin)).unwrap();
                transcript_fact(&payload, MessageId::new("row".to_owned()), None)
            };
            let background = TranscriptOrigin::BackgroundTaskResults {
                task_ids: vec!["bg-1".to_string()],
            };
            assert!(matches!(fact(background), Some(Fact::Notice(body)) if body == text));
            assert!(
                matches!(fact(TranscriptOrigin::UserInput), Some(Fact::User(body, ..)) if body == text)
            );
        }
    }

    #[test]
    fn domain_notices_never_replay_as_user_input() {
        for text in ["[BOT INTERNAL EVENT] ready", "工作完成", "ordinary text"] {
            let payload =
                |origin| serde_json::to_string(&Message::user(text.to_owned(), origin)).unwrap();
            let notice = TranscriptOrigin::DomainNotice {
                tag: "codeleveler.bot_worker_event"
                    .to_string()
                    .try_into()
                    .unwrap(),
            };
            assert!(user_text(&payload(notice)).is_none());
            assert_eq!(
                user_text(&payload(TranscriptOrigin::UserInput)).unwrap().0,
                text
            );
        }
    }

    #[test]
    fn replayed_steer_ends_an_empty_continuation_before_the_next_answer() {
        let assistant = |text: &str| {
            Fact::Event(Box::new(EngineEvent::AssistantMessage {
                text: text.to_string(),
                reasoning: Vec::new(),
            }))
        };
        let mut entries = Vec::new();
        replay_turn(
            vec![
                (None, assistant("old")),
                (
                    None,
                    Fact::Event(Box::new(EngineEvent::RuntimeInjection {
                        kind: "length_continuation".into(),
                        role: "user".into(),
                        model_step: 2,
                        forces_continuation: true,
                    })),
                ),
                (
                    None,
                    Fact::User(
                        "new instruction".into(),
                        0,
                        Vec::new(),
                        Some(MessageId::new("steer")),
                    ),
                ),
                (None, assistant("new")),
            ],
            &mut entries,
        );
        let ids: Vec<_> = entries
            .iter()
            .filter_map(|entry| match &entry.event {
                RuntimeEvent::AssistantTextDelta { message_id, .. } => Some(message_id),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[tokio::test]
    async fn resumed_delivery_replays_as_one_answer_in_its_settling_turn() {
        let (db, sid) = session().await;
        let start = || EngineEvent::TurnStarted {
            turn_id: TurnId::generate(),
            kind: TurnKind::Chat,
        };
        let assistant = |text: &str| EngineEvent::AssistantMessage {
            text: text.into(),
            reasoning: vec![],
        };
        let continuation = || EngineEvent::RuntimeInjection {
            kind: "length_continuation".into(),
            role: "user".into(),
            model_step: 1,
            forces_continuation: true,
        };
        for fact in [
            start(),
            assistant("LEFT/"),
            start(),
            continuation(),
            assistant("\n"),
            start(),
            continuation(),
            assistant("RIGHT"),
            EngineEvent::DeliveryCommitted {
                text: "LEFT/\nRIGHT".into(),
                stop: StopReason::Answered,
                model_steps: 1,
                modified_files: vec![],
                verification: None,
                transcript_ordinal: Some(6),
            },
        ] {
            event(&db, &sid, now(), fact).await;
        }
        let (history, _) = load_session_history(&db, &sid).await.unwrap();
        let visible: Vec<_> = history
            .iter()
            .filter_map(|row| match &row.event {
                RuntimeEvent::AssistantTextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(visible, ["LEFT/\nRIGHT"]);
    }

    #[tokio::test]
    async fn a_legacy_turn_terminal_rebuilds_usage_from_the_request_ledger() {
        let (db, sid) = session().await;
        let t0 = now();
        // `model_requests.turn_id` is a foreign key into the durable turn row.
        let turn = TurnRepository::new(&db)
            .start(&sid, "chat", None, t0)
            .await
            .unwrap();
        let turn_id = TurnId::new(turn.id);
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        // A terminal persisted before the event carried its usage projection.
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::TurnFinished {
                turn_id: turn_id.clone(),
                outcome: leveler_lifecycle::TurnOutcome::Completed,
                stop_reason: "Completed".into(),
                stop: Some(StopReason::Completed),
                model_steps: 2,
                modified_files: Vec::new(),
                usage: None,
            },
        )
        .await;
        for (input, output, cached) in [
            (1_000_u64, 100_u64, Some(900_u64)),
            (2_000, 200, Some(1_800)),
        ] {
            ModelRequestRepository::new(&db)
                .insert(&leveler_storage::ModelRequestRecord {
                    budget_scope: None,
                    estimated_tokens: None,
                    id: leveler_core::EventId::generate().into_inner(),
                    provider_request_id: None,
                    session_id: sid.clone(),
                    provider: "deepseek".into(),
                    model: "m".into(),
                    input_tokens: input,
                    output_tokens: output,
                    cached_input_tokens: cached,
                    reasoning_tokens: None,
                    projected_input_tokens: None,
                    projected_reasoning_tokens: None,
                    cost_usd_micros: None,
                    agent_id: None,
                    finish_reason: Some("stop".into()),
                    error_kind: None,
                    error_detail: None,
                    turn_id: Some(turn_id.as_str().to_string()),
                    latency_ms: None,
                    attempt_ms: None,
                    connect_ms: None,
                    ttft_ms: None,
                    max_event_gap_ms: None,
                    retry_count: 0,
                    kind: leveler_storage::ModelCallKind::Round,
                    created_at: t0,
                    reasoning_effort: None,
                })
                .await
                .unwrap();
        }

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let usage = entries
            .iter()
            .find_map(|entry| match &entry.event {
                RuntimeEvent::TurnUsage { usage } => Some(usage.clone()),
                _ => None,
            })
            .expect("the legacy terminal replays the ledger projection");
        assert_eq!(
            (
                usage.requests,
                usage.input_tokens,
                usage.output_tokens,
                usage.cached_input_tokens
            ),
            (2, 3_000, 300, Some(2_700)),
            "the replay reads each durable request once, not a client-side sum"
        );
    }

    /// A blocked terminal written before the reason was projected into the
    /// durable terminal still has its structured cause: the `update_goal` call
    /// that declared the block. Replay joins the two authoritative records
    /// instead of showing a generic fallback for a reason the runtime has.
    #[tokio::test]
    async fn a_legacy_blocked_terminal_recovers_the_declared_reason() {
        let (db, sid) = session().await;
        let t0 = now();
        let turn_id = TurnId::generate();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(10),
            EngineEvent::ToolCallStarted {
                call_id: "c-goal".into(),
                name: "update_goal".into(),
                arguments: serde_json::json!({
                    "status": "blocked",
                    "summary": "dead-letter and seat journeys lack environment data",
                    "next_step": "retry after seeding",
                    "deliver_answer": true,
                })
                .to_string(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(20),
            EngineEvent::ToolCallFinished {
                call_id: "c-goal".into(),
                name: "update_goal".into(),
                is_error: false,
                preview: "Goal blocked.".into(),
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        )
        .await;
        // The audited historical row: typed stop present, reason null.
        event(
            &db,
            &sid,
            t0 + ms(30),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Blocked,
                reason: None,
                failure: None,
                stop: Some(StopReason::Blocked),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let reason = entries
            .iter()
            .find_map(|entry| match &entry.event {
                RuntimeEvent::TurnBlocked { reason } => Some(reason.clone()),
                _ => None,
            })
            .expect("the blocked terminal replays");
        assert_eq!(
            reason, "dead-letter and seat journeys lack environment data",
            "the model's structured block summary is the reason the forward path records"
        );
    }

    /// A terminal that already carries the runtime's own reason is complete;
    /// the model's call summary must not override it.
    #[tokio::test]
    async fn an_explicit_blocked_reason_is_not_replaced_by_the_call_summary() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(10),
            EngineEvent::ToolCallStarted {
                call_id: "c-goal".into(),
                name: "update_goal".into(),
                arguments: serde_json::json!({
                    "status": "blocked",
                    "summary": "model summary",
                })
                .to_string(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(30),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Blocked,
                reason: Some("runtime recorded reason".into()),
                failure: None,
                stop: Some(StopReason::Blocked),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let reason = entries
            .iter()
            .find_map(|entry| match &entry.event {
                RuntimeEvent::TurnBlocked { reason } => Some(reason.clone()),
                _ => None,
            })
            .expect("the blocked terminal replays");
        assert_eq!(reason, "runtime recorded reason");
    }

    #[tokio::test]
    async fn execution_timing_replays_from_durable_facts_without_a_wall_clock() {
        let (db, sid) = session().await;
        let t = now();
        event(
            &db,
            &sid,
            t,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        for (when, fact) in [
            (
                t + ms(10),
                EngineEvent::ToolCallStarted {
                    call_id: "a".into(),
                    name: "run_command".into(),
                    arguments: "{}".into(),
                    parallel: false,
                    risk: None,
                    agent_id: None,
                    model_step: Some(1),
                },
            ),
            (
                t + ms(20),
                EngineEvent::ToolExecutionTiming {
                    clock_id: "turn".into(),
                    call_id: "a".into(),
                    agent_id: None,
                    started_ms: 5000,
                    elapsed_ms: 0,
                    finished: false,
                },
            ),
            // A wall-clock adjustment must not alter a recorded monotonic duration.
            (
                t - chrono::Duration::seconds(60),
                EngineEvent::ToolExecutionTiming {
                    clock_id: "turn".into(),
                    call_id: "a".into(),
                    agent_id: None,
                    started_ms: 5000,
                    elapsed_ms: 72_000,
                    finished: true,
                },
            ),
            (
                t,
                EngineEvent::ToolCallFinished {
                    call_id: "a".into(),
                    name: "run_command".into(),
                    is_error: true,
                    preview: "failed".into(),
                    agent_id: None,
                    applied_diff: None,
                    exit_code: Some(1),
                    stop: None,
                },
            ),
        ] {
            event(&db, &sid, when, fact).await;
        }
        for _ in 0..2 {
            let (entries, _) = load_session_history(&db, &sid).await.unwrap();
            let times: Vec<_> = entries
                .iter()
                .filter_map(|entry| match &entry.event {
                    RuntimeEvent::ToolTimingUpdated { timing, .. } => Some(timing.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                times,
                [
                    leveler_client_protocol::UiToolTiming {
                        clock_id: "turn".into(),
                        started_ms: 5000,
                        elapsed_ms: 0,
                        finished: false
                    },
                    leveler_client_protocol::UiToolTiming {
                        clock_id: "turn".into(),
                        started_ms: 5000,
                        elapsed_ms: 72_000,
                        finished: true
                    }
                ]
            );
        }
    }

    #[tokio::test]
    async fn an_acknowledged_crash_marker_replays_without_a_failed_tool_terminal() {
        // Histories written before the Unknown distinction existed encode the
        // user's acknowledgement as `ToolCallFinished { is_error: true }`.
        // Replaying that row as a failure would rewrite what the user saw.
        let (db, sid) = session().await;
        let t0 = now();
        let turn_id = TurnId::generate();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(10),
            EngineEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                arguments: "{}".into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(20),
            EngineEvent::ToolCallFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                is_error: true,
                preview: leveler_engine::USER_ACKNOWLEDGED_CRASH_PREVIEW.into(),
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(30),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Interrupted,
                reason: Some("runtime stopped".into()),
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        // Load twice: replay must be stable and must not invent a terminal.
        for _ in 0..2 {
            let (entries, _) = load_session_history(&db, &sid).await.unwrap();
            assert!(
                entries.iter().any(|entry| matches!(
                    &entry.event,
                    RuntimeEvent::ToolCallStarted { id, .. } if id.as_str() == "c1"
                )),
                "the interrupted call must still replay"
            );
            assert!(
                !entries.iter().any(|entry| matches!(
                    &entry.event,
                    RuntimeEvent::ToolCallCompleted { id, .. } if id.as_str() == "c1"
                )),
                "an acknowledged unknown outcome has no terminal fact to replay"
            );
        }
    }

    /// The answered-question record is rebuilt from the clarification tool
    /// call, so the durable source of both halves must keep the storage
    /// redaction contract: a secret in the question or the answer is scrubbed
    /// before it can re-appear after a resume.
    #[tokio::test]
    async fn a_clarification_record_replays_from_redacted_durable_data() {
        let (db, sid) = session().await;
        let t0 = now();
        let secret = "hunter2-summary-secret";
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(10),
            EngineEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "request_user_input".into(),
                arguments: serde_json::json!({
                    "question": format!("连接串用哪个？ password: {secret}"),
                    "options": ["主库"],
                })
                .to_string(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(20),
            EngineEvent::ToolCallFinished {
                call_id: "c1".into(),
                name: "request_user_input".into(),
                is_error: false,
                preview: format!("密码 password: {secret}"),
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(30),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        for _ in 0..2 {
            let (entries, _) = load_session_history(&db, &sid).await.unwrap();
            let serialized = serde_json::to_string(&entries).unwrap();
            assert!(
                !serialized.contains(secret),
                "the durable record leaked a secret: {serialized}"
            );
            assert!(
                entries.iter().any(|entry| matches!(
                    &entry.event,
                    RuntimeEvent::ToolCallStarted { id, arguments, .. }
                        if id.as_str() == "c1" && arguments.contains("[REDACTED]")
                )),
                "the question's redacted record must replay: {entries:#?}"
            );
            assert!(
                entries.iter().any(|entry| matches!(
                    &entry.event,
                    RuntimeEvent::ToolCallCompleted { id, preview, .. }
                        if id.as_str() == "c1" && preview.contains("[REDACTED]")
                )),
                "the answer's redacted record must replay: {entries:#?}"
            );
        }
    }

    /// A legacy session row stored the diagnostic inside the question tool's
    /// preview. Replaying the durable turn projects the structured answer row
    /// instead, while a row without that structured source stays unchanged.
    #[tokio::test]
    async fn a_legacy_question_preview_replays_without_diagnostic_text() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(10),
            EngineEvent::ToolCallStarted {
                call_id: "q1".into(),
                name: "request_user_input".into(),
                arguments: serde_json::json!({
                    "questions": [{
                        "header": "拉取方式",
                        "kind": "single",
                        "question": "本地有未提交改动，你希望如何处理？",
                        "options": [{"question": "stash"}, {"question": "commit"}, {"question": "discard"}],
                    }],
                })
                .to_string(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(20),
            EngineEvent::ClarificationRequested {
                id: leveler_core::ClarificationId::new("req-1"),
                question: "拉取方式".into(),
                options: Vec::new(),
                call_id: "q1".into(),
                tool: "request_user_input".into(),
                questions: Vec::new(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(30),
            EngineEvent::ClarificationAnswered {
                id: leveler_core::ClarificationId::new("req-1"),
                answer: "拉取方式: mrge吧".into(),
                images: Vec::new(),
                outcome: "answered".into(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(40),
            EngineEvent::ToolCallFinished {
                call_id: "q1".into(),
                name: "request_user_input".into(),
                is_error: false,
                preview: "拉取方式: mrge吧\n\nNote: 1 question field(s) were adjusted: \
                          questions[0] had 3 non-string option(s) removed."
                    .into(),
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(50),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let preview = entries
            .iter()
            .find_map(|entry| match &entry.event {
                RuntimeEvent::ToolCallCompleted { id, preview, .. } if id.as_str() == "q1" => {
                    Some(preview.clone())
                }
                _ => None,
            })
            .expect("the answered question replays to the client");
        assert_eq!(preview, "拉取方式: mrge吧");
        assert!(!preview.contains("Note:"), "{preview}");
    }

    async fn session() -> (Database, SessionId) {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "history", "m/x", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        (db, sid)
    }

    async fn event(db: &Database, sid: &SessionId, at: Timestamp, ev: EngineEvent) {
        let (ty, payload) = ev.to_row().unwrap();
        db.append(sid, None, &ty, &payload, at).await.unwrap();
    }

    async fn user(db: &Database, sid: &SessionId, at: Timestamp, text: &str) {
        let payload = serde_json::to_string(&Message::text(Role::User, text)).unwrap();
        MessageRepository::new(db)
            .append(sid, &[payload], at)
            .await
            .unwrap();
    }

    fn ms(n: i64) -> std::time::Duration {
        std::time::Duration::from_millis(n as u64)
    }

    async fn turn(db: &Database, sid: &SessionId, t0: Timestamp, ask: &str, answer: &str) {
        event(
            db,
            sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(db, sid, t0 + ms(10), ask).await;
        event(
            db,
            sid,
            t0 + ms(1000),
            EngineEvent::AssistantMessage {
                text: answer.into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            db,
            sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;
    }

    /// The two conversation rows `/review` writes: the user's command and the
    /// runtime's structured notice. They are ordinary message rows, so their
    /// record time is the position the review occupied in the conversation.
    async fn review_notice(
        db: &Database,
        sid: &SessionId,
        at: Timestamp,
        review_id: &str,
        kind: RuntimeNoticeKind,
    ) {
        let header = match kind {
            RuntimeNoticeKind::AssessmentStarted => "## Review started",
            RuntimeNoticeKind::AssessmentReport => "## Review settled",
            other => panic!("not a review notice: {other:?}"),
        };
        let payload = serde_json::to_string(&Message::user(
            format!("{header}\n\n- review_id: {review_id}\n- status: running\n"),
            TranscriptOrigin::RuntimeNotice { notice: kind },
        ))
        .unwrap();
        MessageRepository::new(db)
            .append(sid, &[payload], at)
            .await
            .unwrap();
    }

    async fn review_row(db: &Database, sid: &SessionId, id: &str, at: Timestamp, status: &str) {
        ReviewRepository::new(db)
            .create(&NewReview {
                id,
                session_id: sid,
                focus: "审查账单授权边界",
                scope_json: r#"{"kind":"workspace"}"#,
                model: "m/x",
                status,
                source_session_id: Some(sid.as_str()),
                source_turn_id: None,
                created_at: at,
            })
            .await
            .unwrap();
    }

    /// A review is not a turn, so the turn log alone cannot place its card.
    /// The durable `ReviewStarted` notice IS a session message: replaying it
    /// at its own record time is what keeps a reopened conversation in the
    /// order it actually happened.
    #[tokio::test]
    async fn review_notices_replay_at_their_own_conversation_position() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "先看账单", "看完了").await;
        let at_review = t0 + ms(5_000);
        let command =
            serde_json::to_string(&Message::user_input("/review @workspace 审查账单授权边界"))
                .unwrap();
        MessageRepository::new(&db)
            .append(&sid, &[command], at_review)
            .await
            .unwrap();
        review_notice(
            &db,
            &sid,
            at_review + ms(1),
            "review-placed",
            RuntimeNoticeKind::AssessmentStarted,
        )
        .await;
        review_row(&db, &sid, "review-placed", at_review, "running").await;
        turn(&db, &sid, t0 + ms(10_000), "第二个问题", "第二个回答").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let position = |needle: &str| {
            entries
                .iter()
                .position(|entry| match &entry.event {
                    RuntimeEvent::UserMessageAdded { message } => message.text == needle,
                    RuntimeEvent::ReviewStarted { review } => review.id == needle,
                    _ => false,
                })
                .unwrap_or_else(|| panic!("missing replay fact `{needle}`"))
        };
        let first = position("先看账单");
        let review = position("review-placed");
        let second = position("第二个问题");
        assert!(
            first < review && review < second,
            "the review card must keep its own place: first={first} review={review} second={second}"
        );
    }

    /// The started and settled notices are two rows for one review: one
    /// execution record where it was requested, one result where it finished.
    /// At-least-once notice delivery must not draw either twice.
    #[tokio::test]
    async fn both_review_notices_replay_as_one_card_and_one_result() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "先看账单", "看完了").await;
        let at_review = t0 + ms(5_000);
        review_notice(
            &db,
            &sid,
            at_review,
            "review-once",
            RuntimeNoticeKind::AssessmentStarted,
        )
        .await;
        for at in [at_review + ms(4_000), at_review + ms(4_500)] {
            review_notice(
                &db,
                &sid,
                at,
                "review-once",
                RuntimeNoticeKind::AssessmentReport,
            )
            .await;
        }
        review_row(&db, &sid, "review-once", at_review, "completed").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let cards = entries
            .iter()
            .filter(|entry| {
                matches!(&entry.event, RuntimeEvent::ReviewStarted { review } if review.id == "review-once")
            })
            .count();
        let results = entries
            .iter()
            .filter(|entry| {
                matches!(&entry.event, RuntimeEvent::ReviewFinished { review, .. } if review.id == "review-once")
            })
            .count();
        assert_eq!(cards, 1, "one review has one execution card");
        assert_eq!(results, 1, "one review has one delivered result");
    }

    /// Several reviews in one conversation keep their own order: the card
    /// belongs where its notice was written, not at the end of the replay.
    #[tokio::test]
    async fn multiple_reviews_replay_in_their_own_order() {
        let (db, sid) = session().await;
        let t0 = now();
        for (index, offset) in [(1, 0), (2, 20_000)] {
            let at = t0 + ms(offset);
            turn(&db, &sid, at, &format!("第 {index} 个问题"), "回答").await;
            let id = format!("review-{index}");
            review_notice(
                &db,
                &sid,
                at + ms(3_000),
                &id,
                RuntimeNoticeKind::AssessmentStarted,
            )
            .await;
            review_row(&db, &sid, &id, at + ms(3_000), "completed").await;
        }

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let ids: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match &entry.event {
                RuntimeEvent::ReviewStarted { review } => Some(review.id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["review-1", "review-2"]);
    }

    /// The execution card keeps the position where the review was requested;
    /// the formal result is a separate entry where it finished. A review that
    /// settled after several more turns must not update a card above the
    /// reader, and must not be moved away from the request that opened it.
    #[tokio::test]
    async fn a_settled_review_replays_a_card_at_start_and_a_result_at_settlement() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "先看账单", "看完了").await;
        let at_review = t0 + ms(5_000);
        review_notice(
            &db,
            &sid,
            at_review,
            "review-late",
            RuntimeNoticeKind::AssessmentStarted,
        )
        .await;
        turn(&db, &sid, t0 + ms(10_000), "第二个问题", "第二个回答").await;
        review_notice(
            &db,
            &sid,
            t0 + ms(13_000),
            "review-late",
            RuntimeNoticeKind::AssessmentReport,
        )
        .await;
        review_row(&db, &sid, "review-late", at_review, "completed").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let position = |name: &str, needle: &str| {
            entries
                .iter()
                .position(|entry| match &entry.event {
                    RuntimeEvent::UserMessageAdded { message } => message.text == needle,
                    RuntimeEvent::ReviewStarted { review } => review.id == needle,
                    RuntimeEvent::ReviewFinished { review, .. } => review.id == needle,
                    _ => false,
                })
                .unwrap_or_else(|| panic!("missing replay fact `{name}`"))
        };
        let card = position("card", "review-late");
        let second = position("second", "第二个问题");
        // Both facts share the review id, so count them by variant.
        let result = entries
            .iter()
            .position(|entry| {
                matches!(&entry.event, RuntimeEvent::ReviewFinished { review, .. } if review.id == "review-late")
            })
            .expect("the settlement is a replay fact");
        assert!(
            card < second,
            "the execution card stays where the review was asked for: card={card} second={second}"
        );
        assert!(
            result > second,
            "the result lands where the review finished: second={second} result={result}"
        );
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(&entry.event, RuntimeEvent::ReviewStarted { review } if review.id == "review-late"))
                .count(),
            1
        );
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(&entry.event, RuntimeEvent::ReviewFinished { review, .. } if review.id == "review-late"))
                .count(),
            1
        );
    }

    /// A conversation that only ran a review has no turn at all. Its command,
    /// execution card and full report still replay in the order they happened.
    #[tokio::test]
    async fn a_review_only_session_replays_its_whole_conversation() {
        let (db, sid) = session().await;
        let t0 = now();
        let command = serde_json::to_string(&Message::user_input(
            "/review @branch origin/main 检查租户隔离",
        ))
        .unwrap();
        MessageRepository::new(&db)
            .append(&sid, &[command], t0)
            .await
            .unwrap();
        review_notice(
            &db,
            &sid,
            t0 + ms(10),
            "review-only",
            RuntimeNoticeKind::AssessmentStarted,
        )
        .await;
        review_notice(
            &db,
            &sid,
            t0 + ms(9_000),
            "review-only",
            RuntimeNoticeKind::AssessmentReport,
        )
        .await;
        review_row(&db, &sid, "review-only", t0, "running").await;
        ReviewRepository::new(&db)
            .finish(
                "review-only",
                &ReviewFinish {
                    status: "completed",
                    object_json: Some(r#"{"workspace":"/repo"}"#),
                    findings_json: "[]",
                    report: "正式报告正文：租户隔离没有第二道校验。",
                    report_source: "submitted",
                    final_message: "",
                    evidence_revision: 1,
                    report_revision: 1,
                    report_evidence_revision: 1,
                    error: None,
                    stop_detail: None,
                    usage_json: "{}",
                    verdict_json: None,
                    activity_json: "[]",
                    object_changed: false,
                    modified_source: false,
                    investigations_json: "[]",
                    finished_at: t0 + ms(9_000),
                },
            )
            .await
            .unwrap();

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let kinds: Vec<&str> = entries
            .iter()
            .map(|entry| match &entry.event {
                RuntimeEvent::UserMessageAdded { message }
                    if message.text.starts_with("/review") =>
                {
                    "command"
                }
                RuntimeEvent::ReviewStarted { .. } => "card",
                RuntimeEvent::ReviewFinished { report, .. } => {
                    assert!(
                        report
                            .as_deref()
                            .is_some_and(|report| report.report.contains("正式报告正文")),
                        "the result carries the durable report body"
                    );
                    "result"
                }
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["command", "card", "result"],
            "the review-only conversation replays in its real order: {entries:#?}"
        );
    }

    /// A notice without its durable review row (deleted session data) must not
    /// be presented as a review. The row is the authority for the card.
    #[tokio::test]
    async fn a_review_notice_without_its_row_draws_nothing() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "先看账单", "看完了").await;
        review_notice(
            &db,
            &sid,
            t0 + ms(5_000),
            "review-gone",
            RuntimeNoticeKind::AssessmentStarted,
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert!(
            !entries
                .iter()
                .any(|entry| matches!(&entry.event, RuntimeEvent::ReviewStarted { .. })),
            "no durable review row means no review to draw"
        );
    }

    /// A refused declaration replays as the same structured terminal a live
    /// client saw: an answer with the unregistered-task fact, never a
    /// completed delivery.
    #[tokio::test]
    async fn an_unregistered_answer_replays_as_an_unregistered_terminal() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "做三个交付物").await;
        // The executor records the refused declaration as a structured
        // interception before the answer; the terminal carries the warning.
        event(
            &db,
            &sid,
            t0 + ms(900),
            EngineEvent::GoalIntercepted {
                kind: "acceptance_narrowed".into(),
                detail: "commit_task refused".into(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: vec![
                    "no execution task was registered: a commit_task declaration was refused \
                     because 2 of the user's explicitly named deliverables had no acceptance \
                     check. This turn ended with an answer, not with a verified delivery."
                        .into(),
                ],
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert!(
            entries.iter().any(|entry| matches!(
                entry.event,
                RuntimeEvent::TurnCompletedWithWarnings {
                    unregistered_task: true,
                    ..
                }
            )),
            "replay must read the structured refusal, not the warning text: {entries:?}"
        );
    }

    #[tokio::test]
    async fn verification_boundary_replays_as_completed_with_unverified_requirements() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Completed),
                warnings: Vec::new(),
                verification: Some(leveler_coding_workflow::VerificationReport::new(
                    leveler_coding_workflow::VerificationStatus::Unverified,
                    vec![leveler_coding_workflow::VerificationRecord {
                        requirement_id: "R2".into(),
                        requirement_text: Some("实际连接的数据库与配置一致".into()),
                        kind: "deliverable".into(),
                        state: leveler_coding_workflow::VerificationRecordState::Unverified,
                        detail: "Internal diagnostic".into(),
                        call_id: None,
                        command: None,
                        exit_code: None,
                        workspace_version: 0,
                        started_workspace_version: None,
                        finished_workspace_version: None,
                        current_workspace_version: None,
                        model_step: 0,
                    }],
                )),
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert!(entries.iter().any(|entry| {
            serde_json::to_value(&entry.event).unwrap()
                == serde_json::json!({
                    "type": "turn_completed_partially_unverified",
                    "requirements": ["实际连接的数据库与配置一致"]
                })
        }));
    }

    /// A plain Chat answer with a review warning replays with that warning and
    /// no unregistered fact: no declaration was attempted, so the durable log
    /// has no refusal to carry.
    #[tokio::test]
    async fn a_plain_chat_review_warning_replays_as_completed_with_warnings() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "看一下这个改动").await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: vec!["required independent review reported 1 finding(s)".into()],
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert!(
            entries.iter().any(|entry| matches!(
                entry.event,
                RuntimeEvent::TurnCompletedWithWarnings {
                    unregistered_task: false,
                    ref reason,
                } if reason.contains("required independent review")
            )),
            "a review warning is not a registration failure: {entries:?}"
        );
    }

    /// A paused window that also received a review warning replays as paused.
    /// The warning must not turn the terminal into a completed one.
    #[tokio::test]
    async fn a_paused_goal_with_a_warning_replays_as_paused() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "完成阶段 1 后停下等我确认").await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: Some(leveler_agent::closeout::user_pause_detail()),
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: vec!["required independent review reported 1 finding(s)".into()],
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| matches!(entry.event, RuntimeEvent::TurnPaused { .. })),
            "a pause stays the terminal even beside a warning: {entries:?}"
        );
    }

    /// A genuinely completed Goal keeps its warning terminal and is not
    /// mislabelled as an unregistered answer.
    #[tokio::test]
    async fn a_completed_goal_with_a_warning_replays_as_completed() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "完成并验收").await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: Some("required independent review did not complete".into()),
                failure: None,
                stop: Some(StopReason::Completed),
                warnings: vec!["required independent review did not complete".into()],
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert!(
            entries.iter().any(|entry| matches!(
                entry.event,
                RuntimeEvent::TurnCompletedWithWarnings {
                    unregistered_task: false,
                    ..
                }
            )),
            "a real completion keeps its own terminal: {entries:?}"
        );
    }

    #[tokio::test]
    async fn interrupted_raw_body_reopens_once_without_promoting_user_markers() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(
            &db,
            &sid,
            t0 + ms(1),
            "[Response interrupted before completion.] user text",
        )
        .await;
        let complete = serde_json::to_string(&leveler_model::Message::text(
            leveler_model::Role::Assistant,
            "complete earlier answer",
        ))
        .unwrap();
        MessageRepository::new(&db)
            .append(&sid, &[complete], t0 + ms(2))
            .await
            .unwrap();
        event(
            &db,
            &sid,
            t0 + ms(2),
            EngineEvent::AssistantMessage {
                text: "complete earlier answer".into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        let partial = serde_json::json!({"role":"assistant","content":[{"type":"text","text":"observed partial answer"}],"incomplete":true}).to_string();
        MessageRepository::new(&db)
            .append(&sid, &[partial], t0 + ms(3))
            .await
            .unwrap();
        event(
            &db,
            &sid,
            t0 + ms(4),
            EngineEvent::AssistantMessage {
                text: "later repaired answer".into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(5),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Interrupted,
                reason: Some("cancelled".into()),
                failure: None,
                stop: None,
                warnings: vec![],
                verification: None,
            },
        )
        .await;
        for _ in 0..2 {
            let (history, _) = load_session_history(&db, &sid).await.unwrap();
            let text: Vec<_> = history
                .iter()
                .filter_map(|entry| match &entry.event {
                    RuntimeEvent::AssistantTextDelta { delta, .. } => Some(delta.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                text,
                vec![
                    "complete earlier answer",
                    "observed partial answer",
                    "later repaired answer"
                ],
                "canonical completion and partial raw body each appear once on reopen"
            );
            assert!(
                !history
                    .iter()
                    .any(|entry| matches!(entry.event, RuntimeEvent::TurnCompleted)),
                "cancelled history cannot become a completed turn"
            );
        }
    }

    fn tags(entries: &[UiHistoryEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| {
                serde_json::to_value(&e.event).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    /// REASONING-4 / REASONING-9: a reopened session restores the provider's
    /// reasoning as completed Thought segments, in order, before the answer
    /// text. The durable assistant-message projection carries it; the message
    /// store stays the model-context authority. More than one segment is
    /// preserved as more than one Thought — never collapsed into one duration.
    #[tokio::test]
    async fn resume_restores_completed_thoughts_before_the_answer() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "看下最新模型").await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::AssistantMessage {
                text: "已同步。".into(),
                reasoning: vec![
                    leveler_model::ReasoningSegment {
                        text: "先查 catalog。".into(),
                        duration_ms: 1600,
                    },
                    leveler_model::ReasoningSegment {
                        text: "再补一条失败测试。".into(),
                        duration_ms: 900,
                    },
                ],
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (history, _) = load_session_history(&db, &sid).await.unwrap();
        let shaped: Vec<(&'static str, String)> = history
            .iter()
            .filter_map(|entry| match &entry.event {
                RuntimeEvent::ReasoningStarted => Some(("started", String::new())),
                RuntimeEvent::ReasoningDelta { delta } => Some(("delta", delta.clone())),
                RuntimeEvent::ReasoningCompleted { elapsed_ms } => {
                    Some(("completed", elapsed_ms.to_string()))
                }
                RuntimeEvent::AssistantTextDelta { delta, .. } => Some(("text", delta.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            shaped,
            vec![
                ("started", String::new()),
                ("delta", "先查 catalog。".into()),
                ("completed", "1600".into()),
                ("started", String::new()),
                ("delta", "再补一条失败测试。".into()),
                ("completed", "900".into()),
                ("text", "已同步。".into()),
            ],
            "each durable segment replays as its own Thought, before the answer"
        );
        // The reasoning is a UI projection, not a turn-shape change.
        assert_eq!(
            tags(&history).last().map(String::as_str),
            Some("turn_answered")
        );
    }

    /// A stopped command reads as stopped after a reopen: the user's words,
    /// the tool row with its durable stop and real duration, the answer and
    /// the turn's terminal — in the order they happened.
    #[tokio::test]
    async fn a_turn_replays_its_messages_tools_and_terminal_in_order() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "运行 soak，我会停掉它").await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                arguments: r#"{"program":"./scripts/soak.sh"}"#.into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(2000), "另外：告诉我停在哪").await;
        event(
            &db,
            &sid,
            t0 + ms(4000),
            EngineEvent::ToolCallFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                is_error: true,
                preview: "tool error: command was cancelled".into(),
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: Some(leveler_execution::CommandStop::Confirmed),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(4500),
            EngineEvent::ProgressUpdated {
                ledger: Default::default(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(5000),
            EngineEvent::AssistantMessage {
                text: "停在第 3 个 tick。".into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(6000),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (entries, omitted) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(omitted, 0);
        assert_eq!(
            tags(&entries),
            vec![
                "user_message_added",
                "tool_call_started",
                "user_message_added",
                "tool_call_completed",
                "assistant_message_started",
                "assistant_text_delta",
                "assistant_message_completed",
                "turn_answered",
            ],
            "{entries:#?}"
        );
        assert!(entries[0].turn_start);
        assert!(entries[1..].iter().all(|e| !e.turn_start));
        match &entries[3].event {
            RuntimeEvent::ToolCallCompleted {
                duration_ms, stop, ..
            } => {
                assert_eq!(*duration_ms, 3000);
                assert_eq!(*stop, Some(UiCommandStop::Confirmed));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(entries[3].turn_elapsed_ms, 4000);
        assert_eq!(entries.last().unwrap().turn_elapsed_ms, 6000);
    }

    #[tokio::test]
    async fn history_serializes_recorded_wall_clock() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "question", "answer").await;
        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let user = entries
            .iter()
            .find(|entry| matches!(entry.event, RuntimeEvent::UserMessageAdded { .. }))
            .unwrap();
        let answer = entries
            .iter()
            .find(|entry| matches!(entry.event, RuntimeEvent::AssistantMessageCompleted { .. }))
            .unwrap();
        assert_eq!(
            serde_json::to_value(user).unwrap()["at"],
            (t0 + ms(10)).to_rfc3339()
        );
        assert_eq!(
            serde_json::to_value(answer).unwrap()["at"],
            (t0 + ms(1000)).to_rfc3339()
        );
    }

    /// Each turn starts its own entries, so every turn gets its terminal.
    #[tokio::test]
    async fn every_turn_replays_its_own_terminal() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "一", "答一").await;
        turn(&db, &sid, t0 + ms(60_000), "二", "答二").await;
        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let t = tags(&entries);
        assert_eq!(
            t.iter().filter(|x| *x == "turn_answered").count(),
            2,
            "{t:?}"
        );
        assert_eq!(entries.iter().filter(|e| e.turn_start).count(), 2);
    }

    /// A long session sends its latest turns and says how many it left out.
    #[tokio::test]
    async fn a_long_history_keeps_the_latest_turns_and_counts_the_rest() {
        let (db, sid) = session().await;
        let t0 = now();
        for i in 0..(HISTORY_TURNS_MAX as i64 + 3) {
            turn(&db, &sid, t0 + ms(i * 10_000), &format!("问 {i}"), "答").await;
        }
        let (entries, omitted) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(omitted, 3);
        assert_eq!(
            entries.iter().filter(|e| e.turn_start).count(),
            HISTORY_TURNS_MAX
        );
        match &entries[0].event {
            RuntimeEvent::UserMessageAdded { message } => assert_eq!(message.text, "问 3"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn reopening_recent_history_does_not_decode_omitted_events() {
        let (db, sid) = session().await;
        let t0 = now();
        db.append(
            &sid,
            None,
            "unknown_old_event",
            r#"{"type":"unknown_old_event"}"#,
            t0,
        )
        .await
        .unwrap();
        for index in 0..HISTORY_TURNS_MAX + 1 {
            turn(
                &db,
                &sid,
                t0 + ms((index as i64 + 1) * 10_000),
                "question",
                "answer",
            )
            .await;
        }
        let result = load_session_history(&db, &sid).await;
        assert!(
            result.is_ok(),
            "omitted payloads must not be read: {result:?}"
        );
    }

    /// A reopened conversation must be able to show the picture the person
    /// attached, by the same content key the media store already uses.
    #[tokio::test]
    async fn a_user_image_replays_with_its_stored_ref() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        let message = Message::from_parts(
            Role::User,
            vec![
                leveler_model::ContentPart::Text {
                    text: "看图".into(),
                },
                leveler_model::ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: base64::engine::general_purpose::STANDARD.encode(&png),
                    },
                },
            ],
            Some(TranscriptOrigin::UserInput),
        );
        message_row(&db, &sid, t0 + ms(10), &message).await;
        event(
            &db,
            &sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;
        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        let message = entries
            .iter()
            .find_map(|entry| match &entry.event {
                RuntimeEvent::UserMessageAdded { message } if message.text == "看图" => {
                    Some(message.clone())
                }
                _ => None,
            })
            .expect("the user's message replays");
        assert_eq!(message.images, 1);
        assert_eq!(message.image_refs.len(), 1);
        assert_eq!(
            message.image_refs[0].sha256,
            format!("{:x}", sha2::Sha256::digest(&png))
        );
        assert_eq!(
            (message.image_refs[0].width, message.image_refs[0].height),
            (Some(1), Some(1))
        );
    }

    /// Nothing durable to replay: the client keeps the snapshot.
    #[tokio::test]
    async fn a_session_without_durable_turns_has_no_history() {
        let (db, sid) = session().await;
        user(&db, &sid, now(), "旧会话的一句话").await;
        let (entries, omitted) = load_session_history(&db, &sid).await.unwrap();
        assert!(entries.is_empty());
        assert_eq!(omitted, 0);
    }

    /// The sentence the harness persists for a quiet goal. Kept here so the
    /// history test does not depend on the private nudge constructor.
    const GOAL_CLOSEOUT: &str = "Goal remains active. Continue working toward the original goal, \
         and resolve it with update_goal(complete|blocked) when the work is finished or cannot proceed.";

    fn user_texts(entries: &[UiHistoryEntry]) -> Vec<String> {
        entries
            .iter()
            .filter_map(|entry| match &entry.event {
                RuntimeEvent::UserMessageAdded { message } => Some(message.text.clone()),
                _ => None,
            })
            .collect()
    }

    async fn message_row(db: &Database, sid: &SessionId, at: Timestamp, message: &Message) {
        let payload = serde_json::to_string(message).unwrap();
        MessageRepository::new(db)
            .append(sid, &[payload], at)
            .await
            .unwrap();
    }

    /// A goal closeout row stays in the model transcript. Replay must not
    /// present it as something the user wrote. Real user English, including
    /// text that happens to mention the same words, still replays.
    #[tokio::test]
    async fn a_goal_closeout_injection_is_model_context_not_user_history() {
        let (db, sid) = session().await;
        let t0 = now();
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: TurnId::generate(),
                kind: TurnKind::User,
            },
        )
        .await;
        user(&db, &sid, t0 + ms(10), "修一下解析器").await;
        message_row(
            &db,
            &sid,
            t0 + ms(20),
            &Message::user_input("Goal remains active. I wrote this myself."),
        )
        .await;
        user(&db, &sid, t0 + ms(30), "please continue").await;
        message_row(
            &db,
            &sid,
            t0 + ms(40),
            &Message::user(
                GOAL_CLOSEOUT,
                TranscriptOrigin::ProtocolRepair {
                    repair: ProtocolRepairKind::PendingObjective,
                },
            ),
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(1000),
            EngineEvent::AssistantMessage {
                text: "解析器已修好。".into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec![
                "修一下解析器".to_string(),
                "Goal remains active. I wrote this myself.".to_string(),
                "please continue".to_string(),
            ],
            "protocol repair must not join the user-visible history: {entries:#?}"
        );

        let rows = MessageRepository::new(&db).load(&sid).await.unwrap();
        assert_eq!(rows.len(), 4, "the model still needs the persisted nudge");
        let nudge: Message = serde_json::from_str(
            rows.iter()
                .find(|payload| payload.contains("update_goal(complete|blocked)"))
                .expect("closeout row"),
        )
        .unwrap();
        assert!(matches!(
            nudge.origin,
            Some(TranscriptOrigin::ProtocolRepair {
                repair: ProtocolRepairKind::PendingObjective
            })
        ));
        assert_eq!(nudge.role, Role::User);
    }

    /// A chat turn is not a goal closeout. User text replays even when it
    /// contains the words the harness also uses.
    #[tokio::test]
    async fn a_chat_turn_replays_user_text_that_mentions_an_active_goal() {
        let (db, sid) = session().await;
        let t0 = now();
        turn(&db, &sid, t0, "Goal remains active in my notes", "好的").await;
        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["Goal remains active in my notes".to_string()]
        );
    }

    // ---- compaction / epoch-cut resume (COMPACT-RESUME-*) -------------------

    /// A real turn: the durable write-ahead row FIRST (it is what makes the
    /// turn running and is the accepted request), then the turn's transcript
    /// row, then the canonical events. Same order the engine writes them.
    async fn durable_turn(
        db: &Database,
        sid: &SessionId,
        t0: Timestamp,
        ask: &str,
        answer: &str,
    ) -> TurnId {
        let payload = serde_json::json!({
            "version": 1,
            "initiating_message": Message::text(Role::User, ask),
        })
        .to_string();
        let record = TurnRepository::new(db)
            .start(sid, "chat", Some(&payload), t0)
            .await
            .unwrap();
        let turn_id = TurnId::new(record.id.clone());
        event(
            db,
            sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        let body = serde_json::to_string(&Message::text(Role::User, ask)).unwrap();
        MessageRepository::new(db)
            .append_in_turn(sid, &turn_id, &[body], t0 + ms(10))
            .await
            .unwrap();
        event(
            db,
            sid,
            t0 + ms(1000),
            EngineEvent::AssistantMessage {
                text: answer.into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            db,
            sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;
        TurnRepository::new(db)
            .finish(&turn_id, "completed", t0 + ms(1500))
            .await
            .unwrap();
        turn_id
    }

    fn whole_history_summary() -> Message {
        Message::user(
            format!(
                "{}：\n前面的话题已折叠。",
                leveler_client_protocol::COMPACTION_SUMMARY_PREFIX
            ),
            TranscriptOrigin::CompactionSummary {
                delivered_background_tasks: Vec::new(),
            },
        )
    }

    /// The manual `/compact` transaction: the summary replaces the whole
    /// transcript and the epoch events land in the same commit.
    async fn compact(db: &Database, sid: &SessionId, from: usize, at: Timestamp) {
        let summary = serde_json::to_string(&whole_history_summary()).unwrap();
        let rows = epoch_rows(from, vec![whole_history_summary()], 1);
        db.cut_context_epoch(sid, &[summary], &rows, at)
            .await
            .unwrap();
    }

    /// The epoch events `/compact` commits, in their canonical order.
    fn epoch_rows(from: usize, model_visible: Vec<Message>, through: u64) -> Vec<(String, String)> {
        let mut rows = vec![EngineEvent::Compacted {
            from,
            to: model_visible.len(),
        }];
        rows.push(EngineEvent::ContextSnapshot {
            messages: model_visible,
            through_ordinal: Some(through),
        });
        rows.into_iter()
            .map(|event| event.to_row().unwrap())
            .collect()
    }

    /// `/clear`: the transcript is emptied and the epoch snapshot installs an
    /// empty model context at watermark zero.
    async fn clear(db: &Database, sid: &SessionId, at: Timestamp) {
        MessageRepository::new(db)
            .truncate_after(sid, 0)
            .await
            .unwrap();
        let (tag, payload) = EngineEvent::ContextSnapshot {
            messages: Vec::new(),
            through_ordinal: Some(0),
        }
        .to_row()
        .unwrap();
        EventRepository::new(db)
            .append(sid, None, &tag, &payload, at)
            .await
            .unwrap();
    }

    /// COMPACT-RESUME-1: `/compact` changes what the next provider request
    /// carries. It must not erase the user's own words from a session they
    /// reopen — the accepted input of every turn survives in its turn row.
    #[tokio::test]
    async fn compaction_keeps_the_first_user_turn_on_a_reopen() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(
            &db,
            &sid,
            t0,
            "第一个问题：入口在哪？",
            "在 crates/leveler-cli。",
        )
        .await;
        durable_turn(
            &db,
            &sid,
            t0 + ms(10_000),
            "第二个问题：测试怎么跑？",
            "用 cargo test。",
        )
        .await;
        compact(&db, &sid, 4, t0 + ms(20_000)).await;
        durable_turn(
            &db,
            &sid,
            t0 + ms(30_000),
            "压缩后继续：还有别的吗？",
            "没有了。",
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec![
                "第一个问题：入口在哪？".to_string(),
                "第二个问题：测试怎么跑？".to_string(),
                "压缩后继续：还有别的吗？".to_string(),
            ],
            "the reopened conversation keeps its head and its order: {entries:#?}"
        );
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.turn_start
                    && matches!(entry.event, RuntimeEvent::UserMessageAdded { .. }))
                .count(),
            3,
            "each rebuilt turn opens its own turn at its input: {entries:#?}"
        );
        assert!(
            user_texts(&entries)
                .iter()
                .all(|text| !text.contains(leveler_client_protocol::COMPACTION_SUMMARY_PREFIX)),
            "the internal summary is a context artifact, not a conversation row"
        );
    }

    /// COMPACT-RESUME-2: compaction twice. A rebuilt turn must not be
    /// projected on top of a transcript row that still exists.
    #[tokio::test]
    async fn two_compactions_do_not_duplicate_a_user_turn() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "一问", "一答").await;
        compact(&db, &sid, 2, t0 + ms(10_000)).await;
        durable_turn(&db, &sid, t0 + ms(20_000), "二问", "二答").await;
        compact(&db, &sid, 4, t0 + ms(30_000)).await;
        durable_turn(&db, &sid, t0 + ms(40_000), "三问", "三答").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["一问".to_string(), "二问".to_string(), "三问".to_string()],
            "{entries:#?}"
        );
    }

    /// An automatic fold keeps the transcript rows: only the active context
    /// is replaced by a summary, recorded as a compaction ledger (with a
    /// `Compacted` event when the message count shrank) and its snapshot.
    async fn auto_fold(
        db: &Database,
        sid: &SessionId,
        at: Timestamp,
        anchor: &str,
        report_compacted: bool,
    ) {
        let ledger = leveler_model::CompactionLedger::new(
            leveler_model::CompactionTrigger::Soft,
            leveler_model::CompactionOutcome::Committed,
        );
        event(db, sid, at, EngineEvent::ContextCompaction { ledger }).await;
        if report_compacted {
            event(
                db,
                sid,
                at + ms(1),
                EngineEvent::Compacted { from: 2, to: 1 },
            )
            .await;
        }
        let through = MessageRepository::new(db).count(sid).await.unwrap();
        event(
            db,
            sid,
            at + ms(2),
            EngineEvent::ContextSnapshot {
                messages: vec![Message::text(Role::User, anchor), whole_history_summary()],
                through_ordinal: Some(through),
            },
        )
        .await;
    }

    /// A new turn whose start refreshes the folded context's snapshot, as the
    /// runtime does when the folded context plus the transcript tail fits: the
    /// refresh follows `TurnStarted` and precedes the turn's input row.
    async fn turn_starting_with_refreshed_snapshot(
        db: &Database,
        sid: &SessionId,
        t0: Timestamp,
        ask: &str,
        answer: &str,
        snapshot: &[Message],
    ) {
        let payload = serde_json::json!({
            "version": 1,
            "initiating_message": Message::text(Role::User, ask),
        })
        .to_string();
        let record = TurnRepository::new(db)
            .start(sid, "chat", Some(&payload), t0)
            .await
            .unwrap();
        let turn_id = TurnId::new(record.id.clone());
        event(
            db,
            sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        let through = MessageRepository::new(db).count(sid).await.unwrap();
        event(
            db,
            sid,
            t0 + ms(1),
            EngineEvent::ContextSnapshot {
                messages: snapshot.to_vec(),
                through_ordinal: Some(through),
            },
        )
        .await;
        let body = serde_json::to_string(&Message::text(Role::User, ask)).unwrap();
        MessageRepository::new(db)
            .append_in_turn(sid, &turn_id, &[body], t0 + ms(10))
            .await
            .unwrap();
        event(
            db,
            sid,
            t0 + ms(1000),
            EngineEvent::AssistantMessage {
                text: answer.into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            db,
            sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;
        TurnRepository::new(db)
            .finish(&turn_id, "completed", t0 + ms(1500))
            .await
            .unwrap();
    }

    /// D-01: a turn starting after an automatic fold refreshes the inherited
    /// compaction summary into a new snapshot before appending its own input
    /// row. That refresh is not a new re-base; the input replays once.
    #[tokio::test]
    async fn a_turn_starting_after_an_auto_fold_replays_its_input_once() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "第一问", "第一答").await;
        auto_fold(&db, &sid, t0 + ms(2000), "第一问", true).await;
        let refreshed = vec![Message::text(Role::User, "第一问"), whole_history_summary()];
        turn_starting_with_refreshed_snapshot(
            &db,
            &sid,
            t0 + ms(10_000),
            "第二问",
            "第二答",
            &refreshed,
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["第一问".to_string(), "第二问".to_string()],
            "{entries:#?}"
        );
    }

    /// A session with no compaction keeps two identical consecutive user
    /// messages as two entries with their own identities.
    #[tokio::test]
    async fn identical_inputs_without_compaction_stay_distinct() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "继续", "第一答").await;
        durable_turn(&db, &sid, t0 + ms(10_000), "继续", "第二答").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["继续".to_string(), "继续".to_string()],
            "{entries:#?}"
        );
    }

    /// Two turns with the same words are two real messages. A refreshed
    /// snapshot after the fold must not turn either into a duplicate or a
    /// dropped line.
    #[tokio::test]
    async fn identical_inputs_around_an_auto_fold_stay_distinct() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "继续", "第一答").await;
        auto_fold(&db, &sid, t0 + ms(2000), "继续", false).await;
        let refreshed = vec![Message::text(Role::User, "继续"), whole_history_summary()];
        turn_starting_with_refreshed_snapshot(
            &db,
            &sid,
            t0 + ms(10_000),
            "继续",
            "第二答",
            &refreshed,
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["继续".to_string(), "继续".to_string()],
            "{entries:#?}"
        );
    }

    /// A fold during the second turn, then a refreshed snapshot at the third
    /// turn's start: the last turn's input is still its own transcript row.
    #[tokio::test]
    async fn multiple_auto_folds_before_a_turn_start_replay_each_input_once() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "第一问", "第一答").await;
        auto_fold(&db, &sid, t0 + ms(2000), "第一问", true).await;
        let refreshed = vec![Message::text(Role::User, "第一问"), whole_history_summary()];
        turn_starting_with_refreshed_snapshot(
            &db,
            &sid,
            t0 + ms(10_000),
            "第二问",
            "第二答",
            &refreshed,
        )
        .await;
        auto_fold(&db, &sid, t0 + ms(12_000), "第一问", true).await;
        turn_starting_with_refreshed_snapshot(
            &db,
            &sid,
            t0 + ms(20_000),
            "第三问",
            "第三答",
            &refreshed,
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec![
                "第一问".to_string(),
                "第二问".to_string(),
                "第三问".to_string()
            ],
            "{entries:#?}"
        );
    }

    /// A fold committed before the turn's own input row is appended: the
    /// snapshot's watermark excludes that input, so the turn must keep its
    /// transcript row instead of also being rebuilt from its turn record.
    #[tokio::test]
    async fn a_pre_request_fold_at_turn_start_does_not_replay_the_new_input_twice() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "第一问", "第一答").await;
        let ask = "第二问";
        let payload = serde_json::json!({
            "version": 1,
            "initiating_message": Message::text(Role::User, ask),
        })
        .to_string();
        let record = TurnRepository::new(&db)
            .start(&sid, "chat", Some(&payload), t0 + ms(10_000))
            .await
            .unwrap();
        let turn_id = TurnId::new(record.id.clone());
        event(
            &db,
            &sid,
            t0 + ms(10_000),
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        auto_fold(&db, &sid, t0 + ms(10_001), "第一问", true).await;
        let body = serde_json::to_string(&Message::text(Role::User, ask)).unwrap();
        MessageRepository::new(&db)
            .append_in_turn(&sid, &turn_id, &[body], t0 + ms(10_010))
            .await
            .unwrap();
        event(
            &db,
            &sid,
            t0 + ms(11_000),
            EngineEvent::AssistantMessage {
                text: "第二答".into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(11_500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;
        TurnRepository::new(&db)
            .finish(&turn_id, "completed", t0 + ms(11_500))
            .await
            .unwrap();

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["第一问".to_string(), "第二问".to_string()],
            "{entries:#?}"
        );
    }

    /// The same pre-request shape with identical words: the fold summary keeps
    /// the first input as the anchor and the new turn's own row is distinct.
    #[tokio::test]
    async fn a_pre_request_fold_keeps_identical_inputs_distinct() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "继续", "第一答").await;
        let ask = "继续";
        let payload = serde_json::json!({
            "version": 1,
            "initiating_message": Message::text(Role::User, ask),
        })
        .to_string();
        let record = TurnRepository::new(&db)
            .start(&sid, "chat", Some(&payload), t0 + ms(10_000))
            .await
            .unwrap();
        let turn_id = TurnId::new(record.id.clone());
        event(
            &db,
            &sid,
            t0 + ms(10_000),
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        auto_fold(&db, &sid, t0 + ms(10_001), "继续", true).await;
        let body = serde_json::to_string(&Message::text(Role::User, ask)).unwrap();
        MessageRepository::new(&db)
            .append_in_turn(&sid, &turn_id, &[body], t0 + ms(10_010))
            .await
            .unwrap();
        event(
            &db,
            &sid,
            t0 + ms(11_000),
            EngineEvent::AssistantMessage {
                text: "第二答".into(),
                reasoning: Vec::new(),
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(11_500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;
        TurnRepository::new(&db)
            .finish(&turn_id, "completed", t0 + ms(11_500))
            .await
            .unwrap();

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["继续".to_string(), "继续".to_string()],
            "{entries:#?}"
        );
    }

    /// The current fold keeps the task anchor verbatim in the model context.
    /// The conversation projection must use the rebuilt turn row for it, not
    /// paint the anchor again when the message stream reaches the fold's row.
    #[tokio::test]
    async fn a_fold_that_keeps_the_anchor_does_not_paint_it_twice() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(
            &db,
            &sid,
            t0,
            "第一个问题：入口在哪？",
            "在 crates/leveler-cli。",
        )
        .await;
        durable_turn(
            &db,
            &sid,
            t0 + ms(10_000),
            "第二个问题：测试怎么跑？",
            "用 cargo test。",
        )
        .await;
        let replacement = vec![
            Message::text(Role::User, "第一个问题：入口在哪？"),
            whole_history_summary(),
        ];
        let payloads: Vec<String> = replacement
            .iter()
            .map(|message| serde_json::to_string(message).unwrap())
            .collect();
        let rows = epoch_rows(4, replacement.clone(), replacement.len() as u64);
        db.cut_context_epoch(&sid, &payloads, &rows, t0 + ms(20_000))
            .await
            .unwrap();

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec![
                "第一个问题：入口在哪？".to_string(),
                "第二个问题：测试怎么跑？".to_string(),
            ],
            "the kept anchor is the same turn, not a second one: {entries:#?}"
        );
    }

    /// Only rows the fold installed are the anchor's copy. A later turn that
    /// happens to repeat the same words is a new user message and must stay.
    #[tokio::test]
    async fn a_post_fold_repeat_of_the_anchor_is_not_dropped() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "同一个问题", "答一").await;
        durable_turn(&db, &sid, t0 + ms(10_000), "第二个问题", "答二").await;
        let replacement = vec![
            Message::text(Role::User, "同一个问题"),
            whole_history_summary(),
        ];
        let payloads: Vec<String> = replacement
            .iter()
            .map(|message| serde_json::to_string(message).unwrap())
            .collect();
        let rows = epoch_rows(4, replacement.clone(), replacement.len() as u64);
        db.cut_context_epoch(&sid, &payloads, &rows, t0 + ms(20_000))
            .await
            .unwrap();
        durable_turn(&db, &sid, t0 + ms(30_000), "同一个问题", "答三").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec![
                "同一个问题".to_string(),
                "第二个问题".to_string(),
                "同一个问题".to_string(),
            ],
            "the post-fold turn is new, not the kept anchor: {entries:#?}"
        );
    }

    /// COMPACT-RESUME-3: rebuilding the transcript is a READ projection. The
    /// model's request surface stays exactly what the compaction left.
    #[tokio::test]
    async fn a_reopen_does_not_widen_the_provider_request_surface() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "一问", "一答").await;
        durable_turn(&db, &sid, t0 + ms(10_000), "二问", "二答").await;
        compact(&db, &sid, 4, t0 + ms(20_000)).await;
        let after_compact = MessageRepository::new(&db).load(&sid).await.unwrap();

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(user_texts(&entries).len(), 2, "the conversation is rebuilt");

        let after_replay = MessageRepository::new(&db).load(&sid).await.unwrap();
        assert_eq!(
            after_replay, after_compact,
            "replaying history must not write anything back into the model context"
        );
        assert_eq!(
            after_replay.len(),
            1,
            "the summary is the whole request surface"
        );
        // And nothing was appended to the log either: the projection is derived.
        let events = EventRepository::new(&db).load(&sid).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|row| row.event_type == "user_message_added")
                .count(),
            0
        );
    }

    /// The opposite instruction: `/clear` empties the conversation, so the
    /// turns it removed stay gone even though their turn rows are durable.
    #[tokio::test]
    async fn a_cleared_conversation_does_not_come_back() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "清空前的追问", "清空前的回答").await;
        clear(&db, &sid, t0 + ms(10_000)).await;
        durable_turn(&db, &sid, t0 + ms(20_000), "清空后的追问", "清空后的回答").await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["清空后的追问".to_string()],
            "{entries:#?}"
        );
    }

    /// A checkpoint restore keeps the prefix it rolled back to. Its transcript
    /// rows are still the authority, so a rebuilt row must not double it.
    #[tokio::test]
    async fn a_restore_of_the_prefix_does_not_duplicate_a_user_turn() {
        let (db, sid) = session().await;
        let t0 = now();
        durable_turn(&db, &sid, t0, "保留的一问", "保留的一答").await;
        // Roll back to the first message: the prefix survives, the snapshot
        // records the watermark it superseded.
        MessageRepository::new(&db)
            .truncate_after(&sid, 1)
            .await
            .unwrap();
        let (tag, payload) = EngineEvent::ContextSnapshot {
            messages: Vec::new(),
            through_ordinal: Some(1),
        }
        .to_row()
        .unwrap();
        EventRepository::new(&db)
            .append(&sid, None, &tag, &payload, t0 + ms(10_000))
            .await
            .unwrap();

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(
            user_texts(&entries),
            vec!["保留的一问".to_string()],
            "{entries:#?}"
        );
    }

    /// A compaction that happened inside a running turn (the automatic fold)
    /// never replaced the transcript, so its turn keeps the single row the
    /// message store already holds.
    #[tokio::test]
    async fn an_in_loop_compaction_does_not_double_a_user_turn() {
        let (db, sid) = session().await;
        let t0 = now();
        let ask = "在跑的回合里折叠上下文";
        let payload = serde_json::json!({
            "version": 1,
            "initiating_message": Message::text(Role::User, ask),
        })
        .to_string();
        let record = TurnRepository::new(&db)
            .start(&sid, "chat", Some(&payload), t0)
            .await
            .unwrap();
        let turn_id = TurnId::new(record.id.clone());
        event(
            &db,
            &sid,
            t0,
            EngineEvent::TurnStarted {
                turn_id: turn_id.clone(),
                kind: TurnKind::Chat,
            },
        )
        .await;
        let body = serde_json::to_string(&Message::text(Role::User, ask)).unwrap();
        MessageRepository::new(&db)
            .append_in_turn(&sid, &turn_id, &[body], t0 + ms(10))
            .await
            .unwrap();
        event(
            &db,
            &sid,
            t0 + ms(500),
            EngineEvent::Compacted { from: 30, to: 3 },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(600),
            EngineEvent::ContextSnapshot {
                messages: vec![whole_history_summary()],
                through_ordinal: None,
            },
        )
        .await;
        event(
            &db,
            &sid,
            t0 + ms(1500),
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                warnings: Vec::new(),
                verification: None,
            },
        )
        .await;

        let (entries, _) = load_session_history(&db, &sid).await.unwrap();
        assert_eq!(user_texts(&entries), vec![ask.to_string()], "{entries:#?}");
    }
}
