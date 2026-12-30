//! Child capability contract: why a child exists, what it may do, and what
//! it must return.
//!
//! This is the single resolve point for delegated-agent capability. It used
//! to be a `Copy` bag of flags on [`AgentRole`]. The flags still exist as
//! methods (`read_only`, `requires_scope`, …) derived from the policies
//! below, so call sites cannot drift from the named contract.

use serde::{Deserialize, Serialize};

use leveler_tools::ToolRegistry;

/// Tools that manage schedules outside the one task a child was delegated.
/// User-global schedules are top-level work, and a session wakeup creates
/// future turns in the parent conversation; neither belongs to a delegated
/// child. Both are removed from every child class and refused at admission
/// even when the session profile is Full.
pub(crate) const PARENT_ONLY_TOOLS: &[&str] =
    &["schedule_inspect", "schedule_manage", "session_schedule"];

/// A sub-agent's role: its toolset and how it is prompted. Delegation is
/// CC-style star topology — the parent spawns focused workers/explorers and
/// collects their reports; sub-agents don't talk to each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentRole {
    /// Full toolset (default when unspecified).
    Default,
    /// Read-only: investigates and reports; cannot modify the workspace.
    Explorer,
    /// Writes code, pinned to an explicit set of owned files.
    Worker,
    /// Read-only independent review of a change the parent already made.
    /// Launched by the harness when policy says the change warrants one, so it
    /// is the one role a model cannot ask for.
    Reviewer,
    /// Read-only independent investigation under a review seat. Harness-only:
    /// a model cannot request it, it cannot spawn further children, and it
    /// inherits the review's object and authorisation.
    Investigator,
}

impl AgentRole {
    /// Model-facing parse. Omitted or empty → Default. `"reviewer"` is
    /// harness-only and an unknown word is not a role: both are refused with
    /// the reason, never read as Default — Default holds write tools, so a
    /// mistyped `explorer` would otherwise gain authority.
    pub(crate) fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("default") => Ok(AgentRole::Default),
            Some("explorer") => Ok(AgentRole::Explorer),
            Some("worker") => Ok(AgentRole::Worker),
            Some("reviewer") => Err(
                "role='reviewer' is harness-launched independent verification; spawn_agent \
                 cannot request it. Use role='explorer' to investigate, or omit role."
                    .into(),
            ),
            Some("investigator") => Err(
                "role='investigator' is harness-launched independent investigation; \
                 spawn_agent cannot request it. Use role='explorer' to investigate, or \
                 omit role."
                    .into(),
            ),
            Some(other) => Err(format!(
                "Unknown role `{other}`. Roles: explorer, worker, default (or omit role)."
            )),
        }
    }

    /// Strict parse of a known role label, including `reviewer`.
    pub(crate) fn from_label(s: &str) -> Option<Self> {
        Some(match s.trim() {
            "default" => AgentRole::Default,
            "explorer" => AgentRole::Explorer,
            "worker" => AgentRole::Worker,
            "reviewer" => AgentRole::Reviewer,
            "investigator" => AgentRole::Investigator,
            _ => return None,
        })
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            AgentRole::Default => "default",
            AgentRole::Explorer => "explorer",
            AgentRole::Worker => "worker",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Investigator => "investigator",
        }
    }
}

/// Which tool *class* the child holds. Maps onto existing registry subsets;
/// never a per-role × tool-name matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToolAccess {
    /// Observe-class tools (read / search). Explorer.
    ReadSearch,
    /// Same physical registry as [`Self::ReadSearch`]. Named separately so
    /// the contract can say "this child judges tests". The one `command` tool
    /// is admitted under the read-only role ceiling; its workspace writes are
    /// denied at the OS boundary.
    ReadTest,
    /// Full non-MCP tools, serialised, pinned to an exclusive scope. Worker.
    WriteScoped,
    /// Full non-MCP tools, late-bound claim. Default child.
    Inherit,
}

/// Tool permission policy. Enforced by the existing registry + ownership
/// fence, not by prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ToolPolicy {
    pub access: ToolAccess,
}

/// How the child may touch the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceMode {
    ReadOnly,
    /// Default child: no files at spawn; `claim_write_scope` after reading.
    LateBound,
    /// Worker: exclusive `files` required at spawn admission.
    ControlledMutation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkspacePolicy {
    pub mode: WorkspaceMode,
    /// Worker: non-empty `files` required at spawn.
    pub requires_explicit_scope: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RuntimePolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    pub serial_tools: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BudgetPolicy {
    /// Children share the parent's residual spend (already true).
    pub inherits_residual: bool,
    /// Wall-clock cap in seconds. Must match [`crate::sub_agent::SUB_AGENT_MAX_DURATION`].
    pub max_duration_secs: u64,
}

/// Wall-clock cap every child inherits. Keep in lockstep with
/// [`crate::sub_agent::SUB_AGENT_MAX_DURATION`].
pub(crate) const CHILD_MAX_DURATION_SECS: u64 = 20 * 60;

/// Wall clock reserved at the end of a child's cap for it to turn what it has
/// established into a final report. The hard cap above is unchanged — this
/// only decides whether the child gets to synthesize before it is cut off.
///
/// Sized from measurement, not taste: on this repository a model round over a
/// full child transcript returned in 70–120 s, so three minutes fits one
/// synthesis round (plus a bounded closing check) with margin while staying
/// well under the 20-minute cap.
pub(crate) const CHILD_FINALIZATION_GRACE_SECS: u64 = 3 * 60;

/// The capability contract of one child. Resolved in exactly one place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChildProfile {
    pub id: String,
    pub name: String,
    pub role: AgentRole,
    pub tool_policy: ToolPolicy,
    pub workspace_policy: WorkspacePolicy,
    pub runtime_policy: RuntimePolicy,
    pub budget_policy: BudgetPolicy,
}

impl ChildProfile {
    /// Physically read-only toolset (`read_only_role_subset`): no mutating tool is
    /// even advertised, so denial is structural, not behavioral.
    pub fn read_only(&self) -> bool {
        matches!(self.workspace_policy.mode, WorkspaceMode::ReadOnly)
    }

    /// Spawn admission requires a non-empty exclusive `files` scope.
    pub fn requires_scope(&self) -> bool {
        self.workspace_policy.requires_explicit_scope
    }

    pub fn max_rounds(&self) -> Option<u32> {
        self.runtime_policy.max_rounds
    }

    pub fn serial_tools(&self) -> bool {
        self.runtime_policy.serial_tools
    }

    /// `(profile_id, profile_role, read_only)` for events and projections.
    ///
    /// The third field used to be a list of capability labels
    /// (`repository_analysis`, `code_review`, …) — a taxonomy that described
    /// a child rather than bounding it, and that no runtime decision read.
    /// What every consumer actually wanted is the structural fact: may this
    /// child write? The TUI tried to derive it by scanning the labels for
    /// "write"/"edit"/"apply_patch", none of which a label ever was, so every
    /// profiled child — Workers included — rendered as read-only.
    pub fn trace_fields(&self) -> (String, String, bool) {
        (
            self.id.clone(),
            self.role.label().to_string(),
            self.read_only(),
        )
    }

    /// Apply this profile's tool class to an existing registry.
    ///
    /// Explorer / Reviewer get the read-only role surface: observe-class
    /// tools plus the one `command`, whose writes are denied by the role
    /// ceiling at the OS boundary. Writers keep the full set except MCP
    /// proxies, whose effect cannot be bounded to a claimed scope.
    pub fn apply_to_registry(&self, registry: &ToolRegistry) -> ToolRegistry {
        let class = match self.tool_policy.access {
            ToolAccess::ReadSearch | ToolAccess::ReadTest => registry.read_only_role_subset(),
            ToolAccess::WriteScoped | ToolAccess::Inherit => registry.without_mcp_tools(),
        };
        // Skill authoring changes what future sessions run; it is the
        // top-level agent's, never a delegated child's.
        class
            .without_named(leveler_tools::tools::SKILL_AUTHORING_TOOLS)
            .without_named(PARENT_ONLY_TOOLS)
    }

    /// The unnamed child `spawn_agent(task)` has always produced.
    pub fn default_profile() -> Self {
        Self {
            id: "default".into(),
            name: "Default".into(),
            role: AgentRole::Default,
            tool_policy: ToolPolicy {
                access: ToolAccess::Inherit,
            },
            workspace_policy: WorkspacePolicy {
                mode: WorkspaceMode::LateBound,
                requires_explicit_scope: false,
            },
            runtime_policy: RuntimePolicy {
                max_rounds: None,
                serial_tools: false,
            },
            budget_policy: BudgetPolicy {
                inherits_residual: true,
                max_duration_secs: CHILD_MAX_DURATION_SECS,
            },
        }
    }

    pub fn explorer() -> Self {
        Self {
            id: "explorer".into(),
            name: "Explorer".into(),
            role: AgentRole::Explorer,
            tool_policy: ToolPolicy {
                access: ToolAccess::ReadSearch,
            },
            workspace_policy: WorkspacePolicy {
                mode: WorkspaceMode::ReadOnly,
                requires_explicit_scope: false,
            },
            runtime_policy: RuntimePolicy {
                max_rounds: None,
                serial_tools: false,
            },
            budget_policy: BudgetPolicy {
                inherits_residual: true,
                max_duration_secs: CHILD_MAX_DURATION_SECS,
            },
        }
    }

    pub fn reviewer() -> Self {
        Self {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            role: AgentRole::Reviewer,
            tool_policy: ToolPolicy {
                access: ToolAccess::ReadTest,
            },
            workspace_policy: WorkspacePolicy {
                mode: WorkspaceMode::ReadOnly,
                requires_explicit_scope: false,
            },
            runtime_policy: RuntimePolicy {
                max_rounds: Some(20),
                serial_tools: false,
            },
            budget_policy: BudgetPolicy {
                inherits_residual: true,
                max_duration_secs: CHILD_MAX_DURATION_SECS,
            },
        }
    }

    pub fn worker() -> Self {
        Self {
            id: "worker".into(),
            name: "Worker".into(),
            role: AgentRole::Worker,
            tool_policy: ToolPolicy {
                access: ToolAccess::WriteScoped,
            },
            workspace_policy: WorkspacePolicy {
                mode: WorkspaceMode::ControlledMutation,
                requires_explicit_scope: true,
            },
            runtime_policy: RuntimePolicy {
                max_rounds: None,
                serial_tools: true,
            },
            budget_policy: BudgetPolicy {
                inherits_residual: true,
                max_duration_secs: CHILD_MAX_DURATION_SECS,
            },
        }
    }

    /// Harness-only independent investigation under a review seat. The same
    /// physical read-only surface as an explorer; the distinct role exists so
    /// the runtime can give it `report_investigation`, the review's fixed
    /// object and the review's sensitive-read confinement, and so a resumed
    /// child keeps those facts. It is deliberately not model-requestable and
    /// not part of [`Self::builtins`].
    pub fn investigator() -> Self {
        Self {
            id: "investigator".into(),
            name: "Investigator".into(),
            role: AgentRole::Investigator,
            tool_policy: ToolPolicy {
                access: ToolAccess::ReadSearch,
            },
            workspace_policy: WorkspacePolicy {
                mode: WorkspaceMode::ReadOnly,
                requires_explicit_scope: false,
            },
            runtime_policy: RuntimePolicy {
                max_rounds: None,
                serial_tools: false,
            },
            budget_policy: BudgetPolicy {
                inherits_residual: true,
                max_duration_secs: CHILD_MAX_DURATION_SECS,
            },
        }
    }

    /// The three product profiles plus the Default compatibility profile.
    pub fn builtins() -> [Self; 4] {
        [
            Self::default_profile(),
            Self::explorer(),
            Self::reviewer(),
            Self::worker(),
        ]
    }

    /// Resolve by id. Accepts `explorer` and `builtin.explorer`.
    pub fn lookup(id: &str) -> Option<Self> {
        let key = normalize_profile_id(id)?;
        Self::builtins().into_iter().find(|p| p.id == key)
    }

    /// The capability contract of one child role, resolved in exactly one place.
    pub(crate) fn resolve(role: AgentRole) -> Self {
        let profile = match role {
            AgentRole::Default => Self::default_profile(),
            AgentRole::Explorer => Self::explorer(),
            AgentRole::Worker => Self::worker(),
            AgentRole::Reviewer => Self::reviewer(),
            AgentRole::Investigator => Self::investigator(),
        };
        debug_assert!(
            profile.validate().is_ok(),
            "built-in `{}` must validate: {:?}",
            profile.id,
            profile.validate()
        );
        profile
    }

    /// Structural checks. Built-ins must pass; a hand-built profile that
    /// contradicts itself is refused before it can be spawned.
    pub fn validate(&self) -> Result<(), String> {
        if !is_safe_profile_id(&self.id) {
            return Err(format!(
                "profile id `{}` is not a valid identifier \
                 (lowercase letters, digits, `_`, `-`, `.`; 1–64 chars)",
                self.id
            ));
        }
        if self.name.trim().is_empty() {
            return Err("profile name must not be empty".into());
        }
        let read_only = matches!(self.workspace_policy.mode, WorkspaceMode::ReadOnly);
        let writes = matches!(
            self.tool_policy.access,
            ToolAccess::WriteScoped | ToolAccess::Inherit
        );
        if read_only && writes {
            return Err(format!(
                "profile `{}` is workspace read-only but tool_policy admits writes",
                self.id
            ));
        }
        if !read_only
            && matches!(
                self.tool_policy.access,
                ToolAccess::ReadSearch | ToolAccess::ReadTest
            )
        {
            return Err(format!(
                "profile `{}` admits mutation but tool_policy is read-only",
                self.id
            ));
        }
        if self.role == AgentRole::Worker && !self.workspace_policy.requires_explicit_scope {
            return Err("worker profile must require an explicit file scope".into());
        }
        if read_only && self.workspace_policy.requires_explicit_scope {
            return Err(format!(
                "profile `{}` is read-only and cannot take a write scope",
                self.id
            ));
        }
        Ok(())
    }

    /// Minimal capability negotiation at spawn admission: the requested
    /// capabilities (role + file scope) against the role's profile.
    /// `Err` is an honest denial fed back to the model — never a silent
    /// downgrade.
    pub(crate) fn admit(role: AgentRole, files: &[String]) -> Result<Self, String> {
        Self::admit_profile(Self::resolve(role), files)
    }

    /// [`Self::admit`] for an already-resolved profile (its name and bounds are
    /// derived from the role's fixed contract).
    pub(crate) fn admit_profile(profile: Self, files: &[String]) -> Result<Self, String> {
        let role = profile.role;
        if profile.requires_scope() && files.is_empty() {
            return Err(format!(
                "role='{}' requires a non-empty `files` list naming the files it \
                 exclusively owns; an unscoped writer is not admitted.",
                role.label()
            ));
        }
        if profile.read_only() && !files.is_empty() {
            return Err(format!(
                "role='{}' is read-only and cannot take a `files` write scope. \
                 Use role='worker' for edits, or drop `files` to investigate.",
                role.label()
            ));
        }
        Ok(profile)
    }

    /// Validate a recorded child activation (role label, spec, and declared
    /// read-only bit) before recreating the child executor.
    pub(crate) fn admit_recorded_activation(
        role_label: &str,
        spec: &leveler_coding_workflow::ChildSpawnSpec,
        declared_read_only: Option<bool>,
    ) -> Result<Self, String> {
        let role = AgentRole::from_label(role_label)
            .ok_or_else(|| format!("unknown child role `{role_label}`"))?;
        let profile = Self::admit(role, &spec.files)?;
        if let Some(declared) = declared_read_only
            && declared != profile.read_only()
        {
            return Err(format!(
                "recorded read_only={declared} contradicts role='{}' ({})",
                role.label(),
                if profile.read_only() {
                    "read-only"
                } else {
                    "writable"
                }
            ));
        }
        Ok(profile)
    }

    /// Model-facing spawn admission. `profile` is the new optional argument;
    /// `role` is the historical alias. Omit both → Default.
    ///
    /// `profile=reviewer` is refused: independent review is harness-launched.
    /// Unknown ids are refused. Conflicting `profile` + `role` is refused.
    pub(crate) fn admit_spawn(
        profile: Option<&str>,
        role: Option<&str>,
        files: &[String],
    ) -> Result<Self, String> {
        if let Some(raw) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            let key = normalize_profile_id(raw).unwrap_or_default();
            if key == "investigator" {
                return Err(
                    "profile='investigator' is harness-launched independent investigation \
                     under a review; spawn_agent cannot request it. Use profile='explorer' \
                     to investigate, or omit profile."
                        .into(),
                );
            }
            let resolved = Self::lookup(raw).ok_or_else(|| unknown_profile_message(raw))?;
            if resolved.role == AgentRole::Reviewer {
                return Err(
                    "profile='reviewer' is harness-launched independent verification; \
                     spawn_agent cannot request it. Use profile='explorer' to investigate, \
                     or omit profile."
                        .into(),
                );
            }
            if let Some(role_raw) = role.map(str::trim).filter(|s| !s.is_empty())
                && AgentRole::parse(Some(role_raw))? != resolved.role
            {
                return Err(format!(
                    "profile='{raw}' is role '{}' but role='{role_raw}' was also set. \
                     Pick one.",
                    resolved.role.label()
                ));
            }
            return Self::admit(resolved.role, files);
        }
        Self::admit(AgentRole::parse(role)?, files)
    }
}

fn normalize_profile_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let key = lower.strip_prefix("builtin.").unwrap_or(&lower);
    if is_safe_profile_id(key) {
        Some(key.to_string())
    } else {
        None
    }
}

fn is_safe_profile_id(s: &str) -> bool {
    let len = s.len();
    (1..=64).contains(&len)
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
}

fn unknown_profile_message(raw: &str) -> String {
    format!(
        "Unknown profile `{raw}`. Built-in: default, explorer, worker. \
         Reviewer and investigator are harness-launched. Omit profile to spawn the default child."
    )
}

/// Trace fields for a built-in (or parsed) profile, so the engine's
/// harness-launched reviewer emits the same shape as `spawn_agent` children.
pub fn child_profile_trace(role: &str) -> (String, String, bool) {
    let profile = ChildProfile::lookup(role)
        .or_else(|| AgentRole::from_label(role).map(ChildProfile::resolve))
        .unwrap_or_else(ChildProfile::default_profile);
    profile.trace_fields()
}

/// Validate a recorded child activation for a host-side follow-up admission.
/// The runtime enforces the same rule before rebuilding the child executor.
pub fn validate_child_activation(
    role_label: &str,
    spec: &leveler_coding_workflow::ChildSpawnSpec,
    declared_read_only: Option<bool>,
) -> Result<(), String> {
    ChildProfile::admit_recorded_activation(role_label, spec, declared_read_only).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_validate() {
        for p in ChildProfile::builtins() {
            p.validate().unwrap_or_else(|e| panic!("{}: {e}", p.id));
        }
    }

    /// Each built-in is a bundle of STRUCTURAL bounds — what it may touch and
    /// for how long — with no semantic self-description. Every assertion here
    /// is something the runtime enforces.
    #[test]
    fn the_builtins_are_the_documented_bounds() {
        let d = ChildProfile::default_profile();
        assert_eq!(d.role, AgentRole::Default);
        assert!(!d.read_only());
        assert!(!d.requires_scope(), "the default child claims late");
        assert_eq!(d.tool_policy.access, ToolAccess::Inherit);
        assert_eq!(d.workspace_policy.mode, WorkspaceMode::LateBound);
        assert_eq!(d.max_rounds(), None);
        assert!(!d.serial_tools());

        let e = ChildProfile::explorer();
        assert!(e.read_only(), "an explorer holds no mutating tool at all");
        assert!(!e.requires_scope());
        assert_eq!(e.tool_policy.access, ToolAccess::ReadSearch);

        let r = ChildProfile::reviewer();
        assert!(r.read_only());
        assert_eq!(r.max_rounds(), Some(20), "a reviewer is bounded");

        let w = ChildProfile::worker();
        assert!(!w.read_only());
        assert!(w.requires_scope(), "an unscoped writer is not admitted");
        assert!(w.serial_tools(), "parallel writes conflict");
        assert_eq!(w.workspace_policy.mode, WorkspaceMode::ControlledMutation);
    }

    /// The bound the trace carries is the structural one. It used to be a list
    /// of capability labels, which the TUI then scanned for "write"/"edit" —
    /// words no label ever was, so every profiled child read as read-only.
    #[test]
    fn the_trace_carries_the_write_bound_not_a_taxonomy() {
        for (role, read_only) in [
            (AgentRole::Explorer, true),
            (AgentRole::Reviewer, true),
            (AgentRole::Worker, false),
            (AgentRole::Default, false),
        ] {
            let (id, role_label, traced) = ChildProfile::resolve(role).trace_fields();
            assert_eq!(role_label, role.label());
            assert_eq!(traced, read_only, "{id} must trace its real write bound");
        }
        assert!(!child_profile_trace("worker").2);
        assert!(child_profile_trace("explorer").2);
    }

    /// A profile that contradicts itself is refused before it can be spawned.
    #[test]
    fn a_self_contradictory_profile_is_refused() {
        let mut p = ChildProfile::explorer();
        p.tool_policy.access = ToolAccess::WriteScoped;
        assert!(p.validate().is_err(), "read-only workspace + write tools");

        let mut w = ChildProfile::worker();
        w.workspace_policy.requires_explicit_scope = false;
        assert!(w.validate().is_err(), "an unscoped worker is not a worker");

        let mut bad_id = ChildProfile::explorer();
        bad_id.id = "../etc".into();
        assert!(bad_id.validate().is_err());
    }

    #[test]
    fn a_read_only_role_is_refused_a_write_scope_and_a_writer_needs_one() {
        assert!(ChildProfile::admit(AgentRole::Worker, &[]).is_err());
        assert!(ChildProfile::admit(AgentRole::Worker, &["a.rs".into()]).is_ok());
        assert!(ChildProfile::admit(AgentRole::Explorer, &["a.rs".into()]).is_err());
        assert!(ChildProfile::admit(AgentRole::Explorer, &[]).is_ok());
    }

    /// The reviewer is harness-launched: a model cannot ask for one, and a
    /// conflicting profile/role pair is refused rather than silently resolved.
    #[test]
    fn spawn_admission_refuses_reviewer_unknown_and_conflicting_requests() {
        assert!(ChildProfile::admit_spawn(Some("reviewer"), None, &[]).is_err());
        assert!(ChildProfile::admit_spawn(Some("nonsense"), None, &[]).is_err());
        assert!(
            ChildProfile::admit_spawn(Some("explorer"), Some("worker"), &[]).is_err(),
            "profile and role must not disagree"
        );
        assert_eq!(
            ChildProfile::admit_spawn(Some("builtin.explorer"), None, &[])
                .unwrap()
                .role,
            AgentRole::Explorer,
            "the `builtin.` prefix resolves to the same profile"
        );
        assert_eq!(
            ChildProfile::admit_spawn(None, None, &[]).unwrap().role,
            AgentRole::Default
        );
    }

    /// A role word the model got wrong is refused, not read as `default`.
    /// `default` holds write tools, so a typo for `explorer` used to buy the
    /// child MORE authority than asked for — the opposite of an honest denial.
    #[test]
    fn an_unknown_or_harness_only_role_word_is_refused() {
        let unknown = ChildProfile::admit_spawn(None, Some("explorr"), &[]).unwrap_err();
        assert!(unknown.contains("explorr"), "{unknown}");
        let reviewer = ChildProfile::admit_spawn(None, Some("reviewer"), &[]).unwrap_err();
        assert!(reviewer.contains("harness"), "{reviewer}");
        assert_eq!(
            ChildProfile::admit_spawn(None, Some("default"), &[])
                .unwrap()
                .role,
            AgentRole::Default
        );
        assert_eq!(
            ChildProfile::admit_spawn(None, Some("  "), &[])
                .unwrap()
                .role,
            AgentRole::Default,
            "an empty role is an omitted role"
        );
        assert_eq!(
            ChildProfile::admit_spawn(None, None, &[]).unwrap().role,
            AgentRole::Default
        );
    }

    /// With `profile` set, a role word still has to be a role word: an
    /// unknown one is refused, not skipped.
    #[test]
    fn an_unknown_role_beside_a_profile_is_refused() {
        let err = ChildProfile::admit_spawn(Some("worker"), Some("explorr"), &["a.rs".into()])
            .unwrap_err();
        assert!(err.contains("explorr"), "{err}");
    }

    /// `reviewer` and `investigator` are not model-facing role words, but
    /// they ARE valid labels when the harness resolves one by name.
    #[test]
    fn role_parsing_keeps_review_roles_harness_only() {
        assert!(AgentRole::parse(Some("reviewer")).is_err());
        assert!(AgentRole::parse(Some("investigator")).is_err());
        assert!(ChildProfile::admit_spawn(None, Some("investigator"), &[]).is_err());
        assert!(
            ChildProfile::admit_spawn(Some("investigator"), None, &[])
                .unwrap_err()
                .contains("investigator")
        );
        assert_eq!(AgentRole::parse(Some("explorer")), Ok(AgentRole::Explorer));
        assert_eq!(AgentRole::parse(None), Ok(AgentRole::Default));
        assert_eq!(AgentRole::from_label("reviewer"), Some(AgentRole::Reviewer));
        assert_eq!(
            AgentRole::from_label("investigator"),
            Some(AgentRole::Investigator)
        );
        assert_eq!(AgentRole::from_label("nonsense"), None);
        assert!(
            !ChildProfile::builtins()
                .iter()
                .any(|profile| profile.role == AgentRole::Investigator),
            "an investigation is launched by a review, never selected like a product profile"
        );
        let investigator = ChildProfile::resolve(AgentRole::Investigator);
        assert!(investigator.read_only());
        assert!(!investigator.requires_scope());
        assert!(investigator.validate().is_ok());
    }

    #[test]
    fn every_child_shares_one_wall_clock_bound() {
        for p in ChildProfile::builtins() {
            assert_eq!(p.budget_policy.max_duration_secs, CHILD_MAX_DURATION_SECS);
            assert!(p.budget_policy.inherits_residual);
        }
    }

    /// Schedules belong to the user, not to the task a child was delegated.
    /// A child that inherited `schedule_manage` could edit or delete unrelated
    /// automations; the projection must physically remove both scheduler tools
    /// from every child class.
    #[test]
    fn no_delegated_child_holds_the_users_global_scheduler() {
        struct NamedTool(&'static str);

        #[async_trait::async_trait]
        impl leveler_tools::Tool for NamedTool {
            fn name(&self) -> &str {
                self.0
            }
            fn description(&self) -> &str {
                "test tool"
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({"type": "object"})
            }
            fn risk(&self) -> leveler_execution::RiskLevel {
                leveler_execution::RiskLevel::Safe
            }
            async fn execute(
                &self,
                _input: serde_json::Value,
                _context: leveler_tools::ToolContext,
                _cancellation: tokio_util::sync::CancellationToken,
            ) -> Result<leveler_tools::tool::ToolOutput, leveler_tools::ToolError> {
                Err(leveler_tools::tool::ToolError::NotFound(
                    "test tool does not execute".into(),
                ))
            }
        }

        let mut registry = ToolRegistry::new();
        for name in [
            "schedule_inspect",
            "schedule_manage",
            "session_schedule",
            "read",
        ] {
            registry.register(std::sync::Arc::new(NamedTool(name)));
        }
        for role in [
            AgentRole::Default,
            AgentRole::Explorer,
            AgentRole::Worker,
            AgentRole::Reviewer,
            AgentRole::Investigator,
        ] {
            let projected = ChildProfile::resolve(role).apply_to_registry(&registry);
            for name in PARENT_ONLY_TOOLS {
                assert!(
                    projected.get(name).is_none(),
                    "{role:?} must not hold the parent-only tool {name}"
                );
            }
        }
        let top_level = ChildProfile::default_profile().apply_to_registry(&registry);
        assert!(
            top_level.get("read").is_some(),
            "the projection only removes parent-only tools"
        );
    }
}
