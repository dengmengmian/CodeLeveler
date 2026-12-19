use std::str::FromStr;

use generic_lifecycle_consumer::{
    child_stop_is_terminal, outcome_is_resumable, settle_turn, status_is_terminal,
    stop_for_outcome,
};
use leveler_lifecycle::{
    ChildLimit, ChildStop, SessionStatus, StopReason, TaskOutcome, TurnOutcome, UnknownVariant,
};

#[test]
fn lifecycle_wire_roundtrip_legacy_and_unknown_fail_closed() {
    for status in [
        SessionStatus::Created,
        SessionStatus::Running,
        SessionStatus::Completed,
        SessionStatus::Incomplete,
        SessionStatus::Blocked,
        SessionStatus::Interrupted,
        SessionStatus::Cancelled,
        SessionStatus::Failed,
    ] {
        assert_eq!(SessionStatus::from_str(status.as_str()), Ok(status));
        let json = serde_json::to_value(status).unwrap();
        assert_eq!(serde_json::from_value::<SessionStatus>(json).unwrap(), status);
    }
    for outcome in [
        TaskOutcome::Completed,
        TaskOutcome::Blocked,
        TaskOutcome::Yielded,
        TaskOutcome::BudgetLimited,
        TaskOutcome::Failed,
        TaskOutcome::Interrupted,
        TaskOutcome::Cancelled,
    ] {
        assert_eq!(TaskOutcome::from_str(outcome.as_str()), Ok(outcome));
        let json = serde_json::to_value(outcome).unwrap();
        assert_eq!(serde_json::from_value::<TaskOutcome>(json).unwrap(), outcome);
    }
    // Legacy persisted values decode; canonical spelling is written.
    for legacy in ["verified", "completed_unverified"] {
        let decoded: TaskOutcome = serde_json::from_value(serde_json::json!(legacy)).unwrap();
        assert_eq!(decoded, TaskOutcome::Completed);
    }
    assert_eq!(
        serde_json::from_value::<TaskOutcome>(serde_json::json!("canceled")).unwrap(),
        TaskOutcome::Cancelled
    );
    assert_eq!(
        serde_json::from_value::<StopReason>(serde_json::json!("closeout_forced")).unwrap(),
        StopReason::Answered
    );
    assert_eq!(
        serde_json::from_value::<StopReason>(serde_json::json!("policy_blocked")).unwrap(),
        StopReason::Blocked
    );
    let err: UnknownVariant = SessionStatus::from_str("bogus").unwrap_err();
    assert_eq!(err.kind, "session status");
    assert!(TaskOutcome::from_str("bogus").is_err());
    assert!(serde_json::from_value::<StopReason>(serde_json::json!("bogus")).is_err());
    assert!(serde_json::from_value::<TaskOutcome>(serde_json::json!("done")).is_err());
    assert_eq!(
        serde_json::to_value(ChildLimit::ModelTokens).unwrap(),
        serde_json::json!("model_tokens")
    );
    assert_eq!(
        serde_json::to_value(ChildStop::Lost).unwrap(),
        serde_json::json!("lost")
    );
}

#[test]
fn mechanical_transitions_cancel_and_resume_are_consistent() {
    assert_eq!(
        settle_turn(
            SessionStatus::Running,
            TurnOutcome::Completed,
            Some(TaskOutcome::Completed)
        ),
        SessionStatus::Completed
    );
    assert!(status_is_terminal(SessionStatus::Completed));
    assert_eq!(
        settle_turn(
            SessionStatus::Running,
            TurnOutcome::Interrupted,
            Some(TaskOutcome::Interrupted)
        ),
        SessionStatus::Interrupted
    );
    assert!(!status_is_terminal(SessionStatus::Interrupted));
    assert!(outcome_is_resumable(TaskOutcome::Interrupted));
    assert!(outcome_is_resumable(TaskOutcome::Yielded));
    assert!(outcome_is_resumable(TaskOutcome::BudgetLimited));

    // Cancel is durable and non-resumable.
    assert_eq!(
        settle_turn(
            SessionStatus::Running,
            TurnOutcome::Interrupted,
            Some(TaskOutcome::Cancelled)
        ),
        SessionStatus::Cancelled
    );
    assert!(status_is_terminal(SessionStatus::Cancelled));
    assert!(!outcome_is_resumable(TaskOutcome::Cancelled));
    assert!(!outcome_is_resumable(TaskOutcome::Completed));
    assert!(!outcome_is_resumable(TaskOutcome::Blocked));
    assert!(!outcome_is_resumable(TaskOutcome::Failed));

    // A terminal session does not reopen from a late turn event.
    assert_eq!(
        settle_turn(
            SessionStatus::Cancelled,
            TurnOutcome::Completed,
            Some(TaskOutcome::Completed)
        ),
        SessionStatus::Cancelled
    );
    assert_eq!(stop_for_outcome(TaskOutcome::Yielded), StopReason::Yielded);
    assert!(child_stop_is_terminal(ChildStop::Cancelled));
    assert!(!child_stop_is_terminal(ChildStop::Lost));
}
