//! `command` — the one model-visible command line.
//!
//! One string, one platform shell, one execution path. The argv form and the
//! shell form used to be two tools (`run_command`, `shell_command`); choosing
//! between them was a decision the model had to make on every command, and a
//! real session got it wrong by putting a whole command line in `program`.
//! Both retired forms are gone: no definition, no registry entry, no dispatch.
//!
//! Hang-prone model patterns are refused up front (see
//! [`super::shell_guard`]) so a bad agent command becomes a recoverable tool
//! error instead of trapping the turn for minutes.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_execution::{BackgroundTaskLifetime, RiskLevel};

use super::command_execution::CommandExecution;
use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

/// When a background process stops.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BackgroundLifetimeInput {
    Goal,
    Runtime,
    Session,
    Persistent,
}

impl From<BackgroundLifetimeInput> for BackgroundTaskLifetime {
    fn from(value: BackgroundLifetimeInput) -> Self {
        match value {
            BackgroundLifetimeInput::Goal => Self::Goal,
            BackgroundLifetimeInput::Runtime => Self::Runtime,
            BackgroundLifetimeInput::Session => Self::Session,
            BackgroundLifetimeInput::Persistent => Self::Persistent,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// The complete command line. This is the only required field.
    command: String,
    /// Working directory relative to the workspace root. Defaults to ".".
    #[serde(default)]
    cwd: Option<String>,
    /// Optional short note about what this command is for. It is recorded
    /// nowhere and changes nothing about execution; the field exists because a
    /// real model sends it and rejecting an inert note only costs a retry.
    #[serde(default)]
    #[allow(dead_code)]
    reason: Option<String>,
    /// Execution deadline in seconds. A foreground call waits for the command
    /// until it exits or this deadline ends it; the deadline is counted from
    /// process start. A deadline up to the 120-second foreground ceiling ends
    /// the command in this call. A longer deadline is waited for up to that
    /// ceiling, then follows the process after it moves to the background.
    /// Leave it unset for an ordinary command: the call waits 15 seconds, then
    /// moves a still-running command to the background without killing it.
    #[serde(default)]
    timeout_seconds: Option<u64>,
    /// When true, start the command in the background immediately and return a
    /// task_id. Use get_task / wait_task / kill_task to manage it. Use this for
    /// a long-lived process (an HTTP server, a watcher): a background task has
    /// no execution deadline.
    #[serde(default)]
    background: Option<bool>,
    /// Cleanup boundary for a background process. Defaults to `goal`, which
    /// stops it when the current goal finishes. Use `runtime` only when the
    /// user explicitly asks a dev server or watcher to remain running after
    /// task completion. `session` is the same but is also stopped when its
    /// creating session is deleted. `persistent` is the same as `runtime` and
    /// is the explicit name for a user-requested service.
    #[serde(default)]
    background_lifetime: Option<BackgroundLifetimeInput>,
}

pub struct CommandTool {
    commands: Arc<CommandExecution>,
}

impl CommandTool {
    pub fn new(commands: Arc<CommandExecution>) -> Self {
        Self { commands }
    }

    /// Goal/admission facts — `effect_id` and `escalate` — are evidence the
    /// executor consumes, not process arguments. They are removed before the
    /// closed input contract is validated (registry normalization) and parsed
    /// (direct execution); the executor has already validated and bound them.
    fn execution_arguments(input: &serde_json::Value) -> serde_json::Value {
        let mut mapped = input.clone();
        if let Some(object) = mapped.as_object_mut() {
            // Only the advertised shapes are admission facts. A malformed
            // value stays in the object so the closed schema still rejects it
            // instead of being silently dropped.
            if object
                .get("effect_id")
                .is_some_and(serde_json::Value::is_string)
            {
                object.remove("effect_id");
            }
            if object
                .get("escalate")
                .is_some_and(serde_json::Value::is_object)
            {
                object.remove("escalate");
            }
        }
        mapped
    }
}

#[async_trait]
impl Tool for CommandTool {
    fn name(&self) -> &'static str {
        "command"
    }

    fn description(&self) -> &'static str {
        "Run one shell command line. `command` is the whole line: \
         {\"command\": \"go test ./...\"} or \
         {\"command\": \"git status --short && cargo test\"}. It runs as `sh -c` \
         on macOS/Linux and `cmd /C` on Windows — the platform shell, not bash \
         or zsh; bash-only syntax such as process substitution may fail (run \
         `bash -c` explicitly when a line needs it). The result starts with \
         `exit: N`; a pipeline's exit code is the last command's. Temporary \
         files are writable in the workspace, in `$TMPDIR`, and under /tmp. \
         `cwd` defaults to the workspace root."
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = super::closed_schema_of::<Input>();
        // The retired call forms name a different execution model. Carrying
        // one beside `command` is ambiguous: the shell implementation reads
        // only `command`, so a silently ignored `program`/`args`/`cmd` would
        // change what the caller thought it authorized. Refuse the mixture.
        if let Some(object) = schema.as_object_mut() {
            object.insert(
                "not".to_string(),
                serde_json::json!({
                    "anyOf": [
                        {"required": ["program"]},
                        {"required": ["args"]},
                        {"required": ["cmd"]},
                    ]
                }),
            );
        }
        schema
    }

    fn normalize_input(&self, input: serde_json::Value) -> serde_json::Value {
        Self::execution_arguments(&input)
    }

    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        let has_retired = input.get("cmd").is_some()
            || input.get("program").is_some()
            || input.get("args").is_some();
        if has_retired
            && input
                .get("command")
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty())
        {
            return Some(
                "command takes one complete command line in `command`; do not also send `cmd`, \
                 `program` or `args` — nothing was executed. Put the whole line in `command`, \
                 for example {\"command\": \"go test ./...\"}."
                    .to_string(),
            );
        }
        if input
            .get("command")
            .and_then(|value| value.as_str())
            .is_some_and(|value| !value.trim().is_empty())
        {
            return None;
        }
        if let Some(cmd) = input.get("cmd").and_then(|value| value.as_str()) {
            return Some(format!(
                "command requires the field `command`, not `cmd` — nothing was executed. \
                 Send the same line as {{\"command\": {}}}. ",
                serde_json::to_string(cmd).unwrap_or_default()
            ));
        }
        if input.get("program").is_some() || input.get("args").is_some() {
            return Some(
                "command takes one complete command line in `command`, not `program`/`args` — \
                 nothing was executed. Put the executable and its arguments in one string: \
                 {\"command\": \"go test ./...\"}."
                    .to_string(),
            );
        }
        Some(
            "command requires `command`, one complete command line — nothing was executed. \
             Example: {\"command\": \"go test ./...\"}."
                .to_string(),
        )
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    fn runs_command(&self) -> bool {
        true
    }

    fn approval_reason(&self, input: &serde_json::Value, context: &ToolContext) -> Option<String> {
        if context.policy.unrestricted_execution() {
            return None;
        }
        let input: Input = serde_json::from_value(Self::execution_arguments(input)).ok()?;
        // Only the credential guard is approvable. Job-control and
        // comment-swallow shape guards are hard refusals: turning them into an
        // approval card let an approved/auto-approved call skip the execution
        // guard and run with unrestricted authority (P3-D10).
        super::shell_guard::shell_approval_reason(input.command.trim())
            .or_else(|| crate::workspace::cwd_approval_reason(context, input.cwd.as_deref()))
    }

    async fn command_grant_request(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Result<Option<leveler_coding_grants::GrantRequest>, String> {
        if input
            .get("env")
            .is_some_and(|v| v.as_object().is_none_or(|vars| !vars.is_empty()))
        {
            return Ok(None);
        }
        let input: Input =
            serde_json::from_value(Self::execution_arguments(input)).map_err(|e| e.to_string())?;
        let root = context
            .execution
            .workspace
            .as_ref()
            .ok_or("no project resource is attached")?
            .root();
        let cwd = input
            .cwd
            .as_deref()
            .map(std::path::PathBuf::from)
            .map(|p| if p.is_absolute() { p } else { root.join(p) })
            .unwrap_or_else(|| root.to_path_buf());
        let (program, args) = leveler_execution::shell_invocation(input.command.trim());
        leveler_execution::resolve_git_grant_with_environment(
            &program,
            &args,
            &cwd,
            &context.execution.environment,
        )
        .await
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let unsupported_env = super::shell_guard::has_unsupported_env(&input);
        let input: Input = super::parse_input(self.name(), Self::execution_arguments(&input))?;
        if unsupported_env {
            return Ok(ToolOutput::error(
                super::shell_guard::unsupported_env_guidance(self.name()),
            ));
        }
        let command = input.command.trim();
        if command.is_empty() {
            return Ok(ToolOutput::error("command must not be empty"));
        }
        let background = input.background.unwrap_or(false);
        if background && context.execution.managed_workspace {
            return Ok(ToolOutput::error(
                "This chat's workspace supports foreground commands. Omit background to run the command in the foreground.",
            ));
        }
        if background && context.policy.role_read_only {
            return Ok(ToolOutput::error(
                "Refused: `background: true` is unavailable to a read-only role. \
                 A detached process would outlive the role and the reviewed object. \
                 Run the command in the foreground (`background` omitted).",
            ));
        }
        // Only the Full profile skips the hang-prone-shape guard. An exact-call
        // approval or a role ceiling must not bypass job-control / comment
        // shape refusals; credential refusals remain approvable, so they are
        // skipped only after an approval (unrestricted_execution).
        if !context.policy.full_execution() {
            if let Some(reason) = super::shell_guard::shell_shape_refusal(command, background) {
                return Ok(ToolOutput::error(reason));
            }
            if !context.policy.unrestricted_execution()
                && let Some(reason) = super::shell_guard::shell_approval_reason(command)
            {
                return Ok(ToolOutput::error(reason));
            }
        }
        // A foreground command can still be moved to the background after the
        // handoff threshold, and when that happens it keeps the boundary the
        // caller chose. Rejecting the field here used to leave the caller no way
        // to say "keep this service" about a command it had not yet classified.
        let (program, args) = leveler_execution::shell_invocation(command);
        if background {
            let lifetime: BackgroundTaskLifetime = input
                .background_lifetime
                .map(BackgroundTaskLifetime::from)
                .unwrap_or(BackgroundTaskLifetime::Goal);
            return self
                .commands
                .start_background(&program, args, input.cwd.as_deref(), lifetime, context)
                .await;
        }
        self.commands
            .run_foreground_with_lifetime(
                &program,
                args,
                input.cwd.as_deref(),
                input.timeout_seconds,
                input.background_lifetime.map(BackgroundTaskLifetime::from),
                context,
                cancellation,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool() -> CommandTool {
        CommandTool::new(crate::tools::test_commands())
    }

    #[test]
    fn the_schema_requires_one_command_line() {
        let schema = tool().input_schema();
        let required: Vec<&str> = schema
            .pointer("/required")
            .and_then(|value| value.as_array())
            .map(|values| values.iter().filter_map(|value| value.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(required, vec!["command"]);
        assert!(schema.pointer("/properties/command").is_some());
        assert!(
            schema.pointer("/properties/cmd").is_none(),
            "the retired shell field must not be advertised"
        );
        assert!(
            schema.pointer("/properties/program").is_none(),
            "the retired argv form must not be advertised"
        );
        assert!(
            schema.pointer("/properties/cwd").is_some(),
            "cwd is part of the one command contract"
        );
    }

    #[tokio::test]
    async fn a_command_line_runs_in_the_platform_shell() {
        let dir =
            std::env::temp_dir().join(format!("leveler-command-{}", super::super::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let out = tool()
            .execute(
                serde_json::json!({"command": "echo command-ok"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert!(out.content.contains("command-ok"), "{out:?}");
        assert!(out.content.contains("exit: 0"), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn shell_syntax_including_a_pipeline_runs_as_written() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-pipe-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let line = if cfg!(windows) {
            "echo alpha & echo b | findstr b"
        } else {
            "printf 'a\\nb\\n' | tail -1"
        };
        let out = tool()
            .execute(
                serde_json::json!({ "command": line }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert!(out.content.contains('b'), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_retired_field_name_is_refused_with_the_right_name() {
        let guidance = tool()
            .invalid_input_guidance(&serde_json::json!({"cmd": "ls -la"}))
            .expect("cmd is a retired field name");
        assert!(guidance.contains("`command`"), "{guidance}");
        assert!(guidance.contains("nothing was executed"), "{guidance}");
        assert!(!guidance.contains("shell_command"), "{guidance}");
    }

    #[test]
    fn a_mixed_retired_shape_is_refused_instead_of_silently_ignored() {
        let guidance = tool()
            .invalid_input_guidance(&serde_json::json!({
                "command": "echo should-not-run",
                "program": "rm",
                "args": ["-rf", "x"]
            }))
            .expect("a mixed call form is ambiguous");
        assert!(guidance.contains("do not also send"), "{guidance}");
        assert!(guidance.contains("nothing was executed"), "{guidance}");
    }

    #[test]
    fn malformed_admission_facts_are_not_silently_dropped() {
        let input = serde_json::json!({
            "command": "echo must-not-run",
            "effect_id": 7,
            "escalate": "network",
        });
        assert_eq!(tool().normalize_input(input.clone()), input);
    }

    #[tokio::test]
    async fn admission_facts_survive_the_registry_schema_gate() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-admission-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let mut registry = crate::registry::ToolRegistry::new();
        registry.register(Arc::new(tool()));
        // The executor advertises `effect_id` and `escalate` on the Goal
        // command schema and validates them before dispatch. They are
        // admission facts, so the registry's closed process-argument schema
        // must not reject the call the model was told to make.
        let out = registry
            .execute(
                "command",
                serde_json::json!({
                    "command": "echo effect-ok",
                    "effect_id": "R7",
                    "escalate": {"reason": "test fixture", "network": true},
                }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .expect("admission facts are not process arguments");
        assert!(!out.is_error, "{out:?}");
        assert!(out.content.contains("effect-ok"), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn effect_id_and_escalate_are_evidence_not_process_arguments() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-effect-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let out = tool()
            .execute(
                serde_json::json!({
                    "command": "echo effect-ok",
                    "effect_id": "R4",
                    "escalate": {"reason": "test fixture", "network": true},
                }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert!(out.content.contains("effect-ok"), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_read_only_role_cannot_start_a_background_command() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-role-background-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted)
            .with_role_read_only(true);
        let out = tool()
            .execute(
                serde_json::json!({"command": "sleep 30", "background": true}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(
            out.content.contains("read-only role") && out.content.contains("background"),
            "{out:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// FullAccess skips the hang-prone guard for an ordinary agent, but a
    /// read-only role must not reach a detached lifetime through `cmd &`.
    #[tokio::test]
    async fn a_full_access_read_only_role_refuses_a_background_shell() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-role-amp-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::FullAccess)
            .with_role_read_only(true);
        let line = if cfg!(windows) {
            "start /B ping -n 30 127.0.0.1"
        } else {
            "sleep 30 &"
        };
        let out = tool()
            .execute(
                serde_json::json!({ "command": line }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        let content = out.content.to_lowercase();
        assert!(
            content.contains("background") || content.contains("detach"),
            "the refusal must name the detached foreground shell: {out:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn cwd_and_redirection_work_with_spaces_and_unicode() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-unicode-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(dir.join("子 目录")).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let line = if cfg!(windows) {
            // PowerShell writes the exact UTF-8 bytes without a BOM; cmd's
            // echo would use the console code page.
            "powershell -NoProfile -NonInteractive -Command \"[IO.File]::WriteAllBytes((Join-Path (Get-Location) '文件.txt'), [Text.Encoding]::UTF8.GetBytes('你好'))\""
        } else {
            "printf '你好' > '文件.txt'"
        };
        let out = tool()
            .execute(
                serde_json::json!({
                    "command": line,
                    "cwd": "子 目录",
                    "reason": "create the unicode fixture",
                }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join("子 目录/文件.txt")).unwrap(),
            "你好"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn an_undeclared_field_is_refused_without_executing() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-unknown-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("must-not-exist");
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let mut registry = crate::registry::core_surface(&crate::tools::test_capabilities());
        registry.register(std::sync::Arc::new(tool()));
        let error = registry
            .execute(
                "command",
                serde_json::json!({
                    "command": format!("touch {}", marker.display()),
                    "workdir": ".",
                }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .expect_err("an undeclared field is a contract error");
        let message = format!("{error}");
        assert!(message.contains("workdir"), "{message}");
        assert!(!marker.exists(), "nothing may execute: {message}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_foreground_backgrounding_script_is_a_hard_refusal_not_approval() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-job-control-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("must-not-exist");
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let arguments = serde_json::json!({
            "command": format!("(sleep 30 &) ; touch '{}'", marker.display()),
        });
        assert!(
            tool().approval_reason(&arguments, &ctx).is_none(),
            "job-control shape refusal must not become an approval card"
        );
        let out = tool()
            .execute(arguments.clone(), ctx.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("job-control"), "{out:?}");
        assert!(!marker.exists(), "the guarded command never ran");

        // An exact-call approval is not Full: it must not skip the shape guard.
        let approved = ctx.with_resolved_policy(leveler_execution::ResolvedExecutionPolicy::new(
            leveler_execution::WriteScope::Unrestricted,
            leveler_execution::NetworkScope::Internet,
            leveler_execution::AuthorizationEvidence::ApprovedOnce,
        ));
        let out = tool()
            .execute(arguments, approved, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("job-control"), "{out:?}");
        assert!(!marker.exists(), "approval must not bypass the shape guard");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_mixed_retired_shape_never_executes() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-command-mixed-{}",
            super::super::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let mut registry = crate::registry::core_surface(&crate::tools::test_capabilities());
        registry.register(std::sync::Arc::new(tool()));
        let output = registry
            .execute(
                "command",
                serde_json::json!({
                    "command": format!("touch {}", marker.display()),
                    "program": "rm",
                    "args": ["-rf", marker.to_str().unwrap()]
                }),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{output:?}");
        assert!(!marker.exists(), "nothing may execute: {output:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
