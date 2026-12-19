//! Coding-domain child spawn identity and snapshot vocabulary.
//!
//! Mechanical child stop/limit types remain in `leveler-lifecycle`. This
//! module carries the Coding workflow fields fixed at spawn (write scope,
//! skills, agent definition, brief) with the same serde representation as
//! before the split.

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
    /// A tool subset the child was restricted to (empty = its role's set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// A round cap the child was given (0 = its role's default).
    #[serde(default)]
    pub max_rounds: u32,
    /// Whether the parent continued while the child ran.
    #[serde(default)]
    pub background: bool,
    /// The declarative agent definition this child was spawned from, as
    /// resolved at spawn. A restarted child continues under this snapshot and
    /// never re-reads the definition's files: editing or deleting the agent
    /// affects future spawns only. `None` for built-in role spawns and for
    /// children recorded before agent definitions existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Box<ChildAgentSnapshot>>,
}

/// The spawn-time identity and bounds of a declarative agent. The rest of the
/// resolved definition travels in [`ChildSpawnSpec`] (`model`, `tools`,
/// `max_rounds`) and in the child's own transcript (its instructions and bound
/// skills, which are part of its first system message).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildAgentSnapshot {
    /// The agent's name, e.g. `security-reviewer`.
    pub name: String,
    /// `project`, `user` or `builtin`.
    pub source: String,
    /// `sha256:<hex>` of the resolved definition.
    pub fingerprint: String,
    /// `read_only`, `writer` or `scoped_writer`.
    pub capability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Versions of bound skills whose references are read on demand.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub skill_reference_versions: std::collections::BTreeMap<String, String>,
    /// The most this child may ever claim, repository-relative.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_secs: Option<u64>,
    /// The child's rendered brief (definition instructions plus bound skill
    /// content), resolved at spawn. Persisted so a resumed child keeps exactly
    /// the instructions it started with, even after the definition on disk
    /// changes; `None` on children recorded before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
}
