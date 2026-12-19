//! Session ownership of media-store objects.
//!
//! The store is content-addressed, so identical bytes are one object. That is
//! integrity and deduplication, not authorization: a sha256 learned elsewhere
//! must not by itself make an object readable in this session. This table is
//! the durable fact "this session imported this object". The other permitted
//! source — an object the session's transcript already carries — is derived
//! from the transcript, not duplicated here.
//!
//! A row is deleted with its session (foreign key cascade). An unsubmitted
//! import (`admitted = 0`) is a draft: after the store's grace window it is
//! stale and may be pruned. An admitted picture is part of the session's
//! durable record — it stays live even when a destructive `/compact` removes
//! the original message rows — and is the complete attachment index for that
//! case.

use leveler_core::{SessionId, Timestamp};

use crate::database::{Database, StorageError};

/// Read/write access to the `session_media` table.
pub struct SessionMediaRepository<'a> {
    db: &'a Database,
}

impl<'a> SessionMediaRepository<'a> {
    /// Borrow `db` for this repository handle.
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Record that `session_id` imported `sha256`. Idempotent: the first
    /// import keeps the row's creation time, so a re-import does not extend
    /// the sweep grace a draft would otherwise get.
    pub async fn record(
        &self,
        session_id: &SessionId,
        sha256: &str,
        now: Timestamp,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT OR IGNORE INTO session_media (session_id, sha256, created_at) \
             VALUES (?1, ?2, ?3)",
        )
        .bind(session_id.as_str())
        .bind(sha256)
        .bind(now.to_rfc3339())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    /// True when this session imported the object. This is an exact primary
    /// key lookup, never a content scan.
    pub async fn owns(&self, session_id: &SessionId, sha256: &str) -> Result<bool, StorageError> {
        let (owned,): (i64,) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM session_media \
             WHERE session_id = ?1 AND sha256 = ?2)",
        )
        .bind(session_id.as_str())
        .bind(sha256)
        .fetch_one(self.db.pool())
        .await?;
        Ok(owned != 0)
    }

    /// Mark an imported picture as admitted into a message.
    ///
    /// This is the line between a draft (stale after the grace window) and a
    /// picture that is part of the session's durable history. Idempotent.
    pub async fn confirm(
        &self,
        session_id: &SessionId,
        sha256: &str,
        now: Timestamp,
    ) -> Result<(), StorageError> {
        // A legacy history reference may have no import row of its own; the
        // admission is what creates it. A draft row keeps its original time.
        sqlx::query(
            "INSERT INTO session_media (session_id, sha256, created_at, admitted) \
             VALUES (?1, ?2, ?3, 1) \
             ON CONFLICT(session_id, sha256) DO UPDATE SET admitted = 1",
        )
        .bind(session_id.as_str())
        .bind(sha256)
        .bind(now.to_rfc3339())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    /// True when this picture was admitted into a message of this session.
    /// A draft import is not history and is never a recovery source.
    pub async fn is_admitted(
        &self,
        session_id: &SessionId,
        sha256: &str,
    ) -> Result<bool, StorageError> {
        let (admitted,): (i64,) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM session_media \
             WHERE session_id = ?1 AND sha256 = ?2 AND admitted = 1)",
        )
        .bind(session_id.as_str())
        .bind(sha256)
        .fetch_one(self.db.pool())
        .await?;
        Ok(admitted != 0)
    }

    /// Every admitted picture hash of this session, oldest import first.
    pub async fn admitted_hashes(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT sha256 FROM session_media \
             WHERE session_id = ?1 AND admitted = 1 ORDER BY created_at, sha256",
        )
        .bind(session_id.as_str())
        .fetch_all(self.db.pool())
        .await?;
        Ok(rows.into_iter().map(|(sha256,)| sha256).collect())
    }

    /// Every hash a session imported, oldest first. A caller that must decide
    /// about many refs reads this instead of one query per ref.
    pub async fn hashes(&self, session_id: &SessionId) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT sha256 FROM session_media WHERE session_id = ?1 ORDER BY created_at, sha256",
        )
        .bind(session_id.as_str())
        .fetch_all(self.db.pool())
        .await?;
        Ok(rows.into_iter().map(|(sha256,)| sha256).collect())
    }

    /// Every hash any session still owns. The media sweep treats these as
    /// live, exactly like a transcript reference.
    pub async fn all_hashes(&self) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as("SELECT DISTINCT sha256 FROM session_media")
            .fetch_all(self.db.pool())
            .await?;
        Ok(rows.into_iter().map(|(sha256,)| sha256).collect())
    }

    /// Drop draft ownership rows created before `cutoff`. Returns how many
    /// rows went away. An admitted picture is never pruned: a manual
    /// `/compact` may have removed its message row, and this row is then the
    /// only durable proof that the picture belongs to the session.
    pub async fn prune_drafts_older_than(&self, cutoff: Timestamp) -> Result<u64, StorageError> {
        let result =
            sqlx::query("DELETE FROM session_media WHERE admitted = 0 AND created_at < ?1")
                .bind(cutoff.to_rfc3339())
                .execute(self.db.pool())
                .await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionRepository;

    async fn db_with_sessions(ids: &[&str]) -> Database {
        let db = Database::connect_in_memory().await.unwrap();
        for id in ids {
            let mut record =
                crate::SessionRecord::new("/repo", "goal", "model", leveler_core::now());
            record.id = (*id).to_string();
            SessionRepository::new(&db).create(&record).await.unwrap();
        }
        db
    }

    fn hash() -> String {
        "ab".repeat(32)
    }

    #[tokio::test]
    async fn ownership_is_per_session_and_idempotent() {
        let db = db_with_sessions(&["a", "b"]).await;
        let repo = SessionMediaRepository::new(&db);
        let a = SessionId::new("a");
        let b = SessionId::new("b");
        let now = leveler_core::now();
        let hash = hash();
        repo.record(&a, &hash, now).await.unwrap();
        repo.record(&a, &hash, now).await.unwrap();

        assert!(repo.owns(&a, &hash).await.unwrap());
        assert!(!repo.owns(&b, &hash).await.unwrap());
        assert_eq!(repo.hashes(&a).await.unwrap(), vec![hash.clone()]);
        assert_eq!(repo.all_hashes().await.unwrap(), vec![hash]);
    }

    #[tokio::test]
    async fn a_pruned_draft_stops_being_owned() {
        let db = db_with_sessions(&["a"]).await;
        let repo = SessionMediaRepository::new(&db);
        let a = SessionId::new("a");
        let hash = hash();
        repo.record(&a, &hash, leveler_core::now()).await.unwrap();
        let cutoff = leveler_core::now() + chrono::TimeDelta::days(1);
        assert_eq!(repo.prune_drafts_older_than(cutoff).await.unwrap(), 1);
        assert!(!repo.owns(&a, &hash).await.unwrap());
    }

    #[tokio::test]
    async fn an_admitted_picture_survives_draft_pruning() {
        let db = db_with_sessions(&["a"]).await;
        let repo = SessionMediaRepository::new(&db);
        let a = SessionId::new("a");
        let hash = hash();
        repo.record(&a, &hash, leveler_core::now()).await.unwrap();
        assert!(!repo.is_admitted(&a, &hash).await.unwrap());
        repo.confirm(&a, &hash, leveler_core::now()).await.unwrap();
        assert!(repo.is_admitted(&a, &hash).await.unwrap());

        let cutoff = leveler_core::now() + chrono::TimeDelta::days(1);
        assert_eq!(repo.prune_drafts_older_than(cutoff).await.unwrap(), 0);
        assert!(repo.owns(&a, &hash).await.unwrap());
        assert_eq!(repo.admitted_hashes(&a).await.unwrap(), vec![hash]);
    }

    #[tokio::test]
    async fn deleting_a_session_removes_its_ownership_rows() {
        let db = db_with_sessions(&["a"]).await;
        let repo = SessionMediaRepository::new(&db);
        let a = SessionId::new("a");
        let hash = hash();
        repo.record(&a, &hash, leveler_core::now()).await.unwrap();
        SessionRepository::new(&db).delete(&a).await.unwrap();
        assert!(repo.all_hashes().await.unwrap().is_empty());
    }
}
