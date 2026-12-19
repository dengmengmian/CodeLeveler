//! Durable dispatch authority for external effects in either SQLite backend.

use async_trait::async_trait;
use leveler_core::{
    BootId, OwnerEpoch, OwnershipToken, RuntimeId, SessionId, TaskId, Timestamp, TurnId,
};
use sqlx::{Sqlite, Transaction};

use crate::{Database, StorageError};

/// The immutable identity and externally relevant binding of one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationKey {
    /// Runtime-assigned operation identity.
    pub id: String,
    /// Owning session.
    pub session_id: SessionId,
    /// Turn that owns the operation.
    pub turn_id: TurnId,
    /// Unique logical command identity within the session.
    pub command_id: String,
    /// Invocation supplied by the calling protocol.
    pub call_id: String,
    /// Runtime-validated actor reference.
    pub actor: String,
    /// The run or model-request occurrence that produced the invocation.
    pub run_id: String,
    /// Authority action identifier.
    pub action: String,
    /// Policy admission type or approval source for this request.
    pub admission: String,
    /// SHA-256 of the Authority's resolved resource identity.
    pub resource_hash: String,
    /// SHA-256 of the resolved execution binding.
    pub fingerprint: String,
    /// Policy or authority generation of the binding.
    pub generation: u64,
    /// The attempt defined by the caller's execution protocol.
    pub attempt: u32,
}

/// Authoritative outcome of a completed operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationOutcome {
    /// Authority evidence confirms the effect.
    Applied,
    /// Authority confirmed the invocation ran, without a claim about its effects.
    Executed,
    /// Authority evidence confirms the dispatched operation caused no effect.
    NoEffect,
    /// Admission was refused before the operation was dispatched.
    Denied,
    /// Cancellation prevented dispatch.
    CancelledBeforeDispatch,
}

/// Outcome with a reference to its authority evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationResult {
    /// The confirmed outcome.
    pub outcome: OperationOutcome,
    /// Bounded authority evidence reference, excluding raw tool output.
    pub evidence: String,
}

/// Durable lifecycle of one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationState {
    /// Bound to the request, but it has no permission to dispatch yet.
    Prepared,
    /// One worker was allowed to dispatch and has not recorded its outcome.
    Dispatching,
    /// The operation has durable authority evidence.
    Settled(OperationResult),
    /// The execution might have affected an external resource. Never replay it.
    Unresolved,
}

/// The persisted identity, original owning generation, and lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// Immutable invocation binding.
    pub key: OperationKey,
    /// Task that originally owned the operation.
    pub task_id: TaskId,
    /// Runtime that prepared the operation.
    pub owner_runtime_id: RuntimeId,
    /// Boot that prepared the operation.
    pub owner_boot_id: BootId,
    /// Original fencing epoch.
    pub owner_epoch: OwnerEpoch,
    /// Latest durable state.
    pub state: OperationState,
    /// When the invocation identity was prepared.
    pub created_at: Timestamp,
    /// When the lifecycle last changed.
    pub updated_at: Timestamp,
    /// When the sole dispatch permission committed.
    pub dispatched_at: Option<Timestamp>,
}

/// Result of claiming the right to dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchClaim {
    /// This call won the durable claim and may invoke Authority once.
    Acquired,
    /// The operation exists in a later state. Do not dispatch.
    Existing(Box<Operation>),
}

/// Rejections of a durable operation transition.
#[derive(Debug, thiserror::Error)]
pub enum OperationError {
    /// Underlying database error.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The task/epoch no longer authorizes this write.
    #[error("operation ownership is stale")]
    StaleOwnership,
    /// The Turn is closed, belongs to another session, or belongs to another boot.
    #[error("operation is not bound to a live turn of this boot")]
    InvalidTurn,
    /// A durable cancellation prevents a new effect.
    #[error("durable task cancellation prevents dispatch")]
    Cancelled,
    /// An identical preparation is already durable. Never repeat approval.
    #[error("operation was already prepared")]
    AlreadyPrepared,
    /// An ID or command is bound to a different invocation.
    #[error("operation identity conflicts with an existing binding")]
    Conflict,
    /// There is no preparation for this invocation.
    #[error("operation has not been prepared")]
    NotPrepared,
    /// The transition disagrees with the stored lifecycle.
    #[error("operation transition conflicts with the durable lifecycle")]
    InvalidTransition,
    /// A supplied value failed the ledger's bounded input contract.
    #[error("invalid operation {0}")]
    InvalidInput(&'static str),
}

impl From<sqlx::Error> for OperationError {
    fn from(error: sqlx::Error) -> Self {
        StorageError::from(error).into()
    }
}

/// Mechanical write barriers for dispatch and effect settlement.
#[async_trait]
pub trait OperationStore: Send + Sync {
    /// Prepare an immutable invocation. Identical re-entry returns AlreadyPrepared.
    async fn prepare(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
    ) -> Result<Operation, OperationError>;

    /// Grant Authority dispatch exactly once, after admission is durable.
    async fn begin_dispatch(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
    ) -> Result<DispatchClaim, OperationError>;

    /// Write authority evidence under the original owner. Repeating the same result is idempotent.
    async fn settle(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
        result: &OperationResult,
    ) -> Result<Operation, OperationError>;

    /// Record uncertainty about a dispatched effect while this owner is still live.
    async fn mark_unknown(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
    ) -> Result<Operation, OperationError>;

    /// Read an operation scoped to the supplied session.
    async fn get(
        &self,
        session_id: &SessionId,
        id: &str,
    ) -> Result<Option<Operation>, OperationError>;

    /// Mark earlier generations' outstanding dispatches unresolved. Call only after safe boot takeover.
    async fn recover(
        &self,
        token: &OwnershipToken,
        session_id: &SessionId,
    ) -> Result<Vec<Operation>, OperationError>;
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    session_id: String,
    task_id: String,
    turn_id: String,
    command_id: String,
    call_id: String,
    actor: String,
    run_id: String,
    action: String,
    admission: String,
    resource_hash: String,
    fingerprint: String,
    generation: i64,
    attempt: i64,
    owner_runtime_id: String,
    owner_boot_id: String,
    owner_epoch: i64,
    state: String,
    outcome: Option<String>,
    evidence: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    dispatched_at: Option<Timestamp>,
}

impl OperationOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Executed => "executed",
            Self::NoEffect => "no_effect",
            Self::Denied => "denied",
            Self::CancelledBeforeDispatch => "cancelled_before_dispatch",
        }
    }

    fn from_str(value: &str) -> Result<Self, StorageError> {
        match value {
            "applied" => Ok(Self::Applied),
            "executed" => Ok(Self::Executed),
            "no_effect" => Ok(Self::NoEffect),
            "denied" => Ok(Self::Denied),
            "cancelled_before_dispatch" => Ok(Self::CancelledBeforeDispatch),
            _ => Err(StorageError::InvalidData(
                "unknown operation outcome".into(),
            )),
        }
    }
}

impl TryFrom<Row> for Operation {
    type Error = StorageError;

    fn try_from(row: Row) -> Result<Self, Self::Error> {
        let state = match (row.state.as_str(), row.outcome, row.evidence) {
            ("prepared", None, None) => OperationState::Prepared,
            ("dispatching", None, None) => OperationState::Dispatching,
            ("unresolved", None, None) => OperationState::Unresolved,
            ("settled", Some(outcome), Some(evidence)) => {
                OperationState::Settled(OperationResult {
                    outcome: OperationOutcome::from_str(&outcome)?,
                    evidence,
                })
            }
            _ => return Err(StorageError::InvalidData("invalid operation state".into())),
        };
        Ok(Self {
            key: OperationKey {
                id: row.id,
                session_id: SessionId::new(row.session_id),
                turn_id: TurnId::new(row.turn_id),
                command_id: row.command_id,
                call_id: row.call_id,
                actor: row.actor,
                run_id: row.run_id,
                action: row.action,
                admission: row.admission,
                resource_hash: row.resource_hash,
                fingerprint: row.fingerprint,
                generation: row.generation.try_into().map_err(|_| {
                    StorageError::InvalidData("invalid operation generation".into())
                })?,
                attempt: row
                    .attempt
                    .try_into()
                    .map_err(|_| StorageError::InvalidData("invalid operation attempt".into()))?,
            },
            task_id: TaskId::new(row.task_id),
            owner_runtime_id: RuntimeId::new(row.owner_runtime_id),
            owner_boot_id: BootId::new(row.owner_boot_id),
            owner_epoch: OwnerEpoch::new(
                row.owner_epoch.try_into().map_err(|_| {
                    StorageError::InvalidData("invalid operation owner epoch".into())
                })?,
            ),
            state,
            created_at: row.created_at,
            updated_at: row.updated_at,
            dispatched_at: row.dispatched_at,
        })
    }
}

impl OperationKey {
    fn validate(&self) -> Result<i64, OperationError> {
        for (name, value) in [
            ("id", self.id.as_str()),
            ("command_id", &self.command_id),
            ("call_id", &self.call_id),
            ("actor", &self.actor),
            ("run_id", &self.run_id),
            ("action", &self.action),
            ("admission", &self.admission),
        ] {
            if value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
                return Err(OperationError::InvalidInput(name));
            }
        }
        for (name, value) in [
            ("resource_hash", &self.resource_hash),
            ("fingerprint", &self.fingerprint),
        ] {
            if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(OperationError::InvalidInput(name));
            }
        }
        self.generation
            .try_into()
            .map_err(|_| OperationError::InvalidInput("generation"))
    }
}

type Writer<'a> = Transaction<'a, Sqlite>;

/// Close operations inside the terminal's already ownership-checked transaction.
pub(crate) async fn close_turn_operations(
    tx: &mut Writer<'_>,
    token: &OwnershipToken,
    session_id: &SessionId,
    turn_id: &TurnId,
    now: Timestamp,
) -> Result<(), StorageError> {
    // A prepared operation never obtained dispatch permission. Once granted,
    // the terminal alone cannot establish whether the effect took place.
    sqlx::query(
        "UPDATE operations SET
            state=CASE state WHEN 'prepared' THEN 'settled' ELSE 'unresolved' END,
            outcome=CASE state WHEN 'prepared' THEN 'cancelled_before_dispatch' END,
            evidence=CASE state WHEN 'prepared' THEN 'runtime:turn-closed-before-dispatch' END,
            updated_at=?5
         WHERE session_id=?1 AND task_id=?2 AND turn_id=?3
            AND owner_boot_id=(SELECT owner_boot_id FROM turns WHERE id=?3 AND session_id=?1)
            AND (owner_epoch<?4 OR (owner_epoch=?4 AND owner_boot_id=?6 AND owner_runtime_id=?7))
            AND state IN ('prepared', 'dispatching')",
    )
    .bind(session_id.as_str())
    .bind(token.task_id.as_str())
    .bind(turn_id.as_str())
    .bind(token.owner_epoch.get() as i64)
    .bind(now)
    .bind(token.boot_id.as_str())
    .bind(token.runtime_id.as_str())
    .execute(&mut **tx)
    .await
    .map_err(|error| StorageError::during("close turn operations", error))?;
    Ok(())
}

async fn ensure_owner(
    tx: &mut Writer<'_>,
    token: &OwnershipToken,
    session_id: &SessionId,
) -> Result<(), OperationError> {
    if !crate::terminal_repo::owner_current_in_tx(tx, token, session_id).await? {
        return Err(OperationError::StaleOwnership);
    }
    Ok(())
}

async fn ensure_turn(
    tx: &mut Writer<'_>,
    token: &OwnershipToken,
    key: &OperationKey,
) -> Result<(), OperationError> {
    ensure_owner(tx, token, &key.session_id).await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND owner_boot_id=?3 AND status='running')",
    )
    .bind(key.turn_id.as_str())
    .bind(key.session_id.as_str())
    .bind(token.boot_id.as_str())
    .fetch_one(&mut **tx)
    .await?;
    if !live {
        return Err(OperationError::InvalidTurn);
    }
    Ok(())
}

async fn check_cancellation(tx: &mut Writer<'_>, key: &OperationKey) -> Result<(), OperationError> {
    let requested: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND turn_id=?2 AND type='task_cancel_requested')",
    )
    .bind(key.session_id.as_str())
    .bind(key.turn_id.as_str())
    .fetch_one(&mut **tx)
    .await?;
    if requested {
        return Err(OperationError::Cancelled);
    }
    Ok(())
}

async fn owned_operation(
    tx: &mut Writer<'_>,
    token: &OwnershipToken,
    key: &OperationKey,
) -> Result<Operation, OperationError> {
    ensure_turn(tx, token, key).await?;
    let row: Row = sqlx::query_as("SELECT * FROM operations WHERE id=?1")
        .bind(&key.id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(OperationError::NotPrepared)?;
    let operation = Operation::try_from(row)?;
    if operation.key != *key {
        return Err(OperationError::Conflict);
    }
    if operation.task_id != token.task_id
        || operation.owner_runtime_id != token.runtime_id
        || operation.owner_boot_id != token.boot_id
        || operation.owner_epoch != token.owner_epoch
    {
        return Err(OperationError::StaleOwnership);
    }
    Ok(operation)
}

#[async_trait]
impl<T: AsRef<Database> + Send + Sync> OperationStore for T {
    async fn prepare(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
    ) -> Result<Operation, OperationError> {
        let generation = key.validate()?;
        let mut tx = self.as_ref().pool().begin_with("BEGIN IMMEDIATE").await?;
        ensure_turn(&mut tx, token, key).await?;
        check_cancellation(&mut tx, key).await?;
        let now = leveler_core::now();
        let row: Option<Row> = sqlx::query_as(
            "INSERT INTO operations (
                id, session_id, task_id, turn_id, command_id, call_id, actor, run_id,
                action, admission, resource_hash, fingerprint, generation, attempt, owner_runtime_id,
                owner_boot_id, owner_epoch, state, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                'prepared', ?18, ?18
            ) ON CONFLICT DO NOTHING RETURNING *",
        )
        .bind(&key.id)
        .bind(key.session_id.as_str())
        .bind(token.task_id.as_str())
        .bind(key.turn_id.as_str())
        .bind(&key.command_id)
        .bind(&key.call_id)
        .bind(&key.actor)
        .bind(&key.run_id)
        .bind(&key.action)
        .bind(&key.admission)
        .bind(&key.resource_hash)
        .bind(&key.fingerprint)
        .bind(generation)
        .bind(i64::from(key.attempt))
        .bind(token.runtime_id.as_str())
        .bind(token.boot_id.as_str())
        .bind(token.owner_epoch.get() as i64)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            let existing: Option<Row> = sqlx::query_as("SELECT * FROM operations WHERE id=?1")
                .bind(&key.id)
                .fetch_optional(&mut *tx)
                .await?;
            if existing
                .map(Operation::try_from)
                .transpose()?
                .is_some_and(|operation| operation.key == *key)
            {
                return Err(OperationError::AlreadyPrepared);
            }
            return Err(OperationError::Conflict);
        };
        let operation = Operation::try_from(row)?;
        tx.commit().await?;
        Ok(operation)
    }

    async fn begin_dispatch(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
    ) -> Result<DispatchClaim, OperationError> {
        let mut tx = self.as_ref().pool().begin_with("BEGIN IMMEDIATE").await?;
        let operation = owned_operation(&mut tx, token, key).await?;
        if operation.state != OperationState::Prepared {
            tx.commit().await?;
            return Ok(DispatchClaim::Existing(Box::new(operation)));
        }
        check_cancellation(&mut tx, key).await?;
        let changed = sqlx::query(
            "UPDATE operations SET state='dispatching', dispatched_at=?2, updated_at=?2
             WHERE id=?1 AND state='prepared'",
        )
        .bind(&key.id)
        .bind(leveler_core::now())
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(OperationError::InvalidTransition);
        }
        tx.commit().await?;
        Ok(DispatchClaim::Acquired)
    }

    async fn settle(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
        result: &OperationResult,
    ) -> Result<Operation, OperationError> {
        if result.evidence.trim().is_empty()
            || result.evidence.len() > 1024
            || result.evidence.chars().any(char::is_control)
        {
            return Err(OperationError::InvalidInput("evidence"));
        }
        let evidence = serde_json::to_string(&result.evidence)
            .map_err(|_| OperationError::InvalidInput("evidence"))?;
        let evidence = crate::redact_json_payload_for_session(
            "operation evidence",
            &evidence,
            Some(key.session_id.as_str()),
        )?;
        let result = OperationResult {
            outcome: result.outcome,
            evidence: serde_json::from_str(&evidence).map_err(|_| {
                StorageError::InvalidData("invalid redacted operation evidence".into())
            })?,
        };
        let mut tx = self.as_ref().pool().begin_with("BEGIN IMMEDIATE").await?;
        let operation = owned_operation(&mut tx, token, key).await?;
        let from = match (&operation.state, result.outcome) {
            (OperationState::Settled(existing), _) if *existing == result => {
                tx.commit().await?;
                return Ok(operation);
            }
            (
                OperationState::Prepared,
                OperationOutcome::Denied | OperationOutcome::CancelledBeforeDispatch,
            ) => "prepared",
            (
                OperationState::Dispatching,
                OperationOutcome::Applied | OperationOutcome::Executed | OperationOutcome::NoEffect,
            ) => "dispatching",
            _ => return Err(OperationError::InvalidTransition),
        };
        let row: Row = sqlx::query_as(
            "UPDATE operations SET state='settled', outcome=?2, evidence=?3, updated_at=?4
             WHERE id=?1 AND state=?5 RETURNING *",
        )
        .bind(&key.id)
        .bind(result.outcome.as_str())
        .bind(&result.evidence)
        .bind(leveler_core::now())
        .bind(from)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(OperationError::InvalidTransition)?;
        let operation = Operation::try_from(row)?;
        tx.commit().await?;
        Ok(operation)
    }

    async fn mark_unknown(
        &self,
        token: &OwnershipToken,
        key: &OperationKey,
    ) -> Result<Operation, OperationError> {
        let mut tx = self.as_ref().pool().begin_with("BEGIN IMMEDIATE").await?;
        let operation = owned_operation(&mut tx, token, key).await?;
        if operation.state == OperationState::Unresolved {
            tx.commit().await?;
            return Ok(operation);
        }
        let row: Row = sqlx::query_as(
            "UPDATE operations SET state='unresolved', updated_at=?2
             WHERE id=?1 AND state='dispatching' RETURNING *",
        )
        .bind(&key.id)
        .bind(leveler_core::now())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(OperationError::InvalidTransition)?;
        let operation = Operation::try_from(row)?;
        tx.commit().await?;
        Ok(operation)
    }

    async fn get(
        &self,
        session_id: &SessionId,
        id: &str,
    ) -> Result<Option<Operation>, OperationError> {
        let row: Option<Row> =
            sqlx::query_as("SELECT * FROM operations WHERE session_id=?1 AND id=?2")
                .bind(session_id.as_str())
                .bind(id)
                .fetch_optional(self.as_ref().pool())
                .await?;
        Ok(row.map(Operation::try_from).transpose()?)
    }

    async fn recover(
        &self,
        token: &OwnershipToken,
        session_id: &SessionId,
    ) -> Result<Vec<Operation>, OperationError> {
        let mut tx = self.as_ref().pool().begin_with("BEGIN IMMEDIATE").await?;
        ensure_owner(&mut tx, token, session_id).await?;
        let rows: Vec<Row> = sqlx::query_as(
            "UPDATE operations SET state='unresolved', updated_at=?5
             WHERE session_id=?1 AND task_id=?2 AND owner_boot_id<>?3 AND owner_epoch<?4
                 AND state='dispatching' RETURNING *",
        )
        .bind(session_id.as_str())
        .bind(token.task_id.as_str())
        .bind(token.boot_id.as_str())
        .bind(token.owner_epoch.get() as i64)
        .bind(leveler_core::now())
        .fetch_all(&mut *tx)
        .await?;
        let mut operations = rows
            .into_iter()
            .map(Operation::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        operations.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.key.id.cmp(&b.key.id))
        });
        tx.commit().await?;
        Ok(operations)
    }
}
