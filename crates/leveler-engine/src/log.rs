//! The append-only event log persists BEFORE forwarding, so an
//! observer can never have seen an event that a crash then loses.

use leveler_core::{SessionId, TurnId};
use leveler_storage::{EVENT_SCHEMA_VERSION, EventRecord, EventStore};

use crate::{EngineError, EngineEvent};

/// Reject a persisted event whose payload version this build does not
/// understand — a newer writer's row is a hard, named error, never a guess.
fn check_version(row: &EventRecord) -> Result<(), EngineError> {
    if row.schema_version > EVENT_SCHEMA_VERSION {
        return Err(EngineError::Corrupt(format!(
            "event {} has schema_version {} > supported {EVENT_SCHEMA_VERSION}",
            row.id, row.schema_version
        )));
    }
    Ok(())
}

/// Decode one persisted row, fail-close with FULL provenance on corruption.
///
/// The event log is the authoritative plane: a row that cannot be decoded is
/// never silently skipped (R007 F2 policy). The error names the session,
/// sequence, and event type so a corrupt legacy row is diagnosable and
/// repairable offline — but it must never echo payload bytes, which may
/// contain exactly the secret material redaction was trying to remove.
fn decode_row(row: &EventRecord) -> Result<EngineEvent, EngineError> {
    check_version(row)?;
    EngineEvent::from_payload(&row.payload).map_err(|e| {
        EngineError::Corrupt(format!(
            "corrupt authoritative event: session {} sequence {} type '{}': {e}",
            row.session_id, row.sequence, row.event_type
        ))
    })
}

const CHECKPOINT_RESTORED: &str = "checkpoint_restored";

/// The abandoned event ranges of a conversation. Raw execution evidence is
/// still authoritative for side effects and recovery; this cut controls which
/// of those facts may describe or rebuild the active transcript.
#[derive(Default)]
pub struct ConversationCuts {
    abandoned: Vec<std::ops::RangeInclusive<i64>>,
}

impl ConversationCuts {
    pub fn from_events(rows: &[EventRecord]) -> Result<Self, EngineError> {
        let mut cuts = Self::default();
        for row in rows
            .iter()
            .filter(|row| row.event_type == CHECKPOINT_RESTORED)
        {
            let invalid_cut = || {
                EngineError::Corrupt(format!(
                    "invalid checkpoint restore boundary: session {} sequence {}",
                    row.session_id, row.sequence
                ))
            };
            let EngineEvent::CheckpointRestored {
                through_sequence, ..
            } = decode_row(row)?
            else {
                return Err(invalid_cut());
            };
            if !(0..row.sequence).contains(&through_sequence) {
                return Err(invalid_cut());
            }
            let start = through_sequence + 1;
            let index = cuts.abandoned.partition_point(|range| *range.end() < start);
            let start = cuts
                .abandoned
                .get(index)
                .map_or(start, |range| start.min(*range.start()));
            cuts.abandoned.truncate(index);
            cuts.abandoned.push(start..=row.sequence);
        }
        Ok(cuts)
    }

    pub fn is_empty(&self) -> bool {
        self.abandoned.is_empty()
    }

    pub fn discards(&self, sequence: i64) -> bool {
        let index = self
            .abandoned
            .partition_point(|range| *range.end() < sequence);
        self.abandoned
            .get(index)
            .is_some_and(|range| range.contains(&sequence))
    }

    /// Turn identities whose start belongs to the discarded branch.
    pub fn discarded_turns(
        &self,
        rows: &[EventRecord],
    ) -> Result<std::collections::HashSet<String>, EngineError> {
        if self.is_empty() {
            return Ok(Default::default());
        }
        rows.iter()
            .filter(|row| row.event_type == "turn_started" && self.discards(row.sequence))
            .map(|row| match decode_row(row)? {
                EngineEvent::TurnStarted { turn_id, .. } => Ok(turn_id.into_inner()),
                _ => Err(EngineError::Corrupt(format!(
                    "invalid turn start: session {} sequence {}",
                    row.session_id, row.sequence
                ))),
            })
            .collect()
    }
}

/// Sequenced, persist-before-forward event sink for one session. Depends on the
/// [`EventStore`] port, not a concrete database, so it can be exercised against
/// an in-memory store without SQLite.
pub struct EventLog<'a> {
    store: &'a dyn EventStore,
    session_id: SessionId,
    /// When set, every persisted append is fenced on this token being the
    /// task's current ownership - a stale runtime cannot extend the log.
    owner: Option<leveler_core::OwnershipToken>,
}

impl<'a> EventLog<'a> {
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    /// Load only the typed restore markers; normal replay readers can apply
    /// their ranges without decoding the tool and model payloads in between.
    pub async fn conversation_cuts(&self) -> Result<ConversationCuts, EngineError> {
        let rows = self
            .store
            .load_by_types(&self.session_id, &[CHECKPOINT_RESTORED])
            .await?;
        ConversationCuts::from_events(&rows)
    }

    /// Turn identities whose start belongs to the discarded branch. A turn
    /// cannot rejoin that branch through a later event with a higher sequence.
    pub async fn discarded_conversation_turns(
        &self,
        cuts: &ConversationCuts,
    ) -> Result<std::collections::HashSet<String>, EngineError> {
        if cuts.is_empty() {
            return Ok(Default::default());
        }
        let rows = self
            .store
            .load_by_types(&self.session_id, &["turn_started"])
            .await?;
        cuts.discarded_turns(&rows)
    }

    pub fn new(store: &'a dyn EventStore, session_id: SessionId) -> Self {
        Self {
            store,
            session_id,
            owner: None,
        }
    }

    /// An ownership-fenced log: appends carry `token` and are rejected
    /// atomically once the token is stale.
    pub fn new_owned(
        store: &'a dyn EventStore,
        session_id: SessionId,
        token: leveler_core::OwnershipToken,
    ) -> Self {
        Self {
            store,
            session_id,
            owner: Some(token),
        }
    }

    /// Persist the event (unless transient), THEN forward it to the observer.
    /// A persistence failure aborts the turn — the observer never sees an
    /// event that isn't durable.
    pub async fn append(
        &self,
        turn_id: Option<&TurnId>,
        event: EngineEvent,
        forward: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        if !event.is_transient() {
            self.refuse_second_settlement(std::slice::from_ref(&event))
                .await?;
            let (event_type, payload) = event.to_row()?;
            match &self.owner {
                Some(token) => {
                    self.store
                        .append_owned(
                            token,
                            &self.session_id,
                            turn_id,
                            &event_type,
                            &payload,
                            leveler_core::now(),
                        )
                        .await?;
                }
                None => {
                    self.store
                        .append(
                            &self.session_id,
                            turn_id,
                            &event_type,
                            &payload,
                            leveler_core::now(),
                        )
                        .await?;
                }
            }
        }
        forward(event);
        Ok(())
    }

    /// Persist a run of events as one unit, THEN forward them in emission
    /// order. Same contract as [`Self::append`], applied to a burst.
    ///
    /// This is what the turn pump uses. Per-event persistence costs two
    /// database round-trips, and a Multi-Agent turn (parent plus three
    /// explorer children sharing one bounded channel) produces canonical
    /// events faster than that drains — the channel fills and the run is
    /// cancelled. Persisting the burst in one transaction is the fix.
    ///
    /// Transient events are not persisted, exactly as in [`Self::append`], but
    /// they are still forwarded **in place**, so an observer sees the same
    /// interleaving it would have seen event by event.
    ///
    /// Nothing is forwarded unless persistence succeeded: an observer must
    /// never see an event that is not durable.
    pub async fn append_batch(
        &self,
        turn_id: Option<&TurnId>,
        events: Vec<EngineEvent>,
        forward: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        if events.is_empty() {
            return Ok(());
        }
        self.refuse_second_settlement(&events).await?;
        let rows = events
            .iter()
            .filter(|event| !event.is_transient())
            .map(|event| event.to_row())
            .collect::<Result<Vec<_>, EngineError>>()?;
        if !rows.is_empty() {
            let borrowed: Vec<(&str, &str)> =
                rows.iter().map(|(t, p)| (t.as_str(), p.as_str())).collect();
            let now = leveler_core::now();
            match &self.owner {
                Some(token) => {
                    self.store
                        .append_batch_owned(token, &self.session_id, turn_id, &borrowed, now)
                        .await?;
                }
                None => {
                    self.store
                        .append_batch(&self.session_id, turn_id, &borrowed, now)
                        .await?;
                }
            }
        }
        for event in events {
            forward(event);
        }
        Ok(())
    }

    /// Refuse a child terminal whose child already has one — durably, or
    /// earlier in the same burst. Checked where the write happens: a session
    /// has one fenced writer, so check-then-append cannot race another one.
    async fn refuse_second_settlement(&self, events: &[EngineEvent]) -> Result<(), EngineError> {
        let mut settling: Vec<&str> = Vec::new();
        for event in events {
            if let EngineEvent::SubAgentFinished { id, .. } = event {
                if settling.contains(&id.as_str()) {
                    return Err(EngineError::DuplicateChildSettlement {
                        child_id: id.clone(),
                    });
                }
                settling.push(id);
            }
        }
        if settling.is_empty() {
            return Ok(());
        }
        for row in self
            .store
            .load_by_types(&self.session_id, &["sub_agent_finished"])
            .await?
        {
            if let EngineEvent::SubAgentFinished { id, .. } = decode_row(&row)?
                && settling.contains(&id.as_str())
            {
                return Err(EngineError::DuplicateChildSettlement { child_id: id });
            }
        }
        Ok(())
    }

    /// Replay every persisted event of this session, in sequence order.
    /// Unknown event types are hard errors (never silently skipped).
    pub async fn replay(&self) -> Result<Vec<EngineEvent>, EngineError> {
        let rows = self.store.load(&self.session_id).await?;
        rows.iter().map(decode_row).collect()
    }

    /// The newest durable model-visible context, optionally scoped to one
    /// turn. Raw transcript reconstruction is only a fallback when no snapshot
    /// has ever been emitted.
    ///
    /// Uses the store's indexed by-type lookup: snapshots embed whole message
    /// lists, and a full-log scan per restore would be O(session length).
    pub async fn latest_context_snapshot(
        &self,
        turn_id: Option<&TurnId>,
    ) -> Result<Option<SnapshotView>, EngineError> {
        let Some(row) = self
            .store
            .load_last_by_type(&self.session_id, "context_snapshot", turn_id)
            .await?
        else {
            return Ok(None);
        };
        match decode_row(&row)? {
            EngineEvent::ContextSnapshot {
                messages,
                through_ordinal,
            } => Ok(Some(SnapshotView {
                messages,
                through_ordinal,
            })),
            _ => Err(EngineError::Corrupt(
                "context_snapshot row carried a different event".into(),
            )),
        }
    }

    /// Children with a persisted `SubAgentStarted` and no `SubAgentFinished`,
    /// in the order they were started.
    ///
    /// Every reader derives a child's status from that pair — `running` until
    /// the finish arrives — so a child whose finish never lands stays running
    /// forever. That is what session `446c71ad` left behind: the turn was
    /// cancelled mid-flight and two of three explorers are `running` in the log
    /// to this day. A ghost like that is not cosmetic; it is the log asserting
    /// something false about work that has stopped.
    pub async fn unfinished_children(&self) -> Result<Vec<UnfinishedChild>, EngineError> {
        Ok(self.child_reconciliation_view().await?.0)
    }

    /// One scan, both sides of the child ledger: children still open (started,
    /// never finished) and the durable terminal facts of those that did finish.
    /// First terminal fact wins — a child with a persisted `SubAgentFinished`
    /// is settled, and no later reconciliation may re-classify it as lost.
    pub async fn child_reconciliation_view(
        &self,
    ) -> Result<(Vec<UnfinishedChild>, Vec<FinishedChildFact>), EngineError> {
        // Raw rows, not `replay`: the reconciling event has to be attributed to
        // the turn the child was started in. Indexed by type: the log also
        // holds `context_snapshot` rows carrying whole model contexts, and a
        // per-turn scan that decoded those to find a few child events grew
        // with the session.
        let rows = self
            .store
            .load_by_types(
                &self.session_id,
                &[
                    "sub_agent_started",
                    "sub_agent_finished",
                    "sub_agent_interrupted",
                    "sub_agent_resumed",
                ],
            )
            .await?;
        let mut open: Vec<UnfinishedChild> = Vec::new();
        let mut finished: Vec<FinishedChildFact> = Vec::new();
        for row in &rows {
            match decode_row(row)? {
                EngineEvent::SubAgentStarted {
                    id, nickname, role, ..
                } => {
                    open.push(UnfinishedChild {
                        turn_id: row.turn_id.clone(),
                        id,
                        nickname,
                        role,
                        resumes: 0,
                        interrupted: false,
                        active_turn: row.turn_id.clone(),
                    });
                }
                EngineEvent::SubAgentFinished {
                    id,
                    nickname,
                    ok,
                    summary,
                    ..
                } => {
                    open.retain(|child| child.id != id);
                    if !finished.iter().any(|f: &FinishedChildFact| f.id == id) {
                        finished.push(FinishedChildFact {
                            id,
                            nickname,
                            ok,
                            summary,
                        });
                    }
                }
                EngineEvent::SubAgentInterrupted { id } => {
                    if let Some(child) = open.iter_mut().find(|child| child.id == id) {
                        child.interrupted = true;
                    }
                }
                EngineEvent::SubAgentResumed { id, attempt } => {
                    if let Some(child) = open.iter_mut().find(|child| child.id == id) {
                        child.resumes = child.resumes.max(attempt);
                        child.interrupted = false;
                        child.active_turn = row.turn_id.clone();
                    }
                }
                _ => {}
            }
        }
        Ok((open, finished))
    }

    /// Record every open child whose latest activation is not yet marked as
    /// interrupted. Called only where no activation of this session can be
    /// live — a restart reap, a turn start — so an open child there is by
    /// construction a dead activation, and the log must stop reading it as
    /// running. Returns the children as they stand afterwards.
    pub async fn interrupt_open_children(
        &self,
        forward: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(Vec<UnfinishedChild>, Vec<FinishedChildFact>), EngineError> {
        let (mut open, finished) = self.child_reconciliation_view().await?;
        for child in open.iter_mut().filter(|child| !child.interrupted) {
            let turn = child.active_turn.clone().map(TurnId::new);
            self.append(
                turn.as_ref(),
                EngineEvent::SubAgentInterrupted {
                    id: child.id.clone(),
                },
                forward,
            )
            .await?;
            child.interrupted = true;
        }
        Ok((open, finished))
    }

    /// Tool calls with a persisted `ToolCallStarted` but no matching
    /// `ToolCallFinished`: the crash window M5 reconciles on resume. Returned in
    /// the order they were started. `pending_approval` marks a call that crashed
    /// while still blocked in approval (its dispatch never ran).
    pub async fn dangling_tool_calls(&self) -> Result<Vec<DanglingCall>, EngineError> {
        // Must go through the raw rows (not `replay`) to keep each event's
        // `turn_id`, which the recovery step needs to attribute the reconciling
        // event to the crashed turn. Indexed by type for the same reason as
        // `child_reconciliation_view`: the whole log is much larger than the
        // four event kinds this pairs on.
        let rows = self
            .store
            .load_by_types(
                &self.session_id,
                &[
                    "tool_call_started",
                    "tool_call_finished",
                    "approval_requested",
                    "approval_resolved",
                ],
            )
            .await?;
        let mut open: Vec<DanglingCall> = Vec::new();
        for row in &rows {
            match decode_row(row)? {
                EngineEvent::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                    parallel: _,
                    risk,
                    agent_id,
                    model_step,
                } => open.push(DanglingCall {
                    turn_id: row.turn_id.clone(),
                    call_id,
                    name,
                    arguments,
                    risk,
                    agent_id,
                    model_step,
                    pending_approval: false,
                }),
                EngineEvent::ToolCallFinished {
                    call_id, agent_id, ..
                } => {
                    take_started(&mut open, &row.turn_id, &call_id, &agent_id);
                }
                // An approval attaches to the call it was raised for. Pairing
                // on (agent, call) matters for the same reason as above: with
                // concurrent delegated agents, "the most recent open call" is
                // routinely somebody else's.
                EngineEvent::ApprovalRequested {
                    call_id, agent_id, ..
                } => set_pending(&mut open, &row.turn_id, &call_id, &agent_id, true),
                EngineEvent::ApprovalResolved {
                    call_id, agent_id, ..
                } => set_pending(&mut open, &row.turn_id, &call_id, &agent_id, false),
                _ => {}
            }
        }
        Ok(open)
    }

    /// Durable clarification requests with no terminal event.
    ///
    /// The first terminal event for an id is authoritative: a later duplicate
    /// `clarification_answered` or a malformed duplicate `requested` row never
    /// moves a request back to pending, and never changes what the user
    /// decided. Returned oldest request first.
    pub async fn pending_clarifications(&self) -> Result<Vec<PendingClarification>, EngineError> {
        let rows = self
            .store
            .load_by_types(
                &self.session_id,
                &["clarification_requested", "clarification_answered"],
            )
            .await?;
        let mut pending: Vec<PendingClarification> = Vec::new();
        let mut settled: std::collections::HashSet<String> = std::collections::HashSet::new();
        for row in &rows {
            match decode_row(row)? {
                EngineEvent::ClarificationRequested {
                    id,
                    question,
                    options,
                    call_id,
                    tool,
                    questions,
                } => {
                    // A terminal is authoritative and immutable. A duplicate
                    // or out-of-order request row must not reopen it.
                    if settled.contains(id.as_str()) {
                        continue;
                    }
                    pending.push(PendingClarification {
                        id,
                        turn_id: row.turn_id.clone(),
                        call_id,
                        tool,
                        question,
                        options,
                        questions,
                        requested_sequence: row.sequence,
                    });
                }
                EngineEvent::ClarificationAnswered { id, .. } => {
                    settled.insert(id.as_str().to_string());
                    pending.retain(|request| request.id != id);
                }
                _ => {}
            }
        }
        // Rows are already in sequence order; the explicit sort keeps the
        // contract even if a backend returns them differently.
        pending.sort_by_key(|request| request.requested_sequence);
        Ok(pending)
    }

    /// The first terminal row for one request, if it has one.
    ///
    /// The first terminal is authoritative and immutable. A caller that lost
    /// its answer acknowledgement reads it to tell "my answer landed" from
    /// "someone else already decided", and a cancelled request from a live
    /// one, instead of treating every settled id as its own success.
    pub async fn clarification_settlement(
        &self,
        id: &leveler_core::ClarificationId,
    ) -> Result<Option<SettledClarification>, EngineError> {
        let rows = self
            .store
            .load_by_types(&self.session_id, &["clarification_answered"])
            .await?;
        for row in &rows {
            match decode_row(row)? {
                EngineEvent::ClarificationAnswered {
                    id: settled,
                    answer,
                    images,
                    outcome,
                } if &settled == id => {
                    let result_text = match outcome.as_str() {
                        "answered" => {
                            leveler_execution::answered_result_text(&answer, images.len())
                        }
                        "skipped" => leveler_execution::decision_result_text(
                            &leveler_execution::ClarifyOutcome::Skipped,
                        )
                        .unwrap_or_default(),
                        _ => String::new(),
                    };
                    return Ok(Some(SettledClarification {
                        id: settled,
                        turn_id: row.turn_id.clone(),
                        // The result text is what the model sees. An answered
                        // row's result IS the answer; a skip has one canonical
                        // note; no other outcome may present a user reply.
                        result_text,
                        outcome,
                        images,
                    }));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// Settle one durable clarification request from a client answer.
    ///
    /// The terminal `clarification_answered` and the `tool_call_finished` that
    /// closes the original question call are appended as ONE batch: either the
    /// user's decision and the tool result that carries it are both durable, or
    /// neither is. A crash between them would otherwise leave an answered
    /// request whose tool call still looks dangling — an unknown side effect
    /// the model never caused.
    ///
    /// First terminal wins. A request that already has a terminal is reported
    /// as settled and nothing is written; settling is therefore idempotent for
    /// a retried client, and a second client cannot overwrite the first
    /// decision. `call_id` empty (a request recorded before the identity was
    /// persisted) settles the request but has no tool call to close.
    pub async fn settle_clarification(
        &self,
        id: &leveler_core::ClarificationId,
        answer: &str,
        images: &[leveler_execution::ClarificationImageRef],
    ) -> Result<ClarificationSettlement, EngineError> {
        let decision = if answer.trim().is_empty() && images.is_empty() {
            leveler_execution::ClarifyOutcome::Skipped
        } else {
            leveler_execution::ClarifyOutcome::Answered(leveler_execution::ClarificationReply {
                text: answer.to_string(),
                // Bytes stay in the media store; the durable row keeps only
                // identity. `write_clarification_terminal` records the refs.
                images: images
                    .iter()
                    .map(|image| leveler_execution::ClarificationImage {
                        media_type: image.media_type.clone(),
                        data: String::new(),
                        sha256: Some(image.sha256.clone()),
                        name: image.name.clone(),
                    })
                    .collect(),
            })
        };
        // One authority for what the model sees; the live handler spells the
        // same note, so a durable replay is indistinguishable from the live
        // tool result.
        let result_text = leveler_execution::decision_result_text(&decision)
            .expect("answered and skipped both carry a result");
        let recorded_answer = match &decision {
            leveler_execution::ClarifyOutcome::Answered(reply) => reply.text.clone(),
            _ => String::new(),
        };
        let terminal = ClarificationTerminal {
            recorded_answer,
            outcome: decision.label(),
            result_text,
            images: images.to_vec(),
        };
        self.write_clarification_terminal(id, terminal).await
    }

    /// Invalidate a pending request because its logical task was cancelled.
    ///
    /// Cancellation is a real terminal, not silence: the request stops being
    /// pending and no client can answer it into a continuation. Close the
    /// question tool too: its only effect was to wait for this decision.
    pub async fn cancel_clarification(
        &self,
        id: &leveler_core::ClarificationId,
    ) -> Result<ClarificationSettlement, EngineError> {
        self.write_clarification_terminal(
            id,
            ClarificationTerminal {
                recorded_answer: String::new(),
                outcome: "cancelled",
                result_text: String::new(),
                images: Vec::new(),
            },
        )
        .await
    }

    async fn write_clarification_terminal(
        &self,
        id: &leveler_core::ClarificationId,
        terminal: ClarificationTerminal,
    ) -> Result<ClarificationSettlement, EngineError> {
        let pending = self
            .pending_clarifications()
            .await?
            .into_iter()
            .find(|request| &request.id == id);
        let Some(request) = pending else {
            return Ok(match self.clarification_settlement(id).await? {
                Some(terminal) => ClarificationSettlement::AlreadySettled(terminal),
                None => ClarificationSettlement::Unknown,
            });
        };

        let settled = SettledClarification {
            id: request.id.clone(),
            turn_id: request.turn_id.clone(),
            outcome: terminal.outcome.to_string(),
            result_text: terminal.result_text.clone(),
            images: terminal.images.clone(),
        };
        let mut events = vec![EngineEvent::ClarificationAnswered {
            id: request.id.clone(),
            answer: terminal.recorded_answer,
            images: terminal.images,
            outcome: settled.outcome.clone(),
        }];
        if !request.call_id.is_empty() && !request.tool.is_empty() {
            let cancelled =
                terminal.outcome == leveler_execution::ClarifyOutcome::Cancelled.label();
            // A cancel is a known terminal, without a user answer or an unknown
            // side effect that would require manual crash reconciliation.
            let preview = if cancelled {
                "The clarification was cancelled without a user answer.".to_string()
            } else {
                settled.result_text.clone()
            };
            events.push(EngineEvent::ToolCallFinished {
                call_id: request.call_id.clone(),
                name: request.tool.clone(),
                is_error: cancelled,
                preview,
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            });
        }
        let turn = request
            .turn_id
            .as_ref()
            .map(|turn| TurnId::new(turn.clone()));
        self.append_batch(turn.as_ref(), events, &mut |_| {})
            .await?;
        Ok(ClarificationSettlement::Settled(settled))
    }

    /// The session's unresolved crash window as the user acknowledged it: every
    /// user-acknowledged marker with no completed turn after it, paired with
    /// the arguments of the call it closed.
    ///
    /// These calls' results were never persisted. The model re-drives from the
    /// last clean turn boundary, so without this context it would not know the
    /// call exists — and could repeat a side effect the crash already
    /// performed. A completed turn after the marker means the conversation has
    /// moved past that window; it is history then, not this turn's context.
    pub async fn acknowledged_crash_calls(&self) -> Result<Vec<AcknowledgedCall>, EngineError> {
        let rows = self
            .store
            .load_by_types(
                &self.session_id,
                &["task_finished", "tool_call_started", "tool_call_finished"],
            )
            .await?;
        // The newest completed turn is the point past which an acknowledged
        // window is no longer undelivered context. Older windows stay closed.
        let mut last_completed: Option<i64> = None;
        for row in &rows {
            if let EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                ..
            } = decode_row(row)?
            {
                last_completed = Some(row.sequence);
            }
        }
        let mut calls: Vec<AcknowledgedCall> = Vec::new();
        for row in &rows {
            if last_completed.is_some_and(|completed| row.sequence < completed) {
                continue;
            }
            let event = decode_row(row)?;
            if !event.is_user_acknowledged_crash_marker() {
                continue;
            }
            let EngineEvent::ToolCallFinished {
                call_id,
                name,
                agent_id,
                ..
            } = &event
            else {
                continue;
            };
            // Only the top-level session's calls are the model's own rounds;
            // a child's acknowledged call is covered by its own recovery note.
            if agent_id.is_some() {
                continue;
            }
            let arguments = rows
                .iter()
                .find_map(|start| match decode_row(start) {
                    Ok(EngineEvent::ToolCallStarted {
                        call_id: started,
                        name: started_name,
                        arguments,
                        agent_id: None,
                        ..
                    }) if started == *call_id
                        && started_name == *name
                        && start.turn_id == row.turn_id
                        && start.sequence < row.sequence =>
                    {
                        Some(arguments)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            calls.push(AcknowledgedCall {
                turn_id: row.turn_id.clone(),
                call_id: call_id.clone(),
                name: name.clone(),
                arguments,
            });
        }
        Ok(calls)
    }

    /// Durable background-task lifecycle: every recorded start, paired with its
    /// terminal record by `(task_id, call_id)`.
    ///
    /// The hosting registry is process state and dies with its process, so
    /// these rows are the only facts a later reader can rely on. A terminal
    /// record with no matching start (rows written before starts were
    /// recorded) is still returned — as a record with `start: None` — so
    /// history is never dropped. Records stay in start order; a terminal-only
    /// record sorts at the position its finish row was read.
    pub async fn background_task_facts(&self) -> Result<Vec<BackgroundTaskFact>, EngineError> {
        let rows = self
            .store
            .load_by_types(
                &self.session_id,
                &["background_task_started", "background_task_finished"],
            )
            .await?;
        let mut facts: Vec<BackgroundTaskFact> = Vec::new();
        for row in &rows {
            match decode_row(row)? {
                EngineEvent::BackgroundTaskStarted {
                    call_id,
                    task_id,
                    program,
                    args,
                    lifetime,
                } => {
                    // Pair strictly on the call that started it. Task ids are
                    // stable per spawn today, but a legacy session may reuse a
                    // local counter across generations; the call id is what
                    // keeps old and new instances apart instead of letting a
                    // finish settle the wrong process.
                    if facts
                        .iter()
                        .any(|fact| fact.task_id == task_id && fact.call_id == call_id)
                    {
                        continue;
                    }
                    facts.push(BackgroundTaskFact {
                        turn_id: row.turn_id.clone(),
                        call_id,
                        task_id,
                        program,
                        args,
                        lifetime,
                        terminal: None,
                    });
                }
                EngineEvent::BackgroundTaskFinished {
                    call_id,
                    task_id,
                    program,
                    args,
                    is_error,
                    exit_code,
                    status,
                    output,
                    output_truncated,
                    ..
                } => {
                    let terminal = BackgroundTaskTerminal {
                        is_error,
                        exit_code,
                        status,
                        output,
                        output_truncated,
                    };
                    match facts
                        .iter_mut()
                        .rev()
                        .find(|fact| fact.task_id == task_id && fact.call_id == call_id)
                    {
                        Some(fact) => fact.terminal = Some(terminal),
                        None => facts.push(BackgroundTaskFact {
                            turn_id: None,
                            call_id,
                            task_id,
                            program,
                            args,
                            lifetime: String::new(),
                            terminal: Some(terminal),
                        }),
                    }
                }
                _ => {}
            }
        }
        Ok(facts)
    }
}

/// Mark (or unmark) the open call an approval was raised for.
///
/// Rows written before approvals carried attribution have no ids at all; those
/// fall back to the most recent open call, which is what the single-agent
/// sessions they come from actually mean. Dropping the marker instead would
/// silently turn "crashed while blocked in approval, so the side effect never
/// ran" into "may have run" — the more dangerous of the two readings.
// A finish closes the earliest unmatched occurrence for this turn and actor.
fn take_started(
    open: &mut Vec<DanglingCall>,
    turn_id: &Option<String>,
    call_id: &str,
    agent_id: &Option<String>,
) -> Option<DanglingCall> {
    let index = open.iter().position(|call| {
        call.turn_id == *turn_id && call.agent_id == *agent_id && call.call_id == call_id
    })?;
    Some(open.remove(index))
}

fn set_pending(
    open: &mut [DanglingCall],
    turn_id: &Option<String>,
    call_id: &Option<String>,
    agent_id: &Option<String>,
    pending: bool,
) {
    let target = match call_id {
        Some(call_id) => open.iter_mut().rev().find(|c| {
            c.call_id == *call_id
                && c.agent_id == *agent_id
                && (turn_id.is_none() || c.turn_id == *turn_id)
        }),
        None => open
            .iter_mut()
            .rev()
            .find(|c| turn_id.is_none() || c.turn_id == *turn_id),
    };
    if let Some(call) = target {
        call.pending_approval = pending;
    }
}

/// A persisted context snapshot plus the transcript watermark it supersedes.
/// `through_ordinal: Some(n)` means restore appends exactly the transcript
/// messages after the first `n`; `None` cannot establish an overlap, so restore
/// rebuilds from the authoritative transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotView {
    pub messages: Vec<leveler_model::Message>,
    pub through_ordinal: Option<u64>,
}

/// A child that was started and never reported finishing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedChild {
    /// The turn the child was started in, so its terminal event is attributed
    /// there rather than to whatever turn happens to be reconciling.
    pub turn_id: Option<String>,
    pub id: String,
    pub nickname: String,
    /// Role label as recorded on `SubAgentStarted`, carried verbatim. What a
    /// given role means for the task is the harness's reading, not the log's.
    pub role: String,
    /// How many times this child has already been continued.
    pub resumes: u32,
    /// Whether its latest activation is already recorded as interrupted.
    pub interrupted: bool,
    /// The turn its latest activation ran in — the start's turn, or the turn
    /// that last resumed it. An interruption belongs to that turn.
    pub active_turn: Option<String>,
}

/// The durable terminal fact of a child that DID finish — what restart
/// reconciliation consults so a settled child is never called lost, and what
/// an unconsumed settlement is re-delivered from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedChildFact {
    pub id: String,
    pub nickname: String,
    pub ok: bool,
    pub summary: String,
}

/// One background task as the durable log records it: a start, a terminal
/// record, or both.
///
/// A start is not an outcome. `terminal: None` means the log has no terminal
/// fact for this instance — the registry and the boot that owned the start
/// decide what that means, never this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTaskFact {
    /// The turn whose log the start was written to, when it was recorded
    /// during a turn. It is how the owner boot (and therefore a crash) is
    /// attributed. `None` for a terminal-only legacy record.
    pub turn_id: Option<String>,
    pub call_id: String,
    pub task_id: String,
    pub program: String,
    pub args: Vec<String>,
    /// The lifetime the spawn promised; empty on a terminal-only legacy record.
    pub lifetime: String,
    pub terminal: Option<BackgroundTaskTerminal>,
}

/// A background task's durable terminal record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTaskTerminal {
    pub is_error: bool,
    pub exit_code: Option<i32>,
    /// Absent only on records written before the field existed; such a row
    /// only ever represented a natural exit.
    pub status: Option<leveler_execution::BackgroundTaskStatus>,
    /// Bounded output tail retained with the terminal fact.
    pub output: String,
    pub output_truncated: bool,
}

/// A tool call started but never finished — the crash window M5 reconciles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingCall {
    pub turn_id: Option<String>,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    /// Risk captured when the call originally started. `None` is legacy or
    /// unknown and must never be auto-replayed.
    pub risk: Option<leveler_execution::RiskLevel>,
    /// The delegated agent that made this call, when it was not the top-level
    /// one. Recovery reports it so a human裁决 knows whose side effect it is.
    pub agent_id: Option<String>,
    /// Provider round of this occurrence. Legacy rows may omit it.
    pub model_step: Option<u32>,
    /// Crashed while blocked in approval (`ApprovalRequested` with no resolution):
    /// dispatch never ran, so there is no side effect to recover.
    pub pending_approval: bool,
}

/// A tool call the user acknowledged as outcome-unknown after a crash. Its
/// result was never persisted and it was not replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcknowledgedCall {
    pub turn_id: Option<String>,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

/// A user-decision request that is durable and still unresolved.
///
/// This is the authoritative pending state: it survives a client disconnect
/// and a daemon restart, and only an explicit terminal event removes it. The
/// turn that asked is the row's `turn_id`; `call_id` is the tool call an
/// answer must close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingClarification {
    pub id: leveler_core::ClarificationId,
    pub turn_id: Option<String>,
    pub call_id: String,
    pub tool: String,
    pub question: String,
    pub options: Vec<String>,
    pub questions: Vec<leveler_execution::ClarificationQuestion>,
    /// Sequence of the request row, so callers can order several pending
    /// requests deterministically.
    pub requested_sequence: i64,
}

impl PendingClarification {
    /// Whether a client can act on this request.
    ///
    /// An answer must close a known tool call of a known turn. Rows recorded
    /// before that identity was persisted stay readable as history, but
    /// surfacing them would show a card whose answer has nowhere to go.
    pub fn is_actionable(&self) -> bool {
        self.turn_id.is_some() && !self.call_id.is_empty() && !self.tool.is_empty()
    }
}

/// A durable clarification that reached a terminal.
///
/// `result_text` is exactly what the original tool call returns: the user's
/// answer verbatim, the explicit skip note, or nothing when no user reply may
/// be presented. `outcome` is the machine label persisted on the answered row
/// (`answered` / `skipped` / `cancelled` / …); a string because it is read
/// back from durable rows as well as written from a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledClarification {
    pub id: leveler_core::ClarificationId,
    pub turn_id: Option<String>,
    pub outcome: String,
    pub result_text: String,
    /// Durable pictures the person attached to this answer.
    pub images: Vec<leveler_execution::ClarificationImageRef>,
}

/// What settling a durable clarification did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClarificationSettlement {
    Settled(SettledClarification),
    /// This request already had a terminal; the caller's answer changed
    /// nothing and no second continuation may be started from it. The
    /// terminal is reported so the caller can tell a retry of its own answer
    /// from a decision it never made.
    AlreadySettled(SettledClarification),
    /// No request with this id was ever persisted for the session.
    Unknown,
}

/// The one durable terminal a pending request can receive.
struct ClarificationTerminal {
    recorded_answer: String,
    outcome: &'static str,
    result_text: String,
    images: Vec<leveler_execution::ClarificationImageRef>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_storage::{
        Database, EventRepository, MemoryEventStore, SessionRecord, SessionRepository,
        TurnRepository,
    };

    #[tokio::test]
    async fn checkpoint_cuts_keep_replacement_epochs_and_preserve_raw_recovery_evidence() {
        let store = MemoryEventStore::new();
        let id = SessionId::generate();
        let log = EventLog::new(&store, id.clone());
        for sequence in 1..=11 {
            let event = match sequence {
                6 | 10 => EngineEvent::CheckpointRestored {
                    checkpoint_id: leveler_core::CheckpointId::generate(),
                    through_sequence: if sequence == 6 { 2 } else { 8 },
                },
                4 => EngineEvent::ToolCallStarted {
                    call_id: "old-call".into(),
                    name: "run_command".into(),
                    arguments: "{}".into(),
                    parallel: false,
                    risk: None,
                    agent_id: None,
                    model_step: None,
                },
                _ => EngineEvent::AssistantMessage {
                    text: sequence.to_string(),
                    reasoning: Vec::new(),
                },
            };
            log.append(None, event, &mut |_| {}).await.unwrap();
        }

        let cuts = log.conversation_cuts().await.unwrap();
        let rows = store.load(&id).await.unwrap();
        assert_eq!(rows.len(), 11, "audit sequences survive both cuts");
        assert_eq!(
            rows.iter()
                .filter(|row| !cuts.discards(row.sequence))
                .map(|row| row.sequence)
                .collect::<Vec<_>>(),
            [1, 2, 7, 8, 11],
        );
        let dangling = log.dangling_tool_calls().await.unwrap();
        assert_eq!(
            dangling.len(),
            1,
            "a cut does not acknowledge an unknown effect"
        );
        assert_eq!(dangling[0].call_id, "old-call");
    }

    #[tokio::test]
    async fn event_log_works_over_the_memory_store_without_sqlite() {
        // The seam lets EventLog be exercised with no database: persist,
        // replay, and skip transients all work against MemoryEventStore.
        let store = MemoryEventStore::new();
        let log = EventLog::new(&store, SessionId::generate());

        log.append(
            None,
            EngineEvent::AssistantDelta { text: "d".into() },
            &mut |_| {},
        )
        .await
        .unwrap();
        log.append(
            None,
            EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        let replayed = log.replay().await.unwrap();
        assert_eq!(
            replayed,
            vec![EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            }],
            "transient delta is skipped; the canonical event replays"
        );
    }

    /// A store that refuses whole-log scans: every reader under test must
    /// come through the indexed by-type query. A session's log carries the
    /// full model context in its `context_snapshot` rows, so a scan that only
    /// wants a handful of child or tool events would decode all of that on
    /// every turn.
    struct TypedOnlyStore {
        inner: MemoryEventStore,
        whole_log_loads: std::sync::atomic::AtomicUsize,
    }

    impl TypedOnlyStore {
        fn new() -> Self {
            Self {
                inner: MemoryEventStore::new(),
                whole_log_loads: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn whole_log_loads(&self) -> usize {
            self.whole_log_loads
                .load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl leveler_storage::EventStore for TypedOnlyStore {
        async fn append(
            &self,
            session_id: &SessionId,
            turn_id: Option<&TurnId>,
            event_type: &str,
            payload: &str,
            now: leveler_core::Timestamp,
        ) -> Result<leveler_storage::EventRecord, leveler_storage::StorageError> {
            self.inner
                .append(session_id, turn_id, event_type, payload, now)
                .await
        }

        async fn load(
            &self,
            session_id: &SessionId,
        ) -> Result<Vec<leveler_storage::EventRecord>, leveler_storage::StorageError> {
            self.whole_log_loads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.load(session_id).await
        }

        async fn load_after(
            &self,
            session_id: &SessionId,
            after: i64,
        ) -> Result<Vec<leveler_storage::EventRecord>, leveler_storage::StorageError> {
            self.inner.load_after(session_id, after).await
        }

        async fn load_last_by_type(
            &self,
            session_id: &SessionId,
            event_type: &str,
            turn_id: Option<&TurnId>,
        ) -> Result<Option<leveler_storage::EventRecord>, leveler_storage::StorageError> {
            self.inner
                .load_last_by_type(session_id, event_type, turn_id)
                .await
        }

        async fn load_by_types(
            &self,
            session_id: &SessionId,
            types: &[&str],
        ) -> Result<Vec<leveler_storage::EventRecord>, leveler_storage::StorageError> {
            self.inner.load_by_types(session_id, types).await
        }

        async fn append_owned(
            &self,
            token: &leveler_core::OwnershipToken,
            session_id: &SessionId,
            turn_id: Option<&TurnId>,
            event_type: &str,
            payload: &str,
            now: leveler_core::Timestamp,
        ) -> Result<leveler_storage::EventRecord, leveler_storage::OwnershipError> {
            self.inner
                .append_owned(token, session_id, turn_id, event_type, payload, now)
                .await
        }
    }

    fn child_started(id: &str, nickname: &str, role: &str) -> EngineEvent {
        EngineEvent::SubAgentStarted {
            id: id.into(),
            nickname: nickname.into(),
            role: role.into(),
            task: "look around".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            spec: None,
        }
    }

    fn child_finished(id: &str, nickname: &str, ok: bool) -> EngineEvent {
        EngineEvent::SubAgentFinished {
            id: id.into(),
            nickname: nickname.into(),
            ok,
            summary: "done".into(),
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
        }
    }

    /// Reconciling children reads child events only — never the whole log.
    #[tokio::test]
    async fn child_reconciliation_reads_only_child_events() {
        let store = TypedOnlyStore::new();
        let session = SessionId::generate();
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(None, child_started("a1", "Euclid", "explorer"), &mut sink)
            .await
            .unwrap();
        log.append(
            None,
            EngineEvent::ContextSnapshot {
                messages: vec![leveler_model::Message::text(
                    leveler_model::Role::User,
                    "a big context",
                )],
                through_ordinal: None,
            },
            &mut sink,
        )
        .await
        .unwrap();
        log.append(None, child_started("a2", "Newton", "reviewer"), &mut sink)
            .await
            .unwrap();
        log.append(None, child_finished("a1", "Euclid", true), &mut sink)
            .await
            .unwrap();

        let (open, finished) = log.child_reconciliation_view().await.unwrap();
        assert_eq!(
            open.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["a2"]
        );
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].id, "a1");
        assert_eq!(log.unfinished_children().await.unwrap().len(), 1);
        assert_eq!(
            store.whole_log_loads(),
            0,
            "child reconciliation must use the indexed by-type query"
        );
    }

    /// Crash-window reconciliation reads tool-call and approval events only.
    #[tokio::test]
    async fn dangling_tool_calls_read_only_tool_and_approval_events() {
        let store = TypedOnlyStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("t1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        for call_id in ["c1", "c2"] {
            log.append(
                Some(&turn),
                EngineEvent::ToolCallStarted {
                    call_id: call_id.into(),
                    name: "run_command".into(),
                    arguments: "{}".into(),
                    parallel: false,
                    risk: None,
                    agent_id: None,
                    model_step: None,
                },
                &mut sink,
            )
            .await
            .unwrap();
        }
        log.append(
            Some(&turn),
            EngineEvent::ContextSnapshot {
                messages: Vec::new(),
                through_ordinal: None,
            },
            &mut sink,
        )
        .await
        .unwrap();
        log.append(
            Some(&turn),
            EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: "c1".into(),
                name: "run_command".into(),
                is_error: false,
                preview: "ok".into(),
                agent_id: None,
                applied_diff: None,
            },
            &mut sink,
        )
        .await
        .unwrap();
        log.append(
            Some(&turn),
            EngineEvent::ApprovalRequested {
                grant: None,
                id: leveler_core::ApprovalId::generate(),
                call_id: Some("c2".into()),
                agent_id: None,
                tool: "run_command".into(),
                summary: "rm".into(),
                command: None,
                risk: "dangerous".into(),
                reason_code: None,
            },
            &mut sink,
        )
        .await
        .unwrap();

        let dangling = log.dangling_tool_calls().await.unwrap();
        assert_eq!(dangling.len(), 1);
        assert_eq!(dangling[0].call_id, "c2");
        assert!(dangling[0].pending_approval);
        assert_eq!(dangling[0].turn_id.as_deref(), Some("t1"));
        assert_eq!(
            store.whole_log_loads(),
            0,
            "crash-window reconciliation must use the indexed by-type query"
        );
    }

    async fn db_with_session() -> (Database, SessionId) {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let id = SessionId::new(record.id);
        (db, id)
    }

    #[tokio::test]
    async fn dangling_tool_calls_flags_started_without_finished() {
        let (db, session) = db_with_session().await;
        let turn = TurnRepository::new(&db)
            .start(&session, "node", None, leveler_core::now())
            .await
            .unwrap();
        let turn_id = TurnId::new(turn.id.clone());
        let log = EventLog::new(&db, session.clone());

        // c1 finishes; c2 is left hanging (process crashed while c2 ran).
        for (call_id, finished) in [("c1", true), ("c2", false)] {
            log.append(
                Some(&turn_id),
                EngineEvent::ToolCallStarted {
                    call_id: call_id.into(),
                    name: "read".into(),
                    arguments: "{\"path\":\"README.md\"}".into(),
                    parallel: false,
                    risk: Some(leveler_execution::RiskLevel::Safe),
                    agent_id: None,
                    model_step: None,
                },
                &mut |_| {},
            )
            .await
            .unwrap();
            if finished {
                log.append(
                    Some(&turn_id),
                    EngineEvent::ToolCallFinished {
                        exit_code: None,
                        stop: None,
                        call_id: call_id.into(),
                        name: "read".into(),
                        is_error: false,
                        preview: "ok".into(),
                        agent_id: None,
                        applied_diff: None,
                    },
                    &mut |_| {},
                )
                .await
                .unwrap();
            }
        }

        let dangling = log.dangling_tool_calls().await.unwrap();
        assert_eq!(dangling.len(), 1, "only the unfinished call is dangling");
        assert_eq!(dangling[0].call_id, "c2");
        assert_eq!(dangling[0].name, "read");
        assert_eq!(dangling[0].turn_id.as_deref(), Some(turn_id.as_str()));
        assert_eq!(dangling[0].arguments, "{\"path\":\"README.md\"}");
        assert!(!dangling[0].pending_approval);
    }

    /// Background lifecycle pairing: a finish settles only the start with the
    /// same (task_id, call_id). A legacy session that reused a local task
    /// counter must not let an old task's finish settle a new instance, and a
    /// finish with no start is still history rather than a dropped row.
    #[tokio::test]
    async fn background_facts_pair_only_the_matching_start() {
        let store = TypedOnlyStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("t1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        let start = |call_id: &str, task_id: &str| EngineEvent::BackgroundTaskStarted {
            call_id: call_id.into(),
            task_id: task_id.into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            lifetime: "goal".into(),
        };
        let finish =
            |call_id: &str, task_id: &str, exit_code: i32| EngineEvent::BackgroundTaskFinished {
                call_id: call_id.into(),
                task_id: task_id.into(),
                goal_id: None,
                program: "cargo".into(),
                args: vec!["test".into()],
                is_error: exit_code != 0,
                exit_code: Some(exit_code),
                status: Some(leveler_execution::BackgroundTaskStatus::Exited),
                output: String::new(),
                output_truncated: false,
                modified: None,
            };

        log.append(Some(&turn), start("call-old", "bg-1"), &mut sink)
            .await
            .unwrap();
        // The same local id, started by a different call (a later generation).
        log.append(Some(&turn), start("call-new", "bg-1"), &mut sink)
            .await
            .unwrap();
        log.append(Some(&turn), finish("call-new", "bg-1", 0), &mut sink)
            .await
            .unwrap();
        // A terminal record written before starts were recorded.
        log.append(None, finish("call-legacy", "bg-9", 1), &mut sink)
            .await
            .unwrap();

        let facts = log.background_task_facts().await.unwrap();
        assert_eq!(facts.len(), 3, "{facts:?}");
        assert_eq!(facts[0].call_id, "call-old");
        assert!(
            facts[0].terminal.is_none(),
            "the old instance's outcome is unknown, not the new task's exit"
        );
        assert_eq!(facts[1].call_id, "call-new");
        assert_eq!(facts[1].terminal.as_ref().unwrap().exit_code, Some(0));
        assert_eq!(facts[2].call_id, "call-legacy");
        assert!(facts[2].terminal.is_some());
        assert_eq!(facts[2].turn_id, None);
        assert_eq!(
            store.whole_log_loads(),
            0,
            "background reconciliation must use the indexed by-type query"
        );
    }

    /// Call ids are local to the agent that produced them, so two concurrent
    /// delegated agents routinely produce the same one. An approval must mark
    /// the call it was actually raised for — attributing it to whichever call
    /// opened most recently tells recovery the wrong story: one child looks
    /// blocked in approval (its side effect never ran) while the child that
    /// really was blocked looks like it may have run.
    #[tokio::test]
    async fn an_approval_marks_its_own_call_not_the_most_recent_one() {
        let (db, session) = db_with_session().await;
        let turn = TurnRepository::new(&db)
            .start(&session, "node", None, leveler_core::now())
            .await
            .unwrap();
        let turn_id = TurnId::new(turn.id.clone());
        let log = EventLog::new(&db, session.clone());

        // Both children pick the id "call-1"; alpha's is the one that blocks.
        for agent in ["alpha", "beta"] {
            log.append(
                Some(&turn_id),
                EngineEvent::ToolCallStarted {
                    call_id: "call-1".into(),
                    name: "run_command".into(),
                    arguments: "{}".into(),
                    parallel: false,
                    risk: Some(leveler_execution::RiskLevel::Destructive),
                    agent_id: Some(agent.to_string()),
                    model_step: None,
                },
                &mut |_| {},
            )
            .await
            .unwrap();
        }

        log.append(
            Some(&turn_id),
            EngineEvent::ApprovalRequested {
                grant: None,
                id: leveler_core::ApprovalId::generate(),
                call_id: Some("call-1".into()),
                agent_id: Some("alpha".into()),
                tool: "run_command".into(),
                summary: String::new(),
                command: Some("rm -rf build".into()),
                risk: "Destructive".into(),
                reason_code: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        let dangling = log.dangling_tool_calls().await.unwrap();
        assert_eq!(dangling.len(), 2, "both children are still open");
        let alpha = dangling
            .iter()
            .find(|c| c.agent_id.as_deref() == Some("alpha"))
            .expect("alpha's call");
        let beta = dangling
            .iter()
            .find(|c| c.agent_id.as_deref() == Some("beta"))
            .expect("beta's call");
        assert!(
            alpha.pending_approval,
            "the approval was raised for alpha's call"
        );
        assert!(
            !beta.pending_approval,
            "beta merely started later; it was never blocked in approval"
        );
    }

    /// Legacy rows carry no call attribution. Falling back to the most recent
    /// open call keeps old sessions recoverable instead of silently losing the
    /// blocked-in-approval marker.
    #[tokio::test]
    async fn an_unattributed_approval_still_marks_the_most_recent_call() {
        let (db, session) = db_with_session().await;
        let turn = TurnRepository::new(&db)
            .start(&session, "node", None, leveler_core::now())
            .await
            .unwrap();
        let turn_id = TurnId::new(turn.id.clone());
        let log = EventLog::new(&db, session.clone());

        log.append(
            Some(&turn_id),
            EngineEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                arguments: "{}".into(),
                parallel: false,
                risk: Some(leveler_execution::RiskLevel::Destructive),
                agent_id: None,
                model_step: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();
        log.append(
            Some(&turn_id),
            EngineEvent::ApprovalRequested {
                grant: None,
                id: leveler_core::ApprovalId::generate(),
                call_id: None,
                agent_id: None,
                tool: "run_command".into(),
                summary: String::new(),
                command: None,
                risk: "Destructive".into(),
                reason_code: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        let dangling = log.dangling_tool_calls().await.unwrap();
        assert_eq!(dangling.len(), 1);
        assert!(dangling[0].pending_approval);
    }

    #[tokio::test]
    async fn persists_before_forwarding() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());

        // The forward closure runs the durability check: at forward time the
        // row must already be readable.
        let event = EngineEvent::AssistantMessage {
            text: "hi".to_string(),
            reasoning: Vec::new(),
        };
        // Peek from inside a sync closure via a channel; assert afterwards.
        let (tx, rx) = std::sync::mpsc::channel();
        log.append(None, event.clone(), &mut |forwarded| {
            tx.send(forwarded).unwrap();
        })
        .await
        .unwrap();
        let forwarded = rx.try_recv().expect("event must be forwarded");
        assert_eq!(forwarded, event);

        let rows = EventRepository::new(&db).load(&session).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_type, "assistant_message");
    }

    #[tokio::test]
    async fn transient_events_are_forwarded_but_not_persisted() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());

        let mut forwarded = 0;
        log.append(
            None,
            EngineEvent::AssistantDelta {
                text: "chunk".to_string(),
            },
            &mut |_| forwarded += 1,
        )
        .await
        .unwrap();
        log.append(
            None,
            EngineEvent::TokenUsage {
                input_tokens: 1,
                output_tokens: 2,
                cached_input_tokens: 0,
                reasoning_tokens: None,
            },
            &mut |_| forwarded += 1,
        )
        .await
        .unwrap();

        assert_eq!(forwarded, 2);
        let rows = EventRepository::new(&db).load(&session).await.unwrap();
        assert!(rows.is_empty(), "transients must never hit the database");
    }

    /// Session `446c71ad`, reduced: three explorers started, one finished, and
    /// the turn died. Every reader derives a child's status from the
    /// started/finished pair, so the two without a finish read as `running`
    /// forever — the log asserting that stopped work is still in flight.
    #[tokio::test]
    async fn unfinished_children_are_the_ones_with_no_finish_event() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());
        let mut sink = |_: EngineEvent| {};

        for (id, nickname) in [("a1", "Euclid"), ("a2", "Newton"), ("a3", "Curie")] {
            log.append(
                None,
                EngineEvent::SubAgentStarted {
                    id: id.into(),
                    nickname: nickname.into(),
                    role: "explorer".into(),
                    task: "explore the repository".into(),
                    profile_id: None,
                    profile_role: None,
                    read_only: false,
                    spec: None,
                },
                &mut sink,
            )
            .await
            .unwrap();
        }
        log.append(
            None,
            EngineEvent::SubAgentFinished {
                id: "a1".into(),
                nickname: "Euclid".into(),
                ok: true,
                summary: "done".into(),
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
            },
            &mut sink,
        )
        .await
        .unwrap();

        let open = log.unfinished_children().await.unwrap();
        assert_eq!(
            open.iter().map(|c| c.nickname.as_str()).collect::<Vec<_>>(),
            vec!["Newton", "Curie"],
            "the finished child is not a ghost; the other two are"
        );
        assert_eq!(open[0].id, "a2");
    }

    /// A session where every child settled has no ghosts — the reconciler must
    /// not invent terminal events for children that already reported.
    #[tokio::test]
    async fn a_fully_settled_session_has_no_unfinished_children() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(
            None,
            EngineEvent::SubAgentStarted {
                id: "a1".into(),
                nickname: "Euclid".into(),
                role: "explorer".into(),
                task: "t".into(),
                profile_id: None,
                profile_role: None,
                read_only: false,
                spec: None,
            },
            &mut sink,
        )
        .await
        .unwrap();
        log.append(
            None,
            EngineEvent::SubAgentFinished {
                id: "a1".into(),
                nickname: "Euclid".into(),
                ok: false,
                summary: "failed, but it reported".into(),
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
            },
            &mut sink,
        )
        .await
        .unwrap();
        assert!(log.unfinished_children().await.unwrap().is_empty());
    }

    /// A child settles once. A second terminal for the same child is refused
    /// where it would be written — reading "first one wins" afterwards would
    /// leave two contradictory facts in the durable record.
    #[tokio::test]
    async fn a_second_terminal_for_one_child_is_refused_at_write() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());
        let mut sink = |_e: EngineEvent| {};
        log.append(None, child_finished("a1", "Euclid", true), &mut sink)
            .await
            .unwrap();

        let single = log
            .append(None, child_finished("a1", "Euclid", false), &mut sink)
            .await;
        assert!(single.is_err(), "a second terminal must not be written");

        let batch = log
            .append_batch(
                None,
                vec![
                    child_finished("b1", "Newton", true),
                    child_finished("b1", "Newton", false),
                ],
                &mut sink,
            )
            .await;
        assert!(batch.is_err(), "two terminals in one burst are still two");

        let rows = db
            .load_by_types(&session, &["sub_agent_finished"])
            .await
            .unwrap();
        assert_eq!(
            rows.len(),
            1,
            "only the first terminal is durable: {rows:?}"
        );
    }

    /// The pump drains in batches now. A batch must be indistinguishable from
    /// the same events appended one at a time: canonical ones persisted in
    /// emission order, transient ones persisted never but forwarded **in
    /// place**, so an observer sees the same interleaving either way.
    #[tokio::test]
    async fn a_batch_persists_canonicals_in_order_and_forwards_transients_in_place() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());

        let events = vec![
            EngineEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "read".into(),
                arguments: "{}".into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
            EngineEvent::AssistantDelta {
                text: "thinking".into(),
            },
            EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: "c1".into(),
                name: "read".into(),
                is_error: false,
                preview: "ok".into(),
                agent_id: Some("agent-2".into()),
                applied_diff: None,
            },
        ];

        let mut seen: Vec<String> = Vec::new();
        log.append_batch(None, events, &mut |e| {
            seen.push(e.to_row().map(|(t, _)| t).unwrap_or_default())
        })
        .await
        .unwrap();

        assert_eq!(
            seen,
            vec!["tool_call_started", "assistant_delta", "tool_call_finished"],
            "every event is forwarded, transient included, in emission order"
        );
        let rows = EventRepository::new(&db).load(&session).await.unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| r.event_type.as_str())
                .collect::<Vec<_>>(),
            vec!["tool_call_started", "tool_call_finished"],
            "the transient is forwarded but never persisted"
        );
        assert_eq!(
            rows.iter().map(|r| r.sequence).collect::<Vec<_>>(),
            vec![1, 2],
            "the batch occupies a contiguous range"
        );
    }

    /// An all-transient batch touches the database at all — not even an empty
    /// transaction — and still forwards everything.
    #[tokio::test]
    async fn an_all_transient_batch_forwards_without_persisting() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());
        let mut forwarded = 0;
        log.append_batch(
            None,
            vec![
                EngineEvent::AssistantDelta { text: "a".into() },
                EngineEvent::AssistantDelta { text: "b".into() },
            ],
            &mut |_| forwarded += 1,
        )
        .await
        .unwrap();
        assert_eq!(forwarded, 2);
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn workspace_snapshot_is_persisted_with_its_turn_and_call() {
        let (db, session) = db_with_session().await;
        let turn = TurnRepository::new(&db)
            .start(&session, "node", None, leveler_core::now())
            .await
            .unwrap();
        let turn_id = TurnId::new(turn.id.clone());
        let log = EventLog::new(&db, session.clone());

        log.append(
            Some(&turn_id),
            EngineEvent::WorkspaceSnapshotCreated {
                call_id: "call-7".into(),
                snapshot: "tree-sha".into(),
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        let rows = EventRepository::new(&db).load(&session).await.unwrap();
        assert_eq!(rows[0].turn_id.as_deref(), Some(turn.id.as_str()));
        assert_eq!(rows[0].event_type, "workspace_snapshot_created");
        let event = EngineEvent::from_payload(&rows[0].payload).unwrap();
        assert_eq!(
            event,
            EngineEvent::WorkspaceSnapshotCreated {
                call_id: "call-7".into(),
                snapshot: "tree-sha".into(),
            }
        );
    }

    #[tokio::test]
    async fn latest_context_snapshot_is_scoped_to_the_requested_turn() {
        let (db, session) = db_with_session().await;
        let turns = TurnRepository::new(&db);
        let a = turns
            .start(&session, "node", None, leveler_core::now())
            .await
            .unwrap();
        let b = turns
            .start(&session, "node", None, leveler_core::now())
            .await
            .unwrap();
        let a = TurnId::new(a.id);
        let b = TurnId::new(b.id);
        let log = EventLog::new(&db, session);
        let message = |text: &str| leveler_model::Message::text(leveler_model::Role::User, text);

        log.append(
            Some(&a),
            EngineEvent::ContextSnapshot {
                messages: vec![message("a")],
                through_ordinal: Some(1),
            },
            &mut |_| {},
        )
        .await
        .unwrap();
        log.append(
            Some(&b),
            EngineEvent::ContextSnapshot {
                messages: vec![message("b")],
                through_ordinal: Some(2),
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        let restored = log
            .latest_context_snapshot(Some(&a))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.messages[0].text_content(), "a");
        assert_eq!(restored.through_ordinal, Some(1));
    }

    #[tokio::test]
    async fn replay_roundtrips_rich_payloads() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());

        let events = vec![
            EngineEvent::TaskStarted {
                goal: "fix".into(),
                model: "mock/m".into(),
                mode: "assisted".into(),
                sandbox: false,
                kind: crate::ExecutionKind::Direct,
                task_id: Some(leveler_core::TaskId::new("task-1")),
            },
            EngineEvent::PhaseChanged {
                from: leveler_coding_workflow::AgentState::Understand,
                to: leveler_coding_workflow::AgentState::Localize,
            },
            EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                reason: Some("no gating checks".into()),
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            },
        ];
        for e in &events {
            log.append(None, e.clone(), &mut |_| {}).await.unwrap();
        }

        let replayed = log.replay().await.unwrap();
        assert_eq!(replayed, events);
    }

    #[tokio::test]
    async fn newer_schema_version_is_a_hard_error_on_replay() {
        // A future writer stamped a payload version this build doesn't know.
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let event = EngineEvent::TaskFinished {
            outcome: crate::TaskOutcome::Completed,
            reason: None,
            failure: None,
            stop: None,
            warnings: Vec::new(),
            verification: None,
        };
        let (event_type, payload) = event.to_row().unwrap();
        store.seed(leveler_storage::EventRecord {
            id: "evt-future".into(),
            session_id: session.as_str().to_string(),
            turn_id: None,
            sequence: 1,
            event_type,
            payload,
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 999,
        });

        let log = EventLog::new(&store, session);
        let err = log.replay().await.expect_err("unknown version must fail");
        assert!(
            matches!(&err, EngineError::Corrupt(m) if m.contains("schema_version")),
            "unexpected error: {err:?}"
        );
    }

    #[tokio::test]
    async fn replay_reconstructs_the_terminal_outcome_projection() {
        // The events log is authoritative: the session outcome projection can be
        // rebuilt by replaying, and matches the last TaskFinished.
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session);
        log.append(
            None,
            EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: None,
                warnings: Vec::new(),
                verification: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        let outcome = log
            .replay()
            .await
            .unwrap()
            .into_iter()
            .rev()
            .find_map(|e| match e {
                EngineEvent::TaskFinished { outcome, .. } => Some(outcome),
                _ => None,
            });
        assert_eq!(outcome, Some(crate::TaskOutcome::Completed));
    }

    #[tokio::test]
    async fn unknown_event_type_is_a_hard_error_on_replay() {
        let (db, session) = db_with_session().await;
        // Simulate a future/corrupt row written by a newer version.
        EventRepository::new(&db)
            .append(
                &session,
                None,
                "from_the_future",
                r#"{"type":"from_the_future","payload":{}}"#,
                leveler_core::now(),
            )
            .await
            .unwrap();

        let log = EventLog::new(&db, session);
        let err = log.replay().await.expect_err("must not silently skip");
        assert!(matches!(err, EngineError::Corrupt(_)));
    }

    /// R007 F2 whole-session regression: normal events + a secret-bearing
    /// narration + more normal events must persist, stay gapless, and replay
    /// end-to-end with the secret gone (§40 — not just a single-event parse).
    #[tokio::test]
    async fn whole_session_replays_across_a_secret_bearing_event() {
        let (db, session) = db_with_session().await;
        let log = EventLog::new(&db, session.clone());
        let events = [
            EngineEvent::AssistantMessage {
                text: "starting".into(),
                reasoning: Vec::new(),
            },
            // The R007 accident narration (ends with `PASSWORD:` at the string
            // boundary) plus a real secret in the same session.
            EngineEvent::AssistantMessage {
                text: "Secrets 标签页有 \"Add new\" 按钮。点击添加 secret PASSWORD:".into(),
                reasoning: Vec::new(),
            },
            EngineEvent::AssistantMessage {
                text: "and the value is password: hunter2-durable-secret".into(),
                reasoning: Vec::new(),
            },
            EngineEvent::AssistantMessage {
                text: "done".into(),
                reasoning: Vec::new(),
            },
        ];
        for event in events {
            log.append(None, event, &mut |_| {}).await.unwrap();
        }

        let rows = EventRepository::new(&db).load(&session).await.unwrap();
        assert_eq!(
            rows.iter().map(|r| r.sequence).collect::<Vec<_>>(),
            vec![1, 2, 3, 4],
            "gapless"
        );
        assert!(
            rows.iter()
                .all(|r| !r.payload.contains("hunter2-durable-secret")),
            "secret must not persist"
        );

        let replayed = log.replay().await.expect("whole session must replay");
        assert_eq!(replayed.len(), 4);
        assert!(matches!(
            &replayed[1],
            EngineEvent::AssistantMessage { text, .. } if text.ends_with("PASSWORD:")
        ));
    }

    /// A legacy row corrupted by the pre-fix scrubber (injected via raw SQL,
    /// below the validating write boundary) must fail replay CLOSED with full
    /// provenance — session, sequence, event type — and must not echo payload
    /// bytes (which may contain the secret redaction failed to remove).
    #[tokio::test]
    async fn corrupt_legacy_row_fails_closed_with_provenance_and_no_payload_echo() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let log = EventLog::new(&store, session.clone());
        log.append(
            None,
            EngineEvent::AssistantMessage {
                text: "ok".into(),
                reasoning: Vec::new(),
            },
            &mut |_| {},
        )
        .await
        .unwrap();
        // The exact malformed bytes R007 persisted (truncated structure),
        // injected BELOW the validating write boundary as a legacy row.
        let corrupt =
            r#"{"payload":{"text":"secret PASSWORD:"[REDACTED]"type":"assistant_message"}"#;
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: None,
            sequence: 2,
            event_type: "assistant_message".to_string(),
            payload: corrupt.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });

        let err = log
            .replay()
            .await
            .expect_err("corrupt row must fail closed");
        let msg = err.to_string();
        assert!(msg.contains("corrupt authoritative event"), "{msg}");
        assert!(msg.contains(session.as_str()), "session provenance: {msg}");
        assert!(msg.contains("sequence 2"), "sequence provenance: {msg}");
        assert!(msg.contains("assistant_message"), "type provenance: {msg}");
        assert!(
            !msg.contains("[REDACTED]") && !msg.contains("PASSWORD"),
            "diagnostics must not echo payload bytes: {msg}"
        );
        // The dangling-call scan reads only the event types it pairs on
        // (indexed by type), so this unrelated corrupt row is never consulted
        // by it — replay stays the whole-log gate.
        assert!(log.dangling_tool_calls().await.unwrap().is_empty());
        // A corrupt row of a type the scan DOES depend on still fails closed
        // with the same provenance discipline.
        let corrupt_call = r#"{"payload":{"call_id":"c9","name":"run_command""[REDACTED]"type":"tool_call_started"}"#;
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: None,
            sequence: 3,
            event_type: "tool_call_started".to_string(),
            payload: corrupt_call.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });
        let err = log.dangling_tool_calls().await.expect_err("fail closed");
        let msg = err.to_string();
        assert!(msg.contains("corrupt authoritative event"), "{msg}");
        assert!(msg.contains("sequence 3"), "sequence provenance: {msg}");
        assert!(msg.contains("tool_call_started"), "type provenance: {msg}");
        assert!(
            !msg.contains("[REDACTED]"),
            "diagnostics must not echo payload bytes: {msg}"
        );
    }

    /// A task terminal written before the structured verification report
    /// existed still replays. The field is additive: an old row means "no
    /// report", not "unreplayable", and a resumed session must not lose its
    /// history over it.
    #[tokio::test]
    async fn a_task_terminal_written_before_the_verification_report_still_replays() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let log = EventLog::new(&store, session.clone());
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: None,
            sequence: 1,
            event_type: "task_finished".to_string(),
            payload: r#"{"type":"task_finished","payload":{"outcome":"completed","reason":null,"failure":null,"stop":null,"warnings":[]}}"#.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });

        let replayed = log.replay().await.expect("a legacy terminal must replay");
        assert!(matches!(
            &replayed[0],
            EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                verification: None,
                ..
            }
        ));
    }

    /// Before 2026-09-23 the terminal carried the host-owned verification
    /// verdict as a bare string under the same field name. That verdict is not
    /// a report and no longer carries authority, so it reads as "no report" —
    /// but the row must still replay. Reusing the name must not make a
    /// previously readable session unreadable.
    #[tokio::test]
    async fn a_task_terminal_with_the_legacy_verification_string_still_replays() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let log = EventLog::new(&store, session.clone());
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: None,
            sequence: 1,
            event_type: "task_finished".to_string(),
            payload: r#"{"payload":{"outcome":"completed","reason":null,"stop":"answered","verification":"not_run"},"type":"task_finished"}"#.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });

        let replayed = log.replay().await.expect("a legacy terminal must replay");
        assert!(matches!(
            &replayed[0],
            EngineEvent::TaskFinished {
                outcome: crate::TaskOutcome::Completed,
                verification: None,
                ..
            }
        ));
    }

    /// A malformed structured report is still a corrupt row. The legacy
    /// string tolerance above must not turn every decode error into "no
    /// report".
    #[tokio::test]
    async fn a_malformed_verification_report_still_fails_closed() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let log = EventLog::new(&store, session.clone());
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: None,
            sequence: 1,
            event_type: "task_finished".to_string(),
            payload: r#"{"payload":{"outcome":"completed","reason":null,"stop":null,"verification":{"status":"bogus","records":[]}},"type":"task_finished"}"#.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });

        let error = log
            .replay()
            .await
            .expect_err("a malformed report must fail closed");
        assert!(
            error.to_string().contains("task_finished"),
            "the error must name the row type: {error}"
        );
    }

    fn requested_clarification(id: &str) -> EngineEvent {
        EngineEvent::ClarificationRequested {
            id: leveler_core::ClarificationId::new(id),
            question: "Which ledger?".into(),
            options: vec!["A".into(), "B".into()],
            call_id: "call-1".into(),
            tool: "request_user_input".into(),
            questions: vec![leveler_execution::ClarificationQuestion {
                header: "Ledger".into(),
                question: "Which ledger should I post to?".into(),
                kind: leveler_execution::ClarificationQuestionKind::Single,
                options: vec!["A".into(), "B".into()],
                allow_other: false,
                min_choices: 1,
                max_choices: Some(1),
            }],
        }
    }

    fn answered_clarification(id: &str, answer: &str, outcome: &str) -> EngineEvent {
        EngineEvent::ClarificationAnswered {
            id: leveler_core::ClarificationId::new(id),
            answer: answer.into(),
            images: Vec::new(),
            outcome: outcome.into(),
        }
    }

    /// The durable request is the pending state: it exists before any answer
    /// and disappears only on an explicit terminal event.
    #[tokio::test]
    async fn a_clarification_is_pending_until_its_terminal_event() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();

        let pending = log.pending_clarifications().await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id.as_str(), "c1");
        assert_eq!(pending[0].turn_id.as_deref(), Some("turn-1"));
        assert_eq!(pending[0].call_id, "call-1");
        assert_eq!(pending[0].tool, "request_user_input");
        assert_eq!(pending[0].questions.len(), 1);
        assert_eq!(pending[0].questions[0].header, "Ledger");

        log.append(
            Some(&turn),
            answered_clarification("c1", "B", "answered"),
            &mut sink,
        )
        .await
        .unwrap();
        assert!(log.pending_clarifications().await.unwrap().is_empty());
    }

    /// A delayed duplicate answer never re-opens a settled request, and a
    /// request row replayed after its terminal never resurrects it.
    #[tokio::test]
    async fn a_settled_clarification_never_returns_to_pending() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();
        log.append(
            Some(&turn),
            answered_clarification("c1", "A", "answered"),
            &mut sink,
        )
        .await
        .unwrap();
        log.append(
            Some(&turn),
            answered_clarification("c1", "B", "answered"),
            &mut sink,
        )
        .await
        .unwrap();
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();

        assert!(
            log.pending_clarifications().await.unwrap().is_empty(),
            "a settled request must not regain pending state"
        );
    }

    /// Pending requests are ordered by the request row, so a client restores
    /// the same queue after a restart.
    #[tokio::test]
    async fn pending_clarifications_keep_their_ask_order() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        for id in ["first", "second"] {
            log.append(Some(&turn), requested_clarification(id), &mut sink)
                .await
                .unwrap();
        }
        let pending = log.pending_clarifications().await.unwrap();
        assert_eq!(
            pending.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["first", "second"]
        );
    }

    /// Rows written before the request carried tool-call identity still
    /// decode. They are pending, but a recovery path must see the empty
    /// call id and not pretend it can close a call.
    #[tokio::test]
    async fn a_legacy_request_row_remains_readable() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: Some("turn-legacy".to_string()),
            sequence: 1,
            event_type: "clarification_requested".to_string(),
            payload: r#"{"payload":{"id":"legacy","options":["yes","no"],"question":"Proceed?"},"type":"clarification_requested"}"#.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });
        let log = EventLog::new(&store, session.clone());

        let pending = log.pending_clarifications().await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id.as_str(), "legacy");
        assert_eq!(pending[0].call_id, "");
        assert_eq!(pending[0].tool, "");
        assert!(pending[0].questions.is_empty());
        assert_eq!(pending[0].question, "Proceed?");
    }

    /// An answer persisted through the engine is the whole terminal: the
    /// decision and the tool result that carries it become durable together,
    /// on the asking turn, and the request leaves pending state.
    #[tokio::test]
    async fn a_durable_answer_settles_the_question_and_closes_its_tool_call() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();

        let settlement = log
            .settle_clarification(&leveler_core::ClarificationId::new("c1"), "B", &[])
            .await
            .unwrap();
        let ClarificationSettlement::Settled(settled) = settlement else {
            panic!("expected a settlement, got {settlement:?}");
        };
        assert_eq!(settled.outcome, "answered");
        assert_eq!(settled.result_text, "B");
        assert_eq!(settled.turn_id.as_deref(), Some("turn-1"));
        assert!(log.pending_clarifications().await.unwrap().is_empty());

        let events: Vec<EngineEvent> = store
            .load(&session)
            .await
            .unwrap()
            .iter()
            .map(|row| decode_row(row).unwrap())
            .collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::ClarificationAnswered { id, answer, outcome, .. }
                    if id.as_str() == "c1" && answer == "B" && outcome == "answered"
            )),
            "the user's decision must be recorded: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::ToolCallFinished { call_id, name, preview, is_error, .. }
                    if call_id == "call-1"
                        && name == "request_user_input"
                        && preview == "B"
                        && !is_error
            )),
            "the original tool call must be closed with the answer: {events:?}"
        );
        let finished = store
            .load(&session)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.event_type == "tool_call_finished")
            .unwrap();
        assert_eq!(
            finished.turn_id.as_deref(),
            Some("turn-1"),
            "the closed call belongs to the turn that asked"
        );
    }

    /// An explicit skip is a decision too: the model receives the agreed
    /// skip note as the tool result, never an empty string that reads like
    /// the user spoke.
    #[tokio::test]
    async fn a_durable_skip_says_so_in_the_tool_result() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();

        let settlement = log
            .settle_clarification(&leveler_core::ClarificationId::new("c1"), "   ", &[])
            .await
            .unwrap();
        let ClarificationSettlement::Settled(settled) = settlement else {
            panic!("expected a settlement, got {settlement:?}");
        };
        assert_eq!(settled.outcome, "skipped");
        assert_eq!(settled.result_text, leveler_execution::SKIPPED_NOTE);

        let events: Vec<EngineEvent> = store
            .load(&session)
            .await
            .unwrap()
            .iter()
            .map(|row| decode_row(row).unwrap())
            .collect();
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ClarificationAnswered { answer, outcome, .. }
                if answer.is_empty() && outcome == "skipped"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ToolCallFinished { preview, is_error: false, .. }
                if preview == leveler_execution::SKIPPED_NOTE
        )));
    }

    /// Pictures are part of the decision. A reply with no words is answered,
    /// not skipped, and its durable identity is what recovery replays.
    #[tokio::test]
    async fn an_image_only_answer_is_durable_and_replayable() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();
        let image = leveler_execution::ClarificationImageRef {
            sha256: "abc123".into(),
            media_type: "image/png".into(),
            name: Some("shot.png".into()),
        };

        let settlement = log
            .settle_clarification(
                &leveler_core::ClarificationId::new("c1"),
                "",
                std::slice::from_ref(&image),
            )
            .await
            .unwrap();
        let ClarificationSettlement::Settled(settled) = settlement else {
            panic!("expected a settlement, got {settlement:?}");
        };
        assert_eq!(settled.outcome, "answered");
        assert_eq!(settled.images, vec![image.clone()]);
        assert!(
            settled.result_text.contains("1 image"),
            "{}",
            settled.result_text
        );

        let replay = log
            .clarification_settlement(&leveler_core::ClarificationId::new("c1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(replay.images, vec![image.clone()]);
        assert_eq!(replay.result_text, settled.result_text);

        let events: Vec<EngineEvent> = store
            .load(&session)
            .await
            .unwrap()
            .iter()
            .map(|row| decode_row(row).unwrap())
            .collect();
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ClarificationAnswered { answer, images, outcome, .. }
                if answer.is_empty() && images == &vec![image.clone()] && outcome == "answered"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ToolCallFinished { preview, is_error: false, .. }
                if preview == &settled.result_text
        )));
    }

    /// A retried or racing answer never rewrites the first decision and never
    /// closes a second tool call.
    #[tokio::test]
    async fn a_second_durable_answer_changes_nothing() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();
        let id = leveler_core::ClarificationId::new("c1");
        assert!(matches!(
            log.settle_clarification(&id, "A", &[]).await.unwrap(),
            ClarificationSettlement::Settled(_)
        ));
        let retried = log.settle_clarification(&id, "B", &[]).await.unwrap();
        let ClarificationSettlement::AlreadySettled(terminal) = retried else {
            panic!("expected the first terminal, got {retried:?}");
        };
        assert_eq!(terminal.outcome, "answered");
        assert_eq!(
            terminal.result_text, "A",
            "the retry is told what was actually decided"
        );

        let rows = store.load(&session).await.unwrap();
        let answered: Vec<_> = rows
            .iter()
            .filter(|row| row.event_type == "clarification_answered")
            .collect();
        assert_eq!(answered.len(), 1, "one terminal per request");
        let EngineEvent::ClarificationAnswered { answer, .. } = decode_row(answered[0]).unwrap()
        else {
            panic!("expected an answered row");
        };
        assert_eq!(answer, "A", "the first decision is authoritative");
        assert_eq!(
            rows.iter()
                .filter(|row| row.event_type == "tool_call_finished")
                .count(),
            1
        );
    }

    /// Cancelling the task invalidates its question: a terminal is written so
    /// no late answer can reopen a continuation and recovery knows the
    /// question tool ended without a user answer.
    #[tokio::test]
    async fn a_cancelled_task_invalidates_its_pending_question() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let turn = TurnId::new("turn-1");
        let log = EventLog::new(&store, session.clone());
        let mut sink = |_: EngineEvent| {};
        log.append(Some(&turn), requested_clarification("c1"), &mut sink)
            .await
            .unwrap();

        let settlement = log
            .cancel_clarification(&leveler_core::ClarificationId::new("c1"))
            .await
            .unwrap();
        let ClarificationSettlement::Settled(settled) = settlement else {
            panic!("expected a settlement, got {settlement:?}");
        };
        assert_eq!(settled.outcome, "cancelled");
        assert!(log.pending_clarifications().await.unwrap().is_empty());

        // A late answer is not a settlement and cannot start work; it reads
        // back the cancellation, so the client can report it truthfully.
        let late = log
            .settle_clarification(&leveler_core::ClarificationId::new("c1"), "late", &[])
            .await
            .unwrap();
        let ClarificationSettlement::AlreadySettled(terminal) = late else {
            panic!("expected the cancelled terminal, got {late:?}");
        };
        assert_eq!(terminal.outcome, "cancelled");
        let events: Vec<EngineEvent> = store
            .load(&session)
            .await
            .unwrap()
            .iter()
            .map(|row| decode_row(row).unwrap())
            .collect();
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ClarificationAnswered { outcome, answer, .. }
                if outcome == "cancelled" && answer.is_empty()
        )));
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::ToolCallFinished { call_id, is_error: true, preview, .. }
                    if call_id == "call-1" && preview.contains("cancelled without a user answer")
            )),
            "the question tool must also be settled: {events:?}"
        );
    }

    /// A request that was never persisted is reported as unknown; nothing is
    /// written on its behalf.
    #[tokio::test]
    async fn settling_an_unknown_request_is_reported_truthfully() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        let log = EventLog::new(&store, session.clone());
        assert_eq!(
            log.settle_clarification(&leveler_core::ClarificationId::new("nope"), "A", &[])
                .await
                .unwrap(),
            ClarificationSettlement::Unknown
        );
        assert!(store.load(&session).await.unwrap().is_empty());
    }

    /// A row recorded before request identity was persisted still settles,
    /// but no tool call is invented to close.
    #[tokio::test]
    async fn a_legacy_request_settles_without_inventing_a_tool_call() {
        let store = MemoryEventStore::new();
        let session = SessionId::generate();
        store.inject_legacy_row_for_tests(leveler_storage::EventRecord {
            id: leveler_core::EventId::generate().into_inner(),
            session_id: session.as_str().to_string(),
            turn_id: Some("turn-legacy".to_string()),
            sequence: 1,
            event_type: "clarification_requested".to_string(),
            payload: r#"{"payload":{"id":"legacy","options":["yes","no"],"question":"Proceed?"},"type":"clarification_requested"}"#.to_string(),
            created_at: leveler_core::now().to_rfc3339(),
            schema_version: 1,
        });
        let log = EventLog::new(&store, session.clone());
        let settlement = log
            .settle_clarification(&leveler_core::ClarificationId::new("legacy"), "yes", &[])
            .await
            .unwrap();
        assert!(matches!(
            settlement,
            ClarificationSettlement::Settled(SettledClarification { turn_id: Some(turn), .. })
                if turn == "turn-legacy"
        ));
        assert_eq!(
            store
                .load(&session)
                .await
                .unwrap()
                .iter()
                .filter(|row| row.event_type == "tool_call_finished")
                .count(),
            0
        );
    }
}
