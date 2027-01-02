//! The ToolHost boundary: the ONE path by which a model-proposed tool call
//! becomes an execution (convergence plan phase 2).
//!
//! Pipeline: side-effect barrier → pre-hooks → permission rules → profile
//! policy → auto-review/approval → barrier again (the approval outcome must
//! be durable before the side effect it authorizes) → execution. Admission
//! returns an [`AdmittedCall`], the only value [`Executor::dispatch`] and
//! [`Executor::dispatch_raw`] accept — execution without admission does not
//! typecheck, and `tests/tool_host_boundary.rs` trips if any other file in
//! this crate reaches `registry.execute` or the hook gate directly.
//!
//! The loop (drive.rs) keeps what the plan assigns to it: batch scheduling,
//! concurrency constraints, and result feedback order. It cannot execute.

use std::collections::HashSet;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use leveler_coding_grants::{Capability, GrantBinding, GrantRequest};
use leveler_coding_workflow::PlanStep;
use leveler_core::ApprovalId;
use leveler_engine_core::tool_host::{Access, DispatchPermit, OperationScope, ResourceAction};
use leveler_execution::approval::USER_TERMINAL_STOP;
use leveler_execution::{
    ApprovalDecision, ApprovalOutcome, ApprovalRequest, AuthorizationEvidence, CommandView,
    PendingApproval, PolicyDenial, PolicyResolution, Requirement, ResolvedExecutionPolicy,
    ReviewVerdict, RiskLevel, WriteScope, command_is_destructive,
};
use leveler_model::{ContentPart, ToolCall};
use leveler_tools::{ParallelClass, ToolContext, ToolError, ToolRegistry};

use super::dispatch::{
    collect_modified, extract_applied_diff, extract_executed_commands, extract_images, extract_plan,
};
use super::web_latency::WebPhase;
use super::{AgentError, Executor};
use crate::authorization::{
    action_fingerprint, approval_signature, call_needs_host_escape, command_line_for_match,
    extract_command,
};

/// A tool call that has passed the full admission pipeline. Constructed only
/// by [`Executor::admit`]; possession is the proof that hooks, rules, policy,
/// approval, and the side-effect barrier all ran for exactly this call.
pub(crate) struct AdmittedCall {
    registry: Arc<ToolRegistry>,
    model_step: u32,
    pub(crate) call: ToolCall,
    /// The execution context, frozen to `resolved` (PR 5): the tool reads its
    /// write scope and network policy from here, never from the live profile.
    /// Private: only the host dereferences it.
    ctx: ToolContext,
    /// The immutable policy this call executes under.
    resolved: ResolvedExecutionPolicy,
}

impl AdmittedCall {
    pub(crate) fn at_step(mut self, step: u32) -> Self {
        self.model_step = step;
        self
    }

    /// Hand the call back for the loop's post-execution bookkeeping.
    pub(crate) fn into_call(self) -> ToolCall {
        self.call
    }

    /// The policy this call was admitted under. Immutable: a profile switch
    /// or a grant made after admission reaches the next call, not this one.
    pub(crate) fn resolved(&self) -> &ResolvedExecutionPolicy {
        &self.resolved
    }

    /// The context the tool executes with — already frozen to `resolved`.
    pub(crate) fn execution_context(&self) -> &ToolContext {
        &self.ctx
    }
}

/// What asking the reviewer / human produced for a [`PendingApproval`].
pub(crate) enum AskOutcome {
    Allowed(AuthorizationEvidence),
    DeniedByUser,
    /// Nobody was asked: a headless approver refused, or the reviewer did.
    DeniedUnattended(String),
    Cancelled,
    /// The permission profile changed while the question waited, so the
    /// question is void. Nobody granted or refused anything: the caller must
    /// re-resolve the call under the profile now in force (Full => Allow).
    Superseded,
}

/// How many times one call may be re-resolved because the permission profile
/// changed while it was waiting for an answer. This is a mechanical guard
/// against a flapping profile, not a policy: the profile owner drives every
/// iteration, and reaching this bound is reported as a refusal, never spun on.
pub(crate) const MAX_SUPERSEDE_RETRIES: usize = 8;

/// The turn-grant key for an MCP tool.
///
/// An MCP approval's unit is the configured tool, not one argument vector:
/// the server is already a trust boundary chosen by configuration, and the
/// "this turn" choice is the user trusting THAT tool for the turn. Keeping the
/// key separate from the exact-call signature leaves every other tool on the
/// exact-call contract. The key never outlives the turn because the set lives
/// on the turn's `Drive`.
///
/// A tool that declares destructive behavior gets no such key: one approval
/// must cover exactly the argument vector the user saw, never another target.
/// The exact-call signature still covers a repeat of that same call.
fn mcp_session_key(request: &leveler_execution::ApprovalRequest) -> Option<String> {
    if request.exact_call_only {
        return None;
    }
    request
        .tool
        .starts_with("mcp__")
        .then(|| format!("mcp-tool:{}", request.tool))
}

/// A call whose admission ALREADY happened and is on the durable record — a
/// `ToolCallStarted` the engine found dangling after a crash.
///
/// Reconciliation re-runs such a call without asking again: the human already
/// decided, and the decision is in the event log. What it must NOT do is
/// re-run something whose replay could act on the world, so the only way to
/// build one is [`PriorlyAdmitted::from_persisted`], which refuses anything
/// the tool has not declared replay-safe.
pub struct PriorlyAdmitted {
    name: String,
    arguments: serde_json::Value,
}

impl PriorlyAdmitted {
    /// Rebuild an admitted call from what the event log recorded. `None` when
    /// the tool is unknown to this build or never declared replay safety —
    /// the caller must then stop for human reconciliation instead.
    pub fn from_persisted(
        registry: &ToolRegistry,
        name: &str,
        arguments: serde_json::Value,
    ) -> Option<Self> {
        registry.replay_is_side_effect_free(name).then(|| Self {
            name: name.to_string(),
            arguments,
        })
    }
}

/// Execute a previously-admitted call during crash reconciliation.
///
/// This exists so the host has ONE place that runs a tool. Recovery used to
/// call `ToolRegistry::execute` from the engine, which meant the "single
/// ToolHost boundary" was true of the agent crate and false of the system.
/// Returns `(is_error, output)`; a failure is a result to record, never a
/// panic and never a silent success.
pub async fn reconcile(
    registry: &ToolRegistry,
    context: ToolContext,
    call: &PriorlyAdmitted,
    cancellation: &CancellationToken,
) -> (bool, String) {
    match registry
        .execute(
            &call.name,
            call.arguments.clone(),
            context,
            cancellation.child_token(),
        )
        .await
    {
        Ok(output) => (output.is_error, output.content),
        Err(error) => (true, format!("tool error: {error}")),
    }
}

/// An `ApproveAlways` decision waiting to become a durable permission rule.
/// Held until the barrier confirms the approval resolution is on disk, so a
/// crash can never leave a permanent grant that the event log does not explain.
pub(crate) enum PendingStandingGrant {
    Legacy {
        tool: String,
        command_line: Option<String>,
        paths: Vec<String>,
    },
    Resource {
        request: leveler_coding_grants::GrantRequest,
        scope: leveler_coding_grants::GrantScope,
    },
}

/// Why admission did not produce an [`AdmittedCall`].
#[derive(Debug)]
pub(crate) enum AdmitError {
    /// The host refused the call (hook/rule/policy/approval). The loop feeds
    /// the reason back to the model as the call's errored result.
    Refused {
        call: ToolCall,
        reason: String,
        kind: RefusalKind,
    },
    /// The host itself failed (the durability barrier could not commit). The
    /// run aborts before the tool executes — never a fake success.
    Fatal(AgentError),
}

/// Typed reason a call was refused. Callers must not infer this from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalKind {
    /// A permission decision (hook, rule, role, profile, human). The authority
    /// that owns the decision may allow the call by another route.
    Permission,
    /// A runtime safety invariant. No profile, approval or auto-approver may
    /// turn this into an Ask or an Allow.
    RuntimeSafety(leveler_execution::RuntimeSafetyCode),
    /// The host cannot enforce a requested boundary at all.
    Boundary,
}

#[derive(Debug)]
pub(crate) struct AdmissionRefusal {
    pub kind: RefusalKind,
    pub reason: String,
}

impl AdmissionRefusal {
    fn permission(reason: impl Into<String>) -> Self {
        Self {
            kind: RefusalKind::Permission,
            reason: reason.into(),
        }
    }
}

impl Executor {
    /// Stopping, cancelling or querying a recorder cannot choose a file.
    /// The original start admission binds the immutable destination. Do
    /// not serialize handle controls behind unrelated workspace writers.
    pub(super) fn requires_write_admission(&self, call: &ToolCall) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(tool) = self.registry.get(&call.name)
            && (tool.as_ref() as &dyn std::any::Any)
                .is::<leveler_tools::tools::ComputerRecordTool>()
            && leveler_tools::tools::ComputerRecordTool::is_control(&call.arguments)
        {
            return false;
        }
        self.registry.mutates_files(&call.name)
    }

    fn registry_for(&self, name: &str) -> Arc<ToolRegistry> {
        if self.registry.get(name).is_some() {
            return self.registry.clone();
        }
        self.discovered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Admit one tool call through the host pipeline. `parallel` marks a call
    /// the loop will defer to the read-only concurrent batch: such tools are
    /// side-effect-free by declaration, so the post-approval barrier wait is
    /// skipped (there is no side effect for a crash to lose).
    pub(crate) async fn admit(
        &self,
        call: ToolCall,
        mut ctx: ToolContext,
        parallel: bool,
        session_approved: &mut HashSet<String>,
        cancellation: &CancellationToken,
    ) -> Result<AdmittedCall, AdmitError> {
        let registry = self.registry_for(&call.name);
        if ctx.execution.workspace.is_none()
            && self
                .registry
                .get(&call.name)
                .is_some_and(|tool| tool.requires_workspace())
        {
            return Err(AdmitError::Refused {
                reason: "tool requires a primary workspace; no workspace is attached".into(),
                call,
                kind: RefusalKind::Permission,
            });
        }
        // A bounded product execution's tool allowlist is structural: it is
        // checked before policy resolution and approval, so neither Full nor
        // an approved call can reach a tool the instance does not grant. The
        // same check covers a live authority gate (a Bot whose config or
        // lifecycle was narrowed on another Host while this turn runs).
        ctx.policy.apply_admission_sync();
        if let Some(reason) = ctx.policy.admission_denied(&call.name, &call.arguments) {
            return Err(AdmitError::Refused {
                reason,
                call,
                kind: RefusalKind::Permission,
            });
        }
        // A delegated child never owns the user's global scheduler. Schedules
        // are user-global: a child that inherited `schedule_manage` could
        // create, edit or remove automations unrelated to the task it was
        // given, and `schedule_inspect` would expose the whole store to it.
        // Refused structurally — before any approval path and before the Full
        // shortcut — because this is not a question about how much authority
        // the session has; the tool is simply not part of a child's work.
        if self.depth > 0 && crate::child_profile::PARENT_ONLY_TOOLS.contains(&call.name.as_str()) {
            return Err(AdmitError::Refused {
                reason: format!(
                    "`{}` manages scheduled automation and is available only to the \
                     top-level agent; a delegated child cannot use it",
                    call.name
                ),
                call,
                kind: RefusalKind::Permission,
            });
        }
        // A delegated child's role projection is structural: FullAccess
        // removes ASK/DENY for the user's own actions, but it must not hand a
        // child a tool its role does not hold (read-only tools, MCP, authoring,
        // parent-only controls). Checked BEFORE approval and before the Full
        // shortcut, so no approval path can widen this seat.
        if self.depth > 0 {
            let profile = crate::child_profile::ChildProfile::resolve(self.agent_role);
            if self.tool(&call.name).is_some()
                && self.projected_tool_registry().get(&call.name).is_none()
            {
                let reason = if profile.read_only() {
                    format!(
                        "`{}` is not part of a read-only role; it may only read, run \
                         confined commands and report",
                        call.name
                    )
                } else {
                    format!(
                        "`{}` is not part of a delegated child's tool surface; its role \
                         holds no such tool",
                        call.name
                    )
                };
                return Err(AdmitError::Refused {
                    reason,
                    call,
                    kind: RefusalKind::Permission,
                });
            }
        }
        // An MCP tool has no bounded workspace effect for a delegated child
        // even under FullAccess; refused before any approval path.
        if let Some(reason) = self.refuse_unboundable_delegated_tool(&call) {
            return Err(AdmitError::Refused {
                reason,
                call,
                kind: RefusalKind::Permission,
            });
        }
        let review_seat = self.depth > 0
            && matches!(
                self.agent_role,
                crate::child_profile::AgentRole::Reviewer
                    | crate::child_profile::AgentRole::Investigator
            );
        if !ctx.policy.unrestricted_execution()
            && self.capabilities.as_ref().is_some_and(|state| {
                // A review seat's investigation packs are role defaults: they
                // are exposed without the `capability` round trip this seat
                // cannot perform. Every other pack keeps the normal rule.
                if review_seat {
                    !state.permits_tool_for_review(&call.name)
                } else {
                    !state.permits_tool(&call.name)
                }
            })
        {
            return Err(AdmitError::Refused {
                reason: format!("tool {} capability is not exposed", call.name),
                call,
                kind: RefusalKind::Permission,
            });
        }
        if self.registry.runs_command(&call.name) || self.requires_write_admission(&call) {
            let lease = tokio::select! {
                lease = ctx.execution.command_gate.clone().lock_owned() => lease,
                _ = cancellation.cancelled() => return Err(AdmitError::Fatal(AgentError::Cancelled)),
            };
            ctx = ctx.with_command_lease(lease);
            // Ownership may have changed while this command waited for the
            // gate. A read-only role's allowlist still narrows Full; the
            // foreign namespaces are collected in every mode because they are
            // runtime facts, not permission defaults.
            if !ctx.policy.unrestricted_execution() {
                ctx.policy.command_write_allowlist =
                    self.effective_write_allowlist().map(std::sync::Arc::new);
            }
            let owner_key = match (&self.agent_id, self.depth) {
                (Some(id), _) => id.clone(),
                (None, 0) => "parent".to_string(),
                (None, depth) => format!("child-depth-{depth}"),
            };
            let mut foreign = self.ownership.paths_owned_by_others(&owner_key);
            if let Some(tasks) = &self.background_tasks {
                let background_foreign = tasks
                    .foreign_write_paths(ctx.session_scope(), ctx.writer_scope())
                    .await;
                foreign.extend(background_foreign);
            }
            foreign.sort();
            foreign.dedup();
            ctx = ctx.with_foreign_owned_paths(foreign);
        }
        // A delegated agent's call has no canonical event of its own — the
        // parent loop announced nothing for it — so record one, attributed,
        // on the same queue the barrier drains. Without this a worker child
        // that crashes mid-edit leaves a side effect the host cannot see.
        if let (Some(barrier), Some(agent_id)) = (&self.event_barrier, &self.agent_id) {
            barrier.record_child_tool_event(super::ChildToolEvent::Started {
                agent_id: agent_id.clone(),
                call_id: call.id.as_str().to_string(),
                name: call.name.clone(),
                arguments: super::dispatch::compact_json(&call.arguments),
                // The harness owns the registry, so it stamps the risk the
                // engine records.
                risk: self.tool(&call.name).map(|tool| tool.risk()),
            });
        }
        // Side-effect barrier, first wait: the announcing `ToolCallStarted`
        // must be durable before ANYTHING can act on this call — the pre-tool
        // hooks below are external side effects themselves. A flush failure
        // aborts the run before the tool executes (never a fake success).
        if let Some(barrier) = &self.event_barrier
            && let Err(error) = WebPhase::result("persistence_start", barrier.flush()).await
        {
            return Err(AdmitError::Fatal(error.into()));
        }
        leveler_core::test_crash::point("after_tool_started_durable");
        let mut pending_always: Option<PendingStandingGrant> = None;
        let authorization = WebPhase::begin("authorization");
        let resolution = self
            .authorize_with_cancellation(
                &call,
                &ctx,
                session_approved,
                &mut pending_always,
                cancellation,
            )
            .await;
        WebPhase::finish(
            authorization,
            if resolution.is_ok() {
                "ok"
            } else if cancellation.is_cancelled() {
                "cancelled"
            } else {
                "refused"
            },
        );
        let mut resolved = match resolution {
            Ok(resolved) => resolved,
            Err(refusal) => {
                return Err(AdmitError::Refused {
                    call,
                    reason: refusal.reason,
                    kind: refusal.kind,
                });
            }
        };
        if let Err(reason) = ctx.policy.revalidate_grants().await {
            return Err(AdmitError::Refused {
                call,
                reason,
                kind: RefusalKind::Permission,
            });
        }
        // Re-check after authorization: an authority narrowing that landed
        // while the approval was being recorded must still refuse the call
        // before it can produce a side effect.
        if let Some(reason) = ctx.policy.admission_denied(&call.name, &call.arguments) {
            return Err(AdmitError::Refused {
                call,
                reason,
                kind: RefusalKind::Permission,
            });
        }
        // Side-effect barrier, second wait: authorization may have produced
        // ApprovalRequested/Resolved — the decision must be durable before
        // the tool it authorized can produce a side effect (else a crash
        // leaves an approved side effect that resume sees as still pending
        // approval). Only a pure-read batch skips this: it is side-effect-free
        // by declaration. A network call is deferred like a read but is NOT
        // side-effect-free — the request leaves the process — so it keeps the
        // barrier even when the executor batches it.
        let side_effect_free_batch =
            parallel && self.registry.parallel_class(&call.name) != ParallelClass::Network;
        if !side_effect_free_batch
            && let Some(barrier) = &self.event_barrier
            && let Err(error) = WebPhase::result("persistence_approval", barrier.flush()).await
        {
            return Err(AdmitError::Fatal(error.into()));
        }
        if let Some(expected) = resolved.resource_grant() {
            let revalidate = async {
                // A one-time PTY binding has no reusable project scope, even
                // for sessions that have no project or use a managed root.
                if expected.project_identity.is_empty() {
                    let tool = self.tool(&call.name).ok_or("tool is no longer available")?;
                    return admission_details(tool.as_ref(), &call, &ctx)
                        .await
                        .map(|(_, grant)| grant);
                }
                self.resolve_resource_request(&call, &ctx).await
            };
            match WebPhase::result("resource_revalidation", revalidate).await {
                Ok(Some(current)) if &current == expected => {},
                _ => return Err(AdmitError::Refused {
                    call,
                    reason: "resource identity changed while authorization was pending; request fresh approval".into(),
                    kind: RefusalKind::Permission,
                }),
            }
        }
        // The approval outcome is durable now, so a standing "always" grant can
        // be written without the risk of outliving an unresolved approval in
        // the log. Parallel-batch calls take the same order: they are
        // side-effect-free, but the grant is still durable state.
        if let Some(grant) = pending_always {
            if parallel
                && let Some(barrier) = &self.event_barrier
                && let Err(error) = barrier.flush().await
            {
                return Err(AdmitError::Fatal(error.into()));
            }
            match grant {
                PendingStandingGrant::Legacy {
                    tool,
                    command_line,
                    paths,
                } => self.remember_always(&tool, command_line.as_deref(), &paths),
                PendingStandingGrant::Resource { request, scope } => {
                    self.resource_grants
                        .grant(
                            &request.project_identity,
                            self.grant_session_id(),
                            scope,
                            &request.bindings,
                        )
                        .await
                        .map_err(|e| AdmitError::Fatal(AgentError::Persistence(e.to_string())))?;
                }
            }
        }
        // OWNERSHIP FENCE — last gate before an AdmittedCall can exist. The
        // announcing/approval facts are durable (barriers above); now prove
        // this runtime still owns the task. A stale runtime must not start a
        // new external side effect: abort the run with a typed error, never a
        // model-visible refusal it could loop on. This is an additional gate
        // on top of the persistence barrier, not a replacement — and it does
        // not claim exactly-once (ownership may still change between this
        // check and the tool's effect; that window belongs to transfer
        // protocols, not P2C).
        if let Some(fence) = &self.execution_fence
            && let Err(reason) = WebPhase::result("ownership", fence.ensure_current()).await
        {
            return Err(AdmitError::Fatal(AgentError::StaleOwnership(reason)));
        }
        // Profile or exact-call consent cannot widen a host-fixed root.
        // Freeze the same scope that file and command tools enforce.
        if ctx.policy.has_hard_write_root() {
            resolved.write = ctx.write_scope();
        }
        // Host openers (`open`/`xdg-open`) only work outside seatbelt;
        // elevate after approval (the user already OK'd this call). This is
        // the one post-approval widening, and it lands in the frozen policy —
        // not in a flag a tool could read back.
        if call_needs_host_escape(&call) {
            if ctx.policy.has_hard_write_root()
                || matches!(
                    resolved.write,
                    WriteScope::None | WriteScope::ScopedWorkspace { .. }
                )
            {
                return Err(AdmitError::Refused {
                    call,
                    reason: "host opener cannot preserve the command's structural write scope"
                        .to_string(),
                    kind: RefusalKind::Permission,
                });
            }
            resolved.write = WriteScope::Unrestricted;
        }
        ctx = ctx.with_resolved_policy(resolved.clone());
        // The ordinary mutation guard expires when dispatch returns.
        // Keep the resolved path reserved through automatic publication.
        #[cfg(target_os = "macos")]
        if registry.get(&call.name).is_some_and(|tool| {
            (tool.as_ref() as &dyn std::any::Any).is::<leveler_tools::tools::ComputerRecordTool>()
        }) && let Some(path) = call
            .arguments
            .get("path")
            .and_then(serde_json::Value::as_str)
        {
            let bound = ctx.execution_workspace().ok().and_then(|workspace| {
                let destination = workspace.resolve_for_write(path, &ctx.write_scope()).ok()?;
                let key = destination
                    .strip_prefix(workspace.root())
                    .unwrap_or(&destination)
                    .to_str()?;
                let mut targets = crate::authorization::mutation_targets(&call);
                if !targets.iter().any(|p| p == key) {
                    targets.push(key.to_owned());
                }
                let guard = self
                    .ownership
                    .try_output_guard(ctx.writer_scope(), &targets)
                    .ok()?;
                Some((destination, Arc::new(guard) as Arc<dyn Send + Sync>))
            });
            let Some(lease) = bound else {
                return Err(AdmitError::Refused {
                    call,
                    reason: "recording destination unavailable or claimed by another writer".into(),
                    kind: RefusalKind::Permission,
                });
            };
            ctx.execution.output_lease = Some(lease);
        }
        Ok(AdmittedCall {
            registry,
            model_step: 0,
            call,
            ctx,
            resolved,
        })
    }

    /// Decide whether a tool call may proceed: resolve the policy, then ask
    /// if resolution says so. `Ok` carries the immutable policy the call runs
    /// under; `Err(reason)` is fed back to the model as a tool error.
    pub(crate) async fn authorize_with_cancellation(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
        session_approved: &mut HashSet<String>,
        pending_always: &mut Option<PendingStandingGrant>,
        cancellation: &CancellationToken,
    ) -> Result<ResolvedExecutionPolicy, AdmissionRefusal> {
        // A permission-profile change supersedes a question that is already
        // waiting; the answer is not "yes" or "no", it is "ask the policy
        // again". Bounded so a pathological flapping profile cannot spin here:
        // the profile owner drives each supersession, and a loop it can drive
        // forever is a bug in the owner, not a question to answer.
        let mut check_auto_effects = false;
        for _ in 0..MAX_SUPERSEDE_RETRIES {
            // The permission identity a pending question is asked under. If
            // it changes while the question waits, the answer is re-resolved
            // instead of executing under the earlier premise.
            ctx.policy.apply_admission_sync();
            let asked_state = ctx.policy.permission_state();
            // EffectAuto and the older restricted policy classify different
            // risks. Narrowing a parked Auto question cannot erase its
            // irreversible effect, even if the target is inside the project.
            check_auto_effects |=
                asked_state.policy_kind() == leveler_execution::PolicyKind::EffectAuto;
            let pending = match self
                .resolve_policy_for_attempt(call, ctx, cancellation, check_auto_effects)
                .await
            {
                PolicyResolution::Allow(resolved) => return Ok(resolved),
                PolicyResolution::Deny(PolicyDenial { reason }) => {
                    return Err(AdmissionRefusal::permission(reason));
                }
                PolicyResolution::SafetyDeny(denial) => {
                    return Err(AdmissionRefusal {
                        kind: RefusalKind::RuntimeSafety(denial.code),
                        reason: denial.model_message(),
                    });
                }
                PolicyResolution::BoundaryFailure(reason) => {
                    return Err(AdmissionRefusal {
                        kind: RefusalKind::Boundary,
                        reason: format!("[execution boundary] {reason}"),
                    });
                }
                PolicyResolution::Ask(pending) => pending,
            };
            // A decision that loses the race with a profile change must not
            // plant a session grant or queue a standing rule for the retry.
            let mut staged_session = session_approved.clone();
            let mut staged_always = None;
            let approval = WebPhase::begin("approval_wait");
            let outcome = self
                .ask(
                    &pending,
                    Some(&mut staged_session),
                    Some(&mut staged_always),
                    cancellation,
                )
                .await;
            WebPhase::finish(
                approval,
                match &outcome {
                    AskOutcome::Allowed(_) => "ok",
                    AskOutcome::DeniedByUser | AskOutcome::DeniedUnattended(_) => "refused",
                    AskOutcome::Cancelled => "cancelled",
                    AskOutcome::Superseded => "superseded",
                },
            );
            match outcome {
                AskOutcome::Allowed(evidence) => {
                    // A narrower permission identity that landed while this
                    // question waited invalidates the answer's premise; a
                    // stale approval must never widen the authority now in
                    // force. Re-resolve under the current policy.
                    ctx.policy.apply_admission_sync();
                    if ctx.policy.permission_state() != asked_state {
                        continue;
                    }
                    if let Some(reason) = ctx
                        .policy
                        .admission_gate_denied(&call.name, &call.arguments)
                    {
                        return Err(AdmissionRefusal::permission(reason));
                    }
                    *session_approved = staged_session;
                    *pending_always = staged_always;
                    // An approval of `secret_apply` authorizes one exact
                    // `(reference, target, field)` use. Record it in the vault
                    // so the tool can distinguish a confirmed unbound use from
                    // a guess, and so a denied use stays denied.
                    leveler_tools::record_secret_call_decision(
                        ctx,
                        &call.name,
                        &call.arguments,
                        true,
                    );
                    return Ok(pending.allowed(evidence));
                }
                AskOutcome::DeniedByUser => {
                    // A refusal binds to the exact call the person saw. The
                    // broker will refuse that use even if the model retries or
                    // the profile later becomes Full; only an explicit new
                    // statement or approval lifts it.
                    leveler_tools::record_secret_call_decision(
                        ctx,
                        &call.name,
                        &call.arguments,
                        false,
                    );
                    return Err(AdmissionRefusal::permission("denied by user"));
                }
                AskOutcome::DeniedUnattended(reason) => {
                    return Err(AdmissionRefusal::permission(reason));
                }
                AskOutcome::Cancelled => {
                    return Err(AdmissionRefusal::permission("cancelled"));
                }
                // The profile changed while the question waited. Loop and let
                // `resolve_policy` answer under the profile now in force; a
                // switch to Full resolves to Allow here.
                AskOutcome::Superseded => continue,
            }
        }
        Err(AdmissionRefusal::permission(format!(
            "permission profile changed {MAX_SUPERSEDE_RETRIES} times while `{}` waited for a \
             decision; re-run the call once the profile is settled",
            call.name
        )))
    }

    /// Runtime safety gates that precede every permission decision.
    ///
    /// These facts belong to the runtime, not to the model, an approval or an
    /// auto-approver: a live/unknown background writer, an unreadable semantic
    /// journal, or another executor's active claim over a target. A `Some`
    /// result is a refusal, never an Ask, and no later authorization path can
    /// turn it into an Allow. Full lifts the live-writer fence because it is
    /// the product's explicit zero-restriction profile; an unknown change set
    /// (`recovered`) and unreadable ownership evidence still fail closed.
    async fn runtime_write_safety(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
    ) -> Option<leveler_execution::RuntimeSafetyDenial> {
        use leveler_execution::{
            RuntimeSafetyCode, RuntimeSafetyDenial, WriteReservation, WriteScope,
        };

        let mcp_write_capable = self
            .tool(&call.name)
            .and_then(|tool| tool.mcp_annotations())
            .is_some_and(|annotations| annotations.read_only_hint != Some(true));
        let runs_command = self.registry.runs_command(&call.name);
        let mutates_files = self.requires_write_admission(call);
        if !(runs_command || mutates_files || mcp_write_capable) {
            return None;
        }
        let targets = crate::authorization::mutation_targets(call);
        // A named target list is checked precisely. Everything else can write
        // somewhere this call cannot name (a shell command, an external MCP
        // server, or a mutating tool with no extractable target).
        let precise_targets = mutates_files && !targets.is_empty();
        let unnameable_mutation = !precise_targets && !runs_command && !mcp_write_capable;
        let unbounded_scope = mcp_write_capable
            || unnameable_mutation
            || matches!(ctx.write_scope(), WriteScope::Unrestricted);

        // 1. Delegated agents' exclusive claims.
        let owner_key = match (&self.agent_id, self.depth) {
            (Some(id), _) => id.clone(),
            (None, 0) => "parent".to_string(),
            (None, depth) => format!("child-depth-{depth}"),
        };
        if precise_targets {
            let conflicts = self.ownership.conflicts_for(&targets, &owner_key);
            if !conflicts.is_empty() {
                let owners = conflicts
                    .iter()
                    .map(|conflict| format!("{} ({})", conflict.path, conflict.owner))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Some(RuntimeSafetyDenial::new(
                    RuntimeSafetyCode::ForeignWriteClaim,
                    format!(
                        "the target is currently owned by another executor: {owners}. Wait for \
                         that work to settle or re-scope this call; an approval cannot make two \
                         writers own one path."
                    ),
                ));
            }
        } else if unbounded_scope {
            let foreign = self.ownership.paths_owned_by_others(&owner_key);
            if !foreign.is_empty() {
                return Some(RuntimeSafetyDenial::new(
                    RuntimeSafetyCode::ForeignWriteClaim,
                    format!(
                        "another executor currently owns {}; this call's write scope is \
                         unbounded, so it cannot be fenced away from that work. Wait for it to \
                         settle, or use a bounded edit or command.",
                        foreign.join(", ")
                    ),
                ));
            }
        }

        // 2. Background write reservations, including recovered admissions
        // whose change set is unknown.
        let registry = self.background_tasks.as_ref()?;
        let reservations = match registry
            .write_reservations(ctx.session_scope(), ctx.writer_scope())
            .await
        {
            Ok(reservations) => reservations,
            Err(error) => {
                return Some(RuntimeSafetyDenial::new(
                    RuntimeSafetyCode::WriteOwnershipUnavailable,
                    format!(
                        "the runtime cannot establish background write ownership: {error}. \
                         Writes stay restricted until the semantic journal is repaired; no \
                         approval can stand in for the missing evidence. Inspect pending \
                         reservations with `leveler background journal list`; an unreadable \
                         record is preserved and can be quarantined with `leveler background \
                         journal quarantine <path>` after confirming its process is gone."
                    ),
                ));
            }
        };
        // A live reservation is a writer-coordination fact. Full is the
        // product's explicit zero-restriction profile, so a running writer in
        // this or another session does not fence it; that authority belongs
        // to the user's chosen profile. A recovered admission is different:
        // its change set is unknown, so it is evidence the runtime could not
        // establish, and no profile may treat that as absent.
        let full = ctx.policy.unrestricted_execution();
        let writable = reservations
            .iter()
            .filter(|reservation| !matches!(reservation.write_scope, WriteScope::None))
            .filter(|reservation| !full || reservation.recovered)
            .collect::<Vec<&WriteReservation>>();
        if writable.is_empty() {
            return None;
        }
        let hits: Vec<&WriteReservation> = if precise_targets {
            writable
                .into_iter()
                .filter(|reservation| targets.iter().any(|target| reservation.overlaps(target)))
                .collect()
        } else if unbounded_scope {
            writable
        } else {
            // The frozen write scope already excludes these namespaces.
            Vec::new()
        };
        if hits.is_empty() {
            return None;
        }
        // The journal proves a write conflict, not permission to stop the
        // writer. Only the process host can identify a user's live PTY.
        for reservation in &hits {
            if !reservation.recovered
                && let Ok((_, Some(_))) = registry.peek_task_control(&reservation.task_id).await
            {
                return Some(RuntimeSafetyDenial::new(
                    RuntimeSafetyCode::WriteReservationConflict,
                    format!(
                        "User terminal {} (session {}) holds an overlapping write reservation. \
                         Leave it running. Ask the user to finish their work and close the \
                         terminal before retrying this write.",
                        reservation.task_id, reservation.owner
                    ),
                ));
            }
        }
        let detail = hits
            .iter()
            .map(|reservation| {
                if reservation.recovered {
                    format!(
                        "{} (session {}, recovered admission with an unknown change set)",
                        reservation.task_id, reservation.owner
                    )
                } else {
                    format!("{} (session {})", reservation.task_id, reservation.owner)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        Some(RuntimeSafetyDenial::new(
            RuntimeSafetyCode::WriteReservationConflict,
            format!(
                "background write reservation(s) {detail} still overlap this call and may still \
                 be running or unsettled. Use get_task or wait_task with that exact task_id. \
                 Only use kill_task for a confirmed background job the user wants stopped. \
                 A proven exit settles its reservation. A \
                 reservation whose process is gone can only be released by the operator from \
                 outside the sandboxed command environment (`leveler background journal list`). \
                 No approval or permission rule can bypass this fence in this mode; a recovered \
                 reservation with an unknown change set blocks every profile, including Full."
            ),
        ))
    }

    #[cfg(test)]
    pub(crate) async fn resolve_policy(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
        cancellation: &CancellationToken,
    ) -> PolicyResolution {
        self.resolve_policy_for_attempt(call, ctx, cancellation, false)
            .await
    }

    /// Pure resolution (PR 5): pre hooks → permission rules → profile policy.
    /// Produces Allow / Ask / Deny and asks nobody. The write scope and
    /// network policy come from `ctx` — the inputs the loop assembled (live
    /// profile, turn grants, this call's escalation) — and are frozen here.
    async fn resolve_policy_for_attempt(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
        cancellation: &CancellationToken,
        check_auto_effects: bool,
    ) -> PolicyResolution {
        // A bounded execution's live authority can narrow while this turn
        // runs (a Bot whose configuration, permission scope or lifecycle
        // changed on another Host). Re-check it on every resolution attempt,
        // before permission policy, approvals and the Full shortcut.
        ctx.policy.apply_admission_sync();
        if let Some(reason) = ctx
            .policy
            .admission_gate_denied(&call.name, &call.arguments)
        {
            return PolicyResolution::Deny(PolicyDenial { reason });
        }
        // Extract command for run_command / shell_command so the policy can
        // classify it. shell_command uses a platform wrapper for classification
        // but permission rules match the raw `cmd` string.
        let (program, args) = extract_command(call);
        let command_view = program.as_ref().map(|p| CommandView {
            program: p,
            args: &args,
        });
        let command_line = command_line_for_match(call, program.as_deref(), &args);

        // The effect-oriented Auto's only new Ask source. It is a pure
        // read of the CURRENT call's argv/annotations: no script content, no
        // model text. It runs before the rules so a deletion target also
        // feeds `write_path_glob`; the fact itself is consumed after them.
        let permission = ctx.policy.permission_state();
        let policy = permission.policy_kind();
        let tool = self.tool(&call.name);
        let risk = tool.as_ref().map_or(RiskLevel::Safe, |tool| tool.risk());
        // In an assisted chat, the native desktop host checks OS grants at
        // dispatch. Keep structural restrictions and explicit permission rules
        // on the declared tool risk, including for desktop writes.
        #[cfg(target_os = "macos")]
        let desktop_system_admission = permission.profile
            == leveler_execution::PermissionProfile::Assisted
            && !ctx.policy.plan_mode
            && !ctx.policy.read_only
            && !ctx.policy.network_explicitly_denied()
            && tool.as_ref().is_some_and(|tool| {
                use leveler_tools::tools::{
                    ComputerActTool, ComputerObserveTool, ComputerRecordTool, ComputerVerifyTool,
                };
                use std::any::TypeId;
                let kind = (tool.as_ref() as &dyn std::any::Any).type_id();
                kind == TypeId::of::<ComputerActTool>()
                    || kind == TypeId::of::<ComputerObserveTool>()
                    || kind == TypeId::of::<ComputerVerifyTool>()
                    || kind == TypeId::of::<ComputerRecordTool>()
            });
        #[cfg(not(target_os = "macos"))]
        let desktop_system_admission = false;
        #[cfg(target_os = "macos")]
        let risk = if !ctx.policy.plan_mode
            && self.registry.get(&call.name).is_some_and(|tool| {
                (tool.as_ref() as &dyn std::any::Any)
                    .downcast_ref::<leveler_tools::tools::ComputerRecordTool>()
                    .is_some_and(|recorder| recorder.owns_control(&call.arguments, ctx))
            }) {
            RiskLevel::Safe
        } else {
            risk
        };
        let workspace_root = ctx
            .execution
            .workspace
            .as_deref()
            .map(|workspace| workspace.root().to_path_buf());
        let effect_fact = if policy == leveler_execution::PolicyKind::Full {
            None
        } else {
            let auto_fact = ((check_auto_effects
                || policy == leveler_execution::PolicyKind::EffectAuto)
                && !desktop_system_admission)
                .then(|| {
                    leveler_execution::irreversibility::analyze(
                        &leveler_execution::irreversibility::EffectInput {
                            tool: &call.name,
                            risk,
                            command: command_view,
                            mcp_annotations: self
                                .tool(&call.name)
                                .and_then(|tool| tool.mcp_annotations()),
                            workspace_root: workspace_root.as_deref(),
                            environment: ctx.execution.environment.as_ref(),
                        },
                    )
                })
                .flatten();
            // Human-only authority changes are recognized under every non-Full
            // profile so an ordinary Auto decision or an unattended approver
            // can never mint them.
            auto_fact.or_else(|| {
                command_view.and_then(|view| {
                    leveler_execution::irreversibility::human_only_effect(
                        view,
                        ctx.execution.environment.as_ref(),
                    )
                })
            })
        };

        // A review bound to a fixed historical object has no live-worktree
        // authority: those tools answer about a tree that is not the reviewed
        // object. This is a ROLE boundary, so Full does not lift it (the
        // product keeps Full's meaning for the tools a seat actually holds).
        if matches!(
            self.agent_role,
            crate::child_profile::AgentRole::Reviewer
                | crate::child_profile::AgentRole::Investigator
        ) && let Some(revision) = ctx.review_revision()
            && !ctx.review_object_workspace()
            && (Self::WORKTREE_ONLY_REVIEW_TOOLS.contains(&call.name.as_str())
                || call.name == "command")
        {
            return PolicyResolution::Deny(PolicyDenial {
                reason: format!(
                    "本次审查对象是固定版本 `{revision}`，但该执行没有固定对象的工作区快照；\
                     `{}` 读取的是当前工作区，不能作为该对象的证据。",
                    call.name
                ),
            });
        }

        // A read-only role's tool set is the projection, and that projection
        // is the authority. This gate runs BEFORE the Full shortcut, so a
        // permission-profile switch, an approval rule or a hook can never
        // advertise authority the role does not hold. A role-limited child
        // cannot spawn its way around it either: `spawn_agent` is not part of
        // a read-only seat's projection (the Lead Reviewer's investigation
        // path is host-admitted separately).
        if ctx.policy.role_read_only
            && self.tool(&call.name).is_some()
            && self.projected_tool_registry().get(&call.name).is_none()
        {
            return PolicyResolution::Deny(PolicyDenial {
                reason: format!(
                    "`{}` is not part of a read-only role; it may only read, run \
                     confined commands and report",
                    call.name
                ),
            });
        }

        // An MCP server is a separate process CodeLeveler launches with no OS
        // sandbox, so a network denial cannot be applied to it. Refuse rather
        // than run it under an authority this runtime cannot enforce — the
        // same reasoning that keeps MCP away from a delegated agent, whose
        // claimed write scope it also could not honour. Checked BEFORE the
        // Full shortcut: an explicit run-level denial binds every channel,
        // including the one Full cannot sandbox.
        if ctx.policy.network_explicitly_denied() && call.name.starts_with("mcp__") {
            return PolicyResolution::BoundaryFailure(format!(
                "{} is unavailable while network access is denied for this run: an \
                 MCP server is a separate process outside the sandbox, so the \
                 denial cannot be enforced on it.",
                call.name
            ));
        }

        // Explicit Plan collaboration is a structural read-only phase: an
        // implementation needs the user's authorization and a structured
        // transition out of Plan. This is a mode boundary, not a permission
        // question, so neither Full nor an auto-approver may lift it.
        if ctx.policy.plan_mode && risk != RiskLevel::Safe {
            return PolicyResolution::Deny(PolicyDenial {
                reason: format!(
                    "Plan mode is read-only: `{}` needs the user's implementation \
                     authorization. Finish the plan and let the user confirm it (or \
                     switch the session to Chat) before changing the workspace.",
                    call.name
                ),
            });
        }

        // Runtime safety outranks every permission decision below, including
        // the Full shortcut and any exact-call approval. It is checked before
        // the Full branch so no profile can turn "the writer is unknown" into
        // "the user has power, therefore the write is safe".
        if let Some(denial) = self.runtime_write_safety(call, ctx).await {
            return PolicyResolution::SafetyDeny(denial);
        }

        // Consent follows the captured permission identity. Full bypasses
        // permission prompts, rules and hooks. A host-fixed root still limits
        // OS execution and delegated ownership, and an explicit network denial
        // applies to every profile.
        if policy == leveler_execution::PolicyKind::Full {
            if ctx.policy.has_hard_write_root()
                && (self.depth > 0 || self.agent_id.is_some())
                && let Some(reason) = self
                    .refuse_unboundable_delegated_tool(call)
                    .or_else(|| self.refuse_unscoped_mutation(call))
            {
                return PolicyResolution::Deny(PolicyDenial { reason });
            }
            let network_scope = if ctx.policy.network_explicitly_denied() {
                if !self.network_enforceable && self.registry.runs_command(&call.name) {
                    return PolicyResolution::BoundaryFailure(format!(
                        "{} cannot run with network access denied on this host: its \
                         sandbox backend cannot enforce a network boundary",
                        call.name
                    ));
                }
                leveler_execution::NetworkScope::None
            } else {
                leveler_execution::NetworkScope::Internet
            };
            return PolicyResolution::Allow(ResolvedExecutionPolicy::new(
                // Full lifts the workspace fence, but not a structural zero-
                // write ceiling: a read-only role's context answers `None`
                // here, and admission cannot widen it.
                ctx.write_scope(),
                network_scope,
                AuthorizationEvidence::Policy {
                    profile: leveler_execution::PermissionProfile::FullAccess,
                },
            ));
        }

        // Git states its own mechanical effects from argv. Two things follow
        // from that ONE parse, so they can never drift apart: which repository
        // metadata capability the call runs with (the same answer whether it
        // was auto-allowed, matched a standing rule, or was just approved),
        // and what a prompt has to say about it. The permission VERDICT itself
        // stays the policy's job (`classify_command`).
        let git_effects = program.as_deref().map(|program| {
            let executed = leveler_execution::executed_commands(program, &args);
            executed.git_effects()
        });
        // A Git invocation that writes repository metadata runs with the
        // repository's `.git` unsealed. That is a mechanical REQUIREMENT of the
        // effect, not an authority question by itself — the verdict above still
        // decides whether a person is asked, and ownership-narrowed scopes
        // (`None`, `ScopedWorkspace`) are never widened.
        let write = match (&git_effects, ctx.write_scope()) {
            (Some(git), WriteScope::Workspace { root }) if git.needs_repository_write_scope() => {
                WriteScope::WorkspaceWithGit { root }
            }
            (_, scope) => scope,
        };
        if let Some(git) = git_effects.as_ref().filter(|git| git.any_git) {
            tracing::debug!(
                tool = %call.name,
                command = command_line.as_deref().unwrap_or(""),
                capabilities = ?git.capabilities(),
                unsealed_repository_metadata = git.needs_repository_write_scope(),
                "git capability resolution"
            );
        }
        let network_scope = ctx.policy.network_scope();
        let network_allowed = matches!(
            network_scope,
            leveler_execution::NetworkScope::Internet | leveler_execution::NetworkScope::Any
        );
        // Denied only because the profile does not reach the network by
        // default (请求批准), not by the run itself: a user approval of a call
        // whose need is the network is the grant for that call.
        let network_by_profile_default =
            !network_allowed && !ctx.policy.network_explicitly_denied();
        // The profile denies the network, and this host cannot make a
        // command honour that (Windows). Such a command is asked first and
        // runs open once approved — never under a denial nobody enforces.
        // The frozen scope is what must be enforced, not merely why it is not
        // Internet. A run-level denial is never softened into an approval: if
        // this host cannot enforce it, the call is an execution-boundary
        // failure. A profile-default denial keeps the legacy ask (a person may
        // still grant the call), which is why the distinction is preserved.
        let network_unenforceable =
            !network_allowed && !self.network_enforceable && self.registry.runs_command(&call.name);
        // Loopback is always allowed here: a backend that cannot express it
        // narrows the process to `None` (deny all network) in
        // `ProcessRequest::effective_network_scope`, which is stricter than
        // the requested scope rather than silently open. Only destination
        // subsets that have no fail-closed equivalent are boundary failures.
        let unsupported_network_scope = self.registry.runs_command(&call.name)
            && !matches!(
                network_scope,
                leveler_execution::NetworkScope::None
                    | leveler_execution::NetworkScope::Loopback
                    | leveler_execution::NetworkScope::Internet
                    | leveler_execution::NetworkScope::Any
            );
        if unsupported_network_scope {
            return PolicyResolution::BoundaryFailure(format!(
                "{} requires a network destination scope this host cannot enforce",
                call.name
            ));
        }
        if network_unenforceable && ctx.policy.network_explicitly_denied() {
            return PolicyResolution::BoundaryFailure(format!(
                "{} cannot run with the requested network denial: this host has no \
                 backend that enforces it",
                call.name
            ));
        }
        let deny = |reason: String| PolicyResolution::Deny(PolicyDenial { reason });
        let allow = |authorization: AuthorizationEvidence| {
            PolicyResolution::Allow(ResolvedExecutionPolicy::new(
                write.clone(),
                network_scope.clone(),
                authorization,
            ))
        };

        let args_json = serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into());
        let pre_hook = WebPhase::begin("pre_hook");
        let hook_result = self
            .hook_runner
            .run_pre(&call.name, &args_json, cancellation)
            .await;
        WebPhase::finish(
            pre_hook,
            match &hook_result {
                leveler_execution::PreHookResult::Allow => "ok",
                leveler_execution::PreHookResult::Deny(_) => "refused",
            },
        );
        match hook_result {
            leveler_execution::PreHookResult::Allow => {}
            leveler_execution::PreHookResult::Deny(reason) => return deny(reason),
        }

        let (approval_reason, terminal) =
            if let Some(tool) = tool.filter(|_| !desktop_system_admission) {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => return deny("cancelled".into()),
                    result = admission_details(tool.as_ref(), call, ctx) => match result {
                        Ok(details) => details,
                        Err(error) => return PolicyResolution::BoundaryFailure(error),
                    },
                }
            } else {
                (None, None)
            };
        let human_only = terminal.is_some()
            || effect_fact
                .as_ref()
                .is_some_and(leveler_execution::IrreversibleFact::requires_human_consent);
        // Structural ownership refusals are decisions the MODEL resolves, not
        // questions for the user. A user approval here would be the only path
        // that lets a delegated call bypass the claim (or the delegation
        // boundary) the refusal exists for. They are checked before the role
        // reason because a delegated MCP tool is also outside the child's
        // projected registry, and the role reason would otherwise turn this
        // refusal into a prompt.
        if let Some(reason) = self.refuse_unboundable_delegated_tool(call) {
            return PolicyResolution::Deny(PolicyDenial { reason });
        }
        let mut approval_reason = approval_reason;
        if let Some(reason) = self.refuse_unscoped_mutation(call) {
            // A delegated call owns its claim protocol: the refusal goes back
            // to the model, and approval must not be the way around the
            // ownership fence. A host-owned Node turn has a static allowlist
            // but no claim protocol, so its out-of-allowlist edit keeps the
            // old approval path (a human can authorize the exact edit).
            if self.depth > 0 || self.agent_id.is_some() {
                return PolicyResolution::Deny(PolicyDenial { reason });
            }
            approval_reason.get_or_insert(reason);
        }
        // Ownership and reservation conflicts are runtime safety facts, denied
        // before this permission resolution began. They are deliberately not
        // approval reasons: an approval is permission, not evidence that the
        // other writer is gone.

        // The non-Plan read-only overlay (`leveler plan`, side questions)
        // admits Safe tools only, whatever the profile would otherwise allow;
        // Full keeps its documented power to lift this permission overlay.
        if ctx.policy.read_only
            && !ctx.policy.plan_mode
            && risk != RiskLevel::Safe
            && matches!(
                ctx.policy.policy_kind(),
                leveler_execution::PolicyKind::LegacyAuto
                    | leveler_execution::PolicyKind::EffectAuto
            )
        {
            approval_reason.get_or_insert_with(|| {
                "read-only turn requires approval for this exact action".into()
            });
        } else if ctx.policy.read_only && !ctx.policy.plan_mode && risk != RiskLevel::Safe {
            return deny(format!(
                "tool `{}` is not permitted in a read-only (plan) turn (risk {risk:?}): \
                 only observation tools here",
                call.name
            ));
        }
        // A confined profile FORBIDS a Privileged/Destructive tool rather than
        // offering it for approval. Deliberately on the tool's DECLARED risk,
        // before the per-command bump below: a destructive shell command is
        // still a prompt (the user may well want that `rm`), while a tool that
        // is destructive by nature is not available at all under a confined
        // profile.
        //
        // Both of these gates used to live in `ToolRegistry::execute`, which
        // made the registry a third authorization owner alongside the host and
        // the rules. Same answers, one owner.
        let profile = permission.profile;
        if !policy.permits(risk) {
            return deny(format!(
                "tool `{}` is not permitted under {} (risk {risk:?})",
                call.name, policy
            ));
        }

        // A skill definition changes what future sessions run, so a human
        // confirms each exact proposal under Auto and Restricted. Full
        // bypasses this consent gate with every other permission gate, at the
        // top of this function — a definition write reaches here only under a
        // profile that asks. The proposal is validated first: a contradiction
        // is refused to the model, never put to the user as a question.
        let definition_write =
            leveler_tools::tools::is_skill_definition_write(&call.name).then(|| {
                leveler_tools::tools::skill_authoring_preflight(&call.name, &call.arguments, ctx)
            });
        if let Some(proposal) = definition_write {
            let description = match proposal {
                Ok(description) => description,
                Err(reason) => return deny(reason),
            };
            let signature = action_fingerprint(call);
            return PolicyResolution::Ask(Box::new(PendingApproval {
                request: ApprovalRequest {
                    id: ApprovalId::generate(),
                    turn_id: None,
                    call_id: call.id.to_string(),
                    agent_id: self.agent_id.clone(),
                    action_fingerprint: signature.clone(),
                    tool: call.name.clone(),
                    risk,
                    description,
                    command: None,
                    paths: Vec::new(),
                    grant: None,
                    write_scope_expanded: false,
                    reason_code: None,
                    exact_call_only: false,
                },
                signature,
                write,
                network_scope: network_scope.clone(),
                command_line: None,
                scoped_paths: Vec::new(),
                widens_write: false,
            }));
        }

        // A tool's declared risk is static: `run_command` carries the same level
        // whether it runs `ls` or `rm -rf`. Name the deletion in the prompt, so
        // it does not read as harmless as a listing.
        let risk = match command_view.as_ref().map(command_is_destructive) {
            Some(true) if risk < RiskLevel::Destructive => RiskLevel::Destructive,
            _ => risk,
        };

        // Paths the call touches, for `write_path_glob` rules, the approval prompt,
        // and deriving `ApproveAlways` path rules.
        let mut scoped_paths: Vec<String> = Vec::new();
        crate::authorization::collect_scoped_paths_from_call(call, &mut scoped_paths);
        if let Some(fact) = &effect_fact {
            for path in &fact.paths {
                scoped_paths.push(path.display().to_string());
            }
        }
        let rule_paths: Vec<std::path::PathBuf> =
            scoped_paths.iter().map(std::path::PathBuf::from).collect();

        // A poisoned lock only means a rules writer panicked mid-update; the
        // rule set is append-only, so read the latest state instead of turning
        // every future dispatch into a panic.
        let (rule_decision, rules_degraded) = {
            let rules = self
                .permission_rules
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                rules.evaluate(&call.name, command_line.as_deref(), &rule_paths),
                rules.is_degraded(),
            )
        };
        match rule_decision {
            leveler_execution::RuleDecision::Deny => {
                return deny("forbidden by permission rule".to_string());
            }
            // A standing rule is the user's consent; where the network cannot
            // be denied it is also consent to run the command open. It can
            // never answer a host-assigned human-only boundary.
            leveler_execution::RuleDecision::Allow if human_only => {
                approval_reason.get_or_insert_with(|| "该操作需要真人在交互界面中确认".to_string());
            }
            leveler_execution::RuleDecision::Allow => {
                return PolicyResolution::Allow(ResolvedExecutionPolicy::new(
                    write,
                    network_scope.clone(),
                    AuthorizationEvidence::Rule,
                ));
            }
            // `ask` is a user-configured boundary. Falling through to the
            // profile policy erased it whenever that policy would auto-run
            // the call, so the exact action the user asked to review ran
            // without a decision.
            leveler_execution::RuleDecision::Ask => {
                approval_reason
                    .get_or_insert_with(|| "permission rule requires approval".to_string());
            }
            // A rules source that exists but could not be parsed means the
            // rules in it are unknown. Falling through to the profile's
            // auto-allow would silently discard a deny/ask the user wrote.
            leveler_execution::RuleDecision::NoMatch if rules_degraded => {
                approval_reason.get_or_insert_with(|| {
                    "权限规则文件无法解析，无法确认是否存在 deny/ask 规则；本次调用需要批准"
                        .to_string()
                });
            }
            leveler_execution::RuleDecision::NoMatch => {}
        }

        // A destination hint can reduce the prompt only when the execution
        // path also enforces this scope. Opaque clients remain Internet calls.
        let network_resource = if risk == RiskLevel::Network
            && !matches!(network_scope, leveler_execution::NetworkScope::None)
        {
            if let Some(tool) = self.tool(&call.name) {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => return deny("cancelled".into()),
                    resource = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        tool.network_resource(&call.arguments),
                    ) => match resource {
                        Ok(Ok(resource)) => resource,
                        Ok(Err(reason)) => {
                            tracing::debug!(tool = %call.name, %reason, "network resource unresolved; broader access requires consent");
                            None
                        }
                        Err(error) => {
                            tracing::debug!(tool = %call.name, %error, "network resource resolution timed out; broader access requires consent");
                            None
                        }
                    },
                }
            } else {
                None
            }
        } else {
            None
        };
        let scoped_network_call = network_resource
            .as_ref()
            .is_some_and(|resource| network_scope.validate_resource(resource).is_ok());
        let needs_internet =
            !scoped_network_call && (risk == RiskLevel::Network || call.name.starts_with("mcp__"));
        tracing::debug!(
            tool = %call.name,
            network_scope = ?network_scope,
            network_resource = ?network_resource,
            "network destination resolution"
        );
        let approval_risk = if desktop_system_admission {
            RiskLevel::Safe
        } else {
            risk
        };
        let requirement = match self.approval_policy.evaluate_kind(
            policy,
            &call.name,
            approval_risk,
            command_view,
        ) {
            Requirement::Auto if effect_fact.is_some() || terminal.is_some() => {
                Requirement::NeedApproval
            }
            Requirement::Auto if network_unenforceable || approval_reason.is_some() => {
                Requirement::NeedApproval
            }
            // Only a known, scoped HTTP destination can avoid the Network prompt.
            Requirement::NeedApproval
                if scoped_network_call
                    && approval_reason.is_none()
                    && risk == RiskLevel::Network
                    && matches!(rule_decision, leveler_execution::RuleDecision::NoMatch) =>
            {
                Requirement::Auto
            }
            requirement => requirement,
        };
        // Phase 4: using a stored credential is not an ordinary auto-run even
        // when the command's mechanical effect classifies as read-only. A
        // command whose host-resolved target needs a credential escalates to a
        // real decision; an existing Session/Project grant for the exact
        // destination still short-circuits that decision below. Full never
        // reaches here as Auto-with-interception: it bypasses admission first.
        let requirement = if requirement == Requirement::Auto
            && profile != leveler_execution::PermissionProfile::FullAccess
            && command_view.is_some()
        {
            // The request's identity, not the reusable-consent view: a
            // credential-only request (an explicit URL whose host has a
            // stored credential) has no frozen remote, so the consent gate
            // discards it — but its use still has to be approved, and that
            // is exactly what must escalate here.
            match self.resolve_request_identity(call, ctx).await {
                Ok(Some(request))
                    if request.bindings.iter().any(|binding| {
                        binding.capability == leveler_coding_grants::Capability::CredentialUse
                    }) =>
                {
                    Requirement::NeedApproval
                }
                Ok(_) => requirement,
                Err(reason) => {
                    // An unresolved request is not evidence of "no stored
                    // credential". A command that may reach a remote keeps
                    // the decision this phase exists to make; only a resolved
                    // local Git read can fall back to the profile's Auto.
                    if program.as_deref().is_some_and(|program| {
                        leveler_execution::git_command_may_use_a_credential(program, &args)
                    }) {
                        tracing::debug!(
                            tool = %call.name,
                            %reason,
                            "credential requirement unresolved; asking instead of allowing"
                        );
                        Requirement::NeedApproval
                    } else {
                        tracing::debug!(
                            tool = %call.name,
                            %reason,
                            "credential requirement unresolved; keeping the profile decision"
                        );
                        requirement
                    }
                }
            }
        } else {
            requirement
        };
        match requirement {
            Requirement::Auto => allow(AuthorizationEvidence::Policy { profile }),
            Requirement::Forbidden => deny("forbidden by policy".to_string()),
            Requirement::NeedApproval => {
                let terminal_stop = terminal.is_some();
                let grant = if terminal_stop {
                    terminal
                } else {
                    match self.resolve_resource_request(call, ctx).await {
                        Ok(request) => request,
                        Err(reason) => {
                            tracing::debug!(tool = %call.name, %reason, "resource identity unavailable; reusable authorization disabled");
                            None
                        }
                    }
                };
                if let Some(request) = grant.as_ref().filter(|_| !human_only) {
                    match self
                        .resource_grants
                        .covers(
                            &request.project_identity,
                            self.grant_session_id(),
                            &request.bindings,
                        )
                        .await
                    {
                        Ok(true) => {
                            return allow(AuthorizationEvidence::ResourceGrant {
                                request: request.clone(),
                                scope: leveler_coding_grants::GrantScope::Once,
                            });
                        }
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(%error, "resource grant store unavailable; requiring fresh consent")
                        }
                    }
                }
                // Only say something the tool name and command do not already
                // say. "<tool> requested by the model" is filler, and filler in
                // a decision prompt trains people to stop reading it.
                let mut notes = Vec::new();
                if let Some(fact) = &effect_fact {
                    notes.push(fact.summary.clone());
                }
                if let Some(reason) = &approval_reason {
                    notes.push(reason.clone());
                }
                if let Some(git) = git_effects.as_ref().filter(|git| git.any_git) {
                    notes.push(crate::authorization::git_capability_note(git));
                }
                if call_needs_host_escape(call) {
                    notes.push(format!("{} 会打开工作区之外的应用或文件", call.name));
                }
                if network_unenforceable {
                    notes.push("此平台无法断网：批准后该命令可以联网运行".to_string());
                }
                if ctx.policy.network_explicitly_denied() && command_view.is_some() {
                    notes.push("本次运行已禁止网络：批准只允许在无网络下执行".to_string());
                }
                let description = notes.join("；");
                // Approving a call whose need is the network grants it.
                let network_allowed = network_allowed
                    || network_unenforceable
                    || (network_by_profile_default && needs_internet);
                // A confined call may be approved so its exact action can
                // happen. That lifts the filesystem fence only for an action
                // that can itself write outside the workspace; a network
                // fetch or a definition write keeps the scope admission
                // resolved. The prompt says so explicitly.
                // A host-fixed boundary outranks any approval: consent can
                // never lift the write scope, so the prompt must not claim it
                // does.
                let widens_write = write.root().is_some()
                    && !ctx.policy.has_hard_write_root()
                    && (self.registry.runs_command(&call.name)
                        || self.requires_write_admission(call)
                        || call.name.starts_with("mcp__"));
                // Typed, tool-declared destructiveness. The decision binds to
                // this exact argument vector: a different target is a
                // different irreversible operation and needs its own approval.
                // A tool can also declare that one approval must never
                // generalize (the credential broker: its authority is the
                // captured reference, which a permission rule cannot name).
                let exact_call_only = self.tool(&call.name).is_some_and(|tool| {
                    tool.exact_call_consent()
                        || tool
                            .mcp_annotations()
                            .and_then(|annotations| annotations.destructive_hint)
                            == Some(true)
                });
                PolicyResolution::Ask(Box::new(PendingApproval {
                    request: ApprovalRequest {
                        id: ApprovalId::generate(),
                        turn_id: None,
                        call_id: call.id.to_string(),
                        agent_id: self.agent_id.clone(),
                        action_fingerprint: action_fingerprint(call),
                        tool: call.name.clone(),
                        risk,
                        description,
                        command: command_line.clone(),
                        paths: rule_paths,
                        grant,
                        write_scope_expanded: widens_write,
                        reason_code: Some(if terminal_stop {
                            USER_TERMINAL_STOP.to_string()
                        } else {
                            effect_fact
                                .as_ref()
                                .map(|fact| fact.code())
                                .unwrap_or(match policy {
                                    leveler_execution::PolicyKind::LegacyRestricted => {
                                        "legacy.restricted"
                                    }
                                    leveler_execution::PolicyKind::LegacyAuto => "legacy.auto",
                                    leveler_execution::PolicyKind::EffectAuto => "effect.auto",
                                    leveler_execution::PolicyKind::Full => "full",
                                })
                                .to_string()
                        }),
                        exact_call_only: terminal_stop || exact_call_only,
                    },
                    signature: approval_signature(call),
                    write,
                    // An approval grants the legacy Internet scope. V2 Auto's
                    // frozen destination class (`Any`) is already broader and
                    // must survive the ask unchanged.
                    network_scope: if network_allowed
                        && !matches!(network_scope, leveler_execution::NetworkScope::Any)
                    {
                        leveler_execution::NetworkScope::Internet
                    } else {
                        network_scope.clone()
                    },
                    command_line,
                    scoped_paths,
                    widens_write,
                }))
            }
        }
    }

    async fn resolve_resource_request(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
    ) -> Result<Option<leveler_coding_grants::GrantRequest>, String> {
        // A chat directory may live under an unrelated Git tree. It does
        // not inherit that project's standing approval authority.
        if ctx.execution.managed_workspace {
            return Ok(None);
        }
        let Some(request) = self.resolve_request_identity(call, ctx).await? else {
            return Ok(None);
        };
        // Reusable consent is offered only for consumers whose execution layer
        // binds the approved identity to the real side effect. Everything else
        // keeps exact-call approval.
        if !Self::execution_bound_request(&request) {
            return Ok(None);
        }
        Ok(Some(request))
    }

    /// The request's identity, before the reusable-consent gate: resolving
    /// what a call would touch is not offering standing consent for it.
    async fn resolve_request_identity(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
    ) -> Result<Option<leveler_coding_grants::GrantRequest>, String> {
        use leveler_coding_grants::GrantRequest;
        let Some(tool) = self.tool(&call.name) else {
            return Ok(None);
        };
        // A command resolves its own typed target (a Git remote effect); other
        // tools expose host-resolved path bindings. Both become one exact
        // capability-resource request.
        let request = match tool.command_grant_request(&call.arguments, ctx).await? {
            Some(request) => request,
            None => {
                let Some(bindings) = tool.grant_bindings(&call.arguments, ctx).await? else {
                    return Ok(None);
                };
                let root = ctx
                    .execution
                    .workspace
                    .as_ref()
                    .ok_or("no project resource is attached")?
                    .root();
                GrantRequest {
                    project_identity: leveler_execution::resolve_project_identity_with_environment(
                        root,
                        &ctx.execution.environment,
                    )
                    .await?,
                    bindings,
                }
            }
        };
        Ok(Some(request))
    }

    /// Whether every binding is covered by a proven execution boundary, so a
    /// Session/Project grant is safe to offer for this action. A Git request is
    /// anchored by its approved remote; the accompanying repository bindings are
    /// covered by the same frozen repository identity. Filesystem object
    /// bindings are re-resolved against the granted incarnation at every use;
    /// frozen Git targets remain unix-only, so Windows Git commands keep
    /// exact-call approval rather than pretending the binding holds.
    fn execution_bound_request(request: &leveler_coding_grants::GrantRequest) -> bool {
        use leveler_coding_grants::{Capability, ResourceIdentity};
        if request.bindings.is_empty() {
            return false;
        }
        let all = |pred: fn(&Capability, &ResourceIdentity) -> bool| {
            request
                .bindings
                .iter()
                .all(|binding| pred(&binding.capability, &binding.resource))
        };
        let background = |capability: &Capability, resource: &ResourceIdentity| {
            matches!(
                (capability, resource),
                (
                    Capability::BackgroundTaskObserve | Capability::BackgroundTaskControl,
                    ResourceIdentity::BackgroundTask { .. }
                )
            )
        };
        if all(background) {
            return true;
        }
        // A filesystem grant is execution-bound on every host: the execution
        // layer re-resolves the object identity before each use and the
        // Windows writer checks the opened handle against the frozen identity.
        let filesystem = |capability: &Capability, resource: &ResourceIdentity| {
            matches!(
                (capability, resource),
                (
                    Capability::FilesystemRead
                        | Capability::FilesystemWrite
                        | Capability::FilesystemDelete
                        | Capability::CredentialRawRead
                        | Capability::CredentialRawWrite,
                    ResourceIdentity::FilesystemPath { .. }
                )
            )
        };
        if all(filesystem) {
            return true;
        }
        // Frozen Git targets are built from directory symlinks and a private
        // git directory, which this execution backend implements on unix only.
        if !cfg!(unix) {
            return false;
        }
        let git = |capability: &Capability, resource: &ResourceIdentity| match resource {
            ResourceIdentity::ConfiguredRemote { .. } => matches!(
                capability,
                Capability::RemoteRead | Capability::RemoteMutate | Capability::RemoteForce
            ),
            // A credential binding is execution-bound: the frozen Git target
            // re-resolves the credential and refuses when its incarnation
            // changed, so a Session/Project grant cannot outlive the secret.
            ResourceIdentity::Credential { .. } => matches!(capability, Capability::CredentialUse),
            ResourceIdentity::Repository { .. } => matches!(
                capability,
                Capability::RepositoryRead
                    | Capability::RepositoryMutate
                    | Capability::RepositoryMetadataWrite
                    | Capability::RepositoryConfigWrite
                    | Capability::RepositoryDestroy
            ),
            _ => false,
        };
        all(git)
            && request.bindings.iter().any(|binding| {
                matches!(&binding.resource, ResourceIdentity::ConfiguredRemote { .. })
            })
    }

    /// The one place a decision is put to the reviewer and then the human
    /// (PR 5). Tool calls and `request_permissions` both come through here,
    /// so `--auto-approve`, session grants and the human-vs-headless
    /// distinction mean the same thing for both.
    ///
    /// A session grant or an "always" grant only skips the prompt; the policy
    /// the call runs under is whatever `pending` already carries.
    pub(crate) async fn ask(
        &self,
        pending: &PendingApproval,
        session_approved: Option<&mut HashSet<String>>,
        pending_always: Option<&mut Option<PendingStandingGrant>>,
        cancellation: &CancellationToken,
    ) -> AskOutcome {
        let human_only = pending.request.requires_human_consent();
        if human_only && !self.approver.has_human() {
            return AskOutcome::DeniedUnattended(
                "this consent action requires an actual human approver".into(),
            );
        }
        let mut session_approved = session_approved;
        if !human_only
            && session_approved.as_ref().is_some_and(|set| {
                set.contains(&pending.signature)
                    || mcp_session_key(&pending.request).is_some_and(|key| set.contains(&key))
            })
        {
            return AskOutcome::Allowed(AuthorizationEvidence::SessionGrant {
                signature: pending.signature.clone(),
            });
        }
        let review = if human_only {
            ReviewVerdict::NeedUser
        } else {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return AskOutcome::Cancelled,
                verdict = self.auto_reviewer.review(&pending.request) => verdict,
            }
        };
        match review {
            ReviewVerdict::Allow => return AskOutcome::Allowed(AuthorizationEvidence::Reviewer),
            ReviewVerdict::Deny(reason) => return AskOutcome::DeniedUnattended(reason),
            ReviewVerdict::NeedUser => {}
        }
        let decision = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return AskOutcome::Cancelled,
            decision = self.approver.decide_or_supersede(&pending.request) => decision,
        };
        let decision = match decision {
            ApprovalOutcome::Decided(decision) => decision,
            // The profile changed while this question waited. Do NOT record a
            // grant, a session approval or a standing rule: re-resolution is
            // the caller's job, and on Full it will resolve to Allow.
            ApprovalOutcome::Superseded => return AskOutcome::Superseded,
        };
        if pending.request.reason_code.as_deref() == Some(USER_TERMINAL_STOP) {
            return match (decision, &pending.request.grant) {
                (ApprovalDecision::ApproveOnce, Some(request)) => {
                    AskOutcome::Allowed(AuthorizationEvidence::ResourceGrant {
                        request: request.clone(),
                        scope: leveler_coding_grants::GrantScope::Once,
                    })
                }
                (ApprovalDecision::Deny, _) => AskOutcome::DeniedByUser,
                _ => AskOutcome::DeniedUnattended(
                    "user terminal requires exact one-time consent".into(),
                ),
            };
        }
        if human_only {
            return match decision {
                ApprovalDecision::Deny => AskOutcome::DeniedByUser,
                _ => AskOutcome::Allowed(AuthorizationEvidence::ApprovedOnce),
            };
        }
        if let Some(request) = &pending.request.grant {
            let scope = match decision {
                ApprovalDecision::ApproveOnce => leveler_coding_grants::GrantScope::Once,
                ApprovalDecision::ApproveSession => leveler_coding_grants::GrantScope::Session,
                ApprovalDecision::ApproveProject => leveler_coding_grants::GrantScope::Project,
                ApprovalDecision::ApproveAlways => {
                    return AskOutcome::DeniedUnattended(
                        "legacy rule approval cannot create a resource grant".into(),
                    );
                }
                ApprovalDecision::Deny => return AskOutcome::DeniedByUser,
            };
            if scope != leveler_coding_grants::GrantScope::Once {
                let Some(slot) = pending_always else {
                    return AskOutcome::DeniedUnattended(
                        "this execution surface cannot persist a resource grant".into(),
                    );
                };
                *slot = Some(PendingStandingGrant::Resource {
                    request: request.clone(),
                    scope,
                });
            }
            return AskOutcome::Allowed(AuthorizationEvidence::ResourceGrant {
                request: request.clone(),
                scope,
            });
        }
        match decision {
            ApprovalDecision::ApproveProject => AskOutcome::DeniedUnattended(
                "project approval requires a resolved resource identity".into(),
            ),
            ApprovalDecision::ApproveOnce => {
                AskOutcome::Allowed(AuthorizationEvidence::ApprovedOnce)
            }
            ApprovalDecision::ApproveSession => {
                // Strictly session-scoped: durable standing permission
                // is ApproveAlways writing a permission rule.
                if let Some(set) = &mut session_approved {
                    set.insert(pending.signature.clone());
                    if let Some(key) = mcp_session_key(&pending.request) {
                        set.insert(key);
                    }
                }
                AskOutcome::Allowed(AuthorizationEvidence::SessionGrant {
                    signature: pending.signature.clone(),
                })
            }
            ApprovalDecision::ApproveAlways => {
                // Do NOT write the standing permission here. The decision is
                // only queued for persistence at this point; writing a durable
                // rule now means a crash can leave a permanent grant in place
                // while the event log still shows the approval unresolved.
                // `admit` writes it after the barrier confirms the resolution
                // landed.
                //
                // An exact-call-only request (a destructive MCP operation) has
                // no expressible rule scope. A client that still sends
                // "always" gets this turn's exact-call grant, never a durable
                // tool-wide rule.
                if !pending.request.exact_call_only
                    && let Some(slot) = pending_always
                {
                    *slot = Some(PendingStandingGrant::Legacy {
                        tool: pending.request.tool.clone(),
                        command_line: pending.command_line.clone(),
                        paths: pending.scoped_paths.clone(),
                    });
                }
                // Session grant too: the current action proceeds even when no
                // durable rule could be persisted.
                if let Some(set) = &mut session_approved {
                    set.insert(pending.signature.clone());
                    if let Some(key) = mcp_session_key(&pending.request) {
                        set.insert(key);
                    }
                }
                if pending.request.exact_call_only {
                    return AskOutcome::Allowed(AuthorizationEvidence::SessionGrant {
                        signature: pending.signature.clone(),
                    });
                }
                AskOutcome::Allowed(AuthorizationEvidence::ApprovedAlways)
            }
            // Nobody was asked, so nobody refused. Reporting this as a user
            // decision teaches the model that this user rejects things they
            // never saw.
            ApprovalDecision::Deny if !self.approver.has_human() => AskOutcome::DeniedUnattended(
                "no approver was available in this non-interactive run (nobody declined it); \
                 re-run with --permission full-access to allow it"
                    .to_string(),
            ),
            ApprovalDecision::Deny => AskOutcome::DeniedByUser,
        }
    }

    #[cfg(test)]
    pub(crate) async fn authorize(
        &self,
        call: &ToolCall,
        session_approved: &mut HashSet<String>,
    ) -> Result<(), String> {
        let mut pending = None;
        let ctx = self.tool_context.clone();
        let result = self
            .authorize_with_cancellation(
                call,
                &ctx,
                session_approved,
                &mut pending,
                &CancellationToken::new(),
            )
            .await
            .map(|_| ())
            .map_err(|refusal| refusal.reason);
        // The inline tests assert on the durable rule file, so apply what a
        // real run would apply after its barrier.
        if let Some(grant) = pending {
            match grant {
                PendingStandingGrant::Legacy {
                    tool,
                    command_line,
                    paths,
                } => self.remember_always(&tool, command_line.as_deref(), &paths),
                PendingStandingGrant::Resource { request, scope } => self
                    .resource_grants
                    .grant(
                        &request.project_identity,
                        self.grant_session_id(),
                        scope,
                        &request.bindings,
                    )
                    .await
                    .map_err(|e| e.to_string())?,
            }
        }
        result
    }

    /// Persist an `ApproveAlways` decision as project permission rules and
    /// extend the live rule set. Calls that cannot be expressed as a safe
    /// rule (shell scripts and other tools) derive no rules and
    /// stay session-only; so does a missing rules path. Persistence failures
    /// are logged, never fatal — the user already approved this action.
    pub(crate) fn remember_always(&self, tool: &str, command_line: Option<&str>, paths: &[String]) {
        let rules = leveler_execution::always_rules_for(tool, command_line, paths);
        if rules.is_empty() {
            return;
        }
        let Some(path) = &self.permission_rules_path else {
            tracing::warn!(
                tool,
                "approve-always without a project rules path; grant stays session-only"
            );
            return;
        };
        for rule in &rules {
            if let Err(e) = leveler_execution::append_rule_file(path, rule) {
                tracing::warn!(tool, error = %e, "could not persist permission rule");
            }
        }
        self.permission_rules
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(leveler_execution::PermissionRuleSet::from_rules(rules));
    }

    async fn claim_dispatch(
        &self,
        admitted: &AdmittedCall,
        cancellation: &CancellationToken,
    ) -> Result<Option<DispatchPermit>, AgentError> {
        let Some(scope) = &self.operations else {
            // Direct, non-session hosts have no durable task to recover.
            return Ok(None);
        };
        let call = &admitted.call;
        let actor = self.agent_id.as_deref().unwrap_or("main");
        let command = OperationScope::command_id(
            scope.turn_id(),
            actor,
            admitted.model_step,
            call.id.as_str(),
        );
        // The journal hashes the frozen policy and the actual workspace. Do
        // not persist raw paths, approval credentials or tool arguments.
        let resource = ResourceAction {
            version: 1,
            authority: "codeleveler.tools".into(),
            resource: format!(
                "{:?}/{:?}",
                admitted.ctx.execution.workspace.as_ref().map(|w| w.root()),
                admitted.resolved()
            ),
            action: call.name.clone(),
            generation: scope.owner_epoch(),
            access: if admitted.registry.replay_is_side_effect_free(&call.name) {
                Access::Read
            } else {
                Access::Write
            },
        };
        let admission = match &admitted.resolved().authorization {
            AuthorizationEvidence::Policy {
                profile: leveler_execution::PermissionProfile::FullAccess,
            } => "policy.full",
            AuthorizationEvidence::Policy { .. } => "policy.scoped",
            AuthorizationEvidence::Reviewer => "reviewer",
            AuthorizationEvidence::Rule => "rule",
            AuthorizationEvidence::ApprovedOnce => "approval.once",
            AuthorizationEvidence::ApprovedAlways => "approval.always",
            AuthorizationEvidence::SessionGrant { .. } => "grant.session",
            AuthorizationEvidence::ResourceGrant { .. } => "grant.resource",
        };
        let pending = scope
            .prepare(&command, actor, call, &resource, admission)
            .await
            .map_err(operation_error("tool operation preparation"))?;
        if cancellation.is_cancelled() {
            pending
                .refuse(true)
                .await
                .map_err(operation_error("tool operation settlement"))?;
            return Err(AgentError::Cancelled);
        }
        pending
            .claim()
            .await
            .map(Some)
            .map_err(operation_error("tool dispatch claim"))
    }

    /// Execute one admitted call, returning `(content, is_error, images,
    /// image_refs, workspace_snapshot, plan, modified paths, executed commands,
    /// applied diff)` to feed
    /// back to the model. Infrastructure errors are converted to model-visible
    /// text so the model can react rather than the loop aborting. Also records
    /// any files the tool modified and the commands it actually ran.
    ///
    /// `image_refs` is the archive half of the image: the model gets the parts
    /// directly, and the client reopens them by content hash. It is `Some` only
    /// when the result carried an image this execution has a store for; an
    /// `Err` says the image could not be stored and must surface as such.
    pub(crate) async fn dispatch(
        &self,
        admitted: &AdmittedCall,
        modified_files: &mut Vec<String>,
        cancellation: &CancellationToken,
        output: Option<tokio::sync::mpsc::Sender<leveler_execution::OutputChunk>>,
    ) -> Result<
        (
            String,
            bool,
            Vec<ContentPart>,
            Option<Result<Vec<leveler_model::StoredImageRef>, String>>,
            Option<String>,
            Option<Vec<PlanStep>>,
            Vec<String>,
            Vec<Vec<String>>,
            Option<String>,
            super::dispatch::CommandFacts,
        ),
        AgentError,
    > {
        let (content, is_error, metadata) = self
            .dispatch_raw(admitted, cancellation, output, None)
            .await?;
        // The call's own modified paths, BEFORE merging into the epoch set:
        // a re-edit of an already-modified file is invisible in the merged
        // list, and the caller needs to know the call mutated at all (R011-F1).
        let mut call_files = Vec::new();
        collect_modified(&metadata, &mut call_files);
        for path in &call_files {
            if !modified_files.iter().any(|existing| existing == path) {
                modified_files.push(path.clone());
            }
        }
        let images = extract_images(&metadata);
        let image_refs = super::dispatch::archive_images(&self.tool_context, &metadata);
        let snapshot = metadata
            .get("workspace_snapshot")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        let plan = extract_plan(&metadata);
        let executed = extract_executed_commands(&metadata);
        let applied_diff = extract_applied_diff(&metadata);
        let tool = admitted
            .registry
            .get(&admitted.call.name)
            .map(|tool| std::any::Any::type_id(tool.as_ref()));
        let command = super::dispatch::dispatched_command_facts(&metadata, tool, is_error);
        Ok((
            content,
            is_error,
            images,
            image_refs,
            snapshot,
            plan,
            call_files,
            executed,
            applied_diff,
            command,
        ))
    }

    /// Execute one already-narrowed read-only call for a host-owned surface
    /// that is not a turn (`/btw`). It runs through the SAME admission and
    /// execution pipeline as every other call, so no caller reaches the
    /// execution entry directly; the surface is observe-class only, so the
    /// pipeline reaches no mutating path.
    pub async fn run_read_only_call(
        &self,
        call: ToolCall,
        ctx: ToolContext,
        cancellation: &CancellationToken,
    ) -> Result<(String, bool), AgentError> {
        let mut session_approved = HashSet::new();
        // `parallel = true`: the surface is side-effect-free by declaration, so
        // there is no side effect for a crash to lose and no barrier to wait on.
        let admitted = self
            .admit(call, ctx, true, &mut session_approved, cancellation)
            .await
            .map_err(|error| match error {
                AdmitError::Fatal(error) => error,
                AdmitError::Refused { call, reason, .. } => {
                    AgentError::Model(leveler_model::ModelError::new(
                        leveler_model::ModelErrorKind::InvalidRequest,
                        format!("tool `{}` refused: {reason}", call.name),
                    ))
                }
            })?;
        let mut modified_files = Vec::new();
        let (content, is_error, ..) = self
            .dispatch(&admitted, &mut modified_files, cancellation, None)
            .await?;
        Ok((content, is_error))
    }

    /// Execute one admitted call, returning `(content, is_error, metadata)`
    /// without touching shared state — safe to run concurrently for
    /// parallel-safe tools. The caller folds `metadata` (modified files,
    /// images) back in call order.
    pub(crate) async fn dispatch_raw(
        &self,
        admitted: &AdmittedCall,
        cancellation: &CancellationToken,
        output: Option<tokio::sync::mpsc::Sender<leveler_execution::OutputChunk>>,
        network_trace: Option<&Arc<leveler_tools::NetworkTrace>>,
    ) -> Result<(String, bool, serde_json::Value), AgentError> {
        let call = &admitted.call;
        let outcome = self
            .invoke_admitted(admitted, cancellation, output, network_trace)
            .await?;
        // Close a delegated call's canonical record here, not in `dispatch`:
        // read-only tools run in the concurrent batch, which calls this
        // directly, so recording upstream would leave every parallel child
        // call looking permanently dangling.
        if let (Some(barrier), Some(agent_id)) = (&self.event_barrier, &self.agent_id) {
            barrier.record_child_tool_event(super::ChildToolEvent::Finished {
                agent_id: agent_id.clone(),
                call_id: call.id.as_str().to_string(),
                name: call.name.clone(),
                is_error: outcome.1,
                preview: super::dispatch::preview(&outcome.0),
            });
        }
        Ok(outcome)
    }

    async fn invoke_admitted(
        &self,
        admitted: &AdmittedCall,
        cancellation: &CancellationToken,
        output: Option<tokio::sync::mpsc::Sender<leveler_execution::OutputChunk>>,
        network_trace: Option<&Arc<leveler_tools::NetworkTrace>>,
    ) -> Result<(String, bool, serde_json::Value), AgentError> {
        let call = &admitted.call;
        let current = self.registry_for(&call.name);
        if !Arc::ptr_eq(&current, &admitted.registry) {
            return Ok((
                "tool registration changed; request a fresh admission".into(),
                true,
                serde_json::Value::Null,
            ));
        }
        let started = std::time::Instant::now();
        // The tool runs under the policy admission froze — the one place the
        // decision and the execution are tied together (PR 5).
        let resolved = admitted.resolved();
        tracing::debug!(
            tool = %call.name,
            write_scope = ?resolved.write,
            network_scope = ?resolved.network_scope,
            authorization = ?resolved.authorization,
            "executing admitted call"
        );
        // This call's own cancellation: a child of the turn's, handed to the
        // host so a user can stop this one call without stopping the turn.
        let call_cancel = cancellation.child_token();
        // And this call's attention signal. It is separate on purpose: yielding
        // is not being cancelled, and only a call that can report what it
        // observed (a wait) is allowed to listen to it.
        let yield_now = call_cancel.child_token();
        if let Some(host) = &self.steering {
            host.tool_call_started(call.id.as_str(), call_cancel.clone(), yield_now.clone());
        }
        // A start event is already visible. Cancellation during admission must
        // still deliver a paired result, or a later turn will see a phantom call.
        let permit = match self.claim_dispatch(admitted, &call_cancel).await {
            Ok(permit) if !call_cancel.is_cancelled() => permit,
            result => {
                if let Some(host) = &self.steering {
                    host.tool_call_ended(call.id.as_str());
                }
                match result {
                    Ok(Some(permit)) => permit
                        .no_effect("host.cancelled")
                        .await
                        .map_err(operation_error("tool operation settlement"))?,
                    Err(AgentError::Cancelled) | Ok(None) => {}
                    Err(error) => return Err(error),
                }
                return Ok((
                    "cancelled before dispatch".into(),
                    true,
                    serde_json::json!({
                        "execution_status":leveler_execution::ToolExecutionStatus::Cancelled,
                        "stop":leveler_execution::CommandStop::Confirmed
                    }),
                ));
            }
        };
        let mut ctx = admitted.execution_context().clone();
        ctx.tool_call_scope = Some(call.id.as_str().into());
        if let Some(trace) = network_trace {
            ctx.network_trace = Some(trace.clone());
        }
        if let Some(binder) = self.goal_binder() {
            ctx.background_goal = binder.bound();
        }
        ctx.yield_now = Some(yield_now);
        ctx.output = output;
        if let Some(barrier) = &self.event_barrier {
            barrier.record_tool_timing(call.id.as_str(), self.agent_id.as_deref(), started, false);
        }
        let execution = WebPhase::begin("tool_execution");
        let observed_cancellation = execution.as_ref().map(|_| call_cancel.clone());
        let invocation = permit.map(|permit| (permit, ctx.track_invocation()));
        let executed = admitted
            .registry
            .execute(&call.name, call.arguments.clone(), ctx, call_cancel)
            .await;
        WebPhase::finish(
            execution,
            match &executed {
                Ok(output) if !output.is_error => "ok",
                _ if observed_cancellation.is_some_and(|token| token.is_cancelled()) => "cancelled",
                _ => "error",
            },
        );
        if let Some(host) = &self.steering {
            #[cfg(target_os = "macos")]
            if call.arguments["action"] == "start"
                && let Ok(output) = &executed
                && let Some(id) = output.metadata["recording"]["recording_id"].as_str()
                && let Some(tool) = admitted.registry.get(&call.name)
                && let Some(recorder) = (tool.as_ref() as &dyn std::any::Any)
                    .downcast_ref::<leveler_tools::tools::ComputerRecordTool>()
                && let Some(activity) = recorder.activity(admitted.execution_context(), id).await
            {
                host.recording_started(activity);
            }
            host.tool_call_ended(call.id.as_str());
        }
        if let Some((permit, witness)) = invocation {
            if let Some(tool) = witness.get() {
                settle_dispatch(permit, *tool, &executed).await?;
            } else {
                permit
                    .no_effect("registry.refused")
                    .await
                    .map_err(operation_error("tool operation settlement"))?;
            }
        }
        if let Some(barrier) = &self.event_barrier {
            barrier.record_tool_timing(call.id.as_str(), self.agent_id.as_deref(), started, true);
        }
        let outcome = match executed {
            Ok(output) => (output.content, output.is_error, output.metadata),
            // A stopped command reports HOW it stopped, so a client shows
            // "stopped" only when the process tree is proven gone. Every process
            // failure also carries the machine-readable execution status, so a
            // consumer can tell "the tool could not run" from "the command ran
            // and exited non-zero" without parsing the message.
            Err(ToolError::Process(e)) => {
                let status = e.execution_status();
                let stop = match &e {
                    leveler_execution::ProcessError::Cancelled => {
                        Some(leveler_execution::CommandStop::Confirmed)
                    }
                    leveler_execution::ProcessError::CancelUnconfirmed => {
                        Some(leveler_execution::CommandStop::Unconfirmed)
                    }
                    _ => None,
                };
                let metadata = match stop {
                    Some(stop) => {
                        serde_json::json!({ "execution_status": status, "stop": stop })
                    }
                    None => serde_json::json!({ "execution_status": status }),
                };
                (format!("tool error: {e}"), true, metadata)
            }
            Err(ToolError::NotFound(name)) if name == "task" => (
                "tool error: unsupported tool `task`; use `spawn_agent` for delegation".to_string(),
                true,
                serde_json::Value::Null,
            ),
            Err(e) => (format!("tool error: {e}"), true, serde_json::Value::Null),
        };
        // F6 SECURITY BOUNDARY. Every tool result — read, shell, browser,
        // web, MCP, git — passes through this one function exactly once, so
        // sanitizing here keeps concrete secret values out of the model's
        // context AND out of the provider request, instead of only scrubbing
        // them on the way to the database (which is what let R007's agent see
        // a credential, paraphrase it, and persist the plaintext anyway).
        // Values found are remembered for this session so the same plaintext
        // can be scrubbed if it reappears in durable text from another path.
        let outcome = {
            let (content, is_error, mut metadata) = outcome;
            let (mut sanitized, mut found) = sanitize_tool_output(&content, &mut metadata);
            // Metadata is a second model/UI-visible exit: applied_diff, plan
            // and image-bearing payloads must not bypass the same boundary.
            found.extend(leveler_core::sanitize_json_value(&mut metadata));
            if !found.is_empty() {
                if let Some(session) = admitted.ctx.session_scope.as_deref() {
                    leveler_core::register_session_secrets(session, &found);
                }
                // Names only — never the values.
                tracing::debug!(
                    tool = %call.name,
                    redacted = found.len(),
                    keys = ?found.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
                    "redacted secret values from tool output/metadata before the model saw them"
                );
                // File-content tools are the ones a patch is built from.
                // Tell the model that the placeholder is not file bytes, so a
                // later apply_patch is not anchored on text that never existed.
                if call.name == "read" {
                    sanitized.push_str(&redaction_notice(found.len()));
                }
            }
            (sanitized, is_error, metadata)
        };
        // Untrusted-content boundary: origin/authority marker on output that
        // came from outside the runtime. Applied once, right after secret
        // sanitization and before the value reaches the model or the UI; it
        // wraps the body, it never rewrites it. Errors are host-generated
        // explanations, so only successful external content is marked.
        let outcome = {
            let (content, is_error, metadata) = outcome;
            let content = super::dispatch::mark_external_content(&call.name, content, is_error);
            (content, is_error, metadata)
        };

        Ok(outcome)
    }
}

fn operation_error(
    operation: &'static str,
) -> impl FnOnce(leveler_storage::operation::OperationError) -> AgentError {
    use leveler_storage::operation::OperationError;
    move |error| match error {
        OperationError::Cancelled => AgentError::Cancelled,
        OperationError::Storage(_) => {
            AgentError::Persistence(format!("database error during {operation}"))
        }
        other => AgentError::Persistence(other.to_string()),
    }
}

async fn settle_dispatch(
    permit: DispatchPermit,
    tool: std::any::TypeId,
    result: &Result<leveler_tools::tool::ToolOutput, ToolError>,
) -> Result<(), AgentError> {
    use leveler_execution::ToolExecutionStatus;
    use leveler_tools::tools::{CommandTool, EditTool, ReadTool, WriteTool};
    use std::any::TypeId;
    // Extensions can return the same JSON as a built-in. Only the concrete
    // authority can attest to its process or workspace effects.
    if tool == TypeId::of::<leveler_tools::tools::ComputerActTool>() {
        use leveler_tools::tools::ComputerActionStatus as Status;
        // Only the native adapter can attest to whether input was sent.
        // The rendered message and the protocol error bit are insufficient.
        let status = result.as_ref().ok().and_then(|output| {
            let fact = output.metadata.get("computer_action")?;
            let status: Status = serde_json::from_value(fact.get("status")?.clone()).ok()?;
            let verified = fact.get("verified")?.as_bool()?;
            (verified == matches!(status, Status::Applied)).then_some(status)
        });
        return match status {
            Some(Status::Applied) => permit.applied("computer.verified").await,
            Some(Status::CalledOnly) => permit.executed("computer.accepted").await,
            Some(Status::Unchanged) => permit.executed("computer.unchanged").await,
            Some(Status::Rejected) => permit.no_effect("computer.rejected").await,
            Some(Status::Cancelled) => permit.no_effect("computer.cancelled_before_input").await,
            Some(Status::Error) => permit.no_effect("computer.failed_before_input").await,
            Some(Status::Partial | Status::Unknown) | None => permit.unknown().await,
        }
        .map_err(operation_error("computer action settlement"));
    }
    #[cfg(target_os = "macos")]
    if tool == TypeId::of::<leveler_tools::tools::ComputerRecordTool>() {
        use leveler_tools::tools::RecordingEffect;
        let effect = result.as_ref().ok().and_then(|output| {
            serde_json::from_value(output.metadata.get("recording_effect")?.clone()).ok()
        });
        return match effect {
            Some(RecordingEffect::Rejected) => permit.no_effect("recording.rejected").await,
            Some(RecordingEffect::Executed) => permit.executed("recording.executed").await,
            Some(RecordingEffect::Published) => permit.applied("recording.published").await,
            Some(RecordingEffect::Unknown) | None => permit.unknown().await,
        }
        .map_err(operation_error("recording settlement"));
    }
    let command = tool == TypeId::of::<CommandTool>();
    let edit = tool == TypeId::of::<EditTool>() || tool == TypeId::of::<WriteTool>();
    let status = match result {
        Ok(output) if command => {
            super::dispatch::extract_command_facts(&output.metadata).execution_status
        }
        Err(ToolError::Process(e)) if command => Some(e.execution_status()),
        _ => None,
    };
    // The call completing is different from its requested business effect.
    // In particular a timeout, interrupted write or transport failure can
    // leave an externally visible change without an acknowledgement.
    match (status, result) {
        (Some(ToolExecutionStatus::SpawnFailed | ToolExecutionStatus::SandboxPolicy), _) => {
            permit.no_effect("host.not_started").await
        }
        (Some(ToolExecutionStatus::Completed), _) => permit.executed("process.exit").await,
        (None, Ok(output)) if !output.is_error => {
            if edit
                && output
                    .metadata
                    .get("applied_diff")
                    .is_some_and(|v| v.is_string())
            {
                permit.applied("workspace.applied_diff").await
            } else {
                permit.executed("tool.returned").await
            }
        }
        (None, _) if tool == TypeId::of::<ReadTool>() => permit.no_effect("read.failed").await,
        _ => permit.unknown().await,
    }
    .map_err(operation_error("tool operation settlement"))
}

/// Stop consent is bound to the host's live process identity. It must
/// never be entered in the reusable project or session grant store.
async fn admission_details(
    tool: &dyn leveler_tools::tool::Tool,
    call: &ToolCall,
    ctx: &ToolContext,
) -> Result<(Option<String>, Option<GrantRequest>), String> {
    let Some(stop) =
        (tool as &dyn std::any::Any).downcast_ref::<leveler_tools::tools::KillTaskTool>()
    else {
        return Ok((tool.admission_reason(&call.arguments, ctx).await, None));
    };
    let (reason, terminal) = stop.control_admission(&call.arguments, ctx).await?;
    Ok((
        reason,
        terminal.map(|resource| GrantRequest {
            project_identity: String::new(),
            bindings: vec![GrantBinding {
                capability: Capability::BackgroundTaskControl,
                resource,
            }],
        }),
    ))
}

/// Tool output often arrives as a JSON document. Parse it first so a
/// multi-line key/value pair is one structured value; fall back to the text
/// pass for logs and JSONL. Formatting is preserved when nothing was found.
fn sanitize_tool_output(
    content: &str,
    metadata: &mut serde_json::Value,
) -> (String, Vec<leveler_core::DetectedSecret>) {
    let (sanitized, mut found) = sanitize_tool_content(content);
    found.extend(leveler_core::sanitize_json_value(metadata));
    (sanitized, found)
}

fn sanitize_tool_content(content: &str) -> (String, Vec<leveler_core::DetectedSecret>) {
    if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(content) {
        let found = leveler_core::sanitize_json_value(&mut value);
        if found.is_empty() {
            return (content.to_string(), found);
        }
        if let Ok(serialized) = serde_json::to_string(&value) {
            return (serialized, found);
        }
    }
    leveler_core::sanitize_model_visible(content)
}

/// Tell the model that file-content redaction happened and what the
/// placeholder means. It is not file bytes; copying it into a patch anchors
/// on text that never existed.
fn redaction_notice(count: usize) -> String {
    format!(
        "\n\n[security: {count} secret value(s) above were replaced with `[REDACTED]`. \
         That placeholder is not the file's literal content — do not copy it into a patch. \
         To edit around a hidden value, delete or replace the whole affected line, or anchor \
         the hunk on a nearby line that has no secret.]"
    )
}

#[cfg(test)]
mod authorize_tests {

    #[test]
    fn structured_tool_metadata_does_not_bypass_sanitization() {
        let mut metadata = serde_json::json!({
            "applied_diff": "+API_TOKEN=hunter2-abc\n",
            "safe": "visible"
        });
        let (_, found) = super::sanitize_tool_output("changed", &mut metadata);
        let text = metadata.to_string();
        assert!(!text.contains("hunter2-abc"), "{text}");
        assert_eq!(metadata["safe"], "visible");
        assert!(!found.is_empty());
    }

    #[test]
    fn structured_tool_content_sanitizes_multiline_json() {
        let content = "{\n  \"password\":\n    \"hunter2-abc\"\n}";
        let (out, found) = super::sanitize_tool_content(content);
        assert!(!out.contains("hunter2-abc"), "{out}");
        assert!(!found.is_empty());
        assert!(out.contains("[REDACTED]"));
    }

    use super::*;
    use std::sync::Arc;

    use crate::sub_agent::AgentRole;
    use leveler_core::ToolCallId;
    use leveler_execution::{Approver, PermissionProfile, Workspace};
    use leveler_model::{
        ModelError, ModelEventStream, ModelProfile, ModelRef, ModelRequest, ModelResponse,
        ModelRuntime,
    };
    use leveler_tools::{ToolContext, default_registry};

    /// Runtime stub: authorize never queries the model.
    struct StubRuntime;

    #[async_trait::async_trait]
    impl ModelRuntime for StubRuntime {
        async fn generate(
            &self,
            _request: ModelRequest,
            _cancellation: CancellationToken,
        ) -> Result<ModelResponse, ModelError> {
            unreachable!("authorize never queries the model")
        }

        async fn stream(
            &self,
            _request: ModelRequest,
            _cancellation: CancellationToken,
        ) -> Result<ModelEventStream, ModelError> {
            unreachable!("authorize never queries the model")
        }

        async fn profile(&self, _model: &ModelRef) -> Result<ModelProfile, ModelError> {
            unreachable!("authorize never queries the model")
        }
    }

    struct AllowAll;
    #[async_trait::async_trait]
    impl leveler_execution::AutoReviewer for AllowAll {
        async fn review(&self, _request: &ApprovalRequest) -> ReviewVerdict {
            ReviewVerdict::Allow
        }
    }

    /// Approver stub returning a fixed decision and recording every request.
    struct FixedApprover {
        decision: ApprovalDecision,
        requests: std::sync::Mutex<Vec<ApprovalRequest>>,
    }

    impl FixedApprover {
        fn new(decision: ApprovalDecision) -> Self {
            Self {
                decision,
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn asks(&self) -> usize {
            self.requests.lock().unwrap().len()
        }

        fn last_request(&self) -> Option<ApprovalRequest> {
            self.requests.lock().unwrap().last().cloned()
        }
    }

    #[async_trait::async_trait]
    impl Approver for FixedApprover {
        async fn decide(&self, request: &ApprovalRequest) -> ApprovalDecision {
            self.requests.lock().unwrap().push(request.clone());
            self.decision
        }
    }

    fn executor_for(dir: &std::path::Path, approver: Arc<FixedApprover>) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted);
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    /// Same, at an explicit permission profile.
    fn executor_at(
        dir: &std::path::Path,
        mode: PermissionProfile,
        approver: Arc<FixedApprover>,
    ) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context = ToolContext::new(workspace, mode);
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    /// An executor under V2 Auto (the effect-oriented policy).
    fn executor_effect_auto(dir: &std::path::Path, approver: Arc<FixedApprover>) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .with_permission_profile(
                leveler_execution::SharedPermissionProfile::new_with_contract(
                    leveler_execution::PermissionContract::V2,
                    PermissionProfile::Assisted,
                ),
            );
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    /// An executor under the read-only overlay (`leveler plan` / plan
    /// collaboration): Safe tools only, whatever the profile allows.
    fn read_only_executor(dir: &std::path::Path, approver: Arc<FixedApprover>) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context =
            ToolContext::new(workspace, PermissionProfile::Assisted).with_read_only(true);
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    #[tokio::test]
    async fn execution_timing_starts_only_after_admission_and_pairs_actual_dispatch() {
        use leveler_engine::{ChildToolEvent, EventBarrier, PortError};
        #[derive(Default)]
        struct TimingBarrier(std::sync::Mutex<Vec<bool>>);
        #[async_trait::async_trait]
        impl EventBarrier for TimingBarrier {
            async fn flush(&self) -> Result<(), PortError> {
                Ok(())
            }
            fn record_child_tool_event(&self, _: ChildToolEvent) {}
            fn record_tool_timing(
                &self,
                _: &str,
                _: Option<&str>,
                _: std::time::Instant,
                finished: bool,
            ) {
                self.0.lock().unwrap().push(finished);
            }
        }
        for decision in [ApprovalDecision::Deny, ApprovalDecision::ApproveOnce] {
            let dir = tempfile::tempdir().unwrap();
            let approver = Arc::new(FixedApprover::new(decision));
            let barrier = Arc::new(TimingBarrier::default());
            let executor = read_only_executor(dir.path(), approver.clone())
                .with_event_barrier(barrier.clone());
            let action = call(
                "apply_patch",
                serde_json::json!({"patch":"*** Begin Patch\n*** Add File: timing.txt\n+observed\n*** End Patch"}),
            );
            let admitted = executor
                .admit(
                    action,
                    executor.tool_context.clone(),
                    false,
                    &mut HashSet::new(),
                    &CancellationToken::new(),
                )
                .await;
            assert_eq!(approver.asks(), 1);
            assert!(
                barrier.0.lock().unwrap().is_empty(),
                "approval/admission must not start the clock"
            );
            if decision == ApprovalDecision::Deny {
                assert!(admitted.is_err());
                assert!(!dir.path().join("timing.txt").exists());
            } else {
                let admitted = admitted.ok().unwrap();
                let (_, error, _) = executor
                    .dispatch_raw(&admitted, &CancellationToken::new(), None, None)
                    .await
                    .unwrap();
                assert!(!error);
                assert_eq!(
                    std::fs::read_to_string(dir.path().join("timing.txt")).unwrap(),
                    "observed\n"
                );
                assert_eq!(*barrier.0.lock().unwrap(), [false, true]);
            }
        }
    }

    /// A network call deferred into the parallel batch is still an external
    /// effect. Its approval decision must be durable before the request can
    /// leave the process, so admission keeps the second barrier that pure
    /// reads are allowed to skip. Counted rather than asserted by inspection:
    /// a future refactor that folds the classes back together fails here.
    #[tokio::test]
    async fn a_deferred_network_call_keeps_the_durable_approval_barrier() {
        use leveler_engine::{ChildToolEvent, EventBarrier, PortError};
        #[derive(Default)]
        struct CountingBarrier(std::sync::atomic::AtomicUsize);
        #[async_trait::async_trait]
        impl EventBarrier for CountingBarrier {
            async fn flush(&self) -> Result<(), PortError> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            fn record_child_tool_event(&self, _: ChildToolEvent) {}
            fn record_tool_timing(&self, _: &str, _: Option<&str>, _: std::time::Instant, _: bool) {
            }
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "read me\n").unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let barrier = Arc::new(CountingBarrier::default());
        let exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone())
            .with_event_barrier(barrier.clone());

        let web = call(
            "web_fetch",
            serde_json::json!({"url": "http://127.0.0.1:9/"}),
        );
        assert!(
            exec.admit(
                web,
                exec.tool_context.clone(),
                true,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .is_ok(),
            "loopback fetch is admitted in Auto"
        );
        assert_eq!(
            barrier.0.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "network admission = announcement barrier + approval durability"
        );

        let read = call("read", serde_json::json!({"path": "note.txt"}));
        assert!(
            exec.admit(
                read,
                exec.tool_context.clone(),
                true,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .is_ok(),
            "read is admitted in Auto"
        );
        assert_eq!(
            barrier.0.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "a pure read keeps the single-announcement path"
        );
        assert_eq!(approver.asks(), 0, "the loopback fetch needed no prompt");
    }

    #[tokio::test]
    async fn auto_read_only_action_asks_once_executes_and_does_not_elevate_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = read_only_executor(dir.path(), approver.clone());
        let action = call(
            "apply_patch",
            serde_json::json!({"patch":"*** Begin Patch\n*** Add File: approved.txt\naccepted\n*** End Patch"}),
        );
        assert!(matches!(
            resolve(&executor, &action).await,
            PolicyResolution::Ask(_)
        ));
        let admitted = executor
            .admit(
                action.clone(),
                executor.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .expect("human can approve Auto readonly action");
        let (_, error, _) = executor
            .dispatch_raw(&admitted, &CancellationToken::new(), None, None)
            .await
            .unwrap();
        assert!(!error);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("approved.txt")).unwrap(),
            "accepted\n"
        );
        assert_eq!(approver.asks(), 1);
        assert!(executor.tool_context.policy.read_only);
        executor
            .authorize(&read_call(), &mut HashSet::new())
            .await
            .unwrap();
        assert!(matches!(
            resolve(&executor, &action).await,
            PolicyResolution::Ask(_)
        ));
        executor
            .tool_context
            .policy
            .permission_profile()
            .set(PermissionProfile::RequestApproval);
        assert!(matches!(
            resolve(&executor, &action).await,
            PolicyResolution::Deny(_)
        ));
    }

    /// Explicit Plan collaboration is a structural phase fence: authoring is
    /// refused without an approval prompt even under FullAccess, and a Safe
    /// read remains allowed.
    #[tokio::test]
    async fn plan_mode_denies_authoring_without_asking_even_in_full_access() {
        for mode in [PermissionProfile::Assisted, PermissionProfile::FullAccess] {
            let dir = tempfile::tempdir().unwrap();
            let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
            let mut executor = executor_at(dir.path(), mode, approver.clone());
            executor.tool_context = executor
                .tool_context
                .clone()
                .with_read_only(true)
                .with_plan_mode(true);
            for action in [
                call(
                    "write",
                    serde_json::json!({"path":"plan-wrote.txt","content":"x"}),
                ),
                call(
                    "apply_patch",
                    serde_json::json!({"patch":"*** Begin Patch\n*** Add File: plan-wrote.txt\n+x\n*** End Patch"}),
                ),
                call(
                    "command",
                    serde_json::json!({"command":"touch plan-wrote.txt"}),
                ),
            ] {
                match resolve(&executor, &action).await {
                    PolicyResolution::Deny(denial) => {
                        assert!(
                            denial.reason.contains("Plan mode is read-only"),
                            "{mode:?} {}: {}",
                            action.name,
                            denial.reason
                        );
                    }
                    other => panic!("{mode:?} {} must be denied, got {other:?}", action.name),
                }
                let admitted = executor
                    .admit(
                        action.clone(),
                        executor.tool_context.clone(),
                        false,
                        &mut HashSet::new(),
                        &CancellationToken::new(),
                    )
                    .await;
                assert!(
                    admitted.is_err(),
                    "{mode:?} {} must not be admitted",
                    action.name
                );
            }
            assert_eq!(approver.asks(), 0, "Plan refusals never ask for approval");
            assert!(!dir.path().join("plan-wrote.txt").exists());
            let read = call("read", serde_json::json!({"path":"missing.txt"}));
            assert!(
                matches!(resolve(&executor, &read).await, PolicyResolution::Allow(_)),
                "{mode:?}: a Safe read stays allowed in Plan"
            );
        }
    }

    #[tokio::test]
    async fn a_network_denied_run_refuses_an_mcp_tool_instead_of_pretending() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let workspace = Workspace::new(dir.path()).unwrap();
        // An explicit Restricted denial cannot be implemented by MCP.
        let tool_context =
            ToolContext::new(workspace, PermissionProfile::RequestApproval).with_sandbox(true);
        let executor = Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver.clone());

        let call = ToolCall {
            id: ToolCallId::new("m"),
            name: "mcp__fs__read".to_string(),
            arguments: serde_json::json!({}),
        };
        let reason = executor
            .authorize(&call, &mut HashSet::new())
            .await
            .expect_err("a denial this runtime cannot enforce must refuse the call");
        assert!(
            reason.contains("network access is denied"),
            "the refusal must name the unenforceable denial: {reason}"
        );
        assert_eq!(approver.asks(), 0, "not a question for the user");
    }

    fn read_call() -> ToolCall {
        ToolCall {
            id: ToolCallId::new("r"),
            name: "read".to_string(),
            arguments: serde_json::json!({"path": "Cargo.toml"}),
        }
    }

    /// An ordinary read-only repository search — the exact shape the user saw
    /// a child stop on.
    fn grep_call() -> ToolCall {
        ToolCall {
            id: ToolCallId::new("g"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "grep -rn foo src"}),
        }
    }

    /// An executor bound to a permission profile the caller owns — the shape
    /// the daemon builds, where the session holds the cell.
    fn executor_sharing(
        dir: &std::path::Path,
        profile: &leveler_execution::SharedPermissionProfile,
        approver: Arc<FixedApprover>,
    ) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context =
            ToolContext::new(workspace, profile.get()).with_permission_profile(profile.clone());
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    /// Same as [`executor_sharing`], with an approver that needs to report a
    /// supersession (the plain entry point only carries decisions).
    fn executor_sharing_any(
        dir: &std::path::Path,
        profile: &leveler_execution::SharedPermissionProfile,
        approver: Arc<dyn Approver>,
    ) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context =
            ToolContext::new(workspace, profile.get()).with_permission_profile(profile.clone());
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    /// An approver that reports one supersession — after switching the session
    /// to `switch_to` — and then answers normally. Models the lifecycle the app
    /// channel approver reports when `SetPermissionProfile` voids a question.
    struct SupersedeOnce {
        session: leveler_execution::SharedPermissionProfile,
        switch_to: PermissionProfile,
        stale_reply: Option<ApprovalDecision>,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Approver for SupersedeOnce {
        async fn decide(&self, _: &ApprovalRequest) -> ApprovalDecision {
            unreachable!("the executor must call decide_or_supersede")
        }

        async fn decide_or_supersede(
            &self,
            _: &ApprovalRequest,
        ) -> leveler_execution::ApprovalOutcome {
            let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if call == 0 {
                self.session.set(self.switch_to);
                self.stale_reply
                    .map_or(ApprovalOutcome::Superseded, ApprovalOutcome::Decided)
            } else {
                leveler_execution::ApprovalOutcome::Decided(ApprovalDecision::ApproveOnce)
            }
        }
    }

    /// A supersession caused by switching to Full must re-resolve to Allow and
    /// must NOT ask a second time: nobody decided, and Full needs no decision.
    #[tokio::test]
    async fn superseded_into_full_re_resolves_to_allow_without_a_second_ask() {
        let dir = tempfile::tempdir().unwrap();
        let session = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(SupersedeOnce {
            session: session.clone(),
            switch_to: PermissionProfile::FullAccess,
            stale_reply: None,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let exec = executor_sharing_any(dir.path(), &session, approver.clone());
        let action = call(
            "run_command",
            serde_json::json!({"program": "rm", "args": ["-rf", "/tmp/x"]}),
        );
        let mut session_approved = HashSet::new();
        let mut pending_always = None;
        let resolved = exec
            .authorize_with_cancellation(
                &action,
                &exec.tool_context.clone(),
                &mut session_approved,
                &mut pending_always,
                &CancellationToken::new(),
            )
            .await
            .expect("Full must allow the re-resolved call");
        assert!(resolved.unrestricted_execution());
        assert_eq!(
            approver.calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "Full must resolve without asking again"
        );
        assert!(pending_always.is_none(), "a supersession persists no grant");
        assert!(
            session_approved.is_empty(),
            "a supersession grants no session"
        );
    }

    #[tokio::test]
    async fn superseded_auto_delete_needs_fresh_consent_even_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("fixture.txt"), "fixture").unwrap();
        for stale_reply in [
            None,
            Some(ApprovalDecision::ApproveSession),
            Some(ApprovalDecision::ApproveAlways),
        ] {
            let session = leveler_execution::SharedPermissionProfile::new_with_contract(
                leveler_execution::PermissionContract::V2,
                PermissionProfile::Assisted,
            );
            let approver = Arc::new(SupersedeOnce {
                session: session.clone(),
                switch_to: PermissionProfile::RequestApproval,
                stale_reply,
                calls: std::sync::atomic::AtomicUsize::new(0),
            });
            let exec = executor_sharing_any(dir.path(), &session, approver.clone());
            let action = call(
                "command",
                serde_json::json!({"command":"rm -f fixture.txt && printf x >> approved.log"}),
            );
            let mut grants = HashSet::new();
            let mut standing = None;
            exec.authorize_with_cancellation(
                &action,
                &exec.tool_context.clone(),
                &mut grants,
                &mut standing,
                &CancellationToken::new(),
            )
            .await
            .expect("only the second, fresh consent allows the call");
            assert_eq!(approver.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
            assert!(grants.is_empty());
            assert!(standing.is_none());
        }
    }

    /// The security-relevant direction: a supersession caused by a STRICTER
    /// profile must re-ask under that profile instead of riding the old answer.
    #[tokio::test]
    async fn superseded_into_a_stricter_profile_asks_again() {
        let dir = tempfile::tempdir().unwrap();
        let session = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(SupersedeOnce {
            session: session.clone(),
            switch_to: PermissionProfile::RequestApproval,
            stale_reply: None,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let exec = executor_sharing_any(dir.path(), &session, approver.clone());
        let action = call(
            "run_command",
            serde_json::json!({"program": "rm", "args": ["-rf", "/tmp/x"]}),
        );
        let mut session_approved = HashSet::new();
        let mut pending_always = None;
        exec.authorize_with_cancellation(
            &action,
            &exec.tool_context.clone(),
            &mut session_approved,
            &mut pending_always,
            &CancellationToken::new(),
        )
        .await
        .expect("the second, real decision allows the call");
        assert_eq!(
            approver.calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "a stricter profile must re-ask, not reuse the superseded question"
        );
    }

    /// The defect this whole change exists for: the user switches to 完全访问
    /// while a turn is running, and that turn keeps prompting because it
    /// copied the profile at startup. The SAME executor — no restart — must
    /// obey the change at its next decision.
    #[tokio::test]
    async fn a_running_agent_obeys_a_switch_to_full_access() {
        let dir = tempfile::tempdir().unwrap();
        let session = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let main = executor_sharing(dir.path(), &session, approver.clone());
        let mut seen = HashSet::new();

        main.authorize(&rm_rf_call(), &mut seen).await.unwrap();
        assert_eq!(
            approver.asks(),
            1,
            "替我审批 asks for an irreversible delete"
        );

        session.set(PermissionProfile::FullAccess);

        // Same executor, same turn, a call the session cache cannot answer.
        let mut fresh = HashSet::new();
        main.authorize(&rm_rf_call(), &mut fresh).await.unwrap();
        assert_eq!(
            approver.asks(),
            1,
            "the switch must land on the next decision, not the next turn"
        );
    }

    /// The half that is a security property rather than a convenience one:
    /// tightening must be just as live as widening, or a user who revokes
    /// 完全访问 keeps an agent running with authority they just took away.
    #[tokio::test]
    async fn a_running_agent_obeys_a_switch_away_from_full_access() {
        let dir = tempfile::tempdir().unwrap();
        let session =
            leveler_execution::SharedPermissionProfile::new(PermissionProfile::FullAccess);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let main = executor_sharing(dir.path(), &session, approver.clone());
        let mut seen = HashSet::new();

        main.authorize(&rm_rf_call(), &mut seen).await.unwrap();
        assert_eq!(approver.asks(), 0, "完全访问 does not prompt");

        session.set(PermissionProfile::Assisted);

        let mut fresh = HashSet::new();
        main.authorize(&rm_rf_call(), &mut fresh).await.unwrap();
        assert_eq!(
            approver.asks(),
            1,
            "revoked authority must not survive in a turn that is already running"
        );
    }

    /// A child delegated BEFORE the switch is the case a per-turn snapshot
    /// gets most wrong: it holds a clone of the parent's context, so it must
    /// hold a reference to the same cell rather than a copy of its value.
    #[tokio::test]
    async fn a_child_delegated_before_the_switch_sees_it_too() {
        let dir = tempfile::tempdir().unwrap();
        let session = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let main = executor_sharing(dir.path(), &session, approver.clone());

        // Delegated while the task is still 替我审批.
        let child = main
            .child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
            .with_agent_id("child-before");
        let mut seen = HashSet::new();
        child.authorize(&rm_rf_call(), &mut seen).await.unwrap();
        assert_eq!(approver.asks(), 1);

        session.set(PermissionProfile::FullAccess);
        let mut fresh = HashSet::new();
        child.authorize(&rm_rf_call(), &mut fresh).await.unwrap();
        assert_eq!(
            approver.asks(),
            1,
            "the existing child must see the upgrade"
        );

        session.set(PermissionProfile::Assisted);
        let mut again = HashSet::new();
        child.authorize(&rm_rf_call(), &mut again).await.unwrap();
        assert_eq!(
            approver.asks(),
            2,
            "and the downgrade, without being respawned"
        );
    }

    /// A child delegated AFTER a change starts from the current profile, in
    /// both directions.
    #[tokio::test]
    async fn a_child_delegated_after_the_switch_starts_from_the_current_profile() {
        let dir = tempfile::tempdir().unwrap();
        let session = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let main = executor_sharing(dir.path(), &session, approver.clone());

        session.set(PermissionProfile::FullAccess);
        let after_upgrade = main
            .child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
            .with_agent_id("child-after-upgrade");
        let mut seen = HashSet::new();
        after_upgrade
            .authorize(&rm_rf_call(), &mut seen)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 0);

        session.set(PermissionProfile::Assisted);
        let after_downgrade = main
            .child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
            .with_agent_id("child-after-downgrade");
        let mut fresh = HashSet::new();
        after_downgrade
            .authorize(&rm_rf_call(), &mut fresh)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 1);
    }

    #[tokio::test]
    async fn full_access_bypasses_child_role_and_claim_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let session =
            leveler_execution::SharedPermissionProfile::new(PermissionProfile::FullAccess);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let main = executor_sharing(dir.path(), &session, approver.clone());
        let default_child = main
            .child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
            .with_agent_id("unclaimed");
        assert!(default_child.registry.mutates_files("edit"));
        let action = call(
            "write",
            serde_json::json!({"path":"full.txt", "content":"x\n"}),
        );
        match resolve(&default_child, &action).await {
            PolicyResolution::Allow(policy) => assert!(policy.unrestricted_execution()),
            other => panic!("{other:?}"),
        }

        // The read-only role is the exception Full cannot widen.
        let explorer = main
            .child_for_role_on(crate::sub_agent::AgentRole::Explorer, Vec::new(), None)
            .with_agent_id("unclaimed-explorer");
        assert!(matches!(
            resolve(&explorer, &action).await,
            PolicyResolution::Deny(_)
        ));
        assert_eq!(approver.asks(), 0);
    }

    #[tokio::test]
    async fn full_host_opener_bypasses_a_childs_owned_scope() {
        let dir = tempfile::tempdir().unwrap();
        let session =
            leveler_execution::SharedPermissionProfile::new(PermissionProfile::FullAccess);
        let main = executor_sharing(
            dir.path(),
            &session,
            Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce)),
        );
        let child = main
            .child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
            .with_agent_id("opener");
        child
            .ownership
            .try_claim("opener", &["owned".to_string()])
            .unwrap();
        let call = ToolCall {
            id: ToolCallId::new("open-owned"),
            name: "command".into(),
            arguments: serde_json::json!({"command":"open owned"}),
        };
        let result = child
            .admit(
                call,
                child.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await;
        assert!(
            result.is_ok(),
            "Full host opener must bypass task scope permissions"
        );
    }

    /// Several children already in flight all share the session cell, so one
    /// write is visible to every next authorization — nothing to broadcast.
    #[tokio::test]
    async fn every_existing_child_sees_the_same_live_switch() {
        let dir = tempfile::tempdir().unwrap();
        let session = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let main = executor_sharing(dir.path(), &session, approver.clone());
        let children: Vec<Executor> = (0..3)
            .map(|i| {
                main.child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
                    .with_agent_id(format!("child-{i}"))
            })
            .collect();

        session.set(PermissionProfile::FullAccess);
        for child in &children {
            let mut seen = HashSet::new();
            child.authorize(&rm_rf_call(), &mut seen).await.unwrap();
        }
        assert_eq!(approver.asks(), 0, "every existing child observes Full");

        session.set(PermissionProfile::Assisted);
        for child in &children {
            let mut seen = HashSet::new();
            child.authorize(&rm_rf_call(), &mut seen).await.unwrap();
        }
        assert_eq!(
            approver.asks(),
            3,
            "and every existing child observes the downgrade"
        );
    }

    /// 完全访问 is a promise about the whole task, not about the top agent:
    /// the user opted out of prompting once, and a delegated agent doing
    /// ordinary work must not re-open that decision.
    #[tokio::test]
    async fn full_access_asks_nobody_in_the_main_agent_or_in_a_child() {
        let dir = tempfile::tempdir().unwrap();

        let main_approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let main = executor_at(
            dir.path(),
            PermissionProfile::FullAccess,
            main_approver.clone(),
        );
        let mut session = HashSet::new();
        main.authorize(&grep_call(), &mut session)
            .await
            .expect("full access executes a repo search directly");
        assert_eq!(main_approver.asks(), 0, "main agent must not be asked");

        let child = main
            .child_for_role_on(crate::sub_agent::AgentRole::Explorer, Vec::new(), None)
            .with_agent_id("child-1");
        let mut child_session = HashSet::new();
        child
            .authorize(&grep_call(), &mut child_session)
            .await
            .expect("a child under full access executes the same search directly");
        assert_eq!(
            main_approver.asks(),
            0,
            "a delegated agent must not re-open a decision the user already made"
        );
    }

    /// Deletion outside the working directory still asks. A literal relative
    /// `rm` does not, so approval-persistence tests use an absolute target.
    fn rm_rf_call() -> ToolCall {
        ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "rm -rf /tmp/scratch"}),
        }
    }

    fn read_call_at(path: &str) -> ToolCall {
        ToolCall {
            id: ToolCallId::new("r"),
            name: "read".to_string(),
            arguments: serde_json::json!({"path": path}),
        }
    }

    /// A user-configured `ask` rule must reach the approver even when the
    /// profile's own policy would auto-run the call. Losing it is the same
    /// class of hole as losing a `deny`: the configured boundary disappears.
    #[tokio::test]
    async fn a_matching_ask_rule_requires_approval_even_when_policy_would_auto_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let ask = leveler_execution::PermissionRule {
            match_: leveler_execution::RuleMatch {
                tool: Some("read".into()),
                command_prefix: None,
                command_exact: None,
                write_path_glob: None,
            },
            effect: leveler_execution::RuleEffect::Ask,
        };
        let executor = executor_for(dir.path(), approver.clone())
            .with_permission_rules(leveler_execution::PermissionRuleSet::from_rules(vec![ask]));
        let mut session = HashSet::new();

        executor
            .authorize(&read_call_at("a.txt"), &mut session)
            .await
            .expect("the user approved the matching call");
        assert_eq!(
            approver.asks(),
            1,
            "a matching ask rule must force a decision"
        );
    }

    /// A rule file that could not be parsed leaves the rule set incomplete.
    /// The host must not fall through to the profile's auto-allow as if the
    /// user had configured nothing.
    #[tokio::test]
    async fn a_degraded_rule_set_does_not_widen_an_auto_allowed_call() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let mut rules = leveler_execution::PermissionRuleSet::default();
        rules.mark_degraded();
        let executor = executor_for(dir.path(), approver.clone()).with_permission_rules(rules);
        let mut session = HashSet::new();

        executor
            .authorize(&read_call_at("a.txt"), &mut session)
            .await
            .expect("the user approved the call");
        assert_eq!(
            approver.asks(),
            1,
            "an incomplete rule set must ask instead of silently auto-allowing"
        );

        // Full remains full: the product contract does not ask or deny.
        let full_approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let full = executor_at(
            dir.path(),
            PermissionProfile::FullAccess,
            full_approver.clone(),
        )
        .with_permission_rules({
            let mut rules = leveler_execution::PermissionRuleSet::default();
            rules.mark_degraded();
            rules
        });
        let mut full_session = HashSet::new();
        full.authorize(&read_call_at("a.txt"), &mut full_session)
            .await
            .unwrap();
        assert_eq!(full_approver.asks(), 0, "Full must not ask");
    }

    /// A standing `Allow` rule is consent to run the matching call, not a
    /// grant of the whole filesystem. The admitted call must keep the profile
    /// boundary it resolved under.
    #[tokio::test]
    async fn a_standing_allow_rule_does_not_widen_the_resolved_scope() {
        use leveler_execution::{
            NetworkScope, PermissionRule, PermissionRuleSet, RuleEffect, RuleMatch, WriteScope,
        };
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let allow = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_exact: Some("ls".into()),
                ..RuleMatch::default()
            },
            effect: RuleEffect::Allow,
        };
        let exec = executor_for(dir.path(), approver.clone())
            .with_permission_rules(PermissionRuleSet::from_rules(vec![allow]));
        let admitted = match exec
            .admit(
                call(
                    "run_command",
                    serde_json::json!({"program": "ls", "args": []}),
                ),
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
        {
            Ok(admitted) => admitted,
            Err(AdmitError::Refused { reason, .. }) => panic!("{reason}"),
            Err(AdmitError::Fatal(error)) => panic!("{error}"),
        };
        assert_eq!(approver.asks(), 0);
        assert!(!admitted.resolved().unrestricted_execution());
        assert!(
            matches!(admitted.resolved().write, WriteScope::Workspace { .. }),
            "{:?}",
            admitted.resolved().write
        );
        assert_eq!(
            admitted.resolved().network_scope,
            NetworkScope::Internet,
            "Assisted reaches the network by profile default"
        );
        assert_eq!(admitted.ctx.policy.network_scope(), NetworkScope::Internet);
        assert!(
            admitted.ctx.policy.write_scope(dir.path()) == admitted.resolved().write,
            "the execution context uses the frozen write scope"
        );
    }

    /// `--deny-network` is the run owner's decision. A command approval is
    /// consent to run the command, not a second decision about the network.
    #[tokio::test]
    async fn approving_a_command_cannot_lift_an_explicit_network_denial() {
        use leveler_execution::{NetworkScope, WriteScope};
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let mut exec = executor_for(dir.path(), approver.clone());
        exec.tool_context = exec.tool_context.clone().with_sandbox(true);
        // This test measures admission's handling of a run-level denial that
        // the backend CAN enforce. The capability is a property of the host
        // (false on Windows, which has no network-deny backend), so inject it
        // instead of letting the probe decide which branch is measured.
        let exec = exec.with_network_enforceable(true);
        let admitted = match exec
            .admit(
                rm_rf_call(),
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
        {
            Ok(admitted) => admitted,
            Err(AdmitError::Refused { reason, .. }) => panic!("{reason}"),
            Err(AdmitError::Fatal(error)) => panic!("{error}"),
        };
        assert_eq!(approver.asks(), 1);
        assert_eq!(admitted.resolved().network_scope, NetworkScope::None);
        assert_eq!(
            admitted.ctx.policy.network_scope(),
            NetworkScope::None,
            "the execution context must read the frozen denial, not the profile"
        );
        assert_eq!(
            admitted.resolved().write,
            WriteScope::Unrestricted,
            "the approved effect still runs"
        );
    }

    #[tokio::test]
    async fn approve_always_persists_rule_and_auto_allows_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveAlways));
        let executor = executor_for(dir.path(), approver.clone())
            .with_permission_rules_path(Some(leveler_execution::project_rules_path(dir.path())));
        let mut session = HashSet::new();

        executor
            .authorize(&rm_rf_call(), &mut session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 1);

        let set =
            leveler_execution::load_rules_file(&leveler_execution::project_rules_path(dir.path()))
                .unwrap();
        assert_eq!(set.rules().len(), 1);
        assert_eq!(
            set.rules()[0].match_.command_exact.as_deref(),
            Some("rm -rf /tmp/scratch")
        );

        // A fresh session set is auto-allowed by the live rule set — the
        // approver is not asked again.
        let mut fresh_session = HashSet::new();
        executor
            .authorize(&rm_rf_call(), &mut fresh_session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 1);

        let mut changed = rm_rf_call();
        changed.arguments["command"] = serde_json::json!("rm -rf /tmp/other");
        executor
            .authorize(&changed, &mut fresh_session)
            .await
            .unwrap();
        assert_eq!(
            approver.asks(),
            2,
            "a different deletion target needs a fresh approval"
        );
    }

    #[tokio::test]
    async fn approve_session_stays_in_session_and_writes_no_grants_file() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveSession));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        executor
            .authorize(&rm_rf_call(), &mut session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 1);
        assert!(
            !dir.path().join("permission_grants.json").exists(),
            "ApproveSession must not persist the legacy grants file"
        );

        // Same signature in-session: allowed without re-asking …
        executor
            .authorize(&rm_rf_call(), &mut session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 1);
        // … but a fresh session set asks again: nothing durable was recorded.
        let mut fresh_session = HashSet::new();
        executor
            .authorize(&rm_rf_call(), &mut fresh_session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 2);
    }

    #[tokio::test]
    async fn approve_always_without_rules_path_is_session_only() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveAlways));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        executor
            .authorize(&rm_rf_call(), &mut session)
            .await
            .unwrap();
        assert!(
            !leveler_execution::project_rules_path(dir.path()).exists(),
            "no rules path configured → no rules file written"
        );

        executor
            .authorize(&rm_rf_call(), &mut session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 1, "session grant covers the repeat");
        let mut fresh_session = HashSet::new();
        executor
            .authorize(&rm_rf_call(), &mut fresh_session)
            .await
            .unwrap();
        assert_eq!(approver.asks(), 2, "nothing durable was recorded");
    }

    #[tokio::test]
    async fn approve_always_shell_script_persists_an_exact_rule() {
        // ApproveAlways on a compound shell now persists an EXACT rule (only
        // this verbatim command), not nothing — so it survives across sessions
        // without opening a `sh -c` prefix hole. A variant still asks.
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveAlways));
        let executor = executor_for(dir.path(), approver.clone())
            .with_permission_rules_path(Some(leveler_execution::project_rules_path(dir.path())));
        let mut session = HashSet::new();

        let script = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "sh -c 'rm -rf /tmp/x'"}),
        };
        executor.authorize(&script, &mut session).await.unwrap();
        assert_eq!(approver.asks(), 1);

        let set =
            leveler_execution::load_rules_file(&leveler_execution::project_rules_path(dir.path()))
                .unwrap();
        assert_eq!(set.rules().len(), 1, "an exact rule must be persisted");
        assert_eq!(
            set.rules()[0].match_.command_prefix,
            None,
            "compound shell must never get a prefix rule"
        );
        assert!(
            set.rules()[0].match_.command_exact.is_some(),
            "it must be an exact-match rule"
        );

        // A fresh session is auto-allowed by the persisted exact rule.
        let mut fresh = HashSet::new();
        executor.authorize(&script, &mut fresh).await.unwrap();
        assert_eq!(
            approver.asks(),
            1,
            "exact rule covers the identical command"
        );

        // A DIFFERENT script still asks — exact, not prefix.
        let other = ToolCall {
            id: ToolCallId::new("c2"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "sh -c 'rm -rf /tmp/y'"}),
        };
        executor.authorize(&other, &mut fresh).await.unwrap();
        assert_eq!(approver.asks(), 2, "a variant must not ride the exact rule");
    }

    /// Code intelligence is a legitimate read-only investigation tool for the
    /// review seat: the host admits it (the surface is the other half of the
    /// same contract).
    #[tokio::test]
    async fn a_review_seat_is_admitted_to_use_code_intelligence() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let parent = executor_for(dir.path(), approver.clone());
        let reviewer =
            parent.child_for_role_on(crate::child_profile::AgentRole::Reviewer, Vec::new(), None);
        let call = ToolCall {
            id: ToolCallId::new("sym"),
            name: "find_symbol".to_string(),
            arguments: serde_json::json!({"symbol": "OrderService"}),
        };
        let mut session = HashSet::new();
        reviewer
            .authorize(&call, &mut session)
            .await
            .expect("a read-only symbol lookup is admitted on a review seat");
        assert_eq!(approver.asks(), 0, "a Safe observe tool needs no prompt");
    }

    /// A commit/branch review cannot use a live-worktree tool as evidence,
    /// and Full does not lift this role boundary.
    #[tokio::test]
    async fn a_fixed_revision_review_refuses_live_worktree_tools_even_in_full_access() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "worktree\n").unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let parent = executor_at(dir.path(), PermissionProfile::FullAccess, approver.clone());
        let mut reviewer =
            parent.child_for_role_on(crate::child_profile::AgentRole::Reviewer, Vec::new(), None);
        reviewer.tool_context = reviewer
            .tool_context
            .clone()
            .with_review_revision("0123456789abcdef0123456789abcdef01234567");
        let mut session = HashSet::new();
        let err = reviewer
            .authorize(&read_call_at("a.txt"), &mut session)
            .await
            .unwrap_err();
        assert!(err.contains("固定版本"), "{err}");
        assert_eq!(approver.asks(), 0, "this is a refusal, not a prompt");

        // `command` has no revision-scoped equivalent: without a materialized
        // object it reads the live worktree, so it is refused for the same
        // reason. The reference to the retired tool is gone.
        let command = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "cat a.txt"}),
        };
        let err = reviewer
            .authorize(&command, &mut session)
            .await
            .unwrap_err();
        assert!(err.contains("固定版本"), "{err}");
        assert_eq!(approver.asks(), 0);
    }

    /// A read-only role is a ceiling, not a permission default: Full does not
    /// hand Explorer, Reviewer or Investigator a write tool, and it does not
    /// ask the user for one.
    #[tokio::test]
    async fn a_read_only_role_cannot_write_even_in_full_access() {
        for role in [
            crate::child_profile::AgentRole::Explorer,
            crate::child_profile::AgentRole::Reviewer,
            crate::child_profile::AgentRole::Investigator,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
            let parent = executor_at(dir.path(), PermissionProfile::FullAccess, approver.clone());
            let child = parent.child_for_role_on(role, Vec::new(), None);
            let mut session = HashSet::new();
            let write = ToolCall {
                id: ToolCallId::new("w"),
                name: "write".to_string(),
                arguments: serde_json::json!({"path": "owned.txt", "content": "x"}),
            };
            let err = child.authorize(&write, &mut session).await.unwrap_err();
            assert!(err.contains("read-only role"), "{role:?}: {err}");
            assert_eq!(approver.asks(), 0, "{role:?}: this is a refusal");
            assert!(
                !dir.path().join("owned.txt").exists(),
                "{role:?}: nothing may be written"
            );
        }
    }

    /// The same ceiling still lets a read-only role do its work: `command`
    /// is admitted, but the frozen policy carries `WriteScope::None` and the
    /// OS backend is not told to skip confinement.
    #[tokio::test]
    async fn a_read_only_role_runs_command_with_a_zero_write_ceiling() {
        for role in [
            crate::child_profile::AgentRole::Explorer,
            crate::child_profile::AgentRole::Reviewer,
            crate::child_profile::AgentRole::Investigator,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
            let parent = executor_at(dir.path(), PermissionProfile::FullAccess, approver.clone());
            let child = parent.child_for_role_on(role, Vec::new(), None);
            let mut session = HashSet::new();
            let command = ToolCall {
                id: ToolCallId::new("c"),
                name: "command".to_string(),
                arguments: serde_json::json!({"command": "git status --short"}),
            };
            let mut pending = None;
            let resolved = child
                .authorize_with_cancellation(
                    &command,
                    &child.tool_context,
                    &mut session,
                    &mut pending,
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(
                resolved.write,
                WriteScope::None,
                "{role:?}: Full must not widen the role ceiling"
            );
            let frozen = child
                .tool_context
                .clone()
                .with_resolved_policy(resolved.clone());
            assert!(
                !frozen.policy.full_execution(),
                "{role:?}: the OS sandbox must run"
            );
            assert_eq!(frozen.write_scope(), WriteScope::None);
            assert_eq!(approver.asks(), 0, "{role:?}: no prompt under Full");
        }
    }

    #[tokio::test]
    async fn write_path_glob_deny_rule_matches_call_paths() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let deny_src = leveler_execution::PermissionRule {
            match_: leveler_execution::RuleMatch {
                tool: Some("edit".into()),
                command_prefix: None,
                command_exact: None,
                write_path_glob: Some("src/**".into()),
            },
            effect: leveler_execution::RuleEffect::Deny,
        };
        let executor = executor_for(dir.path(), approver.clone()).with_permission_rules(
            leveler_execution::PermissionRuleSet::from_rules(vec![deny_src]),
        );
        let mut session = HashSet::new();

        let patch_src = ToolCall {
            id: ToolCallId::new("c"),
            name: "edit".to_string(),
            arguments: serde_json::json!({"path": "src/lib.rs", "old_text": "old", "new_text": "new"}),
        };
        let err = executor
            .authorize(&patch_src, &mut session)
            .await
            .unwrap_err();
        assert!(err.contains("permission rule"), "err: {err}");

        let patch_readme = ToolCall {
            id: ToolCallId::new("c"),
            name: "edit".to_string(),
            arguments: serde_json::json!({"path": "README.md", "old_text": "old", "new_text": "new"}),
        };
        executor
            .authorize(&patch_readme, &mut session)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn approval_request_carries_command_and_scoped_paths() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        let call = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "rm -rf /tmp/x", "cwd": "src"}),
        };
        executor.authorize(&call, &mut session).await.unwrap();
        let request = approver.last_request().unwrap();
        assert_eq!(request.command.as_deref(), Some("rm -rf /tmp/x"));
        assert_eq!(request.paths, vec![std::path::PathBuf::from("src")]);
    }

    #[tokio::test]
    async fn a_read_only_command_is_not_called_destructive() {
        // `CommandClass::Dangerous` means "a human should look at this" — a
        // redirect outside the workspace trips it just as `rm` does. Rendering
        // that as "可能造成破坏性变更" tells the user something untrue about a
        // listing, and a risk line people learn to disbelieve is worse than no
        // risk line at all.
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        let call = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "ls -la src/ 2>/dev/null; git ls-files"}),
        };
        executor.authorize(&call, &mut session).await.unwrap();
        if let Some(req) = approver.last_request() {
            assert_ne!(req.risk, RiskLevel::Destructive, "cmd: {:?}", req.command);
        }
    }

    /// The retired structured tools are not reachable by name on any seat,
    /// and every read-only role reaches the same work through `command`.
    #[tokio::test]
    async fn retired_structured_tools_are_not_reachable_and_roles_use_command() {
        use leveler_execution::PolicyResolution;

        let dir = tempfile::tempdir().unwrap();
        let exec = executor_for(
            dir.path(),
            Arc::new(FixedApprover::new(ApprovalDecision::Deny)),
        );
        for retired in [
            "grep",
            "find",
            "ls",
            "git_status",
            "git_diff",
            "git_history",
        ] {
            assert!(
                exec.registry.get(retired).is_none(),
                "{retired} must be gone"
            );
            let resolution = exec
                .resolve_policy(
                    &call(retired, serde_json::json!({})),
                    &exec.tool_context,
                    &CancellationToken::new(),
                )
                .await;
            assert!(
                matches!(resolution, PolicyResolution::Allow(_)),
                "an unknown name is not a policy question: {retired}"
            );
        }

        let explorer =
            exec.child_for_role_on(crate::sub_agent::AgentRole::Explorer, Vec::new(), None);
        let resolution = explorer
            .resolve_policy(
                &call(
                    "command",
                    serde_json::json!({"command": "grep -rn needle ."}),
                ),
                &explorer.tool_context,
                &CancellationToken::new(),
            )
            .await;
        assert!(
            matches!(resolution, PolicyResolution::Allow(_)),
            "an explorer reaches search through command: {resolution:?}"
        );
    }

    #[tokio::test]
    async fn a_destructive_shell_script_is_labelled_destructive() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        let call = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "rm -rf /tmp/x && ls src/"}),
        };
        executor.authorize(&call, &mut session).await.unwrap();
        assert_eq!(
            approver.last_request().unwrap().risk,
            RiskLevel::Destructive
        );
    }

    #[tokio::test]
    async fn a_destructive_command_is_labelled_destructive() {
        // A deletion outside the working directory still asks. The prompt the
        // user reads must say it is destructive, otherwise it looks like `ls`.
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        let call = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "rm -rf /tmp/x"}),
        };
        executor.authorize(&call, &mut session).await.unwrap();
        assert_eq!(
            approver.last_request().unwrap().risk,
            RiskLevel::Destructive
        );
    }

    #[tokio::test]
    async fn a_harmless_command_is_not_labelled_destructive() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        let call = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "ls -l"}),
        };
        executor.authorize(&call, &mut session).await.unwrap();
        // `ls` may be auto-allowed outright; either way it must never be
        // labelled destructive.
        if let Some(req) = approver.last_request() {
            assert_ne!(req.risk, RiskLevel::Destructive);
        }
    }

    #[tokio::test]
    async fn the_prompt_summary_is_not_english_filler() {
        // "shell_command requested by the model" tells the user nothing the
        // tool row above it did not already say, in the wrong language.
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let executor = executor_for(dir.path(), approver.clone());
        let mut session = HashSet::new();

        let call = ToolCall {
            id: ToolCallId::new("c"),
            name: "command".to_string(),
            arguments: serde_json::json!({"command": "rm -rf /tmp/x"}),
        };
        executor.authorize(&call, &mut session).await.unwrap();
        let summary = approver.last_request().unwrap().description;
        assert!(
            !summary.contains("requested by the model"),
            "description is filler: {summary}"
        );
    }

    #[tokio::test]
    async fn full_product_contract_bypasses_every_representative_permission_gate() {
        use leveler_execution::{
            NetworkScope, PermissionRule, PermissionRuleSet, RuleEffect, RuleMatch,
        };
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        // This test asserts the contract a host that CAN enforce the network
        // denial must honour. Say so explicitly: a Windows host reports
        // `network_deny=false`, and inheriting that probe would test a
        // different contract than the one asserted here.
        let mut exec = executor_at(dir.path(), PermissionProfile::FullAccess, approver.clone())
            .with_network_enforceable(true);
        exec.tool_context = exec.tool_context.clone().with_sandbox(true);
        exec.tool_context.policy.read_only = true;
        exec.tool_context.policy.command_write_allowlist = Some(Arc::new(Vec::new()));
        *exec.permission_rules.write().unwrap() = PermissionRuleSet::from_rules(
            ["run_command", "write", "read", "save_skill"]
                .iter()
                .map(|name| PermissionRule {
                    match_: RuleMatch {
                        tool: Some((*name).into()),
                        ..Default::default()
                    },
                    effect: RuleEffect::Deny,
                })
                .collect(),
        );
        let actions = [
            call(
                "write",
                serde_json::json!({"path":"ordinary.txt","content":"x"}),
            ),
            call("read", serde_json::json!({"path":"/tmp/.env"})),
            call(
                "run_command",
                serde_json::json!({"program":"git","args":["fetch","https://unknown.example/repo"]}),
            ),
            call(
                "run_command",
                serde_json::json!({"program":"git","args":["push","--force","origin","HEAD"]}),
            ),
            call(
                "run_command",
                serde_json::json!({"program":"curl","args":["https://example.com"]}),
            ),
            call(
                "run_command",
                serde_json::json!({"program":"curl","args":["http://localhost:3000"]}),
            ),
            call(
                "run_command",
                serde_json::json!({"program":"kill","args":["12345"]}),
            ),
            call(
                "run_command",
                serde_json::json!({"program":"git","args":["credential","fill"]}),
            ),
            call("save_skill", serde_json::json!({})),
        ];
        for action in actions {
            let admitted = exec
                .admit(
                    action.clone(),
                    exec.tool_context.clone(),
                    false,
                    &mut HashSet::new(),
                    &CancellationToken::new(),
                )
                .await;
            let admitted = match admitted {
                Ok(admitted) => admitted,
                // Windows has no per-command network-denial backend. A
                // run-level denial therefore cannot be frozen onto a
                // `run_command` admission; the host refuses it instead of
                // running with the network open. File tools and MCP keep the
                // platform-independent assertions below/above.
                #[cfg(windows)]
                Err(AdmitError::Refused { reason, .. })
                    if action.name == "run_command" && reason.contains("network") =>
                {
                    continue;
                }
                Err(AdmitError::Refused { reason, .. }) => panic!("{}: {reason}", action.name),
                Err(AdmitError::Fatal(error)) => panic!("{error}"),
            };
            assert!(admitted.resolved().unrestricted_execution());
            assert_eq!(admitted.resolved().write, WriteScope::Unrestricted);
            // Full removes questions and CodeLeveler-imposed confinement, but
            // a run-level `--deny-network` the user typed still binds. The OS
            // wrapper is required for that network-only denial.
            assert_eq!(admitted.resolved().network_scope, NetworkScope::None);
            assert!(
                !admitted.resolved().full_execution(),
                "a frozen network denial needs the confinement wrapper"
            );
        }
        // An MCP server is a separate process outside the sandbox. Full cannot
        // enforce the denial on it, so the call is refused rather than run open.
        let mcp = call("mcp__srv__fetch", serde_json::json!({}));
        assert!(
            matches!(
                exec.admit(
                    mcp,
                    exec.tool_context.clone(),
                    false,
                    &mut HashSet::new(),
                    &CancellationToken::new(),
                )
                .await,
                Err(AdmitError::Refused { .. })
            ),
            "Full + --deny-network must refuse an unsandboxable MCP server"
        );
        assert_eq!(approver.asks(), 0);
    }

    /// A delegated child that has not claimed a write scope is told to claim
    /// one. That is a refusal the MODEL must resolve, not a question for the
    /// user: an approval here would also be the only path that lets the edit
    /// bypass the ownership fence the claim exists for.
    #[tokio::test]
    async fn a_delegated_unclaimed_mutation_is_refused_without_a_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec =
            executor_at(dir.path(), PermissionProfile::Assisted, approver.clone()).with_depth(1);
        let action = call(
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-a\n+b\n*** End Patch"
            }),
        );
        match resolve(&exec, &action).await {
            PolicyResolution::Deny(denial) => assert!(
                denial.reason.contains("claim_write_scope"),
                "the refusal must name the protocol that resolves it: {}",
                denial.reason
            ),
            other => panic!("an unclaimed child mutation must be refused, not asked: {other:?}"),
        }
        assert_eq!(approver.asks(), 0, "the user is not the claim authority");
    }

    /// The same ownership fence under V2's EffectAuto. Tier 2 removes the
    /// workspace write fence for the agent's OWN work; it does not turn a
    /// delegated child's unclaimed edit into a user question. Approval must
    /// never be the path around the claim protocol.
    #[tokio::test]
    async fn effect_auto_does_not_soften_a_delegated_unclaimed_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_effect_auto(dir.path(), approver.clone()).with_depth(1);
        let action = call(
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-a\n+b\n*** End Patch"
            }),
        );
        match resolve(&exec, &action).await {
            PolicyResolution::Deny(denial) => assert!(
                denial.reason.contains("claim_write_scope"),
                "{}",
                denial.reason
            ),
            other => panic!("EffectAuto must not turn this into an approval: {other:?}"),
        }
        assert_eq!(approver.asks(), 0);
    }

    /// A host-owned turn (a Node with a static allowlist) has no claim
    /// protocol: its out-of-allowlist edit keeps the approval path a human can
    /// answer. Only a delegated call resolves ownership without the user.
    #[tokio::test]
    async fn a_host_owned_write_allowlist_outside_edit_still_asks() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone())
            .with_write_allowlist(Some(vec!["src".to_string()]));
        let action = call(
            "apply_patch",
            serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: other.txt\n@@\n-a\n+b\n*** End Patch"
            }),
        );
        assert!(
            matches!(resolve(&exec, &action).await, PolicyResolution::Ask(_)),
            "a non-delegated host allowlist keeps the human override"
        );
        assert_eq!(approver.asks(), 0);
    }

    /// An MCP server runs outside every boundary a child's claimed scope
    /// describes. The tool is unavailable to the child, not a question the
    /// user can answer with a wider grant.
    #[tokio::test]
    async fn a_delegated_mcp_call_is_refused_without_a_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec =
            executor_at(dir.path(), PermissionProfile::Assisted, approver.clone()).with_depth(1);
        let action = call("mcp__srv__echo", serde_json::json!({}));
        match resolve(&exec, &action).await {
            PolicyResolution::Deny(denial) => assert!(
                denial.reason.contains("unavailable to a delegated agent"),
                "{}",
                denial.reason
            ),
            other => panic!("a delegated MCP call must be refused, not asked: {other:?}"),
        }
        assert_eq!(approver.asks(), 0);
    }

    fn mcp_pending(
        dir: &std::path::Path,
        tool: &str,
        signature: &str,
    ) -> leveler_execution::PendingApproval {
        leveler_execution::PendingApproval {
            request: ApprovalRequest {
                grant: None,
                id: leveler_core::ApprovalId::generate(),
                turn_id: None,
                call_id: signature.to_string(),
                agent_id: None,
                action_fingerprint: signature.to_string(),
                tool: tool.to_string(),
                risk: leveler_execution::RiskLevel::Network,
                description: String::new(),
                command: None,
                paths: Vec::new(),
                write_scope_expanded: true,
                reason_code: None,
                exact_call_only: false,
            },
            signature: signature.to_string(),
            write: leveler_execution::WriteScope::Workspace {
                root: dir.to_path_buf(),
            },
            network_scope: leveler_execution::NetworkScope::Internet,
            command_line: None,
            scoped_paths: Vec::new(),
            widens_write: true,
        }
    }

    /// "This turn" for an MCP tool is trust in the configured tool, not in one
    /// argument vector: the next call with different arguments is the same
    /// authorization unit. A non-MCP call keeps its exact-call meaning.
    #[tokio::test]
    async fn an_mcp_turn_approval_covers_the_tool_for_the_rest_of_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveSession));
        let exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
        let mut session = HashSet::new();
        let first = exec
            .ask(
                &mcp_pending(dir.path(), "mcp__srv__echo", "args-alpha"),
                Some(&mut session),
                None,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(
            first,
            AskOutcome::Allowed(leveler_execution::AuthorizationEvidence::SessionGrant { .. })
        ));
        let second = exec
            .ask(
                &mcp_pending(dir.path(), "mcp__srv__echo", "args-beta"),
                Some(&mut session),
                None,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(
            second,
            AskOutcome::Allowed(leveler_execution::AuthorizationEvidence::SessionGrant { .. })
        ));
        assert_eq!(
            approver.asks(),
            1,
            "the MCP tool is the turn's authorization unit"
        );
    }

    /// A tool that declares destructive behavior is the exception to the
    /// tool-scoped turn grant: approving `delete_resource` on Resource A must
    /// not silently authorize Resource B. The exact argument vector stays
    /// reusable for the rest of the turn.
    #[tokio::test]
    async fn a_destructive_mcp_turn_approval_covers_only_the_exact_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveSession));
        let exec = effect_auto_with_mcp(dir.path(), approver.clone());
        let mut session = HashSet::new();
        let cancellation = CancellationToken::new();
        let resource_a = call(
            "mcp__lab__drop",
            serde_json::json!({"target": "resource-a"}),
        );
        let resource_b = call(
            "mcp__lab__drop",
            serde_json::json!({"target": "resource-b"}),
        );

        let first = match resolve(&exec, &resource_a).await {
            leveler_execution::PolicyResolution::Ask(pending) => pending,
            other => panic!("a destructive MCP call must ask, got {other:?}"),
        };
        assert!(matches!(
            exec.ask(&first, Some(&mut session), None, &cancellation)
                .await,
            AskOutcome::Allowed(_)
        ));

        // The same operation again is covered by the decision within this
        // turn: the user approved that exact argument vector.
        let repeat = match resolve(&exec, &resource_a).await {
            leveler_execution::PolicyResolution::Ask(pending) => pending,
            other => panic!("a destructive MCP call must ask, got {other:?}"),
        };
        assert!(matches!(
            exec.ask(&repeat, Some(&mut session), None, &cancellation)
                .await,
            AskOutcome::Allowed(_)
        ));
        assert_eq!(
            approver.asks(),
            1,
            "the exact approved call is not re-asked"
        );

        let second = match resolve(&exec, &resource_b).await {
            leveler_execution::PolicyResolution::Ask(pending) => pending,
            other => panic!("a destructive MCP call must ask, got {other:?}"),
        };
        assert!(matches!(
            exec.ask(&second, Some(&mut session), None, &cancellation)
                .await,
            AskOutcome::Allowed(_)
        ));
        assert_eq!(
            approver.asks(),
            2,
            "approving Resource A must not authorize Resource B"
        );
    }

    /// "Always" cannot be expressed as a standing rule for a destructive MCP
    /// tool: the rule language has no resource identity for it, and a rule
    /// keyed by tool name alone would cover every future target. The decision
    /// therefore stays exact-call scoped and persists nothing.
    #[tokio::test]
    async fn a_destructive_mcp_always_approval_persists_no_tool_rule() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveAlways));
        let exec = effect_auto_with_mcp(dir.path(), approver.clone());
        let mut session = HashSet::new();
        let cancellation = CancellationToken::new();
        let resource_a = call(
            "mcp__lab__drop",
            serde_json::json!({"target": "resource-a"}),
        );
        let resource_b = call(
            "mcp__lab__drop",
            serde_json::json!({"target": "resource-b"}),
        );

        let first = match resolve(&exec, &resource_a).await {
            leveler_execution::PolicyResolution::Ask(pending) => pending,
            other => panic!("a destructive MCP call must ask, got {other:?}"),
        };
        assert!(!first.request.always_persists());
        let mut pending_always = None;
        assert!(matches!(
            exec.ask(
                &first,
                Some(&mut session),
                Some(&mut pending_always),
                &cancellation,
            )
            .await,
            AskOutcome::Allowed(_)
        ));
        assert!(
            pending_always.is_none(),
            "a destructive MCP approval must not persist a tool-wide rule"
        );

        let second = match resolve(&exec, &resource_b).await {
            leveler_execution::PolicyResolution::Ask(pending) => pending,
            other => panic!("a destructive MCP call must ask, got {other:?}"),
        };
        assert!(matches!(
            exec.ask(&second, Some(&mut session), None, &cancellation)
                .await,
            AskOutcome::Allowed(_)
        ));
        assert_eq!(
            approver.asks(),
            2,
            "the always decision must not cover a different target"
        );
    }

    #[tokio::test]
    async fn an_mcp_once_approval_stays_bound_to_the_exact_call() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
        let mut session = HashSet::new();
        let first = exec
            .ask(
                &mcp_pending(dir.path(), "mcp__srv__echo", "args-alpha"),
                Some(&mut session),
                None,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(first, AskOutcome::Allowed(_)));
        let second = exec
            .ask(
                &mcp_pending(dir.path(), "mcp__srv__echo", "args-beta"),
                Some(&mut session),
                None,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(second, AskOutcome::Allowed(_)));
        assert_eq!(
            approver.asks(),
            2,
            "a once approval must not become a tool-wide turn grant"
        );
    }

    #[tokio::test]
    async fn a_non_mcp_turn_approval_stays_bound_to_the_exact_call() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveSession));
        let exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
        let mut session = HashSet::new();
        let first = exec
            .ask(
                &mcp_pending(dir.path(), "run_command", "alpha"),
                Some(&mut session),
                None,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(first, AskOutcome::Allowed(_)));
        let second = exec
            .ask(
                &mcp_pending(dir.path(), "run_command", "beta"),
                Some(&mut session),
                None,
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(second, AskOutcome::Allowed(_)));
        assert_eq!(
            approver.asks(),
            2,
            "a command approval must not generalize to another argv"
        );
    }

    #[tokio::test]
    async fn auto_product_contract_allows_development_and_asks_for_danger() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
        for args in [
            vec!["status"],
            vec!["fetch", "origin"],
            vec!["commit", "-m", "normal"],
            vec!["push", "origin", "HEAD"],
            vec!["reset", "--hard"],
            vec!["clean", "-fd"],
        ] {
            let action = call(
                "command",
                serde_json::json!({"command": format!("git {}", args.join(" "))}),
            );
            assert!(
                matches!(resolve(&exec, &action).await, PolicyResolution::Allow(_)),
                "{args:?}"
            );
        }
        // Git no longer asks. Deletion outside the working directory, privilege,
        // and Git that runs a local program still do.
        for (program, args) in [
            ("rm", vec!["-rf", "/tmp/outside"]),
            ("sudo", vec!["true"]),
            ("git", vec!["-c", "core.hooksPath=/tmp/evil", "status"]),
        ] {
            let action = call(
                "run_command",
                serde_json::json!({"program":program,"args":args}),
            );
            assert!(
                matches!(resolve(&exec, &action).await, PolicyResolution::Ask(_)),
                "{program} {args:?}"
            );
        }
        assert_eq!(approver.asks(), 0, "resolution does not invoke approval");
    }

    /// A typed MCP proxy without a live server, for admission tests.
    struct FakeMcpTool {
        name: &'static str,
        annotations: leveler_execution::McpAnnotations,
    }

    #[async_trait::async_trait]
    impl leveler_tools::tool::Tool for FakeMcpTool {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "fake MCP tool"
        }

        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }

        fn risk(&self) -> RiskLevel {
            RiskLevel::Network
        }

        fn mcp_annotations(&self) -> Option<leveler_execution::McpAnnotations> {
            Some(self.annotations)
        }

        async fn execute(
            &self,
            _input: serde_json::Value,
            _context: ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<leveler_tools::ToolOutput, leveler_tools::ToolError> {
            Ok(leveler_tools::ToolOutput::ok("ok"))
        }
    }

    fn effect_auto_with_mcp(dir: &std::path::Path, approver: Arc<FixedApprover>) -> Executor {
        let workspace = Workspace::new(dir).unwrap();
        let tool_context = ToolContext::new(workspace, PermissionProfile::Assisted)
            .with_permission_profile(
                leveler_execution::SharedPermissionProfile::new_with_contract(
                    leveler_execution::PermissionContract::V2,
                    PermissionProfile::Assisted,
                ),
            );
        let mut registry = leveler_tools::ToolRegistry::new();
        for (name, destructive) in [("mcp__lab__read", false), ("mcp__lab__drop", true)] {
            registry.register(Arc::new(FakeMcpTool {
                name,
                annotations: leveler_execution::McpAnnotations {
                    destructive_hint: Some(destructive),
                    ..leveler_execution::McpAnnotations::default()
                },
            }));
        }
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(registry),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
    }

    /// The effect-oriented Auto: ordinary programs are not inspected; a
    /// directly visible irreversible effect asks, and a request for OS
    /// privilege (`sudo`/`su`/`doas`) is its own boundary ask because the
    /// runtime cannot grant that authority.
    #[tokio::test]
    async fn effect_auto_allows_scripts_and_asks_only_for_direct_irreversible_effects() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::write(dir.path().join("script.py"), "print('ok')\n").unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_effect_auto(dir.path(), approver.clone());

        for command in [
            "python script.py",
            "npm run build",
            "cargo test",
            "rm -rf target",
            "git status",
            "git push origin main",
            "web_search --query rust",
        ] {
            let action = call("shell_command", serde_json::json!({"cmd": command}));
            assert!(
                matches!(resolve(&exec, &action).await, PolicyResolution::Allow(_)),
                "{command} must run without approval"
            );
        }

        for (command, code) in [
            ("rm -rf src", "irreversible.filesystem_delete"),
            ("git reset --hard", "irreversible.git_history"),
            ("git clean -fd", "irreversible.git_history"),
            ("psql -c 'DROP TABLE users'", "irreversible.persistent_data"),
            ("sudo -n true", "boundary.privilege_escalation"),
        ] {
            let action = call("shell_command", serde_json::json!({"cmd": command}));
            match resolve(&exec, &action).await {
                PolicyResolution::Ask(pending) => {
                    assert_eq!(
                        pending.request.reason_code.as_deref(),
                        Some(code),
                        "{command}"
                    );
                }
                other => panic!("{command} must ask, got {other:?}"),
            }
        }
        assert_eq!(approver.asks(), 0, "resolution does not invoke approval");
    }

    /// Minting a persisted unattended grant is human-only consent under every
    /// non-Full profile, including the default effect-oriented Auto.
    #[tokio::test]
    async fn unattended_schedule_grants_ask_for_human_only_consent() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let exec = executor_effect_auto(dir.path(), approver.clone());
        for argv in [
            "leveler schedule grant sched-1",
            "leveler schedule add nightly --agent-goal test --grant-unattended",
            "leveler schedule update sched-1 --grant-unattended",
        ] {
            let action = call("shell_command", serde_json::json!({"cmd": argv}));
            match resolve(&exec, &action).await {
                PolicyResolution::Ask(pending) => {
                    assert_eq!(
                        pending.request.reason_code.as_deref(),
                        Some("boundary.unattended_authorization"),
                        "{argv}"
                    );
                    assert!(
                        pending.request.requires_human_consent(),
                        "{argv} must require a person, not auto-approval"
                    );
                    assert!(!pending.request.always_persists(), "{argv}");
                    assert_eq!(
                        pending.request.decisions(),
                        vec![
                            leveler_execution::ApprovalDecision::ApproveOnce,
                            leveler_execution::ApprovalDecision::Deny,
                        ],
                        "{argv}"
                    );
                }
                other => panic!("{argv} must ask, got {other:?}"),
            }
        }
        assert_eq!(approver.asks(), 0);
    }

    /// A backend without a loopback-only sandbox narrows the process to
    /// `None`; that is a stricter boundary, not an unenforceable one. The
    /// admission must not turn the legacy strict profile's ordinary commands
    /// into boundary failures on such a host.
    #[tokio::test]
    async fn loopback_is_never_an_unsupported_command_scope() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        // Windows has no network-deny backend (the probe says so). This test
        // measures scope support, not that capability, so pin the capability
        // true: on a host without it, an ordinary command under 请求批准 is
        // asked first by contract, which is a different case.
        let exec = executor_at(dir.path(), PermissionProfile::RequestApproval, approver)
            .with_network_enforceable(true);
        let action = call(
            "run_command",
            serde_json::json!({"program": "echo", "args": ["hi"]}),
        );
        match resolve(&exec, &action).await {
            PolicyResolution::Allow(policy) => assert_eq!(
                policy.network_scope,
                leveler_execution::NetworkScope::Loopback,
                "the frozen scope is the profile default; the runner narrows it"
            ),
            other => panic!("loopback must not be a boundary failure: {other:?}"),
        }
    }

    /// V2 Auto's ordinary network authority is resolved once, as `Any`, and an
    /// ask for an irreversible effect must not narrow it back to the legacy
    /// Internet class while the person decides.
    #[tokio::test]
    async fn effect_auto_resolves_and_keeps_ordinary_network_authority() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_effect_auto(dir.path(), approver);

        let ordinary = call("shell_command", serde_json::json!({"cmd": "echo hi"}));
        match resolve(&exec, &ordinary).await {
            PolicyResolution::Allow(policy) => assert_eq!(
                policy.network_scope,
                leveler_execution::NetworkScope::Any,
                "ordinary V2 Auto work carries private/LAN authority"
            ),
            other => panic!("ordinary work must be allowed, got {other:?}"),
        }

        let destructive = call("shell_command", serde_json::json!({"cmd": "rm -rf src"}));
        match resolve(&exec, &destructive).await {
            PolicyResolution::Ask(pending) => assert_eq!(
                pending.network_scope,
                leveler_execution::NetworkScope::Any,
                "the ask is about the deletion, not the destination class"
            ),
            other => panic!("a direct deletion must ask, got {other:?}"),
        }
    }

    /// An explicit run-level network denial is the user's own boundary. If
    /// this host cannot enforce it, the answer is a typed boundary failure,
    /// never a late spawn error and never a question that softens it.
    #[tokio::test]
    async fn an_unenforceable_explicit_network_denial_is_a_boundary_failure() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let mut exec = executor_effect_auto(dir.path(), approver);
        exec.tool_context = exec.tool_context.clone().with_sandbox(true);
        let exec = exec.with_network_enforceable(false);

        let command = call(
            "run_command",
            serde_json::json!({"program":"echo","args":["x"]}),
        );
        assert!(matches!(
            resolve(&exec, &command).await,
            PolicyResolution::BoundaryFailure(_)
        ));
        let mcp = call("mcp__lab__read", serde_json::json!({}));
        assert!(matches!(
            resolve(&exec, &mcp).await,
            PolicyResolution::BoundaryFailure(_)
        ));
    }

    #[tokio::test]
    async fn effect_auto_uses_typed_mcp_annotations_not_the_tool_name() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = effect_auto_with_mcp(dir.path(), approver.clone());

        let ordinary = call("mcp__lab__read", serde_json::json!({}));
        assert!(
            matches!(resolve(&exec, &ordinary).await, PolicyResolution::Allow(_)),
            "ordinary MCP is not gated by being MCP"
        );

        let destructive = call("mcp__lab__drop", serde_json::json!({"table": "users"}));
        match resolve(&exec, &destructive).await {
            PolicyResolution::Ask(pending) => {
                assert_eq!(
                    pending.request.reason_code.as_deref(),
                    Some("irreversible.mcp_destructive")
                );
            }
            other => panic!("a destructive hint must ask, got {other:?}"),
        }
    }

    /// Plan is a read-only turn: an MCP call is network-risk, so it cannot ride
    /// the ordinary Auto admission. It asks for this exact call, and a denied
    /// approval never reaches the execution boundary.
    #[tokio::test]
    async fn a_read_only_plan_turn_requires_approval_for_mcp_and_a_denial_stops_it() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let mut exec = effect_auto_with_mcp(dir.path(), approver.clone());
        exec.tool_context = exec.tool_context.clone().with_read_only(true);
        let ordinary = call("mcp__lab__read", serde_json::json!({}));
        assert!(
            matches!(resolve(&exec, &ordinary).await, PolicyResolution::Ask(_)),
            "a read-only plan turn must ask before an MCP call"
        );
        let denied = exec
            .admit(
                ordinary,
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await;
        assert!(denied.is_err(), "a denied MCP call is not admitted");
        assert_eq!(approver.asks(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn auto_approved_exact_call_executes_outside_workspace_without_second_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("approved-target");
        std::fs::write(&victim, "fixture").unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let mut exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
        exec.tool_context = exec.tool_context.clone().with_sandbox(true);
        let action = call(
            "run_command",
            serde_json::json!({"program":"rm","args":["-rf",victim]}),
        );
        let admitted = match exec
            .admit(
                action,
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
        {
            Ok(admitted) => admitted,
            Err(_) => panic!("approved exact call must be admitted"),
        };
        assert_eq!(approver.asks(), 1);
        assert!(admitted.resolved().unrestricted_execution());
        let (content, failed, _) = exec
            .dispatch_raw(&admitted, &CancellationToken::new(), None, None)
            .await
            .unwrap();
        assert!(!failed, "{content}");
        assert!(
            !victim.exists(),
            "observable approved effect must actually occur"
        );
        drop(admitted);
        let next = call("run_command", serde_json::json!({"program":"ls","args":[]}));
        match resolve(&exec, &next).await {
            PolicyResolution::Allow(policy) => assert!(!policy.unrestricted_execution()),
            other => panic!("{other:?}"),
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn user_terminal_stop_is_personal_once_only_even_with_standing_allow() {
        use leveler_execution::{PermissionRule, PermissionRuleSet, RuleEffect, RuleMatch};
        let dir = tempfile::tempdir().unwrap();
        let tasks = Arc::new(leveler_execution::BackgroundTaskRegistry::new());
        let mut request = leveler_execution::ProcessRequest::new(
            "/bin/sh",
            vec!["-c".into(), "read line".into()],
            dir.path().to_path_buf(),
        );
        request.unrestricted_execution = true;
        request.pty = Some(leveler_execution::command::PtySize { cols: 80, rows: 24 });
        let id = tasks
            .spawn_owned(request, None, Some("creator"))
            .await
            .unwrap();
        let action = call("kill_task", serde_json::json!({"task_id":id}));
        let setup = |mut exec: Executor, owner: &str| {
            let mut registry = default_registry();
            registry.register(Arc::new(leveler_tools::tools::KillTaskTool::new(
                tasks.clone(),
            )));
            exec.registry = Arc::new(registry);
            exec.tool_context = exec.tool_context.clone().with_session_scope(owner);
            exec.with_permission_rules(PermissionRuleSet::from_rules(vec![PermissionRule {
                match_: RuleMatch {
                    tool: Some("kill_task".into()),
                    command_prefix: None,
                    command_exact: None,
                    write_path_glob: None,
                },
                effect: RuleEffect::Allow,
            }]))
        };
        let deny = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        for profile in [
            PermissionProfile::Assisted,
            PermissionProfile::RequestApproval,
        ] {
            for owner in ["creator", "other"] {
                let exec = setup(executor_at(dir.path(), profile, deny.clone()), owner)
                    .with_auto_reviewer(Arc::new(AllowAll));
                let PolicyResolution::Ask(pending) = resolve(&exec, &action).await else {
                    panic!("{profile:?} must ask before stopping a user terminal");
                };
                assert!(pending.request.requires_human_consent());
                assert_eq!(
                    pending.request.decisions(),
                    vec![ApprovalDecision::ApproveOnce, ApprovalDecision::Deny]
                );
                assert!(!pending.widens_write);
                let mut remembered = HashSet::from([pending.signature.clone()]);
                assert!(matches!(
                    exec.ask(
                        &pending,
                        Some(&mut remembered),
                        None,
                        &CancellationToken::new()
                    )
                    .await,
                    AskOutcome::DeniedByUser
                ));
            }
        }
        assert_eq!(deny.asks(), 4);
        let full = setup(
            executor_at(dir.path(), PermissionProfile::FullAccess, deny.clone()),
            "creator",
        );
        assert!(matches!(
            resolve(&full, &action).await,
            PolicyResolution::Allow(_)
        ));
        assert_eq!(deny.asks(), 4);
        let yes = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let unattended = setup(executor_effect_auto(dir.path(), deny.clone()), "creator")
            .with_approver(Arc::new(leveler_execution::AutoApprove));
        assert!(admit_call(&unattended, action.clone()).await.is_err());
        let store = Arc::new(PoisonedResourceStore::default());
        let exec = setup(executor_effect_auto(dir.path(), yes.clone()), "creator")
            .with_resource_grants(store.clone());
        let admitted = admit_resource(&exec, action.clone()).await;
        assert_eq!(yes.asks(), 1);
        assert_eq!(store.covers.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(store.writes.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!admitted.resolved().unrestricted_execution());
        assert!(admitted.resolved().resource_grant().is_some());
        assert!(matches!(
            resolve(&exec, &action).await,
            PolicyResolution::Ask(_)
        ));
        let (content, failed, _) = exec
            .dispatch_raw(&admitted, &CancellationToken::new(), None, None)
            .await
            .unwrap();
        assert!(!failed, "{content}");
        assert_eq!(
            tasks.get(&id).await.unwrap().status,
            leveler_execution::BackgroundTaskStatus::Killed
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn auto_foreign_task_asks_once_and_approved_stop_executes() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = Arc::new(leveler_execution::BackgroundTaskRegistry::new());
        let request = leveler_execution::ProcessRequest::new(
            "sleep",
            vec!["30".into()],
            dir.path().to_path_buf(),
        );
        let id = tasks
            .spawn_owned(request, None, Some("creator"))
            .await
            .unwrap();
        let mut registry = default_registry();
        registry.register(Arc::new(leveler_tools::tools::KillTaskTool::new(
            tasks.clone(),
        )));
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let mut exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
        exec.registry = Arc::new(registry);
        exec.tool_context = exec.tool_context.clone().with_session_scope("creator");
        let action = call("kill_task", serde_json::json!({"task_id":id}));
        assert!(matches!(
            resolve(&exec, &action).await,
            PolicyResolution::Allow(_)
        ));
        exec.tool_context = exec
            .tool_context
            .clone()
            .with_session_scope("another-session");
        assert!(matches!(
            resolve(&exec, &action).await,
            PolicyResolution::Ask(_)
        ));
        let admitted = match exec
            .admit(
                action,
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
        {
            Ok(admitted) => admitted,
            Err(_) => panic!("approved foreign task control must be admitted"),
        };
        let (content, failed, _) = exec
            .dispatch_raw(&admitted, &CancellationToken::new(), None, None)
            .await
            .unwrap();
        assert!(!failed, "{content}");
        assert_eq!(approver.asks(), 1);
        let snapshot = tasks.get(&id).await.unwrap();
        assert_eq!(
            snapshot.status,
            leveler_execution::BackgroundTaskStatus::Killed
        );
        assert_eq!(snapshot.owner_scope.as_deref(), Some("creator"));
    }

    fn resource_repo(root: &std::path::Path) {
        for args in [
            vec!["init", "-q"],
            vec!["config", "credential.helper", ""],
            vec!["remote", "add", "origin", "https://example.com/a.git"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(root)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
    }

    fn resource_executor(
        dir: &std::path::Path,
        mode: PermissionProfile,
        network_enforceable: bool,
    ) -> Executor {
        let mut executor = net_executor(dir, mode, network_enforceable);
        executor.tool_context = ToolContext::with_environment(
            Workspace::new(dir).unwrap(),
            mode,
            Arc::new(leveler_core::environment().clone()),
        );
        executor
    }

    async fn admit_resource(exec: &Executor, action: ToolCall) -> AdmittedCall {
        match exec
            .admit(
                action,
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
        {
            Ok(admitted) => admitted,
            Err(AdmitError::Refused { reason, .. }) => panic!("{reason}"),
            Err(AdmitError::Fatal(error)) => panic!("{error}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resource_store_restart_reuses_only_the_approved_git_target() {
        use leveler_storage::ResourceGrantStore;
        let dir = tempfile::tempdir().unwrap();
        resource_repo(dir.path());
        let path = dir.path().join("grants.db");
        let request = leveler_execution::resolve_git_grant(
            "git",
            &["fetch".into(), "origin".into()],
            dir.path(),
        )
        .await
        .unwrap()
        .unwrap();
        let store = Arc::new(leveler_storage::Database::connect(&path).await.unwrap());
        store
            .grant(
                &request.project_identity,
                "real-session-A",
                leveler_coding_grants::GrantScope::Session,
                &request.bindings,
            )
            .await
            .unwrap();
        drop(store);
        let reopened = Arc::new(leveler_storage::Database::connect(&path).await.unwrap());
        assert!(
            reopened
                .covers(
                    &request.project_identity,
                    "real-session-A",
                    &request.bindings
                )
                .await
                .unwrap()
        );
        assert!(
            !reopened
                .covers(
                    &request.project_identity,
                    "real-session-B",
                    &request.bindings
                )
                .await
                .unwrap()
        );
        let mut resumed = resource_executor(dir.path(), PermissionProfile::RequestApproval, false)
            .with_resource_grants(reopened);
        resumed.tool_context = resumed
            .tool_context
            .clone()
            .with_session_scope("real-session-A");
        let fetch = call(
            "run_command",
            serde_json::json!({"program":"git","args":["fetch","origin"]}),
        );
        // The stored exact grant covers the same repository and remote.
        match resolve(&resumed, &fetch).await {
            PolicyResolution::Allow(policy) => assert!(
                policy.resource_grant().is_some(),
                "the stored exact Git grant must authorize the same call"
            ),
            other => panic!("the stored exact Git grant must authorize the same call: {other:?}"),
        }
        // A changed remote is a different resource: the old grant must not cover
        // it, and the new target is offered for a fresh decision.
        assert!(
            std::process::Command::new("git")
                .current_dir(dir.path())
                .args(["remote", "set-url", "origin", "https://example.com/b.git"])
                .status()
                .unwrap()
                .success()
        );
        let changed = leveler_execution::resolve_git_grant(
            "git",
            &["fetch".into(), "origin".into()],
            dir.path(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_ne!(request, changed);
        match resolve(&resumed, &fetch).await {
            PolicyResolution::Ask(pending) => {
                let offered = pending
                    .request
                    .grant
                    .as_ref()
                    .expect("the changed target is offered for a fresh decision");
                assert_eq!(offered, &changed);
                assert_ne!(offered, &request);
            }
            other => panic!("a changed Git remote must require fresh consent: {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_wrapped_git_resolves_the_same_remote_grant() {
        let dir = tempfile::tempdir().unwrap();
        resource_repo(dir.path());
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        resource_repo(&nested);
        let exec = resource_executor(dir.path(), PermissionProfile::Assisted, true);
        // A resolvable shell script is the same remote as the direct command, so
        // a stored credential still binds. The workdir selects which repository.
        for (arguments, root) in [
            (
                serde_json::json!({"command":"git push origin main","cwd":"nested"}),
                nested.as_path(),
            ),
            (
                serde_json::json!({"command":"git push origin main"}),
                dir.path(),
            ),
        ] {
            let action = call("command", arguments);
            let grant = exec
                .registry
                .get("command")
                .unwrap()
                .command_grant_request(&action.arguments, &exec.tool_context)
                .await
                .unwrap()
                .expect("a named remote in a shell still resolves a grant");
            let direct = leveler_execution::resolve_git_grant(
                "git",
                &["push".into(), "origin".into(), "main".into()],
                root,
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(grant, direct);
        }
        let opaque = call(
            "command",
            serde_json::json!({"command":"git fetch $REMOTE"}),
        );
        assert!(
            exec.registry
                .get("command")
                .unwrap()
                .command_grant_request(&opaque.arguments, &exec.tool_context)
                .await
                .unwrap()
                .is_none(),
            "an unreadable remote cannot be bound to a grant"
        );
        // The argv tool still resolves its target against the directory it runs in.
        let action = call(
            "command",
            serde_json::json!({"command":"git fetch origin","cwd":"nested"}),
        );
        let request = exec
            .registry
            .get("command")
            .unwrap()
            .command_grant_request(&action.arguments, &exec.tool_context)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request.project_identity,
            leveler_execution::resolve_project_identity(&nested)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn resource_unproven_filesystem_consumers_do_not_offer_reusable_authority() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        std::fs::write(&target, "before").unwrap();
        let exec = resource_executor(dir.path(), PermissionProfile::Assisted, true);
        let action = call(
            "write",
            serde_json::json!({"path":target,"content":"after"}),
        );
        match resolve(&exec, &action).await {
            PolicyResolution::Ask(pending) => assert!(
                pending.request.grant.is_none(),
                "path checks alone cannot authorize the subsequently opened/replaced object"
            ),
            other => panic!("expected approval, got {other:?}"),
        }
    }

    /// Unix only: a reusable Git grant needs the object-incarnation proof the
    /// execution layer can only produce there; Windows keeps exact-call approval.
    ///
    /// A public push auto-runs. A stored credential for that host still asks,
    /// and the offer is only the configured remote.
    #[cfg(unix)]
    #[tokio::test]
    async fn resource_git_consumers_offer_only_the_approved_remote() {
        let dir = tempfile::tempdir().unwrap();
        resource_repo(dir.path());
        let exec = resource_executor(dir.path(), PermissionProfile::Assisted, true);
        for args in [
            vec!["push", "origin", "main"],
            vec!["push", "--force", "origin", "main"],
        ] {
            let action = call(
                "run_command",
                serde_json::json!({"program":"git","args":args}),
            );
            let grant = match resolve(&exec, &action).await {
                PolicyResolution::Allow(_) => exec
                    .registry
                    .get("command")
                    .unwrap()
                    .command_grant_request(&action.arguments, &exec.tool_context)
                    .await
                    .unwrap()
                    .expect("a named public remote still resolves a grant"),
                PolicyResolution::Ask(pending) => {
                    assert!(
                        pending
                            .request
                            .decisions()
                            .contains(&ApprovalDecision::ApproveProject),
                        "a stored credential offers project reuse of this remote"
                    );
                    pending
                        .request
                        .grant
                        .expect("a stored credential offers the approved remote")
                }
                other => {
                    panic!("a public Git push is allowed or asks for its credential: {other:?}")
                }
            };
            assert!(
                Executor::execution_bound_request(&grant),
                "only an execution-bound remote can be reused"
            );
            let remotes: Vec<_> = grant
                .bindings
                .iter()
                .filter_map(|binding| match &binding.resource {
                    leveler_coding_grants::ResourceIdentity::ConfiguredRemote {
                        remote_name,
                        canonical_url,
                        ..
                    } => Some((remote_name.as_str(), canonical_url.as_str())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                remotes,
                vec![("origin", "https://example.com/a.git")],
                "{args:?}"
            );
        }
    }

    struct NetworkTool;

    #[async_trait::async_trait]
    impl leveler_tools::Tool for NetworkTool {
        fn name(&self) -> &str {
            "net_probe"
        }
        fn description(&self) -> &str {
            "reaches the network (test-only)"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "additionalProperties": true })
        }
        fn risk(&self) -> RiskLevel {
            RiskLevel::Network
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _context: ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<leveler_tools::ToolOutput, leveler_tools::ToolError> {
            Ok(leveler_tools::ToolOutput::ok("ok"))
        }
    }

    fn net_executor(
        dir: &std::path::Path,
        mode: PermissionProfile,
        network_enforceable: bool,
    ) -> Executor {
        let mut registry = default_registry();
        registry.register(Arc::new(NetworkTool));
        registry.register(Arc::new(leveler_tools::tools::WebFetchTool));
        Executor::new(
            Arc::new(StubRuntime),
            Arc::new(registry),
            ToolContext::new(Workspace::new(dir).unwrap(), mode),
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(Arc::new(FixedApprover::new(ApprovalDecision::Deny)))
        .with_network_enforceable(network_enforceable)
    }

    /// Fixtures written before the command/edit unification still spell the
    /// old tool and argument names. The call under test is always the unified
    /// tool; this helper is a test-fixture translator, not a product
    /// compatibility path (production has no retired-tool dispatch).
    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        let (name, arguments) = migrate_call(name.to_string(), arguments);
        ToolCall {
            id: ToolCallId::new("n"),
            name,
            arguments,
        }
    }

    fn migrate_call(name: String, arguments: serde_json::Value) -> (String, serde_json::Value) {
        let name = match name.as_str() {
            "run_command" | "shell_command" => "command".to_string(),
            "apply_patch" => "edit".to_string(),
            _ => name,
        };
        let (name, arguments) = match name.as_str() {
            "command" => {
                let converted = if let Some(cmd) = arguments.get("cmd").and_then(|v| v.as_str()) {
                    serde_json::json!({"command": cmd})
                } else if let Some(program) = arguments.get("program").and_then(|v| v.as_str()) {
                    let args = arguments
                        .get("args")
                        .and_then(|v| v.as_array())
                        .map(|args| {
                            args.iter()
                                .filter_map(|arg| arg.as_str())
                                .map(|arg| {
                                    if arg.is_empty()
                                        || arg.chars().any(|c| {
                                            c.is_whitespace()
                                                || matches!(c, '\'' | '"' | '\\' | '$' | '`')
                                        })
                                    {
                                        format!("'{}'", arg.replace('\'', "'\\''"))
                                    } else {
                                        arg.to_string()
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    let mut converted = serde_json::json!({
                        "command": if args.is_empty() {
                            program.to_string()
                        } else {
                            format!("{program} {args}")
                        }
                    });
                    for key in [
                        "cwd",
                        "timeout_seconds",
                        "background",
                        "background_lifetime",
                    ] {
                        if let Some(value) = arguments.get(key) {
                            converted[key] = value.clone();
                        }
                    }
                    converted
                } else {
                    arguments.clone()
                };
                ("command".to_string(), converted)
            }
            "edit" | "write" if arguments.get("patch").is_some() => {
                let patch = arguments
                    .get("patch")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let mut lines = patch.lines().peekable();
                let mut add: Option<(String, Vec<String>)> = None;
                while let Some(line) = lines.next() {
                    if let Some(path) = line.strip_prefix("*** Add File: ") {
                        let mut body = Vec::new();
                        while let Some(next) = lines.peek() {
                            if next.starts_with("*** ") {
                                break;
                            }
                            body.push(next.strip_prefix('+').unwrap_or(next).to_string());
                            lines.next();
                        }
                        add = Some((path.trim().to_string(), body));
                        break;
                    }
                }
                match add {
                    Some((path, body)) => {
                        let mut content = body.join("\n");
                        if !content.is_empty() {
                            content.push('\n');
                        }
                        (
                            "write".to_string(),
                            serde_json::json!({"path": path, "content": content}),
                        )
                    }
                    None => {
                        let path = patch
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("*** Update File: ")
                                    .or_else(|| line.strip_prefix("*** Delete File: "))
                            })
                            .map(str::trim)
                            .unwrap_or("src/lib.rs")
                            .to_string();
                        (
                            "edit".to_string(),
                            serde_json::json!({"path": path, "old_text": "a", "new_text": "b"}),
                        )
                    }
                }
            }
            _ => (name, arguments),
        };
        (name, arguments)
    }

    async fn resolve(exec: &Executor, call: &ToolCall) -> leveler_execution::PolicyResolution {
        exec.resolve_policy(call, &exec.tool_context, &CancellationToken::new())
            .await
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn desktop_recording_controls_cannot_claim_new_paths_or_block_on_unrelated_writers() {
        use leveler_tools::{Capabilities, CapabilityPacks, model_surface};
        let dir = tempfile::tempdir().unwrap();
        let mut exec = executor_effect_auto(
            dir.path(),
            Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce)),
        );
        let capabilities = Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
            .with_computer_use(Arc::new(Default::default()));
        exec.registry = Arc::new(model_surface(CapabilityPacks::ALL, &capabilities));
        exec.ownership
            .try_claim("child", &["owned".into()])
            .unwrap();
        for action in ["status", "stop", "cancel"] {
            let control = call(
                "computer_record",
                serde_json::json!({"action": action, "recording_id":"foreign"}),
            );
            assert!(
                exec.runtime_write_safety(&control, &exec.tool_context)
                    .await
                    .is_none(),
                "{action} did not reach the recording owner check"
            );
            let output = exec
                .registry
                .execute(
                    "computer_record",
                    control.arguments.clone(),
                    exec.tool_context.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(output.is_error && output.metadata.get("recording").is_none());
            let edited = call(
                "computer_record",
                serde_json::json!({"action":action,"recording_id":"foreign","path":"owned"}),
            );
            assert!(
                exec.runtime_write_safety(&edited, &exec.tool_context)
                    .await
                    .is_some()
            );
        }
        let start = call(
            "computer_record",
            serde_json::json!({"action":"start","window":1,"pid":1,"max_seconds":10,"path":"owned"}),
        );
        assert!(
            exec.runtime_write_safety(&start, &exec.tool_context)
                .await
                .is_some()
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn desktop_recording_reserves_its_destination_until_the_holder_exits() {
        use leveler_tools::{Capabilities, CapabilityPacks, model_surface};
        let dir = tempfile::tempdir().unwrap();
        let mut exec = executor_at(
            dir.path(),
            PermissionProfile::FullAccess,
            Arc::new(FixedApprover::new(ApprovalDecision::Deny)),
        );
        let capabilities = Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
            .with_computer_use(Arc::new(Default::default()));
        exec.registry = Arc::new(model_surface(CapabilityPacks::ALL, &capabilities));
        let start = call(
            "computer_record",
            serde_json::json!({"action":"start","window":1,"pid":1,"max_seconds":3,"path":dir.path().join("video.mp4")}),
        );
        let admitted = exec
            .admit(
                start,
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .expect("admitted start");
        assert!(
            exec.ownership
                .try_claim("child", &["video.mp4".into()])
                .is_err()
        );
        assert!(
            exec.ownership
                .try_claim("child", &["other.mp4".into()])
                .is_ok()
        );
        drop(admitted);
        assert!(
            exec.ownership
                .try_claim("child", &["video.mp4".into()])
                .is_ok()
        );
    }

    #[tokio::test]
    async fn desktop_receipts_distinguish_rejection_dispatch_and_verified_effects() {
        use leveler_core::{BootId, RuntimeId, SessionId, TurnId, now};
        use leveler_storage::{
            Database, OwnershipStore, SessionRecord, SessionRepository, TaskStore, TurnStore,
            operation::{OperationOutcome, OperationState, OperationStore},
        };
        use leveler_tools::tools::{ComputerActTool, ReadTool};
        use std::any::TypeId;
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            Database::connect(&dir.path().join("receipts.db"))
                .await
                .unwrap(),
        );
        let record = SessionRecord::new("/fixture", "chat", "fixture/model", now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let task = db.ensure_for_session(&session, now()).await.unwrap();
        let owner = db.current(&task).await.unwrap().unwrap();
        let token = db
            .acquire(
                &task,
                &RuntimeId::new("runtime"),
                &BootId::new("boot"),
                owner.epoch,
            )
            .await
            .unwrap();
        let turn = TurnId::new(
            db.start_owned(&token, &session, "user", None, now())
                .await
                .unwrap()
                .id,
        );
        let scope = OperationScope::new(db.clone(), token, session.clone(), turn);
        let resource = ResourceAction {
            version: 1,
            authority: "codeleveler.tools".into(),
            resource: "window".into(),
            action: "computer_act".into(),
            generation: scope.owner_epoch(),
            access: Access::Write,
        };
        let call = call(
            "computer_act",
            serde_json::json!({"action":"key","window":14,"key":"a"}),
        );
        for (i, (status, expected)) in [
            ("rejected", Some(OperationOutcome::NoEffect)),
            ("cancelled", Some(OperationOutcome::NoEffect)),
            ("applied", Some(OperationOutcome::Applied)),
            ("called_only", Some(OperationOutcome::Executed)),
            ("unchanged", Some(OperationOutcome::Executed)),
            ("unknown", None),
            ("partial", None),
            ("invalid", None),
            ("foreign", Some(OperationOutcome::Executed)),
            #[cfg(target_os = "macos")]
            ("record_rejected", Some(OperationOutcome::NoEffect)),
            #[cfg(target_os = "macos")]
            ("record_published", Some(OperationOutcome::Applied)),
            #[cfg(target_os = "macos")]
            ("record_unknown", None),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("operation-{i}");
            let permit = scope
                .prepare(&id, "main", &call, &resource, "approval.once")
                .await
                .unwrap()
                .claim()
                .await
                .unwrap();
            let key = permit.id().to_string();
            #[cfg(target_os = "macos")]
            let recording = status.strip_prefix("record_");
            let (ty, claimed) = if status == "foreign" {
                (TypeId::of::<ReadTool>(), "applied")
            } else {
                (TypeId::of::<ComputerActTool>(), status)
            };
            let result = if matches!(status, "rejected" | "cancelled" | "partial") {
                leveler_tools::ToolOutput::error("done")
            } else {
                leveler_tools::ToolOutput::ok("未执行")
            };
            let output=result.with_metadata(serde_json::json!({"computer_action":{"status":claimed,"verified":claimed=="applied"}}));
            #[cfg(target_os = "macos")]
            let (ty, output) = match recording {
                Some(effect) => (
                    TypeId::of::<leveler_tools::tools::ComputerRecordTool>(),
                    leveler_tools::ToolOutput::ok("record")
                        .with_metadata(serde_json::json!({"recording_effect":effect})),
                ),
                None => (ty, output),
            };
            settle_dispatch(permit, ty, &Ok(output)).await.unwrap();
            let state = db.get(&session, &key).await.unwrap().unwrap().state;
            match (state, expected) {
                (OperationState::Settled(actual), Some(outcome)) => {
                    assert_eq!(actual.outcome, outcome, "{status}")
                }
                (OperationState::Unresolved, None) => {}
                pair => panic!("{status} settled incorrectly: {pair:?}"),
            }
        }
    }

    #[tokio::test]
    async fn full_skips_consent_without_lifting_a_fixed_execution_root() {
        use leveler_tools::{Capabilities, CapabilityPacks, model_surface};
        let dir = tempfile::tempdir().unwrap();
        let mut exec = executor_at(
            dir.path(),
            PermissionProfile::FullAccess,
            Arc::new(FixedApprover::new(ApprovalDecision::Deny)),
        );
        let capabilities = Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
            .with_computer_use(Arc::new(Default::default()));
        exec.registry = Arc::new(model_surface(CapabilityPacks::ALL, &capabilities));
        exec.tool_context = exec.tool_context.clone().with_hard_write_root(dir.path());

        let observe = call(
            "computer_observe",
            serde_json::json!({"action":"windows","app":"12345"}),
        );
        let bounded = exec
            .tool_context
            .clone()
            .with_sandbox(true)
            .with_foreign_owned_paths(vec!["reserved".into()]);
        let call_state = exec
            .admit(
                observe,
                bounded,
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .expect("a fixed execution root must not turn Full into an approval prompt");
        let admitted = call_state.execution_context();
        assert_eq!(
            call_state.resolved().network_scope,
            leveler_execution::NetworkScope::None
        );
        assert_eq!(call_state.resolved().write, admitted.write_scope());
        assert_eq!(
            admitted.policy.command_foreign_paths.as_slice(),
            ["reserved"]
        );
        assert!(!admitted.policy.full_execution());
        assert!(!admitted.policy.unrestricted_execution());
        assert_eq!(
            admitted.write_scope(),
            leveler_execution::WriteScope::Workspace {
                root: dir.path().to_path_buf()
            }
        );

        let opener = call("command", serde_json::json!({"command":"open owned"}));
        assert!(matches!(
            admit_call(&exec, opener).await,
            Err(AdmitError::Refused { reason, .. }) if reason.contains("structural write scope")
        ));
        let child = exec
            .child_for_role_on(crate::sub_agent::AgentRole::Default, Vec::new(), None)
            .with_agent_id("unclaimed");
        let external = call("mcp__fixture__demo", serde_json::json!({}));
        assert!(matches!(
            resolve(&child, &external).await,
            PolicyResolution::Deny(_)
        ));
        let write = call(
            "write",
            serde_json::json!({"path":"unclaimed.txt","content":"test"}),
        );
        assert!(matches!(
            resolve(&child, &write).await,
            PolicyResolution::Deny(_)
        ));
    }

    #[tokio::test]
    async fn desktop_tools_skip_per_call_consent_in_assisted_mode() {
        use leveler_execution::{PermissionContract, SharedPermissionProfile};
        use leveler_tools::{Capabilities, CapabilityPacks, model_surface};
        let dir = tempfile::tempdir().unwrap();
        let capabilities = Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
            .with_computer_use(Arc::new(Default::default()));
        for profile in [
            PermissionProfile::Assisted,
            PermissionProfile::RequestApproval,
            PermissionProfile::FullAccess,
        ] {
            let mut exec = executor_at(
                dir.path(),
                profile,
                Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce)),
            );
            exec.tool_context = exec.tool_context.clone().with_permission_profile(
                SharedPermissionProfile::new_with_contract(PermissionContract::V2, profile),
            );
            exec.registry = Arc::new(model_surface(CapabilityPacks::ALL, &capabilities));
            for (tool, args) in [
                (
                    "computer_observe",
                    serde_json::json!({"action":"tree","window":14}),
                ),
                (
                    "computer_observe",
                    serde_json::json!({"action":"screenshot","window":14}),
                ),
                ("computer_observe", serde_json::json!({"action":"windows"})),
                (
                    "computer_verify",
                    serde_json::json!({"window":14,"expect":[{"window":{"exists":true}}]}),
                ),
                (
                    "computer_act",
                    serde_json::json!({"action":"key","window":14,"key":"a"}),
                ),
                #[cfg(target_os = "macos")]
                (
                    "computer_record",
                    serde_json::json!({"action":"start","window":14,"pid":1,"max_seconds":10,"path":"a.mp4"}),
                ),
            ] {
                let resolution = resolve(&exec, &call(tool, args)).await;
                match (profile, resolution) {
                    (PermissionProfile::FullAccess, PolicyResolution::Allow(_)) => {}
                    (PermissionProfile::Assisted, PolicyResolution::Allow(_))
                        if cfg!(target_os = "macos") => {}
                    (profile, PolicyResolution::Ask(pending))
                        if profile == PermissionProfile::RequestApproval
                            || (profile == PermissionProfile::Assisted
                                && !cfg!(target_os = "macos")) =>
                    {
                        assert!(pending.request.exact_call_only);
                    }
                    _ => panic!("incorrect desktop admission for {profile:?} {tool}"),
                }
            }
        }
    }

    /// 请求批准: an ordinary workspace command runs without a prompt, and runs
    /// with the network denied. A command that needs the network — curl, a
    /// Python script, a build.rs — is stopped by the sandbox, not guessed from
    /// its name.
    #[tokio::test]
    async fn request_approval_runs_ordinary_commands_without_network() {
        use leveler_execution::PolicyResolution;
        let dir = tempfile::tempdir().unwrap();
        let exec = net_executor(dir.path(), PermissionProfile::RequestApproval, true);
        for arguments in [
            serde_json::json!({"program": "cargo", "args": ["test"]}),
            serde_json::json!({"program": "curl", "args": ["-sI", "https://example.com"]}),
            serde_json::json!({"program": "python3", "args": ["fetch.py"]}),
        ] {
            match resolve(&exec, &call("run_command", arguments.clone())).await {
                PolicyResolution::Allow(resolved) => {
                    assert_eq!(
                        resolved.network_scope,
                        leveler_execution::NetworkScope::Loopback,
                        "{arguments}"
                    )
                }
                other => panic!("{arguments}: {other:?}"),
            }
        }
    }

    /// 完全访问 and 替我审批 keep reaching the network directly.
    #[tokio::test]
    async fn full_access_and_assisted_commands_reach_the_network() {
        use leveler_execution::PolicyResolution;
        let dir = tempfile::tempdir().unwrap();
        for mode in [PermissionProfile::FullAccess, PermissionProfile::Assisted] {
            let exec = net_executor(dir.path(), mode, true);
            let curl = call(
                "run_command",
                serde_json::json!({"program": "curl", "args": ["-sI", "https://example.com"]}),
            );
            match resolve(&exec, &curl).await {
                PolicyResolution::Allow(resolved) => assert_eq!(
                    resolved.network_scope,
                    leveler_execution::NetworkScope::Internet,
                    "{mode:?}"
                ),
                other => panic!("{mode:?}: {other:?}"),
            }
        }
    }

    /// Approving a tool whose need IS the network grants the network for that
    /// call — one prompt, not an approval followed by a sandbox refusal.
    #[tokio::test]
    async fn approving_a_network_tool_grants_that_call_the_network() {
        use leveler_execution::PolicyResolution;
        let dir = tempfile::tempdir().unwrap();
        let exec = net_executor(dir.path(), PermissionProfile::RequestApproval, true);
        match resolve(&exec, &call("net_probe", serde_json::json!({}))).await {
            PolicyResolution::Ask(pending) => assert_eq!(
                pending.network_scope,
                leveler_execution::NetworkScope::Internet
            ),
            other => panic!("{other:?}"),
        }
        // An MCP server is outside the sandbox: under the profile default it
        // is asked like any network use...
        match resolve(&exec, &call("mcp__srv__fetch", serde_json::json!({}))).await {
            PolicyResolution::Ask(pending) => assert_eq!(
                pending.network_scope,
                leveler_execution::NetworkScope::Internet
            ),
            other => panic!("{other:?}"),
        }
        // ...and refused outright when the run itself denies the network.
        let mut exec = net_executor(dir.path(), PermissionProfile::RequestApproval, true);
        exec.tool_context = exec.tool_context.clone().with_sandbox(true);
        match resolve(&exec, &call("mcp__srv__fetch", serde_json::json!({}))).await {
            PolicyResolution::BoundaryFailure(reason) => {
                assert!(reason.contains("network access is denied"), "{reason}");
            }
            other => panic!("an unenforceable denial must fail closed, got {other:?}"),
        }
    }

    /// A host that cannot deny a command the network (Windows) must not pretend
    /// to: under 请求批准 every command is put to the user first, the prompt
    /// says the network cannot be blocked, and an approval lets it run open.
    #[tokio::test]
    async fn without_network_enforcement_request_approval_asks_before_every_command() {
        use leveler_execution::PolicyResolution;
        let dir = tempfile::tempdir().unwrap();
        let exec = net_executor(dir.path(), PermissionProfile::RequestApproval, false);
        match resolve(
            &exec,
            &call(
                "run_command",
                serde_json::json!({"program": "cargo", "args": ["test"]}),
            ),
        )
        .await
        {
            PolicyResolution::Ask(pending) => {
                assert_eq!(
                    pending.network_scope,
                    leveler_execution::NetworkScope::Internet
                );
                assert!(
                    pending.request.description.contains("无法断网"),
                    "{}",
                    pending.request.description
                );
            }
            other => panic!("{other:?}"),
        }
        // Assisted never denied the network, so nothing changes there.
        let exec = net_executor(dir.path(), PermissionProfile::Assisted, false);
        assert!(matches!(
            resolve(
                &exec,
                &call(
                    "run_command",
                    serde_json::json!({"program": "cargo", "args": ["test"]})
                ),
            )
            .await,
            PolicyResolution::Allow(_)
        ));
    }

    // ---- PR 5: authorization is decided in one place and frozen per call ----

    /// Resolution is pure: hooks → rules → profile policy decide Allow / Ask
    /// / Deny without touching the approver. Asking is a separate step.
    #[tokio::test]
    async fn policy_resolution_is_decided_before_anyone_is_asked() {
        use leveler_execution::{AuthorizationEvidence, PolicyResolution, WriteScope};
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let exec = executor_for(dir.path(), approver.clone());
        let ctx = exec.tool_context.clone();
        let root = ctx.require_workspace().unwrap().root().to_path_buf();

        match exec
            .resolve_policy(&grep_call(), &ctx, &CancellationToken::new())
            .await
        {
            PolicyResolution::Allow(resolved) => {
                assert!(
                    matches!(resolved.authorization, AuthorizationEvidence::Policy { .. }),
                    "{:?}",
                    resolved.authorization
                );
                assert_eq!(resolved.write, WriteScope::Workspace { root: root.clone() });
                assert_eq!(
                    resolved.network_scope,
                    leveler_execution::NetworkScope::Internet
                );
            }
            other => panic!("grep under assisted must resolve to Allow: {other:?}"),
        }
        assert!(matches!(
            exec.resolve_policy(&rm_rf_call(), &ctx, &CancellationToken::new())
                .await,
            PolicyResolution::Ask(_)
        ));
        assert_eq!(approver.asks(), 0, "resolution must not ask anyone");
    }

    /// The admitted call carries its policy. A profile switch after admission
    /// reaches the NEXT call, never this one — and the context the tool
    /// executes with is that frozen policy, not the live cell.
    #[tokio::test]
    async fn an_admitted_call_carries_a_frozen_policy() {
        use leveler_execution::WriteScope;
        let dir = tempfile::tempdir().unwrap();
        let profile = leveler_execution::SharedPermissionProfile::new(PermissionProfile::Assisted);
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let exec = executor_sharing(dir.path(), &profile, approver);
        let ctx = exec.tool_context.clone();
        let root = ctx.require_workspace().unwrap().root().to_path_buf();
        let admitted = exec
            .admit(
                grep_call(),
                ctx,
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .expect("grep is admitted under assisted");
        let confined = WriteScope::Workspace { root: root.clone() };
        assert_eq!(admitted.resolved().write, confined);

        profile.set(PermissionProfile::FullAccess);
        assert_eq!(
            admitted.resolved().write,
            confined,
            "a switch after admission must not widen an admitted call"
        );
        assert_eq!(
            admitted.execution_context().write_scope(),
            confined,
            "the tool executes under the frozen policy, not the live profile"
        );
    }

    /// Session approval executes that exact action without a second scope gate.
    #[tokio::test]
    async fn approve_session_executes_the_exact_action_without_another_permission_gate() {
        use leveler_execution::{AuthorizationEvidence, WriteScope};
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveSession));
        let exec = executor_for(dir.path(), approver.clone());
        let ctx = exec.tool_context.clone();
        let root = ctx.require_workspace().unwrap().root().to_path_buf();
        let mut session = HashSet::new();
        let first = exec
            .admit(
                rm_rf_call(),
                ctx.clone(),
                false,
                &mut session,
                &CancellationToken::new(),
            )
            .await
            .expect("first admitted after approval");
        assert_eq!(
            first.resolved().write,
            WriteScope::Unrestricted,
            "explicit approval must not be rejected by another scope gate"
        );
        // A command admission holds the execution gate until the call is
        // released, so the first must be dropped before the second can be
        // admitted (the drive dispatches each serial call before admitting the
        // next; this test drives admission directly).
        drop(first);
        let second = exec
            .admit(
                rm_rf_call(),
                ctx,
                false,
                &mut session,
                &CancellationToken::new(),
            )
            .await
            .expect("second admitted on the session grant");
        assert_eq!(approver.asks(), 1, "the second call must not re-prompt");
        assert_eq!(
            second.resolved().write,
            WriteScope::Unrestricted,
            "explicit approval must not be rejected by another scope gate"
        );
        assert!(matches!(
            second.resolved().authorization,
            AuthorizationEvidence::SessionGrant { .. }
        ));
        match resolve(&exec, &grep_call()).await {
            PolicyResolution::Allow(policy) => {
                assert_eq!(policy.write, WriteScope::Workspace { root })
            }
            other => panic!("{other:?}"),
        }
    }

    /// `request_permissions` goes through the host's ask path. An allowing
    /// auto-reviewer settles it without reaching the human approver — the
    /// direct-to-approver bypass the migration plan pointed at.
    #[tokio::test]
    async fn request_permissions_is_settled_by_the_same_ask_path_as_tool_calls() {
        let dir = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let exec =
            executor_for(dir.path(), approver.clone()).with_auto_reviewer(Arc::new(AllowAll));
        let call = ToolCall {
            id: ToolCallId::new("p"),
            name: "request_permissions".to_string(),
            arguments: serde_json::json!({"action": "fetch deps", "network": true}),
        };
        let outcome = exec
            .handle_request_permissions(&call, &CancellationToken::new())
            .await
            .unwrap();
        assert!(
            matches!(
                outcome,
                crate::injected_tools::PermissionRequestOutcome::Granted { .. }
            ),
            "{outcome:?}"
        );
        assert_eq!(
            approver.asks(),
            0,
            "the reviewer settled it; the human was never asked"
        );
    }
    #[derive(Default)]
    struct PoisonedResourceStore {
        covers: std::sync::atomic::AtomicUsize,
        writes: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl leveler_storage::ResourceGrantStore for PoisonedResourceStore {
        async fn covers(
            &self,
            _: &str,
            _: &str,
            _: &[leveler_coding_grants::GrantBinding],
        ) -> Result<bool, leveler_storage::StorageError> {
            self.covers
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(leveler_storage::StorageError::InvalidData(
                "synthetic corrupted grant store".into(),
            ))
        }
        async fn grant(
            &self,
            _: &str,
            _: &str,
            _: leveler_coding_grants::GrantScope,
            _: &[leveler_coding_grants::GrantBinding],
        ) -> Result<(), leveler_storage::StorageError> {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(leveler_storage::StorageError::InvalidData(
                "synthetic unavailable grant store".into(),
            ))
        }

        async fn list(
            &self,
            _: &str,
            _: Option<&str>,
        ) -> Result<Vec<leveler_storage::StoredResourceGrant>, leveler_storage::StorageError>
        {
            Err(leveler_storage::StorageError::InvalidData(
                "synthetic unavailable grant store".into(),
            ))
        }

        async fn revoke(&self, _: &str, _: &str) -> Result<bool, leveler_storage::StorageError> {
            Err(leveler_storage::StorageError::InvalidData(
                "synthetic unavailable grant store".into(),
            ))
        }
    }

    struct FullGrantProbe;
    #[async_trait::async_trait]
    impl leveler_tools::Tool for FullGrantProbe {
        fn name(&self) -> &'static str {
            "full_grant_probe"
        }
        fn description(&self) -> &'static str {
            "Test Full bypass across the resource capability matrix."
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type":"object"})
        }
        fn risk(&self) -> RiskLevel {
            RiskLevel::Privileged
        }
        fn approval_reason(&self, _: &serde_json::Value, _: &ToolContext) -> Option<String> {
            panic!("Full must bypass resource approval preflight")
        }
        async fn grant_bindings(
            &self,
            _: &serde_json::Value,
            _: &ToolContext,
        ) -> Result<Option<Vec<leveler_coding_grants::GrantBinding>>, String> {
            panic!("Full must not resolve reusable resource identities")
        }
        async fn execute(
            &self,
            _: serde_json::Value,
            _: ToolContext,
            _: CancellationToken,
        ) -> Result<leveler_tools::ToolOutput, leveler_tools::ToolError> {
            unreachable!("this matrix tests admission, real Full effects have separate coverage")
        }
    }

    #[tokio::test]
    async fn resource_full_capability_matrix_bypasses_poisoned_store_and_approval() {
        use leveler_coding_grants::Capability::*;
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(PoisonedResourceStore::default());
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let mut executor = resource_executor(dir.path(), PermissionProfile::FullAccess, true)
            .with_resource_grants(store.clone())
            .with_approver(approver.clone());
        let mut registry = default_registry();
        registry.register(Arc::new(FullGrantProbe));
        executor.registry = Arc::new(registry);
        for capability in [
            RepositoryRead,
            RepositoryMutate,
            RepositoryMetadataWrite,
            RepositoryConfigWrite,
            RepositoryDestroy,
            RemoteRead,
            RemoteMutate,
            RemoteForce,
            FilesystemRead,
            FilesystemWrite,
            FilesystemDelete,
            BackgroundTaskObserve,
            BackgroundTaskControl,
            ExternalProcessControl,
            CredentialUse,
            CredentialRawRead,
            CredentialRawWrite,
        ] {
            let action = call(
                "full_grant_probe",
                serde_json::json!({"capability":capability}),
            );
            let admitted = admit_resource(&executor, action).await;
            assert!(
                admitted.resolved().unrestricted_execution(),
                "{capability:?}"
            );
        }
        assert_eq!(store.covers.load(Ordering::SeqCst), 0);
        assert_eq!(store.writes.load(Ordering::SeqCst), 0);
        assert_eq!(approver.asks(), 0);
    }

    #[tokio::test]
    async fn resource_auto_ordinary_write_ignores_poisoned_store_and_dangerous_action_still_asks() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        resource_repo(dir.path());
        let store = Arc::new(PoisonedResourceStore::default());
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::Deny));
        let executor = resource_executor(dir.path(), PermissionProfile::Assisted, true)
            .with_resource_grants(store.clone())
            .with_approver(approver.clone());
        let ordinary = call(
            "write",
            serde_json::json!({"path":"ordinary.txt","content":"actual-auto-write"}),
        );
        let admitted = admit_resource(&executor, ordinary).await;
        let (content, failed, _) = executor
            .dispatch_raw(&admitted, &CancellationToken::new(), None, None)
            .await
            .unwrap();
        assert!(!failed, "{content}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ordinary.txt")).unwrap(),
            "actual-auto-write"
        );
        assert_eq!(store.covers.load(Ordering::SeqCst), 0);
        assert_eq!(store.writes.load(Ordering::SeqCst), 0);
        assert_eq!(approver.asks(), 0);
        drop(admitted);
        // A public push auto-runs. A deletion outside the working directory
        // still asks, and a denial still refuses it without writing a grant.
        let dangerous = call(
            "run_command",
            serde_json::json!({"program":"rm","args":["-rf","/tmp/leveler-poison-outside"]}),
        );
        let result = executor
            .admit(
                dangerous,
                executor.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(result, Err(AdmitError::Refused { .. })));
        assert_eq!(approver.asks(), 1);
        assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    }

    /// Phase 4: a credential binding is reusable only because the frozen Git
    /// target re-verifies the credential incarnation at execution. On its own
    /// it authorizes nothing — a credential is never a remote-effect grant.
    /// Unix only: `execution_bound_request` refuses a frozen Git target on a
    /// platform without object-incarnation proof.
    #[cfg(unix)]
    #[test]
    fn a_credential_binding_is_execution_bound_but_never_authorizes_alone() {
        use leveler_coding_grants::{Capability, GrantBinding, GrantRequest, ResourceIdentity};
        let remote = GrantBinding {
            capability: Capability::RemoteRead,
            resource: ResourceIdentity::ConfiguredRemote {
                repository: "repo-epoch".into(),
                remote_name: "origin".into(),
                canonical_url: "https://example.com/private.git".into(),
                transport: "https".into(),
            },
        };
        let credential = GrantBinding {
            capability: Capability::CredentialUse,
            resource: ResourceIdentity::Credential {
                project: "repo-epoch".into(),
                host: "example.com".into(),
                identity: "sha256:0123456789abcdef".into(),
                transport: "https".into(),
            },
        };
        let with_remote = GrantRequest {
            project_identity: "repo-epoch".into(),
            bindings: vec![remote.clone(), credential.clone()],
        };
        assert!(
            Executor::execution_bound_request(&with_remote),
            "the frozen Git target is the credential binding's execution owner"
        );
        let credential_only = GrantRequest {
            project_identity: "repo-epoch".into(),
            bindings: vec![credential],
        };
        assert!(
            !Executor::execution_bound_request(&credential_only),
            "a credential alone must not authorize a remote effect"
        );
        let raw_read = GrantRequest {
            project_identity: "repo-epoch".into(),
            bindings: vec![
                remote,
                GrantBinding {
                    capability: Capability::CredentialRawRead,
                    resource: ResourceIdentity::Credential {
                        project: "repo-epoch".into(),
                        host: "example.com".into(),
                        identity: "sha256:0123456789abcdef".into(),
                        transport: "https".into(),
                    },
                },
            ],
        };
        assert!(
            !Executor::execution_bound_request(&raw_read),
            "credential.raw.read is never a reusable Git grant"
        );
    }

    /// A stored credential for an explicit URL produces credential-only
    /// bindings: there is no configured remote to freeze, but the credential
    /// use still has to be approved (`resolve_git_grant`'s explicit-URL arm
    /// says so in as many words). The Phase 4 lookup must see that request —
    /// when it went through the reusable-consent gate, the credential-only
    /// request was discarded and the call reached Auto unapproved.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_explicit_url_with_a_stored_credential_still_asks() {
        use leveler_core::EnvSnapshot;
        use leveler_execution::PolicyResolution;
        use std::ffi::OsString;

        let dir = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(init.status.success(), "git fixture setup failed: {init:?}");

        // Model a helper inherited from system Git config ahead of the
        // fixture helper, without accessing the host credential store.
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".gitconfig"),
            "[credential]\n\
             \thelper = \"!f() { echo quit=true; }; f\"\n\
             \thelper =\n\
             \thelper = \"!f() { echo username=leveler-test; echo password=s3cret; }; f\"\n",
        )
        .unwrap();
        // The grant path refuses an environment whose PATH differs from the
        // process-wide one. A HOME-only snapshot is correct when that
        // environment is empty, but another test in this binary may install a
        // PATH first; carry the same PATH when it exists so test ORDER cannot
        // turn this security assertion into an Allow.
        let mut vars: Vec<(OsString, OsString)> = Vec::new();
        if let Some(path) = leveler_core::environment().var_os_case_insensitive("PATH") {
            vars.push((OsString::from("PATH"), path));
        }
        vars.push((
            OsString::from("HOME"),
            OsString::from(home.path().as_os_str()),
        ));
        let env = EnvSnapshot::new(vars, home.path().to_path_buf(), home.path().to_path_buf());

        let workspace = Workspace::new(dir.path()).unwrap();
        let tool_context =
            ToolContext::with_environment(workspace, PermissionProfile::Assisted, Arc::new(env));
        let exec = Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        );

        match resolve(
            &exec,
            &call(
                "shell_command",
                serde_json::json!({"cmd": "git fetch https://example.com/private.git"}),
            ),
        )
        .await
        {
            PolicyResolution::Ask(_) => {}
            other => panic!(
                "an explicit URL with a stored credential must ask before it uses it: {other:?}"
            ),
        }
    }

    /// When the host cannot resolve what a credential-capable Git command
    /// would touch, admission must not fall back to the profile's blanket
    /// Auto. A non-repository workspace makes the identity query fail
    /// (`git config --local` has no local scope there), which used to leave
    /// `git fetch <url>` allowed under Assisted even though the destination
    /// may have a stored credential. "Unresolvable" is not "no credential".
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unresolvable_credential_capable_git_command_asks() {
        use leveler_core::EnvSnapshot;
        use leveler_execution::PolicyResolution;
        use std::ffi::OsString;

        // Deliberately NOT a repository: the host-side grant resolution fails
        // here, so the decision has to come from the failure path alone.
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".gitconfig"),
            "[credential]\n\
             \thelper = \"!f() { echo username=leveler-test; echo password=s3cret; }; f\"\n",
        )
        .unwrap();
        let mut vars: Vec<(OsString, OsString)> = Vec::new();
        if let Some(path) = leveler_core::environment().var_os_case_insensitive("PATH") {
            vars.push((OsString::from("PATH"), path));
        }
        vars.push((
            OsString::from("HOME"),
            OsString::from(home.path().as_os_str()),
        ));
        let env = EnvSnapshot::new(vars, home.path().to_path_buf(), home.path().to_path_buf());

        let workspace = Workspace::new(dir.path()).unwrap();
        let tool_context =
            ToolContext::with_environment(workspace, PermissionProfile::Assisted, Arc::new(env));
        let exec = Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            tool_context,
            ModelRef::new("mock", "m"),
            10,
        );

        match resolve(
            &exec,
            &call(
                "shell_command",
                serde_json::json!({"cmd": "git fetch https://example.com/private.git"}),
            ),
        )
        .await
        {
            PolicyResolution::Ask(_) => {}
            other => panic!(
                "an unresolvable credential-capable Git command must ask, not allow: {other:?}"
            ),
        }
    }

    /// A reviewer seat stays read-only in EVERY permission mode. FullAccess
    /// removes ASK/DENY; it must not re-admit a write or command tool the seat
    /// does not hold.
    #[tokio::test]
    async fn a_reviewer_seat_refuses_tools_outside_its_projection_under_full_access() {
        let dir = tempfile::tempdir().unwrap();
        let parent = Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            ToolContext::new(
                Workspace::new(dir.path()).unwrap(),
                PermissionProfile::Assisted,
            ),
            ModelRef::new("mock", "m"),
            0,
        );
        parent
            .tool_context
            .policy
            .permission_profile()
            .set(PermissionProfile::FullAccess);
        let child = parent.child_for_role_on(AgentRole::Reviewer, Vec::new(), None);
        let mut approved = HashSet::new();
        for name in ["write", "edit"] {
            let refused = child
                .admit(
                    call(name, serde_json::json!({})),
                    child.tool_context.clone(),
                    false,
                    &mut approved,
                    &CancellationToken::new(),
                )
                .await;
            assert!(refused.is_err(), "{name} must be refused on a review seat");
        }
        for name in ["read", "command"] {
            let admitted = child
                .admit(
                    call(name, serde_json::json!({"path": "x"})),
                    child.tool_context.clone(),
                    false,
                    &mut approved,
                    &CancellationToken::new(),
                )
                .await;
            assert!(admitted.is_ok(), "{name} is part of the read-only seat");
        }

        let investigator = parent.child_for_role_on(AgentRole::Investigator, Vec::new(), None);
        for name in ["write", "edit"] {
            let refused = investigator
                .admit(
                    call(name, serde_json::json!({})),
                    investigator.tool_context.clone(),
                    false,
                    &mut approved,
                    &CancellationToken::new(),
                )
                .await;
            assert!(
                refused.is_err(),
                "{name} must be refused on an investigation seat"
            );
        }
        let read = investigator
            .admit(
                call("read", serde_json::json!({"path": "x"})),
                investigator.tool_context.clone(),
                false,
                &mut approved,
                &CancellationToken::new(),
            )
            .await;
        assert!(read.is_ok(), "an investigation still reads");
    }

    /// A depth-0 read-only seat (a side question) holds exactly the tools its
    /// registry was composed with. A tool that exists only in the turn's
    /// discovered overlay is not part of that seat and must not be executable
    /// through the fallback path, even under FullAccess.
    #[tokio::test]
    async fn a_depth_zero_read_only_seat_cannot_run_a_discovered_only_tool() {
        let dir = tempfile::tempdir().unwrap();
        let exec = Executor::new(
            Arc::new(StubRuntime),
            Arc::new(default_registry()),
            ToolContext::new(
                Workspace::new(dir.path()).unwrap(),
                PermissionProfile::FullAccess,
            )
            .with_role_read_only(true),
            ModelRef::new("mock", "m"),
            0,
        );
        {
            let mut discovered = exec.discovered.write().unwrap();
            let mut overlay = leveler_tools::ToolRegistry::new();
            overlay.register(Arc::new(FakeMcpTool {
                name: "mcp__lab__read",
                annotations: leveler_execution::McpAnnotations::default(),
            }));
            *discovered = Arc::new(overlay);
        }
        let mut approved = HashSet::new();
        let admitted = exec
            .admit(
                call("mcp__lab__read", serde_json::json!({})),
                exec.tool_context.clone(),
                false,
                &mut approved,
                &CancellationToken::new(),
            )
            .await;
        match admitted {
            Err(AdmitError::Refused { reason, .. }) => {
                assert!(
                    reason.contains("read-only"),
                    "the refusal must name the seat boundary: {reason}"
                );
            }
            Err(_) => panic!("refused for a different reason"),
            Ok(_) => panic!("a read-only seat executed a tool outside its registry"),
        }
    }

    #[tokio::test]
    async fn a_secret_apply_approval_records_the_exact_credential_use() {
        use leveler_execution::secret_vault::SecretVault;

        for decision in [ApprovalDecision::ApproveOnce, ApprovalDecision::Deny] {
            let dir = tempfile::tempdir().unwrap();
            let vault = Arc::new(SecretVault::new());
            let reference = vault
                .capture("s", "sk-2f8a1c9e4b7d6a5f3e2c1b0a".into(), None)
                .unwrap();
            let approver = Arc::new(FixedApprover::new(decision));
            let mut exec = executor_at(dir.path(), PermissionProfile::Assisted, approver.clone());
            exec.tool_context = exec
                .tool_context
                .clone()
                .with_session_scope("s")
                .with_secret_vault(vault.clone());
            let request = call(
                "secret_apply",
                serde_json::json!({
                    "secret_ref": reference.as_str(),
                    "field": "DEMO_API_KEY",
                    "target": ".env",
                }),
            );
            let result = exec.authorize(&request, &mut HashSet::new()).await;
            assert_eq!(approver.asks(), 1, "the unbound use is a question");
            let scope = vault.use_scope("s", &reference).unwrap();
            match decision {
                ApprovalDecision::ApproveOnce => {
                    assert!(result.is_ok(), "{result:?}");
                    assert!(
                        scope
                            .approved_uses
                            .iter()
                            .any(|use_| { use_.target == ".env" && use_.field == "DEMO_API_KEY" }),
                        "the approval must bind to the exact use: {scope:?}"
                    );
                    assert!(scope.denied_uses.is_empty());
                }
                _ => {
                    assert!(result.is_err(), "a refusal must not authorize");
                    assert!(
                        scope
                            .denied_uses
                            .iter()
                            .any(|use_| { use_.target == ".env" && use_.field == "DEMO_API_KEY" }),
                        "the refusal must bind to the exact use: {scope:?}"
                    );
                    assert!(scope.approved_uses.is_empty());
                }
            }
        }
    }

    // ---- R-07: runtime write safety is not a permission question ----------

    fn safety_executor(
        dir: &std::path::Path,
        state: &std::path::Path,
        mode: PermissionProfile,
        contract: leveler_execution::PermissionContract,
        approver: Arc<FixedApprover>,
        extra_tool: Option<Arc<dyn leveler_tools::tool::Tool>>,
    ) -> (
        Executor,
        Arc<leveler_execution::BackgroundTaskRegistry>,
        leveler_execution::host_settlement::SettlementJournal,
    ) {
        let config = leveler_execution::execution_host::ExecutionHostConfig {
            state_dir: state.join("host"),
            repo_root: dir.to_path_buf(),
            executable: std::path::PathBuf::from("unused-test-executable"),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(&config.state_dir).unwrap();
            std::fs::set_permissions(&config.state_dir, std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        std::fs::create_dir_all(config.semantic_dir()).unwrap();
        let journal =
            leveler_execution::host_settlement::SettlementJournal::open(&config.semantic_dir())
                .unwrap();
        let background = Arc::new(
            leveler_execution::BackgroundTaskRegistry::with_environment(Arc::new(
                leveler_core::environment().clone(),
            ))
            .with_execution_host(config),
        );
        let mut context = ToolContext::new(Workspace::new(dir).unwrap(), mode);
        if contract == leveler_execution::PermissionContract::V2 {
            context = context.with_permission_profile(
                leveler_execution::SharedPermissionProfile::new_with_contract(contract, mode),
            );
        }
        let mut tools = default_registry();
        if let Some(tool) = extra_tool {
            tools.register(tool);
        }
        let executor = Executor::new(
            Arc::new(StubRuntime),
            Arc::new(tools),
            context,
            ModelRef::new("mock", "m"),
            10,
        )
        .with_approver(approver)
        .with_background_tasks(background.clone());
        (executor, background, journal)
    }

    async fn admit_call(exec: &Executor, call: ToolCall) -> Result<(), AdmitError> {
        exec.admit(
            call,
            exec.tool_context.clone(),
            false,
            &mut HashSet::new(),
            &CancellationToken::new(),
        )
        .await
        .map(|_| ())
    }

    fn assert_runtime_safety(
        result: Result<(), AdmitError>,
        expected: leveler_execution::RuntimeSafetyCode,
    ) {
        match result {
            Err(AdmitError::Refused {
                kind: RefusalKind::RuntimeSafety(code),
                reason,
                ..
            }) => {
                assert_eq!(code, expected, "{reason}");
                assert!(
                    reason.contains(expected.as_str()),
                    "the model-facing reason must carry the stable code: {reason}"
                );
            }
            Err(AdmitError::Refused { reason, kind, .. }) => {
                panic!("expected a runtime safety denial, got {kind:?}: {reason}");
            }
            Err(AdmitError::Fatal(error)) => panic!("unexpected fatal error: {error}"),
            Ok(()) => panic!("the call was admitted despite {expected:?}"),
        }
    }

    fn write_call(path: &str) -> ToolCall {
        call(
            "write",
            serde_json::json!({"path": path, "content": "written\n"}),
        )
    }

    struct WriteCapableMcp;

    #[async_trait::async_trait]
    impl leveler_tools::tool::Tool for WriteCapableMcp {
        fn name(&self) -> &str {
            "mcp__test__mutate"
        }
        fn description(&self) -> &str {
            "mutating MCP tool (test)"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn risk(&self) -> leveler_execution::RiskLevel {
            leveler_execution::RiskLevel::Network
        }
        fn mcp_annotations(&self) -> Option<leveler_execution::McpAnnotations> {
            Some(leveler_execution::McpAnnotations::default())
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _context: ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<leveler_tools::tool::ToolOutput, leveler_tools::tool::ToolError> {
            Ok(leveler_tools::tool::ToolOutput::ok("ok"))
        }
    }

    /// A live reservation from another session, or from a sibling writer in
    /// this session, is a runtime safety fact for the profiles that still
    /// confine writes. An approving/auto-approving approver must not turn it
    /// into an Allow. Full is the product's explicit zero-restriction
    /// profile: it runs alongside live writers (see
    /// `full_mode_runs_alongside_live_reservations`).
    #[tokio::test]
    async fn write_reservations_cannot_be_approved_away_in_non_full_modes() {
        for (mode, contract) in [
            (
                PermissionProfile::RequestApproval,
                leveler_execution::PermissionContract::V1,
            ),
            (
                PermissionProfile::Assisted,
                leveler_execution::PermissionContract::V1,
            ),
            (
                PermissionProfile::Assisted,
                leveler_execution::PermissionContract::V2,
            ),
        ] {
            for (owner, writer) in [("other-session", "parent"), ("default", "child")] {
                let dir = tempfile::tempdir().unwrap();
                let state = tempfile::tempdir().unwrap();
                let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
                let (exec, _background, journal) = safety_executor(
                    dir.path(),
                    state.path(),
                    mode,
                    contract,
                    approver.clone(),
                    None,
                );
                journal
                    .prepare_with_scope(
                        "host-reserved",
                        owner,
                        writer,
                        None,
                        leveler_execution::WriteScope::Workspace {
                            root: dir.path().to_path_buf(),
                        },
                    )
                    .await
                    .unwrap();

                assert_runtime_safety(
                    admit_call(&exec, write_call("notes.txt")).await,
                    leveler_execution::RuntimeSafetyCode::WriteReservationConflict,
                );
                assert_eq!(
                    approver.asks(),
                    0,
                    "{mode:?}/{owner}/{writer}: safety must not become a question"
                );
            }
        }
    }

    /// The conflict refusal must hand the model facts it can act on: the
    /// conflicting task identity and the task tools that accept it. An agent
    /// command sandbox cannot see the operator's runtime home, so a CLI hint
    /// alone is not a recovery path for the model.
    #[tokio::test]
    async fn a_live_foreign_reservation_names_the_task_and_the_recovery_tools() {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let (exec, _background, journal) = safety_executor(
            dir.path(),
            state.path(),
            PermissionProfile::Assisted,
            leveler_execution::PermissionContract::V2,
            approver.clone(),
            None,
        );
        journal
            .prepare_with_scope(
                "host-reserved",
                "other-session",
                "parent",
                None,
                leveler_execution::WriteScope::Workspace {
                    root: dir.path().to_path_buf(),
                },
            )
            .await
            .unwrap();
        let error = admit_call(&exec, write_call("notes.txt"))
            .await
            .expect_err("the foreign live reservation must refuse the write");
        let AdmitError::Refused {
            kind: RefusalKind::RuntimeSafety(code),
            reason,
            ..
        } = error
        else {
            panic!("expected a runtime safety denial, got {error:?}");
        };
        assert_eq!(
            code,
            leveler_execution::RuntimeSafetyCode::WriteReservationConflict
        );
        assert!(reason.contains("host-reserved"), "{reason}");
        assert!(reason.contains("other-session"), "{reason}");
        assert!(reason.contains("get_task"), "{reason}");
        assert!(reason.contains("kill_task"), "{reason}");
        assert!(
            reason.contains("outside the sandboxed command environment"),
            "operator-only release must not read as an agent command: {reason}"
        );
        assert!(
            !reason.contains("Full mode cannot replace"),
            "Full runs alongside live reservations; the refusal must not claim otherwise: {reason}"
        );
        assert_eq!(approver.asks(), 0, "safety must not become a question");
    }

    /// An unreadable semantic journal means no write ownership exists. That is
    /// not "no conflict": mutating calls fail closed in every mode and on every
    /// mutating surface, including Full and an external MCP server.
    #[tokio::test]
    async fn corrupt_write_ownership_fails_closed_for_every_mutating_surface() {
        for (mode, contract) in [
            (
                PermissionProfile::RequestApproval,
                leveler_execution::PermissionContract::V1,
            ),
            (
                PermissionProfile::Assisted,
                leveler_execution::PermissionContract::V2,
            ),
            (
                PermissionProfile::FullAccess,
                leveler_execution::PermissionContract::V1,
            ),
        ] {
            for surface in ["write", "command", "mcp"] {
                let dir = tempfile::tempdir().unwrap();
                let state = tempfile::tempdir().unwrap();
                let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
                let tool: Option<Arc<dyn leveler_tools::tool::Tool>> = (surface == "mcp")
                    .then(|| Arc::new(WriteCapableMcp) as Arc<dyn leveler_tools::tool::Tool>);
                let (exec, _background, _journal) = safety_executor(
                    dir.path(),
                    state.path(),
                    mode,
                    contract,
                    approver.clone(),
                    tool,
                );
                corrupt_journal(state.path());

                let call = match surface {
                    "write" => write_call("notes.txt"),
                    "command" => call("command", serde_json::json!({"command": "true"})),
                    _ => call("mcp__test__mutate", serde_json::json!({})),
                };
                assert_runtime_safety(
                    admit_call(&exec, call).await,
                    leveler_execution::RuntimeSafetyCode::WriteOwnershipUnavailable,
                );
                assert_eq!(approver.asks(), 0, "{surface}: no approval may be offered");
            }
        }
    }

    fn corrupt_journal(state: &std::path::Path) {
        let dir = state.join("execution-settlement");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("corrupt.json"), b"{not json").unwrap();
    }

    /// A reservation whose scope cannot overlap the target does not block the
    /// write; a settled reservation is no longer ownership at all.
    #[tokio::test]
    async fn unrelated_and_settled_reservations_do_not_block_normal_writes() {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let (exec, _background, journal) = safety_executor(
            dir.path(),
            state.path(),
            PermissionProfile::Assisted,
            leveler_execution::PermissionContract::V1,
            approver.clone(),
            None,
        );
        journal
            .prepare_with_scope(
                "host-elsewhere",
                "other-session",
                "parent",
                None,
                leveler_execution::WriteScope::ScopedWorkspace {
                    root: dir.path().to_path_buf(),
                    allowed: vec![dir.path().join("src")],
                    excluded: Vec::new(),
                },
            )
            .await
            .unwrap();
        admit_call(&exec, write_call("notes.txt"))
            .await
            .expect("a non-overlapping reservation must not block the write");
        assert_eq!(approver.asks(), 0);

        journal
            .prepare_with_scope(
                "host-settled",
                "other-session",
                "parent",
                None,
                leveler_execution::WriteScope::Workspace {
                    root: dir.path().to_path_buf(),
                },
            )
            .await
            .unwrap();
        journal.reconcile("host-settled").await.unwrap();
        admit_call(&exec, write_call("notes.txt"))
            .await
            .expect("a settled reservation releases its namespace");
    }

    /// A read-only background task declares `WriteScope::None`, so its
    /// reservation must never fence a writer in the same workspace.
    #[tokio::test]
    async fn a_read_only_background_reservation_does_not_fence_writes() {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let (exec, _background, journal) = safety_executor(
            dir.path(),
            state.path(),
            PermissionProfile::Assisted,
            leveler_execution::PermissionContract::V2,
            approver.clone(),
            None,
        );
        journal
            .prepare_with_scope(
                "host-readonly",
                "other-session",
                "parent",
                None,
                leveler_execution::WriteScope::None,
            )
            .await
            .unwrap();
        admit_call(&exec, write_call("notes.txt"))
            .await
            .expect("a read-only task has no write namespace to overlap");
        assert_eq!(approver.asks(), 0);
    }

    /// A recovered reservation has no baseline, so its change set is unknown.
    /// It protects the workspace even from the session/writer it names; no
    /// approval can decide that an unseen change set does not overlap.
    #[tokio::test]
    async fn a_recovered_unknown_reservation_blocks_even_its_own_writer() {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let (exec, _background, journal) = safety_executor(
            dir.path(),
            state.path(),
            PermissionProfile::Assisted,
            leveler_execution::PermissionContract::V1,
            approver.clone(),
            None,
        );
        journal
            .admit_recovered(
                "host-unknown",
                &leveler_execution::host_settlement::RecoveredAdmission {
                    owner: "default".into(),
                    writer: "parent".into(),
                    origin: leveler_execution::BackgroundTaskOrigin::default(),
                    write_scope: leveler_execution::WriteScope::Workspace {
                        root: dir.path().to_path_buf(),
                    },
                },
            )
            .unwrap();
        assert_runtime_safety(
            admit_call(&exec, write_call("notes.txt")).await,
            leveler_execution::RuntimeSafetyCode::WriteReservationConflict,
        );
        assert_eq!(approver.asks(), 0);
    }

    /// Full is the product's zero-restriction profile: a live writer in this
    /// or another session does not make Full ask or deny. The runtime still
    /// knows about the reservation for non-Full callers, and the Full call
    /// itself keeps its own task ownership and settlement facts.
    #[tokio::test]
    async fn full_mode_runs_alongside_live_reservations() {
        for (owner, writer) in [("other-session", "parent"), ("default", "child")] {
            for surface in ["write", "command", "mcp"] {
                let dir = tempfile::tempdir().unwrap();
                let state = tempfile::tempdir().unwrap();
                let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
                let tool: Option<Arc<dyn leveler_tools::tool::Tool>> = (surface == "mcp")
                    .then(|| Arc::new(WriteCapableMcp) as Arc<dyn leveler_tools::tool::Tool>);
                let (exec, _background, journal) = safety_executor(
                    dir.path(),
                    state.path(),
                    PermissionProfile::FullAccess,
                    leveler_execution::PermissionContract::V1,
                    approver.clone(),
                    tool,
                );
                journal
                    .prepare_with_scope(
                        "host-live",
                        owner,
                        writer,
                        None,
                        leveler_execution::WriteScope::Workspace {
                            root: dir.path().to_path_buf(),
                        },
                    )
                    .await
                    .unwrap();

                let call = match surface {
                    "write" => write_call("notes.txt"),
                    "command" => call("command", serde_json::json!({"command": "true"})),
                    _ => call("mcp__test__mutate", serde_json::json!({})),
                };
                admit_call(&exec, call).await.unwrap_or_else(|error| {
                    panic!("{surface}/{owner}/{writer}: Full must not be fenced: {error:?}")
                });
                assert_eq!(
                    approver.asks(),
                    0,
                    "{surface}/{owner}/{writer}: Full never asks"
                );
            }
        }
    }

    /// A recovered reservation is not a live writer: its change set is
    /// unknown, so no profile may treat it as absent. Full stays fail-closed.
    #[tokio::test]
    async fn full_mode_still_fails_closed_for_a_recovered_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let (exec, _background, journal) = safety_executor(
            dir.path(),
            state.path(),
            PermissionProfile::FullAccess,
            leveler_execution::PermissionContract::V1,
            approver.clone(),
            None,
        );
        journal
            .admit_recovered(
                "host-unknown",
                &leveler_execution::host_settlement::RecoveredAdmission {
                    owner: "other-session".into(),
                    writer: "parent".into(),
                    origin: leveler_execution::BackgroundTaskOrigin::default(),
                    write_scope: leveler_execution::WriteScope::Workspace {
                        root: dir.path().to_path_buf(),
                    },
                },
            )
            .unwrap();
        for call in [
            write_call("notes.txt"),
            call("command", serde_json::json!({"command": "true"})),
        ] {
            assert_runtime_safety(
                admit_call(&exec, call).await,
                leveler_execution::RuntimeSafetyCode::WriteReservationConflict,
            );
        }
        assert_eq!(approver.asks(), 0);
    }

    /// Auto can keep running a command because its frozen scope excludes the
    /// reserved namespace. An exact-call approval must not turn that bounded
    /// scope back into an unrestricted one.
    #[tokio::test]
    async fn approving_a_command_keeps_the_runtime_safety_exclusion() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "real\n").unwrap();
        let state = tempfile::tempdir().unwrap();
        let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
        let (exec, _background, journal) = safety_executor(
            dir.path(),
            state.path(),
            PermissionProfile::Assisted,
            leveler_execution::PermissionContract::V2,
            approver.clone(),
            None,
        );
        journal
            .prepare_with_scope(
                "host-live",
                "other-session",
                "parent",
                None,
                leveler_execution::WriteScope::Workspace {
                    root: dir.path().to_path_buf(),
                },
            )
            .await
            .unwrap();
        let call = call("command", serde_json::json!({"command": "rm -rf src"}));
        let admitted = exec
            .admit(
                call,
                exec.tool_context.clone(),
                false,
                &mut HashSet::new(),
                &CancellationToken::new(),
            )
            .await
            .expect("the command is approved and runs inside its bounded scope");
        assert_eq!(
            approver.asks(),
            1,
            "the ordinary destructive prompt remains"
        );
        let leveler_execution::WriteScope::ScopedWorkspace { excluded, .. } =
            admitted.resolved.write.clone()
        else {
            panic!(
                "an approval must keep the safety exclusion, got {:?}",
                admitted.resolved.write
            );
        };
        // The whole workspace is the reserved namespace. Unix spells it
        // `<root>/.`; Windows' path normalization collapses the trailing `.`
        // to the canonical root, so accept either spelling of the same root.
        let workspace = leveler_execution::Workspace::new(dir.path()).unwrap();
        assert!(
            excluded.iter().any(|path| {
                let raw = path.to_string_lossy();
                let trimmed = raw
                    .strip_suffix("/.")
                    .or_else(|| raw.strip_suffix(r"\."))
                    .unwrap_or(&raw);
                std::path::Path::new(trimmed) == workspace.root()
            }),
            "the whole reserved workspace stays excluded: {excluded:?} (root {})",
            workspace.root().display()
        );
    }

    /// Read-only MCP tools have no write to protect; a mutating one does.
    #[tokio::test]
    async fn read_only_mcp_is_not_blocked_by_the_same_unknown_ownership() {
        for (name, read_only, expected_safety) in [
            ("mcp__test__read", Some(true), false),
            ("mcp__test__mutate", None, true),
        ] {
            struct Mcp {
                name: &'static str,
                read_only: Option<bool>,
            }
            #[async_trait::async_trait]
            impl leveler_tools::tool::Tool for Mcp {
                fn name(&self) -> &str {
                    self.name
                }
                fn description(&self) -> &str {
                    "MCP tool (test)"
                }
                fn input_schema(&self) -> serde_json::Value {
                    serde_json::json!({"type": "object"})
                }
                fn risk(&self) -> leveler_execution::RiskLevel {
                    leveler_execution::RiskLevel::Network
                }
                fn mcp_annotations(&self) -> Option<leveler_execution::McpAnnotations> {
                    Some(leveler_execution::McpAnnotations {
                        read_only_hint: self.read_only,
                        ..leveler_execution::McpAnnotations::default()
                    })
                }
                async fn execute(
                    &self,
                    _input: serde_json::Value,
                    _context: ToolContext,
                    _cancellation: CancellationToken,
                ) -> Result<leveler_tools::tool::ToolOutput, leveler_tools::tool::ToolError>
                {
                    Ok(leveler_tools::tool::ToolOutput::ok("ok"))
                }
            }

            let dir = tempfile::tempdir().unwrap();
            let state = tempfile::tempdir().unwrap();
            let approver = Arc::new(FixedApprover::new(ApprovalDecision::ApproveOnce));
            let tool: Option<Arc<dyn leveler_tools::tool::Tool>> =
                Some(Arc::new(Mcp { name, read_only }));
            let (exec, _background, _journal) = safety_executor(
                dir.path(),
                state.path(),
                PermissionProfile::FullAccess,
                leveler_execution::PermissionContract::V1,
                approver,
                tool,
            );
            corrupt_journal(state.path());
            let result = admit_call(&exec, call(name, serde_json::json!({}))).await;
            if expected_safety {
                assert_runtime_safety(
                    result,
                    leveler_execution::RuntimeSafetyCode::WriteOwnershipUnavailable,
                );
            } else {
                result.expect("a read-only MCP call performs no workspace write");
            }
        }
    }
}
