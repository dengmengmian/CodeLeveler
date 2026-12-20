//! Atomic terminal transitions for the execution aggregate.

use crate::envelope::{EventPayload, MechanicalEvent};
use leveler_core::{SessionId, Timestamp, TurnId};
use leveler_lifecycle::{SessionStatus, StopReason, TaskOutcome, TurnOutcome};
use std::{future::Future, pin::Pin};

use crate::event_repo::EVENT_SCHEMA_VERSION;
use crate::{Database, EventRecord, StorageError, TaskTerminalCommit, TurnTerminalCommit};

// Keep these predicates in sync with the partial index in both migration catalogs.
const TASK_TERMINAL_LOOKUP: &str = "SELECT id, session_id, turn_id, sequence, type AS event_type,
    payload, created_at, schema_version FROM events
    WHERE session_id = ?1 AND type = ?2 AND json_valid(payload)
      AND json_extract(payload, '$._terminal_task_id') = ?3
      AND json_extract(payload, '$._terminal_owner_epoch') = ?4
      AND json_type(payload, '$._terminal_owner_epoch') = 'integer'
    ORDER BY sequence DESC LIMIT 1";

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
#[doc(hidden)]
pub fn turn_terminal_payload_matches(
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
/// aggregate finished, and applying any supplied domain projection. Each method
/// uses one transaction, so a crash cannot expose a partial terminal fact.
pub struct TerminalRepository<'a> {
    db: &'a Database,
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
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_task_projection(
        &self,
        session_id: &SessionId,
        event_type: &str,
        payload: &str,
        outcome: TaskOutcome,
        status: SessionStatus,
        state: &str,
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
        .bind(state)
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
            status.as_str(),
            serde_json::json!({"outcome":outcome,"status":status}),
            leveler_core::now(),
            |_| Box::pin(async { Ok(()) }),
        )
        .await
    }

    /// Commit a task and apply the domain projection inside the same writer transaction.
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub async fn commit_task(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        event_type: &str,
        payload: &str,
        outcome: TaskOutcome,
        status: SessionStatus,
        state: &str,
        event_projection: serde_json::Value,
        now: Timestamp,
        project: impl for<'tx> FnOnce(
            &'tx mut sqlx::SqliteConnection,
        ) -> Pin<
            Box<dyn Future<Output = Result<(), StorageError>> + Send + 'tx>,
        > + Send,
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
            event_projection,
        )
        .map_err(crate::OwnershipError::Storage)?;
        // The idempotency key is the durable task ownership epoch, not event
        // adjacency. Audit rows may be appended after a terminal without
        // authorizing a second terminal or charging the goal twice.
        if let Some(event) = sqlx::query_as::<_, EventRecord>(TASK_TERMINAL_LOOKUP)
            .bind(session_id.as_str())
            .bind(event_type)
            .bind(token.task_id.as_str())
            .bind(token.owner_epoch.get() as i64)
            .fetch_optional(&mut *tx)
            .await
            .map_err(StorageError::from)?
        {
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
        .bind(state)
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
        if let Err(error) = project(&mut tx).await {
            let _ = tx.rollback().await;
            return Err(error.into());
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
            true,
            |_| Box::pin(async { Ok(()) }),
        )
        .await
    }

    /// Commit a turn and apply the domain projection inside the same writer transaction.
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub async fn commit_turn(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        turn_id: &TurnId,
        event_type: &str,
        payload: &str,
        outcome: TurnOutcome,
        now: Timestamp,
        refuse_cancelled: bool,
        project: impl for<'tx> FnOnce(
            &'tx mut sqlx::SqliteConnection,
        ) -> Pin<
            Box<dyn Future<Output = Result<(), StorageError>> + Send + 'tx>,
        > + Send,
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
        if refuse_cancelled && outcome != TurnOutcome::Interrupted {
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
        if let Err(error) = project(&mut tx).await {
            let _ = tx.rollback().await;
            return Err(error.into());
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

    #[tokio::test]
    async fn terminal_lookup_seeks_the_exact_epoch_without_sorting_history() {
        let db = Database::connect_in_memory().await.unwrap();
        let query = format!("EXPLAIN QUERY PLAN {TASK_TERMINAL_LOOKUP}");
        let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(&query)
            .bind("session")
            .bind("task_finished")
            .bind("task")
            .bind(8_i64)
            .fetch_all(db.pool())
            .await
            .unwrap();
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(
            plan[0].3.contains("idx_events_terminal_epoch") && plan[0].3.matches("=?").count() >= 3,
            "{plan:?}"
        );
    }
}
