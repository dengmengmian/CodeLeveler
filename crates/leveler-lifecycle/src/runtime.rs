//! Generic **runtime lifecycle** vocabulary — the states and verdicts any
//! domain (Coding today; others later) can understand.
//!
//! This module is the generic lifecycle contract. It must stay free of Coding
//! workflow concepts (AgentState, plans, requirements, verification reports,
//! goal checkpoints, child spawn identity): those live in
//! `leveler-coding-workflow`, which depends on this crate. A generic consumer
//! depends only on these types.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A persisted enum value that does not match any known variant. Storage maps
/// this to its `InvalidData` corruption error; the engine to `Corrupt`. Never
/// guess a default — an unknown persisted value is a hard, named error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind} value `{value}`")]
pub struct UnknownVariant {
    pub kind: &'static str,
    pub value: String,
}

/// A session's operational position in its lifecycle — *not* its terminal
/// verdict (that is [`TaskOutcome`], persisted separately). Kept coarse: the
/// authoritative "how did it end" lives in the outcome column.
///
/// This is the runtime lifecycle axis: created / running / blocked /
/// interrupted / terminal. It carries no Coding phase information; a domain
/// keeps its own workflow breadcrumb in a separate column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Persisted, not yet started.
    Created,
    /// A turn is actively executing.
    Running,
    /// The run concluded normally (see the outcome column for the verdict).
    Completed,
    /// The model stopped without finishing the work (budget/stall/audit).
    Incomplete,
    /// Goal mode declared the task blocked.
    Blocked,
    /// Cancelled or crashed; resumable.
    Interrupted,
    /// The user explicitly cancelled the logical task. Terminal: unlike
    /// [`SessionStatus::Interrupted`] this is not resumable, because "stop this
    /// task" was the instruction, not "pause it".
    Cancelled,
    /// The run errored before producing a verdict.
    Failed,
}

impl SessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionStatus::Created => "created",
            SessionStatus::Running => "running",
            SessionStatus::Completed => "completed",
            SessionStatus::Incomplete => "incomplete",
            SessionStatus::Blocked => "blocked",
            SessionStatus::Interrupted => "interrupted",
            SessionStatus::Cancelled => "cancelled",
            SessionStatus::Failed => "failed",
        }
    }
}

impl FromStr for SessionStatus {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "created" => SessionStatus::Created,
            "running" => SessionStatus::Running,
            "completed" => SessionStatus::Completed,
            "incomplete" => SessionStatus::Incomplete,
            "blocked" => SessionStatus::Blocked,
            "interrupted" => SessionStatus::Interrupted,
            "cancelled" | "canceled" => SessionStatus::Cancelled,
            "failed" => SessionStatus::Failed,
            other => {
                return Err(UnknownVariant {
                    kind: "session status",
                    value: other.to_string(),
                });
            }
        })
    }
}

/// A task's terminal status: how the run ended. It says nothing about whether
/// the user's intent was met, which no runtime can mechanically establish.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    /// The model declared the goal complete (or a conversational turn ended
    /// normally).
    Completed,
    /// The model declared the goal unreachable as stated.
    Blocked,
    /// The model ended this WORK WINDOW while the goal still owes work. The
    /// window is not a verdict on the objective: nothing was declared complete
    /// or unreachable, and the runtime continues the same goal in a fresh
    /// window. Incomplete and resumable.
    Yielded,
    /// Execution stopped at an explicit resource boundary. The task is
    /// incomplete and resumable; this is not evidence of model failure.
    BudgetLimited,
    /// The run ended in failure. Unlike [`TaskOutcome::Blocked`], the model did
    /// not declare the goal unreachable; the task simply did not succeed.
    Failed,
    /// The run was interrupted, for example by an abnormal process exit or
    /// user cancellation. Like [`TaskOutcome::Failed`], this is not the model
    /// declaring the goal unreachable — that is [`TaskOutcome::Blocked`].
    Interrupted,
    /// The user explicitly cancelled the logical task. Unlike
    /// [`TaskOutcome::Interrupted`] this is terminal: it is not resumable, and
    /// a continuation must not silently reopen the work.
    Cancelled,
}

impl TaskOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskOutcome::Completed => "completed",
            TaskOutcome::Blocked => "blocked",
            TaskOutcome::Yielded => "yielded",
            TaskOutcome::BudgetLimited => "budget_limited",
            TaskOutcome::Failed => "failed",
            TaskOutcome::Interrupted => "interrupted",
            TaskOutcome::Cancelled => "cancelled",
        }
    }

    /// Whether the run reached its declared end.
    pub fn is_completed(self) -> bool {
        self == Self::Completed
    }
}

/// Decode through the same compatibility mapping as [`TaskOutcome::from_str`].
///
/// Terminal rows are durable evidence; a legacy spelling must not make a whole
/// session unreadable. Serialization stays the derived canonical spelling.
impl<'de> Deserialize<'de> for TaskOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        TaskOutcome::from_str(&raw).map_err(serde::de::Error::custom)
    }
}

impl FromStr for TaskOutcome {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "completed" => TaskOutcome::Completed,
            // Rows written before the host-owned verification gate was removed
            // stored the old verdict as the terminal outcome. Replay must read
            // them as completed: rejecting them makes whole sessions and every
            // index that projects them unreadable. The legacy spelling is
            // read-only — it is never written again.
            "verified" | "completed_unverified" => TaskOutcome::Completed,
            "blocked" => TaskOutcome::Blocked,
            "yielded" => TaskOutcome::Yielded,
            "budget_limited" => TaskOutcome::BudgetLimited,
            "failed" => TaskOutcome::Failed,
            "interrupted" => TaskOutcome::Interrupted,
            "cancelled" | "canceled" => TaskOutcome::Cancelled,
            other => {
                return Err(UnknownVariant {
                    kind: "task outcome",
                    value: other.to_string(),
                });
            }
        })
    }
}

/// A turn's terminal execution status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    /// Kept as the serde default for legacy `TurnFinished` events that predate
    /// the explicit terminal-status field.
    #[default]
    Completed,
    Failed,
    Interrupted,
}

impl TurnOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            TurnOutcome::Completed => "completed",
            TurnOutcome::Failed => "failed",
            TurnOutcome::Interrupted => "interrupted",
        }
    }
}

/// Which bound stopped a child whose stop is [`ChildStop::Budget`]. Carried
/// beside the stop so a wall-clock cap, a token or cost budget and a round
/// limit are told apart without reading the settlement prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildLimit {
    Duration,
    ModelTokens,
    Cost,
    Commands,
    ModifiedFiles,
    /// The child's own round window.
    RoundWindow,
    /// The absolute round ceiling.
    RoundCeiling,
}

/// How one delegated child's activation ended, mechanically. Carried on the
/// child's terminal event so no reader has to recover it from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildStop {
    /// Ran to its own clean end.
    Completed,
    /// Ended on its own without finishing (blocked, stalled, refused).
    Incomplete,
    /// A wall, round, token or cost bound stopped it.
    Budget,
    /// Its parent, its task or a user cancelled it.
    Cancelled,
    /// Its run broke (provider, persistence, panic).
    Failed,
    /// Its activation died with a runtime window and it was not continued.
    Lost,
}

impl ChildStop {
    pub fn as_str(self) -> &'static str {
        match self {
            ChildStop::Completed => "completed",
            ChildStop::Incomplete => "incomplete",
            ChildStop::Budget => "budget",
            ChildStop::Cancelled => "cancelled",
            ChildStop::Failed => "failed",
            ChildStop::Lost => "lost",
        }
    }
}

/// Why the loop stopped. Serialized (snake_case) into terminal engine events
/// so blocked/budget/complete stay machine-discriminable after the fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The task has explicit completion evidence, rather than merely a natural
    /// end to one model response.
    Completed,
    /// The model naturally ended its answer. This closes the conversational
    /// turn but does not prove that an external task is complete.
    ///
    /// `closeout_forced` is a legacy wire value from the deleted closeout
    /// watchdog; it read as "the plan was done, the turn ended abnormally"
    /// and decodes here.
    #[serde(alias = "closeout_forced")]
    Answered,
    /// The run ended without finishing: every attempted action was refused
    /// for several rounds in a row.
    Incomplete,
    /// A token or cost budget was exhausted first.
    BudgetExhausted,
    /// The absolute per-turn round ceiling was hit. This is the unconditional
    /// circuit breaker that fires even when every progress watchdog was evaded
    /// (a "busy" loop that fakes progress each round). It guarantees termination
    /// but is not a budget the user can lift by saying "继续" — so it is kept
    /// distinct from `BudgetExhausted` for honest logs/telemetry. Maps to the
    /// same session outcome as `BudgetExhausted` (Incomplete / Execute).
    TurnLimitReached,
    /// Goal mode: the model declared the goal unreachable via `update_goal(blocked)`.
    ///
    /// `policy_blocked` is a legacy wire value from the deleted plan-gate
    /// escalation track and decodes here.
    #[serde(alias = "policy_blocked")]
    Blocked,
    /// Goal mode: the model went quiet without ever resolving the goal via
    /// `update_goal`, even after the quiet-nudge cap. Not a success.
    Stalled,
    /// Goal mode: the model ended this work window through `update_goal(yield)`
    /// while the goal still owes work. The window is over; the goal is not.
    /// Unlike [`StopReason::Blocked`] nothing is obstructed, so the runtime
    /// continues the same objective in a fresh window.
    Yielded,
    /// The user explicitly interrupted the current turn. The logical task
    /// stays resumable; this only lets the terminal tell a person's stop apart
    /// from an unclean process exit, which also ends as `interrupted`.
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_completed_is_a_declared_end() {
        assert!(TaskOutcome::Completed.is_completed());
        assert!(!TaskOutcome::Blocked.is_completed());
        assert!(!TaskOutcome::Yielded.is_completed());
        assert!(!TaskOutcome::BudgetLimited.is_completed());
        assert!(!TaskOutcome::Failed.is_completed());
        assert!(!TaskOutcome::Interrupted.is_completed());
    }

    #[test]
    fn budget_limited_round_trips_without_becoming_failed() {
        assert_eq!(TaskOutcome::BudgetLimited.as_str(), "budget_limited");
        assert_eq!(
            TaskOutcome::from_str("budget_limited").unwrap(),
            TaskOutcome::BudgetLimited
        );
    }

    #[test]
    fn round_trips_through_str() {
        for s in [
            SessionStatus::Created,
            SessionStatus::Running,
            SessionStatus::Completed,
            SessionStatus::Incomplete,
            SessionStatus::Blocked,
            SessionStatus::Interrupted,
            SessionStatus::Failed,
        ] {
            assert_eq!(SessionStatus::from_str(s.as_str()), Ok(s));
        }
        for o in [
            TaskOutcome::Completed,
            TaskOutcome::Blocked,
            TaskOutcome::Yielded,
            TaskOutcome::BudgetLimited,
            TaskOutcome::Failed,
            TaskOutcome::Interrupted,
        ] {
            assert_eq!(TaskOutcome::from_str(o.as_str()), Ok(o));
        }
        for o in [
            TurnOutcome::Completed,
            TurnOutcome::Failed,
            TurnOutcome::Interrupted,
        ] {
            let encoded = serde_json::to_value(o).unwrap();
            assert_eq!(serde_json::from_value::<TurnOutcome>(encoded).unwrap(), o);
        }
    }

    #[test]
    fn unknown_persisted_value_is_a_named_error_not_a_default() {
        let err = SessionStatus::from_str("bogus").unwrap_err();
        assert_eq!(err.kind, "session status");
        assert_eq!(err.value, "bogus");
        assert!(TaskOutcome::from_str("done").is_err());
    }

    /// Rows written before the host-owned verification gate was removed carry
    /// `verified` / `completed_unverified` as the terminal wire value. Replay
    /// must still read them as `Completed`; rejecting them makes whole
    /// sessions, and every index that projects them, unreadable.
    #[test]
    fn legacy_verified_wire_values_read_as_completed() {
        for legacy in ["verified", "completed_unverified"] {
            assert_eq!(
                TaskOutcome::from_str(legacy).unwrap(),
                TaskOutcome::Completed,
                "{legacy} must read as completed"
            );
            let decoded: TaskOutcome = serde_json::from_value(serde_json::json!(legacy))
                .unwrap_or_else(|error| panic!("{legacy} must decode: {error}"));
            assert_eq!(decoded, TaskOutcome::Completed);
        }
        // The legacy spelling is read-only: it is never written again.
        assert_eq!(
            serde_json::to_value(TaskOutcome::Completed).unwrap(),
            serde_json::json!("completed")
        );
    }
}
