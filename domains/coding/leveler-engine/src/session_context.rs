//! The ONE recovery/context-loading entry (convergence plan phase 3).
//!
//! Every consumer of a session's model-visible context — chat turns, resume,
//! goal continuation, goal history injection, and the app's side-question
//! path — loads through [`RawTranscript`] and assembles through
//! [`RawTranscript::assemble`]. That keeps exactly one implementation of:
//! transcript parsing (strict vs lossy), snapshot lookup, watermark-based
//! merging, and the compaction fold. A caller that assembled a compacted
//! context persists it via [`SessionContext::snapshot_event`], which stamps
//! the transcript watermark so the next restore appends exact tails instead
//! of inferring overlap.

use leveler_context::FoldRequirement;
use leveler_core::SessionId;
use leveler_storage::MessageStore;

use crate::engine::{PriorMerge, merge_prior_messages_measured};
use crate::log::EventLog;
use crate::{EngineError, EngineEvent};

/// Metrics of the last briefing call a summarizer attempted, when it reports
/// them. The engine lifecycle owns the fold decision; this provenance lets
/// the compaction ledger record the same measured facts the in-turn path does.
#[derive(Debug, Clone, Default)]
pub struct SummaryCallMetrics {
    /// A briefing request was actually built and attempted.
    pub attempted: bool,
    /// The response was accepted as a summary (complete, non-empty, tool-free).
    pub accepted: bool,
    pub request_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub latency_ms: Option<u64>,
    pub cost_usd_micros: Option<u64>,
}

/// Produces the model handoff briefing for messages about to be folded away.
/// [`RawTranscript::assemble`] asks for one only after merging the latest
/// snapshot with its tail still leaves the context over threshold — so a
/// turn that fits from the snapshot never pays for a summary it would drop.
///
/// # The elision facts are the caller's
///
/// `keep_recent` / `keep_recent_tokens` ARE the fold's retention, handed to
/// the summarizer so it replaces exactly the rounds the fold is about to
/// remove. The summarizer must not re-derive a retention of its own: a
/// briefing written from a wider tail leaves the messages between the two
/// cuts in neither the request nor the briefing — history that vanishes with
/// no record anywhere in the prompt. One decision, one owner.
///
/// # Failure contract
///
/// The summarizer owns ONLY the summary call. It does not decide what a
/// failure costs: that is [`leveler_context::FoldRequirement`]'s job, applied
/// by the context lifecycle.
///
/// * `Ok(Some(briefing))` — a briefing was produced.
/// * `Ok(None)` — no briefing is available (provider fault, summary deadline,
///   no auxiliary budget, rejected output, or nothing worth summarizing).
///   The lifecycle turns this into "keep the original history" under soft
///   pressure and "mechanical fold + capacity check" under hard pressure.
/// * `Err(EngineError::Cancelled)` — the TASK was cancelled. This is not a
///   summary failure and must propagate.
/// * any other `Err` — a fault a fold cannot repair (ownership, persistence,
///   configuration). It must not be hidden behind a soft continue.
#[async_trait::async_trait]
pub trait ContextSummarizer: Send + Sync {
    /// Domain references for the elided span, independent of summary success.
    fn references(&self, _messages: &[leveler_model::Message]) -> String {
        String::new()
    }

    async fn summarize(
        &self,
        messages: &[leveler_model::Message],
        keep_recent: usize,
        keep_recent_tokens: u64,
    ) -> Result<Option<String>, EngineError>;

    /// Measured facts of the last summary call this summarizer attempted.
    /// Default `None` for scripted summarizers that report nothing.
    fn summary_metrics(&self) -> Option<SummaryCallMetrics> {
        None
    }
}

/// The parsed transcript of a session, in ordinal order.
///
/// `offset` is the ordinal `messages[0]` sits at. It is `0` for a full load —
/// the general case — and non-zero only for a load that proved the earlier
/// rows unreachable (see [`transcript_start`]). Every consumer that indexes
/// by ordinal has to subtract it, which is why it travels with the messages
/// instead of being remembered by the caller.
pub struct RawTranscript {
    pub messages: Vec<leveler_model::Message>,
    offset: u64,
}

/// Project persisted history before it becomes model context.
///
/// Rows written before the credential boundary were stored as typed; this
/// read boundary keeps an older session from re-sending such a value to a
/// provider when it is resumed or continued by a newer build. Values found
/// are registered for the session, so later writes and paraphrases are
/// scrubbed too. Current rows are already redacted; the pass is a no-op for
/// them.
fn project_persisted_history(
    session_id: &SessionId,
    mut messages: Vec<leveler_model::Message>,
) -> Vec<leveler_model::Message> {
    use leveler_model::ContentPart;
    let session = session_id.as_str();
    for message in &mut messages {
        let mut projected = Vec::with_capacity(message.content.len());
        for mut part in message.content.drain(..) {
            match &mut part {
                ContentPart::Text { text } | ContentPart::Reasoning { text } => {
                    let (clean, found) = leveler_core::sanitize_model_visible(text);
                    if !found.is_empty() {
                        leveler_core::register_session_secrets(session, &found);
                    }
                    *text = leveler_core::scrub_registered_secrets(session, &clean);
                }
                ContentPart::ToolResult { result } => {
                    let (clean, found) = leveler_core::sanitize_model_visible(&result.content);
                    if !found.is_empty() {
                        leveler_core::register_session_secrets(session, &found);
                    }
                    result.content = leveler_core::scrub_registered_secrets(session, &clean);
                }
                ContentPart::ToolCall { call } => {
                    if let Ok(encoded) = serde_json::to_string(&call.arguments)
                        && let Ok(clean) =
                            leveler_core::redact_secrets_json_for_session(&encoded, Some(session))
                        && let Ok(decoded) = serde_json::from_str(&clean)
                    {
                        call.arguments = decoded;
                    }
                }
                ContentPart::SignedReasoning { text, .. } => {
                    // A provider-authenticated thought cannot be rewritten
                    // without invalidating its signature. If an old row carries
                    // a credential shape, drop the part rather than replay it.
                    let (_, found) = leveler_core::sanitize_model_visible(text);
                    if !found.is_empty() {
                        leveler_core::register_session_secrets(session, &found);
                        continue;
                    }
                }
                // Images and opaque redacted reasoning carry no text channel
                // this boundary can project.
                _ => {}
            }
            projected.push(part);
        }
        message.content = projected;
    }
    messages
}

impl RawTranscript {
    /// The ordinal `messages[0]` sits at.
    pub fn offset(&self) -> u64 {
        self.offset
    }
    /// Total transcript length in ordinals, including rows not loaded.
    pub fn stored_len(&self) -> u64 {
        self.offset + self.messages.len() as u64
    }

    /// The loaded messages from stored ordinal `ordinal` onward, or `None`
    /// when that ordinal is before this load began or past its end. A caller
    /// that needs a slice this transcript cannot serve must fall back rather
    /// than silently take a shorter history.
    pub fn slice_from_ordinal(&self, ordinal: u64) -> Option<&[leveler_model::Message]> {
        let local = ordinal.checked_sub(self.offset)? as usize;
        (local <= self.messages.len()).then(|| &self.messages[local..])
    }
}

/// An assembled model-visible context: what the next request should see, and
/// the watermark a new snapshot of it must carry.
pub struct SessionContext {
    /// Messages for the next model request.
    pub prior: Vec<leveler_model::Message>,
    /// The context was folded/merged; the caller should persist
    /// [`SessionContext::snapshot_event`] so the next load starts shorter.
    pub compacted: bool,
    /// A NEW fold changed the active transcript in this assembly. Reusing or
    /// extending an existing snapshot keeps the conversation prefix intact, so
    /// this stays false; only a changed transcript invalidates a provider
    /// measurement anchored to the previous request prefix.
    pub folded: bool,
    /// Transcript watermark at assembly time (`raw.len()`).
    through_ordinal: u64,
    /// Why the merged transcript was folded (None = it fit).
    pub fold_requirement: FoldRequirement,
    /// Measured request tokens of the merged transcript before the fold.
    pub before_tokens_estimated: u64,
    /// In-memory message count before the fold.
    pub messages_before: usize,
    /// In-memory message count after the fold.
    pub messages_after: usize,
}

impl RawTranscript {
    /// Strict load: any unparsable row is a hard `Corrupt` error naming
    /// `what` (resume and continuation must reconstruct exactly).
    pub async fn load_strict(
        messages: &dyn MessageStore,
        session_id: &SessionId,
        what: &str,
    ) -> Result<Self, EngineError> {
        let payloads = messages.load(session_id).await?;
        let messages = payloads
            .iter()
            .map(|p| serde_json::from_str(p))
            .collect::<Result<Vec<leveler_model::Message>, _>>()
            .map_err(|error| EngineError::Corrupt(format!("unreplayable {what}: {error}")))?;
        Ok(Self {
            messages: project_persisted_history(session_id, messages),
            offset: 0,
        })
    }

    /// Lossy load: an unreadable legacy row only loses context (interactive
    /// chat and side questions tolerate that; resume must not).
    pub async fn load_lossy(
        messages: &dyn MessageStore,
        session_id: &SessionId,
    ) -> Result<Self, EngineError> {
        let payloads = messages.load(session_id).await?;
        let messages = payloads
            .iter()
            .filter_map(|p| serde_json::from_str(p).ok())
            .collect();
        Ok(Self {
            messages: project_persisted_history(session_id, messages),
            offset: 0,
        })
    }

    /// Load only what the next request can reach.
    ///
    /// Same result as [`Self::load_lossy`] for every consumer, reached with
    /// less work when the transcript is provably over `threshold` and a
    /// watermark says the earlier rows are unreachable. `checkpoint_ordinal`
    /// is the goal checkpoint's transcript watermark when one exists — it
    /// binds too, because resume splices the transcript from there.
    ///
    /// Falls back to the full load whenever anything is unknown. A shorter
    /// history than a consumer asked for would be a silent wrong answer; the
    /// work saved is never worth risking that.
    /// `strict` names what an unreadable row means, exactly as it does for the
    /// two full loaders: a hard `Corrupt` error for a path that must
    /// reconstruct precisely, or a tolerated loss of context. Strictness
    /// applies to the rows this load actually reads. Rows before the watermark
    /// are not skipped silently — they are the ones the snapshot or checkpoint
    /// already represents, and neither is reachable by the next request.
    pub async fn load_bounded(
        messages: &dyn MessageStore,
        session_id: &SessionId,
        threshold: u64,
        snapshot_ordinal: Option<u64>,
        checkpoint_ordinal: Option<u64>,
        strict: Option<&str>,
    ) -> Result<Self, EngineError> {
        let stored_bytes = messages.total_bytes(session_id).await?;
        let start = transcript_start(
            stored_bytes,
            threshold,
            snapshot_ordinal,
            checkpoint_ordinal,
        );
        let TranscriptStart::Ordinal(offset) = start else {
            return match strict {
                Some(what) => Self::load_strict(messages, session_id, what).await,
                None => Self::load_lossy(messages, session_id).await,
            };
        };
        let payloads = messages.load_from(session_id, offset).await?;
        let messages = match strict {
            Some(what) => payloads
                .iter()
                .map(|p| serde_json::from_str(p))
                .collect::<Result<Vec<leveler_model::Message>, _>>()
                .map_err(|error| EngineError::Corrupt(format!("unreplayable {what}: {error}")))?,
            None => payloads
                .iter()
                .filter_map(|p| serde_json::from_str(p).ok())
                .collect(),
        };
        Ok(Self {
            messages: project_persisted_history(session_id, messages),
            offset,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Assemble the model-visible context: latest snapshot (with watermark)
    /// plus the post-snapshot tail, folded under `threshold` if needed.
    /// `summarizer` is consulted for a handoff briefing only when that fold
    /// is actually needed; `None` folds with a bare breadcrumb.
    ///
    /// This convenience carries no hard capacity, so a fold here is always
    /// quality pressure. A caller that knows the model's resolved hard bound
    /// must use [`Self::assemble_measured`] so the two bounds stay apart.
    pub async fn assemble(
        self,
        log: &EventLog<'_>,
        summarizer: Option<&dyn ContextSummarizer>,
        active_objective: Option<&str>,
        threshold: u64,
    ) -> Result<SessionContext, EngineError> {
        self.assemble_measured(
            log,
            summarizer,
            active_objective,
            threshold,
            None,
            leveler_context::COMPACT_KEEP_RECENT,
            threshold / 2,
            &leveler_context::estimate_tokens,
        )
        .await
    }

    /// Merge the stored snapshot and tail under the caller's actual request
    /// pressure, without discarding any further context. Side conversations
    /// append their own history before deciding whether to summarize.
    pub async fn assemble_unfolded_measured(
        self,
        log: &EventLog<'_>,
        threshold: u64,
        measure: &(dyn Fn(&[leveler_model::Message]) -> u64 + Send + Sync),
    ) -> Result<SessionContext, EngineError> {
        let through_ordinal = self.stored_len();
        let snapshot = log.latest_context_snapshot(None).await?;
        let (prior, _) =
            merge_prior_messages_measured(self.messages, self.offset, snapshot, threshold, measure);
        let prior_len = prior.len();
        Ok(SessionContext {
            prior,
            compacted: false,
            folded: false,
            through_ordinal,
            fold_requirement: FoldRequirement::None,
            before_tokens_estimated: 0,
            messages_before: prior_len,
            messages_after: prior_len,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn assemble_measured(
        self,
        log: &EventLog<'_>,
        summarizer: Option<&dyn ContextSummarizer>,
        active_objective: Option<&str>,
        quality_threshold: u64,
        hard_capacity: Option<u64>,
        keep_recent: usize,
        keep_recent_tokens: u64,
        measure: &(dyn Fn(&[leveler_model::Message]) -> u64 + Send + Sync),
    ) -> Result<SessionContext, EngineError> {
        self.assemble_measured_gated(
            log,
            summarizer,
            active_objective,
            quality_threshold,
            hard_capacity,
            keep_recent,
            keep_recent_tokens,
            measure,
            None,
        )
        .await
    }

    /// [`Self::assemble_measured`] with the session's soft-fold retry point.
    ///
    /// `soft_fold_retry_at` is a provider-token size: a **soft** fold on top
    /// of an existing compacted snapshot is not attempted while the current
    /// base is below it. That prevents re-briefing the same context every turn
    /// when the previous fold could not bring the provider-measured request
    /// below the quality boundary. The hard capacity ignores the retry point.
    #[allow(clippy::too_many_arguments)]
    pub async fn assemble_measured_gated(
        self,
        log: &EventLog<'_>,
        summarizer: Option<&dyn ContextSummarizer>,
        active_objective: Option<&str>,
        quality_threshold: u64,
        hard_capacity: Option<u64>,
        keep_recent: usize,
        keep_recent_tokens: u64,
        measure: &(dyn Fn(&[leveler_model::Message]) -> u64 + Send + Sync),
        soft_fold_retry_at: Option<u64>,
    ) -> Result<SessionContext, EngineError> {
        // The watermark is an ABSOLUTE transcript ordinal: a bounded load may
        // start at a non-zero `offset`, and the next load indexes the snapshot
        // watermark against its own rows.
        let through_ordinal = self.stored_len();
        let raw_offset = self.offset;
        let snapshot = log.latest_context_snapshot(None).await?;
        let mut fold_requirement = FoldRequirement::None;
        let mut before_tokens_estimated = 0u64;
        let mut messages_before = self.messages.len();
        let (prior, compacted, folded) = match merge_prior_messages_measured(
            self.messages,
            raw_offset,
            snapshot,
            quality_threshold,
            measure,
        ) {
            (base, PriorMerge::Fits { merged }) => (base, merged, false),
            (
                base,
                PriorMerge::Over {
                    base_tokens,
                    merged,
                },
            ) => {
                // ONE classification, shared with the coding drive: the measured
                // request's pressure decides what a failed briefing costs.
                let requirement =
                    FoldRequirement::classify(base_tokens, quality_threshold, hard_capacity);
                before_tokens_estimated = base_tokens;
                messages_before = base.len();
                // A soft fold on top of an existing compacted snapshot is
                // optional. When the provider already measured this context
                // over the boundary, re-briefing it before the transcript has
                // grown past the retry point only pays for another summary
                // that cannot reach low water. Keep the snapshot+tail view;
                // the hard capacity below still folds when it is mandatory.
                let deferred = requirement == FoldRequirement::Soft
                    && merged
                    && soft_fold_retry_at.is_some_and(|retry_at| base_tokens < retry_at);
                if deferred {
                    (base, merged, false)
                } else {
                    fold_requirement = requirement;
                    let summary = match summarizer {
                        Some(summarizer) => {
                            summarizer
                                .summarize(&base, keep_recent, keep_recent_tokens)
                                .await?
                        }
                        None => None,
                    };
                    match requirement {
                        FoldRequirement::HardRequired => {
                            // The briefing may be absent (provider fault, deadline,
                            // no budget). The request cannot legally be sent
                            // unfolded, so fold MECHANICALLY, then prove the result
                            // is sendable BEFORE it is committed.
                            let mut folded = leveler_context::compaction::compact_with_references(
                                &base,
                                keep_recent,
                                keep_recent_tokens,
                                summary.as_deref(),
                                active_objective,
                                |span| summarizer.map_or_else(String::new, |s| s.references(span)),
                            );
                            leveler_context::append_preserved_typed_rows(&mut folded, &base);
                            if let Some(note) =
                                leveler_context::incomplete_tool_exchange_note(&base, &folded)
                            {
                                folded.push(note);
                            }
                            let mut projected = measure(&folded);
                            // A retained tool result can keep the fold over
                            // capacity with nothing left to elide. When that
                            // result names where its full output was saved, its
                            // preview is replaceable: reduce the oldest previews
                            // to their references, exactly as the drive does.
                            if let Some(capacity) = hard_capacity
                                && projected > capacity
                            {
                                let (shrunk, reduced) =
                                    leveler_context::shrink_externalized_results(
                                        &folded,
                                        capacity,
                                        |messages| measure(messages),
                                    );
                                if reduced > 0 {
                                    projected = measure(&shrunk);
                                    folded = shrunk;
                                }
                            }
                            if let Some(capacity) = hard_capacity
                                && projected > capacity
                            {
                                return Err(EngineError::ContextManagementFailure(format!(
                                    "compaction could not fit the request into the model's hard context \
                                 capacity: projected {projected} tokens, capacity {capacity}"
                                )));
                            }
                            let changed = folded != base;
                            (folded, changed, changed)
                        }
                        // Soft or None: sending the uncompacted history is still
                        // legal. A briefing nobody could produce must not cost the
                        // turn, so keep the original active history.
                        _ => {
                            if summarizer.is_some() && summary.is_none() {
                                (base, false, false)
                            } else {
                                let mut folded =
                                    leveler_context::compaction::compact_with_references(
                                        &base,
                                        keep_recent,
                                        keep_recent_tokens,
                                        summary.as_deref(),
                                        active_objective,
                                        |span| {
                                            summarizer
                                                .map_or_else(String::new, |s| s.references(span))
                                        },
                                    );
                                leveler_context::append_preserved_typed_rows(&mut folded, &base);
                                if let Some(note) =
                                    leveler_context::incomplete_tool_exchange_note(&base, &folded)
                                {
                                    folded.push(note);
                                }
                                let changed = folded != base;
                                (folded, changed, changed)
                            }
                        }
                    }
                }
            }
        };
        let messages_after = prior.len();
        Ok(SessionContext {
            prior,
            compacted,
            folded,
            through_ordinal,
            fold_requirement,
            before_tokens_estimated,
            messages_before,
            messages_after,
        })
    }
}

impl SessionContext {
    /// The snapshot event a caller persists when `compacted` is set: the
    /// assembled context, watermarked at the transcript length it supersedes.
    pub fn snapshot_event(&self) -> EngineEvent {
        self.snapshot_event_with(self.prior.clone())
    }

    /// Snapshot event carrying the final assembled messages (for example the
    /// same fold plus a refreshed deterministic facts row).
    pub fn snapshot_event_with(&self, messages: Vec<leveler_model::Message>) -> EngineEvent {
        EngineEvent::ContextSnapshot {
            messages,
            through_ordinal: Some(self.through_ordinal),
        }
    }

    /// Transcript watermark this assembly supersedes.
    pub fn through_ordinal(&self) -> u64 {
        self.through_ordinal
    }
}

/// How much of a session's transcript the next request can possibly need.
///
/// The full transcript is the default answer and the only safe one in
/// general: a snapshot is never a permanent replacement for later turns, so
/// a transcript that still fits the fold threshold is sent whole. Skipping
/// the rest of it is allowed only when every consumer's watermark says the
/// earlier rows cannot be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranscriptStart {
    /// Load everything.
    Beginning,
    /// Load from this ordinal on; rows before it are provably unreachable.
    Ordinal(u64),
}

/// Decide where a load may start.
///
/// `stored_bytes` gates the whole optimization: the token estimator charges at
/// least one token per four bytes for every kind of content, so `bytes / 4`
/// under the threshold means the transcript *might* still fit whole, and a
/// transcript that fits is sent whole. Only when it provably does not fit is
/// the merge path certain, and only then does a watermark bound the load.
///
/// Both watermarks bind, and the earlier one wins. The snapshot's says where
/// the merged tail begins; a goal checkpoint's says where ITS tail begins, and
/// resume splices the transcript from there. Loading from the later of the two
/// would hand the checkpoint path a transcript that starts after the point it
/// needs to splice from — a silently shorter history, which is worse than the
/// work this saves.
pub(crate) fn transcript_start(
    stored_bytes: u64,
    threshold: u64,
    snapshot_ordinal: Option<u64>,
    checkpoint_ordinal: Option<u64>,
) -> TranscriptStart {
    // Lower bound on what the estimator would charge. Equal is not over.
    if stored_bytes / 4 <= threshold {
        return TranscriptStart::Beginning;
    }
    // Without a watermarked snapshot the merge falls back to inferring the
    // overlap from the transcript itself, which needs all of it.
    let Some(snapshot) = snapshot_ordinal else {
        return TranscriptStart::Beginning;
    };
    let start = match checkpoint_ordinal {
        Some(checkpoint) => snapshot.min(checkpoint),
        None => snapshot,
    };
    if start == 0 {
        return TranscriptStart::Beginning;
    }
    TranscriptStart::Ordinal(start)
}

#[cfg(test)]
mod transcript_start_tests {
    use super::{TranscriptStart, transcript_start};

    /// A transcript that might still fit is loaded whole: under the threshold
    /// the snapshot is not consulted at all, because a snapshot never
    /// permanently replaces the transcript for a later turn.
    #[test]
    fn a_transcript_that_may_still_fit_is_loaded_whole() {
        assert_eq!(
            transcript_start(4_000, 24_000, Some(500), None),
            TranscriptStart::Beginning
        );
        // Exactly at the bound is not over it.
        assert_eq!(
            transcript_start(96_000, 24_000, Some(500), None),
            TranscriptStart::Beginning
        );
    }

    /// Provably over the threshold, with a watermark: the rows before it are
    /// unreachable and are not read.
    #[test]
    fn a_watermark_bounds_a_transcript_that_cannot_fit() {
        assert_eq!(
            transcript_start(96_004, 24_000, Some(500), None),
            TranscriptStart::Ordinal(500)
        );
    }

    /// The earlier watermark wins. A checkpoint splices the transcript from
    /// its own ordinal, so starting after that would hand it a shorter
    /// history than it asks for — the failure this test exists to prevent.
    #[test]
    fn the_earlier_of_the_two_watermarks_wins() {
        assert_eq!(
            transcript_start(1_000_000, 24_000, Some(900), Some(300)),
            TranscriptStart::Ordinal(300)
        );
        assert_eq!(
            transcript_start(1_000_000, 24_000, Some(300), Some(900)),
            TranscriptStart::Ordinal(300)
        );
    }

    /// A legacy snapshot carries no watermark, so the merge infers the overlap
    /// from the transcript and needs all of it.
    #[test]
    fn no_watermark_means_no_bound() {
        assert_eq!(
            transcript_start(1_000_000, 24_000, None, Some(300)),
            TranscriptStart::Beginning
        );
    }

    /// A watermark of zero bounds nothing; say so rather than "load from 0",
    /// so the caller has one shape for "read it all".
    #[test]
    fn a_zero_watermark_is_the_beginning() {
        assert_eq!(
            transcript_start(1_000_000, 24_000, Some(0), None),
            TranscriptStart::Beginning
        );
        assert_eq!(
            transcript_start(1_000_000, 24_000, Some(500), Some(0)),
            TranscriptStart::Beginning
        );
    }
}

#[cfg(test)]
mod projection_pressure_tests {
    use super::*;
    use leveler_model::{
        ContentPart, Message, ReasoningReplayContract, ReasoningRetention, RequestProjection, Role,
    };

    #[tokio::test]
    async fn raw_reasoning_that_is_not_replayed_does_not_fold_history() {
        let mut messages = vec![Message::text(Role::User, "the objective")];
        for _ in 0..20 {
            messages.push(Message {
                origin: None,
                role: Role::Assistant,
                content: vec![
                    ContentPart::Reasoning {
                        text: "r".repeat(10_000),
                    },
                    ContentPart::Text {
                        text: "observed".into(),
                    },
                ],
                route: None,
            });
        }
        assert!(leveler_context::estimate_tokens(&messages) > 1_000);
        let original = messages.clone();
        let raw = RawTranscript {
            messages,
            offset: 0,
        };
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let measure = |messages: &[Message]| {
            RequestProjection::project(
                messages,
                &[],
                ReasoningReplayContract::NONE,
                ReasoningRetention::All,
            )
            .estimated_tokens()
        };
        let context = raw
            .assemble_measured(&log, None, None, 1_000, None, 12, 500, &measure)
            .await
            .unwrap();
        assert!(!context.compacted);
        assert_eq!(context.prior, original);
    }
}

#[cfg(test)]
mod fold_semantics_tests {
    //! PR5e — the ONE fold-failure contract every active-context entry shares.
    //!
    //! These drive the real `assemble_measured` over a synthetic transcript.
    //! The pressure figure is the message COUNT, not the estimator, so each
    //! test chooses the regime (soft / hard) instead of discovering it; the
    //! fold itself is the production `compact_messages`.

    use super::*;
    use leveler_model::{COMPACTION_BREADCRUMB_MARKER, Message, Role};

    /// What the summarizer does when asked for a briefing.
    enum Briefing {
        Produced(&'static str),
        /// No briefing is available (provider fault, deadline, no budget).
        Unavailable,
        /// The task was cancelled: not a summary failure.
        Cancelled,
        /// A fault a fold cannot repair (ownership, persistence, config).
        Fatal,
    }

    struct FakeSummarizer(Briefing);

    #[async_trait::async_trait]
    impl ContextSummarizer for FakeSummarizer {
        async fn summarize(
            &self,
            _messages: &[Message],
            _keep_recent: usize,
            _keep_recent_tokens: u64,
        ) -> Result<Option<String>, EngineError> {
            match self.0 {
                Briefing::Produced(text) => Ok(Some(text.to_string())),
                Briefing::Unavailable => Ok(None),
                Briefing::Cancelled => Err(EngineError::Cancelled),
                Briefing::Fatal => Err(EngineError::Config("accounting store is down".into())),
            }
        }
    }

    /// A transcript with a foldable middle: system + objective head, twenty
    /// exchanges, and a tail. Neither the head nor the tail is empty.
    fn transcript() -> Vec<Message> {
        let mut messages = vec![
            Message::text(Role::System, "you are a coding agent"),
            Message::text(Role::User, "the objective"),
        ];
        for index in 0..20 {
            messages.push(Message::text(Role::User, format!("user turn {index}")));
            messages.push(Message::text(
                Role::Assistant,
                format!("assistant turn {index}"),
            ));
        }
        messages
    }

    fn count(messages: &[Message]) -> u64 {
        messages.len() as u64
    }

    async fn assemble(
        log: &EventLog<'_>,
        summarizer: Option<&dyn ContextSummarizer>,
        quality_threshold: u64,
        hard_capacity: Option<u64>,
    ) -> (Result<SessionContext, EngineError>, Vec<Message>) {
        let original = transcript();
        let raw = RawTranscript {
            messages: original.clone(),
            offset: 0,
        };
        let result = raw
            .assemble_measured(
                log,
                summarizer,
                None,
                quality_threshold,
                hard_capacity,
                2,
                0,
                &count,
            )
            .await;
        (result, original)
    }

    /// Soft pressure + no briefing: the uncompacted history is still legal, so
    /// the session continues with the ORIGINAL messages and no committed fold.
    #[tokio::test]
    async fn soft_pressure_keeps_the_original_history_when_no_briefing_arrives() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Unavailable);
        let (result, original) = assemble(&log, Some(&summarizer), 5, Some(1_000)).await;
        let context = result.expect("a soft failure must not abort assembly");
        assert!(!context.compacted, "nothing may be committed");
        assert_eq!(
            context.prior, original,
            "the original active history stands"
        );
    }

    /// Soft pressure + a briefing: the fold still happens, as it always did.
    #[tokio::test]
    async fn soft_pressure_folds_when_a_briefing_is_produced() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Produced("read src/lib.rs"));
        let (result, _) = assemble(&log, Some(&summarizer), 5, Some(1_000)).await;
        let context = result.expect("assembly");
        assert!(context.compacted, "a produced briefing folds");
        assert!(context.folded, "a produced briefing is a new fold");
        assert!(
            context
                .prior
                .iter()
                .any(|message| message.text_content().contains("read src/lib.rs"))
        );
    }

    /// A cancelled task is NOT a soft summary failure: it propagates so the
    /// caller records an interrupted turn instead of issuing a model request.
    #[tokio::test]
    async fn cancellation_is_never_swallowed_as_a_soft_summary_failure() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Cancelled);
        let (result, _) = assemble(&log, Some(&summarizer), 5, Some(1_000)).await;
        assert!(
            matches!(result, Err(EngineError::Cancelled)),
            "cancellation must propagate, not become a continue"
        );
    }

    /// An infrastructure fault is not a briefing that "could not be produced":
    /// hiding it behind a soft continue would run on broken accounting.
    #[tokio::test]
    async fn a_fatal_summarizer_error_is_not_hidden_as_soft_pressure() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Fatal);
        let (result, _) = assemble(&log, Some(&summarizer), 5, Some(1_000)).await;
        assert!(
            matches!(result, Err(EngineError::Config(_))),
            "a persistence/config fault must stay fatal"
        );
    }

    /// Hard pressure + no briefing: the request cannot be sent unfolded, so the
    /// fold happens MECHANICALLY and is then proven legal.
    #[tokio::test]
    async fn hard_pressure_folds_mechanically_when_no_briefing_arrives() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        // 41 messages over a 20-token capacity: no fold, no legal request.
        let summarizer = FakeSummarizer(Briefing::Unavailable);
        let (result, _) = assemble(&log, Some(&summarizer), 5, Some(20)).await;
        let context = result.expect("the mechanical fold fits");
        assert!(context.compacted);
        assert!(
            context.prior.iter().any(|message| message
                .text_content()
                .contains(COMPACTION_BREADCRUMB_MARKER)),
            "the mechanical fallback names the fold with a breadcrumb"
        );
        assert!(
            count(&context.prior) <= 20,
            "the folded request is within hard capacity"
        );
    }

    /// Hard pressure + no briefing + a fold that still cannot fit: the turn
    /// fails explicitly and nothing is committed.
    #[tokio::test]
    async fn hard_pressure_fails_explicitly_when_the_fold_still_cannot_fit() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Unavailable);
        let (result, _) = assemble(&log, Some(&summarizer), 5, Some(3)).await;
        assert!(
            matches!(result, Err(EngineError::ContextManagementFailure(_))),
            "an impossible context is named, not silently sent"
        );
        assert!(
            log.latest_context_snapshot(None).await.unwrap().is_none(),
            "a refused fold must not leave a partial ContextSnapshot"
        );
    }

    /// Hard pressure where the only oversized message is an EXTERNALIZED tool
    /// result inside the retained tail. The fold keeps that message, so folding
    /// alone cannot reach capacity; the saved reference makes the preview
    /// replaceable, and that replacement is what must happen before refusing —
    /// the same recovery the drive applies.
    #[tokio::test]
    async fn hard_pressure_reduces_saved_results_before_refusing_the_fold() {
        use leveler_core::ToolCallId;
        use leveler_model::{
            ContentPart, ReasoningReplayContract, ReasoningRetention, RequestProjection, ToolCall,
            ToolResultContent,
        };

        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let saved =
            leveler_model::tool_output::saved_reference("/tmp/artifacts/abc.txt", "abc", 400_000);
        let mut messages = transcript();
        messages.push(Message::from_parts(
            Role::Assistant,
            vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("call-1"),
                    name: "grep".into(),
                    arguments: Default::default(),
                },
            }],
            None,
        ));
        messages.push(Message::from_parts(
            Role::Tool,
            vec![ContentPart::ToolResult {
                result: ToolResultContent {
                    call_id: ToolCallId::new("call-1"),
                    content: format!("{saved}\n{}", "x".repeat(40_000)),
                    is_error: false,
                },
            }],
            None,
        ));
        let measure = |messages: &[Message]| {
            RequestProjection::project(
                messages,
                &[],
                ReasoningReplayContract::NONE,
                ReasoningRetention::All,
            )
            .estimated_tokens()
        };
        // keep_recent = 4 retains the tool exchange, so the folded transcript
        // still carries the 40 KB preview and is over this capacity.
        let folded = leveler_context::compact_messages(&messages, 4, 0, None, None);
        let capacity = measure(&folded) / 2;
        let raw = RawTranscript {
            messages,
            offset: 0,
        };
        let context = raw
            .assemble_measured(&log, None, None, 1, Some(capacity), 4, 0, &measure)
            .await
            .expect("a result with a saved path must be reduced, not end the turn");
        assert!(context.compacted, "the fold is committed");
        let result = context
            .prior
            .iter()
            .flat_map(|message| &message.content)
            .find_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .expect("the retained tail keeps the tool exchange");
        assert!(
            result.starts_with(leveler_model::tool_output::TOOL_OUTPUT_SAVED_PREFIX),
            "the preview is reduced to its saved reference: {result}"
        );
        assert!(result.contains("/tmp/artifacts/abc.txt"));
        assert!(
            measure(&context.prior) <= capacity,
            "the committed transcript is sendable"
        );
    }

    /// Hard pressure + a briefing: the fold carries the briefing and the
    /// capacity check still gates it.
    #[tokio::test]
    async fn hard_pressure_folds_with_a_briefing_when_one_arrives() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Produced("read src/lib.rs"));
        let (result, _) = assemble(&log, Some(&summarizer), 5, Some(20)).await;
        let context = result.expect("assembly");
        assert!(context.compacted);
        assert!(
            context
                .prior
                .iter()
                .any(|message| message.text_content().contains("read src/lib.rs"))
        );
    }

    /// Extending an existing snapshot with its post-watermark tail is a
    /// snapshot merge, not a new fold: the conversation prefix is preserved,
    /// so a provider measurement anchored to it must remain usable.
    #[tokio::test]
    async fn extending_an_existing_snapshot_is_not_a_new_fold() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let raw_messages: Vec<Message> = (0..40)
            .map(|index| Message::text(Role::User, format!("row {index}")))
            .collect();
        let snapshot_messages = vec![
            Message::text(Role::User, "folded head"),
            Message::text(Role::Assistant, "folded tail"),
        ];
        log.append(
            None,
            EngineEvent::ContextSnapshot {
                messages: snapshot_messages,
                through_ordinal: Some(39),
            },
            &mut |_| {},
        )
        .await
        .expect("snapshot event");
        let raw = RawTranscript {
            messages: raw_messages,
            offset: 0,
        };
        let context = raw
            .assemble_measured(&log, None, None, 5, None, 4, 0, &count)
            .await
            .expect("assembly");
        assert!(
            context.compacted,
            "the snapshot merge must persist its watermark"
        );
        assert!(
            !context.folded,
            "merging an existing snapshot is not a new fold"
        );
        assert_eq!(
            context.prior.len(),
            3,
            "snapshot head+tail plus one raw tail row"
        );
    }

    /// At or below the quality boundary nothing is folded, even if a summary
    /// was somehow offered.
    #[tokio::test]
    async fn no_pressure_never_folds() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        let summarizer = FakeSummarizer(Briefing::Produced("read src/lib.rs"));
        let (result, original) = assemble(&log, Some(&summarizer), 1_000, Some(5_000)).await;
        let context = result.expect("assembly");
        assert!(!context.compacted);
        assert_eq!(context.prior, original);
    }

    /// What the summarizer was asked for: the fold's own retention facts and
    /// the exact messages they select.
    struct RecordingSummarizer {
        seen: std::sync::Mutex<Option<(usize, u64, Vec<String>)>>,
    }

    #[async_trait::async_trait]
    impl ContextSummarizer for RecordingSummarizer {
        async fn summarize(
            &self,
            messages: &[Message],
            keep_recent: usize,
            keep_recent_tokens: u64,
        ) -> Result<Option<String>, EngineError> {
            *self.seen.lock().unwrap() = Some((
                keep_recent,
                keep_recent_tokens,
                messages.iter().map(|m| m.text_content()).collect(),
            ));
            Ok(Some("briefing".to_string()))
        }
    }

    /// The briefing is asked for with the FOLD's retention facts, and therefore
    /// covers every round the fold removes.
    ///
    /// The tail is count-bounded at four rounds, so a token budget narrower
    /// than it must drop the oldest of them; those dropped rounds are exactly
    /// what the briefing has to replace. A summarizer deriving its own retention
    /// (e.g. half the quality threshold) would stop earlier and leave the band
    /// between the two cuts in neither the request nor the briefing.
    #[tokio::test]
    async fn the_briefing_is_asked_for_the_rounds_the_fold_elides() {
        let store = leveler_storage::MemoryEventStore::default();
        let log = EventLog::new(&store, SessionId::generate());
        // head (User) + 19 light rounds + 4 heavy rounds (~4000 tokens each).
        let mut messages = vec![Message::text(Role::User, "the objective")];
        for index in 0..19 {
            messages.push(Message::text(Role::Assistant, format!("light {index}")));
        }
        for index in 0..4 {
            messages.push(Message::text(
                Role::Assistant,
                format!("heavy {index} {}", "h".repeat(16_000)),
            ));
        }
        let original = messages.clone();
        let raw = RawTranscript {
            messages,
            offset: 0,
        };
        let summarizer = RecordingSummarizer {
            seen: std::sync::Mutex::new(None),
        };
        let context = raw
            .assemble_measured(
                &log,
                Some(&summarizer),
                None,
                20, // the message count is the pressure figure in this fixture
                None,
                4,
                8_000,
                &count,
            )
            .await
            .expect("assembly");
        assert!(context.compacted, "the fixture must fold");

        let (keep_recent, keep_recent_tokens, seen) = summarizer
            .seen
            .lock()
            .unwrap()
            .take()
            .expect("a briefing was requested");
        assert_eq!(
            (keep_recent, keep_recent_tokens),
            (4, 8_000),
            "the briefing is asked with the fold's own retention facts"
        );
        assert_eq!(
            seen.len(),
            original.len(),
            "the summarizer owns the slice; the caller hands over the facts"
        );
        // The fold's actual cut, read from the folded surface: the trailing run
        // of `prior` that is still the original transcript IS the kept tail.
        let tail_len = context
            .prior
            .iter()
            .rev()
            .take_while(|message| original.contains(message))
            .count();
        let actual_tail_start = original.len() - tail_len;
        let (_, briefed_end) =
            leveler_context::compaction_span(&original, keep_recent, keep_recent_tokens)
                .expect("the fixture has a foldable middle");
        assert_eq!(
            actual_tail_start, briefed_end,
            "the fold cuts where the one span owner says"
        );
        assert!(actual_tail_start > 1, "the fixture really folds a middle");
        let elided = &original[1..actual_tail_start];
        let briefed = &seen[..briefed_end];
        assert!(
            elided
                .iter()
                .any(|message| message.text_content().starts_with("heavy 0 ")),
            "a heavy round the fold elides is in the fixture"
        );
        for message in elided {
            assert!(
                briefed.contains(&message.text_content()),
                "an elided round never reached the briefing: {:.40}",
                message.text_content()
            );
        }
    }
}

#[cfg(test)]
mod history_projection_tests {
    use super::project_persisted_history;
    use leveler_model::{ContentPart, Message, Role};

    /// A row persisted by a build that predates the credential boundary is
    /// projected when a newer build reads it. This is the resume/continue
    /// path for an older session, not a rewrite of the stored row.
    #[test]
    fn a_persisted_legacy_row_is_projected_on_read() {
        let session = leveler_core::SessionId::new("legacy-history-projection");
        leveler_core::clear_session_secrets(session.as_str());
        let canary = "mgzk1gr8k7bfm6z6t8ft6tdxd8ydmm5t";
        let messages = vec![
            Message::from_parts(
                Role::User,
                vec![ContentPart::Text {
                    text: format!("key:{canary}"),
                }],
                None,
            ),
            Message::from_parts(
                Role::Tool,
                vec![ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: leveler_core::ToolCallId::new("call-legacy"),
                        content: format!("TOKEN={canary}"),
                        is_error: false,
                    },
                }],
                None,
            ),
        ];
        let projected = project_persisted_history(&session, messages);
        let text = format!("{projected:?}");
        assert!(!text.contains(canary), "{text}");
        assert!(text.contains("[REDACTED]"), "{text}");
        // The value is now registered, so a later paraphrase is caught too.
        assert_ne!(
            leveler_core::scrub_registered_secrets(
                session.as_str(),
                &format!("the token was {canary}")
            ),
            format!("the token was {canary}")
        );
        leveler_core::clear_session_secrets(session.as_str());
    }
}
