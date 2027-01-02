//! The `Tool` trait and its supporting types (spec §18.1).

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use leveler_coding_context::FileStateTracker;
use leveler_execution::{
    Checkpoint, CommandRunner, NetworkScope, PermissionProfile, ProcessError,
    ResolvedExecutionPolicy, RiskLevel, SharedPermissionProfile, Workspace, WorkspaceError,
    WriteScope,
};

/// Shared, cheaply-cloneable context handed to every tool invocation:
///
/// - [`ExecutionResources`] — the execution substrate this call is anchored
///   to: the workspace whose root the write scope is resolved against, the
///   process runner, the rollback checkpoint, the read fingerprints, the
///   workspace-wide command gate. Process-wide `Arc`s, one instance for the
///   whole run including sub-agents.
/// - [`ToolPolicy`] — the per-call authority: gates and budgets, and the
///   frozen policy the ToolHost minted at admission. The only
///   security-loosening switches live here behind named grant methods.
/// - `session_scope` — which session this call belongs to.
///
/// It carries NO capability handles. There used to be a third facet,
/// `ToolServices`, holding the language-server pool, the browser runtime, the
/// artifact store and the background task registry — so
/// `read` was handed the browser and `grep` could start a language
/// server. Every tool is now CONSTRUCTED with the handles it uses
/// ([`crate::Capabilities`]), and a tool that has no business with a
/// capability has no way to reach it.
///
/// ANTI-GROWTH RULE: a new top-level field is not allowed, and a new
/// capability is not a candidate for one — it goes to the tools that use it at
/// construction. What may live here is per-call authority or per-call
/// identity, and it must name its owner in review.
#[derive(Clone)]
pub struct ToolContext {
    pub execution: ExecutionResources,
    pub policy: ToolPolicy,
    /// Stable identity of the session this context serves, used to isolate
    /// per-session capability state (e.g. browser pages/refs — §18). `None` for
    /// non-session contexts (eval, one-shot CLI); those share a default scope.
    pub session_scope: Option<Arc<str>>,
    /// Browser usage scope owned by this call's Agent identity. A delegated
    /// child gets its own `session:agent:<id>` scope so it cannot share the
    /// parent's browser session, active tab or persistent profile grant.
    pub browser_scope: Option<Arc<str>>,
    /// The tool call being dispatched. The host stamps this per call, so a
    /// tool can attribute a write to the exact call that requested it.
    pub tool_call_scope: Option<Arc<str>>,
    /// Goal bound by the host when this call begins, for process ownership.
    pub background_goal: Option<leveler_core::GoalId>,
    /// Execution writer within the session. Unlike session identity, this
    /// ends when a delegated writer releases its exclusive path ownership.
    pub writer_scope: Option<Arc<str>>,
    /// The host owns this per-call lease from policy resolution through dispatch.
    pub command_lease: Option<Arc<tokio::sync::OwnedMutexGuard<()>>>,
    /// Where a command call sends its live output while it runs. Set per call
    /// by the host that shows it; `None` runs the command without streaming.
    pub output: Option<tokio::sync::mpsc::Sender<leveler_execution::OutputChunk>>,
    /// This call's attention signal, cancelled when new user input is waiting
    /// for the turn. It is NOT cancellation: a long observation (`wait_task`)
    /// returns what it already saw and lets the turn answer the user, instead
    /// of holding the round for its whole bound. Only observation-only tools
    /// read it; a mutating call must never stop halfway because someone typed.
    pub yield_now: Option<CancellationToken>,
    /// Network-budget waits observed for this call. The host stamps a fresh
    /// recorder per web call; tools only record timing into it. `None` on
    /// paths that do not report budget attribution.
    pub network_trace: Option<Arc<crate::NetworkTrace>>,
    pub(crate) invocation: Option<Arc<std::sync::OnceLock<std::any::TypeId>>>,
}

/// Process-wide execution and write-safety infrastructure. Every handle is an
/// `Arc` shared across turns and sub-agents: mutating interior state (the
/// checkpoint, file fingerprints, the command gate) is globally visible by
/// design.
#[derive(Clone)]
pub struct ExecutionResources {
    pub workspace: Option<Arc<Workspace>>,
    /// A chat-owned execution directory has no project config or background host.
    pub managed_workspace: bool,
    pub runner: Arc<CommandRunner>,
    pub environment: Arc<leveler_core::EnvSnapshot>,
    /// Captures original file content before the first write, for rollback.
    pub checkpoint: Arc<Checkpoint>,
    /// Fingerprints files as they were last read, so `edit`/`write` can refuse
    /// to overwrite a file something else changed in the meantime.
    pub file_state: Arc<FileStateTracker>,
    /// Serializes workspace-wide commands across concurrent sub-agents.
    ///
    /// Parallel workers own disjoint *files*, but they share one working tree
    /// and one build directory. Without this, agent A's `cargo test` can run
    /// against source that agent B is halfway through rewriting, and the
    /// result looks authoritative while being meaningless. `ToolContext` is
    /// cloned into every child, so the `Arc` makes one gate for the whole run.
    pub command_gate: Arc<tokio::sync::Mutex<()>>,
    /// Host-owned reservation for this call's asynchronous output only.
    /// The worker can hold it until terminal cleanup but cannot widen it.
    pub output_lease: Option<(std::path::PathBuf, Arc<dyn Send + Sync>)>,
    /// This execution's frozen view of the definition trust store. The host
    /// builds it from its own environment; every rule read, agent registry,
    /// skill registry and tool in this execution reads the same snapshot. A
    /// mid-turn file creation or edit cannot enter it.
    pub definition_trust: Arc<leveler_definition_trust::DefinitionTrustView>,
    /// The host's human approval surface for an untrusted definition a tool
    /// needs mid-turn. `None` means no person can answer (headless run, eval,
    /// disconnected client), so the safe refusal is final.
    pub definition_trust_authorizer:
        Option<Arc<dyn crate::definition_trust::DefinitionTrustAuthorizer>>,
    /// Host-owned memory access policy, when the user enabled the memory
    /// pipeline. Ordinary file tools route paths inside the configured memory
    /// roots through this policy so memory files keep their own containment,
    /// concurrency and manifest guarantees. `None` = every path behaves as an
    /// ordinary file.
    pub memory: Option<crate::memory_access::MemoryAccessResource>,
    /// The bounded memory index rendered for this turn, when the memory
    /// pipeline exposes it. Held here (not recomputed in the executor) so every
    /// model round of one turn sends the same bytes and the provider's prefix
    /// cache stays valid across rounds.
    pub memory_index: Option<Arc<str>>,
    /// Pending memory observations captured after the stable index was
    /// rendered. They change when capture commits, so they travel as trailing
    /// request-ephemeral context instead of invalidating the cached leading
    /// memory index.
    pub memory_pending: Option<Arc<str>>,
    /// Query-dependent knowledge recall for this turn (for example MindSpace
    /// hits chosen from the newest user message). Unlike the stable memory
    /// index it changes when the user's query changes, so it is carried after
    /// the transcript as request-ephemeral context instead of changing the
    /// cached system prefix between turns.
    pub recall_brief: Option<Arc<str>>,
    /// Host custody of credentials the user captured in this runtime. `None`
    /// when no runtime owns a vault (eval, standalone tool tests), in which
    /// case the broker tools refuse rather than inventing a store.
    pub secret_vault: Option<Arc<leveler_execution::secret_vault::SecretVault>>,
    /// The runtime's content-addressed image store. The executor archives
    /// images a tool returned here, so the bytes a client reopens are the same
    /// ones the model saw. `None` on surfaces with no client to show them.
    pub media_store: Option<Arc<leveler_media::MediaStore>>,
}

/// Compare two filesystem names after resolving an existing file or its
/// parent. The trust-store check must not be defeated by a junction alias.
fn same_path(left: &std::path::Path, right: &std::path::Path) -> bool {
    fn resolve(path: &std::path::Path) -> std::path::PathBuf {
        if let Ok(canonical) = path.canonicalize() {
            return canonical;
        }
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Ok(canonical_parent) = parent.canonicalize()
        {
            return canonical_parent.join(name);
        }
        path.to_path_buf()
    }
    let left = resolve(left);
    let right = resolve(right);
    if cfg!(windows) {
        fn simplify(path: std::path::PathBuf) -> String {
            let text = path.to_string_lossy().into_owned();
            if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{rest}")
            } else {
                text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
            }
        }
        simplify(left).eq_ignore_ascii_case(&simplify(right))
    } else {
        left == right
    }
}

/// Live authorization check consulted at tool admission for executions whose
/// authority can be narrowed while a turn runs (for example a persistent Bot
/// whose configuration, permissions or lifecycle changed on another Host).
///
/// A refusal here is structural: it runs before permission policy, approvals
/// and the Full shortcut, so neither a profile nor an approval can override
/// it. A gate can only narrow the frozen turn surface (`allowed_tools`,
/// MCP/skill allowlists); it can never widen one.
#[async_trait]
pub trait ToolAdmissionGate: Send + Sync {
    /// Recheck a shared execution budget before a physical model attempt.
    /// False means the owner has stopped the run. Errors fail closed.
    async fn model_attempt_allowed(&self) -> Result<bool, String> {
        Ok(true)
    }

    /// Revalidate asynchronous authorities after any approval wait and
    /// immediately before releasing the authorized invocation.
    async fn before_execution(&self) -> Result<(), String> {
        Ok(())
    }

    /// Apply any downward-only authority change to the live permission cell
    /// before policy reads it for this call. Must never widen authority.
    fn sync_authority(&self) {}

    /// Check the current authority for one model-requested tool call.
    /// `Ok(())` admits the call to normal policy resolution.
    fn check(&self, name: &str, arguments: &serde_json::Value) -> Result<(), String>;
}

/// Gates and budgets — the scope-varying part of the context. Per-engine
/// (`mode`, `read_only`), per-turn (`tool_output_budget`, network grant), and
/// per-invocation (write constraints, fs grant) knobs live together because
/// they share one change reason: what is this execution allowed to do.
#[derive(Clone)]
pub struct ToolPolicy {
    /// The task's permission profile, held by REFERENCE, not by value.
    ///
    /// A turn used to freeze this at startup, so switching to 完全访问 while a
    /// turn was running left that turn — and every agent it had already
    /// delegated to — authorizing under the old profile while the UI and the
    /// session row both said otherwise. Private so nothing can read a stale
    /// copy: [`Self::mode`] is the only way in, and it always reads the cell.
    permission_profile: SharedPermissionProfile,
    /// Collaboration-plan / `leveler plan` read-only overlay: only Safe tools.
    /// Orthogonal to the three-tier [`PermissionProfile`].
    pub read_only: bool,
    /// Explicit Plan collaboration: a structural read-only phase that waits
    /// for the user's implementation authorization. Unlike the permission
    /// overlay above, Full and an auto-approver cannot lift this boundary.
    pub plan_mode: bool,
    /// Host-injected role ceiling. A read-only role (Explorer, Reviewer,
    /// Investigator, and every read-only child role) may never write the
    /// workspace, whatever the live profile, an approval or a turn grant says.
    pub role_read_only: bool,
    /// Whether this execution's workspace is the materialized reviewed object
    /// rather than the live worktree. Set only by the host that prepared it.
    pub review_object_workspace: bool,
    /// An explicit run-level network denial (`--deny-network`), on top of the
    /// profile's own default. PRIVATE: set only through
    /// [`ToolContext::with_sandbox`].
    deny_network: bool,
    /// A user-approved network grant (`request_permissions`, a turn approval,
    /// or one call's `escalate`). PRIVATE: set only through
    /// [`Self::grant_network`], so the elevation surface stays auditable in
    /// one place.
    network_granted: bool,
    /// Turn-scoped grant from `request_permissions`: drop write
    /// confinement for `command`. PRIVATE: granted only
    /// through [`Self::grant_unrestricted_fs`].
    turn_unrestricted_fs: bool,
    /// Allow current-repository Git metadata writes while keeping the
    /// workspace boundary in force.
    turn_repository_git: bool,
    /// The policy an ADMITTED call executes under (PR 5). Set once by the
    /// ToolHost at admission; while present, [`Self::write_scope`] and
    /// [`Self::network_denied`] answer from it and never from the live
    /// profile or the turn flags above — those are inputs to resolution,
    /// not something a running tool may re-read.
    resolved: Option<ResolvedExecutionPolicy>,
    /// Host-fixed write root for a bounded product execution (for example a
    /// persistent Bot's workspace). It is an instance boundary: neither Full
    /// mode nor an exact-call approval may lift it.
    hard_write_root: Option<Arc<std::path::PathBuf>>,
    /// Host-fixed command read horizon. `None` keeps the product's ordinary
    /// broad-read contract; a set scope is OS-enforced and never lifted by an
    /// approval.
    read_confinement: Option<leveler_execution::ReadScope>,
    pub(crate) command_protected_roots: Vec<std::path::PathBuf>,
    /// Explicit tool allowlist for a bounded execution. `None` = unrestricted.
    allowed_tools: Option<Arc<Vec<String>>>,
    /// Explicit MCP server allowlist. `None` = unrestricted; `Some(empty)` = no MCP.
    allowed_mcp_servers: Option<Arc<Vec<String>>>,
    /// Explicit Skill allowlist. `None` = unrestricted; `Some(empty)` = no Skills.
    allowed_skills: Option<Arc<Vec<String>>>,
    /// Extra env var names scrubbed from `command` children (the
    /// configured providers' `api_key_env` names).
    pub deny_env: Arc<Vec<String>>,
    /// Max files a single edit call may touch (0 = unlimited).
    pub max_files_per_step: usize,
    /// Paths a command may modify. `None` means unrestricted.
    pub command_write_allowlist: Option<Arc<Vec<String>>>,
    /// Whether code-intelligence tools may start a language server process.
    ///
    /// A server is an external program that can run project build scripts and
    /// proc macros. A read-only review seat must not acquire that execution
    /// path by calling a tool labeled Safe, so it uses the dependency-free
    /// scan fallbacks instead. Ordinary agents keep the server.
    pub language_servers: bool,
    /// Whether this context keeps the workspace's sensitive-read checks in
    /// force even under FullAccess. A review seat may investigate the review
    /// object, but "read-only" is not a licence to read host credentials.
    pub confine_sensitive_reads: bool,
    /// The fixed historical object (commit / branch range) a review is about.
    /// When set, tools that answer from the live working tree cannot answer
    /// for the reviewed object and are refused; revision-scoped git queries
    /// are the evidence path.
    pub review_revision: Option<Arc<str>>,
    /// How many additional files a command may modify. `None` means unlimited.
    pub command_modified_files_remaining: Option<usize>,
    /// Files already counted against the run budget before this command.
    pub command_previously_modified: Arc<Vec<String>>,
    /// Paths exclusively owned by another writer. The OS write boundary
    /// excludes them before spawn, and scoped snapshots never include them.
    pub command_foreign_paths: Arc<Vec<String>>,
    /// Per-model byte budget for a single tool result (the central cap applied
    /// after every tool call). Defaults to [`crate::registry::MAX_TOOL_OUTPUT`];
    /// a model with a smaller reliable context may configure less.
    pub tool_output_budget: usize,
    /// Exact approved packages delivered to this drive. Dispatcher clones
    /// share this authority so load_skill can bind a later read call.
    skill_references: Arc<std::sync::Mutex<Vec<leveler_skills::SkillReferenceGrant>>>,
    /// Live per-admission authority check for a bounded execution whose
    /// grants can be narrowed outside the turn (Bot config/lifecycle). Shared
    /// by reference with every agent/clone of the same session.
    admission_gate: Option<Arc<dyn ToolAdmissionGate>>,
}

impl ToolPolicy {
    /// The permission profile in force RIGHT NOW. Every authorization
    /// decision goes through here, so a change the user makes mid-turn is
    /// seen by the next decision — in the main agent and in children that
    /// were delegated before the change.
    pub fn mode(&self) -> PermissionProfile {
        self.permission_profile.get()
    }

    /// The complete live permission identity (contract + tier).
    pub fn permission_state(&self) -> leveler_execution::PermissionState {
        self.permission_profile.state()
    }

    /// The effective policy for the live identity. Admission reads this, not
    /// the tier alone: v1 `assisted` and v2 `request_approval` are different
    /// contracts that deliberately share the old-Auto implementation.
    pub fn policy_kind(&self) -> leveler_execution::PolicyKind {
        self.permission_profile.policy_kind()
    }

    /// The live cell itself, for a host that owns the session's profile.
    pub fn permission_profile(&self) -> &SharedPermissionProfile {
        &self.permission_profile
    }

    /// The single Full-mode execution path. An admitted call uses frozen
    /// authority, so a later profile switch cannot widen or narrow that call.
    pub fn unrestricted_execution(&self) -> bool {
        if self.hard_write_root.is_some() {
            return false;
        }
        self.resolved.as_ref().map_or_else(
            || self.mode() == PermissionProfile::FullAccess,
            ResolvedExecutionPolicy::unrestricted_execution,
        )
    }

    /// Whether a host-fixed execution boundary is in force. Such a boundary
    /// keeps its write root, tool surface and read horizon even when the
    /// session is Full or a call was approved.
    pub fn has_hard_write_root(&self) -> bool {
        self.hard_write_root.is_some()
    }

    /// Host-fixed write root, when one is installed.
    pub fn hard_write_root(&self) -> Option<&std::path::Path> {
        self.hard_write_root
            .as_deref()
            .map(std::path::PathBuf::as_path)
    }

    /// Host-fixed command read horizon, when confined.
    pub fn read_confinement(&self) -> Option<&leveler_execution::ReadScope> {
        self.read_confinement.as_ref()
    }

    /// Explicit allowed tools, when bounded.
    pub fn allowed_tools(&self) -> Option<&[String]> {
        self.allowed_tools.as_deref().map(Vec::as_slice)
    }

    /// Explicit allowed MCP servers, when bounded.
    pub fn allowed_mcp_servers(&self) -> Option<&[String]> {
        self.allowed_mcp_servers.as_deref().map(Vec::as_slice)
    }

    /// Explicit allowed Skills, when bounded.
    pub fn allowed_skills(&self) -> Option<&[String]> {
        self.allowed_skills.as_deref().map(Vec::as_slice)
    }

    /// Refusal for a tool outside a bounded execution's allowlist. `None` means
    /// the tool is permitted to reach normal admission; an explicit approval
    /// cannot override an instance allowlist because this runs before policy
    /// resolution.
    pub fn tool_access_denied(&self, name: &str) -> Option<String> {
        if let Some(servers) = &self.allowed_mcp_servers
            && let Some(server) = name
                .strip_prefix("mcp__")
                .and_then(|rest| rest.split("__").next())
            && !servers.iter().any(|allowed| allowed == server)
        {
            return Some(format!(
                "MCP server `{server}` is outside this execution's allowed MCP scope"
            ));
        }
        if let Some(allowed) = &self.allowed_tools {
            let is_mcp = name.starts_with("mcp__");
            if is_mcp {
                // Allowed MCP itself is governed by `allowed_mcp_servers`.
                if self.allowed_mcp_servers.is_some() {
                    return None;
                }
            }
            if !allowed.iter().any(|item| item == name) {
                return Some(format!(
                    "tool `{name}` is outside this execution's allowed tool scope"
                ));
            }
        }
        None
    }

    /// Apply the installed admission gate's downward-only authority sync to the
    /// live permission cell. Called before policy resolves or re-resolves one
    /// call, so a narrowing committed after this turn started is obeyed
    /// without waiting for any event.
    pub fn apply_admission_sync(&self) {
        if let Some(gate) = &self.admission_gate {
            gate.sync_authority();
        }
    }

    /// Refusal from the live admission gate for one call, if a gate is
    /// installed and the execution's current authority no longer permits it.
    /// Callers that have not yet checked the frozen allowlists should use
    /// [`Self::admission_denied`] instead.
    pub fn admission_gate_denied(
        &self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Option<String> {
        self.admission_gate
            .as_ref()
            .and_then(|gate| gate.check(name, arguments).err())
    }

    pub async fn model_attempt_allowed(&self) -> Result<bool, String> {
        match &self.admission_gate {
            Some(gate) => gate.model_attempt_allowed().await,
            None => Ok(true),
        }
    }

    /// Recheck live external grants at the final admission boundary.
    pub async fn revalidate_grants(&self) -> Result<(), String> {
        if let Some(gate) = &self.admission_gate {
            gate.before_execution().await?;
        }
        Ok(())
    }

    /// Full structural admission check: frozen allowlists first, then the
    /// live authority gate. A refusal here cannot be lifted by Full or an
    /// approval.
    pub fn admission_denied(&self, name: &str, arguments: &serde_json::Value) -> Option<String> {
        self.tool_access_denied(name)
            .or_else(|| self.admission_gate_denied(name, arguments))
    }

    /// Whether the OS backend may skip its confinement wrapper entirely.
    ///
    /// Only the Full profile does. An exact-call approval runs sandboxed with
    /// the write fence lifted and the frozen network boundary in force.
    pub fn full_execution(&self) -> bool {
        if self.role_read_only || self.hard_write_root.is_some() {
            return false;
        }
        self.resolved.as_ref().map_or_else(
            || self.mode() == PermissionProfile::FullAccess,
            ResolvedExecutionPolicy::full_execution,
        )
    }

    /// Exact resource bindings frozen by the admission owner.
    pub fn resource_grant(&self) -> Option<&leveler_coding_grants::GrantRequest> {
        self.resolved
            .as_ref()
            .and_then(ResolvedExecutionPolicy::resource_grant)
    }

    /// True only for the exact capability and host-resolved identity admitted.
    pub fn allows_resource(
        &self,
        capability: leveler_coding_grants::Capability,
        resource: &leveler_coding_grants::ResourceIdentity,
    ) -> bool {
        self.resolved
            .as_ref()
            .is_some_and(|policy| policy.allows_resource(capability, resource))
    }

    /// Whether this execution runs with network access denied: the frozen
    /// policy of an admitted call, else no grant and either an explicit
    /// denial or a profile that does not reach the network by default. Reads
    /// the live profile, so a switch lands on the next call.
    pub fn network_denied(&self) -> bool {
        !matches!(
            self.network_scope(),
            NetworkScope::Internet | NetworkScope::Any
        )
    }

    /// The destination boundary, frozen by admission. Legacy `network_denied`
    /// means unrestricted networking is unavailable; scoped consumers must use
    /// this contract rather than converting it back to an allow-network bool.
    pub fn network_scope(&self) -> NetworkScope {
        // The frozen policy is the authority once a call is admitted, even when
        // the authorization is an exact-call consent: that consent decides the
        // write fence, not the destination. Reading the live profile first
        // would turn every approval into an Internet grant and erase an
        // explicit `--deny-network`.
        if let Some(resolved) = &self.resolved {
            return resolved.network_scope.clone();
        }
        // An explicit run-level denial is the user's own restriction; Full
        // does not undo it. A network grant remains the only way to lift it.
        if self.network_explicitly_denied() {
            return NetworkScope::None;
        }
        if self.unrestricted_execution() {
            return NetworkScope::Internet;
        }
        if self.network_granted || self.policy_kind().network_by_default() {
            // V2 Auto carries ordinary network authority, including
            // private/LAN destinations. `Internet` is the legacy scope whose
            // public-document SSRF exclusion still applies.
            if self.policy_kind() == leveler_execution::PolicyKind::EffectAuto {
                NetworkScope::Any
            } else {
                NetworkScope::Internet
            }
        } else {
            NetworkScope::Loopback
        }
    }

    /// Whether the run itself denies the network (`--deny-network`), as
    /// opposed to the profile's default. A process CodeLeveler cannot confine
    /// (an MCP server) is refused under an explicit denial; under the profile
    /// default it goes to the user like any other network use.
    pub fn network_explicitly_denied(&self) -> bool {
        self.deny_network && !self.network_granted
    }

    /// The frozen per-call policy, when this context belongs to an admitted
    /// call.
    pub fn resolved_policy(&self) -> Option<&ResolvedExecutionPolicy> {
        self.resolved.as_ref()
    }

    /// Whether this scope holds an unrestricted-filesystem grant.
    pub fn unrestricted_fs(&self) -> bool {
        self.turn_unrestricted_fs
    }

    /// The write boundary this execution runs under, read once.
    ///
    /// Replaces the predicate `mode().confines_workspace() &&
    /// !unrestricted_fs()` that `run_command` spelled out at every site, plus
    /// the separate `has_zero_write_authority()` reading; the answer is the
    /// same, it is just one answer now. Reads the live profile cell, so a
    /// mid-turn switch lands on the next call.
    pub fn write_scope(&self, workspace_root: &std::path::Path) -> WriteScope {
        // The role ceiling is not an authorization question. It is applied
        // before every grant and before the frozen admitted policy, so Full,
        // an approval and a turn grant can only exercise authority INSIDE the
        // role, never create it.
        if self.role_read_only {
            return WriteScope::None;
        }
        // A host-fixed instance boundary outranks the profile and an exact-call
        // approval: the work may use all authority inside this root, never
        // outside it.
        if let Some(root) = &self.hard_write_root {
            if self.read_only || self.has_zero_write_authority() {
                return WriteScope::None;
            }
            return WriteScope::Workspace {
                root: root.as_ref().clone(),
            };
        }
        // A frozen policy is the authority for this call. In particular an
        // approval does not rewrite a runtime safety exclusion: the admitted
        // scope already carries it, and re-deriving "unrestricted" from the
        // authorization evidence would discard it.
        if let Some(resolved) = &self.resolved {
            return resolved.write.clone();
        }
        if self.unrestricted_execution() {
            return WriteScope::Unrestricted;
        }
        // Resource ownership narrows even an elevated permission profile.
        // The host freezes this boundary before execution; post-hoc diffs are
        // observations, never a substitute for the sandbox's write authority.
        if self.read_only || self.has_zero_write_authority() {
            return WriteScope::None;
        }
        if self.command_write_allowlist.is_some() || !self.command_foreign_paths.is_empty() {
            return WriteScope::ScopedWorkspace {
                root: workspace_root.to_path_buf(),
                allowed: self
                    .command_write_allowlist
                    .as_ref()
                    .map(|paths| paths.iter().map(|p| workspace_root.join(p)).collect())
                    .unwrap_or_else(|| vec![workspace_root.to_path_buf()]),
                excluded: self
                    .command_foreign_paths
                    .iter()
                    .map(|p| workspace_root.join(p))
                    .collect(),
            };
        }
        if self.turn_unrestricted_fs {
            return WriteScope::Unrestricted;
        }
        if self.turn_repository_git {
            if self.has_zero_write_authority() {
                return WriteScope::None;
            }
            return match self.policy_kind().write_scope(workspace_root) {
                WriteScope::Workspace { root } => WriteScope::WorkspaceWithGit { root },
                scope => scope,
            };
        }
        match self.policy_kind().write_scope(workspace_root) {
            WriteScope::Workspace { .. } if self.has_zero_write_authority() => WriteScope::None,
            scope => scope,
        }
    }

    /// User-approved network grant (from `request_permissions`). The ONLY way
    /// to clear the network denial after construction.
    pub fn grant_network(&mut self) {
        self.network_granted = true;
    }

    /// User-approved filesystem elevation (from `request_permissions` or a
    /// post-approval host escape). The ONLY way to set the grant.
    pub fn grant_unrestricted_fs(&mut self) {
        self.turn_unrestricted_fs = true;
    }

    /// User-approved access to Git metadata in the current repository only.
    pub fn grant_repository_git(&mut self) {
        self.turn_repository_git = true;
    }

    /// Whether `path` (workspace-relative) is outside the live write allowlist.
    /// `None` allowlist = unrestricted. An empty allowlist is zero authority:
    /// every path is denied (late-bound child before `claim_write_scope`).
    pub fn write_path_denied(&self, path: &str) -> Option<String> {
        if self.unrestricted_execution() {
            return None;
        }
        let allow = self.command_write_allowlist.as_deref()?;
        let path = path.trim().trim_start_matches("./").trim_end_matches('/');
        if allow.iter().any(|a| {
            let a = a.trim_end_matches('/');
            !a.is_empty() && (path == a || path.starts_with(&format!("{a}/")))
        }) {
            return None;
        }
        Some(if allow.is_empty() {
            format!(
                "Edit rejected: no write scope is currently owned. Read the relevant \
                 code, then use claim_write_scope(paths) before modifying files \
                 (denied: {path})."
            )
        } else {
            format!(
                "Edit rejected: {path} is outside your claimed scope ({}). Claim it \
                 with claim_write_scope first, or stay within your scope.",
                allow.join(", ")
            )
        })
    }

    /// Zero claimed paths and not a structurally read-only overlay: a command
    /// that can mutate the workspace must not run (git-after-the-fact cannot
    /// see empty-directory removals).
    pub fn has_zero_write_authority(&self) -> bool {
        !self.unrestricted_execution()
            && self
                .command_write_allowlist
                .as_deref()
                .is_some_and(|allow| allow.is_empty())
            && !self.read_only
    }
}

impl ToolContext {
    /// Observe entry into the concrete implementation independently of its result.
    pub fn track_invocation(&mut self) -> Arc<std::sync::OnceLock<std::any::TypeId>> {
        let witness = Arc::default();
        self.invocation = Some(Arc::clone(&witness));
        witness
    }

    pub fn new(workspace: Workspace, mode: PermissionProfile) -> Self {
        let env = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        ));
        Self::with_environment(workspace, mode, env.clone())
    }

    pub fn with_environment(
        workspace: Workspace,
        mode: PermissionProfile,
        environment: Arc<leveler_core::EnvSnapshot>,
    ) -> Self {
        Self::with_optional_workspace(Some(workspace), mode, environment, false)
    }

    pub fn with_managed_workspace(
        workspace: Workspace,
        mode: PermissionProfile,
        environment: Arc<leveler_core::EnvSnapshot>,
    ) -> Self {
        Self::with_optional_workspace(Some(workspace), mode, environment, true)
    }

    /// Construct a context without any user filesystem or shell capability.
    pub fn without_workspace_with_environment(
        mode: PermissionProfile,
        environment: Arc<leveler_core::EnvSnapshot>,
    ) -> Self {
        Self::with_optional_workspace(None, mode, environment, false)
    }

    fn with_optional_workspace(
        workspace: Option<Workspace>,
        mode: PermissionProfile,
        environment: Arc<leveler_core::EnvSnapshot>,
        managed_workspace: bool,
    ) -> Self {
        let definition_trust = Arc::new(leveler_definition_trust::DefinitionTrustView::load(
            leveler_core::LevelerHome::resolve(&environment).root(),
            workspace
                .as_ref()
                .filter(|_| !managed_workspace)
                .map(Workspace::root),
        ));
        Self {
            execution: ExecutionResources {
                workspace: workspace.map(Arc::new),
                managed_workspace,
                definition_trust,
                definition_trust_authorizer: None,
                runner: Arc::new(CommandRunner::with_environment(environment.clone())),
                environment,
                checkpoint: Arc::new(Checkpoint::new()),
                file_state: Arc::new(FileStateTracker::default()),
                command_gate: Arc::new(tokio::sync::Mutex::new(())),
                output_lease: None,
                memory: None,
                memory_index: None,
                memory_pending: None,
                recall_brief: None,
                secret_vault: None,
                media_store: None,
            },
            policy: ToolPolicy {
                permission_profile: SharedPermissionProfile::new(mode),
                read_only: false,
                plan_mode: false,
                role_read_only: false,
                review_object_workspace: false,
                deny_network: false,
                network_granted: false,
                turn_unrestricted_fs: false,
                turn_repository_git: false,
                resolved: None,
                hard_write_root: None,
                read_confinement: None,
                command_protected_roots: Vec::new(),
                allowed_tools: None,
                allowed_mcp_servers: None,
                allowed_skills: None,
                deny_env: Arc::new(Vec::new()),
                max_files_per_step: 0,
                command_write_allowlist: None,
                language_servers: true,
                confine_sensitive_reads: false,
                review_revision: None,
                command_modified_files_remaining: None,
                command_previously_modified: Arc::new(Vec::new()),
                command_foreign_paths: Arc::new(Vec::new()),
                tool_output_budget: crate::registry::MAX_TOOL_OUTPUT,
                skill_references: Arc::default(),
                admission_gate: None,
            },
            session_scope: None,
            browser_scope: None,
            tool_call_scope: None,
            background_goal: None,
            writer_scope: None,
            command_lease: None,
            output: None,
            yield_now: None,
            network_trace: None,
            invocation: None,
        }
    }

    /// A structural execution prerequisite, independent of mutable grants.
    /// Admit every definition for a test context. Compiled only for test
    /// builds; production constructs the view from the real store and never
    /// calls this.
    #[cfg(any(test, feature = "test-support"))]
    pub fn trust_all_definitions_for_tests(mut self) -> Self {
        self.execution.definition_trust =
            Arc::new(leveler_definition_trust::DefinitionTrustView::trust_everything_for_tests());
        self
    }

    /// Attach the session's allowances and FullAccess baseline to this
    /// execution's frozen trust view.
    ///
    /// Stored on the view, not the view's `Arc`, so every tool of the turn
    /// reads the session decisions while the persistent store stays frozen.
    pub fn with_session_definition_trust(
        mut self,
        session: Arc<leveler_definition_trust::SessionDefinitionTrust>,
    ) -> Self {
        let view = (*self.execution.definition_trust)
            .clone()
            .with_session(session);
        self.execution.definition_trust = Arc::new(view);
        self
    }

    /// Attach the host's human approval surface for untrusted definitions.
    pub fn with_definition_trust_authorizer(
        mut self,
        authorizer: Arc<dyn crate::definition_trust::DefinitionTrustAuthorizer>,
    ) -> Self {
        self.execution.definition_trust_authorizer = Some(authorizer);
        self
    }

    pub fn definition_trust_authorizer(
        &self,
    ) -> Option<&Arc<dyn crate::definition_trust::DefinitionTrustAuthorizer>> {
        self.execution.definition_trust_authorizer.as_ref()
    }

    pub fn require_workspace(&self) -> Result<&Workspace, ToolError> {
        self.execution
            .workspace
            .as_deref()
            .ok_or(ToolError::WorkspaceUnavailable)
    }

    /// Workspace access carrying this call's frozen host authority.
    pub fn execution_workspace(&self) -> Result<Workspace, ToolError> {
        Ok(self
            .require_workspace()?
            .clone()
            .with_unrestricted_access(
                self.policy.unrestricted_execution() && !self.policy.confine_sensitive_reads,
            )
            .with_resource_bindings(
                self.policy
                    .resource_grant()
                    .map(|request| request.bindings.clone())
                    .unwrap_or_default(),
            ))
    }

    /// A host-fixed read horizon (for example a persistent Bot's workspace
    /// plus its authorized MindSpace roots) applies to file-reading tools, not
    /// only shell commands. The path is resolved through the workspace first
    /// so a symlink is judged by its real target.
    pub fn read_scope_denied(&self, input: &str) -> Option<String> {
        let scope = self.policy.read_confinement()?;
        if !scope.is_confined() {
            return None;
        }
        let workspace = self.execution_workspace().ok()?;
        let resolved = workspace.resolve_for_read(input).ok()?;
        let allowed = scope.roots().iter().any(|root| {
            let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            resolved.starts_with(root)
        });
        if allowed {
            None
        } else {
            Some(format!(
                "`{input}` is outside this execution's authorized read scope"
            ))
        }
    }

    /// Preserve ownership fences except for an exact admitted filesystem write.
    pub fn write_path_denied(&self, path: &str) -> Option<String> {
        self.mutation_path_denied(path, leveler_coding_grants::Capability::FilesystemWrite)
    }

    /// Preserve ownership except for this exact admitted mutation capability.
    pub fn mutation_path_denied(
        &self,
        path: &str,
        capability: leveler_coding_grants::Capability,
    ) -> Option<String> {
        // The trust stores are not ordinary external files. An exact-call
        // resource grant may admit an external path, but it must never let a
        // tool author a fake approval record or snapshot. The human approval
        // surface is `leveler trust`; a file write is not that decision.
        if let Some(denied) = self.security_control_write_denied(path) {
            return Some(denied);
        }
        if self.execution_workspace().is_ok_and(|workspace| {
            workspace.allows_resource_path(capability, std::path::Path::new(path))
        }) {
            return None;
        }
        self.policy.write_path_denied(path)
    }

    /// Whether `path` names one of the trust controls themselves. Reads stay
    /// allowed; admission depends on the bytes, not on who may read them.
    pub(crate) fn security_control_write_denied(&self, path: &str) -> Option<String> {
        if self.policy.unrestricted_execution() {
            return None;
        }
        let home = leveler_core::LevelerHome::resolve(&self.execution.environment)
            .root()
            .to_path_buf();
        let raw = std::path::Path::new(path);
        // A control path is checked even when the workspace cannot be
        // resolved: a relative spelling is resolved against the process cwd
        // rather than skipping the guard (fail closed).
        let absolute = if raw.is_absolute() {
            raw.to_path_buf()
        } else if let Ok(workspace) = self.execution_workspace() {
            workspace.root().join(raw)
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(raw))
                .unwrap_or_else(|_| raw.to_path_buf())
        };
        if leveler_definition_trust::is_trust_store_path(&home, &absolute) {
            return Some(format!(
                "`{path}` is the definition trust store, a security control. Approve \
                 definitions with `leveler trust`; file tools cannot write this path."
            ));
        }
        if leveler_definition_trust::is_runtime_control_path(&home, &absolute) {
            return Some(format!(
                "`{path}` is or contains the runtime control namespace, a security control. \
                 File tools cannot write or replace its socket, lock or credential."
            ));
        }
        if leveler_definition_trust::is_host_security_config_path(&home, &absolute) {
            return Some(format!(
                "`{path}` is a host-authored security control (hooks or permission rules). \
                 A file tool cannot author authority that is applied to later work; \
                 edit it as the user with `leveler hooks`/`leveler permissions`."
            ));
        }
        if leveler_definition_trust::is_host_credential_store_path(&home, &absolute) {
            return Some(format!(
                "`{path}` is the host credential store, a security control. \
                 File tools cannot write delivered credentials."
            ));
        }
        if same_path(&absolute, &leveler_execution::trust_store_path(&home)) {
            return Some(format!(
                "`{path}` is the in-repo configuration trust store, a security control. \
                 Use `leveler trust`; file tools cannot write this path."
            ));
        }
        None
    }

    /// Whether `path` names a runtime control a sandboxed agent must not read.
    ///
    /// The daemon's access token lives beside its Unix socket. A tool that read
    /// it would let the model authenticate to the trusted-local runtime as the
    /// user, so this refusal is independent of any filesystem resource grant.
    /// FullAccess keeps its documented authority: that mode is the user opting
    /// out of the restricted-execution threat model.
    pub(crate) fn security_control_read_denied(&self, path: &str) -> Option<String> {
        if self.policy.unrestricted_execution() {
            return None;
        }
        let home = leveler_core::LevelerHome::resolve(&self.execution.environment)
            .root()
            .to_path_buf();
        let raw = std::path::Path::new(path);
        let absolute = if raw.is_absolute() {
            raw.to_path_buf()
        } else if let Ok(workspace) = self.execution_workspace() {
            workspace.root().join(raw)
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(raw))
                .unwrap_or_else(|_| raw.to_path_buf())
        };
        if leveler_definition_trust::is_runtime_control_path(&home, &absolute) {
            return Some(format!(
                "`{path}` is or contains the runtime control namespace. \
                 Reading it recursively could expose the trusted-local daemon credential; \
                 file tools cannot read this path."
            ));
        }
        if leveler_definition_trust::is_host_credential_store_path(&home, &absolute) {
            return Some(format!(
                "`{path}` is the host credential store. Values there were delivered to a \
                 specific session; file tools cannot read them across sessions."
            ));
        }
        None
    }

    /// Create a fresh set of reference bindings for one drive.
    pub fn with_skill_references(
        mut self,
        grants: Vec<leveler_skills::SkillReferenceGrant>,
    ) -> Self {
        self.policy.skill_references = Arc::new(std::sync::Mutex::new(grants));
        self
    }

    pub fn bind_skill_references(&self, grant: leveler_skills::SkillReferenceGrant) {
        if let Ok(mut grants) = self.policy.skill_references.lock() {
            grants.retain(|existing| existing != &grant);
            grants.push(grant);
        }
    }

    pub(crate) fn skill_reference_for_path(
        &self,
        path: &str,
    ) -> Option<(leveler_skills::SkillReferenceGrant, String)> {
        let raw = std::path::Path::new(path);
        let absolute;
        let path = if raw.is_absolute() {
            raw
        } else {
            absolute = self.execution.workspace.as_ref()?.root().join(raw);
            &absolute
        };
        let grants = self.policy.skill_references.lock().ok()?;
        if grants.is_empty() {
            return None;
        }
        let canonical = path.canonicalize().ok();
        grants.iter().rev().find_map(|grant| {
            grant
                .reference_for_path(path)
                .or_else(|| grant.reference_for_path(canonical.as_deref()?))
                .map(|reference| (grant.clone(), reference.to_owned()))
        })
    }

    /// Whether `path` is skill instruction content that may only be admitted
    /// through the approval-bound package loader.
    ///
    /// `SKILL.md` and everything under a skill's `references/` tree are what the
    /// trust approval binds. Reading them by path would hand the model bytes
    /// that were not re-checked against the package digest, and would turn an
    /// approved procedure into an unverified second-level read. `read`
    /// handles references bound to a delivered package separately. Scripts and assets stay ordinary tool
    /// resources; they are not instruction content.
    pub(crate) fn skill_content_read_denied(&self, path: &str) -> Option<String> {
        if self.policy.unrestricted_execution() {
            return None;
        }
        let workspace = self.execution_workspace().ok();
        let raw = std::path::Path::new(path);
        let absolute = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            workspace.as_ref()?.root().join(raw)
        };
        let canonical = absolute.canonicalize().unwrap_or(absolute);
        let environment = &self.execution.environment;
        let project_root = workspace
            .as_ref()
            .map(|workspace| workspace.root().to_path_buf())
            .unwrap_or_default();
        let roots = leveler_skills::SkillRoots::for_project_in(&project_root, &|key| {
            environment.var_os(key)
        });
        // Windows path identity is case-insensitive. Fold both sides for the
        // containment test so a differently-cased spelling cannot slip past
        // the reference guard.
        let fold = |path: &std::path::Path| {
            // Windows and the default macOS filesystems are case-insensitive.
            // Fold for containment so a different casing cannot name the same
            // skill file while slipping past the guard.
            if cfg!(any(windows, target_os = "macos")) {
                std::path::PathBuf::from(path.to_string_lossy().to_lowercase())
            } else {
                path.to_path_buf()
            }
        };
        let canonical = fold(&canonical);
        for root in roots.roots() {
            let Ok(base) = root.dir.canonicalize() else {
                continue;
            };
            let base = fold(&base);
            let Ok(relative) = canonical.strip_prefix(&base) else {
                continue;
            };
            let mut components = relative.components();
            let Some(skill) = components.next() else {
                continue;
            };
            let Some(skill) = skill.as_os_str().to_str() else {
                continue;
            };
            if skill.is_empty() {
                continue;
            }
            let file = components
                .next()
                .and_then(|part| part.as_os_str().to_str())
                .map(|name| {
                    if cfg!(any(windows, target_os = "macos")) {
                        name.to_lowercase()
                    } else {
                        name.to_string()
                    }
                });
            if file.as_deref() == Some("references")
                || file.as_deref() == Some("SKILL.md")
                || (cfg!(any(windows, target_os = "macos")) && file.as_deref() == Some("skill.md"))
            {
                return Some(format!(
                    "`{path}` is approval-bound skill instruction content. Read the skill by \
                     name with `load_skill`, or invoke it explicitly. If `load_skill` is not on \
                     your tool surface, enable the `skills` capability first \
                     (capability(action=\"enable\", id=\"skills\")), then load the skill. Only \
                     reference files listed in the loaded skill can be read through `read`."
                ));
            }
        }
        None
    }

    /// Point this context at a permission profile the SESSION owns, instead
    /// of the private cell the constructor made.
    ///
    /// This is what makes a permission change reach a turn that is already
    /// running: the host holds the cell, the turn holds a reference, and
    /// `ToolContext` is cloned into every child — so one write is seen by the
    /// whole agent tree at its next authorization decision, with nothing to
    /// broadcast and nothing to restart.
    pub fn with_permission_profile(mut self, profile: SharedPermissionProfile) -> Self {
        self.policy.permission_profile = profile;
        self
    }

    /// Freeze this context to one admitted call's policy (PR 5). The ToolHost
    /// is the only caller; a tool never widens its own policy.
    pub fn with_resolved_policy(mut self, resolved: ResolvedExecutionPolicy) -> Self {
        if resolved.unrestricted_execution() && !self.policy.has_hard_write_root() {
            self.policy.read_only = false;
            self.policy.command_write_allowlist = None;
            self.policy.command_foreign_paths = Arc::new(Vec::new());
            self.policy.command_modified_files_remaining = None;
            self.policy.max_files_per_step = 0;
        }
        self.policy.resolved = Some(resolved);
        self
    }

    /// Bind this context to a session identity (browser page/ref isolation).
    pub fn with_session_scope(mut self, scope: impl Into<Arc<str>>) -> Self {
        self.session_scope = Some(scope.into());
        self
    }

    /// Bind this context to its own browser usage scope (Agent identity).
    pub fn with_browser_scope(mut self, scope: impl Into<Arc<str>>) -> Self {
        self.browser_scope = Some(scope.into());
        self
    }

    /// Attach the runtime's credential custody. Broker tools resolve values
    /// through this handle; without it they refuse.
    pub fn with_secret_vault(
        mut self,
        vault: Arc<leveler_execution::secret_vault::SecretVault>,
    ) -> Self {
        self.execution.secret_vault = Some(vault);
        self
    }

    /// Attach the host memory policy for ordinary file-tool routing.
    pub fn with_memory(mut self, memory: crate::memory_access::MemoryAccessResource) -> Self {
        self.execution.memory = Some(memory);
        self
    }

    /// Attach the runtime's content-addressed image store. Tool-returned
    /// images are archived here so a client can reopen them by hash; a context
    /// without one still lets the model see an image, it just cannot show it
    /// back to a person later.
    pub fn with_media_store(mut self, store: Arc<leveler_media::MediaStore>) -> Self {
        self.execution.media_store = Some(store);
        self
    }

    /// The image store this execution archives tool images into, when one was
    /// attached.
    pub fn media_store(&self) -> Option<&Arc<leveler_media::MediaStore>> {
        self.execution.media_store.as_ref()
    }

    /// Install a host-fixed execution boundary for a bounded product actor.
    /// It cannot be lifted by a permission profile or an exact-call approval.
    pub fn with_hard_write_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.policy.hard_write_root = Some(Arc::new(root.into()));
        self
    }

    /// Install a host-fixed command read horizon.
    pub fn with_read_confinement(mut self, scope: leveler_execution::ReadScope) -> Self {
        self.policy.read_confinement = Some(scope);
        self
    }

    /// Restrict confined processes to paths that do not need a host-mediated
    /// access decision. File tools continue to consult the resource policy.
    pub fn with_command_protected_roots(mut self, roots: Vec<std::path::PathBuf>) -> Self {
        self.policy.command_protected_roots = roots;
        self
    }

    /// Install explicit tool, MCP and Skill allowlists for a bounded execution.
    pub fn with_tool_allowlists(
        mut self,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
        skills: Vec<String>,
    ) -> Self {
        self.policy.allowed_tools = Some(Arc::new(tools));
        self.policy.allowed_mcp_servers = Some(Arc::new(mcp_servers));
        self.policy.allowed_skills = Some(Arc::new(skills));
        self
    }

    /// Install a live per-admission authority gate for a bounded execution
    /// whose grants can be narrowed while this turn runs. Inherited by every
    /// clone and delegated child of the same execution.
    pub fn with_admission_gate(mut self, gate: Arc<dyn ToolAdmissionGate>) -> Self {
        self.policy.admission_gate = Some(gate);
        self
    }

    /// Attach the pre-rendered memory index for this turn's prompt.
    pub fn with_memory_index(mut self, index: Arc<str>) -> Self {
        self.execution.memory_index = Some(index);
        self
    }

    /// The memory index this turn was composed with, if memory is exposed.
    pub fn memory_index(&self) -> Option<&Arc<str>> {
        self.execution.memory_index.as_ref()
    }

    /// Attach the pending-observation section that trails the request while
    /// the stable memory index stays in the cached leading prefix.
    pub fn with_memory_pending(mut self, pending: Arc<str>) -> Self {
        self.execution.memory_pending = Some(pending);
        self
    }

    /// Pending memory observations for this request, when any exist.
    pub fn memory_pending(&self) -> Option<&Arc<str>> {
        self.execution.memory_pending.as_ref()
    }

    /// Attach the query-dependent knowledge recall brief for this turn.
    pub fn with_recall_brief(mut self, brief: Arc<str>) -> Self {
        self.execution.recall_brief = Some(brief);
        self
    }

    /// The query-dependent recall brief this turn was composed with.
    pub fn recall_brief(&self) -> Option<&Arc<str>> {
        self.execution.recall_brief.as_ref()
    }

    /// Attach this call's attention signal. The host stamps this from the
    /// steering source; a tool never creates one on its own.
    pub fn with_yield_now(mut self, yield_now: CancellationToken) -> Self {
        self.yield_now = Some(yield_now);
        self
    }

    /// Bind this context to one dispatched tool call. The host stamps this;
    /// a tool never takes the identity from its own arguments.
    pub fn with_tool_call_scope(mut self, call: impl Into<Arc<str>>) -> Self {
        self.tool_call_scope = Some(call.into());
        self
    }

    /// The session scope for capability isolation, defaulting to a shared scope
    /// when this context has no session identity.
    pub fn session_scope(&self) -> &str {
        self.session_scope.as_deref().unwrap_or("default")
    }

    /// The browser usage scope for this call: a child's own Agent identity,
    /// otherwise the session scope.
    pub fn browser_scope(&self) -> &str {
        self.browser_scope
            .as_deref()
            .or(self.session_scope.as_deref())
            .unwrap_or("default")
    }

    /// Carry the host admission lease through this one call.
    pub fn with_command_lease(mut self, lease: tokio::sync::OwnedMutexGuard<()>) -> Self {
        self.command_lease = Some(Arc::new(lease));
        self
    }

    pub fn with_writer_scope(mut self, writer: impl Into<Arc<str>>) -> Self {
        self.writer_scope = Some(writer.into());
        self
    }

    pub fn writer_scope(&self) -> &str {
        self.writer_scope.as_deref().unwrap_or("parent")
    }

    /// Force Safe-only tools and remove filesystem write authority.
    pub fn with_read_only(mut self, on: bool) -> Self {
        self.policy.read_only = on;
        self
    }

    /// Mark this context as an explicit Plan collaboration turn. This is a
    /// structural phase boundary, not a permission overlay: non-Safe tools are
    /// denied even under Full or an auto-approver until the user authorizes
    /// implementation and the session transitions to Chat.
    pub fn with_plan_mode(mut self, on: bool) -> Self {
        self.policy.plan_mode = on;
        self
    }

    /// Apply the host's structural role ceiling. This is a role fact, not a
    /// model argument: once set, no profile switch, approval or turn grant can
    /// give the context filesystem write authority.
    pub fn with_role_read_only(mut self, read_only: bool) -> Self {
        self.policy.role_read_only = read_only;
        self
    }

    /// Mark this execution's workspace as the materialized review object. The
    /// host that prepared it is the only producer.
    pub fn with_review_object_workspace(mut self, materialized: bool) -> Self {
        self.policy.review_object_workspace = materialized;
        self
    }

    pub fn role_read_only(&self) -> bool {
        self.policy.role_read_only
    }

    pub fn review_object_workspace(&self) -> bool {
        self.policy.review_object_workspace
    }

    /// Enable network sandboxing for `command` processes.
    pub fn with_sandbox(mut self, deny_network: bool) -> Self {
        self.policy.deny_network = deny_network;
        self
    }

    /// Env var names to scrub from `command` children, on top of the
    /// built-in denylist and secret-suffix patterns.
    pub fn with_deny_env(mut self, names: Vec<String>) -> Self {
        self.policy.deny_env = Arc::new(names);
        self
    }

    /// Constrain command-driven workspace mutations. Violations are rolled
    /// back to the pre-command snapshot by `command`.
    /// [`ToolPolicy::write_scope`] anchored on this context's workspace.
    pub fn write_scope(&self) -> WriteScope {
        match &self.execution.workspace {
            Some(workspace) => self.policy.write_scope(workspace.root()),
            None => WriteScope::None,
        }
    }

    pub fn with_command_write_constraints(
        mut self,
        allowlist: Option<Vec<String>>,
        modified_files_remaining: Option<usize>,
        previously_modified: Vec<String>,
    ) -> Self {
        self.policy.command_write_allowlist = allowlist.map(Arc::new);
        self.policy.command_modified_files_remaining = modified_files_remaining;
        self.policy.command_previously_modified = Arc::new(previously_modified);
        self
    }

    /// Paths another agent exclusively owns for the duration of this call.
    /// Disable language-server processes for this context. Code-intelligence
    /// tools fall back to their in-process scan paths; a tool that needs a
    /// server reports the capability as unavailable instead of starting one.
    pub fn without_language_servers(mut self) -> Self {
        self.policy.language_servers = false;
        self
    }

    pub fn language_servers_enabled(&self) -> bool {
        self.policy.language_servers
    }

    /// Bind this context to a fixed historical review object. The value is the
    /// user-facing revision label (`<sha>` or `<base>...<head>`), used in
    /// refusals so the model knows which object the live tools cannot answer
    /// for.
    pub fn with_review_revision(mut self, revision: impl Into<Arc<str>>) -> Self {
        self.policy.review_revision = Some(revision.into());
        self
    }

    pub fn review_revision(&self) -> Option<&str> {
        self.policy.review_revision.as_deref()
    }

    /// Keep sensitive paths (`.ssh`, `.aws`, `.env`, credentials) denied even
    /// when the session runs with Full access.
    pub fn with_confined_sensitive_reads(mut self) -> Self {
        self.policy.confine_sensitive_reads = true;
        self
    }

    /// Keep path-based read tools inside the workspace. The review and its
    /// investigation children use this: their object is the reviewed
    /// workspace, not the host filesystem. The ordinary agent keeps its
    /// absolute-read contract.
    pub fn with_workspace_confined_reads(mut self) -> Self {
        if let Some(workspace) = &self.execution.workspace {
            self.execution.workspace = Some(std::sync::Arc::new(
                workspace.as_ref().clone().with_read_confinement(true),
            ));
        }
        self
    }

    pub fn with_foreign_owned_paths(mut self, paths: Vec<String>) -> Self {
        self.policy.command_foreign_paths = Arc::new(paths);
        self
    }

    /// Apply the model-policy per-step file cap (spec §17).
    pub fn with_policy_limits(mut self, max_files_per_step: usize) -> Self {
        self.policy.max_files_per_step = max_files_per_step;
        self
    }

    /// Bound the model-facing size of each result in THIS batch.
    ///
    /// The static per-model ceiling says how large one result may be. When
    /// the remaining room to the hard context capacity is smaller than that,
    /// the caller passes the smaller figure here so a single result cannot
    /// crowd the task anchor and the evidence out of the window. This is a
    /// mechanical budget, not a permission: it never widens what a tool may
    /// do, only how much of its output is shown inline.
    pub fn with_tool_output_budget(mut self, budget: usize) -> Self {
        self.policy.tool_output_budget = budget;
        self
    }
}

/// The result of a tool invocation. `is_error` tells the agent loop to present
/// this to the model as a failure it should react to (vs. infrastructure errors,
/// which surface as [`ToolError`]).
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    pub metadata: serde_json::Value,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            metadata: serde_json::Value::Null,
        }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            metadata: serde_json::Value::Null,
        }
    }

    pub fn with_metadata(mut self, metadata: serde_json::Value) -> Self {
        self.metadata = metadata;
        self
    }
}

/// Infrastructure-level tool errors (as opposed to model-visible failures, which
/// are returned as [`ToolOutput`] with `is_error = true`).
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("workspace capability unavailable: this session has no primary workspace")]
    WorkspaceUnavailable,
    #[error("unknown tool `{0}`")]
    NotFound(String),
    #[error("invalid arguments for `{tool}`: {message}")]
    InvalidArguments { tool: String, message: String },
    #[error("tool `{tool}` is not permitted in {mode:?} mode (risk {risk:?})")]
    NotPermitted {
        tool: String,
        mode: PermissionProfile,
        risk: RiskLevel,
    },
    #[error("workspace error: {0}")]
    Workspace(#[from] WorkspaceError),
    #[error("process error: {0}")]
    Process(#[from] ProcessError),
    #[error("io error: {0}")]
    Io(String),
}

/// How a registered tool may share its model round with other calls.
///
/// The class is a mechanical property of the tool's declaration, read by the
/// executor. It never depends on the model's words, the arguments or the
/// configured provider limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParallelClass {
    /// Runs in call order; the next call starts only after this one returns.
    Serial,
    /// Pure local read: may overlap other reads; admission is durable only as
    /// far as the shared announcement barrier, because there is no external
    /// effect to lose.
    ReadOnly,
    /// An external request: admitted serially and durably, then allowed to
    /// overlap other network calls under the runtime's network bound.
    Network,
}

/// A tool the model can call. Implementations must be stateless (or internally
/// synchronized) since one instance is shared across the process.
#[async_trait]
pub trait Tool: Send + Sync + std::any::Any {
    /// The stable tool name exposed to the model. Borrowed from the tool
    /// instance so runtime-discovered tools (MCP, future extensions) can own
    /// their metadata; built-ins keep returning `&'static str` literals.
    fn name(&self) -> &str;

    /// A concise description for the model. Same ownership contract as
    /// [`Self::name`].
    fn description(&self) -> &str;

    /// Whether this implementation requires a user-selected directory.
    /// Unknown/external tools fail closed; independent capabilities opt out.
    fn requires_workspace(&self) -> bool {
        true
    }

    /// The JSON Schema for this tool's arguments.
    fn input_schema(&self) -> serde_json::Value;

    /// Repair a narrow, known-compatible argument shape before schema
    /// validation. The normalized value is still validated against
    /// [`Self::input_schema`]; implementations must not use this to weaken the
    /// tool's argument contract.
    fn normalize_input(&self, input: serde_json::Value) -> serde_json::Value {
        input
    }

    /// Phrase the refusal for a structurally invalid call, in this tool's
    /// own vocabulary. Consulted by the registry ONLY after schema validation
    /// has already rejected the input — returning `Some` replaces the bare
    /// schema error with actionable guidance; `None` (the default) lets the
    /// schema error surface as-is.
    ///
    /// Implementations must never execute anything and never repair the
    /// input: the call is refused either way, this only decides the wording.
    fn invalid_input_guidance(&self, _input: &serde_json::Value) -> Option<String> {
        None
    }

    /// The risk class of this tool.
    fn risk(&self) -> RiskLevel;

    /// Typed MCP annotations, when this tool is an MCP proxy. Only
    /// `destructive_hint` may raise friction in the effect-oriented Auto; a
    /// server cannot lower a boundary by omitting or falsifying it.
    fn mcp_annotations(&self) -> Option<leveler_execution::McpAnnotations> {
        None
    }

    /// Mechanical preflight for an action that needs explicit consent in Auto.
    /// It is evaluated only at admission; an approved call bypasses the guard.
    fn approval_reason(
        &self,
        _input: &serde_json::Value,
        _context: &ToolContext,
    ) -> Option<String> {
        None
    }

    /// Async preflight for runtime-owned resources such as an existing task.
    async fn admission_reason(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Option<String> {
        self.approval_reason(input, context)
    }

    /// Commands resolve approval from the same typed input used at execution.
    async fn command_grant_request(
        &self,
        _input: &serde_json::Value,
        _context: &ToolContext,
    ) -> Result<Option<leveler_coding_grants::GrantRequest>, String> {
        Ok(None)
    }

    /// Host-resolved capability bindings for reusable approval of this action.
    async fn grant_bindings(
        &self,
        _input: &serde_json::Value,
        _context: &ToolContext,
    ) -> Result<Option<Vec<leveler_coding_grants::GrantBinding>>, String> {
        Ok(None)
    }

    /// Optional destination evidence for admission. It does not grant access:
    /// the execution broker must resolve, validate and pin the actual socket.
    /// Opaque clients (browsers/MCP) cannot claim one URL bounds their traffic.
    async fn network_resource(
        &self,
        _input: &serde_json::Value,
    ) -> Result<Option<leveler_execution::NetworkResource>, String> {
        Ok(None)
    }

    /// An external catalog (an MCP server) reported that its tool list changed.
    /// The host rebuilds that server before the next turn. Default is false.
    fn catalog_changed(&self) -> bool {
        false
    }

    /// Whether this tool is a pure, read-only lookup that is safe to run
    /// concurrently with other parallel-safe tools requested in the same round.
    /// Defaults to `false` (serialized). Any tool with side effects — edits,
    /// commands, plan updates, checkpoints — MUST leave this `false` so the
    /// executor keeps running it in order.
    fn supports_parallel(&self) -> bool {
        false
    }

    /// Whether this tool may overlap other independent calls from the same
    /// round even though it performs an external network request.
    ///
    /// This is deliberately separate from [`Self::supports_parallel`]. That
    /// declaration says "no write, no process, no external call", which is
    /// what lets admission skip its second durable barrier. A web request has
    /// an external effect (it leaves the process, can consume a quota and can
    /// be billed), so its admission record — including the approval that
    /// authorized it — must be durable before the request is sent. Its overlap
    /// is bounded by the runtime's network limit, not just the local batch
    /// width.
    ///
    /// A tool that returns `true` must be safe to overlap with other calls of
    /// the same class: no workspace mutation, no shared mutable state, its own
    /// cancellation and timeout, and a result keyed by `tool_call_id`.
    fn supports_network_parallel(&self) -> bool {
        false
    }

    /// Whether this tool edits workspace files through its own arguments (a
    /// patch, a replacement), as opposed to a command that happens to write.
    ///
    /// The agent loop reads this instead of matching on tool names, so it
    /// charges the per-step file budget, records a mutation on the evidence
    /// ledger, and re-fingerprints touched files for any such tool — including
    /// ones registered outside this crate.
    fn mutates_files(&self) -> bool {
        false
    }

    /// Whether this call blocks on external asynchronous work (a wait).
    ///
    /// A repeated identical wait is a legitimate observation of work the agent
    /// does not control, not a no-progress loop. The agent loop reads this by
    /// the call's own structured arguments; no tool output or model prose is
    /// inspected.
    fn is_external_wait(&self, _input: &serde_json::Value) -> bool {
        false
    }

    /// Whether this tool executes a shell command.
    ///
    /// The agent loop reads this instead of matching on tool names, so command
    /// budgets, verification detection, and the failing-command stagnation
    /// signal apply to any command-executing tool.
    fn runs_command(&self) -> bool {
        false
    }

    /// Whether an approval for one call of this tool must bind to that exact
    /// argument vector: no "always" rule, no reuse for another target.
    ///
    /// Tools whose arguments name a specific resource whose authority cannot
    /// be expressed in the durable rule language declare this. Today that is
    /// the credential broker: approving `secret_apply` for one captured
    /// reference and one target must not become a standing authorization for
    /// every later credential use.
    fn exact_call_consent(&self) -> bool {
        false
    }

    /// Whether re-running this call after a crash, with the same arguments, is
    /// guaranteed to have no external effect beyond what the first (possibly
    /// completed) attempt already had.
    ///
    /// **Defaults to `false`, and that default is the safe one.** Crash
    /// recovery may auto-replay a tool ONLY when this is `true`; everything
    /// else stops for human reconciliation.
    ///
    /// This is deliberately NOT derived from [`Self::risk`]. `RiskLevel::Safe`
    /// answers "does this need approval", and it admits side effects:
    /// `create_checkpoint` resets the rollback baseline and `wait_task` can
    /// restore a workspace snapshot, yet both are Safe. Replaying either after
    /// a crash would silently undo work. Only a tool that reads and returns —
    /// with no write, no process, no external call — may set this.
    fn replay_is_side_effect_free(&self) -> bool {
        false
    }

    /// Whether crash recovery may close an interrupted call of this tool
    /// WITHOUT human confirmation, by recording that it was not replayed.
    ///
    /// A different question from [`Self::replay_is_side_effect_free`]: that one
    /// answers "re-running is harmless", this one answers "NOT re-running is
    /// harmless". An observer that only reads runtime state is the second kind:
    /// the crash destroyed the tool's ANSWER, the state it would have read is
    /// still there, and the model can ask again. Halting a whole session to
    /// reconcile that protects nothing and makes the session unusable.
    ///
    /// Stays `false` for anything whose interrupted call may leave a workspace,
    /// process or external effect unresolved: those need a person.
    fn recovery_is_skippable(&self) -> bool {
        false
    }

    /// Execute the tool with already-schema-validated arguments.
    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError>;
}

/// A host-owned source of tools that can appear AFTER a turn's model surface
/// was composed.
///
/// The ordinary case is an external catalog (an MCP server) that is not up when
/// the turn starts and comes up while the turn runs — one user request can be
/// thirty minutes long, so "next turn" is not a recovery path the user asked
/// for. The agent asks this source once per model request; a source must be
/// cheap when nothing changed and must not reconnect anything on its own
/// schedule (backoff belongs to the source, and only the agent's cadence drives
/// it).
///
/// The MCP source reports the complete current `mcp__` catalog, including
/// the opening handles. Omission retracts a proxy and a reconnect replaces
/// its handle. Other tools are incremental and cannot shadow built-ins.
/// Returning a tool here does not grant it: the caller applies its own
/// capability/permission filtering and de-duplicates by name.
#[async_trait]
pub trait ToolDiscovery: Send + Sync {
    async fn discovered(&self) -> Vec<Arc<dyn Tool>>;
}

#[cfg(test)]
mod write_scope_tests {
    use super::*;
    use leveler_execution::WriteScope;

    fn ctx(mode: PermissionProfile) -> (ToolContext, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        (ToolContext::new(ws, mode), dir)
    }

    /// PR 1. `ToolPolicy::write_scope` is the single reading of what today is
    /// spelled three times in `run_command` as
    /// `mode().confines_workspace() && !unrestricted_fs()` plus a separate
    /// `has_zero_write_authority()`. Every row here pins a behavior that
    /// already exists.
    #[test]
    fn assisted_confines_writes_to_the_workspace() {
        let (c, _d) = ctx(PermissionProfile::Assisted);
        let root = c.require_workspace().unwrap().root().to_path_buf();
        assert_eq!(c.write_scope(), WriteScope::Workspace { root });
    }

    #[test]
    fn full_access_is_unrestricted() {
        let (c, _d) = ctx(PermissionProfile::FullAccess);
        assert_eq!(c.write_scope(), WriteScope::Unrestricted);
    }

    /// V2 request-approval is the old Auto (workspace fence); V2 assisted is
    /// the effect-oriented Auto (no fence). The tier name alone is ambiguous,
    /// so this table passes the contract.
    #[test]
    fn the_v2_tiers_map_to_the_intended_write_boundary() {
        use leveler_execution::{PermissionContract, SharedPermissionProfile};
        let (c, _d) = ctx(PermissionProfile::Assisted);
        let root = c.require_workspace().unwrap().root().to_path_buf();
        let effect = c
            .clone()
            .with_permission_profile(SharedPermissionProfile::new_with_contract(
                PermissionContract::V2,
                PermissionProfile::Assisted,
            ));
        assert_eq!(effect.write_scope(), WriteScope::Unrestricted);

        let first_tier = c.with_permission_profile(SharedPermissionProfile::new_with_contract(
            PermissionContract::V2,
            PermissionProfile::RequestApproval,
        ));
        assert_eq!(first_tier.write_scope(), WriteScope::Workspace { root });
    }

    /// Ownership narrows even the effect-oriented Auto: a delegated claim is
    /// still a fence. The profile preset is read only after this narrowing.
    #[test]
    fn a_claim_narrows_the_effect_auto_write_scope() {
        use leveler_execution::{PermissionContract, SharedPermissionProfile};
        let (c, _d) = ctx(PermissionProfile::Assisted);
        let c = c
            .with_permission_profile(SharedPermissionProfile::new_with_contract(
                PermissionContract::V2,
                PermissionProfile::Assisted,
            ))
            .with_command_write_constraints(Some(vec!["src".to_string()]), None, Vec::new());
        assert!(matches!(
            c.write_scope(),
            WriteScope::ScopedWorkspace { .. }
        ));
    }

    /// The network half of the profile: request-approval runs commands with
    /// the network denied until a grant; the others allow. An explicit
    /// `--deny-network` is a run-level restriction the user typed, so it
    /// survives Full: choosing Full means "do not ask me", not "undo the
    /// restriction I just set".
    #[test]
    fn the_effective_network_follows_the_live_profile_and_grants() {
        let (c, _d) = ctx(PermissionProfile::RequestApproval);
        assert!(c.policy.network_denied());
        assert!(!c.policy.network_explicitly_denied());

        let (c, _d) = ctx(PermissionProfile::Assisted);
        assert!(!c.policy.network_denied());
        c.policy
            .permission_profile()
            .set(PermissionProfile::RequestApproval);
        assert!(
            c.policy.network_denied(),
            "a switch to request-approval denies the next call"
        );

        let (mut c, _d) = ctx(PermissionProfile::RequestApproval);
        c.policy.grant_network();
        assert!(
            !c.policy.network_denied(),
            "a grant lifts the profile default"
        );

        let (c, _d) = ctx(PermissionProfile::FullAccess);
        let c = c.with_sandbox(true);
        assert!(
            c.policy.network_denied(),
            "an explicit run-level denial survives Full"
        );
        assert!(c.policy.network_explicitly_denied());
        let mut c = c;
        c.policy.grant_network();
        assert!(
            !c.policy.network_denied(),
            "a grant lifts an explicit denial too"
        );
    }

    #[test]
    fn a_turn_grant_lifts_confinement() {
        let (mut c, _d) = ctx(PermissionProfile::Assisted);
        c.policy.grant_unrestricted_fs();
        assert_eq!(c.write_scope(), WriteScope::Unrestricted);
    }

    /// A late-bound child before `claim_write_scope`: empty allowlist, no
    /// read-only overlay → nothing may be written.
    #[test]
    fn zero_write_authority_is_none() {
        let (c, _d) = ctx(PermissionProfile::Assisted);
        let c = c.with_command_write_constraints(Some(Vec::new()), None, Vec::new());
        assert_eq!(c.write_scope(), WriteScope::None);
    }

    /// A structural read-only overlay must not grant OS write authority even
    /// if a caller reaches the runner without the ordinary registry filter.
    #[test]
    fn read_only_overlay_carries_no_write_authority() {
        let (mut c, _d) = ctx(PermissionProfile::Assisted);
        c.policy.read_only = true;
        assert_eq!(c.write_scope(), WriteScope::None);
        let c = c.with_command_write_constraints(Some(Vec::new()), None, Vec::new());
        assert_eq!(c.write_scope(), WriteScope::None);
    }

    /// Mirrors the predicate it replaces, for the live profile cell too: a
    /// switch to 完全访问 mid-turn is seen by the next reading.
    #[test]
    fn write_scope_follows_the_live_profile() {
        let (c, _d) = ctx(PermissionProfile::Assisted);
        assert!(c.write_scope().confines());
        c.policy
            .permission_profile()
            .set(PermissionProfile::FullAccess);
        assert!(!c.write_scope().confines());
    }

    /// The execution path must read the frozen destination scope, not turn an
    /// exact-call approval into an Internet grant. This is the check that a
    /// command actually runs under after `--deny-network`.
    #[test]
    fn an_admitted_exact_call_keeps_its_frozen_network_scope() {
        let (c, dir) = ctx(PermissionProfile::Assisted);
        let root = dir.path().to_path_buf();
        let c = c.with_sandbox(true).with_resolved_policy(
            leveler_execution::ResolvedExecutionPolicy::new(
                WriteScope::Workspace { root },
                leveler_execution::NetworkScope::None,
                leveler_execution::AuthorizationEvidence::ApprovedOnce,
            ),
        );
        assert_eq!(
            c.policy.network_scope(),
            leveler_execution::NetworkScope::None
        );
        assert!(c.policy.network_denied());
        assert!(
            c.policy.unrestricted_execution(),
            "the exact approved write still runs"
        );
        assert!(
            !c.policy.full_execution(),
            "exact-call consent must not tell the OS backend to skip the sandbox"
        );
    }

    /// V2 Auto's ordinary network authority includes private/LAN reachability,
    /// so it reads as [`NetworkScope::Any`]. The legacy Auto scope keeps the
    /// public-document SSRF exclusion (`Internet`), and an explicit run-level
    /// denial still wins over both.
    #[test]
    fn effect_auto_reads_ordinary_network_authority_as_any() {
        use leveler_execution::{
            NetworkScope, PermissionContract, PermissionProfile, SharedPermissionProfile,
        };
        let (c, _d) = ctx(PermissionProfile::Assisted);
        assert_eq!(
            c.policy.network_scope(),
            NetworkScope::Internet,
            "a V1 session keeps the legacy Auto scope"
        );

        let c = c.with_permission_profile(SharedPermissionProfile::new_with_contract(
            PermissionContract::V2,
            PermissionProfile::Assisted,
        ));
        assert_eq!(
            c.policy.network_scope(),
            NetworkScope::Any,
            "V2 Auto reaches ordinary private/LAN destinations"
        );
        assert!(!c.policy.network_denied());

        let denied = c.with_sandbox(true);
        assert_eq!(denied.policy.network_scope(), NetworkScope::None);
        assert!(denied.policy.network_denied());
    }

    /// A read-only role's ceiling is structural: Full, a turn grant, an
    /// approved call and a resolved policy cannot widen it. The role fact is
    /// host-injected, never a model argument.
    #[test]
    fn a_read_only_role_caps_full_grants_and_resolved_policies() {
        use leveler_execution::{AuthorizationEvidence, NetworkScope};

        let (mut c, dir) = ctx(PermissionProfile::FullAccess);
        let root = dir.path().to_path_buf();
        c.policy.role_read_only = true;
        assert_eq!(c.write_scope(), WriteScope::None, "Full is capped");
        assert!(
            !c.policy.full_execution(),
            "a read-only role must never skip the OS sandbox"
        );

        c.policy.grant_unrestricted_fs();
        assert_eq!(
            c.write_scope(),
            WriteScope::None,
            "a turn grant cannot widen the role"
        );

        let c = c.with_resolved_policy(leveler_execution::ResolvedExecutionPolicy::new(
            WriteScope::Unrestricted,
            NetworkScope::Internet,
            AuthorizationEvidence::ApprovedOnce,
        ));
        assert_eq!(
            c.write_scope(),
            WriteScope::None,
            "an approved call cannot widen the role"
        );
        assert!(!c.policy.full_execution());

        let c = c.with_command_write_constraints(Some(Vec::new()), None, Vec::new());
        assert_eq!(
            c.write_scope(),
            WriteScope::None,
            "a zero-authority claim is still nothing"
        );
        assert!(c.write_scope().confines());
        let _ = root;

        let (c, _dir) = ctx(PermissionProfile::Assisted);
        assert!(
            matches!(c.write_scope(), WriteScope::Workspace { .. }),
            "an ordinary context keeps its workspace boundary"
        );
    }

    /// A standing rule is not a resource grant: the admitted call keeps the
    /// profile's write and destination boundaries.
    #[test]
    fn an_admitted_standing_rule_keeps_the_profile_scopes() {
        let (c, dir) = ctx(PermissionProfile::Assisted);
        let root = dir.path().to_path_buf();
        let c = c.with_resolved_policy(leveler_execution::ResolvedExecutionPolicy::new(
            WriteScope::Workspace { root: root.clone() },
            leveler_execution::NetworkScope::Loopback,
            leveler_execution::AuthorizationEvidence::Rule,
        ));
        assert!(!c.policy.unrestricted_execution());
        assert_eq!(
            c.policy.network_scope(),
            leveler_execution::NetworkScope::Loopback
        );
        assert_eq!(c.write_scope(), WriteScope::Workspace { root });
    }
}

#[cfg(test)]
mod control_path_tests {
    use super::*;
    use leveler_execution::PermissionProfile;

    fn context_with_home(home: &std::path::Path) -> ToolContext {
        let env = Arc::new(leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                home.as_os_str().to_os_string(),
            )],
            std::path::PathBuf::new(),
            std::env::temp_dir(),
        ));
        ToolContext::without_workspace_with_environment(PermissionProfile::Assisted, env)
    }

    #[test]
    fn an_ancestor_of_the_control_directory_says_it_contains_the_namespace() {
        let root = tempfile::tempdir().unwrap();
        let context = context_with_home(&root.path().join(".leveler"));
        let reason = context
            .security_control_read_denied(&root.path().to_string_lossy())
            .expect("an ancestor of the control directory is denied");
        assert!(
            reason.contains("contains"),
            "an ancestor contains the namespace; the refusal must not claim the \
             directory itself is the credential store: {reason}"
        );
    }

    #[test]
    fn the_control_directory_itself_is_still_denied() {
        let root = tempfile::tempdir().unwrap();
        let context = context_with_home(&root.path().join(".leveler"));
        assert!(
            context
                .security_control_read_denied(
                    &root.path().join(".leveler/run/sockets").to_string_lossy()
                )
                .is_some()
        );
    }
}
