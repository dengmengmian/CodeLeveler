//! Atomic creation of the session/task aggregate.
//!
//! A runtime task does not exist as two independently useful rows: the
//! session carries its durable configuration and the task carries ownership.
//! This port keeps their initial write in one database transaction so a crash
//! cannot expose a session without its task association.

use async_trait::async_trait;

use leveler_core::{SessionId, TaskId};

use crate::{Database, SessionRecord, StorageError};

/// Atomic persistence boundary for a newly created runtime task.
#[async_trait]
pub trait TaskCreationStore: Send + Sync {
    /// Insert the configured session and its task association as one fact.
    async fn create_task(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
    ) -> Result<TaskId, StorageError>;

    /// Atomically create the aggregate and its existing command receipt, or
    /// return the aggregate already bound to this logical creation identity.
    #[allow(clippy::too_many_arguments)]
    async fn create_task_identified(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
        request_id: &leveler_core::CommandId,
        fingerprint: &str,
        execution_workspace: Option<&str>,
    ) -> Result<(TaskId, bool), StorageError>;

    /// Same as [`Self::create_task_identified`], additionally persisting an
    /// initial Thinking Level in the creation transaction. `None` leaves the
    /// session inheriting configuration; a replay never rewrites it.
    #[allow(clippy::too_many_arguments)]
    async fn create_task_identified_with_thinking(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
        request_id: &leveler_core::CommandId,
        fingerprint: &str,
        execution_workspace: Option<&str>,
        thinking: Option<&str>,
    ) -> Result<(TaskId, bool), StorageError>;
}

#[async_trait]
impl TaskCreationStore for Database {
    async fn create_task(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
    ) -> Result<TaskId, StorageError> {
        Ok(self
            .create_task_once(
                record,
                mode,
                permission_contract,
                sandbox,
                kind,
                None,
                None,
                None,
            )
            .await?
            .0)
    }

    async fn create_task_identified(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
        request_id: &leveler_core::CommandId,
        fingerprint: &str,
        execution_workspace: Option<&str>,
    ) -> Result<(TaskId, bool), StorageError> {
        self.create_task_identified_with_thinking(
            record,
            mode,
            permission_contract,
            sandbox,
            kind,
            request_id,
            fingerprint,
            execution_workspace,
            None,
        )
        .await
    }

    async fn create_task_identified_with_thinking(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
        request_id: &leveler_core::CommandId,
        fingerprint: &str,
        execution_workspace: Option<&str>,
        thinking: Option<&str>,
    ) -> Result<(TaskId, bool), StorageError> {
        self.create_task_once(
            record,
            mode,
            permission_contract,
            sandbox,
            kind,
            Some((request_id, fingerprint)),
            execution_workspace,
            thinking,
        )
        .await
    }
}

impl Database {
    /// Read the optional durable execution path and its provisioning state.
    pub async fn session_execution_workspace(
        &self,
        id: &SessionId,
    ) -> Result<Option<(String, bool)>, StorageError> {
        Ok(sqlx::query_as(
            "SELECT path, ready FROM session_execution_workspaces WHERE session_id = ?1",
        )
        .bind(id.as_str())
        .fetch_optional(self.pool())
        .await?)
    }

    /// A fully provisioned directory may be shown to the user and used by tools.
    pub async fn mark_session_execution_workspace_ready(
        &self,
        id: &SessionId,
    ) -> Result<(), StorageError> {
        let updated =
            sqlx::query("UPDATE session_execution_workspaces SET ready = 1 WHERE session_id = ?1")
                .bind(id.as_str())
                .execute(self.pool())
                .await?;
        if updated.rows_affected() != 1 {
            return Err(StorageError::InvalidData(
                "execution workspace no longer belongs to the session".into(),
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_task_once(
        &self,
        record: &SessionRecord,
        mode: &str,
        permission_contract: i64,
        sandbox: bool,
        kind: &str,
        identity: Option<(&leveler_core::CommandId, &str)>,
        execution_workspace: Option<&str>,
        thinking: Option<&str>,
    ) -> Result<(TaskId, bool), StorageError> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        if let Some((request_id, fingerprint)) = identity {
            if request_id.as_str().is_empty() {
                return Err(StorageError::InvalidData("empty creation identity".into()));
            }
            let prior: Option<(String, String, String)> = sqlx::query_as(
                "SELECT session_id, command_fingerprint, status FROM command_receipts WHERE command_id = ?1")
                .bind(request_id.as_str()).fetch_optional(&mut *tx).await?;
            if let Some((session_id, stored, status)) = prior {
                if stored != fingerprint || status != "completed" {
                    return Err(StorageError::InvalidData(
                        "creation identity conflicts with an existing command or request".into(),
                    ));
                }
                tx.commit().await?;
                return Ok((TaskId::new(session_id), false));
            }
        }
        // The goal is the headless task text and the interactive placeholder:
        // a durable, list-visible copy of what the user typed. Project it at
        // the one production insert every creation path uses.
        let (goal, found) = leveler_core::sanitize_model_visible(&record.goal);
        if !found.is_empty() {
            leveler_core::register_session_secrets(record.id.as_str(), &found);
        }
        sqlx::query(
            "INSERT INTO sessions \
             (id, repository, goal, status, model, state, created_at, updated_at, \
              collaboration, work_profile, mode, permission_contract, sandbox, kind, model_pinned, \
              thinking) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )
        .bind(&record.id)
        .bind(&record.repository)
        .bind(&goal)
        .bind(record.status.as_str())
        .bind(&record.model)
        .bind(record.state.as_str())
        .bind(&record.created_at)
        .bind(&record.updated_at)
        .bind(&record.collaboration)
        .bind("single")
        .bind(mode)
        .bind(permission_contract)
        .bind(sandbox)
        .bind(kind)
        .bind(record.model_pinned)
        .bind(thinking)
        .execute(&mut *tx)
        .await?;

        sqlx::query("INSERT INTO tasks (id, session_id, created_at) VALUES (?1, ?1, ?2)")
            .bind(&record.id)
            .bind(&record.created_at)
            .execute(&mut *tx)
            .await?;
        if let Some(path) = execution_workspace {
            sqlx::query(
                "INSERT INTO session_execution_workspaces (session_id, path) VALUES (?1, ?2)",
            )
            .bind(&record.id)
            .bind(path)
            .execute(&mut *tx)
            .await?;
        }
        if let Some((request_id, fingerprint)) = identity {
            sqlx::query(
                "INSERT INTO command_receipts \
                (command_id, session_id, command_fingerprint, issued_at, admitted_at, status) \
                VALUES (?1, ?2, ?3, ?4, ?4, 'completed')",
            )
            .bind(request_id.as_str())
            .bind(&record.id)
            .bind(fingerprint)
            .bind(&record.created_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok((TaskId::new(record.id.clone()), true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionRepository, SessionStore, TaskStore};
    use leveler_core::SessionId;

    #[tokio::test]
    async fn configured_session_and_task_commit_together() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now())
            .with_axes("plan", "delivery");
        let task = db
            .create_task(&record, "read_only", 2, true, "direct")
            .await
            .unwrap();
        let session = SessionId::new(record.id);

        assert_eq!(db.task_for_session(&session).await.unwrap(), Some(task));
        assert_eq!(
            db.execution(&session).await.unwrap(),
            Some(("read_only".into(), true, "direct".into(), None))
        );
        let stored = SessionRepository::new(&db)
            .get(&session)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.collaboration, "plan");
        assert_eq!(stored.work_profile, "single");
    }

    #[tokio::test]
    async fn a_created_session_goal_does_not_persist_a_bare_key_handoff() {
        let db = Database::connect_in_memory().await.unwrap();
        let canary = "mgzk1gr8k7bfm6z6t8ft6tdxd8ydmm5t";
        let record = SessionRecord::new(
            "/repo",
            format!("任务：key:{canary} 继续"),
            "mock/m",
            leveler_core::now(),
        );
        let task = db
            .create_task(&record, "assisted", 2, false, "direct")
            .await
            .unwrap();
        let session = SessionId::new(record.id);
        let stored = SessionRepository::new(&db)
            .get(&session)
            .await
            .unwrap()
            .unwrap();
        assert!(!stored.goal.contains(canary), "{}", stored.goal);
        assert!(stored.goal.contains("[REDACTED]"), "{}", stored.goal);
        assert_eq!(db.task_for_session(&session).await.unwrap(), Some(task));
        leveler_core::clear_session_secrets(session.as_str());
    }

    #[tokio::test]
    async fn task_insert_failure_rolls_back_the_session() {
        let db = Database::connect_in_memory().await.unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_task_creation BEFORE INSERT ON tasks \
             BEGIN SELECT RAISE(ABORT, 'injected task creation failure'); END",
        )
        .execute(db.pool())
        .await
        .unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let session = SessionId::new(record.id.clone());

        assert!(
            db.create_task(&record, "assisted", 2, false, "direct")
                .await
                .is_err()
        );
        assert_eq!(
            SessionRepository::new(&db).get(&session).await.unwrap(),
            None,
            "a failed task association must expose no session row"
        );
        assert_eq!(db.task_for_session(&session).await.unwrap(), None);
    }
    #[tokio::test]
    async fn identified_creation_replays_conflicts_and_preserves_profile() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let id = leveler_core::CommandId::new("logical-create");
        let (task, inserted) = db
            .create_task_identified(
                &record,
                "read_only",
                2,
                true,
                "direct",
                &id,
                "create:first",
                None,
            )
            .await
            .unwrap();
        assert!(inserted);
        sqlx::query(
            "UPDATE sessions SET mode = 'full_access', collaboration = 'plan' WHERE id = ?1",
        )
        .bind(&record.id)
        .execute(db.pool())
        .await
        .unwrap();
        let retry = SessionRecord::new("/repo", "goal", "mock/newdefault", leveler_core::now());
        assert_eq!(
            db.create_task_identified(
                &retry,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:first",
                None
            )
            .await
            .unwrap(),
            (task, false)
        );
        assert!(
            db.create_task_identified(
                &retry,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:changed",
                None
            )
            .await
            .is_err()
        );
        let stored = SessionRepository::new(&db)
            .get(&SessionId::new(&record.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.collaboration, "plan");
        assert_eq!(
            db.execution(&SessionId::new(&record.id))
                .await
                .unwrap()
                .unwrap()
                .0,
            "full_access"
        );
        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(count.0, 1);
        let other = leveler_core::CommandId::new("new-logical-create");
        assert!(
            db.create_task_identified(
                &retry,
                "assisted",
                2,
                false,
                "direct",
                &other,
                "create:first",
                None
            )
            .await
            .unwrap()
            .1
        );
    }

    #[tokio::test]
    async fn identified_receipt_failure_rolls_back_entire_aggregate() {
        let db = Database::connect_in_memory().await.unwrap();
        sqlx::query("CREATE TRIGGER reject_create_receipt BEFORE INSERT ON command_receipts BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END").execute(db.pool()).await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        assert!(
            db.create_task_identified(
                &record,
                "assisted",
                2,
                false,
                "direct",
                &leveler_core::CommandId::new("create"),
                "create:fp",
                None
            )
            .await
            .is_err()
        );
        for table in ["sessions", "tasks", "command_receipts"] {
            let count: (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(db.pool())
                .await
                .unwrap();
            assert_eq!(count.0, 0, "{table} must roll back");
        }
    }

    #[tokio::test]
    async fn concurrent_identified_creation_has_one_winner() {
        let temp = tempfile::tempdir().unwrap();
        let db = Database::connect(&temp.path().join("concurrent.db"))
            .await
            .unwrap();
        let one = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let two = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let id = leveler_core::CommandId::new("create-concurrent");
        let (left, right) = tokio::join!(
            db.create_task_identified(&one, "assisted", 2, false, "direct", &id, "create:fp", None),
            db.create_task_identified(&two, "assisted", 2, false, "direct", &id, "create:fp", None)
        );
        let (left, right) = (left.unwrap(), right.unwrap());
        assert_eq!(left.0, right.0);
        assert_ne!(left.1, right.1);
        for table in ["sessions", "tasks", "command_receipts"] {
            let count: (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(db.pool())
                .await
                .unwrap();
            assert_eq!(count.0, 1);
        }
    }

    #[tokio::test]
    async fn creation_identity_cannot_reuse_regular_command_receipt() {
        let db = Database::connect_in_memory().await.unwrap();
        let first = SessionRecord::new("/repo", "first", "mock/m", leveler_core::now());
        db.create_task(&first, "assisted", 2, false, "direct")
            .await
            .unwrap();
        sqlx::query("INSERT INTO command_receipts (command_id, session_id, command_fingerprint, issued_at, admitted_at, status) VALUES ('shared-id', ?1, 'regular-command', ?2, ?2, 'completed')").bind(&first.id).bind(&first.created_at).execute(db.pool()).await.unwrap();
        let second = SessionRecord::new("/repo", "second", "mock/m", leveler_core::now());
        assert!(
            db.create_task_identified(
                &second,
                "assisted",
                2,
                false,
                "direct",
                &leveler_core::CommandId::new("shared-id"),
                "create:fp",
                None
            )
            .await
            .is_err()
        );
        assert!(
            SessionRepository::new(&db)
                .get(&SessionId::new(second.id))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn identified_creation_persists_initial_thinking_with_the_aggregate() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let id = leveler_core::CommandId::new("create-thinking");
        let session = SessionId::new(record.id.clone());
        let (task, inserted) = db
            .create_task_identified_with_thinking(
                &record,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:fp",
                None,
                Some("off"),
            )
            .await
            .unwrap();
        assert!(inserted);
        assert_eq!(task, TaskId::new(record.id.clone()));
        assert_eq!(
            SessionRepository::new(&db)
                .thinking(&session)
                .await
                .unwrap(),
            Some("off".to_string())
        );
    }

    #[tokio::test]
    async fn identified_creation_without_thinking_keeps_inheritance() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let session = SessionId::new(record.id.clone());
        db.create_task_identified(
            &record,
            "assisted",
            2,
            false,
            "direct",
            &leveler_core::CommandId::new("create-inherit"),
            "create:fp",
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            SessionRepository::new(&db)
                .thinking(&session)
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn identified_replay_does_not_rewrite_persisted_thinking() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let id = leveler_core::CommandId::new("create-thinking-replay");
        let session = SessionId::new(record.id.clone());
        let (task, inserted) = db
            .create_task_identified_with_thinking(
                &record,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:fp",
                None,
                Some("off"),
            )
            .await
            .unwrap();
        assert!(inserted);
        let retry = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        assert_eq!(
            db.create_task_identified_with_thinking(
                &retry,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:fp",
                None,
                Some("high"),
            )
            .await
            .unwrap(),
            (task, false)
        );
        assert_eq!(
            SessionRepository::new(&db)
                .thinking(&session)
                .await
                .unwrap(),
            Some("off".to_string())
        );
    }

    #[tokio::test]
    async fn replay_after_user_clears_thinking_keeps_inheritance() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        let id = leveler_core::CommandId::new("create-thinking-cleared");
        let session = SessionId::new(record.id.clone());
        let (task, inserted) = db
            .create_task_identified_with_thinking(
                &record,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:fp",
                None,
                Some("off"),
            )
            .await
            .unwrap();
        assert!(inserted);
        SessionRepository::new(&db)
            .set_thinking(&session, None, leveler_core::now())
            .await
            .unwrap();
        let retry = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        assert_eq!(
            db.create_task_identified_with_thinking(
                &retry,
                "assisted",
                2,
                false,
                "direct",
                &id,
                "create:fp",
                None,
                Some("off"),
            )
            .await
            .unwrap(),
            (task, false)
        );
        assert_eq!(
            SessionRepository::new(&db)
                .thinking(&session)
                .await
                .unwrap(),
            None
        );
    }
}
