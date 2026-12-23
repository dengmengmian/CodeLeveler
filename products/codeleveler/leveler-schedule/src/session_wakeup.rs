//! Session-scoped scheduled wakeups.
//!
//! These declarations live beside the user-global schedule store, but they are
//! a distinct fact with distinct authority: a wakeup starts a new turn in one
//! existing session through the runtime, under that session's permissions. It
//! is not an unattended automation and never carries an `UnattendedGrant`.
//!
//! The store only persists declarations and the coalescing state of a due
//! trigger. The runtime owns session liveness, turn admission, permissions and
//! execution; `pending_since` is the durable mark that a due trigger is waiting
//! (or merged with later due triggers) until the session can accept a new turn.

use std::time::Duration;

use chrono::{DateTime, Utc};
use leveler_client_protocol::SessionId;
use sqlx::Row;

use crate::{ScheduleError, ScheduleId, ScheduleTrigger, parse_timestamp};

/// Longest display name accepted for one session wakeup.
pub const MAX_SESSION_WAKEUP_NAME_BYTES: usize = 200;
/// Longest instruction delivered to the model by one session wakeup.
pub const MAX_SESSION_WAKEUP_PROMPT_BYTES: usize = 64 * 1024;
/// Longest lifetime accepted before a wakeup must expire (one year).
pub const MAX_SESSION_WAKEUP_LIFETIME_SECS: u64 = 366 * 24 * 60 * 60;

/// The user-visible lifecycle of one session wakeup at an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionWakeupStatus {
    Active,
    Paused,
    Expired,
}

impl SessionWakeupStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Expired => "expired",
        }
    }
}

/// The declaration a caller submits to create one session wakeup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSessionWakeup {
    pub session_id: SessionId,
    pub name: String,
    pub prompt: String,
    pub interval_secs: u64,
    pub expires_at: Option<DateTime<Utc>>,
}

/// One persisted session-scoped scheduled wakeup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWakeup {
    pub id: ScheduleId,
    pub session_id: SessionId,
    pub name: String,
    pub prompt: String,
    pub interval_secs: u64,
    pub anchor_at: DateTime<Utc>,
    pub next_run_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled: bool,
    /// Set while one or more due triggers are waiting for a turn slot. Later
    /// due triggers merge into this pending wake instead of queueing more.
    pub pending_since: Option<DateTime<Utc>>,
    /// Number of due triggers merged into the current pending wake.
    pub pending_merged: u32,
    pub last_triggered_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub trigger_count: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl SessionWakeup {
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|expires| expires <= now)
    }

    pub fn status(&self, now: DateTime<Utc>) -> SessionWakeupStatus {
        if self.is_expired(now) {
            SessionWakeupStatus::Expired
        } else if !self.enabled {
            SessionWakeupStatus::Paused
        } else {
            SessionWakeupStatus::Active
        }
    }

    pub fn trigger(&self) -> ScheduleTrigger {
        ScheduleTrigger::Every {
            anchor: self.anchor_at,
            every: Duration::from_secs(self.interval_secs),
        }
    }
}

const COLUMNS: &str = "id, session_id, name, prompt, interval_secs, anchor_at, next_run_at, \
     expires_at, enabled, pending_since, pending_merged, last_triggered_at, last_error, \
     trigger_count, created_at, updated_at";

fn decode(row: &sqlx::sqlite::SqliteRow) -> Result<SessionWakeup, ScheduleError> {
    let parse = |field: &str, raw: String| {
        parse_timestamp(&raw).map_err(|error| {
            ScheduleError::Invalid(format!("stored session wakeup {field} is invalid: {error}"))
        })
    };
    Ok(SessionWakeup {
        id: ScheduleId::new(row.try_get::<String, _>("id")?),
        session_id: SessionId::new(row.try_get::<String, _>("session_id")?),
        name: row.try_get("name")?,
        prompt: row.try_get("prompt")?,
        interval_secs: row.try_get::<i64, _>("interval_secs")? as u64,
        anchor_at: parse("anchor_at", row.try_get("anchor_at")?)?,
        next_run_at: parse("next_run_at", row.try_get("next_run_at")?)?,
        expires_at: row
            .try_get::<Option<String>, _>("expires_at")?
            .map(|raw| parse("expires_at", raw))
            .transpose()?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        pending_since: row
            .try_get::<Option<String>, _>("pending_since")?
            .map(|raw| parse("pending_since", raw))
            .transpose()?,
        pending_merged: row.try_get::<i64, _>("pending_merged")? as u32,
        last_triggered_at: row
            .try_get::<Option<String>, _>("last_triggered_at")?
            .map(|raw| parse("last_triggered_at", raw))
            .transpose()?,
        last_error: row.try_get("last_error")?,
        trigger_count: row.try_get::<i64, _>("trigger_count")? as u64,
        created_at: parse("created_at", row.try_get("created_at")?)?,
        updated_at: parse("updated_at", row.try_get("updated_at")?)?,
    })
}

fn validate_new(new: &NewSessionWakeup, now: DateTime<Utc>) -> Result<(), ScheduleError> {
    if new.session_id.as_str().trim().is_empty() {
        return Err(ScheduleError::Invalid(
            "a session wakeup needs a session id".into(),
        ));
    }
    if new.name.trim().is_empty() {
        return Err(ScheduleError::Invalid(
            "the session wakeup name is empty".into(),
        ));
    }
    if new.name.trim().len() > MAX_SESSION_WAKEUP_NAME_BYTES {
        return Err(ScheduleError::Invalid(format!(
            "the session wakeup name exceeds {MAX_SESSION_WAKEUP_NAME_BYTES} bytes"
        )));
    }
    if new.name.chars().any(char::is_control) {
        return Err(ScheduleError::Invalid(
            "the session wakeup name contains a control character".into(),
        ));
    }
    if new.prompt.trim().is_empty() {
        return Err(ScheduleError::Invalid(
            "the session wakeup prompt is empty".into(),
        ));
    }
    if new.prompt.len() > MAX_SESSION_WAKEUP_PROMPT_BYTES {
        return Err(ScheduleError::Invalid(format!(
            "the session wakeup prompt exceeds {MAX_SESSION_WAKEUP_PROMPT_BYTES} bytes"
        )));
    }
    if new.prompt.contains('\0') {
        return Err(ScheduleError::Invalid(
            "the session wakeup prompt contains a NUL byte".into(),
        ));
    }
    ScheduleTrigger::Every {
        anchor: now,
        every: Duration::from_secs(new.interval_secs),
    }
    .validate()?;
    if let Some(expires_at) = new.expires_at {
        if expires_at <= now {
            return Err(ScheduleError::Invalid(
                "the session wakeup expiry must be in the future".into(),
            ));
        }
        if expires_at.signed_duration_since(now).num_seconds()
            > MAX_SESSION_WAKEUP_LIFETIME_SECS as i64
        {
            return Err(ScheduleError::Invalid(format!(
                "the session wakeup expiry may not exceed {MAX_SESSION_WAKEUP_LIFETIME_SECS} seconds \
                 (one year) from now"
            )));
        }
    }
    Ok(())
}

impl crate::ScheduleStore {
    pub async fn create_session_wakeup(
        &self,
        new: NewSessionWakeup,
    ) -> Result<SessionWakeup, ScheduleError> {
        let now = leveler_core::now();
        validate_new(&new, now)?;
        let id = ScheduleId::generate();
        let trigger = ScheduleTrigger::Every {
            anchor: now,
            every: Duration::from_secs(new.interval_secs),
        };
        let next_run_at = trigger
            .next_after(now)?
            .ok_or_else(|| ScheduleError::Invalid("the wakeup has no next slot".into()))?;
        sqlx::query(
            "INSERT INTO session_wakeups \
             (id, session_id, name, prompt, interval_secs, anchor_at, next_run_at, expires_at, \
              enabled, pending_since, pending_merged, last_triggered_at, last_error, \
              trigger_count, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, NULL, 0, NULL, NULL, 0, ?, ?)",
        )
        .bind(id.as_str())
        .bind(new.session_id.as_str())
        .bind(new.name.trim())
        .bind(&new.prompt)
        .bind(new.interval_secs as i64)
        .bind(crate::timestamp(now))
        .bind(crate::timestamp(next_run_at))
        .bind(new.expires_at.map(crate::timestamp))
        .bind(crate::timestamp(now))
        .bind(crate::timestamp(now))
        .execute(&self.pool)
        .await?;
        self.session_wakeup(&new.session_id, &id)
            .await?
            .ok_or(ScheduleError::NotFound(id))
    }

    pub async fn session_wakeup(
        &self,
        session_id: &SessionId,
        id: &ScheduleId,
    ) -> Result<Option<SessionWakeup>, ScheduleError> {
        let row = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_wakeups WHERE session_id = ? AND id = ?"
        ))
        .bind(session_id.as_str())
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    pub async fn session_wakeups(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionWakeup>, ScheduleError> {
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_wakeups WHERE session_id = ? \
             ORDER BY created_at, id"
        ))
        .bind(session_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    pub async fn pause_session_wakeup(
        &self,
        session_id: &SessionId,
        id: &ScheduleId,
    ) -> Result<Option<SessionWakeup>, ScheduleError> {
        let now = leveler_core::now();
        let updated = sqlx::query(
            "UPDATE session_wakeups SET enabled = 0, pending_since = NULL, pending_merged = 0, \
             updated_at = ? WHERE session_id = ? AND id = ?",
        )
        .bind(crate::timestamp(now))
        .bind(session_id.as_str())
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(None);
        }
        self.session_wakeup(session_id, id).await
    }

    pub async fn resume_session_wakeup(
        &self,
        session_id: &SessionId,
        id: &ScheduleId,
        now: DateTime<Utc>,
    ) -> Result<SessionWakeup, ScheduleError> {
        let current = self
            .session_wakeup(session_id, id)
            .await?
            .ok_or_else(|| ScheduleError::NotFound(id.clone()))?;
        if current.is_expired(now) {
            return Err(ScheduleError::Invalid(
                "this session wakeup has expired; create a new one instead of resuming it".into(),
            ));
        }
        if current.enabled {
            return Ok(current);
        }
        let trigger = ScheduleTrigger::Every {
            anchor: now,
            every: Duration::from_secs(current.interval_secs),
        };
        let next_run_at = trigger
            .next_after(now)?
            .ok_or_else(|| ScheduleError::Invalid("the wakeup has no next slot".into()))?;
        sqlx::query(
            "UPDATE session_wakeups SET enabled = 1, anchor_at = ?, next_run_at = ?, \
             pending_since = NULL, pending_merged = 0, updated_at = ? \
             WHERE session_id = ? AND id = ?",
        )
        .bind(crate::timestamp(now))
        .bind(crate::timestamp(next_run_at))
        .bind(crate::timestamp(now))
        .bind(session_id.as_str())
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        self.session_wakeup(session_id, id)
            .await?
            .ok_or(ScheduleError::NotFound(id.clone()))
    }

    pub async fn remove_session_wakeup(
        &self,
        session_id: &SessionId,
        id: &ScheduleId,
    ) -> Result<bool, ScheduleError> {
        let deleted = sqlx::query("DELETE FROM session_wakeups WHERE session_id = ? AND id = ?")
            .bind(session_id.as_str())
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(deleted.rows_affected() == 1)
    }

    pub async fn clear_session_wakeups(
        &self,
        session_id: &SessionId,
    ) -> Result<u64, ScheduleError> {
        let deleted = sqlx::query("DELETE FROM session_wakeups WHERE session_id = ?")
            .bind(session_id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(deleted.rows_affected())
    }

    pub async fn due_session_wakeups(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<SessionWakeup>, ScheduleError> {
        let now = crate::timestamp(now);
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_wakeups \
             WHERE enabled = 1 AND (expires_at IS NULL OR expires_at > ?) \
               AND (next_run_at <= ? OR pending_since IS NOT NULL) \
             ORDER BY next_run_at, id"
        ))
        .bind(&now)
        .bind(&now)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Every enabled, unexpired wakeup. The runtime computes each session's
    /// liveness locally and uses the same list to pick the next delay.
    pub async fn active_session_wakeups(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<SessionWakeup>, ScheduleError> {
        let now = crate::timestamp(now);
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_wakeups \
             WHERE enabled = 1 AND (expires_at IS NULL OR expires_at > ?) \
             ORDER BY next_run_at, id"
        ))
        .bind(&now)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    pub async fn advance_session_wakeup(
        &self,
        id: &ScheduleId,
        now: DateTime<Utc>,
    ) -> Result<Option<SessionWakeup>, ScheduleError> {
        let Some(current) = self.wakeup_by_id(id).await? else {
            return Ok(None);
        };
        if !current.enabled || current.is_expired(now) {
            return Ok(None);
        }
        if current.next_run_at > now {
            return Ok(Some(current));
        }
        let next_run_at = current
            .trigger()
            .next_after(now)?
            .ok_or_else(|| ScheduleError::Invalid("the wakeup has no next slot".into()))?;
        // A stale reader must not recreate a slot another runtime already consumed.
        let row = sqlx::query(&format!(
            "UPDATE session_wakeups SET next_run_at = ?1,
             pending_since = COALESCE(pending_since, ?2), pending_merged = pending_merged + 1,
             updated_at = ?2 WHERE id = ?3 AND enabled = 1 AND next_run_at = ?4
             AND (expires_at IS NULL OR expires_at > ?2) RETURNING {COLUMNS}"
        ))
        .bind(crate::timestamp(next_run_at))
        .bind(crate::timestamp(now))
        .bind(id.as_str())
        .bind(crate::timestamp(current.next_run_at))
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// Claim at most one pending slot before submitting a turn. A late consumer
    /// must not consume a newer slot, even if the schedule id is unchanged.
    pub async fn claim_session_wakeup(
        &self,
        id: &ScheduleId,
        now: DateTime<Utc>,
    ) -> Result<Option<SessionWakeup>, ScheduleError> {
        let row = sqlx::query(&format!(
            "UPDATE session_wakeups SET pending_since = NULL, pending_merged = 0,
             last_error = NULL, last_triggered_at = ?1, trigger_count = trigger_count + 1,
             updated_at = ?1 WHERE id = ?2 AND enabled = 1 AND pending_since <= ?1
             AND (expires_at IS NULL OR expires_at > ?1) RETURNING {COLUMNS}"
        ))
        .bind(crate::timestamp(now))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// Record a failed turn start after the pending slot was already consumed.
    /// The slot stays consumed (at-most-once); only the observed error is kept.
    pub async fn record_session_wakeup_error(
        &self,
        id: &ScheduleId,
        now: DateTime<Utc>,
        message: &str,
    ) -> Result<Option<SessionWakeup>, ScheduleError> {
        let row = sqlx::query(&format!(
            "UPDATE session_wakeups SET last_error = ?, updated_at = ? WHERE id = ? \
             RETURNING {COLUMNS}"
        ))
        .bind(message)
        .bind(crate::timestamp(now))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    async fn wakeup_by_id(&self, id: &ScheduleId) -> Result<Option<SessionWakeup>, ScheduleError> {
        let row = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM session_wakeups WHERE id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }
}
