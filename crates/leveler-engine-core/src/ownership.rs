use crate::EngineError;
use leveler_core::SessionId;
use std::{future, sync::Arc};

/// A boot as the engine sees it: its id, and the host's answer to whether
/// some other boot is still alive.
#[derive(Clone)]
pub struct EngineBoot {
    pub id: leveler_core::BootId,
    pub liveness: std::sync::Arc<dyn leveler_core::BootLivenessProbe>,
}

impl EngineBoot {
    /// Acquire (or same-boot reacquire) ownership of the session's task.
    /// A task owned by a DIFFERENT runtime is a hard conflict - never
    /// auto-stolen. Within this runtime, a task another boot owns passes only
    /// once that boot is proven dead: a live one keeps it, and one whose
    /// liveness cannot be established keeps it too. A task whose last
    /// execution committed its terminal is unowned and passes to any boot.
    /// The epoch always advances, fencing prior incarnations.
    pub async fn acquire(
        &self,
        runtime_id: &leveler_core::RuntimeId,
        tasks: &dyn leveler_storage::TaskStore,
        turns: &(impl leveler_storage::TurnStore + ?Sized),
        ownership: &dyn leveler_storage::OwnershipStore,
        session_id: &SessionId,
    ) -> Result<leveler_core::OwnershipToken, EngineError> {
        self.acquire_when(
            runtime_id,
            tasks,
            turns,
            ownership,
            session_id,
            future::ready(Ok(())),
        )
        .await
        .map(|(token, ())| token)
    }

    pub(crate) async fn acquire_when<T>(
        &self,
        runtime_id: &leveler_core::RuntimeId,
        tasks: &dyn leveler_storage::TaskStore,
        turns: &(impl leveler_storage::TurnStore + ?Sized),
        ownership: &dyn leveler_storage::OwnershipStore,
        session_id: &SessionId,
        admit: impl future::Future<Output = Result<T, EngineError>>,
    ) -> Result<(leveler_core::OwnershipToken, T), EngineError> {
        let task_id = tasks
            .ensure_for_session(session_id, leveler_core::now())
            .await?;
        // Acquire (or same-runtime reacquire) ownership BEFORE any
        // authoritative write. A task owned by another runtime is a hard
        // conflict — never auto-stolen; the CAS itself refuses concurrent
        // racers. The epoch always advances, so tokens from this runtime's
        // previous incarnation become stale here.
        let current = ownership
            .current(&task_id)
            .await?
            .ok_or_else(|| EngineError::Config(format!("no task row for session {session_id}")))?;
        // A turn left running before boots were recorded has no boot whose
        // death could be proven; whoever runs it may still be running it.
        if turns
            .list_running(Some(session_id))
            .await?
            .iter()
            .any(|turn| turn.owner_boot_id.is_none())
        {
            return Err(EngineError::OwnershipUnknown { task_id });
        }
        if let Some(refusal) = self.owner_refusal(runtime_id, &task_id, &current) {
            return Err(refusal);
        }
        // Check admission against the epoch observed above. Only an accepted
        // attempt may advance the epoch, and only if no other boot won it.
        let admitted = match admit.await {
            Ok(admitted) => admitted,
            Err(error) => {
                let winner = ownership.current(&task_id).await?;
                return Err(winner
                    .and_then(|winner| self.owner_refusal(runtime_id, &task_id, &winner))
                    .unwrap_or(error));
            }
        };
        match ownership
            .acquire(&task_id, runtime_id, &self.id, current.epoch)
            .await
        {
            Ok(token) => Ok((token, admitted)),
            // Losing the compare-and-swap means someone acquired first. Say
            // who, by the same rules; a change no refusal describes — this
            // boot racing itself, a winner already gone — stays stale.
            Err(error @ leveler_storage::OwnershipError::Stale { .. }) => {
                let winner = ownership.current(&task_id).await?;
                Err(winner
                    .and_then(|winner| self.owner_refusal(runtime_id, &task_id, &winner))
                    .unwrap_or(EngineError::Ownership(error)))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Why this boot may not take a task from `owner`, if it may not: another
    /// runtime holds it, or another boot that is alive or cannot be probed.
    fn owner_refusal(
        &self,
        runtime_id: &leveler_core::RuntimeId,
        task_id: &leveler_core::TaskId,
        owner: &leveler_storage::TaskOwner,
    ) -> Option<EngineError> {
        if let Some(runtime) = &owner.runtime
            && runtime != runtime_id
        {
            return Some(EngineError::OwnershipConflict {
                task_id: task_id.clone(),
                owner: runtime.clone(),
                epoch: owner.epoch,
                this_runtime: runtime_id.clone(),
            });
        }
        let boot = owner.boot.as_ref().filter(|boot| *boot != &self.id)?;
        match self.liveness.liveness(boot) {
            // An ended boot never comes back, so this cannot turn stale
            // before the compare-and-swap.
            leveler_core::BootLiveness::Dead => None,
            leveler_core::BootLiveness::Alive => Some(EngineError::OwnedByLiveBoot {
                task_id: task_id.clone(),
            }),
            leveler_core::BootLiveness::Unknown => Some(EngineError::OwnershipUnknown {
                task_id: task_id.clone(),
            }),
        }
    }
}

/// The ownership fence: proves the runtime still owns its task before a
/// model-proposed tool may produce an external side effect. Checked AFTER
/// the persistence barriers (ToolCallStarted + approval durable) and BEFORE
/// dispatch. It cannot make side effects exactly-once - it only guarantees a
/// runtime already known stale dispatches nothing new.
#[async_trait::async_trait]
pub trait ExecutionFence: Send + Sync {
    /// Err(reason) = the token is stale; the run must abort.
    async fn ensure_current(&self) -> Result<(), String>;
}

/// The engine's [`ExecutionFence`]: before a tool dispatch,
/// re-read the task's current owner and compare it to this run's token.
/// Inherently check-then-dispatch (§ the fence guarantees a runtime already
/// known stale dispatches nothing new; it does not claim exactly-once).
pub struct OwnershipFence {
    ownership: Arc<dyn leveler_storage::OwnershipStore>,
    token: leveler_core::OwnershipToken,
    pub(crate) turn_lifetime: Option<std::sync::Weak<tokio_util::sync::CancellationToken>>,
}

impl OwnershipFence {
    pub fn new(
        ownership: Arc<dyn leveler_storage::OwnershipStore>,
        token: leveler_core::OwnershipToken,
    ) -> Self {
        Self {
            ownership,
            token,
            turn_lifetime: None,
        }
    }
}

#[async_trait::async_trait]
impl ExecutionFence for OwnershipFence {
    async fn ensure_current(&self) -> Result<(), String> {
        match self.ownership.current(&self.token.task_id).await {
            Ok(Some(owner))
                if owner.runtime.as_ref() == Some(&self.token.runtime_id)
                    && owner.boot.as_ref() == Some(&self.token.boot_id)
                    && owner.epoch == self.token.owner_epoch
                    && self.turn_lifetime.as_ref().is_none_or(|turn| {
                        turn.upgrade().is_some_and(|signal| !signal.is_cancelled())
                    }) =>
            {
                Ok(())
            }
            Ok(current) => Err(format!(
                "token {} is stale (current owner: {:?})",
                self.token,
                current.map(|o| (o.runtime, o.epoch))
            )),
            // A fence that cannot be verified must fail closed.
            Err(error) => Err(format!("ownership check failed: {error}")),
        }
    }
}
