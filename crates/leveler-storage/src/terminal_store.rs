//! The `TerminalStore` port: atomic terminal-lifecycle commits.
//!
//! The transaction boundary IS the contract. `finish_task` commits the
//! canonical `TaskFinished` event together with every session lifecycle
//! column (outcome + status + state) and an optional goal projection;
//! `finish_turn` commits the canonical `TurnFinished` event together with the
//! turn projection. Either everything lands or nothing does — an
//! implementation must never expose a state where the event exists without
//! its projection or vice versa, and an unknown session/turn is a hard error
//! with nothing written.
//!
//! The engine decides the lifecycle facts; this port only commits them. It is
//! deliberately NOT decomposed into `event_store.append` + `update_status`
//! calls — that split is exactly the half-commit window the port exists to
//! forbid.

use crate::{EventRecord, StorageError};
use leveler_core::SessionId;
use leveler_lifecycle::{SessionStatus, TaskOutcome};

pub(crate) enum Projection {
    Runtime,
    #[cfg(feature = "coding")]
    Coding(
        leveler_coding_workflow::AgentState,
        Option<crate::GoalTerminalUpdate>,
    ),
}

impl Projection {
    pub(crate) fn state(&self, status: SessionStatus) -> &'static str {
        match self {
            Self::Runtime => status.as_str(),
            #[cfg(feature = "coding")]
            Self::Coding(state, _) => state.as_str(),
        }
    }
}

pub(crate) fn task_terminal_payload_for_epoch(
    payload: &str,
    session_id: &SessionId,
    token: &leveler_core::OwnershipToken,
    outcome: TaskOutcome,
    status: SessionStatus,
    projection: &Projection,
) -> Result<String, StorageError> {
    let redacted = crate::redact_json_payload_for_session(
        "task terminal event",
        payload,
        Some(session_id.as_str()),
    )?;
    let mut value: serde_json::Value = serde_json::from_str(&redacted).map_err(|error| {
        StorageError::InvalidData(format!("invalid task terminal event payload: {error}"))
    })?;
    let object = value.as_object_mut().ok_or_else(|| {
        StorageError::InvalidData("task terminal event payload is not an object".to_string())
    })?;
    object.insert(
        "_terminal_task_id".to_string(),
        serde_json::Value::String(token.task_id.as_str().to_string()),
    );
    object.insert(
        "_terminal_owner_epoch".to_string(),
        serde_json::Value::Number(token.owner_epoch.get().into()),
    );
    let projection = match projection {
        Projection::Runtime => serde_json::json!({"outcome":outcome,"status":status}),
        #[cfg(feature = "coding")]
        Projection::Coding(state, goal) => serde_json::json!({
            "outcome": outcome.as_str(), "status":status.as_str(), "state":state.as_str(),
            "goal":goal.as_ref().map(|update|serde_json::json!({
                "goal_id":update.goal_id.as_str(),"windows_delta":update.windows_delta,"settle":update.settle,
            })),
        }),
    };
    object.insert("_terminal_projection".into(), projection);
    Ok(value.to_string())
}

pub(crate) fn task_terminal_payload_matches_epoch(
    payload: &str,
    token: &leveler_core::OwnershipToken,
) -> bool {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .is_some_and(|value| {
            value
                .get("_terminal_task_id")
                .and_then(serde_json::Value::as_str)
                == Some(token.task_id.as_str())
                && value
                    .get("_terminal_owner_epoch")
                    .and_then(serde_json::Value::as_u64)
                    == Some(token.owner_epoch.get())
        })
}

/// Result of an idempotent task-terminal commit.
///
/// When `inserted` is false, `event` is the terminal fact already committed
/// for the current epoch and must not be projected to observers again.
#[derive(Debug, Clone)]
pub struct TaskTerminalCommit {
    /// Canonical durable task-terminal event.
    pub event: EventRecord,
    /// Whether this call inserted the event and its projections.
    pub inserted: bool,
}

/// Result of an idempotent turn-terminal commit.
#[derive(Debug, Clone)]
pub struct TurnTerminalCommit {
    /// Canonical durable turn-terminal event.
    pub event: EventRecord,
    /// Whether this call inserted the event and should notify live observers.
    pub inserted: bool,
}
