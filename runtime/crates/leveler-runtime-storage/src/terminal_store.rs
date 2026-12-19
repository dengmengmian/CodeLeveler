use crate::{EventRecord, StorageError};
use leveler_core::SessionId;

/// Bind the durable task terminal to its fencing epoch.
#[doc(hidden)]
pub fn task_terminal_payload_for_epoch(
    payload: &str,
    session_id: &SessionId,
    token: &leveler_core::OwnershipToken,
    projection: serde_json::Value,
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
