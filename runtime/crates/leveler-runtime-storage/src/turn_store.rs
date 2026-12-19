//! The `TurnStore` port: the narrow turn-persistence seam the engine depends
//! on — starting a turn and finding running turns for recovery.
//!
//! Terminal turn commits are deliberately NOT here: `finish_turn` must land
//! atomically with its canonical event and lives on [`crate::TerminalRepository`].
//! The other [`crate::TurnRepository`] methods (`list`, bulk interrupts) are
//! app/test conveniences and stay concrete.

use std::sync::Mutex;

use async_trait::async_trait;

use leveler_core::{SessionId, Timestamp, TurnId};

use crate::{Database, StorageError, TurnRecord, TurnRepository};

/// The engine-facing turn persistence contract.
#[async_trait]
pub trait TurnStore: Send + Sync {
    /// Start a new turn: assign the session's next ordinal, insert the row
    /// with status `running`, and return it.
    async fn start(
        &self,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, StorageError>;

    /// Running turns, optionally restricted to one session — the recovery
    /// query behind the reaper. Ordering is stable (per-session ordinal).
    async fn list_running(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError>;

    /// Orphan turns plus finished turns whose durable task cancellation still
    /// awaits its task terminal. Recovery must survive a crash between these
    /// two distinct lifecycle commits.
    async fn list_recovery_candidates(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError>;

    /// All turns for one session in ordinal order. Resume uses the durable
    /// turn payload to recover the exact work lineage that failed.
    async fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRecord>, StorageError>;

    /// Fenced start: like `start`, but atomically guarded on `token` being
    /// the session's task's current ownership (single guarded statement in
    /// SQLite). A stale runtime cannot open new execution turns.
    async fn start_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, crate::OwnershipError>;
}

/// The production SQLite adapter: delegates to [`TurnRepository`].
#[async_trait]
impl<T: AsRef<Database> + Send + Sync> TurnStore for T {
    async fn start(
        &self,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, StorageError> {
        TurnRepository::new(self.as_ref())
            .start(session_id, kind, payload, now)
            .await
    }

    async fn list_running(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        TurnRepository::new(self.as_ref())
            .list_running(session_id)
            .await
    }

    async fn list_recovery_candidates(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        Ok(sqlx::query_as::<_, TurnRecord>(
            "SELECT t.* FROM turns t WHERE (?1 IS NULL OR t.session_id = ?1) AND \
             (t.status = 'running' OR (t.ordinal = (SELECT MAX(ordinal) FROM turns \
             WHERE session_id = t.session_id) AND EXISTS(SELECT 1 FROM events e \
             WHERE e.session_id = t.session_id AND e.turn_id = t.id \
             AND e.type = 'task_cancel_requested' AND NOT EXISTS(SELECT 1 FROM events terminal \
             WHERE terminal.session_id = e.session_id AND terminal.type = 'task_finished' \
             AND terminal.sequence > e.sequence)))) ORDER BY t.session_id, t.ordinal",
        )
        .bind(session_id.map(SessionId::as_str))
        .fetch_all(self.as_ref().pool())
        .await?)
    }

    async fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        TurnRepository::new(self.as_ref()).list(session_id).await
    }

    async fn start_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        let db = self.as_ref();
        match insert_owned_turn(db.pool(), token, session_id, kind, payload, now).await? {
            Some(turn) => Ok(turn),
            None => Err(crate::ownership_store::sqlite_stale_error(db, token).await),
        }
    }
}

/// Insert a fenced turn through SQLite's pool or an existing product transaction.
///
/// The caller may add domain writes to the same transaction after admission.
#[doc(hidden)]
pub async fn insert_owned_turn<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    token: &leveler_core::OwnershipToken,
    session_id: &SessionId,
    kind: &str,
    payload: Option<&str>,
    now: Timestamp,
) -> Result<Option<TurnRecord>, StorageError> {
    let id = TurnId::generate().into_inner();
    let payload = payload
        .map(|p| crate::redact_json_payload_for_session("turn", p, Some(session_id.as_str())))
        .transpose()?;
    // Ordinal assignment AND ownership guard inside one INSERT.
    Ok(sqlx::query_as::<_, TurnRecord>(
        "INSERT INTO turns (id, session_id, ordinal, kind, payload, status, created_at, \
                            owner_boot_id) \
         SELECT ?1, ?2, \
                (SELECT COALESCE(MAX(ordinal), 0) + 1 FROM turns WHERE session_id = ?2), \
                ?3, ?4, 'running', ?5, ?9 \
         WHERE EXISTS (SELECT 1 FROM tasks WHERE session_id = ?2 \
                       AND id = ?6 AND owner_runtime_id = ?7 AND owner_epoch = ?8) \
         RETURNING *",
    )
    .bind(&id)
    .bind(session_id.as_str())
    .bind(kind)
    .bind(payload.as_deref())
    .bind(now.to_rfc3339())
    .bind(token.task_id.as_str())
    .bind(token.runtime_id.as_str())
    .bind(token.owner_epoch.get() as i64)
    .bind(token.boot_id.as_str())
    .fetch_optional(executor)
    .await?)
}

/// An in-memory [`TurnStore`] honoring the same contract (per-session
/// ordinals, `running` status on start, recovery filtering).
#[derive(Default)]
pub struct MemoryTurnStore {
    rows: Mutex<Vec<TurnRecord>>,
    ownership: std::sync::OnceLock<std::sync::Arc<crate::MemoryOwnershipState>>,
    events: std::sync::OnceLock<std::sync::Arc<crate::MemoryEventStore>>,
}

impl MemoryTurnStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Couple to the shared ownership authority for `start_owned`.
    pub fn with_ownership(self, state: std::sync::Arc<crate::MemoryOwnershipState>) -> Self {
        let _ = self.ownership.set(state);
        self
    }

    /// Couple to the canonical event log for durable cancellation recovery.
    pub fn with_events(self, events: std::sync::Arc<crate::MemoryEventStore>) -> Self {
        let _ = self.events.set(events);
        self
    }

    /// Couple this adapter to the durable event projection.
    #[doc(hidden)]
    pub fn connect_events(&self, events: std::sync::Arc<crate::MemoryEventStore>) {
        let _ = self.events.set(events);
    }

    /// Borrow the current rows while a composed terminal writer holds authority.
    #[doc(hidden)]
    pub fn rows_for_terminal(&self) -> std::sync::MutexGuard<'_, Vec<TurnRecord>> {
        self.rows.lock().unwrap()
    }

    /// Rewrite one owned running turn's serialized initiation payload.
    #[doc(hidden)]
    pub fn update_running_payload(
        &self,
        token: &leveler_core::OwnershipToken,
        turn_id: &TurnId,
        update: impl FnOnce(&str) -> Result<String, StorageError>,
    ) -> Result<(), crate::OwnershipError> {
        let Some(ownership) = self.ownership.get() else {
            return Err(StorageError::InvalidData(
                "memory turn store has no ownership authority configured".into(),
            )
            .into());
        };
        ownership.with_current(token, || -> Result<(), StorageError> {
            let mut rows = self.rows.lock().unwrap();
            let row = rows
                .iter_mut()
                .find(|row| row.id == turn_id.as_str() && row.status == "running")
                .ok_or_else(|| StorageError::InvalidData("active turn is missing".into()))?;
            let payload = row.payload.as_deref().ok_or_else(|| {
                StorageError::InvalidData("active turn has no initiation payload".into())
            })?;
            row.payload = Some(update(payload)?);
            Ok(())
        })??;
        Ok(())
    }

    /// Test hook: the status of one turn (the port itself has no per-turn
    /// read; the engine never needs one).
    pub fn status(&self, id: &TurnId) -> Option<String> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == id.as_str())
            .map(|t| t.status.clone())
    }
}

#[async_trait]
impl TurnStore for MemoryTurnStore {
    async fn start(
        &self,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, StorageError> {
        let payload = payload
            .map(|p| crate::redact_json_payload_for_session("turn", p, Some(session_id.as_str())))
            .transpose()?;
        let mut rows = self.rows.lock().unwrap();
        let ordinal = rows
            .iter()
            .filter(|t| t.session_id == session_id.as_str())
            .map(|t| t.ordinal)
            .max()
            .unwrap_or(0)
            + 1;
        let record = TurnRecord {
            id: TurnId::generate().into_inner(),
            session_id: session_id.as_str().to_string(),
            ordinal,
            kind: kind.to_string(),
            payload,
            status: "running".to_string(),
            created_at: now.to_rfc3339(),
            finished_at: None,
            owner_boot_id: None,
        };
        rows.push(record.clone());
        Ok(record)
    }

    async fn list_running(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        let rows = self.rows.lock().unwrap();
        let mut out: Vec<TurnRecord> = rows
            .iter()
            .filter(|t| {
                t.status == "running"
                    && t.finished_at.is_none()
                    && session_id.is_none_or(|s| t.session_id == s.as_str())
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            a.session_id
                .cmp(&b.session_id)
                .then(a.ordinal.cmp(&b.ordinal))
        });
        Ok(out)
    }

    async fn list_recovery_candidates(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        let events = self
            .events
            .get()
            .ok_or_else(|| {
                StorageError::InvalidData(
                    "memory recovery requires the canonical event store".to_string(),
                )
            })?
            .recovery_events();
        let rows = self.rows.lock().unwrap();
        let mut candidates: Vec<_> = rows
            .iter()
            .filter(|turn| {
                session_id.is_none_or(|session| turn.session_id == session.as_str())
                    && (turn.status == "running"
                        || (rows
                            .iter()
                            .filter(|row| row.session_id == turn.session_id)
                            .all(|row| row.ordinal <= turn.ordinal)
                            && events.iter().any(|event| {
                                event.session_id == turn.session_id
                                    && event.turn_id.as_deref() == Some(turn.id.as_str())
                                    && event.event_type == "task_cancel_requested"
                                    && !events.iter().any(|terminal| {
                                        terminal.session_id == event.session_id
                                            && terminal.event_type == "task_finished"
                                            && terminal.sequence > event.sequence
                                    })
                            })))
            })
            .cloned()
            .collect();
        candidates.sort_by(|a, b| {
            a.session_id
                .cmp(&b.session_id)
                .then(a.ordinal.cmp(&b.ordinal))
        });
        Ok(candidates)
    }

    async fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        let mut rows: Vec<_> = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|row| row.session_id == session_id.as_str())
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.ordinal);
        Ok(rows)
    }

    async fn start_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        let Some(ownership) = self.ownership.get() else {
            return Err(crate::OwnershipError::Storage(StorageError::InvalidData(
                "memory turn store has no ownership authority configured".to_string(),
            )));
        };
        let payload = payload
            .map(|p| crate::redact_json_payload_for_session("turn", p, Some(session_id.as_str())))
            .transpose()
            .map_err(crate::OwnershipError::Storage)?;
        ownership.with_current(token, || {
            let mut rows = self.rows.lock().unwrap();
            let ordinal = rows
                .iter()
                .filter(|t| t.session_id == session_id.as_str())
                .map(|t| t.ordinal)
                .max()
                .unwrap_or(0)
                + 1;
            let record = TurnRecord {
                id: TurnId::generate().into_inner(),
                session_id: session_id.as_str().to_string(),
                ordinal,
                kind: kind.to_string(),
                payload: payload.clone(),
                status: "running".to_string(),
                created_at: now.to_rfc3339(),
                finished_at: None,
                owner_boot_id: Some(token.boot_id.as_str().to_string()),
            };
            rows.push(record.clone());
            record
        })
    }
}
