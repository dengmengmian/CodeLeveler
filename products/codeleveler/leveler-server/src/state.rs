//! Shared server state and readiness evaluation.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use leveler_app::Application;
use leveler_client_protocol::{ModelRef, PermissionContract, PermissionProfile, UiStartupRecovery};
use leveler_core::LevelerHome;

use crate::auth::TokenStore;
use crate::config::ServerConfig;
use crate::policy::Policy;

/// Immutable server facts plus live admission flags shared by HTTP handlers.
pub struct ServerState {
    pub app: Arc<Application>,
    pub runtime: Arc<leveler_app::InProcessRuntimeClient>,
    pub config: ServerConfig,
    pub policy: Policy,
    pub tokens: TokenStore,
    pub home: LevelerHome,
    pub workspace: PathBuf,
    pub runtime_id: String,
    pub listen: SocketAddr,
    pub started_at: String,
    pub default_model: Option<ModelRef>,
    pub default_mode: PermissionProfile,
    pub default_contract: PermissionContract,
    pub draining: AtomicBool,
    pub listening: AtomicBool,
    pub ownership: AtomicBool,
    pub sse_active: AtomicUsize,
    pub shutdown: tokio_util::sync::CancellationToken,
    /// Recently completed attachment uploads keyed by Idempotency-Key so a
    /// duplicate retry can return the original AttachmentRef without waiting
    /// for an event that will not be re-emitted.
    pub attachment_cache: std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>,
    redaction_roots: Vec<(PathBuf, &'static str)>,
}

/// One readiness evaluation result. Only whitelisted fields leave the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    pub ready: bool,
    pub listening: bool,
    pub ownership: bool,
    /// `settled`, `running`, or `failed`.
    pub recovery: &'static str,
    pub draining: bool,
    pub reasons: Vec<&'static str>,
}

/// Evaluate readiness from the facts the host owns.
pub fn evaluate_readiness(
    listening: bool,
    ownership: bool,
    recovery: Option<&UiStartupRecovery>,
    draining: bool,
) -> Readiness {
    let recovery_state = match recovery {
        Some(status) if status.running => "running",
        Some(status) if !status.failures.is_empty() => "failed",
        _ => "settled",
    };
    let mut reasons = Vec::new();
    if !listening {
        reasons.push("starting");
    }
    if !ownership {
        reasons.push("ownership_unavailable");
    }
    if recovery_state == "running" {
        reasons.push("startup_recovery_running");
    }
    if recovery_state == "failed" {
        reasons.push("startup_recovery_failed");
    }
    if draining {
        reasons.push("draining");
    }
    Readiness {
        ready: reasons.is_empty(),
        listening,
        ownership,
        recovery: recovery_state,
        draining,
        reasons,
    }
}

impl ServerState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: Arc<Application>,
        runtime: Arc<leveler_app::InProcessRuntimeClient>,
        config: ServerConfig,
        policy: Policy,
        tokens: TokenStore,
        home: LevelerHome,
        workspace: PathBuf,
        runtime_id: String,
        listen: SocketAddr,
        started_at: String,
        default_model: Option<ModelRef>,
        default_mode: PermissionProfile,
        default_contract: PermissionContract,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> Self {
        let redaction_roots = Self::redaction_roots_for(
            home.root(),
            &workspace,
            &app.layout.config_dir,
            &app.layout.state_dir,
        );
        Self {
            app,
            runtime,
            config,
            policy,
            tokens,
            home,
            workspace,
            runtime_id,
            listen,
            started_at,
            default_model,
            default_mode,
            default_contract,
            draining: AtomicBool::new(false),
            listening: AtomicBool::new(true),
            ownership: AtomicBool::new(true),
            sse_active: AtomicUsize::new(0),
            shutdown,
            attachment_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            redaction_roots,
        }
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    pub fn begin_draining(&self) -> bool {
        !self.draining.swap(true, Ordering::SeqCst)
    }

    /// Replace known host paths with placeholders and bound the length so a
    /// runtime message cannot leak internal layout details.
    pub fn sanitize_message(&self, message: &str) -> String {
        sanitize_message_with_roots(message, &self.redaction_roots)
    }

    /// Build the state's redaction table. Longest paths first so a nested path
    /// is not partially replaced by its parent.
    pub fn redaction_roots_for(
        home: &Path,
        workspace: &Path,
        config_dir: &Path,
        state_dir: &Path,
    ) -> Vec<(PathBuf, &'static str)> {
        let mut roots = vec![
            (home.to_path_buf(), "<home>"),
            (workspace.to_path_buf(), "<workspace>"),
            (config_dir.to_path_buf(), "<config>"),
            (state_dir.to_path_buf(), "<state>"),
        ];
        roots.sort_by_key(|(path, _)| std::cmp::Reverse(path.as_os_str().len()));
        roots
    }
}

pub fn sanitize_message_with_roots(
    message: &str,
    redaction_roots: &[(PathBuf, &'static str)],
) -> String {
    let mut text = message.to_string();
    for (root, placeholder) in redaction_roots {
        if !root.as_os_str().is_empty() {
            text = text.replace(&root.to_string_lossy().into_owned(), placeholder);
        }
    }
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("sqlx") || lowered.contains("sqlite") || lowered.contains("panicked") {
        return "runtime rejected the request; see server logs with the request id".to_string();
    }
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&text, 512)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::UiStartupRecoveryFailure;

    #[test]
    fn readiness_requires_listener_ownership_settled_recovery_and_no_drain() {
        let ready = evaluate_readiness(true, true, None, false);
        assert!(ready.ready);
        assert_eq!(ready.recovery, "settled");
        assert!(ready.reasons.is_empty());

        let starting = evaluate_readiness(false, true, None, false);
        assert!(!starting.ready);
        assert!(starting.reasons.contains(&"starting"));

        let unowned = evaluate_readiness(true, false, None, false);
        assert!(!unowned.ready);
        assert!(unowned.reasons.contains(&"ownership_unavailable"));

        let running = UiStartupRecovery {
            running: true,
            failures: vec![],
            recovered_tasks: 0,
            unresolved_intents: 0,
        };
        let recovery = evaluate_readiness(true, true, Some(&running), false);
        assert!(!recovery.ready);
        assert_eq!(recovery.recovery, "running");
        assert_eq!(recovery.reasons, vec!["startup_recovery_running"]);

        let failed = UiStartupRecovery {
            running: false,
            failures: vec![UiStartupRecoveryFailure {
                stage: "execution_services".into(),
                message: "host timed out".into(),
            }],
            recovered_tasks: 0,
            unresolved_intents: 0,
        };
        let recovery = evaluate_readiness(true, true, Some(&failed), false);
        assert!(!recovery.ready);
        assert_eq!(recovery.recovery, "failed");
        assert_eq!(recovery.reasons, vec!["startup_recovery_failed"]);

        let draining = evaluate_readiness(true, true, None, true);
        assert!(!draining.ready);
        assert!(draining.draining);
        assert_eq!(draining.reasons, vec!["draining"]);
    }

    #[test]
    fn redaction_replaces_longest_paths_and_hides_storage_errors() {
        let roots = ServerState::redaction_roots_for(
            Path::new("/tmp/lvl/home"),
            Path::new("/tmp/lvl/workspace"),
            Path::new("/tmp/lvl/config"),
            Path::new("/tmp/lvl/home/state/projects/p"),
        );
        assert_eq!(roots[0].0, Path::new("/tmp/lvl/home/state/projects/p"));
        let message = "failed to open /tmp/lvl/home/state/projects/p/sessions.db from /tmp/lvl/workspace and /tmp/lvl/home";
        let redacted = sanitize_message_with_roots(message, &roots);
        assert!(redacted.contains("<state>/sessions.db"), "{redacted}");
        assert!(redacted.contains("<workspace>"), "{redacted}");
        assert!(redacted.contains("<home>"), "{redacted}");
        assert!(!redacted.contains("/tmp/lvl"), "{redacted}");
        let sql = sanitize_message_with_roots("sqlx error: SELECT secret FROM sessions", &roots);
        assert!(!sql.contains("SELECT"), "{sql}");
    }
}
