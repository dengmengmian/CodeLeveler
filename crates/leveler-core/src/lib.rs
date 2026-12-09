//! `leveler-core` — the stable foundation shared across every CodeLeveler crate.
//!
//! This crate deliberately holds *only* primitives that almost never change:
//! typed identifiers, timestamps, resource budgets, and a couple of base
//! traits. Per the product spec (§8.3) business types must **not** accumulate
//! here — they belong to the crate that owns that concern.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod budget;
pub mod build_identity;
pub mod environment;
pub mod home;
pub mod ids;
pub mod ownership;
pub mod path;
pub mod private_fs;
pub mod resource_grant;
pub mod secret;
pub mod test_crash;
pub mod text;
pub mod time;

pub use budget::ResourceBudget;
pub use build_identity::BuildIdentity;
pub use environment::{
    EnvSnapshot, environment, git_diff_stdout, git_stdout, install_environment,
    is_credential_env_name, leveler_home_dir, leveler_home_dir_from, scrubbed_environment,
};
pub use home::{LevelerHome, TOOL_CACHE_LAST_USED_FILE, TOOL_CACHE_LOCK_FILE};
pub use ids::{
    AgentId, ApprovalId, ArtifactId, BootId, CheckpointId, ClarificationId, CommandId,
    DefinitionTrustRequestId, EventId, GoalCheckpointId, GoalId, RequestId, RuntimeId, SessionId,
    TaskId, TaskNodeId, ToolCallId, TurnId, UserShellId, new_uuid_string,
};
pub use ownership::{BootLiveness, BootLivenessProbe, OwnerEpoch, OwnershipToken};
pub use secret::{
    DetectedSecret, DotenvMention, DotenvUseDeclaration, SECRET_PLACEHOLDER, SecretEvidence,
    SecretFinding, SecretKind, SecretLevel, clear_session_secrets, contains_display_mask,
    detect_secrets, dotenv_field_mentions, dotenv_fields_in, dotenv_target_mentions,
    dotenv_targets_in, dotenv_use_declarations, masked_secret, normalize_dotenv_target,
    parse_secret_reference_token, register_session_secrets, sanitize_model_visible,
    scrub_registered_secrets, secret_reference_token,
};
pub use text::{
    ceil_char_boundary, floor_char_boundary, redact_secrets, redact_secrets_json,
    redact_secrets_json_for_session, sanitize_json_value, sanitize_terminal_output,
    sanitize_terminal_output_preserving_layout, truncate_head_bytes, truncate_tail_bytes,
};
pub use time::{Timestamp, now};

pub use resource_grant::{Capability, GrantBinding, GrantRequest, GrantScope, ResourceIdentity};
