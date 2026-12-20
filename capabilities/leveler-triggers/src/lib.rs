//! Time rules and leased, at-most-once dispatch. Consumers own the action
//! and its settlement. The minimum SQLite contract is exercised in tests.
#![forbid(unsafe_code)]
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::time::Duration;

mod rule;
pub use rule::*;

macro_rules! schedule_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub struct $name(String);

        impl $name {
            /// Wrap an existing identifier.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Generate a fresh identifier.
            pub fn generate() -> Self {
                Self(leveler_core::new_uuid_string())
            }

            /// Borrow the underlying string.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
}

schedule_id!(
    /// Identifies one schedule definition.
    ScheduleId
);
schedule_id!(
    /// Identifies one scheduled slot for a definition.
    OccurrenceId
);
schedule_id!(
    /// Identifies one execution attempt of an occurrence.
    RunId
);

/// Schedule-domain failures. Runtime/action failures are recorded on the run,
/// not returned as one of these.
#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("schedule database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("schedule migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("schedule I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid schedule: {0}")]
    Invalid(String),
    #[error("schedule not found: {0}")]
    NotFound(ScheduleId),
    /// The definition changed after the client read it. Refusing is the only
    /// safe answer: applying the stale view would silently overwrite a newer
    /// definition the user has not seen.
    #[error("schedule {0} changed since it was read; refresh and retry")]
    Conflict(ScheduleId),
    #[error("scheduled session mismatch: {0}")]
    SessionMismatch(String),
    #[error("runtime connection failed: {0}")]
    Runtime(String),
}

/// Stable RFC3339 text for lexicographic comparison and human display.
pub fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn lease_until(now: DateTime<Utc>, lease: Duration) -> DateTime<Utc> {
    now + chrono::Duration::seconds(lease.as_secs().min(i64::MAX as u64) as i64)
}

/// Occurrence key, definition key and the single durable delivery attempt.
pub type Claim = (String, String, RunId);

pub async fn claim_due(
    pool: &SqlitePool,
    now: DateTime<Utc>,
    lease: Duration,
    limit: usize,
) -> Result<Vec<Claim>, ScheduleError> {
    let candidates: Vec<(String, String)> = sqlx::query_as(
        "SELECT o.id, o.definition_id FROM schedule_occurrences o \
             JOIN schedule_definitions d ON d.id = o.definition_id \
             WHERE o.state = 'pending' AND o.scheduled_for <= ? \
               AND (d.enabled = 1 OR o.run_now = 1) \
               AND (d.overlap_policy = 'allow-concurrent' OR NOT EXISTS ( \
                     SELECT 1 FROM schedule_runs active \
                     WHERE active.definition_id = d.id \
                       AND active.state IN ('dispatching', 'running'))) \
             ORDER BY o.scheduled_for, o.id LIMIT ?",
    )
    .bind(timestamp(now))
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;

    let mut claims = Vec::new();
    for (occurrence_id, definition_id) in candidates {
        if let Some(slot) = claim(pool, occurrence_id, definition_id, now, lease).await? {
            claims.push(slot);
        }
    }
    Ok(claims)
}

pub async fn claim_run_now(
    pool: &SqlitePool,
    occurrence_id: &OccurrenceId,
    now: DateTime<Utc>,
    lease: Duration,
) -> Result<Option<Claim>, ScheduleError> {
    let candidate: Option<(String, String)> = sqlx::query_as(
        "SELECT o.id, o.definition_id FROM schedule_occurrences o \
             JOIN schedule_definitions d ON d.id = o.definition_id \
             WHERE o.id = ? AND o.state = 'pending' AND o.run_now = 1 \
               AND (d.overlap_policy = 'allow-concurrent' OR NOT EXISTS ( \
                     SELECT 1 FROM schedule_runs active \
                     WHERE active.definition_id = d.id \
                       AND active.state IN ('dispatching', 'running')))",
    )
    .bind(occurrence_id.as_str())
    .fetch_optional(pool)
    .await?;
    let Some((occurrence_id, definition_id)) = candidate else {
        return Ok(None);
    };

    claim(pool, occurrence_id, definition_id, now, lease).await
}

async fn claim(
    pool: &SqlitePool,
    occurrence_id: String,
    definition_id: String,
    now: DateTime<Utc>,
    lease: Duration,
) -> Result<Option<Claim>, ScheduleError> {
    let mut tx = pool.begin().await?;
    // Re-check the overlap predicate inside the write. The read above can
    // race another dispatcher claiming a different slot of the same
    // definition; the write serialization is what makes it exclusive.
    let updated = sqlx::query(
        "UPDATE schedule_occurrences SET state = 'claimed', claimed_at = ?, \
             lease_expires_at = ? \
             WHERE id = ? AND state = 'pending' \
               AND EXISTS (SELECT 1 FROM schedule_definitions d WHERE d.id = ? \
                           AND (d.overlap_policy = 'allow-concurrent' OR NOT EXISTS ( \
                                 SELECT 1 FROM schedule_runs active \
                                 WHERE active.definition_id = d.id \
                                   AND active.state IN ('dispatching', 'running'))))",
    )
    .bind(timestamp(now))
    .bind(timestamp(lease_until(now, lease)))
    .bind(&occurrence_id)
    .bind(&definition_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(None);
    }
    let run_id = RunId::generate();
    sqlx::query(
        "INSERT INTO schedule_runs \
             (id, occurrence_id, definition_id, state, started_at) \
             VALUES (?, ?, ?, 'dispatching', ?)",
    )
    .bind(run_id.as_str())
    .bind(&occurrence_id)
    .bind(&definition_id)
    .bind(timestamp(now))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Some((occurrence_id, definition_id, run_id)))
}

pub async fn recover_expired(
    pool: &SqlitePool,
    now: DateTime<Utc>,
) -> Result<Vec<(String, String)>, ScheduleError> {
    let candidates: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, definition_id FROM schedule_occurrences \
             WHERE state = 'claimed' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?",
    )
    .bind(timestamp(now))
    .fetch_all(pool)
    .await?;

    let mut recovered = Vec::new();
    for (occurrence_id, definition_id) in candidates {
        if interrupt(pool, &occurrence_id, now).await? {
            recovered.push((occurrence_id, definition_id));
        }
    }
    Ok(recovered)
}

async fn interrupt(
    pool: &SqlitePool,
    occurrence_id: &str,
    now: DateTime<Utc>,
) -> Result<bool, ScheduleError> {
    let mut tx = pool.begin().await?;
    let interrupted = sqlx::query(
        "UPDATE schedule_occurrences SET state = 'interrupted' \
                 WHERE id = ? AND state = 'claimed' AND lease_expires_at <= ?",
    )
    .bind(occurrence_id)
    .bind(timestamp(now))
    .execute(&mut *tx)
    .await?;
    if interrupted.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    // Say which fact was lost: a claim whose delivery was never
    // acknowledged is a different risk from an execution the runtime
    // had already started. Both remain unknown; neither is retried.
    let facts: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT delivered_at, execution_id FROM schedule_runs \
                 WHERE occurrence_id = ? AND state IN ('dispatching', 'running')",
    )
    .bind(occurrence_id)
    .fetch_optional(&mut *tx)
    .await?;
    let lost = match facts {
        Some((_, Some(_))) => "the runtime had already started this action",
        Some((Some(_), None)) => {
            "the runtime acknowledged delivery but never reported the execution"
        }
        _ => "delivery was never acknowledged",
    };
    sqlx::query(
        "UPDATE schedule_runs SET state = 'unknown', error = ?, finished_at = ? \
                 WHERE occurrence_id = ? AND state IN ('dispatching', 'running')",
    )
    .bind(format!(
        "the dispatcher's lease expired before the run reported a terminal state; \
                 {lost}; the action's effect is unknown and it was not retried"
    ))
    .bind(timestamp(now))
    .bind(occurrence_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(true)
}

pub async fn renew_lease(
    pool: &SqlitePool,
    occurrence_id: &OccurrenceId,
    now: DateTime<Utc>,
    lease: Duration,
) -> Result<bool, ScheduleError> {
    let result = sqlx::query(
        "UPDATE schedule_occurrences SET lease_expires_at = ? \
             WHERE id = ? AND state = 'claimed' AND lease_expires_at > ?",
    )
    .bind(timestamp(lease_until(now, lease)))
    .bind(occurrence_id.as_str())
    .bind(timestamp(now))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn renewed_lease_survives_stale_scan_and_lost_delivery_is_never_replayed() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql("
          CREATE TABLE schedule_definitions(id TEXT PRIMARY KEY,enabled INTEGER,overlap_policy TEXT);
          CREATE TABLE schedule_occurrences(id TEXT PRIMARY KEY,definition_id TEXT,state TEXT,scheduled_for TEXT,run_now INTEGER,claimed_at TEXT,lease_expires_at TEXT);
          CREATE TABLE schedule_runs(id TEXT PRIMARY KEY,occurrence_id TEXT UNIQUE,definition_id TEXT,state TEXT,started_at TEXT,finished_at TEXT,delivered_at TEXT,execution_id TEXT,error TEXT);
          INSERT INTO schedule_definitions VALUES('invoice',1,'skip');
          INSERT INTO schedule_occurrences VALUES('first','invoice','pending','2020-01-01',0,NULL,NULL);
        ").execute(&pool).await.unwrap();
        let now = Utc::now();
        let ttl = Duration::from_secs(10);
        let claims = claim_due(&pool, now, ttl, 1).await.unwrap();
        assert_eq!(claims.len(), 1);
        let later = now + ttl;
        assert!(
            renew_lease(
                &pool,
                &OccurrenceId::from("first"),
                now + Duration::from_secs(9),
                ttl
            )
            .await
            .unwrap()
        );
        assert!(!interrupt(&pool, "first", later).await.unwrap());
        assert!(
            !renew_lease(&pool, &OccurrenceId::from("first"), later + ttl, ttl)
                .await
                .unwrap(),
            "a stalled owner must not revive an expired lease"
        );
        assert_eq!(recover_expired(&pool, later + ttl).await.unwrap().len(), 1);
        assert!(
            claim_due(&pool, later + ttl, ttl, 1)
                .await
                .unwrap()
                .is_empty()
        );
        let state: String = sqlx::query_scalar("SELECT state FROM schedule_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state, "unknown");
    }
}
