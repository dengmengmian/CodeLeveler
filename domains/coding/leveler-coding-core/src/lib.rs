//! Product extensions to the domain-independent foundation.
#![forbid(unsafe_code)]

pub use leveler_core::*;
pub mod build_identity;
pub mod home;
pub mod shell_probe;
pub use build_identity::BuildIdentity;
pub use home::{LevelerHome, TOOL_CACHE_LAST_USED_FILE, TOOL_CACHE_LOCK_FILE};
pub mod environment;
pub use environment::{git_diff_stdout, git_stdout, leveler_home_dir, leveler_home_dir_from};

string_id!(
    /// Identifies one long-running goal — a durable intent, distinct from the
    /// turn that executes it. A turn is one execution; a goal outlives it and
    /// may span several work windows and several processes. One task hosts many
    /// goals over its life, so a goal id is not a task id.
    GoalId
);
string_id!(
    /// Identifies one durable goal checkpoint — a derived semantic projection
    /// of a goal's progress at an exact event-log boundary. Distinct from
    /// [`CheckpointId`], which names an in-memory conversation restore point.
    GoalCheckpointId
);
string_id!(
    /// Identifies one user-originated shell execution (`!command`) — a
    /// session-scoped direct host execution. Deliberately NOT a [`ToolCallId`]:
    /// a user shell is not an agent tool call and never enters the model
    /// conversation.
    UserShellId
);
