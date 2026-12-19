//! Durable admission of standalone host commands, independent of tool operations.

use leveler_core::{BootId, CommandId};
use serde_json::Value;

use crate::{Database, StorageError};

/// Durable handling state for one host command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCommandState {
    /// One boot may dispatch this command.
    Pending,
    /// The host saved its typed reply and may return it on retry.
    Settled(Value),
    /// The admitting boot ended before proving a reply. Never dispatch again.
    Unknown,
}

/// Persisted binding and handling state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeCommandRecord {
    /// Caller-provided identity within this runtime.
    pub command_id: CommandId,
    /// Exact request fingerprint bound at admission.
    pub fingerprint: String,
    /// Runtime boot that acquired the original dispatch.
    pub owner_boot_id: BootId,
    /// Observed durable state.
    pub state: RuntimeCommandState,
}

/// Result of comparing and claiming a command identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCommandClaim {
    /// The durable insert authorized this caller to execute once.
    Claimed,
    /// An identical command already exists. Do not execute it again.
    Existing(RuntimeCommandRecord),
    /// The ID was bound to another request.
    Conflict,
}

/// Durable command journal used by the independent Runtime Host.
pub struct RuntimeCommandRepository<'a> {
    db: &'a Database,
}

type Row = (String, String, String, String, Option<String>);

fn decode(
    (id, fingerprint, boot, state, response): Row,
) -> Result<RuntimeCommandRecord, StorageError> {
    let state = match (state.as_str(), response) {
        ("pending", None) => RuntimeCommandState::Pending,
        ("unknown", None) => RuntimeCommandState::Unknown,
        ("settled", Some(response)) => {
            RuntimeCommandState::Settled(serde_json::from_str(&response).map_err(|_| {
                StorageError::InvalidData("invalid persisted command response".into())
            })?)
        }
        _ => {
            return Err(StorageError::InvalidData(
                "invalid persisted command state".into(),
            ));
        }
    };
    Ok(RuntimeCommandRecord {
        command_id: CommandId::new(id),
        fingerprint,
        owner_boot_id: BootId::new(boot),
        state,
    })
}

const LOAD: &str =
    "SELECT id, fingerprint, owner_boot_id, state, response FROM runtime_commands WHERE id=?1";

impl<'a> RuntimeCommandRepository<'a> {
    /// Borrow the standalone backend.
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Bind this command ID to its exact request and grant one dispatch.
    pub async fn claim(
        &self,
        command_id: &CommandId,
        fingerprint: &str,
        boot: &BootId,
    ) -> Result<RuntimeCommandClaim, StorageError> {
        if command_id.as_str().trim().is_empty()
            || command_id.as_str().len() > 512
            || fingerprint.len() != 64
            || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(StorageError::InvalidData(
                "invalid runtime command identity".into(),
            ));
        }
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let inserted = sqlx::query(
            "INSERT INTO runtime_commands(id,fingerprint,owner_boot_id,state)
             VALUES (?1,?2,?3,'pending') ON CONFLICT(id) DO NOTHING",
        )
        .bind(command_id.as_str())
        .bind(fingerprint)
        .bind(boot.as_str())
        .execute(&mut *tx)
        .await?;
        let result = if inserted.rows_affected() == 1 {
            RuntimeCommandClaim::Claimed
        } else {
            let record = decode(
                sqlx::query_as::<_, Row>(LOAD)
                    .bind(command_id.as_str())
                    .fetch_one(&mut *tx)
                    .await?,
            )?;
            if record.fingerprint == fingerprint {
                RuntimeCommandClaim::Existing(record)
            } else {
                RuntimeCommandClaim::Conflict
            }
        };
        tx.commit().await?;
        Ok(result)
    }

    /// Persist a reply under the original boot and fingerprint. An exact retry is idempotent.
    pub async fn settle(
        &self,
        command_id: &CommandId,
        fingerprint: &str,
        boot: &BootId,
        response: &Value,
    ) -> Result<RuntimeCommandRecord, StorageError> {
        let response =
            crate::redact_json_payload_for_session("runtime command", &response.to_string(), None)?;
        if response.len() > 1024 * 1024 {
            return Err(StorageError::InvalidData(
                "runtime command response is too large".into(),
            ));
        }
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let changed: Option<Row> = sqlx::query_as(
            "UPDATE runtime_commands SET state='settled', response=?4
             WHERE id=?1 AND fingerprint=?2 AND owner_boot_id=?3 AND state='pending'
             RETURNING id, fingerprint, owner_boot_id, state, response",
        )
        .bind(command_id.as_str())
        .bind(fingerprint)
        .bind(boot.as_str())
        .bind(&response)
        .fetch_optional(&mut *tx)
        .await?;
        let row = if let Some(row) = changed {
            row
        } else {
            let row = sqlx::query_as::<_, Row>(LOAD)
                .bind(command_id.as_str())
                .fetch_optional(&mut *tx)
                .await?;
            row.filter(|(_, saved_fingerprint, saved_boot, state, saved)| {
                saved_fingerprint == fingerprint
                    && saved_boot == boot.as_str()
                    && state == "settled"
                    && saved.as_deref() == Some(response.as_str())
            })
            .ok_or_else(|| {
                StorageError::InvalidData("runtime command no longer accepts this reply".into())
            })?
        };
        let record = decode(row)?;
        tx.commit().await?;
        Ok(record)
    }

    /// Look up a durable record in this runtime.
    pub async fn get(
        &self,
        command_id: &CommandId,
    ) -> Result<Option<RuntimeCommandRecord>, StorageError> {
        sqlx::query_as::<_, Row>(LOAD)
            .bind(command_id.as_str())
            .fetch_optional(self.db.pool())
            .await?
            .map(decode)
            .transpose()
    }

    /// Mark earlier boots' pending commands unknown, after acquiring exclusive host ownership.
    pub async fn recover(&self, current_boot: &BootId) -> Result<usize, StorageError> {
        let updated = sqlx::query("UPDATE runtime_commands SET state='unknown' WHERE state='pending' AND owner_boot_id<>?1")
            .bind(current_boot.as_str()).execute(self.db.pool()).await?;
        Ok(updated.rows_affected() as usize)
    }
}
