//! Spawn admission for `spawn_agent`: the delegated child's capability class.
//!
//! The parent chooses a role/profile (`default`, `explorer`, `worker`) and an
//! optional write scope; the role contract fixes every tool bound.

use leveler_coding_workflow::ChildSpawnSpec;

use super::Executor;
use crate::child_profile::{AgentRole, ChildProfile};

/// What an admitted spawn runs as.
#[derive(Debug)]
pub(crate) struct SpawnAdmission {
    pub profile: ChildProfile,
    /// Everything but `files` and `background`, which the call supplies.
    pub spec: ChildSpawnSpec,
    /// A harness-provided brief (the review seat's instructions), when any.
    pub brief: Option<String>,
}

impl Executor {
    /// Admit one `spawn_agent` call.
    pub(crate) async fn admit_spawn_call(
        &self,
        profile: Option<&str>,
        role: Option<&str>,
        files: &[String],
    ) -> Result<SpawnAdmission, String> {
        // A Lead Reviewer may launch read-only independent investigations.
        // This is a role-scoped admission, not the ordinary spawn surface:
        // the advertised schema has no role/agent/files fields, and a call
        // that supplies one anyway is refused instead of silently downgraded.
        if self.depth == 1 && self.agent_role == AgentRole::Reviewer {
            if !self.policy.review_investigation {
                return Err(
                    "Independent review investigation is disabled for this review; complete \
                     the review directly."
                        .into(),
                );
            }
            if let Some(value) = profile {
                return Err(format!(
                    "A review investigation cannot request profile `{value}`. It always runs \
                     read-only; state the objective in `task`."
                ));
            }
            if let Some(value) = role {
                return Err(format!(
                    "A review investigation cannot request role `{value}`. It always runs \
                     read-only; state the objective in `task`."
                ));
            }
            if !files.is_empty() {
                return Err(
                    "A review investigation cannot take a write scope. It is read-only and \
                     holds no mutation tool."
                        .into(),
                );
            }
            return Ok(SpawnAdmission {
                profile: ChildProfile::investigator(),
                spec: ChildSpawnSpec {
                    max_rounds: crate::sub_agent::REVIEW_INVESTIGATION_MAX_ROUNDS,
                    ..ChildSpawnSpec::default()
                },
                brief: None,
            });
        }
        // An explorer is read-only. A spawned default or worker child would
        // inherit the session's write authority, which is exactly the role
        // boundary the explorer is supposed to hold. It reports what needs a
        // writer instead of creating one.
        if self.agent_role == AgentRole::Explorer {
            return Err(
                "An explorer is read-only and cannot delegate: a spawned writer would \
                 inherit write authority the explorer does not hold. Report what needs \
                 a writer to the parent."
                    .into(),
            );
        }
        // An investigation is a leaf. This is defense in depth: its candidate
        // surface already omits spawn_agent, and its depth would also fail the
        // ordinary gate.
        if self.agent_role == AgentRole::Investigator {
            return Err(
                "An investigation child cannot delegate further. Report what you established \
                 to the Lead Reviewer."
                    .into(),
            );
        }
        ChildProfile::admit_spawn(profile, role, files).map(|profile| SpawnAdmission {
            profile,
            spec: ChildSpawnSpec::default(),
            brief: None,
        })
    }
}
