//! `command` — the one model-visible command line.
//!
//! One string, one platform shell, one execution path. The argv form and the
//! shell form used to be two tools (`run_command`, `shell_command`); choosing
//! between them was a decision the model had to make on every command, and a
//! real session got it wrong by putting a whole command line in `program`.
//!
//! The two legacy tools stay registered for historical sessions and explicit
//! legacy agent definitions, but they are not advertised. This tool delegates
//! to the same [`ShellCommandTool`] implementation, so the sandbox, approval,
//! credential guards, background lifecycle and execution records are the same
//! bytes on the same path — not a second executor.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_execution::RiskLevel;

use super::shell_command::ShellCommandTool;
use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

#[derive(Debug, Deserialize, JsonSchema)]
// The fields are the published contract; execution maps the raw arguments onto
// the shared shell implementation, so no field is read through this type.
#[allow(dead_code)]
struct Input {
    /// The complete command line. Pass one string, e.g. "go test ./..." or
    /// "git status --short && cargo test". This is the only required field.
    #[schemars(required)]
    command: Option<String>,
    /// Working directory relative to the workspace root. Defaults to ".".
    /// Accepts `workdir` as an alias for `cwd`.
    #[serde(default, alias = "workdir")]
    cwd: Option<String>,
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
    background_lifetime: Option<super::run_command::BackgroundLifetimeInput>,
}

pub struct CommandTool {
    shell: ShellCommandTool,
}

impl CommandTool {
    pub fn new(commands: std::sync::Arc<super::command_execution::CommandExecution>) -> Self {
        Self {
            shell: ShellCommandTool::new(commands),
        }
    }

    /// Map the one model-visible field onto the shared shell implementation.
    /// No other field is repaired and no legacy call form is accepted here.
    fn shell_input(input: &serde_json::Value) -> serde_json::Value {
        let mut mapped = input.as_object().cloned().unwrap_or_default();
        if let Some(command) = mapped.remove("command") {
            mapped.insert("cmd".to_string(), command);
        }
        // The effect binding is a goal-layer fact; the executor consumes it
        // before dispatch. It is not part of the process invocation.
        mapped.remove("effect_id");
        serde_json::Value::Object(mapped)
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
         `cwd` defaults to the workspace root. Set `background: true` for a \
         server or watcher; get_task / wait_task / kill_task manage it. \
         `timeout_seconds` is the execution deadline."
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = super::schema_of::<Input>();
        // The legacy call forms name a different execution model. Carrying one
        // beside `command` is ambiguous: the shell implementation reads only
        // `command`, so a silently ignored `program`/`args`/`cmd` would change
        // what the caller thought it authorized. Refuse the mixture.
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

    fn invalid_input_guidance(&self, input: &serde_json::Value) -> Option<String> {
        let has_legacy = input.get("cmd").is_some()
            || input.get("program").is_some()
            || input.get("args").is_some();
        if has_legacy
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
        self.shell
            .approval_reason(&Self::shell_input(input), context)
    }

    async fn command_grant_request(
        &self,
        input: &serde_json::Value,
        context: &ToolContext,
    ) -> Result<Option<leveler_core::GrantRequest>, String> {
        self.shell
            .command_grant_request(&Self::shell_input(input), context)
            .await
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        // The shared shell implementation phrases this for its own name. The
        // model saw `command`, so name that field, not the retired alias.
        if super::shell_guard::has_unsupported_env(&input) {
            return Ok(ToolOutput::error(
                super::shell_guard::unsupported_env_guidance("command"),
            ));
        }
        self.shell
            .execute(Self::shell_input(&input), context, cancellation)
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
            "the legacy shell field must not be advertised"
        );
        assert!(
            schema.pointer("/properties/program").is_none(),
            "the argv form must not be advertised"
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
        let out = tool()
            .execute(
                serde_json::json!({"command": "printf 'a\\nb\\n' | tail -1"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error, "{out:?}");
        assert!(out.content.contains("b"), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_legacy_field_name_is_refused_with_the_right_name() {
        let guidance = tool()
            .invalid_input_guidance(&serde_json::json!({"cmd": "ls -la"}))
            .expect("cmd is a legacy field name");
        assert!(guidance.contains("`command`"), "{guidance}");
        assert!(guidance.contains("nothing was executed"), "{guidance}");
        assert!(!guidance.contains("shell_command"), "{guidance}");
    }

    #[test]
    fn a_mixed_legacy_shape_is_refused_instead_of_silently_ignored() {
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

    #[tokio::test]
    async fn a_mixed_legacy_shape_never_executes() {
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
