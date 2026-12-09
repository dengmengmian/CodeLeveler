//! Durable journal for accepted-but-not-yet-delivered user input.
//!
//! The transcript is only written when the model actually receives a message.
//! A steer, however, is acknowledged before the next round can consume it, so
//! the acknowledgement needs its own durable record. This repository owns that
//! record and its state machine:
//!
//! `pending` --(transcript append, same transaction)--> `consumed`
//! `pending` --(explicit cancel)--> `cancelled`
//! `pending` --(turn stopped, input carried forward)--> `promoted`
//! `promoted` --(next turn claims and appends it)--> `consumed`
//!
//! A row is never deleted. A terminal row is the audit trail of what happened
//! to text the user typed. `promoted` is not terminal: it records that the
//! turn the input was accepted into ended before the model saw it, and the
//! input now belongs to the session's next turn. Its admission window stays
//! in `origin_turn_id`; `turn_id` is the delivery binding and may be cleared
//! or rebound as turns come and go.

use leveler_core::{SessionId, Timestamp, TurnId};

use crate::database::{Database, StorageError};

/// Where one accepted input is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionInputState {
    /// Accepted and durable; no model has seen it yet.
    Pending,
    /// Its transcript row was written in the same transaction.
    Consumed,
    /// Settled without delivery. Never resurrected.
    Cancelled,
    /// The turn this input belonged to stopped before delivery. The input is
    /// durably reserved for the session's next turn; it is still user text,
    /// not a terminal settlement.
    Promoted,
}

/// One compare-and-set operation on a still-pending instruction.
#[derive(Clone, Copy)]
pub enum SessionInputMutation<'a> {
    /// Reserve the instruction for one editor until the given deadline.
    BeginEdit {
        /// Opaque capability held by the editor.
        lease_id: &'a str,
        /// Unix milliseconds at which this reservation expires.
        expires_ms: i64,
    },
    /// Replace the content under the active lease and release it.
    SaveEdit {
        /// The active edit capability.
        lease_id: &'a str,
        /// The new user-authored instruction.
        content: &'a str,
    },
    /// Release the active lease without changing the content.
    CancelEdit {
        /// The active edit capability.
        lease_id: &'a str,
    },
    /// Settle the instruction without delivery.
    Withdraw,
    /// Request early delivery while preserving FIFO order.
    Prioritize,
}

impl SessionInputState {
    /// Stable database spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Consumed => "consumed",
            Self::Cancelled => "cancelled",
            Self::Promoted => "promoted",
        }
    }

    fn parse(value: &str) -> Result<Self, StorageError> {
        match value {
            "pending" => Ok(Self::Pending),
            "consumed" => Ok(Self::Consumed),
            "cancelled" => Ok(Self::Cancelled),
            "promoted" => Ok(Self::Promoted),
            other => Err(StorageError::InvalidData(format!(
                "unknown session input state {other:?}"
            ))),
        }
    }
}

/// One accepted user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInputRecord {
    /// Stable identity chosen by the admitting client (or the runtime when a
    /// legacy client omits one).
    pub id: String,
    /// Session the input belongs to.
    pub session_id: SessionId,
    /// Turn the input was admitted against, when known.
    pub turn_id: Option<TurnId>,
    /// Immutable window at admission. Older consumed inputs may not have one.
    pub origin_turn_id: Option<TurnId>,
    /// The user's text, redacted before write.
    pub content: String,
    /// Attachment refs that belong to this input, as the client's JSON array.
    /// Opaque to storage: the bytes live in the media store and the app layer
    /// owns their schema.
    pub attachments: String,
    /// Current lifecycle state.
    pub state: SessionInputState,
    /// Cancellation reason; empty for other states.
    pub reason: String,
    /// Transcript ordinal once consumed.
    pub ordinal: Option<u64>,
    /// RFC 3339 admission time.
    pub created_at: String,
    /// RFC 3339 time the row reached a terminal state.
    pub settled_at: Option<String>,
    /// Version of the pending state, including state-only operations.
    pub revision: i64,
    /// Deadline of the current edit reservation in Unix milliseconds.
    pub edit_expires_ms: Option<i64>,
    /// Whether the user requested acceleration.
    pub priority: bool,
}

impl SessionInputRecord {
    /// An active lease reserves the pending instruction until its deadline.
    pub fn editing_at(&self, at: Timestamp) -> bool {
        self.edit_expires_ms
            .is_some_and(|deadline| deadline > at.timestamp_millis())
    }
}

/// The delivered half of the input journal, as a persistence port.
///
/// The transcript can be rewritten by compaction; the journal never is. User
/// authority that must survive a fold therefore reads the text from here,
/// restricted to rows that actually reached a model (`consumed`). A pending,
/// promoted or cancelled row is not user text the model ever saw.
#[async_trait::async_trait]
pub trait SessionInputStore: Send + Sync {
    /// Delivered input text admitted or consumed by one of `turn_ids`, oldest
    /// first. A row qualifies through either binding: the turn it was admitted
    /// against (a stopped turn that carried it forward) or the turn that
    /// consumed it.
    async fn delivered_inputs_for_turns(
        &self,
        session_id: &SessionId,
        turn_ids: &[TurnId],
    ) -> Result<Vec<String>, StorageError>;
}

#[async_trait::async_trait]
impl SessionInputStore for Database {
    async fn delivered_inputs_for_turns(
        &self,
        session_id: &SessionId,
        turn_ids: &[TurnId],
    ) -> Result<Vec<String>, StorageError> {
        if turn_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = SessionInputRepository::new(self).all(session_id).await?;
        Ok(rows
            .into_iter()
            .filter(|row| row.state == SessionInputState::Consumed)
            .filter(|row| {
                let bound_to = |turn: &Option<TurnId>| {
                    turn.as_ref()
                        .is_some_and(|turn| turn_ids.iter().any(|id| id == turn))
                };
                bound_to(&row.turn_id) || bound_to(&row.origin_turn_id)
            })
            .map(|row| row.content)
            .collect())
    }
}

/// Read/write access to the `session_inputs` table.
pub struct SessionInputRepository<'a> {
    db: &'a Database,
}

const COLUMNS: &str = "id, session_id, turn_id, origin_turn_id, content, attachments, state, \
                       reason, ordinal, created_at, settled_at, revision, edit_expires_ms, \
                       priority";

fn decode(row: &sqlx::sqlite::SqliteRow) -> Result<SessionInputRecord, StorageError> {
    use sqlx::Row;
    let id: String = row.try_get("id")?;
    let session_id: String = row.try_get("session_id")?;
    let turn_id: Option<String> = row.try_get("turn_id")?;
    let origin_turn_id: Option<String> = row.try_get("origin_turn_id")?;
    let content: String = row.try_get("content")?;
    let attachments: String = row.try_get("attachments")?;
    let state: String = row.try_get("state")?;
    let reason: String = row.try_get("reason")?;
    let ordinal: Option<i64> = row.try_get("ordinal")?;
    let created_at: String = row.try_get("created_at")?;
    let settled_at: Option<String> = row.try_get("settled_at")?;
    Ok(SessionInputRecord {
        id,
        session_id: SessionId::new(session_id),
        turn_id: turn_id.map(TurnId::new),
        origin_turn_id: origin_turn_id.map(TurnId::new),
        content,
        attachments,
        state: SessionInputState::parse(&state)?,
        reason,
        ordinal: ordinal.map(|value| value as u64),
        created_at,
        settled_at,
        revision: row.try_get("revision")?,
        edit_expires_ms: row.try_get("edit_expires_ms")?,
        priority: row.try_get("priority")?,
    })
}

impl<'a> SessionInputRepository<'a> {
    /// Borrow `db` for the lifetime of this repository handle.
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Record an accepted input. Idempotent by `id`: a client retrying an
    /// unacknowledged submission cannot create a second row.
    pub async fn admit(
        &self,
        id: &str,
        session_id: &SessionId,
        turn_id: Option<&TurnId>,
        content: &str,
        now: Timestamp,
    ) -> Result<SessionInputRecord, StorageError> {
        self.admit_with_attachments(id, session_id, turn_id, content, "[]", now)
            .await
            .map(|(record, _)| record)
    }

    /// Record an accepted input together with the attachment refs that belong
    /// to it. `attachments` is the client-form JSON array; storage does not
    /// interpret it.
    ///
    /// Returns whether this call inserted the row. `false` means the id was
    /// already admitted (a retry): the returned record is the first
    /// admission's, and the caller's freshly computed content was not stored.
    pub async fn admit_with_attachments(
        &self,
        id: &str,
        session_id: &SessionId,
        turn_id: Option<&TurnId>,
        content: &str,
        attachments: &str,
        now: Timestamp,
    ) -> Result<(SessionInputRecord, bool), StorageError> {
        // One value-position sanitizer owns user input. The legacy whole-line
        // scrubber rewrote source identifiers (let password = config.password;)
        // before the model ever saw the request.
        let (content, found) = leveler_core::sanitize_model_visible(content);
        if !found.is_empty() {
            leveler_core::register_session_secrets(session_id.as_str(), &found);
        }
        let inserted = sqlx::query(
            "INSERT INTO session_inputs \
             (id, session_id, turn_id, origin_turn_id, content, attachments, state, reason, \
              ordinal, created_at) \
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, 'pending', '', NULL, ?6) \
             ON CONFLICT(id) DO NOTHING",
        )
        .bind(id)
        .bind(session_id.as_str())
        .bind(turn_id.map(TurnId::as_str))
        .bind(&content)
        .bind(attachments)
        .bind(now.to_rfc3339())
        .execute(self.db.pool())
        .await?
        .rows_affected()
            == 1;
        let row = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_inputs WHERE id = ?1"
        ))
        .bind(id)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or_else(|| StorageError::InvalidData("admitted input disappeared".into()))?;
        let record = decode(&row)?;
        if &record.session_id != session_id {
            return Err(StorageError::InvalidData(format!(
                "input id {id:?} belongs to another session"
            )));
        }
        Ok((record, inserted))
    }

    /// One input by identity, whatever its state.
    pub async fn load(
        &self,
        session_id: &SessionId,
        id: &str,
    ) -> Result<Option<SessionInputRecord>, StorageError> {
        let row = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_inputs WHERE session_id = ?1 AND id = ?2"
        ))
        .bind(session_id.as_str())
        .bind(id)
        .fetch_optional(self.db.pool())
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// Mutate the matching pending revision. A lost lease, stale revision or
    /// already settled row returns `None` without changing durable state.
    pub async fn mutate(
        &self,
        session_id: &SessionId,
        id: &str,
        revision: i64,
        action: SessionInputMutation<'_>,
        now: Timestamp,
    ) -> Result<Option<SessionInputRecord>, StorageError> {
        let millis = now.timestamp_millis();
        let mut query = sqlx::QueryBuilder::new("UPDATE session_inputs SET ");
        let mut secrets = Vec::new();
        if !matches!(action, SessionInputMutation::Prioritize) {
            query.push("revision = revision + 1, ");
        }
        match action {
            SessionInputMutation::BeginEdit {
                lease_id,
                expires_ms,
            } => {
                query
                    .push("edit_id = ")
                    .push_bind(lease_id)
                    .push(", edit_expires_ms = ")
                    .push_bind(expires_ms);
            }
            SessionInputMutation::SaveEdit { content, .. } => {
                let (text, found) = leveler_core::sanitize_model_visible(content);
                secrets = found;
                query
                    .push("content = ")
                    .push_bind(text)
                    .push(", edit_id = NULL, edit_expires_ms = NULL");
            }
            SessionInputMutation::CancelEdit { .. } => {
                query.push("edit_id = NULL, edit_expires_ms = NULL");
            }
            SessionInputMutation::Withdraw => {
                query.push("state = 'cancelled', reason = 'withdrawn', edit_id = NULL, edit_expires_ms = NULL, settled_at = ")
                    .push_bind(now.to_rfc3339());
            }
            SessionInputMutation::Prioritize => {
                query.push("priority = 1");
            }
        }
        query
            .push(" WHERE session_id = ")
            .push_bind(session_id.as_str())
            .push(" AND id = ")
            .push_bind(id)
            .push(" AND revision = ")
            .push_bind(revision);
        match action {
            // Withdraw is the user deleting their own text. A carried-forward
            // input is still theirs and may be withdrawn before the next turn
            // claims it.
            SessionInputMutation::Withdraw => {
                query.push(" AND state IN ('pending', 'promoted')");
            }
            _ => {
                query.push(" AND state = 'pending'");
            }
        }
        match action {
            SessionInputMutation::BeginEdit { .. } | SessionInputMutation::Withdraw => {
                query
                    .push(" AND (edit_expires_ms IS NULL OR edit_expires_ms <= ")
                    .push_bind(millis)
                    .push(")");
            }
            SessionInputMutation::SaveEdit { lease_id, .. }
            | SessionInputMutation::CancelEdit { lease_id } => {
                query
                    .push(" AND edit_id = ")
                    .push_bind(lease_id)
                    .push(" AND edit_expires_ms > ")
                    .push_bind(millis);
            }
            SessionInputMutation::Prioritize => {
                query.push(" AND priority = 0");
            }
        }
        query.push(" RETURNING ").push(COLUMNS);
        let row = query.build().fetch_optional(self.db.pool()).await?;
        if row.is_some() && !secrets.is_empty() {
            leveler_core::register_session_secrets(session_id.as_str(), &secrets);
        }
        row.as_ref().map(decode).transpose()
    }

    /// Request acceleration for a set of scoped pending inputs atomically.
    pub async fn prioritize(
        &self,
        session_id: &SessionId,
        ids: &[&str],
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        let ids = serde_json::to_string(ids)
            .map_err(|error| StorageError::InvalidData(error.to_string()))?;
        let rows = sqlx::query(&format!(
            "UPDATE session_inputs SET priority = 1 WHERE session_id = ?1
             AND state = 'pending' AND priority = 0 AND id IN (SELECT value FROM json_each(?2))
             RETURNING {COLUMNS}"
        ))
        .bind(session_id.as_str())
        .bind(ids)
        .fetch_all(self.db.pool())
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Settle only the inputs the caller resolved to this execution lineage.
    /// A row carried forward by an earlier stop (`promoted`) is still
    /// user-owned text with no turn left to deliver it; an explicit cancel of
    /// this lineage settles it too.
    pub async fn cancel_scoped(
        &self,
        session_id: &SessionId,
        ids: &[&str],
        reason: &str,
        now: Timestamp,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        let ids = serde_json::to_string(ids)
            .map_err(|error| StorageError::InvalidData(error.to_string()))?;
        let rows = sqlx::query(&format!(
            "UPDATE session_inputs SET state = 'cancelled', reason = ?3, settled_at = ?4,
             edit_id = NULL, edit_expires_ms = NULL WHERE session_id = ?1
             AND state IN ('pending', 'promoted') AND id IN (SELECT value FROM json_each(?2))
             RETURNING {COLUMNS}"
        ))
        .bind(session_id.as_str())
        .bind(ids)
        .bind(reason)
        .bind(now.to_rfc3339())
        .fetch_all(self.db.pool())
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Reserve accepted inputs for the session's next turn.
    ///
    /// This is the durable form of "Esc stops this turn, not the messages I
    /// already sent": the rows leave this turn's delivery eligibility but keep
    /// their identity, text and admission order. `origin_turn_id` is never
    /// rewritten; the delivery binding is cleared so no dying executor can
    /// consume them.
    pub async fn promote_scoped(
        &self,
        session_id: &SessionId,
        ids: &[&str],
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        let ids = serde_json::to_string(ids)
            .map_err(|error| StorageError::InvalidData(error.to_string()))?;
        // One transaction, not a bare autocommit statement: the crash matrix
        // needs a real point inside the reservation, where SQLite must roll
        // the whole promotion back on restart.
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(&format!(
            "UPDATE session_inputs SET state = 'promoted', turn_id = NULL,
             revision = revision + 1, edit_id = NULL, edit_expires_ms = NULL
             WHERE session_id = ?1 AND state = 'pending'
             AND id IN (SELECT value FROM json_each(?2))
             RETURNING {COLUMNS}"
        ))
        .bind(session_id.as_str())
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        let promoted: Vec<SessionInputRecord> =
            rows.iter().map(decode).collect::<Result<_, _>>()?;
        leveler_core::test_crash::point("during_promotion_transaction");
        tx.commit().await?;
        Ok(promoted)
    }

    /// Inputs carried forward by a stopped turn, oldest first.
    pub async fn promoted(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        self.rows_where(
            session_id,
            "SELECT {columns} FROM session_inputs \
             WHERE session_id = ?1 AND state = 'promoted' ORDER BY created_at, rowid",
        )
        .await
    }

    /// Bind every carried-forward input to the turn that is about to deliver
    /// it, and return them oldest first. Rebinding is idempotent and also
    /// reclaims rows left bound to an earlier, dead turn.
    pub async fn claim_promoted(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        // This runs at the top of every model round. An IMMEDIATE transaction
        // takes the database write lock even when it writes nothing, so the
        // overwhelmingly common "no carried-forward input" case is answered
        // by one read first. A row promoted concurrently after this read is
        // delivered on the next round (the closure check keeps one open).
        let any: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM session_inputs WHERE session_id = ?1 AND state = 'promoted' LIMIT 1",
        )
        .bind(session_id.as_str())
        .fetch_optional(self.db.pool())
        .await?;
        if any.is_none() {
            return Ok(Vec::new());
        }
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_inputs \
             WHERE session_id = ?1 AND state = 'promoted' ORDER BY created_at, rowid"
        ))
        .bind(session_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        let mut claimed = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut record = decode(row)?;
            if record.turn_id.as_ref() != Some(turn_id) {
                sqlx::query(
                    "UPDATE session_inputs SET turn_id = ?2, revision = revision + 1 \
                     WHERE session_id = ?1 AND id = ?3 AND state = 'promoted'",
                )
                .bind(session_id.as_str())
                .bind(turn_id.as_str())
                .bind(&record.id)
                .execute(&mut *tx)
                .await?;
                record.turn_id = Some(turn_id.clone());
                record.revision += 1;
            }
            claimed.push(record);
        }
        leveler_core::test_crash::point("during_promotion_claim");
        tx.commit().await?;
        Ok(claimed)
    }

    /// Explicit "cancel everything still awaiting delivery": every pending or
    /// carried-forward input of the session, whether or not a turn is live.
    pub async fn cancel_awaiting(
        &self,
        session_id: &SessionId,
        reason: &str,
        now: Timestamp,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        let rows = sqlx::query(&format!(
            "UPDATE session_inputs SET state = 'cancelled', reason = ?2, settled_at = ?3,
             edit_id = NULL, edit_expires_ms = NULL WHERE session_id = ?1
             AND state IN ('pending', 'promoted') RETURNING {COLUMNS}"
        ))
        .bind(session_id.as_str())
        .bind(reason)
        .bind(now.to_rfc3339())
        .fetch_all(self.db.pool())
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Inputs still awaiting delivery, oldest first.
    pub async fn pending(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        self.rows_where(
            session_id,
            "SELECT {columns} FROM session_inputs \
             WHERE session_id = ?1 AND state = 'pending' ORDER BY created_at, rowid",
        )
        .await
    }

    /// Every journal-only input (pending, consumed, cancelled), oldest first.
    /// Used by snapshots to project inputs that have no transcript row.
    pub async fn all(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        self.rows_where(
            session_id,
            "SELECT {columns} FROM session_inputs \
             WHERE session_id = ?1 ORDER BY created_at, rowid",
        )
        .await
    }

    async fn rows_where(
        &self,
        session_id: &SessionId,
        query: &str,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        let rows = sqlx::query(&query.replace("{columns}", COLUMNS))
            .bind(session_id.as_str())
            .fetch_all(self.db.pool())
            .await?;
        rows.iter().map(decode).collect()
    }

    /// Settle one awaiting input as cancelled. Returns `None` when it was
    /// already consumed or cancelled: a late cancel must not rewrite history.
    pub async fn cancel(
        &self,
        session_id: &SessionId,
        id: &str,
        reason: &str,
        now: Timestamp,
    ) -> Result<Option<SessionInputRecord>, StorageError> {
        let changed = sqlx::query(
            "UPDATE session_inputs SET state = 'cancelled', reason = ?3, settled_at = ?4 \
             WHERE session_id = ?1 AND id = ?2 AND state IN ('pending', 'promoted')",
        )
        .bind(session_id.as_str())
        .bind(id)
        .bind(reason)
        .bind(now.to_rfc3339())
        .execute(self.db.pool())
        .await?
        .rows_affected();
        if changed == 0 {
            return Ok(None);
        }
        self.load(session_id, id).await
    }

    /// Settle every pending input of a session as cancelled. Returns the
    /// settled rows in admission order so the caller can publish each state.
    pub async fn cancel_pending(
        &self,
        session_id: &SessionId,
        reason: &str,
        now: Timestamp,
    ) -> Result<Vec<SessionInputRecord>, StorageError> {
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_inputs \
             WHERE session_id = ?1 AND state = 'pending' ORDER BY created_at, rowid"
        ))
        .bind(session_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        let mut settled = Vec::with_capacity(rows.len());
        for row in &rows {
            let record = decode(row)?;
            sqlx::query(
                "UPDATE session_inputs SET state = 'cancelled', reason = ?2, settled_at = ?3 \
                 WHERE session_id = ?1 AND id = ?4 AND state = 'pending'",
            )
            .bind(session_id.as_str())
            .bind(reason)
            .bind(now.to_rfc3339())
            .bind(&record.id)
            .execute(&mut *tx)
            .await?;
            settled.push(SessionInputRecord {
                state: SessionInputState::Cancelled,
                reason: reason.to_string(),
                settled_at: Some(now.to_rfc3339()),
                ..record
            });
        }
        tx.commit().await?;
        Ok(settled)
    }

    /// Bind a still-pending input to the turn that will deliver it.
    pub async fn bind_turn(
        &self,
        session_id: &SessionId,
        id: &str,
        turn_id: &TurnId,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE session_inputs SET turn_id = ?3 \
             WHERE session_id = ?1 AND id = ?2 AND state = 'pending'",
        )
        .bind(session_id.as_str())
        .bind(id)
        .bind(turn_id.as_str())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    /// Mark a pending input consumed after a turn's write-ahead record proves
    /// its message is the turn's initiating message. Used only by resume
    /// reconciliation for a crash between that record and the transcript
    /// projection; the normal steer path consumes atomically with the append.
    pub async fn mark_consumed(
        &self,
        session_id: &SessionId,
        id: &str,
        ordinal: Option<u64>,
        now: Timestamp,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE session_inputs SET state = 'consumed', ordinal = ?3, settled_at = ?4 \
             WHERE session_id = ?1 AND id = ?2 AND state = 'pending'",
        )
        .bind(session_id.as_str())
        .bind(id)
        .bind(ordinal.map(|value| value as i64))
        .bind(now.to_rfc3339())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_repo::{SessionRecord, SessionRepository};

    async fn session(db: &Database) -> SessionId {
        let record = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(db).create(&record).await.unwrap();
        SessionId::new(record.id)
    }

    /// The ACK boundary is this row: a process death after it must leave the
    /// input recoverable, and a retry must not create a second identity.
    #[tokio::test]
    async fn admission_is_durable_and_idempotent() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);

        let first = repo
            .admit(
                "input-1",
                &session_id,
                None,
                "还有管理员管理也没有",
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert_eq!(first.state, SessionInputState::Pending);
        assert_eq!(first.content, "还有管理员管理也没有");

        let retry = repo
            .admit(
                "input-1",
                &session_id,
                None,
                "还有管理员管理也没有",
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert_eq!(retry, first, "a retry with the same id is one input");

        let pending = repo.pending(&session_id).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "input-1");
    }

    /// A picture accepted with a steer is part of that input's identity: it
    /// survives text edits and Esc's carried-forward promotion, and an older
    /// `admit` call still writes the empty list keep legacy rows readable.
    #[tokio::test]
    async fn attached_images_travel_with_the_input_row() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        let refs = r#"[{"id":"att-1","kind":"image","name":"a.png","mime_type":"image/png","size_bytes":3,"sha256":"abc","width":1,"height":1}]"#;
        let first_turn = TurnId::new("turn-1");
        let (admitted, inserted) = repo
            .admit_with_attachments(
                "with-image",
                &session_id,
                Some(&first_turn),
                "看这张图",
                refs,
                now,
            )
            .await
            .unwrap();
        assert!(inserted);
        assert_eq!(admitted.attachments, refs);
        // A same-id retry reports that its content was not stored; the first
        // admission's row stays authoritative.
        let (retried, inserted) = repo
            .admit_with_attachments(
                "with-image",
                &session_id,
                Some(&first_turn),
                "不同内容",
                refs,
                now,
            )
            .await
            .unwrap();
        assert!(!inserted);
        assert_eq!(retried.content, "看这张图");

        let promoted = repo
            .promote_scoped(&session_id, &["with-image"])
            .await
            .unwrap();
        assert_eq!(promoted[0].attachments, refs);
        assert_eq!(
            repo.load(&session_id, "with-image")
                .await
                .unwrap()
                .unwrap()
                .attachments,
            refs
        );

        let legacy = repo
            .admit("text-only", &session_id, None, "只有文字", now)
            .await
            .unwrap();
        assert_eq!(legacy.attachments, "[]");
    }

    #[tokio::test]
    async fn promotion_reserves_pending_input_for_the_next_turn() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        let first_turn = TurnId::new("turn-1");
        repo.admit("a", &session_id, Some(&first_turn), "first", now)
            .await
            .unwrap();
        repo.admit("b", &session_id, None, "second", now)
            .await
            .unwrap();

        let escalated = repo.promote_scoped(&session_id, &["a", "b"]).await.unwrap();
        assert_eq!(
            escalated.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(
            escalated
                .iter()
                .all(|r| r.state == SessionInputState::Promoted)
        );
        assert!(
            escalated.iter().all(|r| r.turn_id.is_none()),
            "the stopped turn's delivery binding is cleared"
        );
        assert_eq!(
            escalated[0]
                .origin_turn_id
                .as_ref()
                .map(leveler_core::TurnId::as_str),
            Some("turn-1"),
            "admission lineage is immutable audit, not a delivery slot"
        );
        assert!(repo.pending(&session_id).await.unwrap().is_empty());
        assert_eq!(
            repo.promoted(&session_id)
                .await
                .unwrap()
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"],
            "the next turn gets the user's own admission order"
        );

        let second_turn = TurnId::new("turn-2");
        let claimed = repo
            .claim_promoted(&session_id, &second_turn)
            .await
            .unwrap();
        assert_eq!(
            claimed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(
            claimed
                .iter()
                .all(|r| { r.turn_id.as_ref().is_some_and(|turn| turn == &second_turn) })
        );
        // Claiming is idempotent for the same turn and does not bump the
        // revision a second time.
        let again = repo
            .claim_promoted(&session_id, &second_turn)
            .await
            .unwrap();
        assert_eq!(
            again.iter().map(|r| r.revision).collect::<Vec<_>>(),
            claimed.iter().map(|r| r.revision).collect::<Vec<_>>()
        );

        // The user may still delete their own carried-forward text.
        let withdrawn = repo
            .mutate(
                &session_id,
                "a",
                claimed[0].revision,
                SessionInputMutation::Withdraw,
                now,
            )
            .await
            .unwrap()
            .expect("withdraw applies to a promoted row");
        assert_eq!(withdrawn.state, SessionInputState::Cancelled);
        assert_eq!(
            repo.promoted(&session_id)
                .await
                .unwrap()
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    /// Promotion is durable in the journal itself, not in the runtime that
    /// decided it. A process restart finds the same identity, text, order and
    /// stop lineage, ready for the next turn.
    #[tokio::test]
    async fn promoted_input_survives_a_process_restart() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("promotion.db");
        let session_id = {
            let db = Database::connect(&path).await.unwrap();
            let session_id = session(&db).await;
            let repo = SessionInputRepository::new(&db);
            let now = leveler_core::now();
            let first_turn = TurnId::new("turn-before-stop");
            repo.admit("a", &session_id, Some(&first_turn), "first", now)
                .await
                .unwrap();
            repo.admit("b", &session_id, Some(&first_turn), "second", now)
                .await
                .unwrap();
            repo.promote_scoped(&session_id, &["a", "b"]).await.unwrap();
            repo.claim_promoted(&session_id, &TurnId::new("next-turn"))
                .await
                .unwrap();
            session_id
        };

        let db = Database::connect(&path).await.unwrap();
        let repo = SessionInputRepository::new(&db);
        let recovered = repo.promoted(&session_id).await.unwrap();
        assert_eq!(
            recovered
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(recovered.iter().all(|row| {
            row.state == SessionInputState::Promoted
                && row
                    .origin_turn_id
                    .as_ref()
                    .map(leveler_core::TurnId::as_str)
                    == Some("turn-before-stop")
                && row.turn_id.as_ref().map(leveler_core::TurnId::as_str) == Some("next-turn")
        }));
    }

    /// Explicit "cancel everything" reaches both states, including rows a
    /// stopped turn carried forward.
    #[tokio::test]
    async fn cancel_awaiting_settles_pending_and_promoted() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        repo.admit("a", &session_id, None, "first", now)
            .await
            .unwrap();
        repo.admit("b", &session_id, None, "second", now)
            .await
            .unwrap();
        repo.promote_scoped(&session_id, &["b"]).await.unwrap();
        let settled = repo
            .cancel_awaiting(&session_id, "task cancelled", now)
            .await
            .unwrap();
        assert_eq!(
            settled
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(
            settled
                .iter()
                .all(|row| row.state == SessionInputState::Cancelled)
        );
        assert!(repo.pending(&session_id).await.unwrap().is_empty());
        assert!(repo.promoted(&session_id).await.unwrap().is_empty());
    }

    /// A pending input belongs to the turn it was admitted for; a different
    /// turn's round cannot claim a carried-forward row until it binds it.
    #[tokio::test]
    async fn only_the_claiming_turn_consumes_a_promoted_row() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        repo.admit("a", &session_id, None, "first", now)
            .await
            .unwrap();
        repo.promote_scoped(&session_id, &["a"]).await.unwrap();
        let owner = TurnId::new("owner");
        repo.claim_promoted(&session_id, &owner).await.unwrap();

        // The storage-level consume guard is in MessageRepository, which owns
        // the transaction; here we assert the journal still says "promoted"
        // until that consume commits, so a crash leaves it recoverable.
        let row = repo.load(&session_id, "a").await.unwrap().unwrap();
        assert_eq!(row.state, SessionInputState::Promoted);
        assert_eq!(
            row.turn_id.as_ref().map(leveler_core::TurnId::as_str),
            Some("owner")
        );
    }

    /// Cancel is a terminal settlement, not a delete. A cancelled row must
    /// never be handed to a later turn.
    #[tokio::test]
    async fn cancel_settles_pending_and_never_resurrects() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        repo.admit("a", &session_id, None, "first", now)
            .await
            .unwrap();
        repo.admit("b", &session_id, None, "second", now)
            .await
            .unwrap();

        let settled = repo
            .cancel_pending(&session_id, "turn cancelled", now)
            .await
            .unwrap();
        assert_eq!(
            settled.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(
            settled
                .iter()
                .all(|r| r.state == SessionInputState::Cancelled)
        );
        assert!(repo.pending(&session_id).await.unwrap().is_empty());
        assert_eq!(
            repo.load(&session_id, "a").await.unwrap().unwrap().reason,
            "turn cancelled"
        );

        // A duplicate admission must not reset the terminal state.
        let again = repo
            .admit("a", &session_id, None, "first", now)
            .await
            .unwrap();
        assert_eq!(again.state, SessionInputState::Cancelled);
        assert!(repo.pending(&session_id).await.unwrap().is_empty());
        assert!(
            repo.cancel(&session_id, "a", "late", now)
                .await
                .unwrap()
                .is_none()
        );
    }

    /// F-01: the input journal uses the same value-position sanitizer as the
    /// model-visible tool boundary. Ordinary code survives; a real secret is
    /// hidden and registered for later prose.
    #[tokio::test]
    async fn user_input_keeps_code_and_hides_secret() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let code = "let password = config.password;\npub password: String,";
        let admitted = repo
            .admit("code", &session_id, None, code, leveler_core::now())
            .await
            .unwrap();
        assert_eq!(admitted.content, code);

        let secret = "API_PASSWORD=hunter2-abc";
        let admitted = repo
            .admit("secret", &session_id, None, secret, leveler_core::now())
            .await
            .unwrap();
        assert!(
            !admitted.content.contains("hunter2-abc"),
            "{}",
            admitted.content
        );
        assert!(admitted.content.contains("API_PASSWORD"));
        assert!(!leveler_core::SECRET_PLACEHOLDER.is_empty());
        leveler_core::clear_session_secrets(session_id.as_str());
    }

    /// A consumed input keeps the exact transcript ordinal that its message
    /// occupies, so a client can deduplicate a live row against the snapshot.
    #[tokio::test]
    async fn consumed_records_its_transcript_ordinal() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        repo.admit("input-1", &session_id, None, "do it", now)
            .await
            .unwrap();

        repo.mark_consumed(&session_id, "input-1", Some(7), now)
            .await
            .unwrap();
        let row = repo.load(&session_id, "input-1").await.unwrap().unwrap();
        assert_eq!(row.state, SessionInputState::Consumed);
        assert_eq!(row.ordinal, Some(7));
        assert!(repo.pending(&session_id).await.unwrap().is_empty());
        assert_eq!(repo.all(&session_id).await.unwrap().len(), 1);
    }

    /// An edit lease and a priority request are one row. Acceleration must not
    /// publish the reserved draft, and withdrawal must not land while the lease
    /// is still valid.
    #[tokio::test]
    async fn an_edit_lease_survives_prioritize_and_refuses_withdrawal() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        let original = "原始追加";
        let turn = TurnId::new("turn-1");
        repo.admit("edited", &session_id, Some(&turn), original, now)
            .await
            .unwrap();
        let lease = "b606db24-c8d0-486e-a1c7-be3f65b69d66";
        let reserved = repo
            .mutate(
                &session_id,
                "edited",
                0,
                SessionInputMutation::BeginEdit {
                    lease_id: lease,
                    expires_ms: now.timestamp_millis() + 60_000,
                },
                now,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(reserved.editing_at(now));

        let accelerated = repo.prioritize(&session_id, &["edited"]).await.unwrap();
        assert_eq!(accelerated.len(), 1);
        assert!(accelerated[0].priority);
        assert_eq!(accelerated[0].content, original);
        assert!(accelerated[0].editing_at(now));
        assert_eq!(accelerated[0].revision, reserved.revision);

        assert!(
            repo.mutate(
                &session_id,
                "edited",
                reserved.revision,
                SessionInputMutation::Withdraw,
                now,
            )
            .await
            .unwrap()
            .is_none()
        );
        let saved = repo
            .mutate(
                &session_id,
                "edited",
                reserved.revision,
                SessionInputMutation::SaveEdit {
                    lease_id: lease,
                    content: "保存后的追加",
                },
                now,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.content, "保存后的追加");
        assert!(saved.priority);
        assert!(!saved.editing_at(now));
        assert_eq!(
            repo.pending(&session_id).await.unwrap()[0].content,
            "保存后的追加"
        );
    }

    /// Withdrawal and acceleration serialize on the pending row. Either order
    /// leaves a cancelled instruction that a later consume cannot revive.
    #[tokio::test]
    async fn withdrawal_and_prioritize_leave_one_cancelled_row() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        repo.admit("gone", &session_id, None, "撤回这条", now)
            .await
            .unwrap();
        repo.admit("kept", &session_id, None, "留下这条", now)
            .await
            .unwrap();

        let accelerated = repo.prioritize(&session_id, &["gone"]).await.unwrap();
        assert_eq!(accelerated.len(), 1);
        let withdrawn = repo
            .mutate(&session_id, "gone", 0, SessionInputMutation::Withdraw, now)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(withdrawn.state, SessionInputState::Cancelled);
        assert!(
            repo.prioritize(&session_id, &["gone"])
                .await
                .unwrap()
                .is_empty()
        );
        repo.mark_consumed(&session_id, "gone", Some(3), now)
            .await
            .unwrap();
        let gone = repo.load(&session_id, "gone").await.unwrap().unwrap();
        assert_eq!(gone.state, SessionInputState::Cancelled);
        assert_eq!(gone.ordinal, None);

        let kept = repo.load(&session_id, "kept").await.unwrap().unwrap();
        assert_eq!(kept.state, SessionInputState::Pending);
        assert!(!kept.priority);
    }

    /// J15: two clients acting on the SAME pending row cannot both win. The
    /// database compares the revision in the UPDATE itself, so the loser sees
    /// a durable state that is exactly one of the two outcomes — never a torn
    /// row (cancelled with a saved body, or saved while the withdraw reported
    /// success).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_concurrent_begin_edit_and_withdrawal_have_one_winner() {
        for attempt in 0..40 {
            let db = Database::connect_in_memory().await.unwrap();
            let session_id = session(&db).await;
            let repo = SessionInputRepository::new(&db);
            let now = leveler_core::now();
            repo.admit("same", &session_id, None, "原文", now)
                .await
                .unwrap();
            let lease = format!("b606db24-c8d0-486e-a1c7-{attempt:012}");

            let edits = repo.mutate(
                &session_id,
                "same",
                0,
                SessionInputMutation::BeginEdit {
                    lease_id: &lease,
                    expires_ms: now.timestamp_millis() + 60_000,
                },
                now,
            );
            let withdraw = repo.mutate(&session_id, "same", 0, SessionInputMutation::Withdraw, now);
            let (edit, withdraw) = tokio::join!(edits, withdraw);
            let edit = edit.unwrap();
            let withdraw = withdraw.unwrap();
            assert!(
                edit.is_some() != withdraw.is_some(),
                "attempt {attempt}: exactly one mutation may win: {edit:?} / {withdraw:?}"
            );
            let row = repo.load(&session_id, "same").await.unwrap().unwrap();
            if withdraw.is_some() {
                assert_eq!(row.state, SessionInputState::Cancelled, "attempt {attempt}");
                assert!(row.edit_expires_ms.is_none());
                assert_eq!(row.content, "原文");
            } else {
                assert_eq!(row.state, SessionInputState::Pending, "attempt {attempt}");
                assert!(row.editing_at(now));
                assert_eq!(row.content, "原文");
            }
        }
    }

    /// J15: acceleration and withdrawal serialize on the same row. Whichever
    /// order the two land in, a cancelled instruction never becomes
    /// deliverable and a prioritized one is still exactly one row.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_concurrent_prioritize_and_withdrawal_leave_one_truthful_row() {
        for attempt in 0..40 {
            let db = Database::connect_in_memory().await.unwrap();
            let session_id = session(&db).await;
            let repo = SessionInputRepository::new(&db);
            let now = leveler_core::now();
            repo.admit("same", &session_id, None, "原文", now)
                .await
                .unwrap();
            let accelerate = repo.prioritize(&session_id, &["same"]);
            let withdraw = repo.mutate(&session_id, "same", 0, SessionInputMutation::Withdraw, now);
            let (accelerate, withdraw) = tokio::join!(accelerate, withdraw);
            accelerate.unwrap();
            withdraw.unwrap();
            let row = repo.load(&session_id, "same").await.unwrap().unwrap();
            assert_eq!(row.state, SessionInputState::Cancelled, "attempt {attempt}");
            assert_eq!(row.content, "原文");
            assert!(
                repo.prioritize(&session_id, &["same"])
                    .await
                    .unwrap()
                    .is_empty(),
                "attempt {attempt}: a cancelled row cannot be accelerated"
            );
            assert!(repo.pending(&session_id).await.unwrap().is_empty());
        }
    }

    /// J15: a save must match the active lease, and an expired lease frees the
    /// row for withdrawal. Neither operation can leave a cancelled row with a
    /// saved body, nor a live row whose lease survived an accepted save.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_concurrent_save_and_withdrawal_is_atomic_on_the_lease() {
        for attempt in 0..40 {
            let db = Database::connect_in_memory().await.unwrap();
            let session_id = session(&db).await;
            let repo = SessionInputRepository::new(&db);
            let now = leveler_core::now();
            repo.admit("same", &session_id, None, "原文", now)
                .await
                .unwrap();
            let lease = format!("726cbd12-8acb-4959-b0af-{attempt:012}");
            repo.mutate(
                &session_id,
                "same",
                0,
                SessionInputMutation::BeginEdit {
                    lease_id: &lease,
                    expires_ms: now.timestamp_millis() + 5,
                },
                now,
            )
            .await
            .unwrap()
            .expect("the lease is taken");
            tokio::time::sleep(std::time::Duration::from_millis(8)).await;
            let later = leveler_core::now();
            let save = repo.mutate(
                &session_id,
                "same",
                1,
                SessionInputMutation::SaveEdit {
                    lease_id: &lease,
                    content: "保存",
                },
                later,
            );
            let withdraw = repo.mutate(
                &session_id,
                "same",
                1,
                SessionInputMutation::Withdraw,
                later,
            );
            let (save, withdraw) = tokio::join!(save, withdraw);
            let save = save.unwrap();
            let withdraw = withdraw.unwrap();
            let row = repo.load(&session_id, "same").await.unwrap().unwrap();
            if save.is_some() {
                assert_eq!(row.state, SessionInputState::Pending, "attempt {attempt}");
                assert_eq!(row.content, "保存");
                assert!(row.edit_expires_ms.is_none());
                assert!(withdraw.is_none(), "attempt {attempt}");
            } else {
                assert_eq!(row.state, SessionInputState::Cancelled, "attempt {attempt}");
                assert_eq!(row.content, "原文");
                assert!(withdraw.is_some(), "attempt {attempt}");
            }
        }
    }

    /// A database that stopped at the original input journal still opens.
    /// Pending rows gain a zero revision and keep their admitting turn.
    #[tokio::test]
    async fn a_pre_management_pending_row_survives_the_steer_columns() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let now = leveler_core::now();
        sqlx::query("DROP TABLE session_inputs")
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0050_session_inputs.sql"))
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO session_inputs \
             (id, session_id, turn_id, content, state, reason, created_at) \
             VALUES ('old-pending', ?1, 'turn-old', '历史追加', 'pending', '', ?2), \
                    ('old-consumed', ?1, 'turn-old', '已经交付', 'consumed', '', ?2)",
        )
        .bind(session_id.as_str())
        .bind(now.to_rfc3339())
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0058_steer_management.sql"))
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../migrations/0067_session_input_attachments.sql"
        ))
        .execute(db.pool())
        .await
        .unwrap();

        let repo = SessionInputRepository::new(&db);
        let pending = repo
            .load(&session_id, "old-pending")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending.content, "历史追加");
        assert_eq!(pending.state, SessionInputState::Pending);
        assert_eq!(pending.revision, 0);
        assert!(!pending.priority);
        assert_eq!(
            pending.origin_turn_id.as_ref().map(TurnId::as_str),
            Some("turn-old")
        );
        let consumed = repo
            .load(&session_id, "old-consumed")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(consumed.state, SessionInputState::Consumed);
        assert_eq!(consumed.origin_turn_id, None);
        assert_eq!(consumed.revision, 0);
    }

    /// Only text a model actually received is delivered authority, and only
    /// from the named turns. Pending and cancelled rows are not user text the
    /// model saw; a foreign turn is not this goal's history.
    #[tokio::test]
    async fn delivered_inputs_are_scoped_to_the_named_turns_and_delivery_state() {
        let db = Database::connect_in_memory().await.unwrap();
        let session_id = session(&db).await;
        let repo = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        for (id, admitted_in) in [("delivered", "turn-1"), ("cancelled", "turn-2")] {
            repo.admit(
                id,
                &session_id,
                Some(&TurnId::new(admitted_in)),
                &format!("text {id}"),
                now,
            )
            .await
            .unwrap();
        }
        // A promoted append admitted in turn 1 and consumed by turn 2 still
        // belongs to the goal through its origin binding.
        repo.admit(
            "promoted",
            &session_id,
            Some(&TurnId::new("turn-1")),
            "carried forward",
            now,
        )
        .await
        .unwrap();
        repo.admit(
            "pending",
            &session_id,
            Some(&TurnId::new("turn-1")),
            "not delivered",
            now,
        )
        .await
        .unwrap();
        repo.mark_consumed(&session_id, "delivered", Some(1), now)
            .await
            .unwrap();
        repo.mark_consumed(&session_id, "promoted", Some(2), now)
            .await
            .unwrap();
        repo.cancel(&session_id, "cancelled", "withdrawn", now)
            .await
            .unwrap();

        let delivered = db
            .delivered_inputs_for_turns(&session_id, &[TurnId::new("turn-1")])
            .await
            .unwrap();
        assert_eq!(
            delivered,
            vec!["text delivered".to_string(), "carried forward".to_string()]
        );
        let foreign = db
            .delivered_inputs_for_turns(&session_id, &[TurnId::new("turn-9")])
            .await
            .unwrap();
        assert!(foreign.is_empty());
        let empty = db
            .delivered_inputs_for_turns(&session_id, &[])
            .await
            .unwrap();
        assert!(empty.is_empty());
    }
}
