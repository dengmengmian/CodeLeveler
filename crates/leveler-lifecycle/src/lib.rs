//! Generic **runtime lifecycle** vocabulary.
//!
//! [`runtime`] carries the mechanical session/task/turn states and terminal
//! classes any domain can understand: [`SessionStatus`], [`TaskOutcome`],
//! [`TurnOutcome`], [`StopReason`], [`ChildStop`], [`ChildLimit`] and the
//! persisted-value error [`UnknownVariant`]. It has no production dependency on
//! any other workspace crate and never references a Coding workflow phase.
//!
//! Coding workflow vocabulary (AgentState, plan, requirements, verification
//! reports, review findings, goal checkpoints, child spawn identity, …) lives
//! in `leveler-coding-workflow`, which depends on this crate — never the
//! reverse. A generic runtime consumer depends only on this crate.
//!
//! ## Runtime authority boundary
//!
//! The runtime owns mechanical truth: which files changed, which commands ran
//! and how they exited, whether a check ran after the latest edit. The model
//! owns semantic interpretation of the goal, and the user owns acceptance.
//! Nothing in this crate claims that a green check proves the user's request
//! was satisfied.
//!
//! Each enum round-trips through a lowercase wire string: `as_str` for
//! persistence, [`std::str::FromStr`] for decode. An unknown persisted value is
//! a named [`UnknownVariant`] error — never a guessed default.

#![forbid(unsafe_code)]

pub mod runtime;

pub use runtime::{
    ChildLimit, ChildStop, SessionStatus, StopReason, TaskOutcome, TurnOutcome, UnknownVariant,
};
