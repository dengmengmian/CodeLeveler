//! Shared crash recovery admission and cancellation binding.
use crate::{EngineBoot, EngineError};
use leveler_core::{BootId, BootLiveness, OwnerEpoch, OwnershipToken, TaskId, TurnId};
use leveler_storage::TurnRecord;

/// Which running turns a reap may settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReapScope {
    /// Recovery — at startup, or on opening a session: only turns whose boot
    /// is proven dead. This boot's own turns may be live and are left alone.
    EndedBoots,
    /// This boot shutting down: only the turns it started.
    OwnBoot,
    /// A cancel with nothing of this boot running in the session: this
    /// boot's leftover turns and those of boots proven dead.
    OwnAndEndedBoots,
}

/// Why a reap left a running turn alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReapRefusal {
    /// A live boot is running it.
    LiveBoot,
    /// Whether its boot is alive cannot be established: the probe failed, or
    /// the turn predates boot records.
    UnknownOwner,
    /// A different runtime owns the session's task.
    ForeignRuntime,
}

impl ReapScope {
    pub fn permits(self, boot: &EngineBoot, turn: &TurnRecord) -> Result<bool, ReapRefusal> {
        let owner = turn.owner_boot_id.as_deref().map(BootId::new);
        if owner.as_ref() == Some(&boot.id) {
            return Ok(self != Self::EndedBoots);
        }
        if self == Self::OwnBoot {
            return Ok(false);
        }
        match owner.map(|id| boot.liveness.liveness(&id)) {
            Some(BootLiveness::Dead) => Ok(true),
            Some(BootLiveness::Alive) => Err(ReapRefusal::LiveBoot),
            _ => Err(ReapRefusal::UnknownOwner),
        }
    }
}

pub fn validate_recovered_cancel(
    token: &OwnershipToken,
    turn: &TurnRecord,
    task_id: &TaskId,
    turn_id: &TurnId,
    boot_id: &BootId,
    owner_epoch: OwnerEpoch,
) -> Result<(), EngineError> {
    if task_id != &token.task_id
        || turn_id.as_str() != turn.id
        || Some(boot_id.as_str()) != turn.owner_boot_id.as_deref()
        || owner_epoch.get() == 0
        || owner_epoch >= token.owner_epoch
    {
        return Err(EngineError::Corrupt(
            "task cancellation intent has invalid ownership binding".into(),
        ));
    }
    Ok(())
}
