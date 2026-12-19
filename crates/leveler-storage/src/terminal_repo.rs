//! Atomic terminal transitions for the execution aggregate.

#[cfg(feature = "coding")]
use crate::GoalTerminalUpdate;
use crate::envelope::{EventPayload, MechanicalEvent};
use crate::terminal_store::Projection;
#[cfg(feature = "coding")]
use leveler_coding_workflow::AgentState;
use leveler_core::{SessionId, Timestamp, TurnId};
use leveler_lifecycle::{SessionStatus, StopReason, TaskOutcome, TurnOutcome};

use crate::event_repo::EVENT_SCHEMA_VERSION;
use crate::{Database, EventRecord, StorageError, TaskTerminalCommit, TurnTerminalCommit};

#[derive(Default, PartialEq, serde::Deserialize)]
#[serde(default)]
struct TurnTerminalFields {
    turn_id: Option<TurnId>,
    outcome: TurnOutcome,
    stop_reason: Option<String>,
    stop: Option<StopReason>,
    rounds: u32,
    modified_files: Vec<String>,
}

fn turn_terminal_fields(payload: &str) -> Option<TurnTerminalFields> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    let fields = match value.get("type") {
        Some(tag) if tag == "turn_finished" => value.get("payload")?,
        Some(_) => return None,
        None => &value,
    };
    fields.as_object()?;
    serde_json::from_value(fields.clone()).ok()
}

/// Whether a persisted `turn_finished` payload is the same terminal fact as
/// the one a caller is retrying. The turn identity is the lookup key; the
/// semantic fields decide equality, so a retry written by another process
/// (and therefore serialized independently) is still idempotent. A different
/// outcome/stop is a typed conflict, never a second terminal row.
///
/// Accept both the event envelope and older bare payloads. Usage is a derived
/// projection. Compare against the same redacted data that would be persisted.
pub(crate) fn turn_terminal_payload_matches(
    existing: &str,
    incoming: &str,
    session_id: &SessionId,
) -> bool {
    let Some(existing) = turn_terminal_fields(existing) else {
        return false;
    };
    let Ok(incoming) = crate::redact_json_payload_for_session(
        "turn terminal event",
        incoming,
        Some(session_id.as_str()),
    ) else {
        return false;
    };
    turn_terminal_fields(&incoming).is_some_and(|incoming| existing == incoming)
}

/// Writes that must land together: appending the terminal event, marking the
/// aggregate finished, and applying any supplied goal projection. Each method
/// uses one transaction, so a crash cannot expose a partial terminal fact.
pub struct TerminalRepository<'a> {
    db: &'a Database,
}

enum TurnTerminalScope {
    #[cfg(feature = "coding")]
    Coding,
    Runtime,
}

impl<'a> TerminalRepository<'a> {
    /// Borrow `db` for the lifetime of this repository handle.
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Append the session's terminal event and record the WHOLE terminal
    /// lifecycle (`outcome`, `status`, `state`) on the session row, atomically.
    /// Returns the appended event with its assigned sequence. One writer, one
    /// transaction: a crash can never leave the outcome and the user-facing
    /// status disagreeing.
    ///
    /// # Errors
    ///
    /// Rolls back and returns [`StorageError::InvalidData`] if `session_id`
    /// matches no row — a terminal transition for an unknown session is a bug,
    /// not a no-op.
    #[cfg(feature = "coding")]
    pub async fn finish_task(
        &self,
        session_id: &SessionId,
        event_type: &str,
        payload: &str,
        outcome: TaskOutcome,
        status: SessionStatus,
        state: AgentState,
        now: Timestamp,
    ) -> Result<EventRecord, StorageError> {
        let mut tx = self
            .db
            .pool()
            .begin()
            .await
            .map_err(|error| StorageError::during("begin the task terminal", error))?;
        let event = append_event(&mut tx, session_id, None, event_type, payload, &now)
            .await
            .map_err(|error| error.with_operation("append the task terminal event"))?;
        let updated = sqlx::query(
            "UPDATE sessions SET outcome = ?2, status = ?3, state = ?4, updated_at = ?5 \
             WHERE id = ?1",
        )
        .bind(session_id.as_str())
        .bind(outcome.as_str())
        .bind(status.as_str())
        .bind(state.as_str())
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await;
        let updated = match updated {
            Ok(updated) => updated,
            Err(error) => {
                tx.rollback().await?;
                return Err(StorageError::during(
                    "update the session terminal projection",
                    error,
                ));
            }
        };
        if updated.rows_affected() != 1 {
            tx.rollback().await?;
            return Err(StorageError::InvalidData(format!(
                "session {} not found for terminal transition",
                session_id.as_str()
            )));
        }
        tx.commit()
            .await
            .map_err(|error| StorageError::during("commit the task terminal", error))?;
        Ok(event)
    }

    /// Append the turn's terminal event and set the turn's status and
    /// `finished_at`, atomically. Returns the appended event.
    ///
    /// # Errors
    ///
    /// Rolls back and returns [`StorageError::InvalidData`] if `turn_id`
    /// matches no row.
    pub async fn finish_turn(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        event_type: &str,
        payload: &str,
        outcome: TurnOutcome,
        now: Timestamp,
    ) -> Result<EventRecord, StorageError> {
        let mut tx = self
            .db
            .pool()
            .begin()
            .await
            .map_err(|error| StorageError::during("begin the turn terminal", error))?;
        // A retried turn terminal is idempotent by turn identity. The same
        // fact returns the committed row; a different fact is a typed
        // conflict. This is the turn counterpart of the task terminal's
        // ownership-epoch key (TERM-01..03).
        let prior = sqlx::query_as::<_, EventRecord>(
            "SELECT id, session_id, turn_id, sequence, type AS event_type, payload, \
             created_at, schema_version FROM events WHERE session_id = ?1 AND turn_id = ?2 \
             AND type = ?3 ORDER BY sequence DESC LIMIT 1",
        )
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(event_type)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(prior) = prior {
            if !turn_terminal_payload_matches(&prior.payload, payload, session_id) {
                tx.rollback().await?;
                return Err(StorageError::InvalidData(format!(
                    "conflicting terminal for turn {}",
                    turn_id.as_str()
                )));
            }
            tx.commit().await?;
            return Ok(prior);
        }
        let event = append_event(
            &mut tx,
            session_id,
            Some(turn_id),
            event_type,
            payload,
            &now,
        )
        .await
        .map_err(|error| error.with_operation("append the turn terminal event"))?;
        let updated = sqlx::query("UPDATE turns SET status = ?2, finished_at = ?3 WHERE id = ?1")
            .bind(turn_id.as_str())
            .bind(outcome.as_str())
            .bind(now.to_rfc3339())
            .execute(&mut *tx)
            .await;
        let updated = match updated {
            Ok(updated) => updated,
            Err(error) => {
                tx.rollback().await?;
                return Err(StorageError::during(
                    "update the turn terminal projection",
                    error,
                ));
            }
        };
        if updated.rows_affected() != 1 {
            tx.rollback().await?;
            return Err(StorageError::InvalidData(format!(
                "turn {} not found for terminal transition",
                turn_id.as_str()
            )));
        }
        tx.commit()
            .await
            .map_err(|error| StorageError::during("commit the turn terminal", error))?;
        Ok(event)
    }
}

impl TerminalRepository<'_> {
    /// Persist a logical cancellation before signalling execution. The same
    /// SQLite writer boundary arbitrates cancellation against task completion.
    pub async fn request_task_cancel(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
    ) -> Result<bool, crate::OwnershipError> {
        let mut tx = self
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(StorageError::from)?;
        let owner = task_owner_in_tx(&mut tx, token, session_id).await?;
        if !owner_is_current(owner.as_ref(), token) {
            // A terminal that beat this request already released this epoch.
            if owner.as_ref().is_some_and(|(runtime, _, epoch)| {
                runtime.is_none() && *epoch == token.owner_epoch.get() as i64
            }) {
                tx.commit().await.map_err(StorageError::from)?;
                return Ok(false);
            }
            tx.rollback().await.map_err(StorageError::from)?;
            return Err(crate::ownership_store::sqlite_stale_error(self.db, token).await);
        }
        let turn: Option<String> = sqlx::query_scalar(
            "SELECT id FROM turns WHERE session_id = ?1 AND status = 'running' \
             AND owner_boot_id = ?2 AND ordinal = (SELECT MAX(ordinal) FROM turns WHERE session_id = ?1) ORDER BY ordinal DESC LIMIT 1")
            .bind(session_id.as_str()).bind(token.boot_id.as_str())
            .fetch_optional(&mut *tx).await.map_err(StorageError::from)?;
        let Some(turn) = turn else {
            tx.commit().await.map_err(StorageError::from)?;
            return Ok(false);
        };
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM events WHERE session_id = ?1 AND turn_id = ?2 \
             AND type = 'task_cancel_requested')",
        )
        .bind(session_id.as_str())
        .bind(&turn)
        .fetch_one(&mut *tx)
        .await
        .map_err(StorageError::from)?;
        if !exists {
            let payload = serde_json::json!({
                "type": "task_cancel_requested", "payload": {
                    "task_id": token.task_id.as_str(), "owner_epoch": token.owner_epoch.get(),
                    "boot_id": token.boot_id.as_str(), "turn_id": turn,
                },
            })
            .to_string();
            append_event(
                &mut tx,
                session_id,
                Some(&TurnId::new(turn)),
                "task_cancel_requested",
                &payload,
                &leveler_core::now(),
            )
            .await?;
        }
        tx.commit().await.map_err(StorageError::from)?;
        Ok(true)
    }

    /// Fenced [`Self::finish_task`]: the ownership assertion runs INSIDE the
    /// same transaction as the terminal event and the projection update —
    /// assert, append, project, COMMIT, with any failure rolling back all of
    /// it. No assert-then-begin TOCTOU.
    #[allow(clippy::too_many_arguments)]
    #[cfg(feature = "coding")]
    pub async fn finish_task_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        event_type: &str,
        payload: &str,
        outcome: TaskOutcome,
        status: SessionStatus,
        state: AgentState,
        goal: Option<&GoalTerminalUpdate>,
        now: Timestamp,
    ) -> Result<TaskTerminalCommit, crate::OwnershipError> {
        self.commit_task(
            token,
            session_id,
            event_type,
            payload,
            outcome,
            status,
            Projection::Coding(state, goal.cloned()),
            now,
        )
        .await
    }

    /// Commit the domain-free terminal and release the current epoch atomically.
    pub async fn finish_runtime_task(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        start: Option<&leveler_core::EventId>,
        outcome: TaskOutcome,
    ) -> Result<TaskTerminalCommit, crate::OwnershipError> {
        let status = match outcome {
            TaskOutcome::Completed => SessionStatus::Completed,
            TaskOutcome::Blocked => SessionStatus::Blocked,
            TaskOutcome::BudgetLimited | TaskOutcome::Yielded => SessionStatus::Incomplete,
            TaskOutcome::Failed => SessionStatus::Failed,
            TaskOutcome::Interrupted => SessionStatus::Interrupted,
            TaskOutcome::Cancelled => SessionStatus::Cancelled,
        };
        let (tag, payload) = EventPayload::Mechanical(MechanicalEvent::TaskFinished { outcome })
            .encode(start, start)
            .map_err(|e| StorageError::InvalidData(e.to_string()))?;
        self.commit_task(
            token,
            session_id,
            tag,
            &payload,
            outcome,
            status,
            Projection::Runtime,
            leveler_core::now(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn commit_task(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        event_type: &str,
        payload: &str,
        outcome: TaskOutcome,
        status: SessionStatus,
        projection: Projection,
        now: Timestamp,
    ) -> Result<TaskTerminalCommit, crate::OwnershipError> {
        // BEGIN IMMEDIATE: the ownership SELECT below precedes the writes, and
        // a deferred read-then-write upgrade deadlocks against a concurrent
        // writer with an immediate "database is locked" no busy_timeout can
        // wait out (same rule as MessageRepository::append_in_turn).
        let mut tx = self
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(StorageError::from)
            .map_err(crate::OwnershipError::Storage)?;
        // A generation that already released the task through its terminal
        // may still replay that terminal, and nothing else.
        let owner = task_owner_in_tx(&mut tx, token, session_id).await?;
        let current = owner_is_current(owner.as_ref(), token);
        let released = owner.as_ref().is_some_and(|(runtime, _, epoch)| {
            runtime.is_none() && *epoch == token.owner_epoch.get() as i64
        });
        if !current && !released {
            let _ = tx.rollback().await;
            return Err(crate::ownership_store::sqlite_stale_error(self.db, token).await);
        }
        let payload = crate::terminal_store::task_terminal_payload_for_epoch(
            payload,
            session_id,
            token,
            outcome,
            status,
            &projection,
        )
        .map_err(crate::OwnershipError::Storage)?;
        // The idempotency key is the durable task ownership epoch, not event
        // adjacency. Audit rows may be appended after a terminal without
        // authorizing a second terminal or charging the goal twice.
        let prior_terminals = sqlx::query_as::<_, EventRecord>(
            "SELECT id, session_id, turn_id, sequence, type AS event_type, payload, \
             created_at, schema_version FROM events WHERE session_id = ?1 AND type = ?2 \
             ORDER BY sequence DESC",
        )
        .bind(session_id.as_str())
        .bind(event_type)
        .fetch_all(&mut *tx)
        .await
        .map_err(StorageError::from)
        .map_err(crate::OwnershipError::Storage)?;
        if let Some(event) = prior_terminals.into_iter().find(|event| {
            crate::terminal_store::task_terminal_payload_matches_epoch(&event.payload, token)
        }) {
            if event.payload != payload {
                let _ = tx.rollback().await;
                return Err(crate::OwnershipError::Storage(StorageError::InvalidData(
                    format!(
                        "conflicting task terminal for ownership epoch {}",
                        token.owner_epoch.get()
                    ),
                )));
            }
            tx.commit()
                .await
                .map_err(StorageError::from)
                .map_err(crate::OwnershipError::Storage)?;
            return Ok(TaskTerminalCommit {
                event,
                inserted: false,
            });
        }
        if !current {
            let _ = tx.rollback().await;
            return Err(crate::ownership_store::sqlite_stale_error(self.db, token).await);
        }
        // Closed logical tasks cannot be cancelled through a newly acquired
        // recovery epoch. This read and the terminal insert share the writer lock.
        if outcome == TaskOutcome::Cancelled {
            let closed: bool = sqlx::query_scalar(
                "SELECT COALESCE(status != 'running' AND outcome IN ('completed', 'cancelled'), 0) \
                 FROM sessions WHERE id = ?1",
            )
            .bind(session_id.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(StorageError::from)?;
            if closed {
                let event = sqlx::query_as::<_, EventRecord>(
                    "SELECT id, session_id, turn_id, sequence, type AS event_type, payload, \
                     created_at, schema_version FROM events WHERE session_id = ?1 \
                     AND type = 'task_finished' ORDER BY sequence DESC LIMIT 1",
                )
                .bind(session_id.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(StorageError::from)?;
                crate::ownership_store::release_owner(&mut tx, token).await?;
                tx.commit().await.map_err(StorageError::from)?;
                return Ok(TaskTerminalCommit {
                    event,
                    inserted: false,
                });
            }
        } else {
            let requested: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM events WHERE session_id = ?1 \
                 AND type = 'task_cancel_requested' AND json_extract(payload, '$.payload.task_id') = ?2 \
                 AND json_extract(payload, '$.payload.owner_epoch') = ?3)",
            )
            .bind(session_id.as_str())
            .bind(token.task_id.as_str())
            .bind(token.owner_epoch.get() as i64)
            .fetch_one(&mut *tx)
            .await
            .map_err(StorageError::from)?;
            if requested {
                tx.rollback().await.map_err(StorageError::from)?;
                return Err(crate::OwnershipError::CancelRequested);
            }
        }
        let event = append_event(&mut tx, session_id, None, event_type, &payload, &now)
            .await
            .map_err(crate::OwnershipError::Storage)?;
        let updated = sqlx::query(
            "UPDATE sessions SET outcome = ?2, status = ?3, state = ?4, updated_at = ?5 \
             WHERE id = ?1",
        )
        .bind(session_id.as_str())
        .bind(outcome.as_str())
        .bind(status.as_str())
        .bind(projection.state(status))
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await;
        match updated {
            Ok(updated) if updated.rows_affected() == 1 => {}
            Ok(_) => {
                let _ = tx.rollback().await;
                return Err(crate::OwnershipError::Storage(StorageError::InvalidData(
                    format!("session {} not found for terminal transition", session_id),
                )));
            }
            Err(error) => {
                let _ = tx.rollback().await;
                return Err(crate::OwnershipError::Storage(error.into()));
            }
        }
        #[cfg(feature = "coding")]
        if let Projection::Coding(_, Some(goal)) = &projection {
            let updated = if goal.settle {
                sqlx::query(
                    "UPDATE goals SET windows_run = windows_run + ?3, state = 'settled', \
                     settled_at = ?4 WHERE id = ?1 AND task_id = ?2 AND state = 'running'",
                )
                .bind(goal.goal_id.as_str())
                .bind(token.task_id.as_str())
                .bind(i64::from(goal.windows_delta))
                .bind(now.to_rfc3339())
                .execute(&mut *tx)
                .await
            } else {
                sqlx::query(
                    "UPDATE goals SET windows_run = windows_run + ?3 \
                     WHERE id = ?1 AND task_id = ?2 AND state = 'running'",
                )
                .bind(goal.goal_id.as_str())
                .bind(token.task_id.as_str())
                .bind(i64::from(goal.windows_delta))
                .execute(&mut *tx)
                .await
            };
            match updated {
                Ok(updated) if updated.rows_affected() == 1 => {}
                Ok(_) => {
                    let _ = tx.rollback().await;
                    return Err(crate::OwnershipError::Storage(StorageError::InvalidData(
                        format!(
                            "running goal {} not found for task {} terminal transition",
                            goal.goal_id, token.task_id
                        ),
                    )));
                }
                Err(error) => {
                    let _ = tx.rollback().await;
                    return Err(crate::OwnershipError::Storage(error.into()));
                }
            }
            // The goal's window ended, so its goal no longer claims the
            // session's next message. Conditional on the declaration being
            // absent: a `/goal <other>` written while this turn ran is the
            // user's newer intent and must survive. Written here, in the same
            // transaction as the terminal, so no message can be routed by a
            // half-updated axis.
            //
            // A goal may end its route while still owing work (blocked,
            // failed, or paused at a budget): that goal stays `running` and is
            // re-entered by an explicit continuation, not by every later
            // message.
            if goal.ends_session_goal {
                let released = sqlx::query(
                    "UPDATE sessions SET collaboration = 'chat', updated_at = ?2 \
                     WHERE id = ?1 AND collaboration = 'goal' AND pending_goal IS NULL",
                )
                .bind(session_id.as_str())
                .bind(now.to_rfc3339())
                .execute(&mut *tx)
                .await;
                match released {
                    Ok(_) => {}
                    Err(error) => {
                        let _ = tx.rollback().await;
                        return Err(crate::OwnershipError::Storage(error.into()));
                    }
                }
            }
        }
        // The task terminal ends the execution, and with it the ownership it
        // ran under. The generation stays, so this token can never write
        // again and the next acquisition moves past it.
        if !crate::ownership_store::release_owner(&mut tx, token)
            .await
            .map_err(crate::OwnershipError::Storage)?
        {
            let _ = tx.rollback().await;
            return Err(crate::ownership_store::sqlite_stale_error(self.db, token).await);
        }
        tx.commit()
            .await
            .map_err(StorageError::from)
            .map_err(crate::OwnershipError::Storage)?;
        Ok(TaskTerminalCommit {
            event,
            inserted: true,
        })
    }

    /// Fenced [`Self::finish_turn`], with an insertion flag for live observers.
    #[cfg(feature = "coding")]
    pub async fn finish_turn_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        turn_id: &TurnId,
        event_type: &str,
        payload: &str,
        outcome: TurnOutcome,
        now: Timestamp,
    ) -> Result<TurnTerminalCommit, crate::OwnershipError> {
        self.commit_turn(
            token,
            session_id,
            turn_id,
            event_type,
            payload,
            outcome,
            now,
            TurnTerminalScope::Coding,
        )
        .await
    }

    /// Commit the standalone turn terminal without closing its task. A durable
    /// cancellation requires the caller to submit an interrupted turn.
    pub async fn finish_runtime_turn(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        turn_id: &TurnId,
        start: Option<&leveler_core::EventId>,
        outcome: TurnOutcome,
    ) -> Result<TurnTerminalCommit, crate::OwnershipError> {
        let (tag, payload) = EventPayload::Mechanical(MechanicalEvent::TurnFinished {
            turn_id: turn_id.clone(),
            outcome,
        })
        .encode(start, start)
        .map_err(|e| StorageError::InvalidData(e.to_string()))?;
        self.commit_turn(
            token,
            session_id,
            turn_id,
            tag,
            &payload,
            outcome,
            leveler_core::now(),
            TurnTerminalScope::Runtime,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn commit_turn(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        turn_id: &TurnId,
        event_type: &str,
        payload: &str,
        outcome: TurnOutcome,
        now: Timestamp,
        scope: TurnTerminalScope,
    ) -> Result<TurnTerminalCommit, crate::OwnershipError> {
        // BEGIN IMMEDIATE: the ownership SELECT below precedes the writes, and
        // a deferred read-then-write upgrade deadlocks against a concurrent
        // writer with an immediate "database is locked" no busy_timeout can
        // wait out (same rule as MessageRepository::append_in_turn).
        let mut tx = self
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(StorageError::from)
            .map_err(crate::OwnershipError::Storage)?;
        if !owner_current_in_tx(&mut tx, token, session_id).await? {
            let _ = tx.rollback().await;
            return Err(crate::ownership_store::sqlite_stale_error(self.db, token).await);
        }
        // Turn-identity idempotency, inside the same fenced transaction: a
        // retry of the same terminal returns the committed row; a different
        // terminal is a typed conflict (TERM-01..03). The row update and the
        // event append still commit together.
        let prior = sqlx::query_as::<_, EventRecord>(
            "SELECT id, session_id, turn_id, sequence, type AS event_type, payload, \
             created_at, schema_version FROM events WHERE session_id = ?1 AND turn_id = ?2 \
             AND type = ?3 AND EXISTS(SELECT 1 FROM turns WHERE id = ?2 AND session_id = ?1) \
             ORDER BY sequence DESC LIMIT 1",
        )
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(event_type)
        .fetch_optional(&mut *tx)
        .await
        .map_err(StorageError::from)
        .map_err(crate::OwnershipError::Storage)?;
        if let Some(prior) = prior {
            if !turn_terminal_payload_matches(&prior.payload, payload, session_id) {
                let _ = tx.rollback().await;
                return Err(crate::OwnershipError::Storage(StorageError::InvalidData(
                    format!("conflicting terminal for turn {}", turn_id.as_str()),
                )));
            }
            tx.commit()
                .await
                .map_err(StorageError::from)
                .map_err(crate::OwnershipError::Storage)?;
            return Ok(TurnTerminalCommit {
                event: prior,
                inserted: false,
            });
        }
        if matches!(scope, TurnTerminalScope::Runtime) && outcome != TurnOutcome::Interrupted {
            let requested: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM events WHERE session_id = ?1 AND turn_id = ?2 \
                 AND type = 'task_cancel_requested')",
            )
            .bind(session_id.as_str())
            .bind(turn_id.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(StorageError::from)?;
            if requested {
                tx.rollback().await.map_err(StorageError::from)?;
                return Err(crate::OwnershipError::CancelRequested);
            }
        }
        let event = append_event(
            &mut tx,
            session_id,
            Some(turn_id),
            event_type,
            payload,
            &now,
        )
        .await
        .map_err(crate::OwnershipError::Storage)?;
        let updated = sqlx::query(
            "UPDATE turns SET status = ?2, finished_at = ?3 WHERE id = ?1 AND session_id = ?4",
        )
        .bind(turn_id.as_str())
        .bind(outcome.as_str())
        .bind(now.to_rfc3339())
        .bind(session_id.as_str())
        .execute(&mut *tx)
        .await;
        match updated {
            Ok(updated) if updated.rows_affected() == 1 => {}
            Ok(_) => {
                let _ = tx.rollback().await;
                return Err(crate::OwnershipError::Storage(StorageError::InvalidData(
                    format!("turn {} not found for terminal transition", turn_id),
                )));
            }
            Err(error) => {
                let _ = tx.rollback().await;
                return Err(crate::OwnershipError::Storage(error.into()));
            }
        }
        crate::operation::close_turn_operations(&mut tx, token, session_id, turn_id, now).await?;
        // Coding projects the latest interruption while its session is live.
        // The standalone session stays open until its task terminal commits.
        #[cfg(feature = "coding")]
        if matches!(scope, TurnTerminalScope::Coding) && outcome == TurnOutcome::Interrupted {
            sqlx::query(
                "UPDATE sessions SET status = 'interrupted', state = 'execute', updated_at = ?3 \
                 WHERE id = ?1 AND status = 'running' AND outcome IS NULL \
                 AND ?2 = (SELECT id FROM turns WHERE session_id = ?1 ORDER BY ordinal DESC LIMIT 1)",
            )
            .bind(session_id.as_str())
            .bind(turn_id.as_str())
            .bind(now.to_rfc3339())
            .execute(&mut *tx)
            .await
            .map_err(StorageError::from)?;
        }
        tx.commit()
            .await
            .map_err(StorageError::from)
            .map_err(crate::OwnershipError::Storage)?;
        Ok(TurnTerminalCommit {
            event,
            inserted: true,
        })
    }
}

/// The in-transaction ownership assertion shared by both fenced terminals.
pub(crate) async fn owner_current_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    token: &leveler_core::OwnershipToken,
    session_id: &SessionId,
) -> Result<bool, StorageError> {
    let owner = task_owner_in_tx(tx, token, session_id).await?;
    Ok(owner_is_current(owner.as_ref(), token))
}

type OwnerRow = (Option<String>, Option<String>, i64);

/// The complete ownership tuple read inside the transaction.
async fn task_owner_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    token: &leveler_core::OwnershipToken,
    session_id: &SessionId,
) -> Result<Option<OwnerRow>, StorageError> {
    sqlx::query_as(
        "SELECT owner_runtime_id, owner_boot_id, owner_epoch FROM tasks WHERE session_id = ?1 AND id = ?2",
    )
    .bind(session_id.as_str())
    .bind(token.task_id.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(StorageError::from)
}

fn owner_is_current(owner: Option<&OwnerRow>, token: &leveler_core::OwnershipToken) -> bool {
    owner.is_some_and(|(runtime, boot, epoch)| {
        boot.as_deref() == Some(token.boot_id.as_str())
            && runtime.as_deref() == Some(token.runtime_id.as_str())
            && *epoch == token.owner_epoch.get() as i64
    })
}

async fn append_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    session_id: &SessionId,
    turn_id: Option<&TurnId>,
    event_type: &str,
    payload: &str,
    now: &Timestamp,
) -> Result<EventRecord, StorageError> {
    let id = leveler_core::EventId::generate().into_inner();
    let payload = crate::redact_json_payload_for_session(
        &format!("event (type '{event_type}')"),
        payload,
        Some(session_id.as_str()),
    )?;
    sqlx::query(
        "INSERT INTO events \
         (id, session_id, turn_id, sequence, type, payload, created_at, schema_version) \
         SELECT ?1, ?2, ?3, COALESCE(MAX(sequence), 0) + 1, ?4, ?5, ?6, ?7 \
         FROM events WHERE session_id = ?2",
    )
    .bind(&id)
    .bind(session_id.as_str())
    .bind(turn_id.map(|turn| turn.as_str().to_string()))
    .bind(event_type)
    .bind(&payload)
    .bind(now.to_rfc3339())
    .bind(EVENT_SCHEMA_VERSION)
    .execute(&mut **tx)
    .await?;
    Ok(sqlx::query_as::<_, EventRecord>(
        "SELECT id, session_id, turn_id, sequence, type AS event_type, payload, created_at, \
         schema_version FROM events WHERE id = ?1",
    )
    .bind(&id)
    .fetch_one(&mut **tx)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EventRepository, GoalState, GoalStore, OwnershipStore, SessionRecord, SessionRepository,
        SessionStore, TaskStore, TurnRepository,
    };
    use leveler_core::{OwnerEpoch, OwnershipToken, RuntimeId};

    async fn db_with_turn() -> (Database, SessionId, TurnId) {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let turn = TurnRepository::new(&db)
            .start(&session, "user", None, leveler_core::now())
            .await
            .unwrap();
        (db, session, TurnId::new(turn.id))
    }

    async fn db_with_owned_goal() -> (Database, SessionId, OwnershipToken, leveler_core::GoalId) {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let task = db
            .ensure_for_session(&session, leveler_core::now())
            .await
            .unwrap();
        let token = db
            .acquire(
                &task,
                &RuntimeId::new("test-runtime"),
                &leveler_core::BootId::new("test-boot"),
                OwnerEpoch::UNOWNED,
            )
            .await
            .unwrap();
        let goal = db
            .open(&token, "the goal", leveler_core::now())
            .await
            .unwrap();
        (db, session, token, goal)
    }

    async fn owned_runtime_turn(
        dir: &std::path::Path,
    ) -> (Database, SessionId, OwnershipToken, TurnId) {
        let db = Database::connect_runtime(&dir.join("runtime.sqlite"))
            .await
            .unwrap();
        let session = db.create_runtime_session().await.unwrap();
        let task = leveler_core::TaskId::new(session.as_str());
        let token = db
            .acquire(
                &task,
                &RuntimeId::generate(),
                &leveler_core::BootId::generate(),
                OwnerEpoch::UNOWNED,
            )
            .await
            .unwrap();
        let turn =
            crate::TurnStore::start_owned(&db, &token, &session, "user", None, leveler_core::now())
                .await
                .unwrap();
        (db, session, token, TurnId::new(turn.id))
    }

    #[tokio::test]
    async fn runtime_terminal_requires_the_current_boot() {
        let dir = tempfile::tempdir().unwrap();
        let (db, session, mut token, turn) = owned_runtime_turn(dir.path()).await;
        token.boot_id = leveler_core::BootId::generate();
        assert!(matches!(
            TerminalRepository::new(&db)
                .finish_runtime_turn(&token, &session, &turn, None, TurnOutcome::Completed)
                .await,
            Err(crate::OwnershipError::Stale { .. })
        ));
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn runtime_terminal_uses_one_outcome_for_event_and_projection() {
        let dir = tempfile::tempdir().unwrap();
        let (db, session, token, turn) = owned_runtime_turn(dir.path()).await;
        let repo = TerminalRepository::new(&db);
        let row = repo
            .finish_runtime_turn(&token, &session, &turn, None, TurnOutcome::Failed)
            .await
            .unwrap();
        let event = crate::envelope::EventEnvelope::decode(&row.event).unwrap();
        assert_eq!(
            event.payload,
            EventPayload::Mechanical(MechanicalEvent::TurnFinished {
                turn_id: turn,
                outcome: TurnOutcome::Failed
            })
        );
        assert_eq!(
            TurnRepository::new(&db).list(&session).await.unwrap()[0].status,
            "failed"
        );
    }

    #[tokio::test]
    async fn runtime_turn_interruption_keeps_the_task_open_for_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let (db, session, token, turn) = owned_runtime_turn(dir.path()).await;
        let repo = TerminalRepository::new(&db);
        repo.finish_runtime_turn(&token, &session, &turn, None, TurnOutcome::Interrupted)
            .await
            .unwrap();

        let (status, state): (String, String) =
            sqlx::query_as("SELECT status, state FROM sessions WHERE id = ?1")
                .bind(session.as_str())
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!((status.as_str(), state.as_str()), ("running", "running"));
        let pending = TurnRepository::new(&db)
            .pending_runtime_turn(&session)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending.id, turn.as_str());
        assert_eq!(pending.status, "interrupted");
    }

    #[tokio::test]
    async fn runtime_turn_completion_cannot_override_a_durable_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let (db, session, token, turn) = owned_runtime_turn(dir.path()).await;
        let repo = TerminalRepository::new(&db);
        assert!(repo.request_task_cancel(&token, &session).await.unwrap());
        assert!(matches!(
            repo.finish_runtime_turn(&token, &session, &turn, None, TurnOutcome::Completed,)
                .await,
            Err(crate::OwnershipError::CancelRequested)
        ));
        assert_eq!(
            TurnRepository::new(&db).list(&session).await.unwrap()[0].status,
            "running"
        );
        assert_eq!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .len(),
            1
        );

        let interrupted = repo
            .finish_runtime_turn(&token, &session, &turn, None, TurnOutcome::Interrupted)
            .await
            .unwrap();
        assert!(interrupted.inserted);
        assert_eq!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn durable_cancel_and_completion_arbitrate_under_one_writer() {
        for cancel_first in [true, false] {
            let (db, session, token, _) = db_with_owned_goal().await;
            crate::TurnStore::start_owned(&db, &token, &session, "user", None, leveler_core::now())
                .await
                .unwrap();
            let repo = TerminalRepository::new(&db);
            if cancel_first {
                assert!(repo.request_task_cancel(&token, &session).await.unwrap());
                assert!(repo.request_task_cancel(&token, &session).await.unwrap());
            }
            let completed = repo
                .finish_task_owned(
                    &token,
                    &session,
                    "task_finished",
                    r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                    TaskOutcome::Completed,
                    SessionStatus::Completed,
                    AgentState::Complete,
                    None,
                    leveler_core::now(),
                )
                .await;
            if cancel_first {
                assert!(matches!(
                    completed,
                    Err(crate::OwnershipError::CancelRequested)
                ));
                repo.finish_task_owned(
                    &token,
                    &session,
                    "task_finished",
                    r#"{"type":"task_finished","payload":{"outcome":"cancelled"}}"#,
                    TaskOutcome::Cancelled,
                    SessionStatus::Cancelled,
                    AgentState::Cancelled,
                    None,
                    leveler_core::now(),
                )
                .await
                .unwrap();
            } else {
                completed.unwrap();
                assert!(!repo.request_task_cancel(&token, &session).await.unwrap());
            }
            let events = EventRepository::new(&db).load(&session).await.unwrap();
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e.event_type == "task_finished")
                    .count(),
                1
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e.event_type == "task_cancel_requested")
                    .count(),
                usize::from(cancel_first)
            );
            assert!(
                db.current(&token.task_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .runtime
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn concurrent_cancel_and_complete_have_one_terminal_winner() {
        let (db, session, token, _) = db_with_owned_goal().await;
        crate::TurnStore::start_owned(&db, &token, &session, "user", None, leveler_core::now())
            .await
            .unwrap();
        let repo = TerminalRepository::new(&db);
        let (cancel, complete) = tokio::join!(
            repo.request_task_cancel(&token, &session),
            repo.finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                None,
                leveler_core::now()
            )
        );
        match complete {
            Ok(_) => assert!(!cancel.unwrap()),
            Err(crate::OwnershipError::CancelRequested) => {
                assert!(cancel.unwrap());
                repo.finish_task_owned(
                    &token,
                    &session,
                    "task_finished",
                    r#"{"type":"task_finished","payload":{"outcome":"cancelled"}}"#,
                    TaskOutcome::Cancelled,
                    SessionStatus::Cancelled,
                    AgentState::Cancelled,
                    None,
                    leveler_core::now(),
                )
                .await
                .unwrap();
            }
            Err(error) => panic!("unexpected completion failure: {error}"),
        }
        assert_eq!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .iter()
                .filter(|e| e.event_type == "task_finished")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn old_boot_cannot_cancel_after_new_epoch_takes_over() {
        let (db, session, token, _) = db_with_owned_goal().await;
        crate::TurnStore::start_owned(&db, &token, &session, "user", None, leveler_core::now())
            .await
            .unwrap();
        db.acquire(
            &token.task_id,
            &token.runtime_id,
            &leveler_core::BootId::new("next-boot"),
            token.owner_epoch,
        )
        .await
        .unwrap();
        assert!(matches!(
            TerminalRepository::new(&db)
                .request_task_cancel(&token, &session)
                .await,
            Err(crate::OwnershipError::Stale { .. })
        ));
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn interrupted_latest_owned_turn_updates_only_a_running_session() {
        let (db, session, token, _) = db_with_owned_goal().await;
        // A previous task terminal left its outcome on the session row. The
        // next generation starts through the production transition, which is
        // the fact that makes the old terminal historical.
        sqlx::query(
            "UPDATE sessions SET status = 'completed', state = 'complete', \
             outcome = 'completed' WHERE id = ?1",
        )
        .bind(session.as_str())
        .execute(db.pool())
        .await
        .unwrap();
        SessionStore::start_execution_owned(
            &db,
            &token,
            &session,
            "assisted",
            false,
            "direct",
            AgentState::Execute,
            leveler_core::now(),
        )
        .await
        .unwrap();
        let old = TurnRepository::new(&db)
            .start(&session, "chat", None, leveler_core::now())
            .await
            .unwrap();
        let latest = TurnRepository::new(&db)
            .start(&session, "chat", None, leveler_core::now())
            .await
            .unwrap();
        let terminal = TerminalRepository::new(&db);
        terminal
            .finish_turn_owned(
                &token,
                &session,
                &TurnId::new(old.id),
                "turn_finished",
                "{}",
                TurnOutcome::Interrupted,
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert_eq!(
            SessionRepository::new(&db)
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .status,
            SessionStatus::Running,
            "an older turn must not change the newer turn's session"
        );
        terminal
            .finish_turn_owned(
                &token,
                &session,
                &TurnId::new(latest.id),
                "turn_finished",
                "{}",
                TurnOutcome::Interrupted,
                leveler_core::now(),
            )
            .await
            .unwrap();
        let record = SessionRepository::new(&db)
            .get(&session)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.status, SessionStatus::Interrupted);
        assert_eq!(record.state, AgentState::Execute);
        assert_eq!(
            SessionStore::execution(&db, &session)
                .await
                .unwrap()
                .unwrap()
                .3,
            None,
            "a turn interruption is not a task terminal"
        );
        sqlx::query("UPDATE sessions SET status = 'completed', state = 'complete', outcome = 'completed' WHERE id = ?1")
            .bind(session.as_str()).execute(db.pool()).await.unwrap();
        let newer = TurnRepository::new(&db)
            .start(&session, "chat", None, leveler_core::now())
            .await
            .unwrap();
        terminal
            .finish_turn_owned(
                &token,
                &session,
                &TurnId::new(newer.id),
                "turn_finished",
                "{}",
                TurnOutcome::Interrupted,
                leveler_core::now(),
            )
            .await
            .unwrap();
        let record = SessionRepository::new(&db)
            .get(&session)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            record.status,
            SessionStatus::Completed,
            "recovery cannot overwrite a task terminal"
        );
        assert_eq!(record.state, AgentState::Complete);
    }

    #[tokio::test]
    async fn concurrent_recovery_and_owner_takeover_preserve_the_new_running_turn() {
        let (db, session, token, _) = db_with_owned_goal().await;
        sqlx::query("UPDATE sessions SET status = 'running' WHERE id = ?1")
            .bind(session.as_str())
            .execute(db.pool())
            .await
            .unwrap();
        let old = TurnRepository::new(&db)
            .start(&session, "chat", None, leveler_core::now())
            .await
            .unwrap();
        let recover = async {
            TerminalRepository::new(&db)
                .finish_turn_owned(
                    &token,
                    &session,
                    &TurnId::new(old.id),
                    "turn_finished",
                    "{}",
                    TurnOutcome::Interrupted,
                    leveler_core::now(),
                )
                .await
        };
        let take_over = async {
            let next = db
                .acquire(
                    &token.task_id,
                    &RuntimeId::new("new-runtime"),
                    &leveler_core::BootId::new("new-boot"),
                    token.owner_epoch,
                )
                .await
                .unwrap();
            sqlx::query("UPDATE sessions SET status = 'running', state = 'execute' WHERE id = ?1")
                .bind(session.as_str())
                .execute(db.pool())
                .await
                .unwrap();
            let turn = TurnRepository::new(&db)
                .start(&session, "chat", None, leveler_core::now())
                .await
                .unwrap();
            (next, turn)
        };
        let (_recovery, (next, turn)) = tokio::join!(recover, take_over);
        assert_eq!(
            SessionRepository::new(&db)
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .status,
            SessionStatus::Running
        );
        let latest = TurnRepository::new(&db)
            .list(&session)
            .await
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(latest.id, turn.id);
        assert_eq!(latest.status, "running");
        db.release(&next).await.unwrap();
    }

    #[tokio::test]
    async fn old_owner_recovery_cannot_interrupt_a_new_owner_session() {
        let (db, session, token, _) = db_with_owned_goal().await;
        let turn = TurnRepository::new(&db)
            .start(&session, "chat", None, leveler_core::now())
            .await
            .unwrap();
        let new = db
            .acquire(
                &token.task_id,
                &RuntimeId::new("replacement"),
                &leveler_core::BootId::new("replacement-boot"),
                token.owner_epoch,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE sessions SET status = 'running' WHERE id = ?1")
            .bind(session.as_str())
            .execute(db.pool())
            .await
            .unwrap();
        assert!(
            TerminalRepository::new(&db)
                .finish_turn_owned(
                    &token,
                    &session,
                    &TurnId::new(turn.id),
                    "turn_finished",
                    "{}",
                    TurnOutcome::Interrupted,
                    leveler_core::now()
                )
                .await
                .is_err()
        );
        assert_eq!(
            SessionRepository::new(&db)
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .status,
            SessionStatus::Running
        );
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
        db.release(&new).await.unwrap();
    }

    /// A closed window ends the session's Goal route EVEN WHEN THE GOAL STILL
    /// OWES WORK.
    ///
    /// The two facts are independent: the goal owns the user's request, the
    /// route owns the next ordinary message. A blocked window hands the
    /// conversation back while the work stays owed and resumable, so the axis
    /// must return to Chat without settling the goal.
    #[tokio::test]
    async fn a_route_may_end_while_its_goal_still_owes_work() {
        let (db, session, token, goal) = db_with_owned_goal().await;
        let update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 1,
            settle: false,
            ends_session_goal: true,
        };

        TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"blocked"}}"#,
                TaskOutcome::Blocked,
                SessionStatus::Blocked,
                AgentState::Execute,
                Some(&update),
                leveler_core::now(),
            )
            .await
            .unwrap();

        assert_eq!(
            SessionRepository::new(&db)
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .collaboration,
            "chat",
            "the closed window no longer claims the next message"
        );
        let owed = GoalStore::get(&db, &goal).await.unwrap().unwrap();
        assert_eq!(
            owed.state,
            GoalState::Running,
            "the work is still owed and resumable"
        );
        assert_eq!(owed.windows_run, 1, "the window is counted");
    }

    /// A goal terminal nothing can continue also ends the session's Goal route:
    /// the next ordinary message must be an ordinary message, not a new Goal.
    #[tokio::test]
    async fn a_final_goal_terminal_ends_the_session_goal_route() {
        let (db, session, token, goal) = db_with_owned_goal().await;
        assert_eq!(
            SessionRepository::new(&db)
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .collaboration,
            "goal",
            "the fixture starts as a Goal session"
        );
        let update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 1,
            settle: true,
            ends_session_goal: true,
        };
        TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&update),
                leveler_core::now(),
            )
            .await
            .unwrap();

        assert_eq!(
            SessionRepository::new(&db)
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .collaboration,
            "chat",
            "an ended goal must not leave the Goal route behind"
        );
    }

    /// A declaration the user made while the goal was ending is newer intent and
    /// outranks the ended goal: the route and its objective both survive.
    #[tokio::test]
    async fn a_pending_declaration_survives_an_ending_goal_terminal() {
        let (db, session, token, goal) = db_with_owned_goal().await;
        SessionRepository::new(&db)
            .set_pending_goal_if_absent(&session, "next objective", leveler_core::now())
            .await
            .unwrap();
        let update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 1,
            settle: true,
            ends_session_goal: true,
        };
        TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&update),
                leveler_core::now(),
            )
            .await
            .unwrap();

        let repo = SessionRepository::new(&db);
        assert_eq!(
            repo.get(&session).await.unwrap().unwrap().collaboration,
            "goal",
            "a newer `/goal <task>` declaration keeps the session in Goal mode"
        );
        assert_eq!(
            repo.pending_goal(&session).await.unwrap().as_deref(),
            Some("next objective")
        );
    }

    #[tokio::test]
    async fn owned_task_terminal_commits_goal_projection_atomically() {
        let (db, session, token, goal) = db_with_owned_goal().await;
        let update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 3,
            settle: true,
            ends_session_goal: false,
        };

        TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&update),
                leveler_core::now(),
            )
            .await
            .unwrap();

        EventRepository::new(&db)
            .append(
                &session,
                None,
                "audit_note",
                r#"{"type":"audit_note","detail":"after terminal"}"#,
                leveler_core::now(),
            )
            .await
            .unwrap();

        TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&update),
                leveler_core::now(),
            )
            .await
            .unwrap();

        let projection_conflict = TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Failed,
                AgentState::Failed,
                Some(&update),
                leveler_core::now(),
            )
            .await;
        assert!(
            projection_conflict.is_err(),
            "the same event body with a different lifecycle projection must conflict"
        );

        let different_goal_update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 4,
            settle: true,
            ends_session_goal: false,
        };
        let goal_conflict = TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&different_goal_update),
                leveler_core::now(),
            )
            .await;
        assert!(
            goal_conflict.is_err(),
            "the same event body with a different goal projection must conflict"
        );

        let conflict = TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"failed"}}"#,
                TaskOutcome::Failed,
                SessionStatus::Failed,
                AgentState::Failed,
                Some(&update),
                leveler_core::now(),
            )
            .await;
        assert!(
            conflict.is_err(),
            "one ownership epoch has one terminal truth"
        );

        let stored = db.get(&goal).await.unwrap().unwrap();
        assert_eq!(stored.windows_run, 3);
        assert_eq!(stored.state, GoalState::Settled);
        assert!(stored.settled_at.is_some());
        let events = EventRepository::new(&db).load(&session).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.event_type == "task_finished")
                .count(),
            1
        );
        assert_eq!(events.len(), 2, "the intervening audit row remains intact");
        assert_eq!(
            SessionStore::execution(&db, &session)
                .await
                .unwrap()
                .unwrap()
                .3,
            Some(TaskOutcome::Completed)
        );
    }

    #[tokio::test]
    async fn owned_task_terminal_can_record_a_window_without_settling_the_goal() {
        let (db, session, token, goal) = db_with_owned_goal().await;
        let update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 2,
            settle: false,
            ends_session_goal: false,
        };

        TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"budget_limited"}}"#,
                TaskOutcome::BudgetLimited,
                SessionStatus::Incomplete,
                AgentState::Execute,
                Some(&update),
                leveler_core::now(),
            )
            .await
            .unwrap();

        let stored = db.get(&goal).await.unwrap().unwrap();
        assert_eq!(stored.windows_run, 2);
        assert_eq!(stored.state, GoalState::Running);
        assert_eq!(stored.settled_at, None);
    }

    #[tokio::test]
    async fn goal_from_another_task_rolls_back_task_terminal() {
        let (db, session, token, _) = db_with_owned_goal().await;
        let other_record = SessionRecord::new("/repo", "other", "mock/m", leveler_core::now());
        SessionRepository::new(&db)
            .create(&other_record)
            .await
            .unwrap();
        let other_session = SessionId::new(other_record.id);
        let other_task = db
            .ensure_for_session(&other_session, leveler_core::now())
            .await
            .unwrap();
        let other_token = db
            .acquire(
                &other_task,
                &RuntimeId::new("other-runtime"),
                &leveler_core::BootId::new("test-boot"),
                OwnerEpoch::UNOWNED,
            )
            .await
            .unwrap();
        let other_goal = db
            .open(&other_token, "other goal", leveler_core::now())
            .await
            .unwrap();
        let update = GoalTerminalUpdate {
            goal_id: other_goal.clone(),
            windows_delta: 1,
            settle: true,
            ends_session_goal: false,
        };

        let result = TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&update),
                leveler_core::now(),
            )
            .await;

        assert!(result.is_err());
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            SessionStore::execution(&db, &session)
                .await
                .unwrap()
                .unwrap()
                .3,
            None
        );
        let stored = db.get(&other_goal).await.unwrap().unwrap();
        assert_eq!(stored.windows_run, 0);
        assert_eq!(stored.state, GoalState::Running);
    }

    #[tokio::test]
    async fn goal_projection_failure_rolls_back_task_terminal() {
        let (db, session, token, goal) = db_with_owned_goal().await;
        sqlx::query(
            "CREATE TRIGGER reject_goal_terminal BEFORE UPDATE OF windows_run ON goals \
             BEGIN SELECT RAISE(ABORT, 'goal projection failed'); END",
        )
        .execute(db.pool())
        .await
        .unwrap();
        let update = GoalTerminalUpdate {
            goal_id: goal.clone(),
            windows_delta: 1,
            settle: true,
            ends_session_goal: false,
        };

        let result = TerminalRepository::new(&db)
            .finish_task_owned(
                &token,
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"completed"}}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                Some(&update),
                leveler_core::now(),
            )
            .await;

        assert!(result.is_err());
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            SessionStore::execution(&db, &session)
                .await
                .unwrap()
                .unwrap()
                .3,
            None
        );
        let stored = db.get(&goal).await.unwrap().unwrap();
        assert_eq!(stored.windows_run, 0);
        assert_eq!(stored.state, GoalState::Running);
        assert_eq!(stored.settled_at, None);
    }

    #[tokio::test]
    async fn task_projection_failure_rolls_back_terminal_event() {
        let (db, session, _) = db_with_turn().await;
        sqlx::query(
            "CREATE TRIGGER reject_session_terminal BEFORE UPDATE OF outcome ON sessions \
             BEGIN SELECT RAISE(ABORT, 'projection failed'); END",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let result = TerminalRepository::new(&db)
            .finish_task(
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"failed","reason":null}}"#,
                TaskOutcome::Failed,
                SessionStatus::Failed,
                AgentState::Failed,
                leveler_core::now(),
            )
            .await;
        assert!(result.is_err());
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty(),
            "the event insert must roll back with the projection update"
        );
    }

    #[tokio::test]
    async fn turn_projection_failure_rolls_back_terminal_event() {
        let (db, session, turn) = db_with_turn().await;
        sqlx::query(
            "CREATE TRIGGER reject_turn_terminal BEFORE UPDATE OF status ON turns \
             BEGIN SELECT RAISE(ABORT, 'projection failed'); END",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let result = TerminalRepository::new(&db)
            .finish_turn(
                &session,
                &turn,
                "turn_finished",
                r#"{"type":"turn_finished","payload":{"turn_id":"t","outcome":"failed","stop_reason":"x","rounds":0,"modified_files":[]}}"#,
                TurnOutcome::Failed,
                leveler_core::now(),
            )
            .await;
        assert!(result.is_err());
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty(),
            "the event insert must roll back with the projection update"
        );
    }

    #[tokio::test]
    async fn sqlite_busy_does_not_create_a_partial_terminal_fact() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-sqlite-busy-{}-{}",
            std::process::id(),
            leveler_core::new_uuid_string()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        let db = Database::connect(&path).await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        // Keep the test fast while still exercising the real SQLite lock path.
        sqlx::query("PRAGMA busy_timeout = 10")
            .execute(db.pool())
            .await
            .unwrap();

        let blocker = Database::connect(&path).await.unwrap();
        let mut lock = blocker.pool().acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *lock)
            .await
            .unwrap();

        let result = TerminalRepository::new(&db)
            .finish_task(
                &session,
                "task_finished",
                r#"{"type":"task_finished","payload":{"outcome":"failed","reason":null}}"#,
                TaskOutcome::Failed,
                SessionStatus::Failed,
                AgentState::Failed,
                leveler_core::now(),
            )
            .await;
        assert!(result.is_err(), "a locked writer must fail explicitly");
        sqlx::query("ROLLBACK").execute(&mut *lock).await.unwrap();

        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            SessionRepository::new(&db)
                .execution(&session)
                .await
                .unwrap()
                .unwrap()
                .3,
            None
        );
        drop(lock);
        drop(blocker);
        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn sqlite_full_does_not_create_a_partial_terminal_fact() {
        let (db, session, _) = db_with_turn().await;
        let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
            .fetch_one(db.pool())
            .await
            .unwrap();
        sqlx::query(&format!("PRAGMA max_page_count = {pages}"))
            .execute(db.pool())
            .await
            .unwrap();
        let oversized_payload = "x".repeat(1024 * 1024);

        let result = TerminalRepository::new(&db)
            .finish_task(
                &session,
                "task_finished",
                &oversized_payload,
                TaskOutcome::Failed,
                SessionStatus::Failed,
                AgentState::Failed,
                leveler_core::now(),
            )
            .await;
        assert!(result.is_err(), "SQLite full must fail explicitly");
        assert!(
            EventRepository::new(&db)
                .load(&session)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            SessionRepository::new(&db)
                .execution(&session)
                .await
                .unwrap()
                .unwrap()
                .3,
            None
        );
    }

    #[tokio::test]
    async fn terminal_event_redacts_json_secrets() {
        let (db, session, _) = db_with_turn().await;
        let event = TerminalRepository::new(&db)
            .finish_task(
                &session,
                "task_finished",
                r#"{"api_key":"terminal-secret-value"}"#,
                TaskOutcome::Completed,
                SessionStatus::Completed,
                AgentState::Complete,
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert!(
            !event.payload.contains("terminal-secret-value"),
            "{event:?}"
        );
        assert!(event.payload.contains("[REDACTED]"), "{event:?}");
    }
}
