//! `leveler-execution` — workspace safety, risk classification, and process
//! execution (spec §8.12, §19, §20, §21).
//!
//! Provides a [`Workspace`] that resolves and validates every path so the
//! file/patch tools cannot escape the repository, the [`RiskLevel`] /
//! [`PermissionProfile`] vocabulary the tool layer tags itself with, a
//! [`CommandRunner`] with process-tree termination, the permission
//! [`ApprovalPolicy`]/[`Approver`], and a [`Checkpoint`] for rollback.
// `deny` (not `forbid`) with audited, scoped OS boundaries: the Linux
// PR_SET_PDEATHSIG hook in `command.rs`, Windows ShellExecuteW in `url_open.rs`,
// and PTY controlling-terminal/resize ioctls plus macOS process enumeration in
// `pty.rs`. Each allow documents its descriptor, buffer, or post-fork invariant.
// Other unsafe blocks still fail the build without an explicit justification.
#![deny(unsafe_code)]

pub mod approval;
pub mod irreversibility;
pub use irreversibility::{IrreversibleFact, IrreversibleKind, McpAnnotations};
pub mod artifact;
pub mod background;
pub mod checkpoint;
mod clarify;
pub mod command;
pub mod credential;
pub mod encoding;
pub mod execution_host;
pub mod git_effects;
pub mod git_isolation;
pub mod hooks;
pub mod host_settlement;
mod lifecycle;
#[cfg(target_os = "linux")]
mod linux_fence;
pub mod network;
#[cfg(unix)]
mod orphan_guard;
pub mod permission_rules;
pub mod policy;
#[cfg(unix)]
mod pty;
mod read_allowlist;
pub mod resource_identity;
pub mod risk;
pub mod secret_vault;
mod shell_ast;
pub use encoding::decode_output;
pub use shell_ast::{
    ExecutedCommands, executed_commands, has_single_redirected_member,
    is_standalone_output_redirect, literal_command_words, literal_program_names,
    mentions_output_redirect, proven_executed_commands,
};
pub mod snapshot;
pub mod trust;
mod url_open;
pub mod windows_acl;
pub mod windows_confine;
pub mod windows_sandbox;
pub mod workspace;

pub use approval::{
    ApprovalDecision, ApprovalOutcome, ApprovalPolicy, ApprovalRequest, Approver, AutoApprove,
    AutoDeny, AutoReviewer, CommandClass, CommandView, EvalApprove, NeedUserReviewer, Requirement,
    ReviewVerdict, classify_command, command_is_destructive, command_needs_host_escape,
    is_host_escape_program, is_remote_publish_command, is_shell_c_flag, is_shell_wrapper_program,
    shell_c_script,
};
pub use artifact::{ArtifactPage, ArtifactReadError, ArtifactRef, ArtifactStore};
pub use background::{
    AdoptError, AdoptedTaskSpec, BackgroundCleanupTicket, BackgroundSettlement,
    BackgroundTaskEvent, BackgroundTaskLifetime, BackgroundTaskObservation, BackgroundTaskOrigin,
    BackgroundTaskOutcome, BackgroundTaskRegistry, BackgroundTaskSnapshot, BackgroundTaskStatus,
    MutationBaseline, TaskReadiness, TerminalError, WriteReservation,
};
pub use checkpoint::Checkpoint;
pub use clarify::{
    AutoClarify, ClarificationImage, ClarificationImageRef, ClarificationQuestion,
    ClarificationQuestionKind, ClarificationReply, ClarificationRequest, Clarifier, ClarifyOutcome,
    SKIPPED_NOTE, TIMED_OUT_NOTE, UNATTENDED_NOTE, answered_result_text, decision_result_text,
    settled_result_text,
};
pub use command::{
    CommandRunner, CommandStop, ManagedProcess, OutputChunk, OutputStream, OutputTee, ProcessError,
    ProcessHandoff, ProcessIdentity, ProcessOutput, ProcessRequest, PtyInput, StreamOutcome,
    ToolExecutionStatus, VerifyNetworkPolicy, credential_env_names, is_credential_env_name,
    looks_like_absolute_path_arg, process_request_for_verify_check, seal_read_denials,
    shell_invocation,
};
pub use credential::{CredentialMaterial, fill_http_credential};
pub use execution_host::{
    CompletionRecord, HostRecovery, ProcessPresence, RecoveredTask, TaskLoss,
};
pub use git_effects::{
    CallGitEffects, GitCommandEffects, GitEffects, call_git_effects, git_command_effects,
};
pub use git_isolation::{
    ApprovedGitTarget, GitIsolation, approved_git_target, executed_git_command, isolate_git_command,
};
pub use hooks::{HookRunner, LifecycleEvent, PreHookResult};
pub use network::{
    ConfiguredRemoteIdentity, NetworkError, NetworkResource, NetworkScope, NetworkTransport,
    is_local_lan, is_loopback, is_ordinary_destination, normalize_ip, resolve_network_resource,
};
pub use permission_rules::{
    InvalidRuleFile, MergedRules, PROJECT_RULES_RELATIVE, PermissionRule, PermissionRuleSet,
    RuleDecision, RuleEffect, RuleMatch, always_rules_for, append_project_rule, append_rule_file,
    clear_project_rules, clear_rules_file, load_merged_rules, load_rules_file, project_rules_path,
};
pub use policy::{
    AuthorizationEvidence, PendingApproval, PolicyDenial, PolicyResolution,
    ResolvedExecutionPolicy, RuntimeSafetyCode, RuntimeSafetyDenial,
};
pub use risk::{
    PermissionContract, PermissionProfile, PermissionState, PolicyKind, ReadScope, RiskLevel,
    SharedPermissionProfile, WriteScope,
};
pub use snapshot::{SnapshotError, SnapshotId, WorkspaceSnapshot};
pub use trust::{
    PROJECT_CONFIG_RELATIVE, TRUSTABLE_PROJECT_FILES, TRUSTED_PROJECT_FILES, TrustError,
    TrustStore, TrustedRead, UntrustedConfig, content_digest, read_trusted_project_file,
    store_is_outside_repo, trust_store_path, untrusted_project_files,
};
pub use url_open::{UrlOpenError, open_url};
pub use windows_confine::{WriteRootLease, lease_write_roots, recover_stale_write_roots};
pub use windows_sandbox::{
    FilesystemIntent, FsCapability, ProcessTreeCapability, SandboxBackend, SandboxCapabilities,
    WindowsSandboxError, assert_intent_spawn_allowed, doctor_sandbox_line,
    probe_sandbox_capabilities, process_tree_backend_available, validate_acl_root,
};
pub use workspace::{Workspace, WorkspaceError, is_sensitive_file_name};

#[cfg(windows)]
pub use resource_identity::filesystem_resource_from_raw_handle;
pub use resource_identity::{
    filesystem_resource_from_metadata, git_command_may_use_a_credential,
    resolve_filesystem_resource, resolve_git_grant, resolve_git_grant_with_environment,
    resolve_project_identity, resolve_project_identity_with_environment,
};

pub mod process_identity;
