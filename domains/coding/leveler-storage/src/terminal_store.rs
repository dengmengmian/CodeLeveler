//! Historical CodeLeveler task-terminal projection.

use crate::{GoalTerminalUpdate, StorageError};
use leveler_coding_workflow::AgentState;
use leveler_core::SessionId;
use leveler_lifecycle::{SessionStatus, TaskOutcome};

pub use leveler_runtime_storage::{TaskTerminalCommit, TurnTerminalCommit};

pub(crate) enum Projection {
    Coding(AgentState, Option<GoalTerminalUpdate>),
}

pub(crate) fn coding_projection(
    outcome: TaskOutcome,
    status: SessionStatus,
    state: AgentState,
    goal: Option<&GoalTerminalUpdate>,
) -> serde_json::Value {
    serde_json::json!({
        "outcome": outcome.as_str(), "status":status.as_str(), "state":state.as_str(),
        "goal":goal.map(|update|serde_json::json!({
            "goal_id":update.goal_id.as_str(),"windows_delta":update.windows_delta,"settle":update.settle,
        })),
    })
}

pub(crate) fn task_terminal_payload_for_epoch(
    payload: &str,
    session_id: &SessionId,
    token: &leveler_core::OwnershipToken,
    outcome: TaskOutcome,
    status: SessionStatus,
    projection: &Projection,
) -> Result<String, StorageError> {
    let Projection::Coding(state, goal) = projection;
    leveler_runtime_storage::task_terminal_payload_for_epoch(
        payload,
        session_id,
        token,
        coding_projection(outcome, status, *state, goal.as_ref()),
    )
}
