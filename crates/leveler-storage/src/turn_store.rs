//! The `TurnStore` port: the narrow turn-persistence seam the engine depends
//! on — starting a turn and finding running turns for recovery.
//!
//! Terminal turn commits are deliberately NOT here: `finish_turn` must land
//! atomically with its canonical event and lives on [`crate::TerminalStore`].
//! The other [`crate::TurnRepository`] methods (`list`, bulk interrupts) are
//! app/test conveniences and stay concrete.

use async_trait::async_trait;

use leveler_core::{SessionId, Timestamp, TurnId};

use crate::{Database, StorageError, TurnRecord};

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

    /// Fenced start that consumes this session's pending goal declaration in
    /// the SAME transaction as the turn's WAL row.
    ///
    /// The pair belongs together: the goal was opened from that declaration,
    /// and a crash that left the declaration behind after the turn started
    /// would let a later, unrelated turn adopt it. Compare-and-swap on the
    /// exact text, so a newer declaration written in between survives for
    /// the turn that should own it.
    async fn start_owned_consuming_declaration(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
        declaration: &str,
    ) -> Result<TurnRecord, crate::OwnershipError>;

    /// Bind a RUNNING turn's lineage to the goal it opened mid-turn.
    ///
    /// A Chat turn that receives `/goal <task>` starts under the Chat profile,
    /// so its write-ahead payload was written with no goal id. The declaration
    /// opens a real goal; recording that identity on this turn is what lets a
    /// later resume — or a retry after `blocked` — return to THAT goal instead
    /// of inferring one from the text. Fenced: the turn must still be running
    /// and the caller must still own the task.
    async fn bind_goal(
        &self,
        token: &leveler_core::OwnershipToken,
        turn_id: &TurnId,
        goal_id: &leveler_core::GoalId,
    ) -> Result<(), crate::OwnershipError>;
}

pub use leveler_runtime_storage::MemoryTurnStore;

#[async_trait]
impl TurnStore for Database {
    async fn start(
        &self,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, StorageError> {
        leveler_runtime_storage::TurnStore::start(self, session_id, kind, payload, now).await
    }

    async fn list_running(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        leveler_runtime_storage::TurnStore::list_running(self, session_id).await
    }

    async fn list_recovery_candidates(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        leveler_runtime_storage::TurnStore::list_recovery_candidates(self, session_id).await
    }

    async fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        leveler_runtime_storage::TurnStore::list_for_session(self, session_id).await
    }

    async fn start_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        leveler_runtime_storage::TurnStore::start_owned(self, token, session_id, kind, payload, now)
            .await
    }

    async fn bind_goal(
        &self,
        token: &leveler_core::OwnershipToken,
        turn_id: &TurnId,
        goal_id: &leveler_core::GoalId,
    ) -> Result<(), crate::OwnershipError> {
        // Only a v2 payload carries lineage; a v1 row has no field to bind.
        // Every turn this binary starts is v2, so a miss here is a stale or
        // foreign turn rather than a legacy row.
        let updated = sqlx::query(
            "UPDATE turns SET payload = json_set(payload, '$.goal_id', ?2) \
             WHERE id = ?1 AND status = 'running' \
               AND json_extract(payload, '$.version') = 2 \
               AND session_id = (SELECT session_id FROM tasks WHERE id = ?3 \
                   AND owner_runtime_id = ?4 AND owner_epoch = ?5)",
        )
        .bind(turn_id.as_str())
        .bind(goal_id.as_str())
        .bind(token.task_id.as_str())
        .bind(token.runtime_id.as_str())
        .bind(token.owner_epoch.get() as i64)
        .execute(self.pool())
        .await
        .map_err(StorageError::from)?;
        if updated.rows_affected() != 1 {
            return Err(leveler_runtime_storage::sqlite_stale_error(self, token).await);
        }
        Ok(())
    }

    async fn start_owned_consuming_declaration(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
        declaration: &str,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        let mut tx = self
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(StorageError::from)?;
        let Some(turn) = leveler_runtime_storage::insert_owned_turn(
            &mut *tx, token, session_id, kind, payload, now,
        )
        .await?
        else {
            tx.rollback().await.map_err(StorageError::from)?;
            return Err(leveler_runtime_storage::sqlite_stale_error(self, token).await);
        };
        // The declaration was stored through the projected metadata writer;
        // apply the same projection to the compare text.
        let (declaration, found) = leveler_core::sanitize_model_visible(declaration);
        if !found.is_empty() {
            leveler_core::register_session_secrets(session_id.as_str(), &found);
        }
        sqlx::query("UPDATE sessions SET pending_goal = NULL WHERE id = ?1 AND pending_goal = ?2")
            .bind(session_id.as_str())
            .bind(&declaration)
            .execute(&mut *tx)
            .await
            .map_err(StorageError::from)?;
        tx.commit().await.map_err(StorageError::from)?;
        Ok(turn)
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
        leveler_runtime_storage::TurnStore::start(self, session_id, kind, payload, now).await
    }

    async fn list_running(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        leveler_runtime_storage::TurnStore::list_running(self, session_id).await
    }

    async fn list_recovery_candidates(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        leveler_runtime_storage::TurnStore::list_recovery_candidates(self, session_id).await
    }

    async fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        leveler_runtime_storage::TurnStore::list_for_session(self, session_id).await
    }

    async fn start_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        leveler_runtime_storage::TurnStore::start_owned(self, token, session_id, kind, payload, now)
            .await
    }

    async fn start_owned_consuming_declaration(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
        _declaration: &str,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        // This port stores no declaration (`MemorySessionStore::pending_goal`
        // is always empty), so there is nothing to consume. The start itself
        // is the same fenced insert.
        self.start_owned(token, session_id, kind, payload, now)
            .await
    }

    async fn bind_goal(
        &self,
        token: &leveler_core::OwnershipToken,
        turn_id: &TurnId,
        goal_id: &leveler_core::GoalId,
    ) -> Result<(), crate::OwnershipError> {
        self.update_running_payload(token, turn_id, |payload| {
            let mut value: serde_json::Value = serde_json::from_str(payload)
                .map_err(|error| StorageError::InvalidData(error.to_string()))?;
            value["goal_id"] = serde_json::Value::String(goal_id.as_str().to_string());
            Ok(value.to_string())
        })
    }
}

#[async_trait]
impl leveler_runtime_storage::TurnStore for dyn TurnStore + '_ {
    async fn start(
        &self,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, StorageError> {
        TurnStore::start(self, session_id, kind, payload, now).await
    }

    async fn list_running(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        TurnStore::list_running(self, session_id).await
    }

    async fn list_recovery_candidates(
        &self,
        session_id: Option<&SessionId>,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        TurnStore::list_recovery_candidates(self, session_id).await
    }

    async fn list_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRecord>, StorageError> {
        TurnStore::list_for_session(self, session_id).await
    }

    async fn start_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        kind: &str,
        payload: Option<&str>,
        now: Timestamp,
    ) -> Result<TurnRecord, crate::OwnershipError> {
        TurnStore::start_owned(self, token, session_id, kind, payload, now).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionRecord, SessionRepository};

    /// One contract against both implementations: ordinals are per-session
    /// and gapless from 1, new turns are `running`, and the recovery query
    /// filters by session.
    async fn assert_turn_store_contract(
        store: &dyn TurnStore,
        session_a: &SessionId,
        session_b: &SessionId,
    ) {
        let t1 = store
            .start(session_a, "user", None, leveler_core::now())
            .await
            .unwrap();
        let t2 = store
            .start(session_a, "chat", Some(r#"{"k":1}"#), leveler_core::now())
            .await
            .unwrap();
        let other = store
            .start(session_b, "user", None, leveler_core::now())
            .await
            .unwrap();
        assert_eq!((t1.ordinal, t2.ordinal), (1, 2), "per-session ordinals");
        assert_eq!(other.ordinal, 1, "sessions do not share ordinal space");
        assert_eq!(t1.status, "running");

        let running_a = store.list_running(Some(session_a)).await.unwrap();
        assert_eq!(
            running_a.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec![t1.id.as_str(), t2.id.as_str()]
        );
        let all = store.list_running(None).await.unwrap();
        assert_eq!(all.len(), 3);
    }

    #[tokio::test]
    async fn sqlite_store_honors_the_contract() {
        let db = Database::connect_in_memory().await.unwrap();
        let a = SessionRecord::new("/repo", "a", "mock/m", leveler_core::now());
        let b = SessionRecord::new("/repo", "b", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&a).await.unwrap();
        SessionRepository::new(&db).create(&b).await.unwrap();
        assert_turn_store_contract(&db, &SessionId::new(a.id), &SessionId::new(b.id)).await;
    }

    #[tokio::test]
    async fn memory_store_honors_the_contract() {
        let store = MemoryTurnStore::new();
        assert_turn_store_contract(&store, &SessionId::generate(), &SessionId::generate()).await;
    }

    /// A turn is `running` and owned by a boot in the same insert, and keeps
    /// that boot as provenance once it ends.
    #[tokio::test]
    async fn an_owned_turn_records_its_boot_from_start_through_its_terminal() {
        use crate::{OwnershipStore, TaskStore, TerminalStore};

        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "a", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let task = TaskStore::ensure_for_session(&db, &session, leveler_core::now())
            .await
            .unwrap();
        let boot = leveler_core::BootId::new("boot-1");
        let token = OwnershipStore::acquire(
            &db,
            &task,
            &leveler_core::RuntimeId::new("rt"),
            &boot,
            leveler_core::OwnerEpoch::UNOWNED,
        )
        .await
        .unwrap();

        let turn = TurnStore::start_owned(&db, &token, &session, "user", None, leveler_core::now())
            .await
            .unwrap();
        assert_eq!(turn.status, "running");
        assert_eq!(turn.owner_boot_id.as_deref(), Some("boot-1"));

        TerminalStore::finish_turn_owned(
            &db,
            &token,
            &session,
            &TurnId::new(turn.id.clone()),
            "turn_finished",
            "{}",
            leveler_lifecycle::TurnOutcome::Completed,
            leveler_core::now(),
        )
        .await
        .unwrap();
        let ended = crate::TurnRepository::new(&db)
            .list(&session)
            .await
            .unwrap();
        assert_eq!(ended[0].status, "completed");
        assert_eq!(ended[0].owner_boot_id.as_deref(), Some("boot-1"));
    }
    async fn assert_pending_cancel_recovery_contract(
        turns: &dyn TurnStore,
        events: &dyn crate::EventStore,
        terminal: &dyn crate::TerminalStore,
        sessions: &dyn crate::SessionStore,
    ) {
        let record = crate::SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        sessions.create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let turn = turns
            .start(&session, "user", None, leveler_core::now())
            .await
            .unwrap();
        events
            .append(
                &session,
                Some(&TurnId::new(turn.id.clone())),
                "task_cancel_requested",
                &serde_json::json!({"type":"task_cancel_requested", "payload":{
                    "task_id":session.as_str(), "turn_id":turn.id, "boot_id":"dead", "owner_epoch":1
                }})
                .to_string(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        terminal
            .finish_turn(
                &session,
                &TurnId::new(turn.id.clone()),
                "turn_finished",
                "{}",
                leveler_lifecycle::TurnOutcome::Interrupted,
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert!(turns.list_running(Some(&session)).await.unwrap().is_empty());
        assert_eq!(
            turns
                .list_recovery_candidates(Some(&session))
                .await
                .unwrap()[0]
                .id,
            turn.id,
            "a task intent survives its already committed turn interruption"
        );
        terminal
            .finish_task(
                &session,
                "task_finished",
                "{}",
                leveler_lifecycle::TaskOutcome::Cancelled,
                leveler_lifecycle::SessionStatus::Cancelled,
                leveler_coding_workflow::AgentState::Cancelled,
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert!(
            turns
                .list_recovery_candidates(Some(&session))
                .await
                .unwrap()
                .is_empty(),
            "a committed task terminal ends cancellation recovery"
        );
        let new = turns
            .start(&session, "user", None, leveler_core::now())
            .await
            .unwrap();
        let candidates = turns
            .list_recovery_candidates(Some(&session))
            .await
            .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0].id, new.id,
            "an old intent cannot recover over a new turn"
        );
    }

    #[tokio::test]
    async fn sqlite_pending_cancel_recovers_after_turn_terminal() {
        let db = Database::connect_in_memory().await.unwrap();
        assert_pending_cancel_recovery_contract(&db, &db, &db, &db).await;
    }

    #[tokio::test]
    async fn memory_pending_cancel_recovers_after_turn_terminal() {
        let sessions = std::sync::Arc::new(crate::MemorySessionStore::new());
        let turns = std::sync::Arc::new(MemoryTurnStore::new());
        let events = std::sync::Arc::new(crate::MemoryEventStore::new());
        let terminal =
            crate::MemoryTerminalStore::new(sessions.clone(), turns.clone(), events.clone());
        assert_pending_cancel_recovery_contract(
            turns.as_ref(),
            events.as_ref(),
            &terminal,
            sessions.as_ref(),
        )
        .await;
    }

    #[tokio::test]
    async fn memory_recovery_without_event_authority_fails_explicitly() {
        assert!(
            MemoryTurnStore::new()
                .list_recovery_candidates(None)
                .await
                .is_err()
        );
    }
}
