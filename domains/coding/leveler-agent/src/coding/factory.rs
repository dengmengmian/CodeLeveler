//! The single source of `Executor` construction (plan B2).
//!
//! Every path (direct goal, chat, node) builds its executor here, so there is
//! exactly ONE derivation of the execution configuration — since the model-tier
//! retirement that derivation is `resolve_execution_policy`, fed by model facts
//! and the eval-only ablation seam instead of a bound `ModelPolicy`.

use std::sync::Arc;

use crate::{
    ContinuationPolicy, Executor, StepLimits, SubAgentExecutionPolicies, SubAgentExecutionPolicy,
};
use leveler_model::{ModelRef, ModelRuntime};
use leveler_tools::{ToolContext, ToolRegistry};

use crate::coding::policy::{ExecutionOverrides, ExecutionRole, resolve_execution_policy};
use leveler_engine::EngineError;

/// Session-scoped provider-token point at which another **soft** context fold
/// becomes worth trying. Shared across turns so a soft fold that could not
/// bring the provider-measured request below the quality boundary is not
/// re-attempted every turn. The hard capacity ignores this gate.
pub type SharedSoftFoldRetry = Arc<std::sync::Mutex<Option<u64>>>;

/// What kind of turn the executor will drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnProfile {
    /// Top-level user goal: goal mode on, caller-selected continuation/limits.
    Goal {
        continuation: ContinuationPolicy,
        limits: StepLimits,
        /// This turn continues the goal already active in the session — the
        /// runtime issued it after a refused close — rather than opening a
        /// new one. Nothing else distinguishes the two: both run as
        /// `TurnKind::User` with `TurnInput::Content`, and the prior
        /// `closing` flag reads the same either way. Without an explicit
        /// identity the seeder took "a close was attempted" for "the epoch
        /// is finished" and dropped every mutation and verification.
        continues_active_goal: bool,
    },
    /// Conversational turn: same execution controls, goal mode off.
    Chat {
        continuation: ContinuationPolicy,
        limits: StepLimits,
    },
    /// Scoped worker turn: caller-selected continuation/limits/paths, goal mode off.
    Node {
        continuation: ContinuationPolicy,
        limits: StepLimits,
        write_allowlist: Option<Vec<String>>,
    },
}

/// Host-handled `update_goal(complete|blocked)` is required only for Goal turns.
pub fn profile_enables_goal_mode(profile: &TurnProfile) -> bool {
    matches!(profile, TurnProfile::Goal { .. })
}

/// The policy/profile-derived executor shape, factored out as a pure function
/// The hard resource limits for a turn profile. Top-level turns default to no
/// resource ceiling; callers may layer explicit token/cost/duration budgets on
/// them. Node constraints are explicit and independent from turn continuation.
pub fn profile_step_limits(profile: &TurnProfile) -> StepLimits {
    match profile {
        TurnProfile::Goal { limits, .. } | TurnProfile::Chat { limits, .. } => *limits,
        TurnProfile::Node { limits, .. } => *limits,
    }
}

/// Builds executors for engine turns. Owns the shared runtime/registry/tool
/// context/model; profile read failures are hard errors (no silently ungated
/// executors). `overrides` is the eval-only ablation seam — production
/// assembly leaves it `None`.
pub struct ExecutorFactory {
    pub runtime: Arc<dyn ModelRuntime>,
    pub registry: Arc<ToolRegistry>,
    /// Host-owned source of tools that can appear while a turn is running (an
    /// external catalog whose server started late). `None` for hosts that have
    /// no such catalog.
    pub tool_discovery: Option<Arc<dyn leveler_tools::tool::ToolDiscovery>>,
    pub capabilities: Option<Arc<crate::capability::CapabilityDisclosure>>,
    pub tool_context: ToolContext,
    pub model: ModelRef,
    /// The turn-scoped live model switch channel, when the host exposes this
    /// turn to switching. Attached only to the TOP-LEVEL turn executor
    /// (`coding::turn`), never copied onto review or delegated executors.
    pub model_switch: Option<std::sync::Arc<crate::live_model::LiveModelSwitch>>,
    pub commit_co_author: bool,
    pub overrides: Option<ExecutionOverrides>,

    /// The process-lived background task registry, so terminal settlement can
    /// reap this session's detached processes. Held here rather than fished
    /// out of the tool context: reaping is the engine's job, not a tool's.
    pub background_tasks: Arc<leveler_execution::BackgroundTaskRegistry>,
    /// SEC-1 permission rules (may be empty).
    pub permission_rules: leveler_execution::PermissionRuleSet,
    /// Shared session/project resource grant persistence.
    pub resource_grants: Arc<dyn leveler_storage::ResourceGrantStore>,
    /// Project permission-rules file; `ApproveAlways` persists new rules here.
    pub permission_rules_path: Option<std::path::PathBuf>,
    /// SEC-8 tool hooks (may be empty).
    pub hook_runner: leveler_execution::HookRunner,
    /// Mid-turn user input for the main turn, when the host supplies any.
    /// Sub-agents deliberately do not inherit it (see `Executor::child_for_role_on`).
    pub steering: Option<Arc<dyn crate::SteeringSource>>,
    /// When false, top-level executors do not advertise `spawn_agent`.
    pub allow_delegation: bool,
    /// When false, top-level executors do not advertise `request_user_input`.
    /// An unattended surface pays no schema for a host it does
    /// not have (see [`Executor::with_host_input`]).
    pub allow_host_input: bool,
    /// Whether the harness launches an independent reviewer at closure.
    /// Default `Off`; only explicit configuration turns it on.
    pub independent_review: crate::coding::policy::IndependentReviewPolicy,
    /// Session-scoped provider usage anchor shared across turns (`None` for
    /// library/eval callers).
    pub context_usage_anchor: Option<leveler_model::SharedContextUsageAnchor>,
    /// Session-scoped soft-fold retry point shared by the entry path and the
    /// drive (`None` for library/eval callers).
    pub soft_fold_retry_at: Option<SharedSoftFoldRetry>,
    /// Host-supplied release of one Agent's browser/profile scope when a
    /// delegated child finishes. `None` for hosts without a browser.
    pub browser_scope_cleanup: Option<crate::executor::ScopeCleanup>,
    /// Host-provided session identity/assignment brief (persistent Bot SOUL,
    /// when this turn belongs to one). Generic: the factory does not know what
    /// produced the text, and it never grants authority.
    pub session_brief: Option<String>,
    /// Compact host-supplied reminder for the current request, rendered after
    /// the transcript (RequestEphemeral). Used when long history or summaries
    /// could otherwise compete with the current identity/policy facts.
    pub session_reminder: Option<String>,
}

impl ExecutorFactory {
    /// `task` is the turn's raw request text when the caller has it (fresh
    /// Goal/Content turns; `None` for resumes). It is not classified: the
    /// runtime no longer grades a request as implementation-shaped or not.
    pub async fn build(
        &self,
        profile: TurnProfile,
        _task: Option<&str>,
    ) -> Result<Executor, EngineError> {
        let model_profile = self
            .runtime
            .profile(&self.model)
            .await
            .map_err(|e| EngineError::Config(format!("cannot read model profile: {e}")))?;
        let resolved = resolve_execution_policy(
            &model_profile,
            ExecutionRole::Main,
            &profile,
            self.overrides.as_ref(),
        );
        let child_policy = |role| {
            let policy =
                resolve_execution_policy(&model_profile, role, &profile, self.overrides.as_ref());
            SubAgentExecutionPolicy {
                max_parallel_tools: policy.max_parallel_tools,
                reasoning_effort: policy.reasoning_effort,
            }
        };
        let child_policies = SubAgentExecutionPolicies {
            default: child_policy(ExecutionRole::Default),
            explorer: child_policy(ExecutionRole::Explorer),
            worker: child_policy(ExecutionRole::Worker),
        };

        let continuation = match &profile {
            TurnProfile::Goal { continuation, .. } | TurnProfile::Chat { continuation, .. } => {
                *continuation
            }
            TurnProfile::Node { continuation, .. } => *continuation,
        };
        // Per-model tool-result budget rides the turn's tool context.
        let mut tool_context = self.tool_context.clone();
        tool_context.policy.tool_output_budget = resolved.max_tool_output_bytes;
        let mut executor = Executor::new(
            self.runtime.clone(),
            self.registry.clone(),
            tool_context,
            self.model.clone(),
            0,
        )
        .with_capabilities(self.capabilities.clone())
        .with_tool_discovery_opt(self.tool_discovery.clone())
        .with_background_tasks(self.background_tasks.clone())
        .with_browser_scope_cleanup(self.browser_scope_cleanup.clone())
        .with_continuation_policy(continuation)
        .with_max_output_tokens(resolved.max_output_tokens)
        .with_pricing(model_profile.pricing)
        .with_context_policy(resolved.context_policy)
        .with_reasoning_replay(resolved.reasoning_replay)
        .with_reasoning_effort(resolved.reasoning_effort)
        .with_thinking_disabled(resolved.thinking_disabled)
        .with_context_trace(resolved.context_trace)
        .with_investigation_batching(resolved.investigation_batching)
        .with_post_edit_action_throughput(resolved.post_edit_action_throughput)
        .with_reasoning_retention(resolved.reasoning_retention)
        .with_permission_rules(self.permission_rules.clone())
        .with_resource_grants(self.resource_grants.clone())
        .with_permission_rules_path(self.permission_rules_path.clone())
        .with_hook_runner(self.hook_runner.clone())
        .with_steering_opt(self.steering.clone())
        .with_seed_input_id(self.steering.as_ref().and_then(|s| s.seed_input_id()))
        .with_commit_co_author(self.commit_co_author)
        .with_execution_controls(resolved.max_parallel_tools)
        .with_sub_agent_policies(child_policies)
        .with_delegation(self.allow_delegation)
        .with_host_input(self.allow_host_input)
        .with_agent_brief(self.session_brief.clone())
        .with_session_reminder(self.session_reminder.clone())
        // Every profile carries only the limits explicitly selected by its caller.
        .with_step_limits(profile_step_limits(&profile));
        if let Some(anchor) = &self.context_usage_anchor {
            executor = executor.with_context_usage_anchor(anchor.clone());
        }
        if let Some(retry) = &self.soft_fold_retry_at {
            executor = executor.with_soft_fold_retry(retry.clone());
        }

        executor = if profile_enables_goal_mode(&profile) {
            executor.with_goal_mode(true)
        } else {
            match profile {
                TurnProfile::Node {
                    write_allowlist, ..
                } => executor.with_write_allowlist(write_allowlist),
                TurnProfile::Goal { .. } | TurnProfile::Chat { .. } => {
                    executor.with_goal_mode(false)
                }
            }
        };
        Ok(executor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_profiles_have_no_default_resource_ceiling() {
        for profile in [
            TurnProfile::Goal {
                continuation: ContinuationPolicy::UntilTerminal,
                limits: StepLimits::default(),
                continues_active_goal: false,
            },
            TurnProfile::Chat {
                continuation: ContinuationPolicy::UntilTerminal,
                limits: StepLimits::default(),
            },
        ] {
            let limits = profile_step_limits(&profile);
            assert_eq!(
                limits.max_duration, None,
                "{profile:?} must run until terminal"
            );
            assert_eq!(
                limits.max_commands, None,
                "interactive runs do not cap commands"
            );
            assert_eq!(
                limits.max_modified_files, None,
                "interactive runs do not cap modified files"
            );
        }
    }

    #[test]
    fn only_goal_profile_enables_goal_mode() {
        let goal = TurnProfile::Goal {
            continuation: ContinuationPolicy::UntilTerminal,
            limits: StepLimits::default(),
            continues_active_goal: false,
        };
        let chat = TurnProfile::Chat {
            continuation: ContinuationPolicy::UntilTerminal,
            limits: StepLimits::default(),
        };
        let node = TurnProfile::Node {
            continuation: ContinuationPolicy::UntilTerminal,
            limits: StepLimits::default(),
            write_allowlist: None,
        };
        assert!(profile_enables_goal_mode(&goal));
        assert!(!profile_enables_goal_mode(&chat));
        assert!(!profile_enables_goal_mode(&node));
    }

    #[test]
    fn node_profile_keeps_explicit_safety_constraints() {
        let node = TurnProfile::Node {
            continuation: ContinuationPolicy::UntilTerminal,
            limits: StepLimits {
                max_commands: Some(10),
                max_modified_files: Some(8),
                max_duration: Some(std::time::Duration::from_secs(900)),
                ..StepLimits::default()
            },
            write_allowlist: None,
        };
        let limits = profile_step_limits(&node);
        assert_eq!(limits.max_commands, Some(10));
        assert_eq!(limits.max_modified_files, Some(8));
        assert_eq!(
            limits.max_duration,
            Some(std::time::Duration::from_secs(900))
        );
    }
}
