//! Coding-domain child spawn identity and snapshot vocabulary.
//!
//! Mechanical child stop/limit types remain in `leveler-lifecycle`. This
//! module carries the Coding workflow fields fixed at spawn (write scope,
//! pinned model, brief) with the same serde representation as before the
//! split.
//!
//! Declarative agent definitions are retired. Legacy rows that carry the
//! removed `tools` or `agent` fields still parse (serde ignores unknown
//! fields) and resume as generic role children.

use serde::{Deserialize, Serialize};

/// What re-creates a delegated child's activation, plus the spawn-time
/// identity fixed with it: everything its spawn determined that is not in its
/// own transcript. Recorded on the child's durable start so a later window can
/// continue the same child instead of guessing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildSpawnSpec {
    /// The child's short task title, fixed at spawn: a stable, scannable name
    /// for the delegated task, distinct from the full `task` instructions the
    /// child runs on. Persisted with the spawn record so replay and resume
    /// reconstruct the same identity. `None` on children recorded before
    /// titles existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The exclusive write scope fixed at spawn (empty for late-bound or
    /// read-only children).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// A pinned `provider/model`, when the child does not run on its parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// A round cap the child was given (0 = its role's default).
    #[serde(default)]
    pub max_rounds: u32,
    /// Whether the parent continued while the child ran.
    #[serde(default)]
    pub background: bool,
}
