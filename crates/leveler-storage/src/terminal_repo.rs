//! CodeLeveler terminal projections over the shared runtime writer.

use crate::{
    Database, EventRecord, GoalTerminalUpdate, OwnershipError, StorageError, TaskTerminalCommit,
    TurnTerminalCommit,
};
use leveler_coding_workflow::AgentState;
use leveler_core::{SessionId, Timestamp, TurnId};
use leveler_lifecycle::{SessionStatus, TaskOutcome, TurnOutcome};
pub(crate) use leveler_runtime_storage::turn_terminal_payload_matches;

#[cfg(test)]
use crate::envelope::{EventPayload, MechanicalEvent};

/// Product terminal compatibility adapter.
pub struct TerminalRepository<'a>(leveler_runtime_storage::TerminalRepository<'a>);

impl<'a> TerminalRepository<'a> {
    /// Borrow the product's shared SQLite backend.
    pub fn new(db: &'a Database) -> Self {
        Self(leveler_runtime_storage::TerminalRepository::new(
            db.runtime(),
        ))
    }

    /// Commit the product task terminal for an unfenced legacy caller.
    #[allow(clippy::too_many_arguments)]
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
        self.0
            .finish_task_projection(
                session_id,
                event_type,
                payload,
                outcome,
                status,
                state.as_str(),
                now,
            )
            .await
    }

    /// Commit a fenced product task and its optional goal update atomically.
    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<TaskTerminalCommit, OwnershipError> {
        let projection = crate::terminal_store::coding_projection(outcome, status, state, goal);
        let goal = goal.cloned();
        let task = token.task_id.clone();
        let session = session_id.clone();
        self.0.commit_task(token, session_id, event_type, payload, outcome, status,
            state.as_str(), projection, now,
            move |conn| Box::pin(async move {
                let Some(goal) = goal else { return Ok(()); };
                let updated = if goal.settle {
                    sqlx::query("UPDATE goals SET windows_run = windows_run + ?3, state = 'settled',
                                settled_at = ?4 WHERE id = ?1 AND task_id = ?2 AND state = 'running'")
                        .bind(goal.goal_id.as_str()).bind(task.as_str()).bind(i64::from(goal.windows_delta))
                        .bind(now.to_rfc3339()).execute(&mut *conn).await?
                } else {
                    sqlx::query("UPDATE goals SET windows_run = windows_run + ?3
                                WHERE id = ?1 AND task_id = ?2 AND state = 'running'")
                        .bind(goal.goal_id.as_str()).bind(task.as_str()).bind(i64::from(goal.windows_delta))
                        .execute(&mut *conn).await?
                };
                if updated.rows_affected() != 1 {
                    return Err(StorageError::InvalidData(format!(
                        "running goal {} not found for task {} terminal transition", goal.goal_id, task
                    )));
                }
                // A newer pending declaration must survive the ending window.
                if goal.ends_session_goal {
                    sqlx::query("UPDATE sessions SET collaboration = 'chat', updated_at = ?2
                                WHERE id = ?1 AND collaboration = 'goal' AND pending_goal IS NULL")
                        .bind(session.as_str()).bind(now.to_rfc3339()).execute(&mut *conn).await?;
                }
                Ok(())
            })
        ).await
    }

    /// Commit a fenced product turn and project its latest interruption.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_turn_owned(
        &self,
        token: &leveler_core::OwnershipToken,
        session_id: &SessionId,
        turn_id: &TurnId,
        event_type: &str,
        payload: &str,
        outcome: TurnOutcome,
        now: Timestamp,
    ) -> Result<TurnTerminalCommit, OwnershipError> {
        let session = session_id.clone();
        let turn = turn_id.clone();
        self.0.commit_turn(token, session_id, turn_id, event_type, payload, outcome, now, false,
            move |conn| Box::pin(async move {
                if outcome == TurnOutcome::Interrupted {
                    sqlx::query("UPDATE sessions SET status = 'interrupted', state = 'execute', updated_at = ?3
                                WHERE id = ?1 AND status = 'running' AND outcome IS NULL
                                AND ?2 = (SELECT id FROM turns WHERE session_id = ?1 ORDER BY ordinal DESC LIMIT 1)")
                        .bind(session.as_str()).bind(turn.as_str()).bind(now.to_rfc3339())
                        .execute(&mut *conn).await?;
                }
                Ok(())
            })
        ).await
    }
}

impl<'a> std::ops::Deref for TerminalRepository<'a> {
    type Target = leveler_runtime_storage::TerminalRepository<'a>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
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
