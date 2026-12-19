//! A minimal generic-runtime lifecycle consumer.
//!
//! It depends on `leveler-lifecycle` only: no Coding workflow crate, engine,
//! storage, agent, app, CLI/TUI or CodeLeveler product data. It maps mechanical
//! outcomes into session statuses and provides a resumability decision used by
//! the deterministic regression tests.

use leveler_lifecycle::{
    ChildStop, SessionStatus, StopReason, TaskOutcome, TurnOutcome,
};

/// Mechanical session status after one turn outcome is settled.
pub fn settle_turn(
    status: SessionStatus,
    turn: TurnOutcome,
    outcome: Option<TaskOutcome>,
) -> SessionStatus {
    if !matches!(status, SessionStatus::Running | SessionStatus::Created) {
        return status;
    }
    if let Some(outcome) = outcome {
        return match outcome {
            TaskOutcome::Completed => SessionStatus::Completed,
            TaskOutcome::Blocked => SessionStatus::Blocked,
            TaskOutcome::Yielded | TaskOutcome::BudgetLimited => SessionStatus::Incomplete,
            TaskOutcome::Failed => SessionStatus::Failed,
            TaskOutcome::Interrupted => SessionStatus::Interrupted,
            TaskOutcome::Cancelled => SessionStatus::Cancelled,
        };
    }
    match turn {
        TurnOutcome::Completed => SessionStatus::Completed,
        TurnOutcome::Failed => SessionStatus::Failed,
        TurnOutcome::Interrupted => SessionStatus::Interrupted,
    }
}

/// Whether a settled task outcome may be reopened by a continuation.
/// Cancelled is terminal: the user explicitly stopped the logical task.
pub fn outcome_is_resumable(outcome: TaskOutcome) -> bool {
    matches!(
        outcome,
        TaskOutcome::Interrupted | TaskOutcome::Yielded | TaskOutcome::BudgetLimited
    )
}

pub fn status_is_terminal(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Completed
            | SessionStatus::Failed
            | SessionStatus::Cancelled
            | SessionStatus::Blocked
    )
}

/// The stop reason an outcome commonly maps to, without Coding workflow types.
pub fn stop_for_outcome(outcome: TaskOutcome) -> StopReason {
    match outcome {
        TaskOutcome::Completed => StopReason::Completed,
        TaskOutcome::Blocked => StopReason::Blocked,
        TaskOutcome::Yielded => StopReason::Yielded,
        TaskOutcome::BudgetLimited => StopReason::BudgetExhausted,
        TaskOutcome::Failed => StopReason::Incomplete,
        TaskOutcome::Interrupted => StopReason::Cancelled,
        TaskOutcome::Cancelled => StopReason::Cancelled,
    }
}

pub fn child_stop_is_terminal(stop: ChildStop) -> bool {
    !matches!(stop, ChildStop::Lost)
}
