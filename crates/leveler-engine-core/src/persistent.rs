//! Standalone composition of the same ownership, WAL, transcript and terminal stores.
use crate::{
    EngineBoot, EngineError, TaskOutcome, TurnInitiationPayload, TurnOutcome,
    envelope::{DomainEvent, EventEnvelope, EventPayload, MechanicalEvent},
    runtime_boot::{RuntimeBootLease, StateDirBootLiveness},
    runtime_identity::load_or_create_runtime_id,
};
use leveler_core::{EventId, OwnershipToken, RuntimeId, SessionId, TurnId, now};
use leveler_model::Message;
#[cfg(test)]
use leveler_model::Role;
use leveler_storage::{
    Database, EventStore, MessageRepository, MessageStore, OwnershipError, SessionInputRecord,
    SessionInputRepository, StorageError, TerminalRepository, TurnRepository, TurnStore,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

use crate::model_request::{ModelRequestRecord, storage_model_request};
use leveler_storage::ModelRequestStore;

type Result<T> = std::result::Result<T, EngineError>;

pub struct PersistentEngine {
    pub(crate) db: Database,
    dir: PathBuf,
    runtime: RuntimeId,
}

/// An execution owns its lease until settlement or abrupt abandonment.
pub struct ActiveTurn<'a> {
    engine: &'a PersistentEngine,
    lease: Arc<RuntimeBootLease>,
    token: OwnershipToken,
    session: SessionId,
    id: TurnId,
    start: Option<EventId>,
    cancellation: Arc<CancellationToken>,
}

impl PersistentEngine {
    pub async fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(StorageError::Io)?;
        let dir = dir.canonicalize().map_err(StorageError::Io)?;
        let runtime =
            load_or_create_runtime_id(&dir).map_err(|e| EngineError::Config(e.to_string()))?;
        let db = Database::connect_runtime(&dir.join("runtime.sqlite")).await?;
        Ok(Self { db, dir, runtime })
    }

    pub async fn create(&self) -> Result<SessionId> {
        Ok(self.db.create_runtime_session().await?)
    }

    pub async fn history(&self, session: &SessionId) -> Result<Vec<Message>> {
        MessageStore::load(&self.db, session)
            .await?
            .iter()
            .map(|s| Ok(serde_json::from_str(s)?))
            .collect()
    }

    /// Read the same attempt ledger after reopening a session.
    pub async fn model_requests(
        &self,
        session: &SessionId,
    ) -> Result<Vec<leveler_storage::ModelRequestRecord>> {
        Ok(ModelRequestStore::load_for_session(&self.db, session).await?)
    }

    pub async fn events(&self, session: &SessionId) -> Result<Vec<EventEnvelope>> {
        self.attach(session, 0).await
    }

    /// Read the durable suffix after a client's last acknowledged sequence.
    pub async fn attach(&self, session: &SessionId, after: i64) -> Result<Vec<EventEnvelope>> {
        if after < 0 {
            return Err(EngineError::Config("negative event cursor".into()));
        }
        EventStore::load_after(&self.db, session, after)
            .await?
            .iter()
            .enumerate()
            .map(|(i, row)| {
                if row.sequence != after + i as i64 + 1 {
                    return Err(EngineError::Corrupt("event sequence gap".into()));
                }
                Ok(EventEnvelope::decode(row)?)
            })
            .collect()
    }

    fn boot(&self, lease: &RuntimeBootLease) -> EngineBoot {
        EngineBoot {
            id: lease.id().clone(),
            liveness: Arc::new(StateDirBootLiveness::new(&self.dir)),
        }
    }

    async fn claim(&self, session: &SessionId) -> Result<(RuntimeBootLease, OwnershipToken)> {
        let lease = RuntimeBootLease::acquire(&self.dir).map_err(StorageError::Io)?;
        let boot = self.boot(&lease);
        let token = boot
            .acquire(&self.runtime, &self.db, &self.db, &self.db, session)
            .await?;
        Ok((lease, token))
    }

    pub async fn start(&self, session: &SessionId, user: Message) -> Result<ActiveTurn<'_>> {
        self.open_turn(session, Some(user)).await
    }

    /// Explicit continuation only. The caller decides how to reconcile earlier effects.
    pub async fn resume(&self, session: &SessionId) -> Result<ActiveTurn<'_>> {
        self.open_turn(session, None).await
    }

    async fn open_turn(
        &self,
        session: &SessionId,
        user: Option<Message>,
    ) -> Result<ActiveTurn<'_>> {
        let payload = user
            .as_ref()
            .map(TurnInitiationPayload::encode)
            .transpose()?;
        let lease = RuntimeBootLease::acquire(&self.dir).map_err(StorageError::Io)?;
        let (token, kind) = self
            .boot(&lease)
            .acquire_when(
                &self.runtime,
                &self.db,
                &self.db,
                &self.db,
                session,
                self.turn_kind(session, user.is_some()),
            )
            .await?;
        let row = self
            .db
            .start_owned(&token, session, kind, payload.as_deref(), now())
            .await?;
        let mut turn = ActiveTurn {
            engine: self,
            lease: Arc::new(lease),
            token,
            session: session.clone(),
            id: TurnId::new(row.id),
            start: None,
            cancellation: Arc::new(CancellationToken::new()),
        };
        turn.publish_start().await?;
        turn.deliver_pending().await?;
        if let Some(user) = user {
            turn.append(&[user]).await?;
        }
        Ok(turn)
    }

    async fn turn_kind(&self, session: &SessionId, has_user: bool) -> Result<&'static str> {
        if TurnRepository::new(&self.db)
            .pending_runtime_turn(session)
            .await?
            .is_some()
        {
            return Err(EngineError::UnclosedTerminalBoundary(
                "recover the prior execution first".into(),
            ));
        }
        let prior = self
            .db
            .load_last_by_type(session, "task_finished", None)
            .await?
            .as_ref()
            .map(EventEnvelope::decode)
            .transpose()?;
        let outcome = match prior.map(|event| event.payload) {
            Some(EventPayload::Mechanical(MechanicalEvent::TaskFinished { outcome })) => {
                Some(outcome)
            }
            None => None,
            _ => return Err(EngineError::Corrupt("task terminal event mismatch".into())),
        };
        match (has_user, outcome) {
            (_, Some(TaskOutcome::Cancelled)) => Err(EngineError::Cancelled),
            (true, _) => Ok("user"),
            (
                false,
                Some(
                    TaskOutcome::Blocked
                    | TaskOutcome::Interrupted
                    | TaskOutcome::BudgetLimited
                    | TaskOutcome::Yielded,
                ),
            ) => Ok("resume"),
            _ => Err(EngineError::Config("task is not resumable".into())),
        }
    }

    /// Repair abandoned WAL input, never redispatch a prior model or tool request.
    pub async fn recover(&self, session: &SessionId) -> Result<bool> {
        if TurnRepository::new(&self.db)
            .pending_runtime_turn(session)
            .await?
            .is_none()
        {
            return Ok(false);
        }
        let (lease, token) = self.claim(session).await?;
        let Some(row) = TurnRepository::new(&self.db)
            .pending_runtime_turn(session)
            .await?
        else {
            leveler_storage::OwnershipStore::release(&self.db, &token).await?;
            return Ok(false);
        };
        let boot = self.boot(&lease);
        if crate::ReapScope::EndedBoots.permits(&boot, &row) != Ok(true) {
            return Err(EngineError::OwnershipUnknown {
                task_id: token.task_id,
            });
        }
        leveler_storage::operation::OperationStore::recover(&self.db, &token, session).await?;
        let id = TurnId::new(&row.id);
        let history = self.events(session).await?;
        let start = history
            .iter()
            .find(|e| {
                e.turn_id.as_ref() == Some(&id)
                    && matches!(
                        e.payload,
                        EventPayload::Mechanical(MechanicalEvent::TurnStarted { .. })
                    )
            })
            .map(|e| e.id.clone());
        let mut cancelled = false;
        for event in &history {
            if let EventPayload::Mechanical(MechanicalEvent::TaskCancelRequested {
                task_id,
                turn_id,
                boot_id,
                owner_epoch,
            }) = &event.payload
                && turn_id == &id
            {
                crate::validate_recovered_cancel(
                    &token,
                    &row,
                    task_id,
                    turn_id,
                    boot_id,
                    *owner_epoch,
                )?;
                cancelled = true;
            }
        }
        let mut turn = ActiveTurn {
            engine: self,
            lease: Arc::new(lease),
            token,
            session: session.clone(),
            id,
            start,
            cancellation: Arc::new(CancellationToken::new()),
        };
        if turn.start.is_none() {
            turn.publish_start().await?;
        }
        if row.status == "running" {
            if row.kind != "resume" {
                let message =
                    TurnInitiationPayload::decode(row.payload.as_deref().ok_or_else(|| {
                        EngineError::Corrupt("missing initiating message".into())
                    })?)?;
                MessageRepository::new(&self.db)
                    .ensure_runtime_seed_owned(
                        &turn.token,
                        session,
                        &turn.id,
                        &serde_json::to_string(&message)?,
                        now(),
                    )
                    .await?;
            }
            turn.close_turn(TurnOutcome::Interrupted).await?;
        }
        turn.close_task(if cancelled {
            TaskOutcome::Cancelled
        } else {
            TaskOutcome::Interrupted
        })
        .await?;
        Ok(true)
    }
}

impl ActiveTurn<'_> {
    pub(crate) fn operations(&self) -> crate::tool_host::OperationScope {
        crate::tool_host::OperationScope::new(
            Arc::new(self.engine.db.clone()),
            self.token.clone(),
            self.session.clone(),
            self.id.clone(),
        )
    }

    /// A child signal for an in-flight operation owned by this turn.
    pub fn cancellation(&self) -> CancellationToken {
        self.cancellation.child_token()
    }

    async fn publish_start(&mut self) -> Result<()> {
        let event = self
            .persist(EventPayload::Mechanical(MechanicalEvent::TurnStarted {
                turn_id: self.id.clone(),
            }))
            .await?;
        self.start = Some(event.id);
        Ok(())
    }

    pub fn ownership_fence(&self) -> crate::OwnershipFence {
        let mut fence =
            crate::OwnershipFence::new(Arc::new(self.engine.db.clone()), self.token.clone());
        fence.turn_lifetime = Some(Arc::downgrade(&self.cancellation));
        fence
    }

    pub fn id(&self) -> &TurnId {
        &self.id
    }

    /// Record an observed provider attempt against this turn's durable identity.
    pub async fn record_model_request(&self, record: &ModelRequestRecord) -> Result<()> {
        let mut row = storage_model_request(record, &self.session);
        row.turn_id = Some(self.id.to_string());
        if row.budget_scope.is_none() {
            row.budget_scope = Some(self.id.to_string());
        }
        // The normalized usage counter cannot distinguish a reported zero
        // cache hit from a provider that omitted the cache breakdown.
        row.cached_input_tokens =
            (record.usage.cached_input_tokens > 0).then_some(record.usage.cached_input_tokens);
        Ok(ModelRequestStore::insert(&self.engine.db, &row).await?)
    }

    pub async fn append(&self, messages: &[Message]) -> Result<()> {
        let payloads = messages
            .iter()
            .map(serde_json::to_string)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        self.engine
            .db
            .append_in_turn_owned(&self.token, &self.session, &self.id, &payloads, now())
            .await?;
        Ok(())
    }

    /// Admit a steer and return the durable receipt for this input identity.
    pub async fn steer(&self, id: &str, text: &str) -> Result<SessionInputRecord> {
        Ok(SessionInputRepository::new(&self.engine.db)
            .admit(id, &self.session, Some(&self.id), text, now())
            .await?)
    }

    pub async fn deliver_pending(&self) -> Result<()> {
        let db = &self.engine.db;
        for input in SessionInputRepository::new(db)
            .pending(&self.session)
            .await?
        {
            let payload = serde_json::to_string(&Message::user_input(input.content))?;
            db.append_input_in_turn_owned(
                &self.token,
                &self.session,
                &self.id,
                &input.id,
                &payload,
                now(),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn cancel(&self) -> Result<bool> {
        let db = self.engine.db.clone();
        let session = self.session.clone();
        let token = self.token.clone();
        let cancellation = self.cancellation.as_ref().clone();
        let lease = Arc::clone(&self.lease);
        // SQLite can commit even if the caller stops waiting for the reply.
        // Keep this boot live until the worker has propagated the durable result.
        Ok(tokio::spawn(async move {
            let _lease = lease;
            let accepted = TerminalRepository::new(&db)
                .request_task_cancel(&token, &session)
                .await?;
            if accepted {
                cancellation.cancel();
            }
            Ok::<_, OwnershipError>(accepted)
        })
        .await
        .map_err(|error| EngineError::Execution {
            detail: format!("cancellation worker failed: {error}"),
            model: None,
        })??)
    }

    async fn persist(&self, event: EventPayload) -> Result<EventEnvelope> {
        let (tag, payload) = event.encode(self.start.as_ref(), self.start.as_ref())?;
        let row = self
            .engine
            .db
            .append_owned(
                &self.token,
                &self.session,
                Some(&self.id),
                tag,
                &payload,
                now(),
            )
            .await?;
        Ok(EventEnvelope::decode(&row)?)
    }

    pub async fn emit(&self, event: DomainEvent) -> Result<EventEnvelope> {
        self.persist(EventPayload::Domain(event)).await
    }

    async fn close_turn(&self, outcome: TurnOutcome) -> Result<()> {
        TerminalRepository::new(&self.engine.db)
            .finish_runtime_turn(
                &self.token,
                &self.session,
                &self.id,
                self.start.as_ref(),
                outcome,
            )
            .await?;
        Ok(())
    }

    async fn close_task(&self, outcome: TaskOutcome) -> Result<()> {
        TerminalRepository::new(&self.engine.db)
            .finish_runtime_task(&self.token, &self.session, self.start.as_ref(), outcome)
            .await?;
        Ok(())
    }

    pub async fn finish(self, outcome: TaskOutcome) -> Result<()> {
        let result = self
            .close_turn(match outcome {
                TaskOutcome::Failed => TurnOutcome::Failed,
                TaskOutcome::Cancelled | TaskOutcome::Interrupted => TurnOutcome::Interrupted,
                _ => TurnOutcome::Completed,
            })
            .await;
        match result {
            Err(EngineError::Ownership(OwnershipError::CancelRequested)) => {
                self.close_turn(TurnOutcome::Interrupted).await?;
                self.close_task(TaskOutcome::Cancelled).await
            }
            Ok(()) => match self.close_task(outcome).await {
                Err(EngineError::Ownership(OwnershipError::CancelRequested)) => {
                    self.close_task(TaskOutcome::Cancelled).await
                }
                result => result,
            },
            Err(e) => Err(e),
        }
    }
}

impl Drop for ActiveTurn<'_> {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_between_turn_and_task_commit_remains_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        let engine = PersistentEngine::open(dir.path()).await.unwrap();
        let session = engine.create().await.unwrap();
        let turn = engine
            .start(&session, Message::text(Role::User, "run"))
            .await
            .unwrap();
        turn.close_turn(TurnOutcome::Completed).await.unwrap();
        drop(turn);
        assert!(engine.recover(&session).await.unwrap());
        let events = engine.events(&session).await.unwrap();
        assert_eq!(events.len(), 3);
        assert!(matches!(
            events[2].payload,
            EventPayload::Mechanical(MechanicalEvent::TaskFinished {
                outcome: TaskOutcome::Interrupted
            })
        ));
    }

    #[tokio::test]
    async fn crash_after_wal_before_event_restores_a_single_start_and_seed() {
        let dir = tempfile::tempdir().unwrap();
        let engine = PersistentEngine::open(dir.path()).await.unwrap();
        let session = engine.create().await.unwrap();
        let (lease, token) = engine.claim(&session).await.unwrap();
        let user = Message::text(Role::User, "before dispatch");
        let payload = TurnInitiationPayload::encode(&user).unwrap();
        engine
            .db
            .start_owned(&token, &session, "user", Some(&payload), now())
            .await
            .unwrap();
        drop(lease);
        assert!(engine.recover(&session).await.unwrap());
        assert!(!engine.recover(&session).await.unwrap());
        assert_eq!(engine.history(&session).await.unwrap(), [user]);
        let rows = engine.events(&session).await.unwrap();
        assert!(matches!(
            rows[0].payload,
            EventPayload::Mechanical(MechanicalEvent::TurnStarted { .. })
        ));
        assert_eq!(rows[1].causation_id.as_ref(), Some(&rows[0].id));
    }

    #[tokio::test]
    async fn cancellation_survives_interruption_before_task_commit() {
        let dir = tempfile::tempdir().unwrap();
        let engine = PersistentEngine::open(dir.path()).await.unwrap();
        let session = engine.create().await.unwrap();
        let turn = engine
            .start(&session, Message::text(Role::User, "cancel"))
            .await
            .unwrap();
        assert!(turn.cancel().await.unwrap());
        turn.close_turn(TurnOutcome::Interrupted).await.unwrap();
        drop(turn);
        assert!(engine.recover(&session).await.unwrap());
        let rows = engine.events(&session).await.unwrap();
        assert!(matches!(
            rows.last().unwrap().payload,
            EventPayload::Mechanical(MechanicalEvent::TaskFinished {
                outcome: TaskOutcome::Cancelled
            })
        ));
    }
}
