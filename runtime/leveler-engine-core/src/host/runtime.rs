use super::{
    CommandReceipt, CommandRequest, HostCommand, HostError, HostHandler, HostInteractions,
    PendingInteraction, SessionSnapshot, decode_events,
    interactions::{InteractionAnswer, InteractionNotice},
    valid_event_page,
};
use crate::{
    ActiveTurn, EngineError, Runtime, RuntimeDomain, TaskOutcome,
    envelope::{DomainEvent, EventEnvelope},
};
use async_trait::async_trait;
use fs2::FileExt;
use leveler_core::{BootId, CommandId, SessionId, TaskId, TurnId};
use leveler_lifecycle::SessionStatus;
use leveler_model::Message;
use leveler_storage::{
    Database, EventRecord, EventRepository, MessageRepository, OwnershipStore, RuntimeCommandClaim,
    RuntimeCommandRepository, RuntimeCommandState, TaskStore, TurnRepository,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    sync::Arc,
};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MAX_ACTIVE: usize = 16;
const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;

/// The control adapter shared by library embedding and authenticated IPC.
#[derive(Clone)]
pub struct RuntimeHost {
    inner: Arc<RuntimeHostInner>,
}

struct RuntimeHostInner {
    runtime: Arc<Runtime>,
    domain: Arc<dyn RuntimeDomain>,
    interactions: HostInteractions,
    boot: BootId,
    control_lease: Mutex<Option<File>>,
    commands: Mutex<()>,
    active: Mutex<HashMap<SessionId, Running>>,
    tasks: TaskTracker,
    stop: CancellationToken,
}

#[derive(Clone)]
struct Running {
    turn: TurnId,
    generation: u64,
    requests: mpsc::Sender<Control>,
}

enum Control {
    Steer {
        id: CommandId,
        text: String,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    Cancel {
        reply: oneshot::Sender<Result<(), HostError>>,
    },
}

struct SessionState {
    task: TaskId,
    turn: Option<TurnId>,
    generation: u64,
    status: SessionStatus,
}

impl RuntimeHost {
    pub fn new(
        runtime: Arc<Runtime>,
        domain: Arc<dyn RuntimeDomain>,
        interactions: HostInteractions,
    ) -> Self {
        Self {
            inner: Arc::new(RuntimeHostInner {
                runtime,
                domain,
                interactions,
                boot: BootId::generate(),
                control_lease: Mutex::new(None),
                commands: Mutex::new(()),
                active: Mutex::new(HashMap::new()),
                tasks: TaskTracker::new(),
                stop: CancellationToken::new(),
            }),
        }
    }

    pub async fn command(&self, request: CommandRequest) -> Result<CommandReceipt, HostError> {
        HostHandler::command(self, request).await
    }

    pub async fn snapshot(&self, session: &SessionId) -> Result<SessionSnapshot, HostError> {
        HostHandler::snapshot(self, session).await
    }

    pub async fn events(
        &self,
        session: &SessionId,
        after: i64,
        limit: u32,
    ) -> Result<Vec<EventEnvelope>, HostError> {
        decode_events(
            self.event_rows(session, after, limit).await?,
            session,
            after,
        )
    }

    pub async fn shutdown(&self) -> Result<(), HostError> {
        HostHandler::shutdown(self).await
    }

    fn db(&self) -> &Database {
        &self.inner.runtime.engine.db
    }

    async fn ensure_started(&self) -> Result<(), HostError> {
        let mut lease = self.inner.control_lease.lock().await;
        if self.inner.stop.is_cancelled() {
            return Err(HostError::Transport);
        }
        if lease.is_some() {
            return Ok(());
        }
        // A separate control lease protects the same database even if two
        // adapters are accidentally pointed at it through different sockets.
        let hold = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(
                self.inner
                    .runtime
                    .engine
                    .state_dir()
                    .join("host-control.lock"),
            )
            .map_err(|_| HostError::Persistence)?;
        FileExt::try_lock_exclusive(&hold).map_err(|error| {
            if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
                HostError::AlreadyRunning
            } else {
                HostError::Persistence
            }
        })?;
        RuntimeCommandRepository::new(self.db())
            .recover(&self.inner.boot)
            .await
            .map_err(|_| HostError::Persistence)?;
        for (session, status) in self
            .db()
            .list_runtime_sessions()
            .await
            .map_err(|_| HostError::Persistence)?
        {
            if status == SessionStatus::Running {
                self.inner
                    .runtime
                    .engine
                    .recover(&session)
                    .await
                    .map_err(engine_error)?;
            }
        }
        *lease = Some(hold);
        Ok(())
    }

    async fn session_state(&self, session: &SessionId) -> Result<SessionState, HostError> {
        let db = self.db();
        let status = db
            .runtime_session_status(session)
            .await
            .map_err(|_| HostError::Persistence)?
            .ok_or(HostError::NotFound)?;
        let task = TaskStore::task_for_session(db, session)
            .await
            .map_err(|_| HostError::Persistence)?
            .ok_or(HostError::Persistence)?;
        let generation = OwnershipStore::current(db, &task)
            .await
            .map_err(|_| HostError::Persistence)?
            .ok_or(HostError::Persistence)?
            .epoch
            .get();
        let turn = if let Some(active) = self.inner.active.lock().await.get(session) {
            Some(active.turn.clone())
        } else {
            TurnRepository::new(db)
                .latest_settled(session)
                .await
                .map_err(|_| HostError::Persistence)?
                .map(|row| TurnId::new(row.id))
        };
        Ok(SessionState {
            task,
            turn,
            generation,
            status,
        })
    }

    async fn execute(&self, request: CommandRequest) -> Result<CommandReceipt, HostError> {
        let _serial = self.inner.commands.lock().await;
        if self.inner.stop.is_cancelled() {
            return Err(HostError::Transport);
        }
        let fingerprint = serde_json::to_vec(&request).map_err(|_| HostError::InvalidRequest)?;
        let fingerprint = format!("{:x}", Sha256::digest(&fingerprint));
        let repo = RuntimeCommandRepository::new(self.db());
        let id = request.command_id.clone();
        match repo
            .claim(&id, &fingerprint, &self.inner.boot)
            .await
            .map_err(|_| HostError::Persistence)?
        {
            RuntimeCommandClaim::Conflict => return Err(HostError::CommandConflict),
            RuntimeCommandClaim::Existing(record) => {
                return match record.state {
                    RuntimeCommandState::Settled(result) => {
                        serde_json::from_value(result).map_err(|_| HostError::Persistence)?
                    }
                    RuntimeCommandState::Pending => Err(HostError::Busy),
                    RuntimeCommandState::Unknown => Err(HostError::OutcomeUnknown),
                };
            }
            RuntimeCommandClaim::Claimed => {}
        }
        let result = self.execute_new(request).await;
        let stored = serde_json::to_value(&result).map_err(|_| HostError::OutcomeUnknown)?;
        repo.settle(&id, &fingerprint, &self.inner.boot, &stored)
            .await
            .map_err(|_| HostError::OutcomeUnknown)?;
        result
    }

    async fn execute_new(&self, request: CommandRequest) -> Result<CommandReceipt, HostError> {
        let CommandRequest {
            command_id,
            expected_generation,
            command,
        } = request;
        if matches!(&command, HostCommand::Create) {
            if expected_generation.is_some() {
                return Err(HostError::InvalidRequest);
            }
            let session_id = self
                .inner
                .runtime
                .engine
                .create()
                .await
                .map_err(engine_error)?;
            return Ok(CommandReceipt {
                command_id,
                session_id,
                turn_id: None,
                generation: 0,
            });
        }
        let session_id = command.session().unwrap().clone();
        let state = self.session_state(&session_id).await?;
        if expected_generation.is_none()
            && matches!(
                &command,
                HostCommand::Steer { .. } | HostCommand::Cancel { .. }
            )
        {
            return Err(HostError::InvalidRequest);
        }
        if expected_generation.is_some_and(|generation| state.generation != generation) {
            return Err(HostError::StaleGeneration);
        }
        let running = match command {
            HostCommand::Send { text, .. } => self.start_turn(&session_id, Some(text)).await?,
            HostCommand::Resume { .. } => self.start_turn(&session_id, None).await?,
            command => {
                let active = self
                    .inner
                    .active
                    .lock()
                    .await
                    .get(&session_id)
                    .cloned()
                    .ok_or(HostError::NotActive)?;
                match command {
                    HostCommand::Steer { text, .. } => {
                        let (reply, response) = oneshot::channel();
                        active
                            .requests
                            .send(Control::Steer {
                                id: command_id.clone(),
                                text,
                                reply,
                            })
                            .await
                            .map_err(|_| HostError::NotActive)?;
                        response.await.map_err(|_| HostError::OutcomeUnknown)??;
                    }
                    HostCommand::Cancel { .. } => {
                        let (reply, response) = oneshot::channel();
                        active
                            .requests
                            .send(Control::Cancel { reply })
                            .await
                            .map_err(|_| HostError::NotActive)?;
                        response.await.map_err(|_| HostError::OutcomeUnknown)??;
                    }
                    HostCommand::ApprovalAnswer {
                        interaction_id,
                        allow,
                        ..
                    } => self.inner.interactions.answer(
                        &session_id,
                        &interaction_id,
                        InteractionAnswer::Approval(allow),
                    )?,
                    HostCommand::ClarificationAnswer {
                        interaction_id,
                        answer,
                        ..
                    } => self.inner.interactions.answer(
                        &session_id,
                        &interaction_id,
                        InteractionAnswer::Clarification(answer),
                    )?,
                    _ => unreachable!("start and create commands were handled above"),
                }
                active
            }
        };
        Ok(CommandReceipt {
            command_id,
            session_id,
            turn_id: Some(running.turn),
            generation: running.generation,
        })
    }

    async fn start_turn(
        &self,
        session: &SessionId,
        user: Option<String>,
    ) -> Result<Running, HostError> {
        let active = self.inner.active.lock().await;
        if active.len() >= MAX_ACTIVE || active.contains_key(session) {
            return Err(HostError::Busy);
        }
        drop(active);
        if self
            .db()
            .has_unresolved_runtime_operations(session)
            .await
            .map_err(|_| HostError::Persistence)?
        {
            return Err(HostError::OutcomeUnknown);
        }
        if self
            .db()
            .has_unprojected_effects(session)
            .await
            .map_err(|_| HostError::Persistence)?
        {
            return Err(HostError::UnprojectedEffects);
        }
        let (ready, started) = oneshot::channel();
        let (run, admitted) = oneshot::channel();
        let (requests, controls) = mpsc::channel(8);
        let runtime = self.clone();
        let worker_session = session.clone();
        self.inner.tasks.spawn(async move {
            runtime
                .worker(worker_session, user, controls, ready, admitted)
                .await
        });
        let (turn, generation) = started.await.map_err(|_| HostError::OutcomeUnknown)??;
        let running = Running {
            turn,
            generation,
            requests,
        };
        self.inner
            .active
            .lock()
            .await
            .insert(session.clone(), running.clone());
        if run.send(()).is_err() {
            self.inner.active.lock().await.remove(session);
            return Err(HostError::OutcomeUnknown);
        }
        Ok(running)
    }

    async fn worker(
        &self,
        session: SessionId,
        user: Option<String>,
        mut controls: mpsc::Receiver<Control>,
        ready: oneshot::Sender<Result<(TurnId, u64), HostError>>,
        admitted: oneshot::Receiver<()>,
    ) {
        let engine = &self.inner.runtime.engine;
        let opened = match user {
            Some(text) => engine.start(&session, Message::user_input(text)).await,
            None => engine.resume(&session).await,
        };
        let turn = match opened {
            Ok(turn) => turn,
            Err(error) => {
                let _ = ready.send(Err(engine_error(error)));
                return;
            }
        };
        let id = turn.id().clone();
        let generation = turn.generation();
        if ready.send(Ok((id.clone(), generation))).is_err() || admitted.await.is_err() {
            let _ = turn.finish(TaskOutcome::Interrupted).await;
            return;
        }
        let (send_notices, mut notices) = mpsc::channel(16);
        self.inner.interactions.activate(
            session.clone(),
            id.clone(),
            generation,
            turn.cancellation(),
            send_notices,
        );
        let outcome = self.drive(&turn, &mut controls, &mut notices).await;
        self.inner.interactions.deactivate(&session, &id);
        if let Ok(true) = self.db().has_unresolved_runtime_operations(&session).await {
            let _ = turn
                .emit(DomainEvent {
                    namespace: "runtime.host".into(),
                    name: "outcome_unknown".into(),
                    version: 1,
                    payload: serde_json::Map::new(),
                })
                .await;
        }
        if turn.finish(outcome).await.is_err() {
            tracing::error!(session = %session, turn = %id, "runtime host could not settle a turn");
        }
        self.inner.active.lock().await.remove(&session);
    }

    async fn drive(
        &self,
        turn: &ActiveTurn<'_>,
        controls: &mut mpsc::Receiver<Control>,
        notices: &mut mpsc::Receiver<InteractionNotice>,
    ) -> TaskOutcome {
        let run =
            self.inner
                .runtime
                .run(turn, &self.inner.interactions, self.inner.domain.as_ref());
        tokio::pin!(run);
        loop {
            tokio::select! {
                biased;
                () = self.inner.stop.cancelled() => return TaskOutcome::Interrupted,
                result = &mut run => return match result {
                    Ok(outcome) => outcome,
                    Err(EngineError::Cancelled) => TaskOutcome::Interrupted,
                    Err(_) => TaskOutcome::Failed,
                },
                Some(notice) = notices.recv() => {
                    let name = match &notice.view {
                        PendingInteraction::Approval { .. } => "approval_required",
                        PendingInteraction::Clarification { .. } => "clarification_required",
                    };
                    let payload = serde_json::to_value(&notice.view).expect("interaction is serializable");
                    let serde_json::Value::Object(payload) = payload else { unreachable!("interaction is an object"); };
                    let result = turn.emit(DomainEvent { namespace: "runtime.host".into(), name: name.into(), version: 1, payload }).await;
                    let _ = notice.written.send(result.is_ok());
                    if result.is_err() { return TaskOutcome::Failed; }
                },
                Some(request) = controls.recv() => match request {
                    Control::Steer { id, text, reply } => {
                        let result = turn.try_steer(id.as_str(), &text).await
                            .map_err(engine_error)
                            .and_then(|record| record.map(|_| ()).ok_or(HostError::NotActive));
                        let _ = reply.send(result);
                    }
                    Control::Cancel { reply } => {
                        let result = turn.cancel().await.map_err(engine_error).and_then(|accepted| {
                            if accepted { Ok(()) } else { Err(HostError::NotActive) }
                        });
                        let _ = reply.send(result);
                    }
                },
            }
        }
    }
}

#[async_trait]
impl HostHandler for RuntimeHost {
    async fn start(&self) -> Result<(), HostError> {
        self.ensure_started().await
    }

    async fn shutdown(&self) -> Result<(), HostError> {
        self.inner.stop.cancel();
        // No command may spawn a worker after close while wait drains the group.
        let serial = self.inner.commands.lock().await;
        self.inner.tasks.close();
        drop(serial);
        self.inner.tasks.wait().await;
        self.inner.control_lease.lock().await.take();
        Ok(())
    }

    async fn command(&self, request: CommandRequest) -> Result<CommandReceipt, HostError> {
        validate(&request)?;
        self.ensure_started().await?;
        let runtime = self.clone();
        self.inner
            .tasks
            .spawn(async move { runtime.execute(request).await })
            .await
            .map_err(|_| HostError::OutcomeUnknown)?
    }

    async fn snapshot(&self, session: &SessionId) -> Result<SessionSnapshot, HostError> {
        self.ensure_started().await?;
        let state = self.session_state(session).await?;
        let bytes = MessageRepository::new(self.db())
            .total_bytes(session)
            .await
            .map_err(|_| HostError::Persistence)?;
        if bytes > MAX_SNAPSHOT_BYTES {
            return Err(HostError::FrameTooLarge);
        }
        let messages = self
            .inner
            .runtime
            .engine
            .history(session)
            .await
            .map_err(engine_error)?;
        let outcome_unknown = state.status != SessionStatus::Running
            && self
                .db()
                .has_unresolved_runtime_operations(session)
                .await
                .map_err(|_| HostError::Persistence)?;
        let has_unprojected_effects = state.status != SessionStatus::Running
            && self
                .db()
                .has_unprojected_effects(session)
                .await
                .map_err(|_| HostError::Persistence)?;
        let pending = self.inner.interactions.pending(session);
        Ok(SessionSnapshot {
            session_id: session.clone(),
            task_id: state.task,
            turn_id: state.turn,
            generation: state.generation,
            status: state.status,
            outcome_unknown,
            has_unprojected_effects,
            messages,
            pending,
        })
    }

    async fn event_rows(
        &self,
        session: &SessionId,
        after: i64,
        limit: u32,
    ) -> Result<Vec<EventRecord>, HostError> {
        if !valid_event_page(after, limit) {
            return Err(HostError::InvalidRequest);
        }
        self.ensure_started().await?;
        self.db()
            .runtime_session_status(session)
            .await
            .map_err(|_| HostError::Persistence)?
            .ok_or(HostError::NotFound)?;
        EventRepository::new(self.db())
            .page(session, after, None, None, limit as usize)
            .await
            .map_err(|_| HostError::Persistence)
    }
}

fn validate(request: &CommandRequest) -> Result<(), HostError> {
    fn id_ok(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }
    if !id_ok(request.command_id.as_str())
        || request
            .command
            .session()
            .is_some_and(|session| !id_ok(session.as_str()))
    {
        return Err(HostError::InvalidRequest);
    }
    match &request.command {
        HostCommand::Send { text, .. } | HostCommand::Steer { text, .. }
            if text.trim().is_empty() || text.len() > MAX_INPUT_BYTES =>
        {
            Err(HostError::InvalidRequest)
        }
        HostCommand::ApprovalAnswer { interaction_id, .. } if !id_ok(interaction_id) => {
            Err(HostError::InvalidRequest)
        }
        HostCommand::ClarificationAnswer {
            interaction_id,
            answer,
            ..
        } if !id_ok(interaction_id) || answer.len() > 8192 => Err(HostError::InvalidRequest),
        _ => Ok(()),
    }
}

fn engine_error(error: EngineError) -> HostError {
    match error {
        EngineError::Storage(_) | EngineError::Corrupt(_) => HostError::Persistence,
        EngineError::OwnershipConflict { .. } | EngineError::OwnedByLiveBoot { .. } => {
            HostError::Busy
        }
        EngineError::OwnershipUnknown { .. }
        | EngineError::RecoveryConfirmationRequired { .. }
        | EngineError::UnclosedTerminalBoundary(_) => HostError::OutcomeUnknown,
        EngineError::StaleOwnership(_) => HostError::StaleGeneration,
        _ => HostError::Runtime,
    }
}
