//! Recovery of turns left running by a boot that ended without finishing
//! them. Interrupting a turn is an authoritative write, so it requires a
//! current token — and it requires proof: a turn is settled only when its boot
//! is proven dead, or when this boot is settling its own work. A runtime
//! identity proves nothing here: several live boots share one.

use leveler_core::{OwnershipToken, SessionId, TurnId};
use leveler_storage::{MessageStore, TerminalStore, TurnRecord, TurnStore};

use crate::{EngineError, EngineEvent, TaskEngine, TurnOutcome};

/// Reap the session's running turns with an ALREADY-HELD current token (the
/// engine's in-run path, before a new turn starts). The token is the proof:
/// acquiring it was refused while any running turn of the session had a boot
/// that was alive, unknown or unrecorded, and turns start only under the
/// current token — so every running turn left is this boot's own or belongs
/// to a boot proven dead. Each row transition commits atomically and fenced;
/// a commit failure propagates — a turn is never *assumed* interrupted.
pub async fn reap_running_turns_owned(
    turns: &dyn TurnStore,
    messages: &dyn MessageStore,
    terminal: &dyn TerminalStore,
    token: &OwnershipToken,
    session_id: Option<&SessionId>,
) -> Result<Vec<EngineEvent>, EngineError> {
    let running = turns.list_running(session_id).await?;
    interrupt_turns_owned(messages, terminal, token, &running).await
}

async fn interrupt_turns_owned(
    messages: &dyn MessageStore,
    terminal: &dyn TerminalStore,
    token: &OwnershipToken,
    running: &[TurnRecord],
) -> Result<Vec<EngineEvent>, EngineError> {
    let mut events = Vec::with_capacity(running.len());
    for turn in running {
        if turn.status != "running" {
            continue;
        }
        let session_id = SessionId::new(turn.session_id.clone());
        let turn_id = TurnId::new(turn.id.clone());
        // Fresh user/chat turns carry their initiating input in the same row
        // that made them `running`. If the process died before TurnSink
        // appended the transcript projection, rebuild it once by turn
        // identity before recording the interruption. A continuation turn
        // carries no new initiating message (a bare resume re-enters an
        // existing lineage) — there is then nothing to rebuild, and that must
        // not block the interruption. Legacy turns have no payload either.
        if matches!(turn.kind.as_str(), "user" | "chat")
            && let Some(payload) = turn.payload.as_deref()
            && let Some(message) = crate::turn::decode_turn_initiating_message_opt(payload)?
        {
            let message_payload = serde_json::to_string(&message)?;
            messages
                .ensure_initiating_message_owned(
                    token,
                    &session_id,
                    &turn_id,
                    &message_payload,
                    leveler_core::now(),
                )
                .await?;
        }
        let event = EngineEvent::TurnFinished {
            stop: None,
            turn_id: turn_id.clone(),
            outcome: TurnOutcome::Interrupted,
            stop_reason: "unclean process exit".to_string(),
            model_steps: 0,
            modified_files: Vec::new(),
            usage: None,
        };
        let (event_type, payload) = event.to_row()?;
        let commit = terminal
            .finish_turn_owned(
                token,
                &session_id,
                &turn_id,
                &event_type,
                &payload,
                TurnOutcome::Interrupted,
                leveler_core::now(),
            )
            .await?;
        if commit.inserted {
            events.push(event);
        }
    }
    Ok(events)
}

pub use leveler_engine_core::{ReapRefusal, ReapScope};

/// A session the reaper refused to touch, and why.
#[derive(Debug)]
pub struct ReapConflict {
    pub session_id: SessionId,
    pub refusal: ReapRefusal,
}

/// A session whose orphan turns were durably reaped under this ownership
/// token. A harness may use the boundary to persist its own recovery facts;
/// the recovery ends when it passes the session to [`release_reaped`], and the
/// token must not be kept past that — recovery starts no execution.
#[derive(Debug, Clone)]
pub struct ReapedSession {
    pub session_id: SessionId,
    pub token: OwnershipToken,
    /// A durable logical cancellation bound to a recovered turn.
    pub cancel_requested: bool,
}

/// What a reap did: the reaped events, plus every session whose running turns
/// it explicitly left alone (callers report these; silence would hide a
/// split-ownership situation).
#[derive(Debug, Default)]
pub struct ReapOutcome {
    pub events: Vec<EngineEvent>,
    pub conflicts: Vec<ReapConflict>,
    pub reaped_sessions: Vec<ReapedSession>,
}

/// Settle the running turns `scope` gives this boot authority over. For each
/// session holding one, ownership is acquired through the engine's one
/// acquisition rule — a fresh epoch fences the dead boot's token — and only
/// those turns are interrupted under it. Every other running turn, and every
/// session whose ownership is refused, is left exactly as it was.
pub async fn reap_after_restart(
    engine: &TaskEngine,
    session_id: Option<&SessionId>,
    scope: ReapScope,
) -> Result<ReapOutcome, EngineError> {
    let stores = &engine.stores;
    let running = stores.turns.list_recovery_candidates(session_id).await?;
    let mut outcome = ReapOutcome::default();
    // Running rows come ordered by session, so each session is one run.
    let mut candidates: Vec<(SessionId, Vec<TurnRecord>)> = Vec::new();
    for turn in running {
        let session = SessionId::new(turn.session_id.clone());
        match scope.permits(&engine.boot, &turn) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(refusal) => {
                outcome.conflicts.push(ReapConflict {
                    session_id: session,
                    refusal,
                });
                continue;
            }
        }
        match candidates.last_mut() {
            Some((last, turns)) if *last == session => turns.push(turn),
            _ => candidates.push((session, vec![turn])),
        }
    }
    for (session, turns) in candidates {
        let refusal = match engine.acquire_ownership(&session).await {
            Ok(token) => {
                if let Err(error) =
                    reap_session(engine, &session, &token, &turns, &mut outcome).await
                {
                    release_reaped(
                        engine,
                        &[ReapedSession {
                            session_id: session,
                            token,
                            cancel_requested: false,
                        }],
                    )
                    .await;
                    return Err(error);
                }
                continue;
            }
            Err(EngineError::OwnedByLiveBoot { .. }) => ReapRefusal::LiveBoot,
            Err(EngineError::OwnershipUnknown { .. }) => ReapRefusal::UnknownOwner,
            Err(EngineError::OwnershipConflict { .. }) => ReapRefusal::ForeignRuntime,
            Err(error) => return Err(error),
        };
        outcome.conflicts.push(ReapConflict {
            session_id: session,
            refusal,
        });
    }
    Ok(outcome)
}

async fn reap_session(
    engine: &TaskEngine,
    session: &SessionId,
    token: &OwnershipToken,
    turns: &[TurnRecord],
    outcome: &mut ReapOutcome,
) -> Result<(), EngineError> {
    let stores = &engine.stores;
    if let Some(operations) = &stores.operations {
        operations.recover(token, session).await?;
    }
    let events = interrupt_turns_owned(
        stores.messages.as_ref(),
        stores.terminal.as_ref(),
        token,
        turns,
    )
    .await?;
    // A reaped turn's children died with it. Mark them now, under the same
    // fresh token, so nothing reads them as running while the session waits
    // to be resumed.
    let log = crate::EventLog::new_owned(stores.events.as_ref(), session.clone(), token.clone());
    let mut marked = Vec::new();
    log.interrupt_open_children(&mut |event| marked.push(event))
        .await?;
    outcome.events.extend(marked);
    // The intent belongs to the dead turn, not to the newly acquired recovery
    // epoch. Recovery never replays its unknown tools; it settles the task.
    let mut cancelled = false;
    for event in stores.events.load(session).await? {
        if event.event_type != "task_cancel_requested" {
            continue;
        }
        let EngineEvent::TaskCancelRequested {
            task_id,
            turn_id,
            boot_id,
            owner_epoch,
        } = EngineEvent::from_payload(&event.payload)?
        else {
            return Err(EngineError::Corrupt(
                "task cancellation row has a different event variant".to_string(),
            ));
        };
        if let Some(turn) = turns
            .iter()
            .find(|turn| event.turn_id.as_deref() == Some(turn.id.as_str()))
        {
            leveler_engine_core::validate_recovered_cancel(
                token,
                turn,
                &task_id,
                &turn_id,
                &boot_id,
                owner_epoch,
            )?;
            cancelled = true;
        }
    }
    outcome.reaped_sessions.push(ReapedSession {
        session_id: session.clone(),
        token: token.clone(),
        cancel_requested: cancelled,
    });
    outcome.events.extend(events);
    Ok(())
}

/// End the recovery generations of `reaped`, once the harness has written
/// whatever recovery facts it keeps under them. Recovery is finite work: the
/// recovering boot keeps running, and the next execution — from any boot —
/// acquires anew. A release that fails leaves the session to this boot until
/// it exits; that is reported, not hidden.
pub async fn release_reaped(engine: &TaskEngine, reaped: &[ReapedSession]) {
    for reaped in reaped {
        if let Err(error) = engine.release_ownership(&reaped.token).await {
            tracing::warn!(
                %error,
                session = %reaped.session_id,
                "recovery could not release the session it settled"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_core::{BootId, OwnerEpoch, RuntimeId, now};
    use leveler_storage::{Database, EngineStores, SessionRecord};

    #[tokio::test]
    async fn repeating_an_interruption_does_not_report_the_terminal_twice() {
        let db = Database::connect_in_memory().await.unwrap();
        let stores = EngineStores::from_database(&db);
        let record = SessionRecord::new("/repo", "goal", "mock/model", now());
        let session = SessionId::new(&record.id);
        stores.sessions.create(&record).await.unwrap();
        let task = stores
            .tasks
            .ensure_for_session(&session, now())
            .await
            .unwrap();
        let token = stores
            .ownership
            .acquire(
                &task,
                &RuntimeId::generate(),
                &BootId::generate(),
                OwnerEpoch::new(0),
            )
            .await
            .unwrap();
        let running = [stores
            .turns
            .start_owned(&token, &session, "user", None, now())
            .await
            .unwrap()];

        let interrupt = || {
            interrupt_turns_owned(
                stores.messages.as_ref(),
                stores.terminal.as_ref(),
                &token,
                &running,
            )
        };
        assert_eq!(interrupt().await.unwrap().len(), 1);
        let repeated = interrupt().await.unwrap();
        assert_eq!(stores.events.load(&session).await.unwrap().len(), 1);
        assert!(
            repeated.is_empty(),
            "a prior terminal must not be announced again"
        );
    }
}
