use super::{HostError, PendingInteraction};
use crate::{
    TurnInteraction,
    tool_host::{Approval, Proposal},
};
use async_trait::async_trait;
use leveler_core::{EventId, SessionId, TurnId};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct HostInteractions {
    state: Arc<Mutex<Interactions>>,
}

#[derive(Default)]
struct Interactions {
    turns: HashMap<SessionId, LiveTurn>,
    pending: HashMap<String, Pending>,
}

struct LiveTurn {
    id: TurnId,
    generation: u64,
    cancellation: CancellationToken,
    notices: mpsc::Sender<InteractionNotice>,
}

struct Pending {
    session: SessionId,
    view: PendingInteraction,
    answer: oneshot::Sender<InteractionAnswer>,
}

pub(super) enum InteractionAnswer {
    Approval(bool),
    Clarification(String),
}

pub(super) struct InteractionNotice {
    pub view: PendingInteraction,
    pub written: oneshot::Sender<bool>,
}

struct Registered {
    _lease: PendingLease,
    cancellation: CancellationToken,
    published: oneshot::Receiver<bool>,
    answer: oneshot::Receiver<InteractionAnswer>,
}

impl Registered {
    async fn wait(self, cancellation: CancellationToken) -> Result<InteractionAnswer, HostError> {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(HostError::StaleInteraction),
            () = self.cancellation.cancelled() => Err(HostError::StaleInteraction),
            answer = async {
                if self.published.await != Ok(true) { return Err(HostError::Persistence); }
                self.answer.await.map_err(|_| HostError::StaleInteraction)
            } => answer,
        }
    }
}

struct PendingLease {
    hub: HostInteractions,
    id: String,
}

impl Drop for PendingLease {
    fn drop(&mut self) {
        self.hub.state.lock().unwrap().pending.remove(&self.id);
    }
}

impl HostInteractions {
    pub(super) fn activate(
        &self,
        session: SessionId,
        id: TurnId,
        generation: u64,
        cancellation: CancellationToken,
        notices: mpsc::Sender<InteractionNotice>,
    ) {
        self.state.lock().unwrap().turns.insert(
            session,
            LiveTurn {
                id,
                generation,
                cancellation,
                notices,
            },
        );
    }

    pub(super) fn deactivate(&self, session: &SessionId, turn: &TurnId) {
        let mut state = self.state.lock().unwrap();
        if state
            .turns
            .get(session)
            .is_some_and(|live| &live.id == turn)
        {
            state.turns.remove(session);
            state
                .pending
                .retain(|_, pending| &pending.session != session);
        }
    }

    pub(super) fn pending(&self, session: &SessionId) -> Vec<PendingInteraction> {
        let state = self.state.lock().unwrap();
        if state
            .turns
            .get(session)
            .is_none_or(|live| live.cancellation.is_cancelled())
        {
            return Vec::new();
        }
        let mut views: Vec<_> = state
            .pending
            .values()
            .filter(|entry| &entry.session == session)
            .map(|entry| entry.view.clone())
            .collect();
        views.sort_unstable_by(|left, right| left.id().cmp(right.id()));
        views
    }

    fn register(
        &self,
        session: &SessionId,
        turn: &TurnId,
        view: impl FnOnce(u64) -> PendingInteraction,
    ) -> Result<Registered, HostError> {
        let mut state = self.state.lock().unwrap();
        let live = state
            .turns
            .get(session)
            .filter(|live| &live.id == turn && !live.cancellation.is_cancelled())
            .ok_or(HostError::StaleInteraction)?;
        let view = view(live.generation);
        let cancellation = live.cancellation.clone();
        let id = view.id().to_owned();
        if state.pending.contains_key(&id) {
            return Err(HostError::Busy);
        }
        let (written, published) = oneshot::channel();
        live.notices
            .try_send(InteractionNotice {
                view: view.clone(),
                written,
            })
            .map_err(|_| HostError::Busy)?;
        let (answer, receiver) = oneshot::channel();
        state.pending.insert(
            id.clone(),
            Pending {
                session: session.clone(),
                view,
                answer,
            },
        );
        Ok(Registered {
            _lease: PendingLease {
                hub: self.clone(),
                id,
            },
            answer: receiver,
            cancellation,
            published,
        })
    }

    pub(super) fn answer(
        &self,
        session: &SessionId,
        id: &str,
        answer: InteractionAnswer,
    ) -> Result<(), HostError> {
        let mut state = self.state.lock().unwrap();
        let live = state
            .turns
            .get(session)
            .filter(|live| !live.cancellation.is_cancelled())
            .ok_or(HostError::StaleInteraction)?;
        let request = state
            .pending
            .get(id)
            .filter(|request| &request.session == session)
            .ok_or(HostError::StaleInteraction)?;
        let (turn_id, generation) = match (&request.view, &answer) {
            (
                PendingInteraction::Approval {
                    turn_id,
                    generation,
                    ..
                },
                InteractionAnswer::Approval(_),
            ) => (turn_id, generation),
            (
                PendingInteraction::Clarification {
                    turn_id,
                    generation,
                    choices,
                    ..
                },
                InteractionAnswer::Clarification(value),
            ) => {
                if value.trim().is_empty() || (!choices.is_empty() && !choices.contains(value)) {
                    return Err(HostError::InvalidRequest);
                }
                (turn_id, generation)
            }
            _ => return Err(HostError::InvalidRequest),
        };
        if turn_id != &live.id || *generation != live.generation {
            return Err(HostError::StaleInteraction);
        }
        state
            .pending
            .remove(id)
            .unwrap()
            .answer
            .send(answer)
            .map_err(|_| HostError::StaleInteraction)
    }

    pub async fn clarify(
        &self,
        session: &SessionId,
        turn: &TurnId,
        prompt: String,
        choices: Vec<String>,
        cancellation: CancellationToken,
    ) -> Result<String, HostError> {
        if cancellation.is_cancelled() {
            return Err(HostError::StaleInteraction);
        }
        if prompt.trim().is_empty()
            || prompt.len() > 8192
            || choices.len() > 32
            || choices
                .iter()
                .any(|choice| choice.trim().is_empty() || choice.len() > 1024)
        {
            return Err(HostError::InvalidRequest);
        }
        if choices
            .iter()
            .any(|choice| leveler_core::redact_secrets(choice) != *choice)
        {
            return Err(HostError::InvalidRequest);
        }
        let pending = self.register(session, turn, |generation| {
            PendingInteraction::Clarification {
                id: EventId::generate().to_string(),
                turn_id: turn.clone(),
                generation,
                prompt: leveler_core::redact_secrets(&prompt),
                choices,
            }
        })?;
        match pending.wait(cancellation).await? {
            InteractionAnswer::Clarification(value) => Ok(value),
            _ => Err(HostError::StaleInteraction),
        }
    }
}

#[async_trait]
impl TurnInteraction for HostInteractions {
    type Request = Proposal;
    type Answer = Approval;

    async fn ask(&self, turn: &TurnId, request: &Proposal) -> Approval {
        let registered = self.register(&request.session_id, turn, |generation| {
            PendingInteraction::Approval {
                id: request.fingerprint.clone(),
                turn_id: turn.clone(),
                generation,
                action: leveler_core::redact_secrets(&request.resource.action),
                resource: leveler_core::redact_secrets(&request.resource.resource),
            }
        });
        let Ok(pending) = registered else {
            return request.answer(false);
        };
        request.answer(matches!(
            pending.wait(CancellationToken::new()).await,
            Ok(InteractionAnswer::Approval(true))
        ))
    }
}
